//! VM-owned state shared by native callbacks and runtime GC hooks.

use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::ptr::{self, NonNull};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, RwLock};

use rquickjs::{Ctx, qjs};
use rustc_hash::FxHashMap;

use super::kernel::{HandleRegistry, NativeModuleEntry};
use super::reactive::{self, JsBackend};

#[derive(Clone, Copy)]
struct Registration {
    context: usize,
    state: usize,
}

impl Registration {
    fn state(self) -> *mut VmOpaque {
        ptr::with_exposed_provenance_mut(self.state)
    }
}

#[derive(Clone, Copy)]
struct CachedRuntime {
    runtime: usize,
    registration: Registration,
    epoch: u64,
}

static RUNTIME_STATES: LazyLock<RwLock<FxHashMap<usize, Registration>>> =
    LazyLock::new(|| RwLock::new(FxHashMap::default()));
static UNINSTALL_EPOCH: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static RUNTIME_CACHE: Cell<Option<CachedRuntime>> = const { Cell::new(None) };
}

pub(super) struct Execution {
    pub deadline: Cell<i64>,
    /// Monotonic wall-clock lower bound (`monotonic_ms`) before which `thread_cpu_ms()`
    /// cannot have exceeded `deadline`, because a thread's CPU time never outpaces wall time.
    pub wall_earliest: Cell<i64>,
    pub interrupted: Cell<bool>,
    pub deadline_checks: Cell<u16>,
    exhausted: Arc<AtomicBool>,
}

impl Execution {
    pub fn new(exhausted: Arc<AtomicBool>) -> Self {
        Self {
            deadline: Cell::new(i64::MAX),
            wall_earliest: Cell::new(i64::MAX),
            interrupted: Cell::new(false),
            deadline_checks: Cell::new(0),
            exhausted,
        }
    }

    #[inline]
    pub fn exhausted(&self) -> bool {
        self.exhausted.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn should_abort(&self) -> bool {
        if self.exhausted() || self.interrupted.get() {
            return true;
        }
        if self.deadline.get() == i64::MAX {
            return false;
        }
        let ticks = self.deadline_checks.get().wrapping_add(1);
        self.deadline_checks.set(ticks);
        if (ticks & 127) != 0 {
            return false;
        }
        if self.past_deadline() {
            self.interrupted.set(true);
            return true;
        }
        false
    }

    #[inline]
    pub fn should_abort_exact(&self) -> bool {
        self.exhausted() || self.interrupted.get() || self.past_deadline()
    }

    #[inline]
    pub fn past_deadline(&self) -> bool {
        let deadline = self.deadline.get();
        if deadline == i64::MAX {
            return false;
        }
        let wall_now = crate::runtime::monotonic_ms();
        if wall_now < self.wall_earliest.get() {
            return false;
        }
        let cpu_now = crate::runtime::thread_cpu_ms();
        if cpu_now > deadline {
            return true;
        }
        // The thread spent wall time sleeping or descheduled; advance the lower bound
        // by remaining CPU budget minus a 1ms integer-truncation safety margin.
        let remaining = deadline.saturating_sub(cpu_now);
        self.wall_earliest
            .set(wall_now.saturating_add(remaining.saturating_sub(1)));
        false
    }
}

pub(super) type ClassRecord = (qjs::JSClassID, Option<Rc<dyn Any>>);

pub(super) struct VmOpaque {
    pub graph: crate::reactive::Graph<JsBackend>,
    pub host_slot: Option<(TypeId, Weak<dyn Any>)>,
    pub handles: Rc<HandleRegistry>,
    pub classes: RefCell<FxHashMap<TypeId, ClassRecord>>,
    pub native_modules: RefCell<FxHashMap<String, NativeModuleEntry>>,
    pub identity: u64,
    pub execution: Rc<Execution>,
}

impl VmOpaque {
    #[expect(
        unsafe_code,
        reason = "the VM owns this live context and has installed no context opaque yet"
    )]
    pub fn install(ctx: &Ctx<'_>, execution: Rc<Execution>) -> rquickjs::Result<NonNull<Self>> {
        let identity = crate::runtime::resources::next_id().ok_or(rquickjs::Error::Allocation)?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: the VM owns this live context and has installed no context opaque yet.
        let rt = unsafe { qjs::JS_GetRuntime(cx) };
        let handles = Rc::new(HandleRegistry::new(identity, rt));
        // SAFETY: the VM owns this live context and has installed no context opaque yet.
        let graph = unsafe { reactive::new_graph(cx)? };
        let state_ptr = Box::into_raw(Box::new(Self {
            graph,
            host_slot: None,
            handles,
            classes: RefCell::new(FxHashMap::default()),
            native_modules: RefCell::new(FxHashMap::default()),
            identity,
            execution,
        }));
        // SAFETY: Box::into_raw always returns a non-null pointer.
        let state = unsafe { NonNull::new_unchecked(state_ptr) };
        // SAFETY: the allocation remains at this address until uninstall on the VM's owning thread.
        unsafe {
            RUNTIME_STATES
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    rt.addr(),
                    Registration {
                        context: cx.addr(),
                        state: state_ptr.expose_provenance(),
                    },
                );
            qjs::JS_SetContextOpaque(cx, state_ptr.cast());
        }
        Ok(state)
    }

    /// Detaches this state before releasing its QuickJS values.
    ///
    /// # Safety
    ///
    /// `state` is the allocation installed for `ctx` and no graph borrow is live.
    #[expect(
        unsafe_code,
        reason = "QuickJS FFI operates on values owned by the live context"
    )]
    pub unsafe fn uninstall(state: NonNull<Self>, ctx: &Ctx<'_>) {
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: this is the exclusive VM shutdown path on the owning thread.
        unsafe {
            let rt = qjs::JS_GetRuntime(cx);
            RUNTIME_STATES
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&rt.addr());
            qjs::JS_SetContextOpaque(cx, ptr::null_mut());
            UNINSTALL_EPOCH.fetch_add(1, Ordering::Release);
            RUNTIME_CACHE.set(None);
            let state = &mut *state.as_ptr();
            state.host_slot = None;
            state.native_modules.borrow_mut().clear();
            state.classes.borrow_mut().clear();
            state.handles.revoke_all();
            reactive::free_all(&mut state.graph, cx);
        }
    }
}

/// Looks up a context on its owning thread. The result lives until uninstall.
///
/// # Safety
///
/// `cx` must be a live QuickJS context on its owning thread.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe fn of_context(cx: *mut qjs::JSContext) -> *mut VmOpaque {
    // SAFETY: the caller supplies a live context on its owning thread.
    unsafe { qjs::JS_GetContextOpaque(cx) }.cast()
}

fn cached_runtime(epoch: u64) -> Option<CachedRuntime> {
    RUNTIME_CACHE.get().filter(|cached| cached.epoch == epoch)
}

fn registered_runtime(runtime: usize, epoch: u64) -> Option<Registration> {
    let registration = RUNTIME_STATES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&runtime)
        .copied()?;
    // An uninstall can invalidate caches even on a former owner thread after a handoff.
    if UNINSTALL_EPOCH.load(Ordering::Acquire) == epoch {
        RUNTIME_CACHE.set(Some(CachedRuntime {
            runtime,
            registration,
            epoch,
        }));
    }
    Some(registration)
}

/// Finds the registration for a live runtime. GC and uninstall of that runtime run
/// serially, and consecutive mark and finalizer calls share the thread-local cache.
pub(super) fn of_runtime(rt: *mut qjs::JSRuntime) -> Option<*mut VmOpaque> {
    let runtime = rt.addr();
    let epoch = UNINSTALL_EPOCH.load(Ordering::Acquire);
    if let Some(cached) = cached_runtime(epoch).filter(|cached| cached.runtime == runtime) {
        return Some(cached.registration.state());
    }
    registered_runtime(runtime, epoch).map(Registration::state)
}

/// Looks up this runtime's primary context through the registry. Foreign
/// contexts may use their opaque pointer for another purpose.
#[expect(
    unsafe_code,
    reason = "Ctx guarantees the context is live for this call"
)]
pub(super) fn owned_context(ctx: &Ctx<'_>) -> Option<*mut VmOpaque> {
    // SAFETY: Ctx guarantees the context is live for this call.
    unsafe { owned_raw_context(ctx.as_raw().as_ptr()) }
}

/// Looks up the primary context without duplicating a context reference.
///
/// # Safety
///
/// The context must be live and the caller must hold the runtime lock.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe fn owned_raw_context(raw: *mut qjs::JSContext) -> Option<*mut VmOpaque> {
    let context = raw.addr();
    let epoch = UNINSTALL_EPOCH.load(Ordering::Acquire);
    if let Some(cached) =
        cached_runtime(epoch).filter(|cached| cached.registration.context == context)
    {
        return Some(cached.registration.state());
    }
    // SAFETY: the context remains live for the duration of the call.
    let runtime = unsafe { qjs::JS_GetRuntime(raw) }.addr();
    let registration = registered_runtime(runtime, epoch)?;
    (registration.context == context).then(|| registration.state())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{RuntimeLimits, quickjs::Vm};

    #[test]
    #[expect(unsafe_code, reason = "the test reads the runtime of a live context")]
    fn runtime_cache_isolates_contexts_and_forgets_closed_vms()
    -> Result<(), Box<dyn std::error::Error>> {
        let limits = RuntimeLimits::default();
        let first = Vm::configured(&limits, None, None)?;
        let second = Vm::configured(&limits, None, None)?;
        let foreign = {
            let runtime = first.runtime().ok_or("missing runtime")?;
            rquickjs::Context::full(&runtime)?
        };
        let registration = |vm: &Vm| {
            vm.with(|ctx| {
                // SAFETY: the VM owns this live context while the closure runs.
                let runtime = unsafe { qjs::JS_GetRuntime(ctx.as_raw().as_ptr()) };
                let state = of_runtime(runtime);
                assert!(state.is_some());
                assert_eq!(owned_context(&ctx), state);
                (runtime, state)
            })
        };

        let (first_runtime, first_state) = registration(&first);
        foreign.with(|ctx| assert!(owned_context(&ctx).is_none()));
        let (second_runtime, second_state) = registration(&second);
        assert_ne!(first_state, second_state);
        assert_eq!(of_runtime(first_runtime), first_state);

        first.close();
        assert!(of_runtime(first_runtime).is_none());
        foreign.with(|ctx| assert!(owned_context(&ctx).is_none()));
        assert_eq!(of_runtime(second_runtime), second_state);
        Ok(())
    }
}

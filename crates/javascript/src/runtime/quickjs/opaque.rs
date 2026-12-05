//! VM-owned state shared by native callbacks and runtime GC hooks.

#![expect(
    unsafe_code,
    reason = "QuickJS context registration and opaque pointer ownership"
)]

use std::any::TypeId;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, RwLock};

use rquickjs::{Ctx, qjs};
use rustc_hash::FxHashMap;

use super::reactive::{self, JsHost};

static RUNTIME_STATES: LazyLock<RwLock<FxHashMap<usize, usize>>> =
    LazyLock::new(|| RwLock::new(FxHashMap::default()));

pub(super) struct Execution {
    pub deadline: Cell<i64>,
    pub interrupted: Cell<bool>,
    exhausted: Arc<AtomicBool>,
}

impl Execution {
    pub fn new(exhausted: Arc<AtomicBool>) -> Self {
        Self {
            deadline: Cell::new(i64::MAX),
            interrupted: Cell::new(false),
            exhausted,
        }
    }

    pub fn exhausted(&self) -> bool {
        self.exhausted.load(Ordering::Relaxed)
    }

    pub fn should_abort(&self) -> bool {
        self.exhausted() || self.interrupted.get() || self.past_deadline()
    }

    pub fn past_deadline(&self) -> bool {
        crate::runtime::thread_cpu_ms() > self.deadline.get()
    }
}

pub(super) struct VmOpaque {
    pub graph: ::reactive::Graph<JsHost>,
    pub host_slot: Option<(TypeId, *mut c_void)>,
    pub identity: u64,
    pub node_release_queue: RefCell<Vec<u64>>,
    pub execution: Rc<Execution>,
}

impl VmOpaque {
    pub fn install(ctx: &Ctx<'_>, execution: Rc<Execution>) -> rquickjs::Result<NonNull<Self>> {
        let identity = crate::runtime::resources::next_id().ok_or(rquickjs::Error::Allocation)?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: the VM owns this live context and has installed no context opaque yet.
        let graph = unsafe { reactive::new_graph(cx)? };
        let state_ptr = Box::into_raw(Box::new(Self {
            graph,
            host_slot: None,
            identity,
            node_release_queue: RefCell::default(),
            execution,
        }));
        // SAFETY: Box::into_raw always returns a non-null pointer.
        let state = unsafe { NonNull::new_unchecked(state_ptr) };
        // SAFETY: the allocation remains at this address until uninstall on the VM's owning thread.
        unsafe {
            let rt = qjs::JS_GetRuntime(cx);
            RUNTIME_STATES
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(rt as usize, state_ptr.expose_provenance());
            qjs::JS_SetContextOpaque(cx, state_ptr.cast());
        }
        Ok(state)
    }

    /// Detaches this state before releasing its QuickJS values.
    ///
    /// # Safety
    ///
    /// `state` is the allocation installed for `ctx` and no graph borrow is live.
    pub unsafe fn uninstall(state: NonNull<Self>, ctx: &Ctx<'_>) {
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: this is the exclusive VM shutdown path on the owning thread.
        unsafe {
            let rt = qjs::JS_GetRuntime(cx);
            RUNTIME_STATES
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&(rt as usize));
            qjs::JS_SetContextOpaque(cx, ptr::null_mut());
            let state = &mut *state.as_ptr();
            state.host_slot = None;
            reactive::free_all(&mut state.graph, cx);
        }
    }
}

/// Looks up a context on its owning thread. The result lives until uninstall.
///
/// # Safety
///
/// `cx` must be a live QuickJS context on its owning thread.
pub(super) unsafe fn of_context(cx: *mut qjs::JSContext) -> *mut VmOpaque {
    // SAFETY: the caller supplies a live context on its owning thread.
    unsafe { qjs::JS_GetContextOpaque(cx) }.cast()
}

/// Copies the pointer under the lock. GC can use it after releasing the guard
/// because the owning thread runs GC and uninstalls this runtime serially.
pub(super) fn of_runtime(rt: *mut qjs::JSRuntime) -> Option<*mut VmOpaque> {
    let address = RUNTIME_STATES
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&(rt as usize))
        .copied();
    address.map(ptr::with_exposed_provenance_mut)
}

/// Looks up this runtime's primary context through the registry. Foreign
/// contexts may use their opaque pointer for another purpose.
pub(super) fn owned_context(ctx: &Ctx<'_>) -> Option<*mut VmOpaque> {
    let raw = ctx.as_raw().as_ptr();
    // SAFETY: the context remains live for the duration of the call.
    let registered = of_runtime(unsafe { qjs::JS_GetRuntime(raw) })?;
    // SAFETY: only the primary context has this runtime's registered pointer.
    (unsafe { of_context(raw) } == registered).then_some(registered)
}

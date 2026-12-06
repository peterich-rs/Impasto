//! Scoped reactive operations for trusted native extensions.

use std::any::TypeId;
use std::marker::PhantomData;
use std::ptr;

use ::reactive as graph;
use rquickjs::{Ctx, Exception, Function, Object, Result, Value, module::Exports, qjs};

use super::opaque::{self, VmOpaque};
pub use super::reactive::FlushMode;
use super::reactive::{self, JsHost};

/// A generational reference to an owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    runtime: u64,
    id: u32,
    generation: u32,
}

/// Runs a native binding with its target, property atom, and tracked getter.
///
/// # Safety
/// Callers must supply borrowed references on the live locked context. The
/// result transfers a reference or signals a pending QuickJS exception.
pub type ApplyBinding =
    unsafe fn(*mut qjs::JSContext, qjs::JSValue, qjs::JSAtom, qjs::JSValue) -> qjs::JSValue;

/// Renderer operations scoped to a native callback on the primary context.
///
/// Raw values passed to this interface are borrowed. A successful value
/// result transfers one reference to the caller. On failure QuickJS's
/// original exception is pending on the context.
pub struct RawRenderer<'frame> {
    cx: *mut qjs::JSContext,
    state: *mut VmOpaque,
    frame: PhantomData<&'frame mut ()>,
}

/// Validates the primary context once for the entire callback.
///
/// # Safety
///
/// The caller must hold the QuickJS runtime lock and keep the context and
/// installed state alive until `run` returns.
#[allow(
    unsafe_code,
    reason = "validates the native callback context through the registry"
)]
pub unsafe fn with_raw_renderer<R>(
    cx: *mut qjs::JSContext,
    run: impl for<'frame> FnOnce(RawRenderer<'frame>) -> R,
) -> Option<R> {
    // SAFETY: the caller holds the context and its runtime lock for this call.
    let state = unsafe { opaque::owned_raw_context(cx) }?;
    Some(run(RawRenderer {
        cx,
        state,
        frame: PhantomData,
    }))
}

impl RawRenderer<'_> {
    /// Reports whether a paint callback is active.
    #[allow(unsafe_code, reason = "queries the graph without entering JavaScript")]
    pub fn is_painting(&self) -> bool {
        // SAFETY: the renderer frame holds the runtime lock and the state is valid.
        unsafe { (*self.state).graph.is_painting() }
    }

    /// Reads a typed non-owning pointer installed by the host.
    #[allow(
        unsafe_code,
        reason = "reads a type-checked slot on the validated context"
    )]
    pub fn host_slot<T: 'static>(&self) -> *mut T {
        // SAFETY: the renderer frame keeps the registered state live.
        match unsafe { (*self.state).host_slot } {
            Some((kind, pointer)) if kind == TypeId::of::<T>() => pointer.cast(),
            _ => ptr::null_mut(),
        }
    }

    /// Creates a signal from a borrowed initial value.
    ///
    /// # Safety
    ///
    /// `initial` is live in the renderer context for this call.
    #[allow(unsafe_code, reason = "accepts a borrowed QuickJS argument")]
    pub unsafe fn signal(&self, initial: qjs::JSValue) -> qjs::JSValue {
        reactive::finish(self.cx, reactive::new_signal(self.cx, initial))
    }

    /// Writes a borrowed value to a signal and checks for round errors.
    ///
    /// # Safety
    ///
    /// Both values are live in the renderer context for this call.
    #[allow(unsafe_code, reason = "retains the caller's borrowed QuickJS value")]
    pub unsafe fn write(&self, signal: qjs::JSValue, value: qjs::JSValue) -> Result<()> {
        // SAFETY: value belongs to this context. write_signal consumes the duplicate on all paths.
        let owned = unsafe { qjs::JS_DupValue(self.cx, value) };
        reactive::write_signal(self.cx, signal, owned)?;
        self.finish_scope()
    }

    /// Initializes a memo under the current owner.
    ///
    /// # Safety
    ///
    /// `compute` is a callable live in the renderer context for this call.
    #[allow(unsafe_code, reason = "retains the caller's borrowed memo callback")]
    pub unsafe fn memo(&self, compute: qjs::JSValue, equals_truthy: bool) -> qjs::JSValue {
        // SAFETY: compute belongs to this context and memo consumes the duplicate.
        let owned = unsafe { qjs::JS_DupValue(self.cx, compute) };
        reactive::finish(self.cx, reactive::memo(self.cx, owned, equals_truthy))
    }

    /// Initializes a render effect under the current owner.
    ///
    /// # Safety
    ///
    /// `compute` is a callable live in the renderer context for this call.
    #[allow(unsafe_code, reason = "retains the caller's borrowed render callback")]
    pub unsafe fn render_effect(&self, compute: qjs::JSValue) -> qjs::JSValue {
        // SAFETY: compute belongs to this context and render_effect consumes the duplicate.
        let owned = unsafe { qjs::JS_DupValue(self.cx, compute) };
        reactive::finish(self.cx, reactive::render_effect(self.cx, owned))
    }

    /// Runs a native binding and retains the values if it tracks dependencies.
    ///
    /// # Safety
    /// `target`, `name`, and `getter` must be live on this renderer context.
    /// `apply` runs with the runtime locked and must honor [`ApplyBinding`].
    #[expect(
        unsafe_code,
        reason = "accepts borrowed values and an internal callback"
    )]
    pub unsafe fn bind(
        &self,
        target: qjs::JSValue,
        name: qjs::JSAtom,
        getter: qjs::JSValue,
        apply: ApplyBinding,
    ) -> qjs::JSValue {
        reactive::bind(self.cx, target, name, getter, apply);
        reactive::finish(self.cx, qjs::JS_UNDEFINED)
    }

    /// Registers a cleanup under the current owner.
    ///
    /// # Safety
    ///
    /// `cleanup` is a callable live in the renderer context for this call.
    #[allow(unsafe_code, reason = "retains the caller's borrowed cleanup callback")]
    pub unsafe fn on_cleanup(&self, cleanup: qjs::JSValue) {
        // SAFETY: cleanup belongs to this context and add_cleanup consumes the duplicate.
        let owned = unsafe { qjs::JS_DupValue(self.cx, cleanup) };
        reactive::add_cleanup(self.cx, owned);
    }

    pub fn flush_with<R>(&self, run: impl FnOnce() -> R) -> Result<R> {
        let result = reactive::flush_with(self.cx, run);
        self.finish_scope()?;
        Ok(result)
    }

    pub fn untracked<R>(&self, run: impl FnOnce() -> R) -> R {
        reactive::untracked_with(self.cx, run)
    }

    #[allow(
        unsafe_code,
        reason = "copies an owner handle from the validated graph"
    )]
    pub fn owner_handle(&self) -> Option<Owner> {
        // SAFETY: no JS runs while copying the current owner index.
        let id = unsafe { (*self.state).graph.export_owner() };
        owner_from_state(self.state, id)
    }

    pub fn is_owner_live(&self, owner: Owner) -> bool {
        owner_from_state(self.state, owner.id) == Some(owner)
    }

    pub fn with_root<R>(&self, run: impl FnOnce() -> R) -> Result<(Option<Owner>, R)> {
        let (id, result) = reactive::with_root(self.cx, run);
        self.finish_scope()?;
        Ok((owner_from_state(self.state, id), result))
    }

    pub fn with_root_under<R>(
        &self,
        parent: Owner,
        run: impl FnOnce() -> R,
    ) -> Result<(Option<Owner>, R)> {
        let parent = self.live_owner(parent)?;
        let (id, result) = reactive::with_root_under(self.cx, parent, run);
        self.finish_scope()?;
        Ok((owner_from_state(self.state, id), result))
    }

    pub fn with_owner<R>(&self, owner: Owner, run: impl FnOnce() -> R) -> Result<R> {
        let result = reactive::with_owner(self.cx, self.live_owner(owner)?, run);
        self.finish_scope()?;
        Ok(result)
    }

    pub fn dispose_owner(&self, owner: Owner) -> Result<()> {
        let result = reactive::dispose_owner(self.cx, self.live_owner(owner)?);
        self.release_result(result)
    }

    pub fn dispose_with(&self, root: Owner, owner: Owner) -> Result<()> {
        graph::dispose_with(
            JsHost(self.cx),
            self.live_owner(root)?,
            self.live_owner(owner)?,
        );
        Ok(())
    }

    #[allow(
        unsafe_code,
        reason = "raises an owner brand error on the frame context"
    )]
    fn live_owner(&self, owner: Owner) -> Result<u32> {
        if self.is_owner_live(owner) {
            return Ok(owner.id);
        }
        // SAFETY: the frame keeps the context live and the format string is static.
        unsafe { qjs::JS_ThrowTypeError(self.cx, c"reactive owner is no longer live".as_ptr()) };
        Err(rquickjs::Error::Exception)
    }

    fn finish_scope(&self) -> Result<()> {
        self.finish_unit(qjs::JS_UNDEFINED)
    }

    fn finish_unit(&self, value: qjs::JSValue) -> Result<()> {
        self.release_result(reactive::finish(self.cx, value))
    }

    #[expect(
        unsafe_code,
        reason = "finish returns an owned result or the exception sentinel on this context"
    )]
    fn release_result(&self, result: qjs::JSValue) -> Result<()> {
        // SAFETY: finish returns an owned result or the exception sentinel on this context.
        unsafe {
            if qjs::JS_IsException(result) {
                return Err(rquickjs::Error::Exception);
            }
            qjs::JS_FreeValue(self.cx, result);
        }
        Ok(())
    }
}

fn state(ctx: &Ctx<'_>) -> Result<*mut VmOpaque> {
    opaque::owned_context(ctx)
        .ok_or_else(|| Exception::throw_internal(ctx, "reactive state is unavailable"))
}

fn host(ctx: &Ctx<'_>) -> Result<JsHost> {
    state(ctx)?;
    Ok(JsHost(ctx.as_raw().as_ptr()))
}

/// Stores a non-owning, type-checked host pointer.
///
/// # Safety
///
/// `pointer` must point to a valid, aligned `T` that outlives the slot until it
/// is cleared or replaced, or the context shuts down.
#[expect(
    unsafe_code,
    reason = "stores the caller's pointer in the QuickJS context"
)]
pub unsafe fn set_host_slot<T: 'static>(ctx: &Ctx<'_>, pointer: *mut T) -> Result<()> {
    let vm = state(ctx)?;
    // SAFETY: the registry confirmed this is the primary context on its owning thread.
    unsafe { (*vm).host_slot = Some((TypeId::of::<T>(), pointer.cast())) };
    Ok(())
}

/// Clears the host pointer.
#[expect(
    unsafe_code,
    reason = "the registry confirmed this is the primary context on its owning thread"
)]
pub fn clear_host_slot(ctx: &Ctx<'_>) -> Result<()> {
    let vm = state(ctx)?;
    // SAFETY: the registry confirmed this is the primary context on its owning thread.
    unsafe { (*vm).host_slot = None };
    Ok(())
}

/// Reads the host pointer if its type matches, or returns null.
#[expect(
    unsafe_code,
    reason = "the registry confirmed this is the primary context on its owning thread"
)]
pub fn host_slot<T: 'static>(ctx: &Ctx<'_>) -> *mut T {
    opaque::owned_context(ctx).map_or(ptr::null_mut(), |vm| {
        // SAFETY: the registry confirmed this is the primary context on its owning thread.
        match unsafe { (*vm).host_slot } {
            Some((kind, pointer)) if kind == TypeId::of::<T>() => pointer.cast(),
            _ => ptr::null_mut(),
        }
    })
}

/// Builds an object containing the JavaScript reactive functions.
pub fn install<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    state(ctx)?;
    reactive::api_object(ctx)
}

/// Declares the native module exports for the reactive JavaScript functions.
pub fn declare(declarations: &rquickjs::module::Declarations<'_>) -> Result<()> {
    for &(name, _, _) in reactive::EXPORTS {
        declarations.declare(name.to_bytes())?;
    }
    Ok(())
}

/// Installs the reactive JavaScript functions as native module exports.
pub fn export<'js>(ctx: &Ctx<'js>, exports: &Exports<'js>) -> Result<()> {
    state(ctx)?;
    for &(name, native, length) in reactive::EXPORTS {
        exports.export(
            name.to_bytes(),
            reactive::native_value(ctx, name, native, length)?,
        )?;
    }
    Ok(())
}

fn same_context(ctx: &Ctx<'_>, value: &Value<'_>) -> Result<()> {
    if value.ctx().as_raw() == ctx.as_raw() {
        Ok(())
    } else {
        Err(Exception::throw_type(
            ctx,
            "reactive value belongs to another context",
        ))
    }
}

#[expect(
    unsafe_code,
    reason = "this duplicates a live value of the current context"
)]
fn dup(ctx: &Ctx<'_>, value: &Value<'_>) -> Result<qjs::JSValue> {
    same_context(ctx, value)?;
    // SAFETY: this duplicates a live value of the current context.
    Ok(unsafe { qjs::JS_DupValue(ctx.as_raw().as_ptr(), value.as_raw()) })
}

#[expect(
    unsafe_code,
    reason = "the raw result is owned and belongs to this installed context"
)]
fn finish<'js>(ctx: &Ctx<'js>, raw: qjs::JSValue) -> Result<Value<'js>> {
    // SAFETY: the raw result is owned and belongs to this installed context.
    unsafe { reactive::owned_value(ctx, reactive::finish(ctx.as_raw().as_ptr(), raw)) }
}

/// Reads a signal or memo through its callable object.
pub fn read<'js>(ctx: &Ctx<'js>, accessor: &Function<'js>) -> Result<Value<'js>> {
    state(ctx)?;
    same_context(ctx, accessor.as_value())?;
    accessor.call(())
}

/// Writes a value to a native signal and checks for round errors.
pub fn write<'js>(ctx: &Ctx<'js>, signal: &Value<'js>, value: &Value<'js>) -> Result<()> {
    let host = host(ctx)?;
    same_context(ctx, signal)?;
    reactive::write_signal(host.0, signal.as_raw(), dup(ctx, value)?)?;
    finish(ctx, qjs::JS_UNDEFINED).map(drop)
}

/// Creates and initializes a memo under the current owner.
pub fn memo<'js>(ctx: &Ctx<'js>, compute: &Function<'js>) -> Result<Value<'js>> {
    let host = host(ctx)?;
    finish(
        ctx,
        reactive::memo(host.0, dup(ctx, compute.as_value())?, false),
    )
}

/// Queues a user effect. A function returned by the effect becomes its cleanup.
#[expect(
    unsafe_code,
    reason = "the native borrows one live argument from this context"
)]
pub fn effect<'js>(ctx: &Ctx<'js>, callback: &Function<'js>) -> Result<()> {
    let host = host(ctx)?;
    same_context(ctx, callback.as_value())?;
    let mut args = [callback.as_raw()];
    // SAFETY: the native borrows one live argument from this context.
    let result = unsafe { reactive::effect(host.0, qjs::JS_UNDEFINED, 1, args.as_mut_ptr()) };
    // SAFETY: result is the owned outcome of the native call.
    unsafe { reactive::owned_value(ctx, result) }.map(drop)
}

/// Initializes a render effect under the current owner.
pub fn render_effect<'js>(ctx: &Ctx<'js>, callback: &Function<'js>) -> Result<Value<'js>> {
    let host = host(ctx)?;
    finish(
        ctx,
        reactive::render_effect(host.0, dup(ctx, callback.as_value())?),
    )
}

/// Queues a paint effect without running it.
pub fn paint_effect<'js>(ctx: &Ctx<'js>, callback: &Function<'js>) -> Result<()> {
    graph::paint_effect(
        host(ctx)?,
        dup(ctx, callback.as_value())?.into(),
        qjs::JS_UNDEFINED,
    );
    Ok(())
}

/// Runs the queued paint effects.
pub fn run_paints(ctx: &Ctx<'_>) -> Result<()> {
    graph::run_paints(host(ctx)?);
    finish(ctx, qjs::JS_UNDEFINED).map(drop)
}

/// Reports pending paint work.
#[expect(unsafe_code, reason = "a short graph access on the owning thread")]
pub fn has_paints(ctx: &Ctx<'_>) -> Result<bool> {
    let host = host(ctx)?;
    // SAFETY: a short graph access on the owning thread.
    Ok(unsafe { reactive::graph(host.0) }.has_paints())
}

/// Configures how out-of-round reactive writes schedule their flush.
pub fn set_flush_mode(ctx: &Ctx<'_>, mode: FlushMode) -> Result<()> {
    let host = host(ctx)?;
    reactive::set_flush_mode(host.0, mode);
    Ok(())
}

/// Reports pending memo updates or effects waiting for the next flush.
#[expect(unsafe_code, reason = "a short graph access on the owning thread")]
pub fn has_pending(ctx: &Ctx<'_>) -> Result<bool> {
    let host = host(ctx)?;
    // SAFETY: a short graph access on the owning thread.
    Ok(unsafe { reactive::graph(host.0) }.has_pending())
}

/// Returns and clears the count of non-empty reactive flushes.
#[expect(unsafe_code, reason = "a short graph access on the owning thread")]
pub fn take_flush_count(ctx: &Ctx<'_>) -> Result<u32> {
    let host = host(ctx)?;
    // SAFETY: a short graph access on the owning thread.
    Ok(unsafe { reactive::graph(host.0) }.take_flush_count())
}

/// Reports updates, effects, or paint-blocked work deferred for a later flush.
#[expect(unsafe_code, reason = "a short graph access on the owning thread")]
pub fn has_deferred(ctx: &Ctx<'_>) -> Result<bool> {
    let host = host(ctx)?;
    // SAFETY: a short graph access on the owning thread.
    Ok(unsafe { reactive::graph(host.0) }.has_deferred())
}

/// Drains pending reactive updates and effects synchronously.
pub fn flush(ctx: &Ctx<'_>) -> Result<()> {
    let host = host(ctx)?;
    reactive::flush_now(host.0);
    finish(ctx, qjs::JS_UNDEFINED).map(drop)
}

/// Reports whether the paint phase is running.
#[expect(unsafe_code, reason = "a short graph access on the owning thread")]
pub fn is_painting(ctx: &Ctx<'_>) -> Result<bool> {
    let host = host(ctx)?;
    // SAFETY: a short graph access on the owning thread.
    Ok(unsafe { reactive::graph(host.0) }.is_painting())
}

/// Returns and clears the paint write rejection flag.
#[expect(unsafe_code, reason = "a short graph access on the owning thread")]
pub fn take_paint_blocked(ctx: &Ctx<'_>) -> Result<bool> {
    let host = host(ctx)?;
    // SAFETY: a short graph access on the owning thread.
    Ok(unsafe { reactive::graph(host.0) }.take_paint_blocked())
}

/// Runs a callback without tracking reads.
pub fn untracked<R>(ctx: &Ctx<'_>, callback: impl FnOnce() -> R) -> Result<R> {
    Ok(reactive::untracked_with(host(ctx)?.0, callback))
}

/// Auto-batches writes in `callback`, then drains the round synchronously.
pub fn flush_with<R>(ctx: &Ctx<'_>, callback: impl FnOnce() -> R) -> Result<R> {
    let value = reactive::flush_with(host(ctx)?.0, callback);
    finish(ctx, qjs::JS_UNDEFINED)?;
    Ok(value)
}

fn owner_at(ctx: &Ctx<'_>, id: u32) -> Result<Option<Owner>> {
    Ok(owner_from_state(state(ctx)?, id))
}

#[expect(unsafe_code, reason = "a short graph access on the owning thread")]
fn owner_from_state(vm: *mut VmOpaque, id: u32) -> Option<Owner> {
    // SAFETY: a short graph access on the owning thread.
    let (graph, identity) = unsafe { (&(*vm).graph, (*vm).identity) };
    graph.is_live_owner(id).then(|| Owner {
        runtime: identity,
        id,
        generation: graph.generation(id),
    })
}

fn live_owner(ctx: &Ctx<'_>, owner: Owner) -> Result<u32> {
    if owner_at(ctx, owner.id)? == Some(owner) {
        Ok(owner.id)
    } else {
        Err(Exception::throw_type(
            ctx,
            "reactive owner is no longer live",
        ))
    }
}

/// Captures the current owner, if any.
#[expect(
    unsafe_code,
    reason = "copying the owner index ends the borrow before checking its generation"
)]
pub fn owner_handle(ctx: &Ctx<'_>) -> Result<Option<Owner>> {
    let vm = state(ctx)?;
    // SAFETY: copying the owner index ends the borrow before checking its generation.
    let id = unsafe { (*vm).graph.export_owner() };
    owner_at(ctx, id)
}

/// Creates a root under the current context and runs a callback in it.
pub fn with_root<R>(ctx: &Ctx<'_>, callback: impl FnOnce() -> R) -> Result<(Option<Owner>, R)> {
    let (id, value) = reactive::with_root(host(ctx)?.0, callback);
    finish(ctx, qjs::JS_UNDEFINED)?;
    Ok((owner_at(ctx, id)?, value))
}

/// Creates a root inheriting the supplied owner's context.
pub fn with_root_under<R>(
    ctx: &Ctx<'_>,
    owner: Owner,
    callback: impl FnOnce() -> R,
) -> Result<(Option<Owner>, R)> {
    let (id, value) = reactive::with_root_under(host(ctx)?.0, live_owner(ctx, owner)?, callback);
    finish(ctx, qjs::JS_UNDEFINED)?;
    Ok((owner_at(ctx, id)?, value))
}

/// Runs a callback under a live owner.
pub fn with_owner<R>(ctx: &Ctx<'_>, owner: Owner, callback: impl FnOnce() -> R) -> Result<R> {
    let value = reactive::with_owner(host(ctx)?.0, live_owner(ctx, owner)?, callback);
    finish(ctx, qjs::JS_UNDEFINED)?;
    Ok(value)
}

/// Disposes an owner and its descendants.
#[expect(
    unsafe_code,
    reason = "Disposal already finished the round and returned its owned result"
)]
pub fn dispose_owner(ctx: &Ctx<'_>, owner: Owner) -> Result<()> {
    let raw = reactive::dispose_owner(host(ctx)?.0, live_owner(ctx, owner)?);
    // SAFETY: Disposal already finished the round and returned its owned result.
    unsafe { reactive::owned_value(ctx, raw) }.map(drop)
}

/// Registers a cleanup with the current owner.
pub fn on_cleanup<'js>(ctx: &Ctx<'js>, callback: &Function<'js>) -> Result<()> {
    reactive::add_cleanup(host(ctx)?.0, dup(ctx, callback.as_value())?);
    Ok(())
}

/// Associates a context value with the current owner.
pub fn provide_context<'js>(ctx: &Ctx<'js>, key: &Value<'js>, value: &Value<'js>) -> Result<()> {
    let host = host(ctx)?;
    same_context(ctx, key)?;
    same_context(ctx, value)?;
    reactive::provide(host.0, key.as_raw(), value.as_raw());
    Ok(())
}

/// Looks up the nearest context value for a key.
#[expect(
    unsafe_code,
    reason = "lookup returns an owned value from this context"
)]
pub fn use_context<'js>(ctx: &Ctx<'js>, key: &Value<'js>) -> Result<Option<Value<'js>>> {
    let host = host(ctx)?;
    same_context(ctx, key)?;
    reactive::lookup(host.0, key.as_raw())
        .map(|value| {
            // SAFETY: lookup returns an owned value from this context.
            unsafe { reactive::owned_value(ctx, value) }
        })
        .transpose()
}

/// Runs QuickJS GC, then releases trailing free reactive slots.
#[expect(
    unsafe_code,
    reason = "GC runs synchronously on the owning thread before the graph is borrowed"
)]
pub fn collect_and_compact(ctx: &Ctx<'_>) -> Result<()> {
    let runtime = host(ctx)?;
    // SAFETY: GC runs synchronously on the owning thread before the graph is borrowed.
    unsafe {
        qjs::JS_RunGC(qjs::JS_GetRuntime(runtime.0));
        reactive::graph(runtime.0).compact();
    }
    Ok(())
}

/// Reports the live and total reactive slot counts.
#[expect(unsafe_code, reason = "a short graph access on the owning thread")]
pub fn slots(ctx: &Ctx<'_>) -> Result<(usize, usize)> {
    let host = host(ctx)?;
    // SAFETY: a short graph access on the owning thread.
    Ok(unsafe { reactive::graph(host.0) }.slots())
}

/// Creates a signal for native state using the public signal representation.
pub fn signal<'js>(ctx: &Ctx<'js>, initial: &Value<'js>) -> Result<Value<'js>> {
    let host = host(ctx)?;
    same_context(ctx, initial)?;
    finish(ctx, reactive::new_signal(host.0, initial.as_raw()))
}

/// Ensures a separately scheduled root is also disposed with its containing owner.
pub fn dispose_with(ctx: &Ctx<'_>, root: Owner, owner: Owner) -> Result<()> {
    graph::dispose_with(host(ctx)?, live_owner(ctx, root)?, live_owner(ctx, owner)?);
    Ok(())
}

/// Reports whether `owner` still refers to a live, undisposed owner in this runtime.
#[expect(unsafe_code, reason = "a short graph access on the owning thread")]
pub fn is_owner_live(ctx: &Ctx<'_>, owner: Owner) -> bool {
    let Ok(vm) = state(ctx) else {
        return false;
    };
    // SAFETY: a short graph access on the owning thread.
    let (graph, identity) = unsafe { (&(*vm).graph, (*vm).identity) };
    identity == owner.runtime
        && graph.is_live_owner(owner.id)
        && graph.live(owner.id, owner.generation, u32::MAX)
}

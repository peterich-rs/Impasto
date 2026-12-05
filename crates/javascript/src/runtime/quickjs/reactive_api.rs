//! Scoped reactive operations for trusted native extensions.

use std::any::TypeId;
use std::ptr;

use ::reactive as graph;
use rquickjs::{Ctx, Exception, Function, Object, Result, Value, module::Exports, qjs};

use super::opaque::{self, VmOpaque};
use super::reactive::{self, JsHost};

/// A generational reference to an owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    runtime: u64,
    id: u32,
    generation: u32,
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
pub fn clear_host_slot(ctx: &Ctx<'_>) -> Result<()> {
    let vm = state(ctx)?;
    // SAFETY: the registry confirmed this is the primary context on its owning thread.
    unsafe { (*vm).host_slot = None };
    Ok(())
}

/// Reads the host pointer if its type matches, or returns null.
pub fn host_slot<T: 'static>(ctx: &Ctx<'_>) -> *mut T {
    opaque::owned_context(ctx).map_or(ptr::null_mut(), |vm| {
        // SAFETY: the registry confirmed this is the primary context on its owning thread.
        match unsafe { (*vm).host_slot } {
            Some((kind, pointer)) if kind == TypeId::of::<T>() => pointer.cast(),
            _ => ptr::null_mut(),
        }
    })
}

/// Queues a generational node release from a runtime finalizer.
///
/// # Safety
///
/// The caller is the owner of this runtime or is running in its finalizer.
pub unsafe fn push_node_release(rt: *mut qjs::JSRuntime, node: u64) {
    if let Some(vm) = opaque::of_runtime(rt) {
        // SAFETY: the runtime is still registered and the caller is on its owning thread.
        unsafe { (*vm).node_release_queue.borrow_mut().push(node) };
    }
}

/// Drains the queued node releases.
pub fn take_node_releases(ctx: &Ctx<'_>) -> Result<Vec<u64>> {
    let vm = state(ctx)?;
    // SAFETY: the caller has exclusive execution on the context and the queue never invokes JS.
    Ok(unsafe { (*vm).node_release_queue.take() })
}

/// Builds an object containing the JavaScript reactive functions.
pub fn install<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    state(ctx)?;
    reactive::api_object(ctx, false)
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

/// Explicit integration-test entry point for the legacy scheduling shims.
#[doc(hidden)]
pub fn install_solid_1_9_shims<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    state(ctx)?;
    reactive::api_object(ctx, true)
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

fn dup(ctx: &Ctx<'_>, value: &Value<'_>) -> Result<qjs::JSValue> {
    same_context(ctx, value)?;
    // SAFETY: this duplicates a live value of the current context.
    Ok(unsafe { qjs::JS_DupValue(ctx.as_raw().as_ptr(), value.as_raw()) })
}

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

/// Writes a value to a native signal and finishes its reactive round.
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
        dup(ctx, callback.as_value())?,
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
pub fn has_paints(ctx: &Ctx<'_>) -> Result<bool> {
    let host = host(ctx)?;
    // SAFETY: a short graph access on the owning thread.
    Ok(unsafe { reactive::graph(host.0) }.has_paints())
}

/// Reports updates or effects deferred from an earlier aborted flush.
pub fn has_deferred(ctx: &Ctx<'_>) -> Result<bool> {
    let host = host(ctx)?;
    // SAFETY: a short graph access on the owning thread.
    Ok(unsafe { reactive::graph(host.0) }.has_deferred())
}

/// Drains any updates or effects deferred from an earlier aborted flush.
pub fn flush_deferred(ctx: &Ctx<'_>) -> Result<()> {
    let host = host(ctx)?;
    graph::flush_deferred(host);
    finish(ctx, qjs::JS_UNDEFINED).map(drop)
}

/// Reports whether the paint phase is running.
pub fn is_painting(ctx: &Ctx<'_>) -> Result<bool> {
    let host = host(ctx)?;
    // SAFETY: a short graph access on the owning thread.
    Ok(unsafe { reactive::graph(host.0) }.is_painting())
}

/// Returns and clears the paint write rejection flag.
pub fn take_paint_blocked(ctx: &Ctx<'_>) -> Result<bool> {
    let host = host(ctx)?;
    // SAFETY: a short graph access on the owning thread.
    Ok(unsafe { reactive::graph(host.0) }.take_paint_blocked())
}

/// Runs a callback without tracking reads.
pub fn untracked<R>(ctx: &Ctx<'_>, callback: impl FnOnce() -> R) -> Result<R> {
    Ok(reactive::untracked_with(host(ctx)?.0, callback))
}

/// Batches writes before draining the round.
pub fn batch<R>(ctx: &Ctx<'_>, callback: impl FnOnce() -> R) -> Result<R> {
    let value = reactive::batch_with(host(ctx)?.0, callback);
    finish(ctx, qjs::JS_UNDEFINED)?;
    Ok(value)
}

fn owner_at(ctx: &Ctx<'_>, id: u32) -> Result<Option<Owner>> {
    let vm = state(ctx)?;
    // SAFETY: a short graph access on the owning thread.
    let (graph, identity) = unsafe { (&(*vm).graph, (*vm).identity) };
    Ok(graph.is_live_owner(id).then(|| Owner {
        runtime: identity,
        id,
        generation: graph.generation(id),
    }))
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
pub fn owner_handle(ctx: &Ctx<'_>) -> Result<Option<Owner>> {
    let vm = state(ctx)?;
    // SAFETY: copying the owner index ends the borrow before checking its generation.
    let id = unsafe { (*vm).graph.owner() };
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
pub fn dispose_owner(ctx: &Ctx<'_>, owner: Owner) -> Result<()> {
    let raw = reactive::dispose_owner(host(ctx)?.0, live_owner(ctx, owner)?);
    finish(ctx, raw).map(drop)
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

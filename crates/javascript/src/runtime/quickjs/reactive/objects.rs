//! QuickJS class registration helpers, exception/boundary routing, and JS object wrappers.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct Classes {
    pub(super) signal: qjs::JSClassID,
    pub(super) memo: qjs::JSClassID,
    pub(super) resource: qjs::JSClassID,
    pub(super) selector: qjs::JSClassID,
    pub(super) loading: qjs::JSClassID,
}

/// The graph of `cx`.
///
/// # Safety
///
/// `cx` has an installed VM state, and the caller holds no
/// other reference to the graph.
#[inline]
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe fn graph<'a>(cx: *mut JsContext) -> &'a mut Graph {
    // SAFETY: as the caller promises.
    unsafe { r::Backend::graph(JsBackend(cx)) }
}

/// Packs a node id and its generation into an opaque pointer (never null:
/// generations start at 1).
#[cfg(target_pointer_width = "64")]
pub(super) fn pack(id: u32, generation: u32) -> *mut c_void {
    ptr::without_provenance_mut(((generation as usize) << 32) | id as usize)
}

#[cfg(target_pointer_width = "64")]
pub(super) fn unpack(p: *mut c_void) -> (u32, u32) {
    let v = p.addr();
    let bytes = v.to_le_bytes();
    (
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
    )
}

/// The bits of a generation an opaque pointer keeps.
#[cfg(target_pointer_width = "64")]
pub(super) const GENERATION_MASK: u32 = u32::MAX;

/// 32-bit pointers (WebAssembly) hold 20 bits of id and the low 11 bits of
/// the generation, under a set top bit (never null). Stale handles are
/// still caught unless a node was reused a multiple of 2048 times.
#[cfg(target_pointer_width = "32")]
pub(super) const GENERATION_MASK: u32 = 0x7ff;

#[cfg(target_pointer_width = "32")]
pub(super) fn pack(id: u32, generation: u32) -> *mut c_void {
    debug_assert!(id < 1 << 20, "node ids fit in 20 bits");
    ((1 << 31) | ((generation & GENERATION_MASK) << 20) | (id & 0xf_ffff)) as usize as *mut c_void
}

#[cfg(target_pointer_width = "32")]
pub(super) fn unpack(p: *mut c_void) -> (u32, u32) {
    let v = p as usize as u32;
    (v & 0xf_ffff, (v >> 20) & GENERATION_MASK)
}

/// An exception of a JS call: kept as the round's error (the first wins).
#[expect(unsafe_code, reason = "an exception is pending")]
pub(super) fn take_exception(cx: *mut JsContext) {
    // SAFETY: an exception is pending.
    let exception = unsafe { qjs::JS_GetException(cx) };
    // SAFETY: the exception is a live value on this context.
    if unsafe { qjs::JS_IsUncatchableError(exception) } || should_abort(cx) {
        keep_abort(cx, exception);
    } else {
        keep_error(cx, exception);
    }
}

pub(in crate::runtime::quickjs) fn should_abort(cx: *mut JsContext) -> bool {
    r::Backend::should_abort(JsBackend(cx))
}

#[expect(
    unsafe_code,
    reason = "checks abort flag through owned_context on the live VM thread"
)]
pub(crate) fn context_should_abort(ctx: &Ctx<'_>) -> bool {
    opaque::owned_context(ctx).is_some_and(|vm| {
        // SAFETY: `owned_context` validated `vm` as the live primary context state.
        unsafe { (*vm).execution.should_abort() }
    })
}

#[expect(
    unsafe_code,
    reason = "the VM owns the exception and the execution state on this thread"
)]
pub(super) fn keep_abort(cx: *mut JsContext, exception: JsValue) {
    // SAFETY: the VM owns the exception and the execution state on this thread.
    unsafe {
        let execution = &(*opaque::of_context(cx)).execution;
        execution.interrupted.set(true);
        qjs::JS_SetUncatchableError(cx, exception);
        let exception = if qjs::JS_IsUncatchableError(exception) {
            exception
        } else {
            crate::runtime::quickjs::ffi_counters::free_value(cx, exception);
            abort_error(cx, c"interrupted")
        };
        let previous = graph(cx).data.error.replace(exception);
        if let Some(previous) = previous {
            crate::runtime::quickjs::ffi_counters::free_value(cx, previous);
        }
    }
}

/// Keeps `exception` (owned) as the round's error, unless one is kept.
#[expect(unsafe_code, reason = "no other reference to the graph is live here")]
pub(super) fn keep_error(cx: *mut JsContext, exception: JsValue) {
    // SAFETY: no other reference to the graph is live here.
    let g = unsafe { graph(cx) };
    if g.data.error.is_none() {
        g.data.error = Some(exception);
    } else {
        // SAFETY: ours.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, exception) };
    }
}

/// Error boundary `boundary` (its signal, owned) caught `exception`
/// (owned): it shows it once no computation runs. The first a boundary
/// catches wins: the fallback replaces what failed after.
#[expect(unsafe_code, reason = "a short borrow; strict equality runs no JS")]
pub(super) fn catch(cx: *mut JsContext, boundary: JsValue, exception: JsValue) {
    // SAFETY: a short borrow; strict equality runs no JS.
    let g = unsafe { graph(cx) };
    let known = g.data.caught.iter().any(|&(b, _)| {
        // SAFETY: this compares two live values without invoking JS.
        unsafe { qjs::JS_IsStrictEqual(cx, b, boundary) }
    });
    if known {
        // SAFETY: ours.
        unsafe {
            crate::runtime::quickjs::ffi_counters::free_value(cx, boundary);
            crate::runtime::quickjs::ffi_counters::free_value(cx, exception);
        }
    } else {
        g.data.caught.push((boundary, exception));
    }
}

/// The error boundary (its signal, owned) of what owner `owner` (from
/// [`owner_handle`]) runs, if it is still live and under one.
#[expect(unsafe_code, reason = "short borrows")]
pub(crate) fn boundary_of(cx: *mut JsContext, (owner, generation): (u32, u32)) -> Option<JsValue> {
    // SAFETY: short borrows.
    let g = unsafe { graph(cx) };
    if !g.is_live_owner(owner) || !g.live(owner, generation, u32::MAX) {
        return None;
    }
    let key = g.data.boundary_key;
    find(cx, g.context_of(owner), key)
}

/// The current owner and its generation, for [`boundary_of`] later
/// (`NONE` without one).
#[expect(unsafe_code, reason = "a short borrow")]
pub(crate) fn owner_handle(cx: *mut JsContext) -> (u32, u32) {
    // SAFETY: a short borrow.
    let g = unsafe { graph(cx) };
    let owner = g.owner();
    if g.is_live_owner(owner) {
        (owner, g.generation(owner))
    } else {
        (r::NONE, 0)
    }
}

/// Routes an owned `exception` for `owner` to abort state, an enclosing error boundary,
/// downstream async memo observers (when `async_memo` is supplied), or the round's error slot.
///
/// # Safety
///
/// `cx` is the live primary context and `exception` is an owned value on it.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on owned exception values on the live context"
)]
pub(super) unsafe fn route_exception_for_owner(
    cx: *mut JsContext,
    owner: (u32, u32),
    exception: JsValue,
    async_memo: Option<(JsBackend, r::AsyncToken)>,
) {
    // SAFETY: caller guarantees `cx` is live and `exception` is owned on it.
    unsafe {
        if qjs::JS_IsUncatchableError(exception) || should_abort(cx) {
            keep_abort(cx, exception);
        } else if let Some(boundary) = boundary_of(cx, owner) {
            catch(cx, boundary, exception);
        } else if let Some((host, token)) = async_memo
            && graph(cx).is_memo_with_observers(token.id, token.generation)
        {
            let old = graph(cx)
                .data
                .async_errors
                .insert((token.id, token.generation), exception);
            if let Some(old) = old {
                crate::runtime::quickjs::ffi_counters::free_value(cx, old);
            }
            r::propagate_async_error(host, token.id, token.generation);
        } else {
            keep_error(cx, exception);
        }
    }
}

/// Hands a pending property getter exception to the active boundary.
#[expect(unsafe_code, reason = "an exception is pending on this context")]
pub(super) fn catch_pending_at(cx: *mut JsContext, boundary: JsValue) {
    // SAFETY: an exception is pending on this context.
    unsafe {
        let exception = qjs::JS_GetException(cx);
        if qjs::JS_IsUncatchableError(exception) || should_abort(cx) {
            keep_abort(cx, exception);
        } else {
            catch(
                cx,
                crate::runtime::quickjs::ffi_counters::dup_value(cx, boundary),
                exception,
            );
        }
    }
}

/// Shows what error boundaries caught: each boundary's signal is set to
/// `[error]`, which runs it again (its fallback may fail in turn, for the
/// boundary above).
#[expect(unsafe_code, reason = "a short borrow")]
pub(super) fn deliver_caught(cx: *mut JsContext) {
    const MAX_BOUNDARY_ROUNDS: usize = 256;
    for round in 0..=MAX_BOUNDARY_ROUNDS {
        // SAFETY: a short borrow.
        let caught = std::mem::take(&mut unsafe { graph(cx) }.data.caught);
        if caught.is_empty() {
            return;
        }
        if round == MAX_BOUNDARY_ROUNDS {
            for (boundary, error) in caught {
                // SAFETY: Both values are owned by this delivery.
                unsafe {
                    crate::runtime::quickjs::ffi_counters::free_value(cx, boundary);
                    crate::runtime::quickjs::ffi_counters::free_value(cx, error);
                }
            }
            // SAFETY: Report directly to the caller so a boundary cannot catch its own limit.
            unsafe {
                qjs::JS_ThrowInternalError(cx, c"too many reactive error boundary resets".as_ptr());
                keep_error(cx, qjs::JS_GetException(cx));
            }
            return;
        }
        r::flush_with(JsBackend(cx), || {
            for (boundary, error) in caught {
                let mut items = [error];
                // SAFETY: the array takes the error.
                let wrapped = unsafe { qjs::JS_NewArrayFrom(cx, 1, items.as_mut_ptr()) };
                // SAFETY: the array constructor consumes the error even on failure.
                if unsafe { qjs::JS_IsException(wrapped) } {
                    take_exception(cx);
                } else if should_abort(cx) {
                    // SAFETY: the array is owned here and is no longer needed.
                    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, wrapped) };
                } else {
                    set_signal(cx, boundary, wrapped);
                }
                // SAFETY: ours.
                unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, boundary) };
            }
        });
    }
}

/// Calls `f` with `args`, keeping an exception as the round's error.
/// `Err` when it threw.
#[expect(
    clippy::cast_possible_truncation,
    reason = "native reactive callbacks receive at most one argument"
)]
#[expect(
    unsafe_code,
    reason = "f and args are live values; the call may re-enter the"
)]
pub(super) fn call(cx: *mut JsContext, f: JsValue, args: &mut [JsValue]) -> Result<JsValue, ()> {
    // SAFETY: `f` and `args` are live values; the call may re-enter the
    // graph, which holds no reference here.
    let r = unsafe { qjs::JS_Call(cx, f, UNDEFINED, args.len() as c_int, args.as_mut_ptr()) };
    // SAFETY: inline tag check.
    if unsafe { qjs::JS_IsException(r) } {
        take_exception(cx);
        Err(())
    } else {
        Ok(r)
    }
}

// --- The JS objects -------------------------------------------------------

/// The node a signal or memo object names, if it is still live.
///
/// # Safety
///
/// `cx` is the live primary context and `obj` is a borrowed value on it.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe fn node_of(
    cx: *mut JsContext,
    obj: JsValue,
    class: qjs::JSClassID,
) -> Option<u32> {
    // SAFETY: an object of `class` holds a packed handle.
    let p = unsafe { qjs::JS_GetOpaque(obj, class) };
    if p.is_null() {
        return None;
    }
    let (id, generation) = unpack(p);
    // SAFETY: The packed handle was read from this context and the graph borrow is short.
    unsafe { graph(cx) }
        .live(id, generation, GENERATION_MASK)
        .then_some(id)
}

/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn signal_call(
    cx: *mut JsContext,
    func: JsValue,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _flags: c_int,
) -> JsValue {
    // SAFETY: The callback runs on the context with the registered classes.
    let classes = unsafe { graph(cx) }.data.classes;
    let id =
        // SAFETY: The callable object belongs to this context and no graph borrow is held.
        unsafe { node_of(cx, func, classes.signal).or_else(|| node_of(cx, func, classes.memo)) };
    match id {
        Some(id) => {
            // If this memo holds a stored async rejection and its actual upstream dependencies
            // are not invalidated, re-throw it to the reader's ErrorBoundary without re-triggering
            // the async fetcher (unless probing pending state).
            // SAFETY: short borrow of the installed graph on `cx`.
            let err_candidate = unsafe {
                let g = graph(cx);
                if !g.is_probing_pending() && g.kind(id) == Kind::Memo {
                    let generation = g.generation(id);
                    g.data
                        .async_errors
                        .contains_key(&(id, generation))
                        .then_some(generation)
                } else {
                    None
                }
            };
            let stored_err = if let Some(generation) = err_candidate {
                if !r::is_dependency_invalidated(JsBackend(cx), id) {
                    // SAFETY: re-borrow after `is_dependency_invalidated`, which may run upstream memos.
                    unsafe {
                        let g = graph(cx);
                        if g.live(id, generation, GENERATION_MASK) {
                            g.data
                                .async_errors
                                .get(&(id, generation))
                                .map(|&e| crate::runtime::quickjs::ffi_counters::dup_value(cx, e))
                        } else {
                            None
                        }
                    }
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(err) = stored_err {
                // Still track dependency so upstream writes wake the reader to recover,
                // without re-triggering the failed async fetcher.
                // SAFETY: short borrow of graph; any displaced value is freed after the borrow ends.
                let old = unsafe {
                    let g = graph(cx);
                    g.track_node(id);
                    if g.data.running > 0 {
                        let dup = crate::runtime::quickjs::ffi_counters::dup_value(cx, err);
                        g.data.propagating_async_error.replace(dup)
                    } else {
                        None
                    }
                };
                if let Some(old) = old {
                    // SAFETY: `old` was owned by `propagating_async_error` on `cx`.
                    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, old) };
                }
                // SAFETY: `err` is an owned value on `cx`.
                return unsafe { qjs::JS_Throw(cx, err) };
            }
            match r::read_outcome(JsBackend(cx), id) {
                r::ReadOutcome::Value(value) => finish(cx, value),
                r::ReadOutcome::Suspended => {
                    // SAFETY: `suspended_sentinel` is a live graph-owned object on `cx`.
                    unsafe {
                        let sentinel = crate::runtime::quickjs::ffi_counters::dup_value(
                            cx,
                            graph(cx).data.suspended_sentinel,
                        );
                        qjs::JS_Throw(cx, sentinel)
                    }
                }
            }
        }
        None => UNDEFINED,
    }
}

/// Returns `value`, or throws the error a round kept.
#[expect(
    unsafe_code,
    reason = "inline checks of a live result from this context"
)]
pub(in crate::runtime::quickjs) fn finish(cx: *mut JsContext, value: JsValue) -> JsValue {
    // SAFETY: inline checks of a live result from this context.
    if unsafe { qjs::JS_IsException(value) } {
        return value;
    }
    // SAFETY: short borrows of the installed graph.
    unsafe {
        let g = graph(cx);
        if g.in_round() {
            return value;
        }
        g.reset_runs();
        if g.data.running == 0 && !g.data.caught.is_empty() {
            deliver_caught(cx);
        }
        let error = graph(cx).data.error.take();
        if let Some(error) = error {
            crate::runtime::quickjs::ffi_counters::free_value(cx, value);
            return qjs::JS_Throw(cx, error);
        }
        if should_abort(cx) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, value);
            return throw_abort(cx);
        }
        value
    }
}

#[expect(
    unsafe_code,
    reason = "the context and its execution state are live on the VM thread"
)]
pub(super) fn throw_abort(cx: *mut JsContext) -> JsValue {
    // SAFETY: the context and its execution state are live on the VM thread.
    unsafe {
        let execution = &(*opaque::of_context(cx)).execution;
        execution.interrupted.set(true);
        let message = if execution.exhausted() {
            c"out of memory"
        } else {
            c"interrupted"
        };
        qjs::JS_Throw(cx, abort_error(cx, message))
    }
}

#[expect(
    unsafe_code,
    reason = "allocation and exception handling take place on this live context"
)]
pub(super) fn abort_error(cx: *mut JsContext, message: &CStr) -> JsValue {
    // SAFETY: allocation and exception handling take place on this live context.
    unsafe {
        qjs::JS_ThrowInternalError(cx, message.as_ptr());
        let error = qjs::JS_GetException(cx);
        qjs::JS_SetUncatchableError(cx, error);
        error
    }
}

#[expect(unsafe_code, reason = "the native call owns the VM's live context")]
pub(super) fn exhausted(cx: *mut JsContext) -> bool {
    // SAFETY: the native call owns the VM's live context.
    unsafe { (*opaque::of_context(cx)).execution.exhausted() }
}

/// # Safety
///
/// QuickJS calls this once for the object with its owning runtime.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    let Some(state) = opaque::of_runtime(rt) else {
        return;
    };
    // SAFETY: the runtime owns the live registered state. No QuickJS release
    // occurs while borrowing the graph.
    let held = unsafe {
        let g = &mut (*state).graph;
        let class = qjs::JS_GetClassID(obj);
        let pointer = qjs::JS_GetOpaque(obj, class);
        if pointer.is_null() {
            return;
        }
        let (id, generation) = unpack(pointer);
        if !g.live(id, generation, GENERATION_MASK) {
            return;
        }
        g.drop_handle(id)
    };
    if let Some(held) = held {
        release_held(held, rt);
    }
}

/// # Safety
///
/// QuickJS calls this with a live object and mark function on its owning runtime.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn gc_mark(
    rt: *mut qjs::JSRuntime,
    obj: JsValue,
    mark: qjs::JS_MarkFunc,
) {
    let Some(state) = opaque::of_runtime(rt) else {
        return;
    };
    // SAFETY: the object and the registered state belong to this GC. A live
    // memo's values are graph roots, so only trace values the handle owns.
    let (value, equals) = unsafe {
        let g = &(*state).graph;
        let pointer = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj));
        if pointer.is_null() {
            return;
        }
        let (id, generation) = unpack(pointer);
        if !g.live(id, generation, GENERATION_MASK) || !g.held_by_handle(id) {
            return;
        }
        (*g.value(id), g.custom_equals(id).copied())
    };
    // SAFETY: these are live values from the object being marked.
    unsafe {
        qjs::JS_MarkValue(rt, value, mark);
        if let Some(equals) = equals {
            qjs::JS_MarkValue(rt, equals, mark);
        }
    }
}

/// Allocates a callable object or returns the pending exception.
///
/// # Safety
///
/// `cx` is live and `class` is registered on its runtime.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe fn new_object(
    cx: *mut JsContext,
    class: qjs::JSClassID,
) -> Result<JsValue, JsValue> {
    // SAFETY: the class is registered on this live context.
    unsafe {
        let obj = qjs::JS_NewObjectClass(cx, class);
        if qjs::JS_IsException(obj) {
            Err(obj)
        } else {
            Ok(obj)
        }
    }
}

#[expect(
    unsafe_code,
    reason = "this object belongs to the installed context and has no opaque yet"
)]
pub(super) fn attach(cx: *mut JsContext, obj: JsValue, id: u32) -> Result<JsValue, JsValue> {
    // SAFETY: this object belongs to the installed context and has no opaque yet.
    unsafe {
        let generation = graph(cx).generation(id);
        #[cfg(target_pointer_width = "32")]
        if id >= 1 << 20 {
            crate::runtime::quickjs::ffi_counters::free_value(cx, obj);
            return Err(qjs::JS_ThrowRangeError(
                cx,
                c"reactive slot limit exceeded".as_ptr(),
            ));
        }
        if qjs::JS_SetOpaque(obj, pack(id, generation)) == 0 {
            Ok(obj)
        } else {
            crate::runtime::quickjs::ffi_counters::free_value(cx, obj);
            Err(qjs::JS_ThrowInternalError(
                cx,
                c"reactive class initialization failed".as_ptr(),
            ))
        }
    }
}

#[expect(
    unsafe_code,
    reason = "the inputs are owned values and the signal class is registered"
)]
pub(super) fn signal_object(
    cx: *mut JsContext,
    value: JsValue,
    equals: Equals<JsValue>,
) -> JsValue {
    // SAFETY: the inputs are owned values and the signal class is registered.
    unsafe {
        let class = graph(cx).data.classes.signal;
        let id = graph(cx).signal(value, equals);
        match new_object(cx, class).and_then(|obj| attach(cx, obj, id)) {
            Ok(obj) => obj,
            Err(exception) => {
                let held = graph(cx).drop_handle(id);
                if let Some(held) = held {
                    release_held(held, qjs::JS_GetRuntime(cx));
                }
                exception
            }
        }
    }
}

#[expect(
    unsafe_code,
    reason = "all values belong to this runtime and have left the graph"
)]
pub(in crate::runtime::quickjs) fn release_held(held: r::Held<JsBackend>, rt: *mut qjs::JSRuntime) {
    let r::Held {
        value,
        func,
        equals,
        context,
    } = held;
    // SAFETY: all values belong to this runtime and have left the graph.
    unsafe {
        for value in std::iter::once(value).chain(equals) {
            crate::runtime::quickjs::ffi_counters::free_value_rt(rt, value);
        }
        if let Some(func) = func {
            match func {
                JsFunc::Script(script) => {
                    crate::runtime::quickjs::ffi_counters::free_value_rt(rt, script)
                }
                JsFunc::Binding(binding) => {
                    crate::runtime::quickjs::ffi_counters::free_atom_rt(rt, binding.name);
                    crate::runtime::quickjs::ffi_counters::free_value_rt(rt, binding.target);
                    crate::runtime::quickjs::ffi_counters::free_value_rt(rt, binding.getter);
                }
                JsFunc::SelectorDriver(weak) => drop(weak),
            }
        }
    }
    drop(context);
}

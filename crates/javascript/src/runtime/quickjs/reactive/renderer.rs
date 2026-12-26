//! Renderer-facing reactive bindings, signals, memos, owners, and resource helpers.

use super::*;

// --- For the renderer -------------------------------------------------------

/// Makes a render effect running `func` (owned) under the current owner,
/// runs it, and returns the value of that first run (owned).
#[expect(
    unsafe_code,
    reason = "the computation may have been disposed and reused while running"
)]
pub(crate) fn render_effect(cx: *mut JsContext, func: JsValue) -> JsValue {
    let (id, generation) = run_render_effect(cx, func);
    // SAFETY: the computation may have been disposed and reused while running.
    unsafe {
        let graph = graph(cx);
        if graph.live(id, generation, u32::MAX) {
            crate::runtime::quickjs::ffi_counters::dup_value(cx, *graph.value(id))
        } else {
            UNDEFINED
        }
    }
}

#[expect(
    unsafe_code,
    reason = "the graph is installed and we end its borrow before executing JS"
)]
pub(in crate::runtime::quickjs) fn run_render_effect(
    cx: *mut JsContext,
    run: JsValue,
) -> (u32, u32) {
    // SAFETY: the graph is installed and we end its borrow before executing JS.
    let g = unsafe { graph(cx) };
    let gone = g.owner() == r::DISPOSED;
    let id = g.computation(Kind::Effect, run.into(), UNDEFINED);
    let generation = g.generation(id);
    if gone {
        r::dispose(JsBackend(cx), id);
    } else {
        r::update_computation(JsBackend(cx), id);
    }
    (id, generation)
}

#[expect(
    unsafe_code,
    reason = "bridges a live QuickJS binding callback onto checked safe wrappers"
)]
pub(super) unsafe fn call_safe_binding(
    cx: *mut JsContext,
    target: JsValue,
    name: qjs::JSAtom,
    getter: JsValue,
    apply: BindingApply,
) -> JsValue {
    let Some(non_null) = ptr::NonNull::new(cx) else {
        return qjs::JS_EXCEPTION;
    };
    // SAFETY: `cx` is the live primary QuickJS context on its owning thread.
    let ctx = unsafe { Ctx::from_raw(non_null) };
    let Some(state) = opaque::owned_context(&ctx) else {
        return qjs::JS_EXCEPTION;
    };
    // SAFETY: `target` is a live borrowed JSValue on `cx`; `JS_DupValue` acquires an owned
    // wrapper dropped before returning to QuickJS.
    let target_val = unsafe {
        Value::from_raw(
            ctx.clone(),
            crate::runtime::quickjs::ffi_counters::dup_value(cx, target),
        )
    };
    // SAFETY: `getter` is a live borrowed JSValue on `cx`; `JS_DupValue` acquires an owned
    // wrapper dropped before returning to QuickJS.
    let getter_val = unsafe {
        Value::from_raw(
            ctx.clone(),
            crate::runtime::quickjs::ffi_counters::dup_value(cx, getter),
        )
    };
    let outcome = match apply {
        BindingApply::Owned(apply) => {
            // SAFETY: `state` is the live `VmOpaque` validating this primary context.
            let registry = unsafe { std::rc::Rc::clone(&(*state).handles) };
            // SAFETY: `name` is live for the duration of this binding call; `JS_DupAtom` acquires
            // an owned reference tracked inside `GcAtom`.
            let duped_atom = unsafe { crate::runtime::quickjs::ffi_counters::dup_atom(cx, name) };
            super::super::kernel::GcAtom::from_owned_raw(registry, cx, duped_atom)
                .and_then(|atom| apply(&ctx, target_val, atom, getter_val))
        }
        BindingApply::Borrowed(apply) => {
            // SAFETY: `state` is the live `VmOpaque` validating this primary context.
            let (runtime_id, revoked) =
                unsafe { ((*state).handles.runtime_id(), (*state).handles.is_revoked()) };
            if revoked {
                Err(rquickjs::Exception::throw_type(&ctx, "runtime is closed"))
            } else {
                // SAFETY: `reactive::FunctionGuard` holds an owned `dup_atom` of `name` across
                // the entire `call_safe_binding` frame, even if JS re-entrantly disposes the
                // binding's owner and triggers GC.
                let atom =
                    unsafe { super::super::kernel::BorrowedAtom::from_raw(runtime_id, name) };
                apply(&ctx, target_val, atom, getter_val)
            }
        }
    };
    match outcome {
        Ok(()) => UNDEFINED,
        Err(error) => {
            // SAFETY: check whether QuickJS already has a pending exception on `cx`.
            if !unsafe { qjs::JS_HasException(cx) } {
                let message = error.to_string();
                let _ = rquickjs::Exception::throw_type(&ctx, &message);
            }
            qjs::JS_EXCEPTION
        }
    }
}

#[expect(
    unsafe_code,
    reason = "registers a safe property binding under the active reactive owner"
)]
pub(crate) fn bind_safe(
    cx: *mut JsContext,
    target: JsValue,
    name: qjs::JSAtom,
    getter: JsValue,
    apply: SafeApplyBinding,
) {
    // SAFETY: `cx` is live, `target`/`getter`/`name` belong to `cx`, and the graph owns duplicates.
    let func = unsafe {
        JsFunc::Binding(Binding {
            target: crate::runtime::quickjs::ffi_counters::dup_value(cx, target),
            getter: crate::runtime::quickjs::ffi_counters::dup_value(cx, getter),
            name: crate::runtime::quickjs::ffi_counters::dup_atom(cx, name),
            apply: BindingApply::Owned(apply),
        })
    };
    r::render_binding(JsBackend(cx), func);
}

#[expect(
    unsafe_code,
    reason = "registers a safe property binding with a borrowed atom under the active reactive owner"
)]
pub(crate) fn bind_safe_borrowed(
    cx: *mut JsContext,
    target: JsValue,
    name: qjs::JSAtom,
    getter: JsValue,
    apply: SafeApplyBorrowedBinding,
) {
    // SAFETY: `cx` is live, `target`/`getter`/`name` belong to `cx`, and the graph owns duplicates.
    let func = unsafe {
        JsFunc::Binding(Binding {
            target: crate::runtime::quickjs::ffi_counters::dup_value(cx, target),
            getter: crate::runtime::quickjs::ffi_counters::dup_value(cx, getter),
            name: crate::runtime::quickjs::ffi_counters::dup_atom(cx, name),
            apply: BindingApply::Borrowed(apply),
        })
    };
    r::render_binding(JsBackend(cx), func);
}

/// A new signal object holding `value` (borrowed).
#[expect(unsafe_code, reason = "borrowed arguments, as signal takes them")]
pub(crate) fn new_signal(cx: *mut JsContext, value: JsValue) -> JsValue {
    let mut args = [value];
    // SAFETY: borrowed arguments, as `signal` takes them.
    unsafe { signal(cx, UNDEFINED, 1, args.as_mut_ptr()) }
}

/// The class of resource objects (`crate::resource`).
#[expect(unsafe_code, reason = "Copy the class ID from the installed context")]
pub(crate) fn resource_class(cx: *mut JsContext) -> qjs::JSClassID {
    // SAFETY: Copy the class ID from the installed context.
    unsafe { graph(cx) }.data.classes.resource
}

/// The class of selector objects (`crate::selector`).
#[expect(unsafe_code, reason = "Copy the class ID from the installed context")]
pub(in crate::runtime::quickjs) fn selector_class(cx: *mut JsContext) -> qjs::JSClassID {
    // SAFETY: Copy the class ID from the installed context.
    unsafe { graph(cx) }.data.classes.selector
}

/// The class of `<Loading>` state objects (`crate::loading`).
#[expect(unsafe_code, reason = "Copy the class ID from the installed context")]
pub(in crate::runtime::quickjs) fn loading_class(cx: *mut JsContext) -> qjs::JSClassID {
    // SAFETY: Copy the class ID from the installed context.
    unsafe { graph(cx) }.data.classes.loading
}

/// Looks up the nearest enclosing `<Loading>` boundary handle for node `(id, generation)`.
#[expect(unsafe_code, reason = "short borrow of the installed graph")]
pub(in crate::runtime::quickjs) fn loading_boundary_of(
    cx: *mut JsContext,
    id: u32,
    generation: u32,
) -> Option<JsValue> {
    // SAFETY: short borrow of the installed graph.
    let g = unsafe { graph(cx) };
    if !g.live(id, generation, u32::MAX) {
        return None;
    }
    let key = g.data.loading_key;
    find(cx, g.context_of(id), key)
}

/// Routes a pending QuickJS exception to the active error boundary or round error.
#[expect(unsafe_code, reason = "an exception is pending on this live context")]
pub(in crate::runtime::quickjs) fn route_current_exception(cx: *mut JsContext) {
    let owner = owner_handle(cx);
    // SAFETY: an exception is pending on `cx`.
    unsafe {
        let exception = qjs::JS_GetException(cx);
        route_exception_for_owner(cx, owner, exception, None);
    }
}

/// Whether the current graph already recorded an error or abort.
#[expect(unsafe_code, reason = "short borrow of the installed graph")]
pub(in crate::runtime::quickjs) fn has_pending_round_error(cx: *mut JsContext) -> bool {
    // SAFETY: short borrow of the installed graph.
    unsafe { graph(cx) }.data.error.is_some() || should_abort(cx)
}

/// Registers `f` (owned) to run before the current owner runs again or is
/// disposed (freed at once with no owner).
#[expect(
    unsafe_code,
    reason = "The context owns the graph and this access runs no JS"
)]
pub(crate) fn add_cleanup(cx: *mut JsContext, f: JsValue) {
    // SAFETY: The context owns the graph and this access runs no JS.
    if let Err(JsCleanup::Script(f)) = unsafe { graph(cx) }.on_cleanup(JsCleanup::Script(f)) {
        // SAFETY: The failed registration returned ownership of the cleanup.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, f) };
    }
}

/// Writes `value` (owned) to signal object `obj` (does nothing for a dead
/// one).
#[expect(
    unsafe_code,
    reason = "Copy the class ID and validate the borrowed signal without throwing"
)]
pub(crate) fn set_signal(cx: *mut JsContext, obj: JsValue, value: JsValue) {
    // SAFETY: Copy the class ID and validate the borrowed signal without throwing.
    let id = unsafe {
        let class = graph(cx).data.classes.signal;
        node_of(cx, obj, class)
    };
    if let Some(id) = id {
        r::write(JsBackend(cx), id, value);
    } else {
        // SAFETY: This call owns the unused value.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, value) };
    }
}

/// The number signal object `obj` holds (untracked), if it holds one.
#[expect(
    unsafe_code,
    reason = "an inline check and a conversion of a live value"
)]
pub(crate) fn peek_number(cx: *mut JsContext, obj: JsValue) -> Option<f64> {
    let v = peek(cx, obj);
    // SAFETY: an inline check and a conversion of a live value.
    unsafe {
        if !qjs::JS_IsNumber(v) {
            return None;
        }
        let mut n = 0f64;
        qjs::JS_ToFloat64(cx, &mut n, v);
        Some(n)
    }
}

/// The current value of signal object `obj` (borrowed; untracked), if live.
#[expect(unsafe_code, reason = "Copy the class ID from the installed context")]
pub(crate) fn peek(cx: *mut JsContext, obj: JsValue) -> JsValue {
    // SAFETY: Copy the class ID from the installed context.
    let class = unsafe { graph(cx) }.data.classes.signal;
    // SAFETY: The object is live and no graph borrow is held.
    match unsafe { node_of(cx, obj, class) } {
        // SAFETY: The brand and generation were validated immediately above.
        Some(id) => *unsafe { graph(cx) }.value(id),
        None => UNDEFINED,
    }
}

/// Makes a memo of `func` (owned) under the current owner and returns its
/// object.
pub(crate) fn memo(cx: *mut JsContext, func: JsValue, equals_truthy: bool) -> JsValue {
    let equals = if equals_truthy {
        Equals::Truthiness
    } else {
        Equals::Default
    };
    make_memo(cx, func, UNDEFINED, equals)
}

/// Makes an eager, active-pinned memo for UI boundaries (such as `ErrorBoundary`)
/// that must mount immediately and respond to internal boundary signals even
/// when read outside an enclosing render effect.
#[expect(
    unsafe_code,
    reason = "the class is registered and the values are owned by this call"
)]
pub(crate) fn memo_pinned(cx: *mut JsContext, func: JsValue) -> JsValue {
    // SAFETY: the class is registered and the values are owned by this call.
    unsafe {
        let class = graph(cx).data.classes.memo;
        let obj = match new_object(cx, class) {
            Ok(obj) => obj,
            Err(exception) => {
                crate::runtime::quickjs::ffi_counters::free_value(cx, func);
                return exception;
            }
        };
        let g = graph(cx);
        let gone = g.owner() == r::DISPOSED;
        let id = g.computation(Kind::Memo, func.into(), UNDEFINED);
        g.set_equals(id, Equals::Default);
        let obj = match attach(cx, obj, id) {
            Ok(obj) => obj,
            Err(exception) => {
                r::rollback_computation(JsBackend(cx), id);
                return exception;
            }
        };
        let g = graph(cx);
        g.set_handle(id);
        g.pin_active(id);
        if gone {
            r::dispose(JsBackend(cx), id);
        } else {
            r::update_computation(JsBackend(cx), id);
            if exhausted(cx) {
                r::rollback_computation(JsBackend(cx), id);
                crate::runtime::quickjs::ffi_counters::free_value(cx, obj);
                let error = graph(cx).data.error.take();
                if let Some(error) = error {
                    crate::runtime::quickjs::ffi_counters::free_value(cx, error);
                }
                return throw_abort(cx);
            }
        }
        obj
    }
}

/// Configures how out-of-round reactive writes schedule their flush.
#[expect(
    unsafe_code,
    reason = "short borrow of the installed graph on its owning thread"
)]
pub(crate) fn set_flush_mode(cx: *mut JsContext, mode: FlushMode) {
    // SAFETY: short borrow of the installed graph on its owning thread.
    unsafe { graph(cx) }.data.flush_mode = mode;
}

/// Drains pending memo updates and effects synchronously.
pub(crate) fn flush_now(cx: *mut JsContext) {
    r::flush(JsBackend(cx));
}

/// Runs `f` with writes auto-batched, then drains pending updates and effects synchronously.
pub(crate) fn flush_with<R>(cx: *mut JsContext, f: impl FnOnce() -> R) -> R {
    r::flush_with(JsBackend(cx), f)
}

/// Runs `f` with no listener (untracked).
pub(crate) fn untracked_with<R>(cx: *mut JsContext, f: impl FnOnce() -> R) -> R {
    r::untracked(JsBackend(cx), f)
}

/// Runs `f` in a new root owner, under the current one (context passes
/// through it); returns the root and `f`'s result. The root is disposed
/// with [`dispose_owner`].
pub(crate) fn with_root<R>(cx: *mut JsContext, f: impl FnOnce() -> R) -> (u32, R) {
    r::with_root(JsBackend(cx), f)
}

/// Runs `f` under an existing owner, without making an independent root.
pub(crate) fn with_owner<R>(cx: *mut JsContext, owner: u32, f: impl FnOnce() -> R) -> R {
    r::with_owner(JsBackend(cx), owner, f)
}

/// [`with_root`] as if run under `owner`, inheriting its context.
pub(crate) fn with_root_under<R>(
    cx: *mut JsContext,
    owner: u32,
    f: impl FnOnce() -> R,
) -> (u32, R) {
    r::with_root_under(JsBackend(cx), owner, f)
}

/// Disposes owner `id` (a root from [`with_root`]), untracked, surfacing any
/// cleanup or abort error immediately even inside an active reactive round.
#[expect(
    unsafe_code,
    reason = "short borrow of the installed graph on its owner thread"
)]
pub(crate) fn dispose_owner(cx: *mut JsContext, id: u32) -> JsValue {
    // SAFETY: short borrow of the installed graph on its owner thread.
    let previous = unsafe { graph(cx) }.data.error.take();
    r::dispose_owner(JsBackend(cx), id);
    // SAFETY: short borrow of the installed graph on its owner thread.
    let disposal = unsafe { graph(cx) }.data.error.take();
    if let Some(previous) = previous {
        keep_error(cx, previous);
    }
    if let Some(error) = disposal {
        // SAFETY: `error` is an owned JSValue from this context; `JS_Throw` takes ownership.
        return unsafe { qjs::JS_Throw(cx, error) };
    }
    if should_abort(cx) {
        return throw_abort(cx);
    }
    finish(cx, UNDEFINED)
}

/// Sets `key` to `value` (both borrowed) in the current owner's context.
#[expect(
    unsafe_code,
    reason = "Duplicate the key and value while both borrowed values are live"
)]
pub(crate) fn provide(cx: *mut JsContext, key: JsValue, value: JsValue) {
    // SAFETY: Duplicate the key and value while both borrowed values are live.
    let frame = unsafe {
        JsFrame {
            key: crate::runtime::quickjs::ffi_counters::dup_value(cx, key),
            value: crate::runtime::quickjs::ffi_counters::dup_value(cx, value),
            rt: qjs::JS_GetRuntime(cx),
        }
    };
    // SAFETY: Drop the replaced frame after ending the graph borrow.
    let replaced = unsafe { graph(cx) }.provide(frame);
    drop(replaced);
}

/// Throws the error the last round kept, if any (natives that ran JS
/// through the graph end with this).
pub(crate) fn finish_value(cx: *mut JsContext, value: JsValue) -> JsValue {
    finish(cx, value)
}

#[expect(unsafe_code, reason = "the slot exists in this installed context")]
pub(super) fn generation(cx: *mut JsContext, id: u32) -> u32 {
    // SAFETY: the slot exists in this installed context.
    unsafe { graph(cx) }.generation(id)
}

#[expect(
    unsafe_code,
    reason = "the slot may have disappeared while user code ran"
)]
pub(super) fn write_if_live(cx: *mut JsContext, id: u32, generation: u32, value: JsValue) {
    // SAFETY: the slot may have disappeared while user code ran.
    if unsafe { graph(cx) }.live(id, generation, u32::MAX) {
        r::write(JsBackend(cx), id, value);
    } else {
        // SAFETY: the updater returned this owned value.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, value) };
    }
}

/// Creates a callable context with its own key and a bound Provider.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn context(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    // SAFETY: native arguments are borrowed for the duration of the call.
    unsafe {
        let key = qjs::JS_NewObject(cx);
        if qjs::JS_IsException(key) {
            return key;
        }
        let accessor = qjs::JS_NewCFunctionData(
            cx,
            Some(context_read),
            0,
            0,
            2,
            [key, arg(argc, argv, 0)].as_mut_ptr(),
        );
        if qjs::JS_IsException(accessor) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, key);
            return accessor;
        }
        let provider = qjs::JS_NewCFunctionData(cx, Some(provider), 1, 0, 1, [key].as_mut_ptr());
        crate::runtime::quickjs::ffi_counters::free_value(cx, key);
        if qjs::JS_IsException(provider) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, accessor);
            return provider;
        }
        if qjs::JS_SetPropertyStr(cx, accessor, c"Provider".as_ptr(), provider) < 0 {
            crate::runtime::quickjs::ffi_counters::free_value(cx, accessor);
            return qjs::JS_EXCEPTION;
        }
        accessor
    }
}

/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn context_read(
    cx: *mut JsContext,
    _: JsValue,
    _: c_int,
    _: *mut JsValue,
    _: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: the function has two bound values, the key and the default.
    unsafe {
        lookup(cx, *data)
            .unwrap_or_else(|| crate::runtime::quickjs::ffi_counters::dup_value(cx, *data.add(1)))
    }
}

/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn provider(
    cx: *mut JsContext,
    _: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: binding the provider key and the borrowed props.
    unsafe {
        let func = qjs::JS_NewCFunctionData(
            cx,
            Some(provider_run),
            0,
            0,
            2,
            [*data, arg(argc, argv, 0)].as_mut_ptr(),
        );
        if qjs::JS_IsException(func) {
            return func;
        }
        let value = render_effect(cx, func);
        finish(cx, value)
    }
}

/// # Safety
///
/// QuickJS supplies the live context and the values bound by the provider.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn provider_run(
    cx: *mut JsContext,
    _: JsValue,
    _: c_int,
    _: *mut JsValue,
    _: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: the function has two bound values, the key and props.
    unsafe {
        let (key, props) = (*data, *data.add(1));
        let value = qjs::JS_GetPropertyStr(cx, props, c"value".as_ptr());
        if qjs::JS_IsException(value) {
            return value;
        }
        provide(cx, key, value);
        crate::runtime::quickjs::ffi_counters::free_value(cx, value);
        read_children(cx, props)
    }
}

/// Returns a memo showing the boundary's children or fallback.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn error_boundary(
    cx: *mut JsContext,
    _: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let failed = new_signal(cx, UNDEFINED);
    // SAFETY: function data keeps its own references to the signal and props.
    unsafe {
        if qjs::JS_IsException(failed) {
            return failed;
        }
        let run = qjs::JS_NewCFunctionData(
            cx,
            Some(boundary_run),
            0,
            0,
            2,
            [failed, arg(argc, argv, 0)].as_mut_ptr(),
        );
        crate::runtime::quickjs::ffi_counters::free_value(cx, failed);
        if qjs::JS_IsException(run) {
            return run;
        }
        let value = memo_pinned(cx, run);
        finish(cx, value)
    }
}

/// # Safety
///
/// QuickJS supplies the live context and the values bound by the boundary.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn boundary_run(
    cx: *mut JsContext,
    _: JsValue,
    _: c_int,
    _: *mut JsValue,
    _: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: the function has two bound values, the failure signal and props.
    unsafe {
        let (failed, props) = (*data, *data.add(1));
        let state = qjs::JS_Call(cx, failed, UNDEFINED, 0, ptr::null_mut());
        if qjs::JS_IsException(state) {
            return state;
        }
        if qjs::JS_IsUndefined(state) {
            let render = qjs::JS_NewCFunctionData(
                cx,
                Some(boundary_children),
                0,
                0,
                2,
                [failed, props].as_mut_ptr(),
            );
            if qjs::JS_IsException(render) {
                return render;
            }
            let child = memo(cx, render, false);
            if qjs::JS_IsException(child) {
                return child;
            }
            let value = qjs::JS_Call(cx, child, UNDEFINED, 0, ptr::null_mut());
            crate::runtime::quickjs::ffi_counters::free_value(cx, child);
            return value;
        }
        let error = qjs::JS_GetPropertyUint32(cx, state, 0);
        crate::runtime::quickjs::ffi_counters::free_value(cx, state);
        if qjs::JS_IsException(error) {
            return error;
        }
        let fallback = qjs::JS_GetPropertyStr(cx, props, c"fallback".as_ptr());
        if !qjs::JS_IsFunction(cx, fallback) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, error);
            return fallback;
        }
        let reset =
            qjs::JS_NewCFunctionData(cx, Some(boundary_reset), 0, 0, 1, [failed].as_mut_ptr());
        let result = if qjs::JS_IsException(reset) {
            reset
        } else {
            qjs::JS_Call(cx, fallback, UNDEFINED, 2, [error, reset].as_mut_ptr())
        };
        for value in [reset, fallback, error] {
            crate::runtime::quickjs::ffi_counters::free_value(cx, value);
        }
        result
    }
}

/// # Safety
///
/// QuickJS supplies the live context and the values bound by the boundary.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn boundary_children(
    cx: *mut JsContext,
    _: JsValue,
    _: c_int,
    _: *mut JsValue,
    _: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: the function has two bound values, the failure signal and props.
    unsafe {
        let (failed, props) = (*data, *data.add(1));
        let key = graph(cx).data.boundary_key;
        provide(cx, key, failed);
        let result = read_children(cx, props);
        if qjs::JS_IsException(result) {
            catch_pending_at(cx, failed);
            UNDEFINED
        } else {
            result
        }
    }
}

/// # Safety
///
/// QuickJS supplies the live context and the values bound by the boundary.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn boundary_reset(
    cx: *mut JsContext,
    _: JsValue,
    _: c_int,
    _: *mut JsValue,
    _: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: the function has one bound value, the failure signal.
    set_signal(cx, unsafe { *data }, UNDEFINED);
    finish(cx, UNDEFINED)
}

#[expect(unsafe_code, reason = "props is live and the property result is owned")]
pub(in crate::runtime::quickjs) fn read_children(cx: *mut JsContext, props: JsValue) -> JsValue {
    // SAFETY: props is live and the property result is owned.
    unsafe {
        let children = qjs::JS_GetPropertyStr(cx, props, c"children".as_ptr());
        if !qjs::JS_IsFunction(cx, children) {
            return children;
        }
        let value = qjs::JS_Call(cx, children, UNDEFINED, 0, ptr::null_mut());
        crate::runtime::quickjs::ffi_counters::free_value(cx, children);
        value
    }
}

#[expect(
    unsafe_code,
    reason = "obj remains owned by the constructor while the effect runs"
)]
pub(in crate::runtime::quickjs) fn start_resource(
    cx: *mut JsContext,
    run: JsValue,
    obj: JsValue,
) -> JsValue {
    let (id, generation) = run_render_effect(cx, run);
    // SAFETY: obj remains owned by the constructor while the effect runs.
    unsafe {
        let result = if exhausted(cx) {
            throw_abort(cx)
        } else {
            finish(
                cx,
                crate::runtime::quickjs::ffi_counters::dup_value(cx, obj),
            )
        };
        if qjs::JS_IsException(result) && graph(cx).live(id, generation, u32::MAX) {
            r::rollback_computation(JsBackend(cx), id);
        }
        if !qjs::JS_IsException(result) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, obj);
        }
        result
    }
}

#[expect(
    unsafe_code,
    reason = "a failed brand check leaves an exception pending; value is owned"
)]
pub(in crate::runtime::quickjs) fn write_signal(
    cx: *mut JsContext,
    obj: JsValue,
    value: JsValue,
) -> rquickjs::Result<()> {
    if let Ok(id) = this_signal(cx, obj) {
        r::write(JsBackend(cx), id, value);
        Ok(())
    } else {
        // SAFETY: a failed brand check leaves an exception pending; value is owned.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, value) };
        Err(rquickjs::Error::Exception)
    }
}

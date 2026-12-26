//! JavaScript-callable native reactive primitives, async memo hooks, and API installation.

use super::*;

// --- Natives --------------------------------------------------------------

#[expect(unsafe_code, reason = "QuickJS passes argc values")]
pub(crate) fn arg(argc: c_int, argv: *mut JsValue, i: usize) -> JsValue {
    if argc > 0 && i < argc as usize {
        // SAFETY: QuickJS passes `argc` values.
        unsafe { *argv.add(i) }
    } else {
        UNDEFINED
    }
}

/// `equals` of an options object.
#[expect(unsafe_code, reason = "reading an option from a live value")]
pub(super) fn equals_option(
    cx: *mut JsContext,
    options: JsValue,
) -> Result<Equals<JsValue>, JsValue> {
    // SAFETY: reading an option from a live value.
    unsafe {
        if !qjs::JS_IsObject(options) {
            return Ok(Equals::Default);
        }
        let equals = qjs::JS_GetPropertyStr(cx, options, c"equals".as_ptr());
        if qjs::JS_IsException(equals) {
            return Err(equals);
        }
        if qjs::JS_IsFunction(cx, equals) {
            return Ok(Equals::Custom(equals));
        }
        let never = qjs::JS_IsBool(equals) && !qjs::JS_VALUE_GET_BOOL(equals);
        crate::runtime::quickjs::ffi_counters::free_value(cx, equals);
        Ok(if never {
            Equals::Never
        } else {
            Equals::Default
        })
    }
}

pub(crate) type Native =
    unsafe extern "C" fn(*mut JsContext, JsValue, c_int, *mut JsValue) -> JsValue;

#[expect(
    unsafe_code,
    reason = "the class is registered and the values are owned by this call"
)]
pub(super) fn make_memo(
    cx: *mut JsContext,
    func: JsValue,
    value: JsValue,
    equals: Equals<JsValue>,
) -> JsValue {
    // SAFETY: the class is registered and the values are owned by this call.
    unsafe {
        let class = graph(cx).data.classes.memo;
        let obj = match new_object(cx, class) {
            Ok(obj) => obj,
            Err(exception) => {
                crate::runtime::quickjs::ffi_counters::free_value(cx, func);
                crate::runtime::quickjs::ffi_counters::free_value(cx, value);
                if let Equals::Custom(equals) = equals {
                    crate::runtime::quickjs::ffi_counters::free_value(cx, equals);
                }
                return exception;
            }
        };
        let g = graph(cx);
        let gone = g.owner() == r::DISPOSED;
        let id = g.computation(Kind::Memo, func.into(), value);
        g.set_equals(id, equals);
        let obj = match attach(cx, obj, id) {
            Ok(obj) => obj,
            Err(exception) => {
                r::rollback_computation(JsBackend(cx), id);
                return exception;
            }
        };
        graph(cx).set_handle(id);
        if gone {
            r::dispose(JsBackend(cx), id);
        }
        obj
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the low 32 bits hold the node ID"
)]
#[expect(
    unsafe_code,
    reason = "The caller supplied a live context and a borrowed value"
)]
pub(super) fn owner_of(cx: *mut JsContext, handle: JsValue) -> Option<u32> {
    // SAFETY: The caller supplied a live context and a borrowed value.
    unsafe {
        if qjs::JS_IsUndefined(handle) {
            return None;
        }
        let mut bits = 0;
        if !qjs::JS_IsBigInt(handle) || qjs::JS_ToBigUint64(cx, &mut bits, handle) != 0 {
            return Some(UNOWNED);
        }
        let (id, generation) = (bits as u32, (bits >> 32) as u32);
        Some(if r::is_owner_live(JsBackend(cx), id, generation) {
            id
        } else {
            UNOWNED
        })
    }
}

/// # Safety
///
/// QuickJS supplies the live context and the disposer's two bound numbers.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn dispose_root(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    let (mut id, mut generation) = (0, 0);
    // SAFETY: The disposer was created with two numeric values, each an exact u32.
    unsafe {
        qjs::JS_ToInt32(cx, &mut id, *data);
        qjs::JS_ToInt32(cx, &mut generation, *data.add(1));
    }
    let id = u32::from_ne_bytes(id.to_ne_bytes());
    let generation = u32::from_ne_bytes(generation.to_ne_bytes());
    if r::is_owner_live(JsBackend(cx), id, generation) {
        dispose_owner(cx, id)
    } else {
        finish(cx, UNDEFINED)
    }
}

/// `root(fn, parent?)`: creates an owner and passes its disposer to `fn`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn root(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let parent = owner_of(cx, arg(argc, argv, 1));
    let func = arg(argc, argv, 0);
    let host = JsBackend(cx);
    let run = || {
        let (id, generation) = owner_handle(cx);
        let dispose = root_disposer(cx, id, generation);
        if crate::is_exception(dispose) {
            r::dispose_owner(host, id);
            return dispose;
        }
        let result = call(cx, func, &mut [dispose]);
        // SAFETY: The disposer is owned by this call.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, dispose) };
        result.unwrap_or(UNDEFINED)
    };
    let (_, result) = match parent {
        Some(parent) => r::with_root_under(host, parent, run),
        None => r::with_root(host, run),
    };
    finish(cx, result)
}

#[expect(
    unsafe_code,
    reason = "The live context copies both numbers into the disposer"
)]
pub(super) fn root_disposer(cx: *mut JsContext, id: u32, generation: u32) -> JsValue {
    let mut data = [
        qjs::JS_NewFloat64(f64::from(id)),
        qjs::JS_NewFloat64(f64::from(generation)),
    ];
    // SAFETY: The live context copies both numbers into the disposer.
    unsafe { qjs::JS_NewCFunctionData(cx, Some(dispose_root), 0, 0, 2, data.as_mut_ptr()) }
}

#[expect(
    unsafe_code,
    reason = "The context is live and ownership of the new value passes to the caller"
)]
pub(super) fn owner_token(cx: *mut JsContext, id: u32, generation: u32) -> JsValue {
    let bits = (u64::from(generation) << 32) | u64::from(id);
    // SAFETY: The context is live and ownership of the new value passes to the caller.
    unsafe { qjs::JS_NewBigUint64(cx, bits) }
}

/// `untrack(fn)`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn untrack(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    // SAFETY: QuickJS supplies a live function argument for the duration of the call.
    r::untracked(JsBackend(cx), || unsafe {
        qjs::JS_Call(cx, arg(argc, argv, 0), UNDEFINED, 0, ptr::null_mut())
    })
}

/// `flush()` or `flush(fn)`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn flush(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let first = arg(argc, argv, 0);
    // SAFETY: inline tag check on a borrowed QuickJS argument.
    if argc == 0 || unsafe { qjs::JS_IsUndefined(first) } {
        r::flush(JsBackend(cx));
        return finish(cx, UNDEFINED);
    }
    // SAFETY: `first` is a live borrowed argument in this callback frame.
    if !unsafe { qjs::JS_IsFunction(cx, first) } {
        // SAFETY: throwing on a live context with a static C string.
        return unsafe { qjs::JS_ThrowTypeError(cx, c"flush expects a function".as_ptr()) };
    }
    // SAFETY: The callback argument is live. Keep a reference through the flush.
    let func = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, first) };
    let r = r::flush_with(JsBackend(cx), || call(cx, func, &mut []));
    // SAFETY: This releases the duplicate kept through the flush.
    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, func) };
    finish(cx, r.unwrap_or(UNDEFINED))
}

/// `onCleanup(fn)`: runs before the owner runs again or is disposed.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn on_cleanup(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let f = arg(argc, argv, 0);
    // SAFETY: The cleanup is live on the callback stack and the graph needs a reference.
    let owned = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, f) };
    // SAFETY: The context owns the graph and this access runs no JS.
    if let Err(JsCleanup::Script(owned)) = unsafe { graph(cx) }.on_cleanup(JsCleanup::Script(owned))
    {
        // SAFETY: The graph returned ownership of an unregistered cleanup.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, owned) };
    }
    // SAFETY: Returning a callback argument transfers an owned reference.
    unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, f) }
}

/// `owner()`: a handle, or `undefined`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn owner(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    // SAFETY: the caller owns this context and the graph is borrowed only while copying the owner.
    let graph = unsafe { graph(cx) };
    let id = graph.export_owner();
    if !graph.is_live_owner(id) {
        return UNDEFINED;
    }
    let generation = graph.generation(id);
    owner_token(cx, id, generation)
}

/// `withOwner(owner, fn)`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn with_owner_token(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let owner = owner_of(cx, arg(argc, argv, 0)).unwrap_or(UNOWNED);
    // SAFETY: Keep the borrowed function alive through the nested owner call.
    let func = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, arg(argc, argv, 1)) };
    let r = r::with_owner(JsBackend(cx), owner, || call(cx, func, &mut []));
    // SAFETY: This releases the duplicate kept for the nested owner call.
    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, func) };
    finish(cx, r.unwrap_or(UNDEFINED))
}

/// The value of `key` in the current owner's context (owned), if set.
#[expect(
    unsafe_code,
    reason = "Get an owned reference to the frame before walking the chain"
)]
pub(crate) fn lookup(cx: *mut JsContext, key: JsValue) -> Option<JsValue> {
    // SAFETY: Get an owned reference to the frame before walking the chain.
    find(cx, unsafe { graph(cx) }.context(), key)
}

/// The value of `key` in `frame` or a frame it shadows (owned), if set.
#[expect(
    unsafe_code,
    reason = "The frame owns both values and QuickJS strict comparison runs no JS"
)]
pub(super) fn find(
    cx: *mut JsContext,
    mut frame: Option<std::rc::Rc<r::Frame<JsBackend>>>,
    key: JsValue,
) -> Option<JsValue> {
    while let Some(f) = frame {
        // SAFETY: The frame owns both values and QuickJS strict comparison runs no JS.
        if unsafe { qjs::JS_IsStrictEqual(cx, f.data.key, key) } {
            // SAFETY: The returned value needs its own reference to the frame value.
            return Some(unsafe {
                crate::runtime::quickjs::ffi_counters::dup_value(cx, f.data.value)
            });
        }
        frame = f.parent.clone();
    }
    None
}

/// Builds the graph and registers its classes.
///
/// # Safety
///
/// `raw` is the live primary context, locked on the owner thread.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(in crate::runtime::quickjs) unsafe fn new_graph(
    raw: *mut JsContext,
) -> rquickjs::Result<Graph> {
    // SAFETY: the caller owns the live context and class registration exclusively.
    unsafe {
        let rt = qjs::JS_GetRuntime(raw);
        let function_proto = qjs::JS_GetFunctionProto(raw);
        let result = (|| {
            let class =
                |name: &'static CStr, call: qjs::JSClassCall, mark: bool, proto: JsValue| {
                    let mut id: qjs::JSClassID = 0;
                    qjs::JS_NewClassID(rt, &mut id);
                    let def = qjs::JSClassDef {
                        class_name: name.as_ptr(),
                        finalizer: Some(finalize),
                        gc_mark: if mark { Some(gc_mark) } else { None },
                        call,
                        exotic: ptr::null_mut(),
                    };
                    if qjs::JS_NewClass(rt, id, &def) < 0 {
                        crate::runtime::quickjs::ffi_counters::free_value(raw, proto);
                        return Err(rquickjs::Error::Allocation);
                    }
                    qjs::JS_SetClassProto(raw, id, proto);
                    Ok(id)
                };
            let signal_proto = qjs::JS_NewObjectProto(raw, function_proto);
            if qjs::JS_IsException(signal_proto) {
                return Err(rquickjs::Error::Exception);
            }
            for (name, getter) in [
                (c"set", signal_set_getter as Native),
                (c"update", signal_update_getter as Native),
            ] {
                let atom = qjs::JS_NewAtom(raw, name.as_ptr());
                let get = new_function(raw, name, getter, 0);
                if atom == qjs::JS_ATOM_NULL || qjs::JS_IsException(get) {
                    crate::runtime::quickjs::ffi_counters::free_atom(raw, atom);
                    crate::runtime::quickjs::ffi_counters::free_value(raw, get);
                    crate::runtime::quickjs::ffi_counters::free_value(raw, signal_proto);
                    return Err(rquickjs::Error::Exception);
                }
                let result = qjs::JS_DefinePropertyGetSet(
                    raw,
                    signal_proto,
                    atom,
                    get,
                    UNDEFINED,
                    qjs::JS_PROP_CONFIGURABLE as c_int,
                );
                crate::runtime::quickjs::ffi_counters::free_atom(raw, atom);
                if result < 0 {
                    crate::runtime::quickjs::ffi_counters::free_value(raw, signal_proto);
                    return Err(rquickjs::Error::Exception);
                }
            }
            let classes = Classes {
                signal: class(c"Signal", Some(signal_call), true, signal_proto)?,
                memo: class(
                    c"Memo",
                    Some(signal_call),
                    true,
                    crate::runtime::quickjs::ffi_counters::dup_value(raw, function_proto),
                )?,
                resource: resource::register(raw)?,
                selector: selector::register(raw)?,
                loading: loading::register(raw)?,
            };
            let boundary_key = qjs::JS_NewObject(raw);
            if qjs::JS_IsException(boundary_key) {
                return Err(rquickjs::Error::Exception);
            }
            let loading_key = qjs::JS_NewObject(raw);
            if qjs::JS_IsException(loading_key) {
                crate::runtime::quickjs::ffi_counters::free_value(raw, boundary_key);
                return Err(rquickjs::Error::Exception);
            }
            let suspended_sentinel = qjs::JS_NewObject(raw);
            if qjs::JS_IsException(suspended_sentinel) {
                crate::runtime::quickjs::ffi_counters::free_value(raw, boundary_key);
                crate::runtime::quickjs::ffi_counters::free_value(raw, loading_key);
                return Err(rquickjs::Error::Exception);
            }
            Ok(Graph::new(JsData {
                classes,
                store: None,
                flush_mode: FlushMode::Microtask,
                error: None,
                boundary_key,
                loading_key,
                suspended_sentinel,
                async_errors: rustc_hash::FxHashMap::default(),
                propagating_async_error: None,
                caught: Vec::new(),
                running: 0,
            }))
        })();
        crate::runtime::quickjs::ffi_counters::free_value(raw, function_proto);
        result
    }
}

/// Frees every JS value the graph holds (the state is unregistered:
/// finalizers that run meanwhile leave the graph alone).
#[expect(unsafe_code, reason = "the graph's own value; no JS runs from here on")]
pub(crate) fn free_all(graph: &mut Graph, raw: *mut JsContext) {
    graph.free_all(JsBackend(raw));
    if let Some(e) = graph.data.error.take() {
        // SAFETY: the graph's own value; no JS runs from here on.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(raw, e) };
    }
    if let Some(e) = graph.data.propagating_async_error.take() {
        // SAFETY: the graph's own value; no JS runs from here on.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(raw, e) };
    }
    for (boundary, error) in std::mem::take(&mut graph.data.caught) {
        // SAFETY: the graph's own values.
        unsafe {
            crate::runtime::quickjs::ffi_counters::free_value(raw, boundary);
            crate::runtime::quickjs::ffi_counters::free_value(raw, error);
        }
    }
    let key = std::mem::replace(&mut graph.data.boundary_key, UNDEFINED);
    let loading_key = std::mem::replace(&mut graph.data.loading_key, UNDEFINED);
    let sentinel = std::mem::replace(&mut graph.data.suspended_sentinel, UNDEFINED);
    let async_errors = std::mem::take(&mut graph.data.async_errors);
    // SAFETY: the graph's own values.
    unsafe {
        crate::runtime::quickjs::ffi_counters::free_value(raw, key);
        crate::runtime::quickjs::ffi_counters::free_value(raw, loading_key);
        crate::runtime::quickjs::ffi_counters::free_value(raw, sentinel);
        for (_, err) in async_errors {
            crate::runtime::quickjs::ffi_counters::free_value(raw, err);
        }
    }
    if let Some(store) = graph.data.store.take() {
        store.free_all(raw);
    }
}

/// A native function named `name`.
#[expect(unsafe_code, reason = "a plain C function")]
pub(crate) fn new_function(cx: *mut JsContext, name: &CStr, f: Native, length: c_int) -> JsValue {
    // SAFETY: a plain C function.
    unsafe {
        qjs::JS_NewCFunction2(
            cx,
            Some(f),
            name.as_ptr(),
            length,
            qjs::JSCFunctionEnum_JS_CFUNC_generic,
            0,
        )
    }
}

pub(in crate::runtime::quickjs) const EXPORTS: &[(&CStr, Native, c_int)] = &[
    (c"signal", signal, 2),
    (c"computed", computed, 2),
    (c"effect", effect, 1),
    (c"root", root, 1),
    (c"owner", owner, 0),
    (c"withOwner", with_owner_token, 2),
    (c"flush", flush, 1),
    (c"untracked", untrack, 1),
    (c"cleanup", on_cleanup, 1),
    (c"resource", resource::resource, 2),
    (c"selector", selector::create_selector, 2),
    (c"store", store::create_store, 1),
    (c"reconcile", store::reconcile_fn, 2),
    (c"produce", store::produce_fn, 1),
    (c"unwrap", store::unwrap_fn, 1),
    (c"context", context, 1),
    (c"ErrorBoundary", error_boundary, 1),
    (c"Loading", loading::loading_boundary, 1),
    (c"isPending", is_pending, 1),
];

pub(in crate::runtime::quickjs) fn api_object<'js>(cx: &Ctx<'js>) -> rquickjs::Result<Object<'js>> {
    let object = Object::new(cx.clone())?;
    for &(name, native, length) in EXPORTS {
        let value = native_value(cx, name, native, length)?;
        object.set(name.to_str().map_err(|_| rquickjs::Error::Unknown)?, value)?;
    }
    Ok(object)
}

#[expect(
    unsafe_code,
    reason = "raw is an owned value of this context or the exception sentinel"
)]
pub(in crate::runtime::quickjs) fn native_value<'js>(
    cx: &Ctx<'js>,
    name: &CStr,
    function: Native,
    length: c_int,
) -> rquickjs::Result<Value<'js>> {
    let raw = new_function(cx.as_raw().as_ptr(), name, function, length);
    // SAFETY: raw is an owned value of this context or the exception sentinel.
    unsafe { owned_value(cx, raw) }
}

/// # Safety
///
/// `value` is an owned value from `cx` or the exception sentinel.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(in crate::runtime::quickjs) unsafe fn owned_value<'js>(
    cx: &Ctx<'js>,
    value: JsValue,
) -> rquickjs::Result<Value<'js>> {
    // SAFETY: ownership of a live value is transferred by the caller.
    unsafe {
        if qjs::JS_IsException(value) {
            Err(rquickjs::Error::Exception)
        } else {
            Ok(Value::from_raw(cx.clone(), value))
        }
    }
}

/// `signal(value, options)`: a signal object, read by calling it.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn signal(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let equals = match equals_option(cx, arg(argc, argv, 1)) {
        Ok(equals) => equals,
        Err(exception) => return exception,
    };
    // SAFETY: duplicate the borrowed argument for the graph.
    let value = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, arg(argc, argv, 0)) };
    signal_object(cx, value, equals)
}

/// `signal.set` and `signal.update`: methods of a signal of their own,
/// bound to it (cached on the signal on first use). They hold the node's
/// handle, not the signal, so they keep nothing alive and write nothing
/// once the signal is gone. Read off anything but a signal (the
/// prototype), they are the unbound methods, which throw.
#[expect(
    unsafe_code,
    reason = "The getter runs on the context that registered Signal"
)]
pub(super) fn bound_method(
    cx: *mut JsContext,
    this: JsValue,
    name: &CStr,
    update: bool,
) -> JsValue {
    // SAFETY: The getter runs on the context that registered Signal.
    let class = unsafe { graph(cx) }.data.classes.signal;
    // SAFETY: The receiver is live on this context and no other graph borrow is held.
    let Some(id) = (unsafe { node_of(cx, this, class) }) else {
        let f: Native = if update { signal_update } else { signal_set };
        return new_function(cx, name, f, 1);
    };
    // SAFETY: The slot was just validated and nothing can run in between.
    let generation = unsafe { graph(cx) }.generation(id);
    // SAFETY: plain values as the function's data; `this` is a live signal.
    unsafe {
        let mut data = [
            qjs::JS_NewFloat64(id.into()),
            qjs::JS_NewFloat64(generation.into()),
        ];
        let func = qjs::JS_NewCFunctionData(
            cx,
            Some(bound_call),
            1,
            c_int::from(update),
            2,
            data.as_mut_ptr(),
        );
        if qjs::JS_IsException(func) {
            return func;
        }
        let name_value = qjs::JS_NewStringLen(cx, name.as_ptr(), name.count_bytes() as _);
        if qjs::JS_IsException(name_value) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, func);
            return name_value;
        }
        if qjs::JS_DefinePropertyValueStr(
            cx,
            func,
            c"name".as_ptr(),
            name_value,
            qjs::JS_PROP_CONFIGURABLE as c_int,
        ) < 0
            || qjs::JS_DefinePropertyValueStr(
                cx,
                this,
                name.as_ptr(),
                crate::runtime::quickjs::ffi_counters::dup_value(cx, func),
                qjs::JS_PROP_CONFIGURABLE as c_int,
            ) < 0
        {
            crate::runtime::quickjs::ffi_counters::free_value(cx, func);
            return qjs::JS_EXCEPTION;
        }
        func
    }
}

/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn signal_set_getter(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    bound_method(cx, this, c"set", false)
}

/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn signal_update_getter(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    bound_method(cx, this, c"update", true)
}

/// A bound `set` (`magic` 0) or `update` (1); `data` is the node's id and
/// generation.
#[expect(
    clippy::cast_possible_truncation,
    reason = "bound_method stores two exact u32 values"
)]
/// # Safety
///
/// QuickJS supplies the live context and two bound numbers identifying the signal.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn bound_call(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    let (mut id, mut generation) = (0.0, 0.0);
    // SAFETY: the two numbers `bound_method` gave.
    unsafe {
        qjs::JS_ToFloat64(cx, &mut id, *data);
        qjs::JS_ToFloat64(cx, &mut generation, *data.add(1));
    }
    let (id, generation) = (id as u32, generation as u32);
    // SAFETY: The graph is installed. The generation may refer to an old slot.
    if !unsafe { graph(cx) }.live(id, generation, u32::MAX) {
        return UNDEFINED;
    }
    if magic == 0 {
        write_value(cx, id, arg(argc, argv, 0))
    } else {
        update_value(cx, id, arg(argc, argv, 0))
    }
}

/// The signal `this` names, or a thrown `TypeError`.
#[expect(unsafe_code, reason = "Copy the class ID from the installed context")]
pub(super) fn this_signal(cx: *mut JsContext, this: JsValue) -> Result<u32, JsValue> {
    // SAFETY: Copy the class ID from the installed context.
    let class = unsafe { graph(cx) }.data.classes.signal;
    // SAFETY: The receiver is live on this context and no graph borrow is held.
    match unsafe { node_of(cx, this, class) } {
        Some(id) => Ok(id),
        // SAFETY: throwing on a live context.
        None => Err(unsafe { qjs::JS_ThrowTypeError(cx, c"not a live signal".as_ptr()) }),
    }
}

/// `signal.set(value)`, unbound.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn signal_set(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    match this_signal(cx, this) {
        Ok(id) => write_value(cx, id, arg(argc, argv, 0)),
        Err(e) => e,
    }
}

/// `signal.update(fn)`, unbound.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn signal_update(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    match this_signal(cx, this) {
        Ok(id) => update_value(cx, id, arg(argc, argv, 0)),
        Err(e) => e,
    }
}

/// Sets signal `id` to `value` (borrowed).
#[expect(
    unsafe_code,
    reason = "The callback borrows value so the graph needs a separate reference"
)]
pub(super) fn write_value(cx: *mut JsContext, id: u32, value: JsValue) -> JsValue {
    // SAFETY: The callback borrows value so the graph needs a separate reference.
    let value = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, value) };
    r::write(JsBackend(cx), id, value);
    finish(cx, UNDEFINED)
}

/// Sets signal `id` to `f(current value)`.
#[expect(
    unsafe_code,
    reason = "duplicate the current value before entering the user callback"
)]
pub(super) fn update_value(cx: *mut JsContext, id: u32, f: JsValue) -> JsValue {
    let generation = generation(cx, id);
    // SAFETY: duplicate the current value before entering the user callback.
    let prev =
        unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, *graph(cx).value(id)) };
    let mut args = [prev];
    // SAFETY: a live value; the graph is not borrowed across the call.
    let next = unsafe { qjs::JS_Call(cx, f, UNDEFINED, 1, args.as_mut_ptr()) };
    // SAFETY: The previous value was duplicated for the updater call.
    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, args[0]) };
    // SAFETY: The result belongs to the updater call.
    if unsafe { qjs::JS_IsException(next) } {
        return next;
    }
    write_if_live(cx, id, generation, next);
    finish(cx, UNDEFINED)
}

/// `computed(fn, options)`: a memo object, read by calling it.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn computed(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let options = arg(argc, argv, 1);
    let equals = match equals_option(cx, options) {
        Ok(equals) => equals,
        Err(exception) => return exception,
    };
    // SAFETY: inspects the optional options object on the live context.
    let (initial_value, has_initial) = unsafe {
        if qjs::JS_IsObject(options) {
            let atom = qjs::JS_NewAtom(cx, c"initialValue".as_ptr());
            let present = qjs::JS_HasProperty(cx, options, atom);
            if present > 0 {
                let v = qjs::JS_GetProperty(cx, options, atom);
                crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
                if qjs::JS_IsException(v) {
                    if let Equals::Custom(eq) = equals {
                        crate::runtime::quickjs::ffi_counters::free_value(cx, eq);
                    }
                    return v;
                }
                (v, true)
            } else {
                crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
                if present < 0 {
                    if let Equals::Custom(eq) = equals {
                        crate::runtime::quickjs::ffi_counters::free_value(cx, eq);
                    }
                    return qjs::JS_EXCEPTION;
                }
                (UNDEFINED, false)
            }
        } else {
            (UNDEFINED, false)
        }
    };
    // SAFETY: Duplicate the borrowed callback before storing it in the graph.
    let func = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, arg(argc, argv, 0)) };
    let obj = make_memo(cx, func, initial_value, equals);
    // SAFETY: Inspecting the tag preserves the exception, if any.
    if unsafe { qjs::JS_IsException(obj) } {
        obj
    } else {
        if has_initial {
            // SAFETY: short borrow of graph to mark the newly created memo as settled.
            unsafe {
                let class = graph(cx).data.classes.memo;
                if let Some(id) = node_of(cx, obj, class) {
                    graph(cx).mark_settled(id);
                }
            }
        }
        finish(cx, obj)
    }
}

/// `isPending(read)`: runs `read()` without suspending and returns whether any
/// read touches an in-flight async computation.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn is_pending(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let read_fn = arg(argc, argv, 0);
    // SAFETY: validates and duplicates the borrowed callback on `cx`.
    let dup = unsafe {
        if !qjs::JS_IsFunction(cx, read_fn) {
            return qjs::JS_ThrowTypeError(cx, c"isPending expects a function".as_ptr());
        }
        crate::runtime::quickjs::ffi_counters::dup_value(cx, read_fn)
    };
    let (res, saw_pending) = r::probe_pending(JsBackend(cx), || call(cx, dup, &mut []));
    // SAFETY: releases the duplicate kept across `probe_pending`.
    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, dup) };
    match res {
        Ok(val) => {
            // SAFETY: releases the discarded return value of `read_fn`.
            unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, val) };
            finish(
                cx,
                if saw_pending {
                    qjs::JS_TRUE
                } else {
                    qjs::JS_FALSE
                },
            )
        }
        Err(()) => finish(cx, UNDEFINED),
    }
}

#[expect(
    unsafe_code,
    reason = "attaches native settlement handlers to a pending QuickJS Promise"
)]
pub(super) fn attach_async_memo(
    cx: *mut JsContext,
    promise: JsValue,
    token: r::AsyncToken,
    owner: (u32, u32),
) -> r::CallOutcome<JsValue> {
    // SAFETY: `promise` is an owned live Promise on `cx`.
    let then = unsafe {
        let then = qjs::JS_GetPropertyStr(cx, promise, c"then".as_ptr());
        if qjs::JS_IsException(then) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, promise);
            let exc = qjs::JS_GetException(cx);
            route_exception_for_owner(cx, owner, exc, None);
            return r::CallOutcome::Failed;
        }
        if !qjs::JS_IsFunction(cx, then) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, then);
            return r::CallOutcome::Value(promise);
        }
        then
    };
    attach_async_thenable(cx, promise, then, token, owner)
}

#[expect(
    unsafe_code,
    reason = "invokes then(onFulfilled, onRejected) with native CFunctionData callbacks"
)]
pub(super) fn attach_async_thenable(
    cx: *mut JsContext,
    thenable: JsValue,
    then: JsValue,
    token: r::AsyncToken,
    owner: (u32, u32),
) -> r::CallOutcome<JsValue> {
    // SAFETY: `thenable` and `then` are owned live values on `cx`.
    unsafe {
        let epoch_val = qjs::JS_NewBigUint64(cx, token.epoch);
        let mut data = [
            qjs::JS_NewFloat64(f64::from(token.id)),
            qjs::JS_NewFloat64(f64::from(token.generation)),
            epoch_val,
        ];
        let mut handlers = [UNDEFINED; 2];
        let call_res = if qjs::JS_IsException(epoch_val) {
            epoch_val
        } else {
            handlers = [
                qjs::JS_NewCFunctionData(cx, Some(async_memo_settled), 1, 0, 3, data.as_mut_ptr()),
                qjs::JS_NewCFunctionData(cx, Some(async_memo_settled), 1, 1, 3, data.as_mut_ptr()),
            ];
            if handlers.iter().any(|&v| qjs::JS_IsException(v)) {
                qjs::JS_EXCEPTION
            } else {
                qjs::JS_Call(cx, then, thenable, 2, handlers.as_mut_ptr())
            }
        };
        for v in [then, thenable, epoch_val, handlers[0], handlers[1]] {
            crate::runtime::quickjs::ffi_counters::free_value(cx, v);
        }
        if qjs::JS_IsException(call_res) {
            let exc = qjs::JS_GetException(cx);
            route_exception_for_owner(cx, owner, exc, None);
            r::CallOutcome::Failed
        } else {
            crate::runtime::quickjs::ffi_counters::free_value(cx, call_res);
            r::CallOutcome::Pending
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "node id and generation are stored as exact u32 values"
)]
#[expect(
    unsafe_code,
    reason = "QuickJS invokes this promise reaction handler on the live context"
)]
pub(super) unsafe extern "C" fn async_memo_settled(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    magic: c_int,
    bound: *mut JsValue,
) -> JsValue {
    let (mut id_f, mut gen_f, mut epoch) = (0.0, 0.0, 0u64);
    // SAFETY: `bound` contains the three numeric token values passed by `attach_async_thenable`.
    unsafe {
        qjs::JS_ToFloat64(cx, &mut id_f, *bound);
        qjs::JS_ToFloat64(cx, &mut gen_f, *bound.add(1));
        let _ = qjs::JS_ToBigUint64(cx, &mut epoch, *bound.add(2));
    }
    let token = r::AsyncToken {
        id: id_f as u32,
        generation: gen_f as u32,
        epoch,
    };
    let val = arg(argc, argv, 0);
    if magic == 0 {
        // SAFETY: duplicates the borrowed fulfillment value for the graph.
        let owned = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, val) };
        r::resolve_async(JsBackend(cx), token, owned);
    } else {
        // SAFETY: short borrow to check token liveness and record the rejection value.
        let live = unsafe { graph(cx).is_async_token_live(token) };
        if live {
            // SAFETY: duplicates `val` into `async_errors` and frees any replaced error on `cx`.
            unsafe {
                let err = crate::runtime::quickjs::ffi_counters::dup_value(cx, val);
                if let Some(old) = graph(cx)
                    .data
                    .async_errors
                    .insert((token.id, token.generation), err)
                {
                    crate::runtime::quickjs::ffi_counters::free_value(cx, old);
                }
            }
            let _ = r::reject_async(JsBackend(cx), token);
        }
    }
    finish(cx, UNDEFINED)
}

/// `effect(fn)`: runs `fn` after rendering, and again when what it read
/// changes.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn effect(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let mut data = [arg(argc, argv, 0)];
    // SAFETY: the function keeps a dup of `fn`; the effect a dup of it.
    unsafe {
        let run = qjs::JS_NewCFunctionData(cx, Some(effect_run), 0, 0, 1, data.as_mut_ptr());
        if qjs::JS_IsException(run) {
            return run;
        }
        r::effect(JsBackend(cx), Kind::UserEffect, run.into(), UNDEFINED);
        finish(cx, UNDEFINED)
    }
}

/// A run of an `effect(fn)`: a function `fn` returns is its cleanup, as
/// `cleanup(f)` in it would be (React's habit): it runs before the effect
/// runs again or goes away. Anything else returned (an async effect's
/// promise) is dropped.
///
/// # Safety
///
/// QuickJS supplies the live context and the effect’s one bound function.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn effect_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`effect`); the result is owned.
    unsafe {
        let r = qjs::JS_Call(cx, *data, UNDEFINED, 0, ptr::null_mut());
        if qjs::JS_IsException(r) {
            return r;
        }
        if qjs::JS_IsFunction(cx, r) {
            // The effect is the running owner.
            add_cleanup(cx, r);
        } else {
            crate::runtime::quickjs::ffi_counters::free_value(cx, r);
        }
    }
    UNDEFINED
}

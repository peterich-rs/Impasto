//! Native draft-proxy `produce` and public JS entrypoints.

use super::*;

// --- Native produce (Draft Proxy) -------------------------------------------

#[expect(
    unsafe_code,
    reason = "creates a revocable draft Proxy routing writes back to StoreNode"
)]
pub(super) fn wrap_draft(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    revoked: &Rc<Cell<bool>>,
) -> Result<JsValue, JsValue> {
    let sc = classes(cx);
    // SAFETY: constructs a QuickJS Proxy with a native `DraftData` handler on `cx`.
    unsafe {
        let raw = qjs::JS_DupValue(cx, node.borrow().raw);
        let handler = qjs::JS_NewObjectClass(cx, sc.draft_handler);
        if qjs::JS_IsException(handler) {
            qjs::JS_FreeValue(cx, raw);
            return Err(handler);
        }
        let data = Box::new(DraftData {
            node: Rc::clone(node),
            revoked: Rc::clone(revoked),
        });
        let ptr = Box::into_raw(data).cast();
        if qjs::JS_SetOpaque(handler, ptr) != 0 {
            let _ = Box::from_raw(ptr.cast::<DraftData>());
            qjs::JS_FreeValue(cx, handler);
            qjs::JS_FreeValue(cx, raw);
            return Err(qjs::JS_ThrowInternalError(
                cx,
                c"draft handler init failed".as_ptr(),
            ));
        }
        let proxy = qjs::JS_NewProxy(cx, raw, handler);
        qjs::JS_FreeValue(cx, handler);
        qjs::JS_FreeValue(cx, raw);
        if qjs::JS_IsException(proxy) {
            Err(proxy)
        } else {
            Ok(proxy)
        }
    }
}

#[expect(
    unsafe_code,
    reason = "runs user produce callback against a revocable draft proxy"
)]
pub(super) fn produce_node(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    func: JsValue,
) -> Result<(), JsValue> {
    let revoked = Rc::new(Cell::new(false));
    let draft = wrap_draft(cx, node, &revoked)?;
    // SAFETY: invokes `func(draft)` on live `cx` and revokes/frees `draft` immediately after.
    unsafe {
        let res = r::untracked(JsHost(cx), || {
            let mut args = [draft];
            qjs::JS_Call(cx, func, UNDEFINED, 1, args.as_mut_ptr())
        });
        revoked.set(true);
        qjs::JS_FreeValue(cx, draft);
        if qjs::JS_IsException(res) {
            Err(res)
        } else {
            qjs::JS_FreeValue(cx, res);
            Ok(())
        }
    }
}

#[expect(unsafe_code, reason = "QuickJS Draft Proxy get trap")]
pub(super) unsafe extern "C" fn draft_trap_get(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let sc = classes(cx);
    // SAFETY: `this` is a live `StoreDraftHandler` on `cx`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(this, sc.draft_handler).cast::<DraftData>();
        if ptr.is_null() {
            return UNDEFINED;
        }
        let data = &*ptr;
        if data.revoked.get() {
            return qjs::JS_ThrowTypeError(cx, c"cannot read a revoked store draft".as_ptr());
        }
        let prop = reactive::arg(argc, argv, 1);
        let atom = qjs::JS_ValueToAtom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        let child = r::untracked(JsHost(cx), || read_prop(cx, &data.node, atom));
        qjs::JS_FreeAtom(cx, atom);
        if qjs::JS_IsException(child) {
            return child;
        }
        if let Some(child_node) = node_of_proxy(cx, child) {
            qjs::JS_FreeValue(cx, child);
            match wrap_draft(cx, &child_node, &data.revoked) {
                Ok(d) => d,
                Err(exc) => exc,
            }
        } else {
            child
        }
    }
}

#[expect(unsafe_code, reason = "QuickJS Draft Proxy set trap")]
pub(super) unsafe extern "C" fn draft_trap_set(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let sc = classes(cx);
    // SAFETY: `this` is a live `StoreDraftHandler` on `cx`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(this, sc.draft_handler).cast::<DraftData>();
        if ptr.is_null() {
            return qjs::JS_FALSE;
        }
        let data = &*ptr;
        if data.revoked.get() {
            return qjs::JS_ThrowTypeError(cx, c"cannot mutate a revoked store draft".as_ptr());
        }
        let prop = reactive::arg(argc, argv, 1);
        let val = reactive::arg(argc, argv, 2);
        let atom = qjs::JS_ValueToAtom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        let res = set_prop_value(cx, &data.node, atom, val);
        qjs::JS_FreeAtom(cx, atom);
        match res {
            Ok(()) => qjs::JS_TRUE,
            Err(exc) => exc,
        }
    }
}

#[expect(unsafe_code, reason = "QuickJS Draft Proxy deleteProperty trap")]
pub(super) unsafe extern "C" fn draft_trap_delete(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let sc = classes(cx);
    // SAFETY: `this` is a live `StoreDraftHandler` on `cx`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(this, sc.draft_handler).cast::<DraftData>();
        if ptr.is_null() {
            return qjs::JS_FALSE;
        }
        let data = &*ptr;
        if data.revoked.get() {
            return qjs::JS_ThrowTypeError(cx, c"cannot mutate a revoked store draft".as_ptr());
        }
        let prop = reactive::arg(argc, argv, 1);
        let atom = qjs::JS_ValueToAtom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        let res = delete_prop(cx, &data.node, atom);
        qjs::JS_FreeAtom(cx, atom);
        match res {
            Ok(()) => qjs::JS_TRUE,
            Err(exc) => exc,
        }
    }
}

// --- Public native entrypoints ----------------------------------------------

/// `store(initial)`: returns `[Store<T>, SetStore<T>]`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(in crate::runtime::quickjs) unsafe extern "C" fn create_store(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    if let Err(exc) = ensure_classes(cx) {
        return exc;
    }
    let initial = reactive::arg(argc, argv, 0);
    let raw = unwrap_raw_owned(cx, initial);
    // SAFETY: constructs the `[proxy, setter]` tuple on live `cx`.
    unsafe {
        if !is_wrappable(cx, raw) {
            qjs::JS_FreeValue(cx, raw);
            return qjs::JS_ThrowTypeError(cx, c"store expects a plain object or array".as_ptr());
        }
        let proxy = match wrap_raw(cx, raw) {
            Ok(p) => p,
            Err(exc) => return exc,
        };
        let mut bound = [proxy];
        let setter =
            qjs::JS_NewCFunctionData(cx, Some(set_store_call), 1, 0, 1, bound.as_mut_ptr());
        if qjs::JS_IsException(setter) {
            qjs::JS_FreeValue(cx, proxy);
            return setter;
        }
        let mut pair = [proxy, setter];
        let tuple = qjs::JS_NewArrayFrom(cx, 2, pair.as_mut_ptr());
        finish(cx, tuple)
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn set_store_call(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    if argc <= 0 {
        return finish(cx, UNDEFINED);
    }
    // SAFETY: QuickJS supplies `argc` borrowed arguments and 1 bound `root_proxy`.
    let (root_proxy, args) = unsafe { (*data, std::slice::from_raw_parts(argv, argc as usize)) };
    let (path, value) = (&args[..args.len() - 1], args[args.len() - 1]);
    match apply_path(cx, root_proxy, path, value) {
        Ok(()) => finish(cx, UNDEFINED),
        Err(exc) => exc,
    }
}

/// `reconcile(next, options?)`: creates a structural diff modifier for `setStore`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(in crate::runtime::quickjs) unsafe extern "C" fn reconcile_fn(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let sc = match ensure_classes(cx) {
        Ok(sc) => sc,
        Err(exc) => return exc,
    };
    let target = reactive::arg(argc, argv, 0);
    let opts = reactive::arg(argc, argv, 1);

    // SAFETY: parses optional `{ key, merge }` options and allocates `StoreModifier` on `cx`.
    unsafe {
        let mut key = Some(qjs::JS_DupAtom(cx, sc.id_atom));
        let mut merge = false;
        if qjs::JS_IsObject(opts) {
            let key_prop = qjs::JS_GetPropertyStr(cx, opts, c"key".as_ptr());
            if qjs::JS_IsException(key_prop) {
                if let Some(a) = key {
                    qjs::JS_FreeAtom(cx, a);
                }
                return key_prop;
            }
            if qjs::JS_IsNull(key_prop) {
                if let Some(a) = key.take() {
                    qjs::JS_FreeAtom(cx, a);
                }
            } else if !qjs::JS_IsUndefined(key_prop) {
                let atom = qjs::JS_ValueToAtom(cx, key_prop);
                qjs::JS_FreeValue(cx, key_prop);
                if atom == qjs::JS_ATOM_NULL {
                    if let Some(a) = key {
                        qjs::JS_FreeAtom(cx, a);
                    }
                    return qjs::JS_EXCEPTION;
                }
                if let Some(a) = key.replace(atom) {
                    qjs::JS_FreeAtom(cx, a);
                }
            } else {
                qjs::JS_FreeValue(cx, key_prop);
            }
            let merge_prop = qjs::JS_GetPropertyStr(cx, opts, c"merge".as_ptr());
            if qjs::JS_IsException(merge_prop) {
                if let Some(a) = key {
                    qjs::JS_FreeAtom(cx, a);
                }
                return merge_prop;
            }
            merge = qjs::JS_ToBool(cx, merge_prop) == 1;
            qjs::JS_FreeValue(cx, merge_prop);
        }

        make_modifier(
            cx,
            Modifier::Reconcile {
                target: qjs::JS_DupValue(cx, target),
                key,
                merge,
            },
        )
    }
}

/// `produce(fn)`: creates a draft mutation modifier for `setStore`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(in crate::runtime::quickjs) unsafe extern "C" fn produce_fn(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    if let Err(exc) = ensure_classes(cx) {
        return exc;
    }
    let func = reactive::arg(argc, argv, 0);
    // SAFETY: validates and duplicates `func` on `cx`.
    unsafe {
        if !qjs::JS_IsFunction(cx, func) {
            return qjs::JS_ThrowTypeError(cx, c"produce expects a function".as_ptr());
        }
        make_modifier(
            cx,
            Modifier::Produce {
                func: qjs::JS_DupValue(cx, func),
            },
        )
    }
}

/// `unwrap(value)`: returns the underlying raw object/array of a store proxy.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(in crate::runtime::quickjs) unsafe extern "C" fn unwrap_fn(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    unwrap_raw_owned(cx, reactive::arg(argc, argv, 0))
}

#[expect(unsafe_code, reason = "allocates a StoreModifier native object")]
pub(super) fn make_modifier(cx: *mut JsContext, modifier: Modifier) -> JsValue {
    let sc = classes(cx);
    // SAFETY: constructs a `StoreModifier` object owning a boxed `Modifier` on `cx`.
    unsafe {
        let obj = qjs::JS_NewObjectClass(cx, sc.modifier);
        if qjs::JS_IsException(obj) {
            free_modifier_ctx(cx, modifier);
            return obj;
        }
        let ptr = Box::into_raw(Box::new(modifier)).cast();
        if qjs::JS_SetOpaque(obj, ptr) != 0 {
            let m = *Box::from_raw(ptr.cast::<Modifier>());
            free_modifier_ctx(cx, m);
            qjs::JS_FreeValue(cx, obj);
            return qjs::JS_ThrowInternalError(cx, c"store modifier init failed".as_ptr());
        }
        obj
    }
}

#[expect(
    unsafe_code,
    reason = "releases owned values in Modifier on context error path"
)]
pub(super) fn free_modifier_ctx(cx: *mut JsContext, modifier: Modifier) {
    // SAFETY: `modifier` owns its JS values and atoms on `cx`.
    unsafe {
        match modifier {
            Modifier::Reconcile { target, key, .. } => {
                qjs::JS_FreeValue(cx, target);
                if let Some(a) = key {
                    qjs::JS_FreeAtom(cx, a);
                }
            }
            Modifier::Produce { func } => qjs::JS_FreeValue(cx, func),
        }
    }
}

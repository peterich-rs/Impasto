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
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, node.borrow().raw);
        let handler = qjs::JS_NewObjectClass(cx, sc.draft_handler);
        if qjs::JS_IsException(handler) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
            return Err(handler);
        }
        let data = Box::new(DraftData {
            node: Rc::clone(node),
            revoked: Rc::clone(revoked),
        });
        let ptr = Box::into_raw(data).cast();
        if qjs::JS_SetOpaque(handler, ptr) != 0 {
            let _ = Box::from_raw(ptr.cast::<DraftData>());
            crate::runtime::quickjs::ffi_counters::free_value(cx, handler);
            crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
            return Err(qjs::JS_ThrowInternalError(
                cx,
                c"draft handler init failed".as_ptr(),
            ));
        }
        node.borrow_mut().draft_owners.push(ptr.addr());
        let proxy = qjs::JS_NewProxy(cx, raw, handler);
        crate::runtime::quickjs::ffi_counters::free_value(cx, handler);
        crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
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
        let res = r::untracked(JsBackend(cx), || {
            let mut args = [draft];
            qjs::JS_Call(cx, func, UNDEFINED, 1, args.as_mut_ptr())
        });
        revoked.set(true);
        crate::runtime::quickjs::ffi_counters::free_value(cx, draft);
        if qjs::JS_IsException(res) {
            Err(res)
        } else {
            crate::runtime::quickjs::ffi_counters::free_value(cx, res);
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
        let atom = crate::runtime::quickjs::ffi_counters::value_to_atom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        let child = r::untracked(JsBackend(cx), || read_prop(cx, &data.node, atom));
        if qjs::JS_IsException(child) {
            crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
            return child;
        }
        let frozen = is_frozen_data_prop(cx, &data.node, atom);
        crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
        if let Some(child_node) = node_of_proxy(cx, child) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, child);
            if frozen {
                return crate::runtime::quickjs::ffi_counters::dup_value(
                    cx,
                    child_node.borrow().raw,
                );
            }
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
        let atom = crate::runtime::quickjs::ffi_counters::value_to_atom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        let res = set_prop_value(cx, &data.node, atom, val);
        crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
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
        let atom = crate::runtime::quickjs::ffi_counters::value_to_atom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        let res = delete_prop(cx, &data.node, atom);
        crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
        match res {
            Ok(()) => qjs::JS_TRUE,
            Err(exc) => exc,
        }
    }
}

#[expect(unsafe_code, reason = "QuickJS Draft Proxy defineProperty trap")]
pub(super) unsafe extern "C" fn draft_trap_define_property(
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
        let desc = reactive::arg(argc, argv, 2);
        if !qjs::JS_IsObject(desc) {
            return qjs::JS_ThrowTypeError(cx, c"property descriptor must be an object".as_ptr());
        }
        let atom = crate::runtime::quickjs::ffi_counters::value_to_atom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }

        let mut flags: c_int = 0;
        let mut value = UNDEFINED;
        let mut getter = UNDEFINED;
        let mut setter = UNDEFINED;

        let has_prop_str = |name: &std::ffi::CStr| -> c_int {
            let key = qjs::JS_NewAtom(cx, name.as_ptr());
            let has = qjs::JS_HasProperty(cx, desc, key);
            crate::runtime::quickjs::ffi_counters::free_atom(cx, key);
            has
        };

        let read_bool_flag = |name: &std::ffi::CStr, flag: u32| -> Result<Option<c_int>, JsValue> {
            let has = has_prop_str(name);
            if has < 0 {
                return Err(qjs::JS_EXCEPTION);
            }
            if has == 0 {
                return Ok(None);
            }
            let v = qjs::JS_GetPropertyStr(cx, desc, name.as_ptr());
            if qjs::JS_IsException(v) {
                return Err(v);
            }
            let b = qjs::JS_ToBool(cx, v);
            crate::runtime::quickjs::ffi_counters::free_value(cx, v);
            if b < 0 {
                return Err(qjs::JS_EXCEPTION);
            }
            Ok(Some(if b != 0 { flag as c_int } else { 0 }))
        };

        let cleanup = |cx, v, g, s, a| {
            crate::runtime::quickjs::ffi_counters::free_value(cx, v);
            crate::runtime::quickjs::ffi_counters::free_value(cx, g);
            crate::runtime::quickjs::ffi_counters::free_value(cx, s);
            crate::runtime::quickjs::ffi_counters::free_atom(cx, a);
        };

        for (name, has_flag, val_flag) in [
            (
                c"configurable",
                qjs::JS_PROP_HAS_CONFIGURABLE,
                qjs::JS_PROP_CONFIGURABLE,
            ),
            (
                c"enumerable",
                qjs::JS_PROP_HAS_ENUMERABLE,
                qjs::JS_PROP_ENUMERABLE,
            ),
            (
                c"writable",
                qjs::JS_PROP_HAS_WRITABLE,
                qjs::JS_PROP_WRITABLE,
            ),
        ] {
            match read_bool_flag(name, val_flag) {
                Ok(Some(bit)) => flags |= (has_flag as c_int) | bit,
                Ok(None) => {}
                Err(exc) => {
                    crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
                    return exc;
                }
            }
        }

        let has_value = has_prop_str(c"value");
        if has_value < 0 {
            crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
            return qjs::JS_EXCEPTION;
        }
        if has_value > 0 {
            let v = qjs::JS_GetPropertyStr(cx, desc, c"value".as_ptr());
            if qjs::JS_IsException(v) {
                crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
                return v;
            }
            value = unwrap_raw_owned(cx, v);
            crate::runtime::quickjs::ffi_counters::free_value(cx, v);
            flags |= qjs::JS_PROP_HAS_VALUE as c_int;
        }

        let has_get = has_prop_str(c"get");
        if has_get < 0 {
            cleanup(cx, value, getter, setter, atom);
            return qjs::JS_EXCEPTION;
        }
        if has_get > 0 {
            getter = qjs::JS_GetPropertyStr(cx, desc, c"get".as_ptr());
            if qjs::JS_IsException(getter) {
                crate::runtime::quickjs::ffi_counters::free_value(cx, value);
                crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
                return getter;
            }
            flags |= qjs::JS_PROP_HAS_GET as c_int;
        }

        let has_set = has_prop_str(c"set");
        if has_set < 0 {
            cleanup(cx, value, getter, setter, atom);
            return qjs::JS_EXCEPTION;
        }
        if has_set > 0 {
            setter = qjs::JS_GetPropertyStr(cx, desc, c"set".as_ptr());
            if qjs::JS_IsException(setter) {
                crate::runtime::quickjs::ffi_counters::free_value(cx, value);
                crate::runtime::quickjs::ffi_counters::free_value(cx, getter);
                crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
                return setter;
            }
            flags |= qjs::JS_PROP_HAS_SET as c_int;
        }

        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, data.node.borrow().raw);
        let rc = qjs::JS_DefineProperty(cx, raw, atom, value, getter, setter, flags);
        crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
        cleanup(cx, value, getter, setter, atom);
        if rc < 0 {
            return qjs::JS_EXCEPTION;
        }
        if rc > 0 {
            evict_child(cx, &data.node, atom);
            bump_prop(cx, &data.node, atom);
            bump_own_keys(cx, &data.node);
            qjs::JS_TRUE
        } else {
            qjs::JS_FALSE
        }
    }
}

#[expect(unsafe_code, reason = "QuickJS Draft Proxy has trap")]
pub(super) unsafe extern "C" fn draft_trap_has(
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
            return qjs::JS_ThrowTypeError(cx, c"cannot inspect a revoked store draft".as_ptr());
        }
        let prop = reactive::arg(argc, argv, 1);
        let atom = crate::runtime::quickjs::ffi_counters::value_to_atom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, data.node.borrow().raw);
        let res = qjs::JS_HasProperty(cx, raw, atom);
        crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
        crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
        if res < 0 {
            qjs::JS_EXCEPTION
        } else {
            js_bool(res > 0)
        }
    }
}

#[expect(unsafe_code, reason = "QuickJS Draft Proxy ownKeys trap")]
pub(super) unsafe extern "C" fn draft_trap_own_keys(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    let sc = classes(cx);
    // SAFETY: `this` is a live `StoreDraftHandler` on `cx`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(this, sc.draft_handler).cast::<DraftData>();
        if ptr.is_null() {
            return qjs::JS_NewArray(cx);
        }
        let data = &*ptr;
        if data.revoked.get() {
            return qjs::JS_ThrowTypeError(cx, c"cannot inspect a revoked store draft".as_ptr());
        }
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, data.node.borrow().raw);
        let mut tab: *mut qjs::JSPropertyEnum = ptr::null_mut();
        let mut len: u32 = 0;
        let flags = (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_SYMBOL_MASK) as c_int;
        let rc = qjs::JS_GetOwnPropertyNames(cx, &mut tab, &mut len, raw, flags);
        crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
        if rc < 0 {
            return qjs::JS_EXCEPTION;
        }
        let arr = qjs::JS_NewArray(cx);
        if qjs::JS_IsException(arr) {
            qjs::JS_FreePropertyEnum(cx, tab, len);
            return arr;
        }
        for i in 0..len {
            let atom = (*tab.add(i as usize)).atom;
            let key = qjs::JS_AtomToValue(cx, atom);
            if qjs::JS_IsException(key)
                || qjs::JS_DefinePropertyValueUint32(cx, arr, i, key, qjs::JS_PROP_C_W_E as c_int)
                    < 0
            {
                qjs::JS_FreePropertyEnum(cx, tab, len);
                crate::runtime::quickjs::ffi_counters::free_value(cx, arr);
                return qjs::JS_EXCEPTION;
            }
        }
        qjs::JS_FreePropertyEnum(cx, tab, len);
        arr
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS Draft Proxy getOwnPropertyDescriptor trap"
)]
pub(super) unsafe extern "C" fn draft_trap_get_own_prop_desc(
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
            return qjs::JS_ThrowTypeError(cx, c"cannot inspect a revoked store draft".as_ptr());
        }
        let prop = reactive::arg(argc, argv, 1);
        let atom = crate::runtime::quickjs::ffi_counters::value_to_atom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, data.node.borrow().raw);
        let mut desc = qjs::JSPropertyDescriptor {
            flags: 0,
            value: UNDEFINED,
            getter: UNDEFINED,
            setter: UNDEFINED,
        };
        let res = qjs::JS_GetOwnProperty(cx, &mut desc, raw, atom);
        crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
        if res <= 0 {
            crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
            return if res < 0 {
                qjs::JS_EXCEPTION
            } else {
                UNDEFINED
            };
        }
        let out = qjs::JS_NewObject(cx);
        if qjs::JS_IsException(out) {
            crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
            crate::runtime::quickjs::ffi_counters::free_value(cx, desc.value);
            crate::runtime::quickjs::ffi_counters::free_value(cx, desc.getter);
            crate::runtime::quickjs::ffi_counters::free_value(cx, desc.setter);
            return out;
        }
        let is_getset = (desc.flags & qjs::JS_PROP_GETSET as c_int) != 0;
        let is_configurable = (desc.flags & qjs::JS_PROP_CONFIGURABLE as c_int) != 0;
        let is_writable = (desc.flags & qjs::JS_PROP_WRITABLE as c_int) != 0;
        let body_ok = if is_getset {
            qjs::JS_SetPropertyStr(cx, out, c"get".as_ptr(), desc.getter) >= 0
                && qjs::JS_SetPropertyStr(cx, out, c"set".as_ptr(), desc.setter) >= 0
        } else {
            let value = if !is_configurable && !is_writable {
                desc.value
            } else {
                let wrapped = wrap_child(cx, &data.node, atom, desc.value);
                if qjs::JS_IsException(wrapped) {
                    wrapped
                } else if let Some(child_node) = node_of_proxy(cx, wrapped) {
                    crate::runtime::quickjs::ffi_counters::free_value(cx, wrapped);
                    match wrap_draft(cx, &child_node, &data.revoked) {
                        Ok(d) => d,
                        Err(exc) => exc,
                    }
                } else {
                    wrapped
                }
            };
            !qjs::JS_IsException(value)
                && qjs::JS_SetPropertyStr(cx, out, c"value".as_ptr(), value) >= 0
                && qjs::JS_SetPropertyStr(cx, out, c"writable".as_ptr(), js_bool(is_writable)) >= 0
        };
        let ok = body_ok
            && qjs::JS_SetPropertyStr(
                cx,
                out,
                c"enumerable".as_ptr(),
                js_bool((desc.flags & qjs::JS_PROP_ENUMERABLE as c_int) != 0),
            ) >= 0
            && qjs::JS_SetPropertyStr(cx, out, c"configurable".as_ptr(), js_bool(is_configurable))
                >= 0;
        crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
        if ok {
            out
        } else {
            crate::runtime::quickjs::ffi_counters::free_value(cx, out);
            qjs::JS_EXCEPTION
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
            crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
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
            crate::runtime::quickjs::ffi_counters::free_value(cx, proxy);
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
        let mut key = Some(crate::runtime::quickjs::ffi_counters::dup_atom(
            cx, sc.id_atom,
        ));
        let mut merge = false;
        if qjs::JS_IsObject(opts) {
            let key_prop = qjs::JS_GetPropertyStr(cx, opts, c"key".as_ptr());
            if qjs::JS_IsException(key_prop) {
                if let Some(a) = key {
                    crate::runtime::quickjs::ffi_counters::free_atom(cx, a);
                }
                return key_prop;
            }
            if qjs::JS_IsNull(key_prop) {
                if let Some(a) = key.take() {
                    crate::runtime::quickjs::ffi_counters::free_atom(cx, a);
                }
            } else if !qjs::JS_IsUndefined(key_prop) {
                let atom = crate::runtime::quickjs::ffi_counters::value_to_atom(cx, key_prop);
                crate::runtime::quickjs::ffi_counters::free_value(cx, key_prop);
                if atom == qjs::JS_ATOM_NULL {
                    if let Some(a) = key {
                        crate::runtime::quickjs::ffi_counters::free_atom(cx, a);
                    }
                    return qjs::JS_EXCEPTION;
                }
                if let Some(a) = key.replace(atom) {
                    crate::runtime::quickjs::ffi_counters::free_atom(cx, a);
                }
            } else {
                crate::runtime::quickjs::ffi_counters::free_value(cx, key_prop);
            }
            let merge_prop = qjs::JS_GetPropertyStr(cx, opts, c"merge".as_ptr());
            if qjs::JS_IsException(merge_prop) {
                if let Some(a) = key {
                    crate::runtime::quickjs::ffi_counters::free_atom(cx, a);
                }
                return merge_prop;
            }
            merge = qjs::JS_ToBool(cx, merge_prop) == 1;
            crate::runtime::quickjs::ffi_counters::free_value(cx, merge_prop);
        }

        make_modifier(
            cx,
            Modifier::Reconcile {
                target: crate::runtime::quickjs::ffi_counters::dup_value(cx, target),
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
                func: crate::runtime::quickjs::ffi_counters::dup_value(cx, func),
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
            crate::runtime::quickjs::ffi_counters::free_value(cx, obj);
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
                crate::runtime::quickjs::ffi_counters::free_value(cx, target);
                if let Some(a) = key {
                    crate::runtime::quickjs::ffi_counters::free_atom(cx, a);
                }
            }
            Modifier::Produce { func } => {
                crate::runtime::quickjs::ffi_counters::free_value(cx, func)
            }
        }
    }
}

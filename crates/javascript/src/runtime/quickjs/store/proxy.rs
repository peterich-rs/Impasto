//! StoreObject exotic callbacks and StoreArray native Proxy handler traps.

use super::*;

// --- StoreObject exotic callbacks -------------------------------------------

#[expect(unsafe_code, reason = "QuickJS exotic get_property callback")]
pub(super) unsafe extern "C" fn exotic_get_property(
    cx: *mut JsContext,
    obj: JsValue,
    atom: qjs::JSAtom,
    _receiver: JsValue,
) -> JsValue {
    let Some(node) = rc_from_opaque(obj, classes(cx).object) else {
        return UNDEFINED;
    };
    read_prop(cx, &node, atom)
}

#[expect(unsafe_code, reason = "QuickJS exotic has_property callback")]
pub(super) unsafe extern "C" fn exotic_has_property(
    cx: *mut JsContext,
    obj: JsValue,
    atom: qjs::JSAtom,
) -> c_int {
    let Some(node) = rc_from_opaque(obj, classes(cx).object) else {
        return 0;
    };
    if atom == classes(cx).raw_symbol {
        return 1;
    }
    track_prop(cx, &node, atom);
    // SAFETY: `node.raw` is a live object on `cx`.
    unsafe {
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, node.borrow().raw);
        let res = qjs::JS_HasProperty(cx, raw, atom);
        crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
        res
    }
}

#[expect(unsafe_code, reason = "QuickJS exotic get_own_property callback")]
pub(super) unsafe extern "C" fn exotic_get_own_property(
    cx: *mut JsContext,
    desc: *mut qjs::JSPropertyDescriptor,
    obj: JsValue,
    prop: qjs::JSAtom,
) -> c_int {
    let Some(node) = rc_from_opaque(obj, classes(cx).object) else {
        return 0;
    };
    track_prop(cx, &node, prop);
    // SAFETY: `node.raw` is live on `cx` and `desc` is supplied by QuickJS.
    unsafe {
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, node.borrow().raw);
        let res = qjs::JS_GetOwnProperty(cx, desc, raw, prop);
        crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
        if res == 1 && !desc.is_null() && ((*desc).flags & qjs::JS_PROP_GETSET as c_int) == 0 {
            (*desc).value = wrap_child(cx, &node, prop, (*desc).value);
            if qjs::JS_IsException((*desc).value) {
                return -1;
            }
        }
        res
    }
}

#[expect(unsafe_code, reason = "QuickJS exotic get_own_property_names callback")]
pub(super) unsafe extern "C" fn exotic_get_own_property_names(
    cx: *mut JsContext,
    ptab: *mut *mut qjs::JSPropertyEnum,
    plen: *mut u32,
    obj: JsValue,
) -> c_int {
    let Some(node) = rc_from_opaque(obj, classes(cx).object) else {
        return 0;
    };
    track_own_keys(cx, &node);
    // SAFETY: `node.raw` is live on `cx` and out-pointers come from QuickJS.
    unsafe {
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, node.borrow().raw);
        let flags =
            (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_SYMBOL_MASK | qjs::JS_GPN_SET_ENUM) as c_int;
        let res = qjs::JS_GetOwnPropertyNames(cx, ptab, plen, raw, flags);
        crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
        res
    }
}

#[expect(unsafe_code, reason = "QuickJS exotic read-only guard")]
pub(super) unsafe extern "C" fn exotic_set_property(
    cx: *mut JsContext,
    _obj: JsValue,
    _atom: qjs::JSAtom,
    _value: JsValue,
    _receiver: JsValue,
    flags: c_int,
) -> c_int {
    if (flags & (qjs::JS_PROP_THROW | qjs::JS_PROP_THROW_STRICT) as c_int) != 0 {
        // SAFETY: throws a TypeError on live `cx` with a static C string.
        unsafe {
            qjs::JS_ThrowTypeError(
                cx,
                c"cannot mutate a store directly; use its setter".as_ptr(),
            );
        }
        return -1;
    }
    0
}

#[expect(unsafe_code, reason = "QuickJS exotic read-only guard")]
pub(super) unsafe extern "C" fn exotic_define_own_property(
    cx: *mut JsContext,
    _this_obj: JsValue,
    _prop: qjs::JSAtom,
    _val: JsValue,
    _getter: JsValue,
    _setter: JsValue,
    flags: c_int,
) -> c_int {
    if (flags & (qjs::JS_PROP_THROW | qjs::JS_PROP_THROW_STRICT) as c_int) != 0 {
        // SAFETY: throws a TypeError on live `cx` with a static C string.
        unsafe {
            qjs::JS_ThrowTypeError(
                cx,
                c"cannot define properties on a store directly; use its setter".as_ptr(),
            );
        }
        return -1;
    }
    0
}

#[expect(unsafe_code, reason = "QuickJS exotic read-only guard")]
pub(super) unsafe extern "C" fn exotic_delete_property(
    _cx: *mut JsContext,
    _obj: JsValue,
    _prop: qjs::JSAtom,
) -> c_int {
    0
}

// --- StoreArray native Proxy handler traps ----------------------------------

#[expect(unsafe_code, reason = "QuickJS Proxy get trap on StoreArrayHandler")]
pub(super) unsafe extern "C" fn array_trap_get(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let sc = classes(cx);
    let Some(node) = rc_from_opaque(this, sc.array_handler) else {
        return UNDEFINED;
    };
    let prop = reactive::arg(argc, argv, 1);
    // SAFETY: converts borrowed property key to an owned atom on `cx` and frees it before return.
    unsafe {
        let atom = crate::runtime::quickjs::ffi_counters::value_to_atom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        if atom == sc.handler_symbol {
            crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
            return crate::runtime::quickjs::ffi_counters::dup_value(cx, this);
        }
        let val = read_prop(cx, &node, atom);
        crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
        val
    }
}

#[expect(unsafe_code, reason = "QuickJS Proxy has trap on StoreArrayHandler")]
pub(super) unsafe extern "C" fn array_trap_has(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let sc = classes(cx);
    let Some(node) = rc_from_opaque(this, sc.array_handler) else {
        return qjs::JS_FALSE;
    };
    let prop = reactive::arg(argc, argv, 1);
    // SAFETY: converts borrowed property key to atom and checks `node.raw` on `cx`.
    unsafe {
        let atom = crate::runtime::quickjs::ffi_counters::value_to_atom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        if atom == sc.raw_symbol || atom == sc.handler_symbol {
            crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
            return qjs::JS_TRUE;
        }
        if atom == sc.length_atom {
            track_own_keys(cx, &node);
        } else {
            track_prop(cx, &node, atom);
        }
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, node.borrow().raw);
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

#[expect(
    unsafe_code,
    reason = "QuickJS Proxy ownKeys trap on StoreArrayHandler"
)]
pub(super) unsafe extern "C" fn array_trap_own_keys(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    let sc = classes(cx);
    // SAFETY: builds a JS array of own property keys from `node.raw` on `cx`.
    unsafe {
        let Some(node) = rc_from_opaque(this, sc.array_handler) else {
            return qjs::JS_NewArray(cx);
        };
        track_own_keys(cx, &node);
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, node.borrow().raw);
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
    reason = "QuickJS Proxy getOwnPropertyDescriptor trap on StoreArrayHandler"
)]
pub(super) unsafe extern "C" fn array_trap_get_own_prop_desc(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let sc = classes(cx);
    let Some(node) = rc_from_opaque(this, sc.array_handler) else {
        return UNDEFINED;
    };
    let prop = reactive::arg(argc, argv, 1);
    // SAFETY: reads own property descriptor from `node.raw` and constructs a JS descriptor object.
    unsafe {
        let atom = crate::runtime::quickjs::ffi_counters::value_to_atom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        if atom == sc.length_atom {
            track_own_keys(cx, &node);
        } else {
            track_prop(cx, &node, atom);
        }
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, node.borrow().raw);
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
        let body_ok = if is_getset {
            qjs::JS_SetPropertyStr(cx, out, c"get".as_ptr(), desc.getter) >= 0
                && qjs::JS_SetPropertyStr(cx, out, c"set".as_ptr(), desc.setter) >= 0
        } else {
            let wrapped = wrap_child(cx, &node, atom, desc.value);
            !qjs::JS_IsException(wrapped)
                && qjs::JS_SetPropertyStr(cx, out, c"value".as_ptr(), wrapped) >= 0
                && qjs::JS_SetPropertyStr(
                    cx,
                    out,
                    c"writable".as_ptr(),
                    js_bool((desc.flags & qjs::JS_PROP_WRITABLE as c_int) != 0),
                ) >= 0
        };
        let ok = body_ok
            && qjs::JS_SetPropertyStr(
                cx,
                out,
                c"enumerable".as_ptr(),
                js_bool((desc.flags & qjs::JS_PROP_ENUMERABLE as c_int) != 0),
            ) >= 0
            && qjs::JS_SetPropertyStr(
                cx,
                out,
                c"configurable".as_ptr(),
                js_bool((desc.flags & qjs::JS_PROP_CONFIGURABLE as c_int) != 0),
            ) >= 0;
        crate::runtime::quickjs::ffi_counters::free_atom(cx, atom);
        if ok {
            out
        } else {
            crate::runtime::quickjs::ffi_counters::free_value(cx, out);
            qjs::JS_EXCEPTION
        }
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS Proxy trap signature requires unsafe extern C"
)]
pub(super) unsafe extern "C" fn trap_readonly_false(
    _cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    qjs::JS_FALSE
}

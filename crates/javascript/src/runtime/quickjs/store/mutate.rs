//! Path mutation, property updates, deletions, and shallow merges.

use super::*;

// --- Mutation core ----------------------------------------------------------

/// Assigns `next_val` (borrowed) to property `atom` on `node`, notifying only on change.
#[expect(
    unsafe_code,
    reason = "mutates raw object/array property and bumps version signals"
)]
pub(super) fn set_prop_value(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    atom: qjs::JSAtom,
    next_val: JsValue,
) -> Result<(), JsValue> {
    let sc = classes(cx);
    let unwrapped = unwrap_raw_owned(cx, next_val);
    // SAFETY: operates on live QuickJS values and atoms belonging to `cx`.
    unsafe {
        let (raw, is_array) = {
            let state = node.borrow();
            (qjs::JS_DupValue(cx, state.raw), state.is_array)
        };
        let old_len = if is_array {
            let mut l = 0i64;
            if qjs::JS_GetLength(cx, raw, &mut l) < 0 {
                qjs::JS_FreeValue(cx, raw);
                qjs::JS_FreeValue(cx, unwrapped);
                return Err(qjs::JS_EXCEPTION);
            }
            l
        } else {
            0
        };

        if is_array && atom == sc.length_atom {
            let mut new_len = 0i64;
            if qjs::JS_ToInt64(cx, &mut new_len, unwrapped) < 0 {
                qjs::JS_FreeValue(cx, raw);
                qjs::JS_FreeValue(cx, unwrapped);
                return Err(qjs::JS_EXCEPTION);
            }
            qjs::JS_FreeValue(cx, unwrapped);
            if new_len == old_len {
                qjs::JS_FreeValue(cx, raw);
                return Ok(());
            }
            if qjs::JS_SetLength(cx, raw, new_len) < 0 {
                qjs::JS_FreeValue(cx, raw);
                return Err(qjs::JS_EXCEPTION);
            }
            qjs::JS_FreeValue(cx, raw);
            let old_u32 = clamp_array_len(old_len);
            let new_u32 = clamp_array_len(new_len);
            if new_u32 < old_u32 {
                for idx in new_u32..old_u32 {
                    let idx_atom = qjs::JS_NewAtomUInt32(cx, idx);
                    evict_child(cx, node, idx_atom);
                    bump_prop(cx, node, idx_atom);
                    qjs::JS_FreeAtom(cx, idx_atom);
                }
            }
            bump_own_keys(cx, node);
            return Ok(());
        }

        let existed = qjs::JS_GetOwnProperty(cx, ptr::null_mut(), raw, atom);
        if existed < 0 {
            qjs::JS_FreeValue(cx, raw);
            qjs::JS_FreeValue(cx, unwrapped);
            return Err(qjs::JS_EXCEPTION);
        }
        if existed > 0 {
            let prev = qjs::JS_GetProperty(cx, raw, atom);
            if qjs::JS_IsException(prev) {
                qjs::JS_FreeValue(cx, raw);
                qjs::JS_FreeValue(cx, unwrapped);
                return Err(prev);
            }
            let same = qjs::JS_IsSameValue(cx, prev, unwrapped);
            qjs::JS_FreeValue(cx, prev);
            if same {
                qjs::JS_FreeValue(cx, raw);
                qjs::JS_FreeValue(cx, unwrapped);
                return Ok(());
            }
        }

        let rc = if !is_array && (existed == 0 || atom == sc.proto_atom) {
            qjs::JS_DefinePropertyValue(cx, raw, atom, unwrapped, qjs::JS_PROP_C_W_E as c_int)
        } else {
            qjs::JS_SetProperty(cx, raw, atom, unwrapped)
        };
        if rc < 0 {
            qjs::JS_FreeValue(cx, raw);
            return Err(qjs::JS_EXCEPTION);
        }

        let len_changed = if is_array {
            let mut new_len = 0i64;
            let _ = qjs::JS_GetLength(cx, raw, &mut new_len);
            new_len != old_len
        } else {
            false
        };
        qjs::JS_FreeValue(cx, raw);

        evict_child(cx, node, atom);
        bump_prop(cx, node, atom);
        if existed == 0 || len_changed {
            bump_own_keys(cx, node);
        }
        Ok(())
    }
}

/// Deletes property `atom` from `node`, notifying prop + own_keys signals if it existed.
#[expect(
    unsafe_code,
    reason = "deletes a property on raw target and bumps signals"
)]
pub(super) fn delete_prop(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    atom: qjs::JSAtom,
) -> Result<(), JsValue> {
    // SAFETY: operates on live `node.raw` and `atom` on `cx`.
    unsafe {
        let raw = qjs::JS_DupValue(cx, node.borrow().raw);
        let existed = qjs::JS_GetOwnProperty(cx, ptr::null_mut(), raw, atom);
        if existed <= 0 {
            qjs::JS_FreeValue(cx, raw);
            return if existed < 0 {
                Err(qjs::JS_EXCEPTION)
            } else {
                Ok(())
            };
        }
        let rc = qjs::JS_DeleteProperty(cx, raw, atom, 0);
        qjs::JS_FreeValue(cx, raw);
        if rc < 0 {
            return Err(qjs::JS_EXCEPTION);
        }
    }
    evict_child(cx, node, atom);
    bump_prop(cx, node, atom);
    bump_own_keys(cx, node);
    Ok(())
}

/// Applies a shallow merge of `patch` own enumerable properties into `node`.
#[expect(unsafe_code, reason = "iterates own enumerable keys of patch object")]
pub(super) fn merge_object(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    patch: JsValue,
) -> Result<(), JsValue> {
    let raw_patch = unwrap_raw_owned(cx, patch);
    // SAFETY: enumerates own enumerable keys of live `raw_patch` on `cx`.
    unsafe {
        let mut tab: *mut qjs::JSPropertyEnum = ptr::null_mut();
        let mut len: u32 = 0;
        let flags =
            (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_SYMBOL_MASK | qjs::JS_GPN_ENUM_ONLY) as c_int;
        let rc = qjs::JS_GetOwnPropertyNames(cx, &mut tab, &mut len, raw_patch, flags);
        if rc < 0 {
            qjs::JS_FreeValue(cx, raw_patch);
            return Err(qjs::JS_EXCEPTION);
        }
        for i in 0..len {
            let atom = (*tab.add(i as usize)).atom;
            let val = qjs::JS_GetProperty(cx, raw_patch, atom);
            if qjs::JS_IsException(val) {
                qjs::JS_FreePropertyEnum(cx, tab, len);
                qjs::JS_FreeValue(cx, raw_patch);
                return Err(val);
            }
            let res = set_prop_value(cx, node, atom, val);
            qjs::JS_FreeValue(cx, val);
            if let Err(exc) = res {
                qjs::JS_FreePropertyEnum(cx, tab, len);
                qjs::JS_FreeValue(cx, raw_patch);
                return Err(exc);
            }
        }
        qjs::JS_FreePropertyEnum(cx, tab, len);
        qjs::JS_FreeValue(cx, raw_patch);
        Ok(())
    }
}

/// Applies a `setStore(...path, value)` update recursively.
#[expect(
    unsafe_code,
    reason = "traverses JS path segments and applies fine-grained updates"
)]
pub(super) fn apply_path(
    cx: *mut JsContext,
    current_proxy: JsValue,
    path: &[JsValue],
    value: JsValue,
) -> Result<(), JsValue> {
    let Some(node) = node_of_proxy(cx, current_proxy) else {
        return Ok(());
    };
    if path.is_empty() {
        return apply_leaf(cx, current_proxy, &node, value);
    }
    let seg = path[0];
    let rest = &path[1..];
    let is_array = node.borrow().is_array;

    // SAFETY: traverses live JS path segments on `cx`.
    unsafe {
        if is_array && qjs::JS_IsFunction(cx, seg) {
            let raw = qjs::JS_DupValue(cx, node.borrow().raw);
            let mut len = 0i64;
            if qjs::JS_GetLength(cx, raw, &mut len) < 0 {
                qjs::JS_FreeValue(cx, raw);
                return Err(qjs::JS_EXCEPTION);
            }
            qjs::JS_FreeValue(cx, raw);
            for idx in 0..clamp_array_len(len) {
                let idx_atom = qjs::JS_NewAtomUInt32(cx, idx);
                let elem = r::untracked(JsHost(cx), || read_prop(cx, &node, idx_atom));
                if qjs::JS_IsException(elem) {
                    qjs::JS_FreeAtom(cx, idx_atom);
                    return Err(elem);
                }
                let matched = r::untracked(JsHost(cx), || {
                    let mut args = [elem, js_u32(idx)];
                    let r = qjs::JS_Call(cx, seg, UNDEFINED, 2, args.as_mut_ptr());
                    if qjs::JS_IsException(r) {
                        Err(r)
                    } else {
                        let b = qjs::JS_ToBool(cx, r) == 1;
                        qjs::JS_FreeValue(cx, r);
                        Ok(b)
                    }
                });
                match matched {
                    Ok(true) => {
                        let res = apply_at_atom(cx, &node, idx_atom, elem, rest, value);
                        qjs::JS_FreeValue(cx, elem);
                        qjs::JS_FreeAtom(cx, idx_atom);
                        res?;
                    }
                    Ok(false) => {
                        qjs::JS_FreeValue(cx, elem);
                        qjs::JS_FreeAtom(cx, idx_atom);
                    }
                    Err(exc) => {
                        qjs::JS_FreeValue(cx, elem);
                        qjs::JS_FreeAtom(cx, idx_atom);
                        return Err(exc);
                    }
                }
            }
            return Ok(());
        }

        if is_array && qjs::JS_IsArray(seg) {
            let mut count = 0i64;
            if qjs::JS_GetLength(cx, seg, &mut count) < 0 {
                return Err(qjs::JS_EXCEPTION);
            }
            for i in 0..clamp_array_len(count) {
                let k = qjs::JS_GetPropertyUint32(cx, seg, i);
                if qjs::JS_IsException(k) {
                    return Err(k);
                }
                let atom = qjs::JS_ValueToAtom(cx, k);
                qjs::JS_FreeValue(cx, k);
                if atom == qjs::JS_ATOM_NULL {
                    return Err(qjs::JS_EXCEPTION);
                }
                let child = r::untracked(JsHost(cx), || read_prop(cx, &node, atom));
                if qjs::JS_IsException(child) {
                    qjs::JS_FreeAtom(cx, atom);
                    return Err(child);
                }
                let res = apply_at_atom(cx, &node, atom, child, rest, value);
                qjs::JS_FreeValue(cx, child);
                qjs::JS_FreeAtom(cx, atom);
                res?;
            }
            return Ok(());
        }

        let atom = qjs::JS_ValueToAtom(cx, seg);
        if atom == qjs::JS_ATOM_NULL {
            return Err(qjs::JS_EXCEPTION);
        }
        if rest.is_empty() {
            let res = apply_field_update(cx, &node, atom, value);
            qjs::JS_FreeAtom(cx, atom);
            return res;
        }
        let child = r::untracked(JsHost(cx), || read_prop(cx, &node, atom));
        qjs::JS_FreeAtom(cx, atom);
        if qjs::JS_IsException(child) {
            return Err(child);
        }
        let res = apply_path(cx, child, rest, value);
        qjs::JS_FreeValue(cx, child);
        res
    }
}

pub(super) fn apply_at_atom(
    cx: *mut JsContext,
    parent: &Rc<RefCell<StoreNode>>,
    atom: qjs::JSAtom,
    child: JsValue,
    rest: &[JsValue],
    value: JsValue,
) -> Result<(), JsValue> {
    if rest.is_empty() {
        apply_field_update(cx, parent, atom, value)
    } else {
        apply_path(cx, child, rest, value)
    }
}

#[expect(
    unsafe_code,
    reason = "applies a modifier, updater, or shallow merge to a StoreNode"
)]
pub(super) fn apply_leaf(
    cx: *mut JsContext,
    current_proxy: JsValue,
    node: &Rc<RefCell<StoreNode>>,
    value: JsValue,
) -> Result<(), JsValue> {
    let sc = classes(cx);
    // SAFETY: inspects live `value` and invokes modifiers or updaters on `cx`.
    unsafe {
        let mod_ptr = qjs::JS_GetOpaque(value, sc.modifier).cast::<Modifier>();
        if !mod_ptr.is_null() {
            return match &*mod_ptr {
                Modifier::Reconcile { target, key, merge } => {
                    let target_dup = qjs::JS_DupValue(cx, *target);
                    let opts = ReconcileOpts {
                        key: *key,
                        merge: *merge,
                    };
                    let mut state = ReconcileCtx::default();
                    let res = reconcile_node(cx, node, target_dup, &opts, &mut state);
                    qjs::JS_FreeValue(cx, target_dup);
                    res
                }
                Modifier::Produce { func } => {
                    let fn_dup = qjs::JS_DupValue(cx, *func);
                    let res = produce_node(cx, node, fn_dup);
                    qjs::JS_FreeValue(cx, fn_dup);
                    res
                }
            };
        }
        if qjs::JS_IsFunction(cx, value) {
            let next = r::untracked(JsHost(cx), || {
                let mut args = [current_proxy];
                qjs::JS_Call(cx, value, UNDEFINED, 1, args.as_mut_ptr())
            });
            if qjs::JS_IsException(next) {
                return Err(next);
            }
            let res = apply_leaf(cx, current_proxy, node, next);
            qjs::JS_FreeValue(cx, next);
            return res;
        }
        if qjs::JS_IsObject(value) && !node.borrow().is_array {
            return merge_object(cx, node, value);
        }
        Ok(())
    }
}

#[expect(
    unsafe_code,
    reason = "applies a field-level assignment, modifier, updater, or merge"
)]
pub(super) fn apply_field_update(
    cx: *mut JsContext,
    parent: &Rc<RefCell<StoreNode>>,
    atom: qjs::JSAtom,
    value: JsValue,
) -> Result<(), JsValue> {
    let sc = classes(cx);
    // SAFETY: inspects live `value` and mutates `parent` on `cx`.
    unsafe {
        let mod_ptr = qjs::JS_GetOpaque(value, sc.modifier).cast::<Modifier>();
        if !mod_ptr.is_null() {
            let child = r::untracked(JsHost(cx), || read_prop(cx, parent, atom));
            if qjs::JS_IsException(child) {
                return Err(child);
            }
            let res = if let Some(child_node) = node_of_proxy(cx, child) {
                apply_leaf(cx, child, &child_node, value)
            } else {
                match &*mod_ptr {
                    Modifier::Reconcile { target, .. } => set_prop_value(cx, parent, atom, *target),
                    Modifier::Produce { .. } => Ok(()),
                }
            };
            qjs::JS_FreeValue(cx, child);
            return res;
        }
        if qjs::JS_IsFunction(cx, value) {
            let prev = r::untracked(JsHost(cx), || read_prop(cx, parent, atom));
            if qjs::JS_IsException(prev) {
                return Err(prev);
            }
            let next = r::untracked(JsHost(cx), || {
                let mut args = [prev];
                qjs::JS_Call(cx, value, UNDEFINED, 1, args.as_mut_ptr())
            });
            qjs::JS_FreeValue(cx, prev);
            if qjs::JS_IsException(next) {
                return Err(next);
            }
            let res = set_prop_value(cx, parent, atom, next);
            qjs::JS_FreeValue(cx, next);
            return res;
        }
        if is_wrappable(cx, value) && !qjs::JS_IsArray(value) {
            let child = r::untracked(JsHost(cx), || read_prop(cx, parent, atom));
            if qjs::JS_IsException(child) {
                return Err(child);
            }
            if let Some(child_node) = node_of_proxy(cx, child)
                && !child_node.borrow().is_array
            {
                let res = merge_object(cx, &child_node, value);
                qjs::JS_FreeValue(cx, child);
                return res;
            }
            qjs::JS_FreeValue(cx, child);
        }
    }
    set_prop_value(cx, parent, atom, value)
}

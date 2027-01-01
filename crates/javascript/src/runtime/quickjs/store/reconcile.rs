//! Native keyed and positional store reconciliation.

use super::*;

// --- Native reconcile -------------------------------------------------------

const MAX_RECONCILE_DEPTH: usize = 64;

#[derive(Default)]
pub(super) struct ReconcileCtx {
    seen: FxHashSet<(usize, usize)>,
    depth: usize,
}

#[expect(
    unsafe_code,
    reason = "dispatches structural reconcile on object or array StoreNode"
)]
pub(super) fn reconcile_node(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    next_val: JsValue,
    opts: &ReconcileOpts,
    state: &mut ReconcileCtx,
) -> Result<(), JsValue> {
    if state.depth >= MAX_RECONCILE_DEPTH {
        return Ok(());
    }
    let next_raw = unwrap_raw_owned(cx, next_val);
    // SAFETY: reads pointer addresses from live object values on `cx`.
    let (is_array, pair) = unsafe {
        let borrowed = node.borrow();
        let node_ptr = qjs::JS_VALUE_GET_PTR(borrowed.raw).addr();
        let next_ptr = if qjs::JS_IsObject(next_raw) {
            qjs::JS_VALUE_GET_PTR(next_raw).addr()
        } else {
            0
        };
        (borrowed.is_array, (node_ptr, next_ptr))
    };
    if pair.1 != 0 && !state.seen.insert(pair) {
        // SAFETY: frees owned `next_raw` on cycle exit.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, next_raw) };
        return Ok(());
    }
    state.depth += 1;
    // SAFETY: checks JS type of owned `next_raw` and frees it before returning.
    let res = unsafe {
        let res = if is_array {
            if !qjs::JS_IsArray(next_raw) {
                Err(qjs::JS_ThrowTypeError(
                    cx,
                    c"reconcile expected an array".as_ptr(),
                ))
            } else if let Some(key_atom) = opts.key {
                reconcile_array_keyed(cx, node, next_raw, key_atom, opts, state)
            } else {
                reconcile_array_positional(cx, node, next_raw, opts, state)
            }
        } else if qjs::JS_IsObject(next_raw) && !qjs::JS_IsArray(next_raw) {
            reconcile_object(cx, node, next_raw, opts, state)
        } else {
            Err(qjs::JS_ThrowTypeError(
                cx,
                c"reconcile expected an object".as_ptr(),
            ))
        };
        crate::runtime::quickjs::ffi_counters::free_value(cx, next_raw);
        res
    };
    state.depth -= 1;
    if pair.1 != 0 {
        state.seen.remove(&pair);
    }
    res
}

#[expect(
    unsafe_code,
    reason = "recursively reconciles one property of a StoreNode"
)]
pub(super) fn reconcile_prop(
    cx: *mut JsContext,
    parent: &Rc<RefCell<StoreNode>>,
    atom: qjs::JSAtom,
    next_val: JsValue,
    opts: &ReconcileOpts,
    state: &mut ReconcileCtx,
) -> Result<(), JsValue> {
    let next_raw = unwrap_raw_owned(cx, next_val);
    // SAFETY: compares and recursively diffs live QuickJS values on `cx`.
    unsafe {
        let parent_raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, parent.borrow().raw);
        let existed = qjs::JS_GetOwnProperty(cx, ptr::null_mut(), parent_raw, atom);
        if existed < 0 {
            crate::runtime::quickjs::ffi_counters::free_value(cx, parent_raw);
            crate::runtime::quickjs::ffi_counters::free_value(cx, next_raw);
            return Err(qjs::JS_EXCEPTION);
        }
        if existed > 0 {
            let prev = qjs::JS_GetProperty(cx, parent_raw, atom);
            crate::runtime::quickjs::ffi_counters::free_value(cx, parent_raw);
            if qjs::JS_IsException(prev) {
                crate::runtime::quickjs::ffi_counters::free_value(cx, next_raw);
                return Err(prev);
            }
            if qjs::JS_IsSameValue(cx, prev, next_raw) {
                crate::runtime::quickjs::ffi_counters::free_value(cx, prev);
                crate::runtime::quickjs::ffi_counters::free_value(cx, next_raw);
                return Ok(());
            }
            let both_arrays = qjs::JS_IsArray(prev) && qjs::JS_IsArray(next_raw);
            let both_plain = !both_arrays
                && is_wrappable(cx, prev)
                && is_wrappable(cx, next_raw)
                && !qjs::JS_IsArray(prev)
                && !qjs::JS_IsArray(next_raw);
            crate::runtime::quickjs::ffi_counters::free_value(cx, prev);
            if both_arrays || both_plain {
                let child_proxy = r::untracked(JsBackend(cx), || read_prop(cx, parent, atom));
                if qjs::JS_IsException(child_proxy) {
                    crate::runtime::quickjs::ffi_counters::free_value(cx, next_raw);
                    return Err(child_proxy);
                }
                if let Some(child_node) = node_of_proxy(cx, child_proxy) {
                    let res = reconcile_node(cx, &child_node, next_raw, opts, state);
                    crate::runtime::quickjs::ffi_counters::free_value(cx, child_proxy);
                    crate::runtime::quickjs::ffi_counters::free_value(cx, next_raw);
                    return res;
                }
                crate::runtime::quickjs::ffi_counters::free_value(cx, child_proxy);
            }
        } else {
            crate::runtime::quickjs::ffi_counters::free_value(cx, parent_raw);
        }
        let res = set_prop_value(cx, parent, atom, next_raw);
        crate::runtime::quickjs::ffi_counters::free_value(cx, next_raw);
        res
    }
}

#[expect(unsafe_code, reason = "diffs plain object own keys in Rust")]
pub(super) fn reconcile_object(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    next_raw: JsValue,
    opts: &ReconcileOpts,
    state: &mut ReconcileCtx,
) -> Result<(), JsValue> {
    let flags =
        (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_SYMBOL_MASK | qjs::JS_GPN_ENUM_ONLY) as c_int;
    // SAFETY: enumerates own enumerable keys on live `next_raw` and `node.raw`.
    unsafe {
        let mut next_tab: *mut qjs::JSPropertyEnum = ptr::null_mut();
        let mut next_len: u32 = 0;
        if qjs::JS_GetOwnPropertyNames(cx, &mut next_tab, &mut next_len, next_raw, flags) < 0 {
            return Err(qjs::JS_EXCEPTION);
        }

        for i in 0..next_len {
            let atom = (*next_tab.add(i as usize)).atom;
            let val = qjs::JS_GetProperty(cx, next_raw, atom);
            if qjs::JS_IsException(val) {
                qjs::JS_FreePropertyEnum(cx, next_tab, next_len);
                return Err(val);
            }
            let res = reconcile_prop(cx, node, atom, val, opts, state);
            crate::runtime::quickjs::ffi_counters::free_value(cx, val);
            if let Err(exc) = res {
                qjs::JS_FreePropertyEnum(cx, next_tab, next_len);
                return Err(exc);
            }
        }
        qjs::JS_FreePropertyEnum(cx, next_tab, next_len);

        if !opts.merge {
            let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, node.borrow().raw);
            let mut prev_tab: *mut qjs::JSPropertyEnum = ptr::null_mut();
            let mut prev_len: u32 = 0;
            let rc = qjs::JS_GetOwnPropertyNames(cx, &mut prev_tab, &mut prev_len, raw, flags);
            crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
            if rc < 0 {
                return Err(qjs::JS_EXCEPTION);
            }
            for i in 0..prev_len {
                let atom = (*prev_tab.add(i as usize)).atom;
                let in_next = qjs::JS_GetOwnProperty(cx, ptr::null_mut(), next_raw, atom);
                if in_next < 0 {
                    qjs::JS_FreePropertyEnum(cx, prev_tab, prev_len);
                    return Err(qjs::JS_EXCEPTION);
                }
                if in_next == 0
                    && let Err(exc) = delete_prop(cx, node, atom)
                {
                    qjs::JS_FreePropertyEnum(cx, prev_tab, prev_len);
                    return Err(exc);
                }
            }
            qjs::JS_FreePropertyEnum(cx, prev_tab, prev_len);
        }
        Ok(())
    }
}

#[expect(
    unsafe_code,
    reason = "extracts optional keyed identifier for array reconcile"
)]
pub(super) fn extract_item_key(
    cx: *mut JsContext,
    item: JsValue,
    key_atom: qjs::JSAtom,
) -> Result<Option<(SelectorKey, Option<qjs::JSAtom>)>, JsValue> {
    // SAFETY: reads own key property from live `item` on `cx`.
    unsafe {
        if !qjs::JS_IsObject(item) {
            return Ok(None);
        }
        let has = qjs::JS_GetOwnProperty(cx, ptr::null_mut(), item, key_atom);
        if has < 0 {
            return Err(qjs::JS_EXCEPTION);
        }
        if has == 0 {
            return Ok(None);
        }
        let kval = qjs::JS_GetProperty(cx, item, key_atom);
        if qjs::JS_IsException(kval) {
            return Err(kval);
        }
        if qjs::JS_IsUndefined(kval) || qjs::JS_IsNull(kval) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, kval);
            return Ok(None);
        }
        let key = make_key(cx, kval);
        crate::runtime::quickjs::ffi_counters::free_value(cx, kval);
        match key {
            Ok(pair) => Ok(Some(pair)),
            Err(()) => Err(qjs::JS_EXCEPTION),
        }
    }
}

#[expect(
    unsafe_code,
    reason = "keyed array reconciliation preserving item object identity"
)]
pub(super) fn reconcile_array_keyed(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    next_arr: JsValue,
    key_atom: qjs::JSAtom,
    opts: &ReconcileOpts,
    state: &mut ReconcileCtx,
) -> Result<(), JsValue> {
    struct OldItem {
        old_idx: u32,
        raw_item: JsValue,
        cached_proxy: Option<JsValue>,
    }

    // SAFETY: operates on live QuickJS arrays and frees all temporary handles before returning.
    unsafe {
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, node.borrow().raw);
        let (mut old_len_i64, mut new_len_i64) = (0i64, 0i64);
        if qjs::JS_GetLength(cx, raw, &mut old_len_i64) < 0
            || qjs::JS_GetLength(cx, next_arr, &mut new_len_i64) < 0
        {
            crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
            return Err(qjs::JS_EXCEPTION);
        }
        let old_len = clamp_array_len(old_len_i64);
        let new_len = clamp_array_len(new_len_i64);

        let mut old_by_key: FxHashMap<SelectorKey, VecDeque<OldItem>> = FxHashMap::default();
        let mut owned_atoms: Vec<qjs::JSAtom> = Vec::new();
        let mut old_raw_at: Vec<JsValue> = Vec::with_capacity(old_len as usize);
        let mut old_is_keyed: Vec<bool> = Vec::with_capacity(old_len as usize);
        let mut result: Result<(), JsValue> = Ok(());

        for i in 0..old_len {
            let item = qjs::JS_GetPropertyUint32(cx, raw, i);
            if qjs::JS_IsException(item) {
                result = Err(item);
                break;
            }
            old_raw_at.push(crate::runtime::quickjs::ffi_counters::dup_value(cx, item));
            match extract_item_key(cx, item, key_atom) {
                Ok(Some((skey, opt_atom))) => {
                    old_is_keyed.push(true);
                    if let Some(a) = opt_atom {
                        owned_atoms.push(a);
                    }
                    let idx_atom = qjs::JS_NewAtomUInt32(cx, i);
                    let cached_proxy = node
                        .borrow()
                        .children
                        .get(&idx_atom)
                        .map(|&p| crate::runtime::quickjs::ffi_counters::dup_value(cx, p));
                    crate::runtime::quickjs::ffi_counters::free_atom(cx, idx_atom);
                    old_by_key.entry(skey).or_default().push_back(OldItem {
                        old_idx: i,
                        raw_item: item,
                        cached_proxy,
                    });
                }
                Ok(None) => {
                    old_is_keyed.push(false);
                    crate::runtime::quickjs::ffi_counters::free_value(cx, item);
                }
                Err(exc) => {
                    old_is_keyed.push(false);
                    crate::runtime::quickjs::ffi_counters::free_value(cx, item);
                    result = Err(exc);
                    break;
                }
            }
        }

        let mut structure_changed = old_len != new_len;
        if result.is_ok() {
            for i in 0..new_len {
                let next_item_val = qjs::JS_GetPropertyUint32(cx, next_arr, i);
                if qjs::JS_IsException(next_item_val) {
                    result = Err(next_item_val);
                    break;
                }
                let next_item = unwrap_raw_owned(cx, next_item_val);
                crate::runtime::quickjs::ffi_counters::free_value(cx, next_item_val);

                let matched_old = match extract_item_key(cx, next_item, key_atom) {
                    Ok(Some((skey, opt_atom))) => {
                        let matched = old_by_key.get_mut(&skey).and_then(VecDeque::pop_front);
                        if let Some(a) = opt_atom {
                            crate::runtime::quickjs::ffi_counters::free_atom(cx, a);
                        }
                        matched
                    }
                    Ok(None) => None,
                    Err(exc) => {
                        crate::runtime::quickjs::ffi_counters::free_value(cx, next_item);
                        result = Err(exc);
                        break;
                    }
                };

                let idx_atom = qjs::JS_NewAtomUInt32(cx, i);
                if let Some(old_entry) = matched_old {
                    if old_entry.old_idx != i {
                        structure_changed = true;
                        let rc = qjs::JS_SetProperty(
                            cx,
                            raw,
                            idx_atom,
                            crate::runtime::quickjs::ffi_counters::dup_value(
                                cx,
                                old_entry.raw_item,
                            ),
                        );
                        if rc < 0 {
                            crate::runtime::quickjs::ffi_counters::free_atom(cx, idx_atom);
                            crate::runtime::quickjs::ffi_counters::free_value(
                                cx,
                                old_entry.raw_item,
                            );
                            if let Some(p) = old_entry.cached_proxy {
                                crate::runtime::quickjs::ffi_counters::free_value(cx, p);
                            }
                            crate::runtime::quickjs::ffi_counters::free_value(cx, next_item);
                            result = Err(qjs::JS_EXCEPTION);
                            break;
                        }
                        evict_child(cx, node, idx_atom);
                        if let Some(proxy) = old_entry.cached_proxy {
                            let owned_idx =
                                crate::runtime::quickjs::ffi_counters::dup_atom(cx, idx_atom);
                            let prev_proxy = node.borrow_mut().children.insert(owned_idx, proxy);
                            if let Some(prev_proxy) = prev_proxy {
                                crate::runtime::quickjs::ffi_counters::free_atom(cx, owned_idx);
                                crate::runtime::quickjs::ffi_counters::free_value(cx, prev_proxy);
                            }
                        }
                        bump_prop(cx, node, idx_atom);
                    } else if let Some(proxy) = old_entry.cached_proxy {
                        crate::runtime::quickjs::ffi_counters::free_value(cx, proxy);
                    }

                    let same_ref = qjs::JS_IsStrictEqual(cx, old_entry.raw_item, next_item);
                    if !same_ref
                        && is_wrappable(cx, old_entry.raw_item)
                        && is_wrappable(cx, next_item)
                    {
                        let child_proxy =
                            r::untracked(JsBackend(cx), || read_prop(cx, node, idx_atom));
                        if qjs::JS_IsException(child_proxy) {
                            result = Err(child_proxy);
                        } else if let Some(child_node) = node_of_proxy(cx, child_proxy) {
                            result = reconcile_node(cx, &child_node, next_item, opts, state);
                            crate::runtime::quickjs::ffi_counters::free_value(cx, child_proxy);
                        } else {
                            crate::runtime::quickjs::ffi_counters::free_value(cx, child_proxy);
                        }
                    }
                    crate::runtime::quickjs::ffi_counters::free_value(cx, old_entry.raw_item);
                    crate::runtime::quickjs::ffi_counters::free_value(cx, next_item);
                    crate::runtime::quickjs::ffi_counters::free_atom(cx, idx_atom);
                    if result.is_err() {
                        break;
                    }
                } else {
                    let prev_same = (i as usize) < old_raw_at.len()
                        && qjs::JS_IsSameValue(cx, old_raw_at[i as usize], next_item);
                    if !prev_same {
                        structure_changed = true;
                    }
                    let slot_was_keyed = old_is_keyed.get(i as usize).copied().unwrap_or(false);
                    result = if slot_was_keyed {
                        // Never mutate an old keyed item in place when a new/unmatched item
                        // lands on its former slot (for example during prepend or insert).
                        set_prop_value(cx, node, idx_atom, next_item)
                    } else {
                        reconcile_prop(cx, node, idx_atom, next_item, opts, state)
                    };
                    crate::runtime::quickjs::ffi_counters::free_value(cx, next_item);
                    crate::runtime::quickjs::ffi_counters::free_atom(cx, idx_atom);
                    if result.is_err() {
                        break;
                    }
                }
            }
        }

        if result.is_ok() && new_len < old_len {
            let _ = qjs::JS_SetLength(cx, raw, i64::from(new_len));
            for i in new_len..old_len {
                let idx_atom = qjs::JS_NewAtomUInt32(cx, i);
                evict_child(cx, node, idx_atom);
                bump_prop(cx, node, idx_atom);
                crate::runtime::quickjs::ffi_counters::free_atom(cx, idx_atom);
            }
        }

        for v in old_raw_at {
            crate::runtime::quickjs::ffi_counters::free_value(cx, v);
        }
        for a in owned_atoms {
            crate::runtime::quickjs::ffi_counters::free_atom(cx, a);
        }
        for q in old_by_key.into_values() {
            for entry in q {
                crate::runtime::quickjs::ffi_counters::free_value(cx, entry.raw_item);
                if let Some(p) = entry.cached_proxy {
                    crate::runtime::quickjs::ffi_counters::free_value(cx, p);
                }
            }
        }
        crate::runtime::quickjs::ffi_counters::free_value(cx, raw);

        if result.is_ok() && structure_changed {
            bump_own_keys(cx, node);
        }
        result
    }
}

#[expect(unsafe_code, reason = "positional array reconciliation")]
pub(super) fn reconcile_array_positional(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    next_arr: JsValue,
    opts: &ReconcileOpts,
    state: &mut ReconcileCtx,
) -> Result<(), JsValue> {
    // SAFETY: operates on live QuickJS arrays belonging to `cx`.
    unsafe {
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, node.borrow().raw);
        let (mut old_len_i64, mut new_len_i64) = (0i64, 0i64);
        if qjs::JS_GetLength(cx, raw, &mut old_len_i64) < 0
            || qjs::JS_GetLength(cx, next_arr, &mut new_len_i64) < 0
        {
            crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
            return Err(qjs::JS_EXCEPTION);
        }
        let old_len = clamp_array_len(old_len_i64);
        let new_len = clamp_array_len(new_len_i64);
        for i in 0..new_len {
            let next_item = qjs::JS_GetPropertyUint32(cx, next_arr, i);
            if qjs::JS_IsException(next_item) {
                crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
                return Err(next_item);
            }
            let idx_atom = qjs::JS_NewAtomUInt32(cx, i);
            let res = reconcile_prop(cx, node, idx_atom, next_item, opts, state);
            crate::runtime::quickjs::ffi_counters::free_atom(cx, idx_atom);
            crate::runtime::quickjs::ffi_counters::free_value(cx, next_item);
            if let Err(exc) = res {
                crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
                return Err(exc);
            }
        }
        if new_len < old_len {
            let _ = qjs::JS_SetLength(cx, raw, i64::from(new_len));
            for i in new_len..old_len {
                let idx_atom = qjs::JS_NewAtomUInt32(cx, i);
                evict_child(cx, node, idx_atom);
                bump_prop(cx, node, idx_atom);
                crate::runtime::quickjs::ffi_counters::free_atom(cx, idx_atom);
            }
        }
        crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
        if new_len != old_len {
            bump_own_keys(cx, node);
        }
        Ok(())
    }
}

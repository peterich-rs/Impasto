//! QuickJS GC mark and finalizer callbacks for store proxies, drafts, and modifiers.

use super::*;

// --- GC mark and finalizers -------------------------------------------------

#[expect(
    unsafe_code,
    reason = "QuickJS GC mark for StoreObject and StoreArrayHandler"
)]
pub(super) unsafe extern "C" fn store_node_mark(
    rt: *mut qjs::JSRuntime,
    obj: JsValue,
    mark_fn: qjs::JS_MarkFunc,
) {
    // SAFETY: `obj` is a live `StoreObject` or `StoreArrayHandler` on `rt`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<RefCell<StoreNode>>();
        if ptr.is_null() {
            return;
        }
        let state = (*ptr).borrow();
        qjs::JS_MarkValue(rt, state.raw, mark_fn);
        for &child in state.children.values() {
            qjs::JS_MarkValue(rt, child, mark_fn);
        }
    }
}

pub(super) fn release_store_node_parts(
    rt: *mut qjs::JSRuntime,
    raw: JsValue,
    props: FxHashMap<qjs::JSAtom, VersionSignal>,
    own_keys: Option<VersionSignal>,
    children: FxHashMap<qjs::JSAtom, JsValue>,
) {
    if let Some(vm_state) = opaque::of_runtime(rt) {
        let mut held_list = Vec::with_capacity(props.len() + usize::from(own_keys.is_some()));
        #[expect(
            unsafe_code,
            reason = "releasing reactive handles owned by finalized StoreNode"
        )]
        // SAFETY: `vm_state` owns the live graph; no QuickJS release occurs while borrowed.
        unsafe {
            let g = &mut (*vm_state).graph;
            for sig in props.values().chain(own_keys.iter()) {
                if g.live(sig.id, sig.generation, u32::MAX)
                    && let Some(held) = g.drop_handle(sig.id)
                {
                    held_list.push(held);
                }
            }
        }
        for held in held_list {
            release_held(held, rt);
        }
    }
    #[expect(
        unsafe_code,
        reason = "freeing QuickJS values and atoms owned by finalized StoreNode"
    )]
    // SAFETY: releases all owned JS values and atoms on `rt`.
    unsafe {
        crate::runtime::quickjs::ffi_counters::free_value_rt(rt, raw);
        for (atom, _) in props {
            crate::runtime::quickjs::ffi_counters::free_atom_rt(rt, atom);
        }
        for (atom, child) in children {
            crate::runtime::quickjs::ffi_counters::free_atom_rt(rt, atom);
            crate::runtime::quickjs::ffi_counters::free_value_rt(rt, child);
        }
    }
}

pub(super) fn release_store_node(rt: *mut qjs::JSRuntime, node: Rc<RefCell<StoreNode>>) {
    if Rc::strong_count(&node) > 1 {
        return;
    }
    let (raw, props, own_keys, children) = {
        let mut state = node.borrow_mut();
        state.rt = ptr::null_mut();
        (
            std::mem::replace(&mut state.raw, UNDEFINED),
            std::mem::take(&mut state.props),
            state.own_keys.take(),
            std::mem::take(&mut state.children),
        )
    };
    release_store_node_parts(rt, raw, props, own_keys, children);
}

#[expect(
    unsafe_code,
    reason = "QuickJS finalizer for StoreObject and StoreArrayHandler"
)]
pub(super) unsafe extern "C" fn store_node_finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: `obj` owns one strong `Rc` pointer stored in its opaque slot.
    let node = unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<RefCell<StoreNode>>();
        if ptr.is_null() {
            return;
        }
        Rc::from_raw(ptr)
    };
    node.borrow_mut().primary_alive = false;
    release_store_node(rt, node);
}

#[expect(unsafe_code, reason = "QuickJS GC mark for StoreDraftHandler")]
pub(super) unsafe extern "C" fn draft_mark(
    rt: *mut qjs::JSRuntime,
    obj: JsValue,
    mark_fn: qjs::JS_MarkFunc,
) {
    // SAFETY: `obj` is a live `StoreDraftHandler` instance on `rt`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<DraftData>();
        if ptr.is_null() {
            return;
        }
        let state = (*ptr).node.borrow();
        // Only one owner marks `raw` and `children` per `StoreNode` so QuickJS
        // GC never double-decrements their refcounts.
        if state.primary_alive || state.draft_owners.first().copied() != Some(ptr.addr()) {
            return;
        }
        qjs::JS_MarkValue(rt, state.raw, mark_fn);
        for &child in state.children.values() {
            qjs::JS_MarkValue(rt, child, mark_fn);
        }
    }
}

#[expect(unsafe_code, reason = "QuickJS finalizer for StoreDraftHandler")]
pub(super) unsafe extern "C" fn draft_finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: `obj` owns one boxed `DraftData` in its opaque slot.
    let (draft, addr) = unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<DraftData>();
        if ptr.is_null() {
            return;
        }
        (*Box::from_raw(ptr), ptr.addr())
    };
    draft
        .node
        .borrow_mut()
        .draft_owners
        .retain(|&id| id != addr);
    release_store_node(rt, draft.node);
}

#[expect(unsafe_code, reason = "QuickJS GC mark for StoreModifier")]
pub(super) unsafe extern "C" fn modifier_mark(
    rt: *mut qjs::JSRuntime,
    obj: JsValue,
    mark_fn: qjs::JS_MarkFunc,
) {
    // SAFETY: `obj` is a live `StoreModifier` instance on `rt`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<Modifier>();
        if ptr.is_null() {
            return;
        }
        match &*ptr {
            Modifier::Reconcile { target, .. } => qjs::JS_MarkValue(rt, *target, mark_fn),
            Modifier::Produce { func } => qjs::JS_MarkValue(rt, *func, mark_fn),
        }
    }
}

#[expect(unsafe_code, reason = "QuickJS finalizer for StoreModifier")]
pub(super) unsafe extern "C" fn modifier_finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: `obj` owns one boxed `Modifier` whose JS values belong to `rt`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<Modifier>();
        if ptr.is_null() {
            return;
        }
        let modifier = *Box::from_raw(ptr);
        match modifier {
            Modifier::Reconcile { target, key, .. } => {
                crate::runtime::quickjs::ffi_counters::free_value_rt(rt, target);
                if let Some(a) = key {
                    crate::runtime::quickjs::ffi_counters::free_atom_rt(rt, a);
                }
            }
            Modifier::Produce { func } => {
                crate::runtime::quickjs::ffi_counters::free_value_rt(rt, func)
            }
        }
    }
}

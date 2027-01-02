//! Native fine-grained reactive `store`, `reconcile`, `produce`, and `unwrap`.
//!
//! Plain objects use a QuickJS exotic class (`JSClassExoticMethods`) for direct
//! Rust dispatch with zero JS Proxy overhead. Arrays use `JS_NewProxy` backed by
//! a lightweight native handler instance sharing a single CFunction prototype,
//! preserving 100% `Array.isArray`, `<Each>`, and `JSON.stringify` compatibility.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::c_int,
    ptr,
    rc::Rc,
};

use crate::reactive::{self as r, Equals};
use rquickjs::qjs;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{
    opaque,
    reactive::{self, JsBackend, finish, graph, new_function, release_held},
    selector::{SelectorKey, make_key},
};

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;

#[inline]
fn js_bool(v: bool) -> JsValue {
    if v { qjs::JS_TRUE } else { qjs::JS_FALSE }
}

#[inline]
fn js_i32(v: i32) -> JsValue {
    qjs::JS_NewFloat64(f64::from(v))
}

#[inline]
fn js_u32(v: u32) -> JsValue {
    qjs::JS_NewFloat64(f64::from(v))
}

#[inline]
fn clamp_array_len(len: i64) -> u32 {
    u32::try_from(len.clamp(0, i64::from(u32::MAX))).unwrap_or(0)
}

/// Consumes ALL owned fields (`value`, `getter`, `setter`) of a hit `JSPropertyDescriptor`
/// (`JS_GetOwnProperty` == 1) and returns a descriptor object or `qjs::JS_EXCEPTION`.
/// Never short-circuits `desc.setter` when `JS_SetPropertyStr(cx, out, c"get", desc.getter) < 0`.
#[expect(
    unsafe_code,
    reason = "consumes QuickJS JSPropertyDescriptor fields on live cx"
)]
pub(super) unsafe fn build_js_descriptor(
    cx: *mut JsContext,
    desc: qjs::JSPropertyDescriptor,
    map_data_value: impl FnOnce(*mut JsContext, JsValue, c_int) -> JsValue,
) -> JsValue {
    // SAFETY: `cx` is live and `desc.{value,getter,setter}` are owned values from `JS_GetOwnProperty`.
    unsafe {
        let out = qjs::JS_NewObject(cx);
        if qjs::JS_IsException(out) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, desc.value);
            crate::runtime::quickjs::ffi_counters::free_value(cx, desc.getter);
            crate::runtime::quickjs::ffi_counters::free_value(cx, desc.setter);
            return out;
        }
        let is_getset = (desc.flags & qjs::JS_PROP_GETSET as c_int) != 0;
        let is_configurable = (desc.flags & qjs::JS_PROP_CONFIGURABLE as c_int) != 0;
        let is_writable = (desc.flags & qjs::JS_PROP_WRITABLE as c_int) != 0;
        let body_ok = if is_getset {
            let get_rc = qjs::JS_SetPropertyStr(cx, out, c"get".as_ptr(), desc.getter);
            if get_rc < 0 {
                crate::runtime::quickjs::ffi_counters::free_value(cx, desc.setter);
                false
            } else {
                qjs::JS_SetPropertyStr(cx, out, c"set".as_ptr(), desc.setter) >= 0
            }
        } else {
            let mapped = map_data_value(cx, desc.value, desc.flags);
            !qjs::JS_IsException(mapped)
                && qjs::JS_SetPropertyStr(cx, out, c"value".as_ptr(), mapped) >= 0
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
        if ok {
            out
        } else {
            crate::runtime::quickjs::ffi_counters::free_value(cx, out);
            qjs::JS_EXCEPTION
        }
    }
}

/// Context-scoped class IDs, prototype intrinsics, and private symbols for stores.
#[derive(Clone, Copy)]
pub(crate) struct StoreClasses {
    pub(crate) object: qjs::JSClassID,
    pub(crate) array_handler: qjs::JSClassID,
    pub(crate) draft_handler: qjs::JSClassID,
    pub(crate) modifier: qjs::JSClassID,
    pub(crate) plain_object_class_id: qjs::JSClassID,
    pub(crate) object_proto: JsValue,
    pub(crate) array_handler_proto: JsValue,
    pub(crate) draft_handler_proto: JsValue,
    pub(crate) raw_symbol: qjs::JSAtom,
    pub(crate) handler_symbol: qjs::JSAtom,
    pub(crate) length_atom: qjs::JSAtom,
    pub(crate) iterator_atom: qjs::JSAtom,
    pub(crate) id_atom: qjs::JSAtom,
    pub(crate) proto_atom: qjs::JSAtom,
}

impl StoreClasses {
    /// Releases owned QuickJS values and atoms during context teardown.
    #[expect(
        unsafe_code,
        reason = "releasing context-owned intrinsics during teardown"
    )]
    pub(super) fn free_all(self, cx: *mut JsContext) {
        // SAFETY: these intrinsics belong to `cx` and are freed once at teardown.
        unsafe {
            crate::runtime::quickjs::ffi_counters::free_value(cx, self.object_proto);
            crate::runtime::quickjs::ffi_counters::free_value(cx, self.array_handler_proto);
            crate::runtime::quickjs::ffi_counters::free_value(cx, self.draft_handler_proto);
            crate::runtime::quickjs::ffi_counters::free_atom(cx, self.raw_symbol);
            crate::runtime::quickjs::ffi_counters::free_atom(cx, self.handler_symbol);
            crate::runtime::quickjs::ffi_counters::free_atom(cx, self.length_atom);
            crate::runtime::quickjs::ffi_counters::free_atom(cx, self.iterator_atom);
            crate::runtime::quickjs::ffi_counters::free_atom(cx, self.id_atom);
            crate::runtime::quickjs::ffi_counters::free_atom(cx, self.proto_atom);
        }
    }
}

#[derive(Clone, Copy)]
struct VersionSignal {
    id: u32,
    generation: u32,
    version: i32,
}

/// Reactive metadata associated with one wrapped plain object or array.
struct StoreNode {
    rt: *mut qjs::JSRuntime,
    raw: JsValue,
    is_array: bool,
    /// Per-property lazy version signals; keys are owned `JSAtom`s.
    props: FxHashMap<qjs::JSAtom, VersionSignal>,
    /// Structural / key-set / array-length version signal.
    own_keys: Option<VersionSignal>,
    /// Cached child proxies keyed by owned `JSAtom` so `state.a === state.a`.
    children: FxHashMap<qjs::JSAtom, JsValue>,
}

impl StoreNode {
    fn new(rt: *mut qjs::JSRuntime, raw: JsValue, is_array: bool) -> Self {
        Self {
            rt,
            raw,
            is_array,
            props: FxHashMap::default(),
            own_keys: None,
            children: FxHashMap::default(),
        }
    }
}

impl Drop for StoreNode {
    fn drop(&mut self) {
        if self.rt.is_null() {
            return;
        }
        let rt = std::mem::replace(&mut self.rt, ptr::null_mut());
        let raw = std::mem::replace(&mut self.raw, UNDEFINED);
        let props = std::mem::take(&mut self.props);
        let own_keys = self.own_keys.take();
        let children = std::mem::take(&mut self.children);
        release_store_node_parts(rt, raw, props, own_keys, children);
    }
}

struct DraftData {
    node: Rc<RefCell<StoreNode>>,
    /// Strong QuickJS reference (`dup_value`) to the primary `StoreObject` / `StoreArray` proxy,
    /// making the draft -> primary -> raw/children ownership edge unconditionally visible to `JS_RunGC`.
    primary: JsValue,
    revoked: Rc<Cell<bool>>,
}

struct ReconcileOpts {
    key: Option<qjs::JSAtom>,
    merge: bool,
}

enum Modifier {
    Reconcile {
        target: JsValue,
        key: Option<qjs::JSAtom>,
        merge: bool,
    },
    Produce {
        func: JsValue,
    },
}

static STORE_OBJECT_EXOTIC: qjs::JSClassExoticMethods = qjs::JSClassExoticMethods {
    get_own_property: Some(exotic_get_own_property),
    get_own_property_names: Some(exotic_get_own_property_names),
    delete_property: Some(exotic_delete_property),
    define_own_property: Some(exotic_define_own_property),
    has_property: Some(exotic_has_property),
    get_property: Some(exotic_get_property),
    set_property: Some(exotic_set_property),
};

struct PartialStoreClasses {
    cx: *mut JsContext,
    values: [Option<JsValue>; 3],
    atoms: [Option<qjs::JSAtom>; 6],
}

impl PartialStoreClasses {
    fn new(cx: *mut JsContext) -> Self {
        Self {
            cx,
            values: [None; 3],
            atoms: [None; 6],
        }
    }

    #[expect(unsafe_code, reason = "checks exception tag on newly created JSValue")]
    unsafe fn track_value(&mut self, slot: usize, val: JsValue) -> rquickjs::Result<JsValue> {
        // SAFETY: `val` is a live result returned by QuickJS on `self.cx`.
        if unsafe { qjs::JS_IsException(val) } {
            return Err(rquickjs::Error::Exception);
        }
        self.values[slot] = Some(val);
        Ok(val)
    }

    fn track_atom(&mut self, slot: usize, atom: qjs::JSAtom) -> rquickjs::Result<qjs::JSAtom> {
        if atom == qjs::JS_ATOM_NULL {
            return Err(rquickjs::Error::Exception);
        }
        self.atoms[slot] = Some(atom);
        Ok(atom)
    }

    #[expect(
        unsafe_code,
        reason = "converts a newly created symbol JSValue to an owned JSAtom and frees the symbol"
    )]
    unsafe fn symbol_to_atom(
        &mut self,
        slot: usize,
        val: JsValue,
    ) -> rquickjs::Result<qjs::JSAtom> {
        // SAFETY: `val` was returned by QuickJS on `self.cx`.
        if unsafe { qjs::JS_IsException(val) } {
            return Err(rquickjs::Error::Exception);
        }
        // SAFETY: `val` is an owned non-exception JSValue on `self.cx`.
        let atom = unsafe { crate::runtime::quickjs::ffi_counters::value_to_atom(self.cx, val) };
        // SAFETY: `val` is owned and no longer needed after conversion.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(self.cx, val) };
        self.track_atom(slot, atom)
    }

    fn disarm(&mut self) {
        self.values = [None; 3];
        self.atoms = [None; 6];
    }
}

impl Drop for PartialStoreClasses {
    #[expect(
        unsafe_code,
        reason = "frees only initialized QuickJS values and atoms on rollback"
    )]
    fn drop(&mut self) {
        for slot in &mut self.values {
            if let Some(val) = slot.take() {
                // SAFETY: `val` is owned by `self.cx`.
                unsafe { crate::runtime::quickjs::ffi_counters::free_value(self.cx, val) };
            }
        }
        for slot in &mut self.atoms {
            if let Some(atom) = slot.take() {
                // SAFETY: `atom` is owned by `self.cx`.
                unsafe { crate::runtime::quickjs::ffi_counters::free_atom(self.cx, atom) };
            }
        }
    }
}

/// Registers all store native classes, handler prototypes, and private symbols.
#[expect(
    unsafe_code,
    reason = "registering native classes and symbols on the live QuickJS context"
)]
pub(super) fn register(cx: *mut JsContext) -> rquickjs::Result<StoreClasses> {
    // SAFETY: `cx` is the live primary context being initialized.
    unsafe {
        let rt = qjs::JS_GetRuntime(cx);
        let mut guard = PartialStoreClasses::new(cx);

        let sample = qjs::JS_NewObject(cx);
        if qjs::JS_IsException(sample) {
            return Err(rquickjs::Error::Exception);
        }
        let plain_object_class_id = qjs::JS_GetClassID(sample);
        let raw_object_proto = qjs::JS_GetPrototype(cx, sample);
        crate::runtime::quickjs::ffi_counters::free_value(cx, sample);
        let object_proto = guard.track_value(0, raw_object_proto)?;

        let reg_class = |name: &'static std::ffi::CStr,
                         finalizer: qjs::JSClassFinalizer,
                         gc_mark: qjs::JSClassGCMark,
                         exotic: *mut qjs::JSClassExoticMethods,
                         proto: JsValue|
         -> rquickjs::Result<qjs::JSClassID> {
            let mut id: qjs::JSClassID = 0;
            qjs::JS_NewClassID(rt, &mut id);
            let def = qjs::JSClassDef {
                class_name: name.as_ptr(),
                finalizer,
                gc_mark,
                call: None,
                exotic,
            };
            if qjs::JS_NewClass(rt, id, &def) < 0 {
                crate::runtime::quickjs::ffi_counters::free_value(cx, proto);
                return Err(rquickjs::Error::Allocation);
            }
            qjs::JS_SetClassProto(cx, id, proto);
            Ok(id)
        };

        let object = reg_class(
            c"StoreObject",
            Some(store_node_finalize),
            Some(store_node_mark),
            ptr::from_ref(&STORE_OBJECT_EXOTIC).cast_mut(),
            crate::runtime::quickjs::ffi_counters::dup_value(cx, object_proto),
        )?;

        let array_handler_proto = guard.track_value(
            1,
            build_handler_proto(
                cx,
                &[
                    (c"get", array_trap_get, 3),
                    (c"has", array_trap_has, 2),
                    (c"ownKeys", array_trap_own_keys, 1),
                    (c"getOwnPropertyDescriptor", array_trap_get_own_prop_desc, 2),
                    (c"set", trap_readonly_false, 4),
                    (c"defineProperty", trap_readonly_false, 3),
                    (c"deleteProperty", trap_readonly_false, 2),
                ],
            )?,
        )?;
        let array_handler = reg_class(
            c"StoreArrayHandler",
            Some(store_node_finalize),
            Some(store_node_mark),
            ptr::null_mut(),
            crate::runtime::quickjs::ffi_counters::dup_value(cx, array_handler_proto),
        )?;

        let draft_handler_proto = guard.track_value(
            2,
            build_handler_proto(
                cx,
                &[
                    (c"get", draft_trap_get, 3),
                    (c"set", draft_trap_set, 4),
                    (c"deleteProperty", draft_trap_delete, 2),
                    (c"defineProperty", draft_trap_define_property, 3),
                    (c"has", draft_trap_has, 2),
                    (c"ownKeys", draft_trap_own_keys, 1),
                    (c"getOwnPropertyDescriptor", draft_trap_get_own_prop_desc, 2),
                ],
            )?,
        )?;
        let draft_handler = reg_class(
            c"StoreDraftHandler",
            Some(draft_finalize),
            Some(draft_mark),
            ptr::null_mut(),
            crate::runtime::quickjs::ffi_counters::dup_value(cx, draft_handler_proto),
        )?;

        let modifier = reg_class(
            c"StoreModifier",
            Some(modifier_finalize),
            Some(modifier_mark),
            ptr::null_mut(),
            crate::runtime::quickjs::ffi_counters::dup_value(cx, object_proto),
        )?;

        let raw_symbol = guard.symbol_to_atom(
            0,
            qjs::JS_NewSymbol(cx, c"impasto.store.raw".as_ptr(), false),
        )?;
        let handler_symbol = guard.symbol_to_atom(
            1,
            qjs::JS_NewSymbol(cx, c"impasto.store.handler".as_ptr(), false),
        )?;

        let length_atom = guard.track_atom(2, qjs::JS_NewAtom(cx, c"length".as_ptr()))?;
        let id_atom = guard.track_atom(3, qjs::JS_NewAtom(cx, c"id".as_ptr()))?;
        let proto_atom = guard.track_atom(4, qjs::JS_NewAtom(cx, c"__proto__".as_ptr()))?;

        let global = qjs::JS_GetGlobalObject(cx);
        if qjs::JS_IsException(global) {
            return Err(rquickjs::Error::Exception);
        }
        let sym_ctor = qjs::JS_GetPropertyStr(cx, global, c"Symbol".as_ptr());
        crate::runtime::quickjs::ffi_counters::free_value(cx, global);
        if qjs::JS_IsException(sym_ctor) {
            return Err(rquickjs::Error::Exception);
        }
        let iter_sym = qjs::JS_GetPropertyStr(cx, sym_ctor, c"iterator".as_ptr());
        crate::runtime::quickjs::ffi_counters::free_value(cx, sym_ctor);
        let iterator_atom = guard.symbol_to_atom(5, iter_sym)?;

        guard.disarm();
        Ok(StoreClasses {
            object,
            array_handler,
            draft_handler,
            modifier,
            plain_object_class_id,
            object_proto,
            array_handler_proto,
            draft_handler_proto,
            raw_symbol,
            handler_symbol,
            length_atom,
            iterator_atom,
            id_atom,
            proto_atom,
        })
    }
}

#[expect(
    unsafe_code,
    reason = "constructs a prototype object populated with native traps"
)]
fn build_handler_proto(
    cx: *mut JsContext,
    methods: &[(&'static std::ffi::CStr, reactive::Native, c_int)],
) -> rquickjs::Result<JsValue> {
    // SAFETY: `cx` is live and all methods are static C functions.
    unsafe {
        let proto = qjs::JS_NewObject(cx);
        if qjs::JS_IsException(proto) {
            return Err(rquickjs::Error::Exception);
        }
        for &(name, func, length) in methods {
            let f = new_function(cx, name, func, length);
            if qjs::JS_IsException(f) || qjs::JS_SetPropertyStr(cx, proto, name.as_ptr(), f) < 0 {
                crate::runtime::quickjs::ffi_counters::free_value(cx, proto);
                return Err(rquickjs::Error::Exception);
            }
        }
        Ok(proto)
    }
}

#[inline]
#[expect(
    unsafe_code,
    reason = "short read of optional context store class metadata"
)]
fn classes_opt(cx: *mut JsContext) -> Option<StoreClasses> {
    // SAFETY: `StoreClasses` is Copy and lives inside the installed graph.
    unsafe { graph(cx) }.data.store
}

#[inline]
#[expect(unsafe_code, reason = "initializes store classes lazily on first use")]
fn ensure_classes(cx: *mut JsContext) -> Result<StoreClasses, JsValue> {
    if let Some(sc) = classes_opt(cx) {
        return Ok(sc);
    }
    let sc = register(cx).map_err(|_| {
        // SAFETY: preserve any existing pending exception (such as OOM) on `cx`.
        unsafe {
            if qjs::JS_HasException(cx) {
                qjs::JS_EXCEPTION
            } else {
                qjs::JS_ThrowInternalError(cx, c"store initialization failed".as_ptr())
            }
        }
    })?;
    // SAFETY: short borrow to cache initialized `StoreClasses` on the installed graph.
    unsafe { graph(cx) }.data.store = Some(sc);
    Ok(sc)
}

#[inline]
fn classes(cx: *mut JsContext) -> StoreClasses {
    classes_opt(cx).unwrap_or_else(|| unreachable!("store classes must be initialized"))
}

/// Whether `val` is a reactive store proxy (`StoreObject` or `StoreArray`).
#[expect(unsafe_code, reason = "checks native class opaque on a live JSValue")]
pub(super) fn is_store_proxy(cx: *mut JsContext, val: JsValue) -> bool {
    let Some(sc) = classes_opt(cx) else {
        return false;
    };
    // SAFETY: `val` is live on `cx`.
    unsafe {
        if !qjs::JS_IsObject(val) {
            return false;
        }
        if !qjs::JS_GetOpaque(val, sc.object).is_null() {
            return true;
        }
        if qjs::JS_IsProxy(val) {
            let handler = qjs::JS_GetProxyHandler(cx, val);
            if qjs::JS_IsException(handler) {
                crate::runtime::quickjs::ffi_counters::free_value(cx, qjs::JS_GetException(cx));
                return false;
            }
            let matched = !qjs::JS_GetOpaque(handler, sc.array_handler).is_null();
            crate::runtime::quickjs::ffi_counters::free_value(cx, handler);
            return matched;
        }
        false
    }
}

/// Checks whether `val` is a plain object or array eligible for fine-grained wrapping.
#[expect(
    unsafe_code,
    reason = "inspects QuickJS class ID and prototype of live value"
)]
fn is_wrappable(cx: *mut JsContext, val: JsValue) -> bool {
    // SAFETY: `val` is a live JSValue on `cx`.
    unsafe {
        if !qjs::JS_IsObject(val) || qjs::JS_IsFunction(cx, val) {
            return false;
        }
        let sc = classes(cx);
        let cid = qjs::JS_GetClassID(val);
        if cid == sc.object
            || cid == sc.array_handler
            || cid == sc.modifier
            || cid == sc.draft_handler
        {
            return false;
        }
        if qjs::JS_IsArray(val) {
            return true;
        }
        if cid != sc.plain_object_class_id {
            return false;
        }
        let proto = qjs::JS_GetPrototype(cx, val);
        if qjs::JS_IsException(proto) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, qjs::JS_GetException(cx));
            return false;
        }
        let plain = qjs::JS_IsNull(proto) || qjs::JS_IsStrictEqual(cx, proto, sc.object_proto);
        crate::runtime::quickjs::ffi_counters::free_value(cx, proto);
        plain
    }
}

/// Unwraps a store proxy back to its raw target (returns an owned `JsValue`).
#[expect(
    unsafe_code,
    reason = "reads the raw target of a live store proxy or dups val"
)]
fn unwrap_raw_owned(cx: *mut JsContext, val: JsValue) -> JsValue {
    // SAFETY: `val` is live on `cx`.
    unsafe {
        let Some(sc) = classes_opt(cx) else {
            return crate::runtime::quickjs::ffi_counters::dup_value(cx, val);
        };
        if !qjs::JS_IsObject(val) {
            return crate::runtime::quickjs::ffi_counters::dup_value(cx, val);
        }
        let obj_ptr = qjs::JS_GetOpaque(val, sc.object).cast::<RefCell<StoreNode>>();
        if !obj_ptr.is_null() {
            let raw = (*obj_ptr).borrow().raw;
            return crate::runtime::quickjs::ffi_counters::dup_value(cx, raw);
        }
        if qjs::JS_IsProxy(val) {
            let handler = qjs::JS_GetProxyHandler(cx, val);
            if qjs::JS_IsException(handler) {
                crate::runtime::quickjs::ffi_counters::free_value(cx, qjs::JS_GetException(cx));
                return crate::runtime::quickjs::ffi_counters::dup_value(cx, val);
            }
            let is_store_arr = !qjs::JS_GetOpaque(handler, sc.array_handler).is_null();
            let is_draft = !qjs::JS_GetOpaque(handler, sc.draft_handler).is_null();
            crate::runtime::quickjs::ffi_counters::free_value(cx, handler);
            if is_store_arr || is_draft {
                let target = qjs::JS_GetProxyTarget(cx, val);
                if qjs::JS_IsException(target) {
                    crate::runtime::quickjs::ffi_counters::free_value(cx, qjs::JS_GetException(cx));
                    return crate::runtime::quickjs::ffi_counters::dup_value(cx, val);
                }
                return target;
            }
        }
        crate::runtime::quickjs::ffi_counters::dup_value(cx, val)
    }
}

/// Extracts a cloned `Rc<RefCell<StoreNode>>` from a `StoreObject` or `StoreArray` proxy.
#[expect(unsafe_code, reason = "extracts StoreNode Rc from a live store proxy")]
fn node_of_proxy(cx: *mut JsContext, val: JsValue) -> Option<Rc<RefCell<StoreNode>>> {
    // SAFETY: `val` is live on `cx`.
    unsafe {
        if !qjs::JS_IsObject(val) {
            return None;
        }
        let sc = classes(cx);
        let obj_ptr = qjs::JS_GetOpaque(val, sc.object).cast::<RefCell<StoreNode>>();
        if !obj_ptr.is_null() {
            Rc::increment_strong_count(obj_ptr);
            return Some(Rc::from_raw(obj_ptr));
        }
        if qjs::JS_IsProxy(val) {
            let handler = qjs::JS_GetProxyHandler(cx, val);
            if qjs::JS_IsException(handler) {
                crate::runtime::quickjs::ffi_counters::free_value(cx, qjs::JS_GetException(cx));
                return None;
            }
            let out = rc_from_opaque(handler, sc.array_handler);
            crate::runtime::quickjs::ffi_counters::free_value(cx, handler);
            return out;
        }
        None
    }
}

/// Extracts `Rc<RefCell<StoreNode>>` from a `StoreObject` or `StoreArrayHandler` directly via opaque.
#[expect(
    unsafe_code,
    reason = "extracts StoreNode Rc from a verified class opaque"
)]
fn rc_from_opaque(obj: JsValue, class: qjs::JSClassID) -> Option<Rc<RefCell<StoreNode>>> {
    // SAFETY: `obj` is live and `class` matches `StoreObject` or `StoreArrayHandler`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(obj, class).cast::<RefCell<StoreNode>>();
        if ptr.is_null() {
            return None;
        }
        Rc::increment_strong_count(ptr);
        Some(Rc::from_raw(ptr))
    }
}

/// Wraps a raw plain object or array (`raw`, owned) into a reactive store proxy.
#[expect(
    unsafe_code,
    reason = "creates a StoreObject or native-backed Array Proxy"
)]
fn wrap_raw(cx: *mut JsContext, raw: JsValue) -> Result<JsValue, JsValue> {
    // SAFETY: `raw` is an owned live object/array on `cx`.
    unsafe {
        let sc = classes(cx);
        let is_array = qjs::JS_IsArray(raw);
        let rt = qjs::JS_GetRuntime(cx);
        let node = Rc::new(RefCell::new(StoreNode::new(rt, raw, is_array)));
        if is_array {
            let handler = qjs::JS_NewObjectClass(cx, sc.array_handler);
            if qjs::JS_IsException(handler) {
                return Err(handler);
            }
            let ptr = Rc::into_raw(Rc::clone(&node)).cast_mut().cast();
            if qjs::JS_SetOpaque(handler, ptr) != 0 {
                let _ = Rc::from_raw(ptr.cast::<RefCell<StoreNode>>());
                crate::runtime::quickjs::ffi_counters::free_value(cx, handler);
                return Err(qjs::JS_ThrowInternalError(
                    cx,
                    c"store array handler init failed".as_ptr(),
                ));
            }
            let proxy = qjs::JS_NewProxy(cx, raw, handler);
            crate::runtime::quickjs::ffi_counters::free_value(cx, handler);
            if qjs::JS_IsException(proxy) {
                return Err(proxy);
            }
            Ok(proxy)
        } else {
            let obj = qjs::JS_NewObjectClass(cx, sc.object);
            if qjs::JS_IsException(obj) {
                return Err(obj);
            }
            let ptr = Rc::into_raw(Rc::clone(&node)).cast_mut().cast();
            if qjs::JS_SetOpaque(obj, ptr) != 0 {
                let _ = Rc::from_raw(ptr.cast::<RefCell<StoreNode>>());
                crate::runtime::quickjs::ffi_counters::free_value(cx, obj);
                return Err(qjs::JS_ThrowInternalError(
                    cx,
                    c"store object init failed".as_ptr(),
                ));
            }
            Ok(obj)
        }
    }
}

/// Tracks a per-property version signal if a reactive listener is active.
#[expect(
    unsafe_code,
    reason = "accesses the installed reactive graph and dups atom"
)]
fn track_prop(cx: *mut JsContext, node: &Rc<RefCell<StoreNode>>, atom: qjs::JSAtom) {
    // SAFETY: short borrow of the installed graph and live QuickJS context.
    let sig_id = unsafe {
        let listener = graph(cx).listener();
        if listener == r::NONE || listener == r::UNOWNED {
            return;
        }
        let mut state = node.borrow_mut();
        if let Some(sig) = state.props.get(&atom) {
            sig.id
        } else {
            let g = graph(cx);
            let id = g.signal(js_i32(0), Equals::Default);
            let generation = g.generation(id);
            let owned_atom = crate::runtime::quickjs::ffi_counters::dup_atom(cx, atom);
            state.props.insert(
                owned_atom,
                VersionSignal {
                    id,
                    generation,
                    version: 0,
                },
            );
            id
        }
    };
    let v = r::read(JsBackend(cx), sig_id);
    // SAFETY: `v` is the owned inline version value returned by `r::read`.
    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, v) };
}

/// Tracks the structural / ownKeys / length version signal if a reactive listener is active.
#[expect(unsafe_code, reason = "accesses the installed reactive graph")]
fn track_own_keys(cx: *mut JsContext, node: &Rc<RefCell<StoreNode>>) {
    // SAFETY: short borrow of the installed graph on `cx`.
    let sig_id = unsafe {
        let listener = graph(cx).listener();
        if listener == r::NONE || listener == r::UNOWNED {
            return;
        }
        let mut state = node.borrow_mut();
        if let Some(sig) = state.own_keys {
            sig.id
        } else {
            let g = graph(cx);
            let id = g.signal(js_i32(0), Equals::Default);
            let generation = g.generation(id);
            state.own_keys = Some(VersionSignal {
                id,
                generation,
                version: 0,
            });
            id
        }
    };
    let v = r::read(JsBackend(cx), sig_id);
    // SAFETY: `v` is the owned inline version value returned by `r::read`.
    unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, v) };
}

/// Increments a property's version signal (if anyone ever subscribed to it).
#[expect(
    unsafe_code,
    reason = "writes inline version number to live signal node"
)]
fn bump_prop(cx: *mut JsContext, node: &Rc<RefCell<StoreNode>>, atom: qjs::JSAtom) {
    let target = {
        let mut state = node.borrow_mut();
        state.props.get_mut(&atom).map(|sig| {
            sig.version = sig.version.wrapping_add(1);
            (sig.id, sig.generation, sig.version)
        })
    };
    if let Some((id, generation, version)) = target
        // SAFETY: short borrow to verify signal liveness.
        && unsafe { graph(cx) }.live(id, generation, u32::MAX)
    {
        r::write(JsBackend(cx), id, js_i32(version));
    }
}

/// Increments the structural / ownKeys / length signal (if anyone ever subscribed to it).
#[expect(
    unsafe_code,
    reason = "writes inline version number to live signal node"
)]
fn bump_own_keys(cx: *mut JsContext, node: &Rc<RefCell<StoreNode>>) {
    let target = {
        let mut state = node.borrow_mut();
        state.own_keys.as_mut().map(|sig| {
            sig.version = sig.version.wrapping_add(1);
            (sig.id, sig.generation, sig.version)
        })
    };
    if let Some((id, generation, version)) = target
        // SAFETY: short borrow to verify signal liveness.
        && unsafe { graph(cx) }.live(id, generation, u32::MAX)
    {
        r::write(JsBackend(cx), id, js_i32(version));
    }
}

/// Evicts and frees any cached child proxy stored under `atom`.
#[expect(unsafe_code, reason = "frees cached QuickJS proxy and owned atom")]
fn evict_child(cx: *mut JsContext, node: &Rc<RefCell<StoreNode>>, atom: qjs::JSAtom) {
    let evicted = node.borrow_mut().children.remove_entry(&atom);
    if let Some((owned_atom, proxy)) = evicted {
        // SAFETY: `owned_atom` and `proxy` were owned by `children`.
        unsafe {
            crate::runtime::quickjs::ffi_counters::free_atom(cx, owned_atom);
            crate::runtime::quickjs::ffi_counters::free_value(cx, proxy);
        }
    }
}

#[expect(
    unsafe_code,
    reason = "reads own property descriptor flags from live StoreNode target"
)]
fn is_frozen_data_prop(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    atom: qjs::JSAtom,
) -> bool {
    // SAFETY: inspects own property descriptor flags on live `node.raw`.
    unsafe {
        let raw = crate::runtime::quickjs::ffi_counters::dup_value(cx, node.borrow().raw);
        let mut desc = qjs::JSPropertyDescriptor {
            flags: 0,
            value: UNDEFINED,
            getter: UNDEFINED,
            setter: UNDEFINED,
        };
        let res = qjs::JS_GetOwnProperty(cx, &mut desc, raw, atom);
        crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
        if res == 1 {
            crate::runtime::quickjs::ffi_counters::free_value(cx, desc.value);
            crate::runtime::quickjs::ffi_counters::free_value(cx, desc.getter);
            crate::runtime::quickjs::ffi_counters::free_value(cx, desc.setter);
            let is_getset = (desc.flags & qjs::JS_PROP_GETSET as c_int) != 0;
            let is_configurable = (desc.flags & qjs::JS_PROP_CONFIGURABLE as c_int) != 0;
            let is_writable = (desc.flags & qjs::JS_PROP_WRITABLE as c_int) != 0;
            !is_getset && !is_configurable && !is_writable
        } else {
            if res < 0 && qjs::JS_HasException(cx) {
                crate::runtime::quickjs::ffi_counters::free_value(cx, qjs::JS_GetException(cx));
            }
            false
        }
    }
}

/// Returns a cached child proxy for `val` (consuming `val`) or wraps and caches it.
#[expect(
    unsafe_code,
    reason = "wraps and caches a wrappable child value on StoreNode"
)]
fn wrap_child(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    atom: qjs::JSAtom,
    val: JsValue,
) -> JsValue {
    if !is_wrappable(cx, val) || is_frozen_data_prop(cx, node, atom) {
        return val;
    }
    // SAFETY: operates on live QuickJS values and atoms belonging to `cx`.
    unsafe {
        let cached = node
            .borrow()
            .children
            .get(&atom)
            .map(|&proxy| crate::runtime::quickjs::ffi_counters::dup_value(cx, proxy));
        if let Some(proxy) = cached {
            let cached_raw = unwrap_raw_owned(cx, proxy);
            let same = qjs::JS_IsStrictEqual(cx, cached_raw, val);
            crate::runtime::quickjs::ffi_counters::free_value(cx, cached_raw);
            if same {
                crate::runtime::quickjs::ffi_counters::free_value(cx, val);
                return proxy;
            }
            crate::runtime::quickjs::ffi_counters::free_value(cx, proxy);
            evict_child(cx, node, atom);
        }
        match wrap_raw(cx, val) {
            Ok(proxy) => {
                let owned_atom = crate::runtime::quickjs::ffi_counters::dup_atom(cx, atom);
                let cache_dup = crate::runtime::quickjs::ffi_counters::dup_value(cx, proxy);
                let prev_proxy = node.borrow_mut().children.insert(owned_atom, cache_dup);
                if let Some(prev_proxy) = prev_proxy {
                    crate::runtime::quickjs::ffi_counters::free_atom(cx, owned_atom);
                    crate::runtime::quickjs::ffi_counters::free_value(cx, prev_proxy);
                }
                proxy
            }
            Err(exc) => exc,
        }
    }
}

/// Core property read shared by `StoreObject` exotic callback and `StoreArray` proxy trap.
#[expect(
    unsafe_code,
    reason = "reads property from raw target with fine-grained tracking"
)]
fn read_prop(cx: *mut JsContext, node: &Rc<RefCell<StoreNode>>, atom: qjs::JSAtom) -> JsValue {
    let sc = classes(cx);
    // SAFETY: `cx` is live and `node.raw` is rooted by `StoreNode`.
    unsafe {
        let (raw, is_array) = {
            let state = node.borrow();
            (
                crate::runtime::quickjs::ffi_counters::dup_value(cx, state.raw),
                state.is_array,
            )
        };
        if atom == sc.raw_symbol {
            return raw;
        }
        if is_array && (atom == sc.length_atom || atom == sc.iterator_atom) {
            track_own_keys(cx, node);
            let val = qjs::JS_GetProperty(cx, raw, atom);
            crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
            return val;
        }
        let is_own = qjs::JS_GetOwnProperty(cx, ptr::null_mut(), raw, atom);
        if is_own < 0 {
            crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
            return qjs::JS_EXCEPTION;
        }
        if is_own == 0 {
            let proto = qjs::JS_GetPrototype(cx, raw);
            if !qjs::JS_IsException(proto) && qjs::JS_IsObject(proto) {
                let on_proto = qjs::JS_HasProperty(cx, proto, atom);
                if on_proto > 0 {
                    let val = qjs::JS_GetProperty(cx, proto, atom);
                    crate::runtime::quickjs::ffi_counters::free_value(cx, proto);
                    crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
                    return val;
                }
            }
            if qjs::JS_IsException(proto) {
                crate::runtime::quickjs::ffi_counters::free_value(cx, qjs::JS_GetException(cx));
            } else {
                crate::runtime::quickjs::ffi_counters::free_value(cx, proto);
            }
            crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
            track_prop(cx, node, atom);
            return UNDEFINED;
        }
        track_prop(cx, node, atom);
        let val = qjs::JS_GetProperty(cx, raw, atom);
        crate::runtime::quickjs::ffi_counters::free_value(cx, raw);
        if qjs::JS_IsException(val) {
            return val;
        }
        wrap_child(cx, node, atom, val)
    }
}

mod gc;
mod mutate;
mod produce;
mod proxy;
mod reconcile;

use gc::*;
use mutate::*;
use produce::*;
pub(super) use produce::{create_store, produce_fn, reconcile_fn, unwrap_fn};
use proxy::*;
use reconcile::*;

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "store FFI safety tests"
)]
mod tests {
    use crate::runtime::Runtime;
    use crate::runtime::quickjs::reactive::api_object;

    #[test]
    fn produce_define_property_dynamic_key_notifies_and_evicts_child() {
        let mut runtime = Runtime::builder().build_unstarted().expect("runtime");
        runtime.extension().with(|ctx| {
            ctx.globals().set("R", api_object(&ctx).unwrap()).unwrap();
            let result: String = ctx
                .eval(
                    r#"
                    const [state, setState] = R.store({ dyn_1: { label: "old" } });
                    const dynKey = "dyn_" + String(1);
                    const firstChild = state[dynKey];
                    let hits = 0;
                    let seen = "";
                    R.root(() => {
                        R.effect(() => {
                            hits += 1;
                            seen = state[dynKey].label;
                        });
                    });
                    setState(R.produce((draft) => {
                        Object.defineProperty(draft, dynKey, {
                            value: { label: "new" },
                            writable: true,
                            enumerable: true,
                            configurable: true,
                        });
                    }));
                    R.flush();
                    const secondChild = state[dynKey];
                    const addedKey = "extra_" + String(42);
                    let extraSeen = "missing";
                    R.root(() => {
                        R.effect(() => {
                            extraSeen = addedKey in state ? state[addedKey] : "missing";
                        });
                    });
                    setState(R.produce((draft) => {
                        Object.defineProperty(draft, addedKey, {
                            value: "ok",
                            writable: true,
                            enumerable: true,
                            configurable: true,
                        });
                    }));
                    R.flush();
                    [hits, seen, firstChild !== secondChild, firstChild.label, secondChild.label, extraSeen].join("|");
                    "#,
                )
                .unwrap();
            assert_eq!(result, "2|new|true|old|new|ok");
        });
        runtime.shutdown();
    }

    #[test]
    fn produce_define_property_early_returns_and_throwing_descriptors_release_cleanly() {
        let mut runtime = Runtime::builder().build_unstarted().expect("runtime");
        runtime.extension().with(|ctx| {
            ctx.globals().set("R", api_object(&ctx).unwrap()).unwrap();
            #[cfg(feature = "ffi-counters")]
            crate::runtime::quickjs::ffi_counters::reset();
            let result: String = ctx
                .eval(
                    r#"
                    const [state, setState] = R.store({ a: 1 });
                    const errors = [];
                    for (const makeDesc of [
                        () => null,
                        () => ({ get configurable() { throw new Error("cfg-boom"); } }),
                        () => ({ get enumerable() { throw new Error("enum-boom"); } }),
                        () => ({ get writable() { throw new Error("writ-boom"); } }),
                        () => ({ get value() { throw new Error("val-boom"); } }),
                        () => ({ value: 2, get get() { throw new Error("get-boom"); } }),
                        () => ({ get() { return 1; }, get set() { throw new Error("set-boom"); } }),
                    ]) {
                        try {
                            setState(R.produce((draft) => {
                                const k = "k_" + String(errors.length);
                                Object.defineProperty(draft, k, makeDesc());
                            }));
                            errors.push("no-error");
                        } catch (e) {
                            errors.push(e.message);
                        }
                    }
                    errors.join("|") + "::" + state.a;
                    "#,
                )
                .unwrap();
            assert_eq!(
                result,
                "Property description must be an object|cfg-boom|enum-boom|writ-boom|val-boom|get-boom|set-boom::1"
            );
            // Repeat throwing descriptors and confirm live QuickJS object/atom counts do not grow.
            let run_batch = |iters: usize| {
                ctx.eval::<(), _>(format!(
                    r#"
                    for (let i = 0; i < {iters}; i++) {{
                        for (const makeDesc of [
                            () => ({{ get configurable() {{ throw new Error("c"); }} }}),
                            () => ({{ get value() {{ throw new Error("v"); }} }}),
                            () => ({{ value: {{ x: i }}, get get() {{ throw new Error("g"); }} }}),
                            () => ({{ get() {{ return 1; }}, get set() {{ throw new Error("s"); }} }}),
                        ]) {{
                            try {{
                                setState(R.produce((draft) => {{
                                    Object.defineProperty(draft, "leak_" + i, makeDesc());
                                }}));
                            }} catch (_) {{}}
                        }}
                    }}
                    "#
                ))
                .unwrap();
            };
            run_batch(16);
            let _ = crate::runtime::quickjs::reactive_api::collect_and_compact(&ctx);
            let base = runtime
                .extension()
                .memory_detail(&ctx)
                .expect("memory detail");
            run_batch(128);
            let _ = crate::runtime::quickjs::reactive_api::collect_and_compact(&ctx);
            let after = runtime
                .extension()
                .memory_detail(&ctx)
                .expect("memory detail");
            assert_eq!(
                after.obj_count, base.obj_count,
                "early-return descriptors leaked JS objects: base={base:?} after={after:?}"
            );
            assert_eq!(
                after.atom_count, base.atom_count,
                "early-return descriptors leaked JS atoms: base={base:?} after={after:?}"
            );
        });
        let _ = runtime.run_gc();
        runtime.shutdown();
        #[cfg(feature = "ffi-counters")]
        {
            let counts = crate::runtime::quickjs::ffi_counters::snapshot();
            // `JS_NewObject`/`JS_GetPropertyStr`/`JS_NewAtom` produce owned refs without
            // bumping dup counters, so balanced teardown always has net <= 0.
            assert!(
                counts.net_live_values() <= 0,
                "leaked JS values: {counts:?}"
            );
            assert!(counts.net_live_atoms() <= 0, "leaked JS atoms: {counts:?}");
        }
    }

    #[test]
    fn wrap_child_replaces_cached_proxy_with_reentrant_getter_without_borrow_panic() {
        let mut runtime = Runtime::builder().build_unstarted().expect("runtime");
        runtime.extension().with(|ctx| {
            ctx.globals().set("R", api_object(&ctx).unwrap()).unwrap();
            let gc_fn = rquickjs::Function::new(ctx.clone(), |ctx: rquickjs::Ctx<'_>| {
                let _ = crate::runtime::quickjs::reactive_api::collect_and_compact(&ctx);
                Ok::<_, rquickjs::Error>(())
            })
            .unwrap();
            ctx.globals().set("gcNow", gc_fn).unwrap();
            let result: String = ctx
                .eval(
                    r#"
                    const [state, setState] = R.store({ nested: { v: 1 } });
                    const p1 = state.nested;
                    // Replace nested target via null -> new object (since plain object set merges)
                    // so wrap_child takes the eviction+replace path cleanly.
                    setState("nested", null);
                    setState("nested", { v: 2 });
                    const p2 = state.nested;
                    // Also trigger getter re-entrancy reading back into the store.
                    const holder = {};
                    Object.defineProperty(holder, "reenter", {
                        enumerable: true,
                        configurable: true,
                        get() {
                            return state.nested.v + ":" + p1.v + ":" + p2.v;
                        },
                    });
                    setState("holder", holder);
                    // Force a property update through a custom getter reading the store.
                    const v = state.holder.reenter;
                    // Verify raw replacement directly inside produce + read during GC.
                    setState(R.produce((draft) => {
                        draft.nested = { v: 3 };
                        draft.check = draft.nested.v;
                    }));
                    gcNow();
                    [v, state.nested.v, state.check, p1 !== p2].join("|");
                    "#,
                )
                .unwrap();
            assert_eq!(result, "2:1:2|3|3|true");
        });
        let _ = runtime.run_gc();
        runtime.shutdown();
    }

    #[test]
    fn store_gc_mark_collects_cycles_and_survives_destructor_reentrancy() {
        let mut runtime = Runtime::builder().build_unstarted().expect("runtime");
        runtime.extension().with(|ctx| {
            ctx.globals().set("R", api_object(&ctx).unwrap()).unwrap();
            let gc_fn = rquickjs::Function::new(ctx.clone(), |ctx: rquickjs::Ctx<'_>| {
                let _ = crate::runtime::quickjs::reactive_api::collect_and_compact(&ctx);
                Ok::<_, rquickjs::Error>(())
            })
            .unwrap();
            ctx.globals().set("gcNow", gc_fn).unwrap();
            let ok: bool = ctx
                .eval(
                    r#"
                    const [state, setState] = R.store({
                        node: { label: "root" },
                    });
                    // Build a cyclic graph through a cached child proxy and run GC while live.
                    const child = state.node;
                    const ring = { back: child };
                    setState("node", "ring", ring);
                    // Keep a produce modifier alive across GC to exercise modifier_mark.
                    const mod = R.produce((draft) => {
                        draft.touched = true;
                    });
                    gcNow();
                    const alive = state.node.ring.back.label === "root";
                    setState(mod);
                    const touched = state.touched === true;
                    // Replace cached child repeatedly while triggering GC cycles.
                    for (let i = 0; i < 16; i++) {
                        setState("node", { label: "n-" + i, prev: state.node.label });
                        if (i % 4 === 0) gcNow();
                    }
                    alive && touched && state.node.label === "n-15";
                    "#,
                )
                .unwrap();
            assert!(ok);
        });
        let _ = runtime.run_gc();
        runtime.shutdown();

        // Recreate a fresh VM after teardown and verify store still works cleanly.
        let mut fresh = Runtime::builder().build_unstarted().expect("fresh runtime");
        fresh.extension().with(|ctx| {
            ctx.globals().set("R", api_object(&ctx).unwrap()).unwrap();
            let value: i32 = ctx
                .eval("const [s, set] = R.store({ n: 5 }); set('n', 9); s.n;")
                .unwrap();
            assert_eq!(value, 9);
        });
        fresh.shutdown();
    }
}

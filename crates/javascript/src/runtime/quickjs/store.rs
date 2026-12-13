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

use ::reactive::{self as r, Equals};
use rquickjs::qjs;
use rustc_hash::FxHashMap;

use super::{
    opaque,
    reactive::{self, JsHost, finish, graph, new_function, release_held},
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
            qjs::JS_FreeValue(cx, self.object_proto);
            qjs::JS_FreeValue(cx, self.array_handler_proto);
            qjs::JS_FreeValue(cx, self.draft_handler_proto);
            qjs::JS_FreeAtom(cx, self.raw_symbol);
            qjs::JS_FreeAtom(cx, self.handler_symbol);
            qjs::JS_FreeAtom(cx, self.length_atom);
            qjs::JS_FreeAtom(cx, self.iterator_atom);
            qjs::JS_FreeAtom(cx, self.id_atom);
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
    fn new(raw: JsValue, is_array: bool) -> Self {
        Self {
            raw,
            is_array,
            props: FxHashMap::default(),
            own_keys: None,
            children: FxHashMap::default(),
        }
    }
}

struct DraftData {
    node: Rc<RefCell<StoreNode>>,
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

/// Registers all store native classes, handler prototypes, and private symbols.
#[expect(
    unsafe_code,
    reason = "registering native classes and symbols on the live QuickJS context"
)]
pub(super) fn register(cx: *mut JsContext) -> rquickjs::Result<StoreClasses> {
    // SAFETY: `cx` is the live primary context being initialized.
    unsafe {
        let rt = qjs::JS_GetRuntime(cx);

        let sample = qjs::JS_NewObject(cx);
        if qjs::JS_IsException(sample) {
            return Err(rquickjs::Error::Exception);
        }
        let plain_object_class_id = qjs::JS_GetClassID(sample);
        let object_proto = qjs::JS_GetPrototype(cx, sample);
        qjs::JS_FreeValue(cx, sample);
        if qjs::JS_IsException(object_proto) {
            return Err(rquickjs::Error::Exception);
        }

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
                qjs::JS_FreeValue(cx, proto);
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
            qjs::JS_DupValue(cx, object_proto),
        )?;

        let array_handler_proto = build_handler_proto(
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
        )?;
        let array_handler = reg_class(
            c"StoreArrayHandler",
            Some(store_node_finalize),
            Some(store_node_mark),
            ptr::null_mut(),
            qjs::JS_DupValue(cx, array_handler_proto),
        )?;

        let draft_handler_proto = build_handler_proto(
            cx,
            &[
                (c"get", draft_trap_get, 3),
                (c"set", draft_trap_set, 4),
                (c"deleteProperty", draft_trap_delete, 2),
            ],
        )?;
        let draft_handler = reg_class(
            c"StoreDraftHandler",
            Some(draft_finalize),
            Some(draft_mark),
            ptr::null_mut(),
            qjs::JS_DupValue(cx, draft_handler_proto),
        )?;

        let modifier = reg_class(
            c"StoreModifier",
            Some(modifier_finalize),
            Some(modifier_mark),
            ptr::null_mut(),
            qjs::JS_DupValue(cx, object_proto),
        )?;

        let raw_sym_val = qjs::JS_NewSymbol(cx, c"impasto.store.raw".as_ptr(), false);
        let raw_symbol = qjs::JS_ValueToAtom(cx, raw_sym_val);
        qjs::JS_FreeValue(cx, raw_sym_val);

        let handler_sym_val = qjs::JS_NewSymbol(cx, c"impasto.store.handler".as_ptr(), false);
        let handler_symbol = qjs::JS_ValueToAtom(cx, handler_sym_val);
        qjs::JS_FreeValue(cx, handler_sym_val);

        let length_atom = qjs::JS_NewAtom(cx, c"length".as_ptr());
        let id_atom = qjs::JS_NewAtom(cx, c"id".as_ptr());

        let global = qjs::JS_GetGlobalObject(cx);
        let sym_ctor = qjs::JS_GetPropertyStr(cx, global, c"Symbol".as_ptr());
        let iter_sym = qjs::JS_GetPropertyStr(cx, sym_ctor, c"iterator".as_ptr());
        let iterator_atom = qjs::JS_ValueToAtom(cx, iter_sym);
        qjs::JS_FreeValue(cx, iter_sym);
        qjs::JS_FreeValue(cx, sym_ctor);
        qjs::JS_FreeValue(cx, global);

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
                qjs::JS_FreeValue(cx, proto);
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
        // SAFETY: throws on live `cx` when lazy initialization fails.
        unsafe { qjs::JS_ThrowInternalError(cx, c"store initialization failed".as_ptr()) }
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
            let matched = !qjs::JS_GetOpaque(handler, sc.array_handler).is_null();
            qjs::JS_FreeValue(cx, handler);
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
            qjs::JS_FreeValue(cx, qjs::JS_GetException(cx));
            return false;
        }
        let plain = qjs::JS_IsNull(proto) || qjs::JS_IsStrictEqual(cx, proto, sc.object_proto);
        qjs::JS_FreeValue(cx, proto);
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
            return qjs::JS_DupValue(cx, val);
        };
        if !qjs::JS_IsObject(val) {
            return qjs::JS_DupValue(cx, val);
        }
        let obj_ptr = qjs::JS_GetOpaque(val, sc.object).cast::<RefCell<StoreNode>>();
        if !obj_ptr.is_null() {
            return qjs::JS_DupValue(cx, (*obj_ptr).borrow().raw);
        }
        if qjs::JS_IsProxy(val) {
            let handler = qjs::JS_GetProxyHandler(cx, val);
            let is_store_arr = !qjs::JS_GetOpaque(handler, sc.array_handler).is_null();
            let is_draft = !qjs::JS_GetOpaque(handler, sc.draft_handler).is_null();
            qjs::JS_FreeValue(cx, handler);
            if is_store_arr || is_draft {
                return qjs::JS_GetProxyTarget(cx, val);
            }
        }
        qjs::JS_DupValue(cx, val)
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
            let out = rc_from_opaque(handler, sc.array_handler);
            qjs::JS_FreeValue(cx, handler);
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
        let node = Rc::new(RefCell::new(StoreNode::new(raw, is_array)));
        if is_array {
            let handler = qjs::JS_NewObjectClass(cx, sc.array_handler);
            if qjs::JS_IsException(handler) {
                return Err(handler);
            }
            let ptr = Rc::into_raw(Rc::clone(&node)).cast_mut().cast();
            if qjs::JS_SetOpaque(handler, ptr) != 0 {
                let _ = Rc::from_raw(ptr.cast::<RefCell<StoreNode>>());
                qjs::JS_FreeValue(cx, handler);
                return Err(qjs::JS_ThrowInternalError(
                    cx,
                    c"store array handler init failed".as_ptr(),
                ));
            }
            let proxy = qjs::JS_NewProxy(cx, raw, handler);
            qjs::JS_FreeValue(cx, handler);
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
                qjs::JS_FreeValue(cx, obj);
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
            let owned_atom = qjs::JS_DupAtom(cx, atom);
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
    let v = r::read(JsHost(cx), sig_id);
    // SAFETY: `v` is the owned inline version value returned by `r::read`.
    unsafe { qjs::JS_FreeValue(cx, v) };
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
    let v = r::read(JsHost(cx), sig_id);
    // SAFETY: `v` is the owned inline version value returned by `r::read`.
    unsafe { qjs::JS_FreeValue(cx, v) };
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
        r::write(JsHost(cx), id, js_i32(version));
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
        r::write(JsHost(cx), id, js_i32(version));
    }
}

/// Evicts and frees any cached child proxy stored under `atom`.
#[expect(unsafe_code, reason = "frees cached QuickJS proxy and owned atom")]
fn evict_child(cx: *mut JsContext, node: &Rc<RefCell<StoreNode>>, atom: qjs::JSAtom) {
    let evicted = node.borrow_mut().children.remove_entry(&atom);
    if let Some((owned_atom, proxy)) = evicted {
        // SAFETY: `owned_atom` and `proxy` were owned by `children`.
        unsafe {
            qjs::JS_FreeAtom(cx, owned_atom);
            qjs::JS_FreeValue(cx, proxy);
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
    if !is_wrappable(cx, val) {
        return val;
    }
    // SAFETY: operates on live QuickJS values and atoms belonging to `cx`.
    unsafe {
        let cached = node
            .borrow()
            .children
            .get(&atom)
            .map(|&proxy| qjs::JS_DupValue(cx, proxy));
        if let Some(proxy) = cached {
            let cached_raw = unwrap_raw_owned(cx, proxy);
            let same = qjs::JS_IsStrictEqual(cx, cached_raw, val);
            qjs::JS_FreeValue(cx, cached_raw);
            if same {
                qjs::JS_FreeValue(cx, val);
                return proxy;
            }
            qjs::JS_FreeValue(cx, proxy);
            evict_child(cx, node, atom);
        }
        match wrap_raw(cx, val) {
            Ok(proxy) => {
                let owned_atom = qjs::JS_DupAtom(cx, atom);
                let cache_dup = qjs::JS_DupValue(cx, proxy);
                if let Some(prev_proxy) = node.borrow_mut().children.insert(owned_atom, cache_dup) {
                    qjs::JS_FreeAtom(cx, owned_atom);
                    qjs::JS_FreeValue(cx, prev_proxy);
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
            (qjs::JS_DupValue(cx, state.raw), state.is_array)
        };
        if atom == sc.raw_symbol {
            return raw;
        }
        if is_array && (atom == sc.length_atom || atom == sc.iterator_atom) {
            track_own_keys(cx, node);
            let val = qjs::JS_GetProperty(cx, raw, atom);
            qjs::JS_FreeValue(cx, raw);
            return val;
        }
        let is_own = qjs::JS_GetOwnProperty(cx, ptr::null_mut(), raw, atom);
        if is_own < 0 {
            qjs::JS_FreeValue(cx, raw);
            return qjs::JS_EXCEPTION;
        }
        if is_own == 0 {
            let proto = qjs::JS_GetPrototype(cx, raw);
            if !qjs::JS_IsException(proto) && qjs::JS_IsObject(proto) {
                let on_proto = qjs::JS_HasProperty(cx, proto, atom);
                if on_proto > 0 {
                    let val = qjs::JS_GetProperty(cx, proto, atom);
                    qjs::JS_FreeValue(cx, proto);
                    qjs::JS_FreeValue(cx, raw);
                    return val;
                }
            }
            if qjs::JS_IsException(proto) {
                qjs::JS_FreeValue(cx, qjs::JS_GetException(cx));
            } else {
                qjs::JS_FreeValue(cx, proto);
            }
            qjs::JS_FreeValue(cx, raw);
            track_prop(cx, node, atom);
            return UNDEFINED;
        }
        track_prop(cx, node, atom);
        let val = qjs::JS_GetProperty(cx, raw, atom);
        qjs::JS_FreeValue(cx, raw);
        if qjs::JS_IsException(val) {
            return val;
        }
        wrap_child(cx, node, atom, val)
    }
}

// --- StoreObject exotic callbacks -------------------------------------------

#[expect(unsafe_code, reason = "QuickJS exotic get_property callback")]
unsafe extern "C" fn exotic_get_property(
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
unsafe extern "C" fn exotic_has_property(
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
        let raw = qjs::JS_DupValue(cx, node.borrow().raw);
        let res = qjs::JS_HasProperty(cx, raw, atom);
        qjs::JS_FreeValue(cx, raw);
        res
    }
}

#[expect(unsafe_code, reason = "QuickJS exotic get_own_property callback")]
unsafe extern "C" fn exotic_get_own_property(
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
        let raw = qjs::JS_DupValue(cx, node.borrow().raw);
        let res = qjs::JS_GetOwnProperty(cx, desc, raw, prop);
        qjs::JS_FreeValue(cx, raw);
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
unsafe extern "C" fn exotic_get_own_property_names(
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
        let raw = qjs::JS_DupValue(cx, node.borrow().raw);
        let flags =
            (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_SYMBOL_MASK | qjs::JS_GPN_SET_ENUM) as c_int;
        let res = qjs::JS_GetOwnPropertyNames(cx, ptab, plen, raw, flags);
        qjs::JS_FreeValue(cx, raw);
        res
    }
}

#[expect(unsafe_code, reason = "QuickJS exotic read-only guard")]
unsafe extern "C" fn exotic_set_property(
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
unsafe extern "C" fn exotic_define_own_property(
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
unsafe extern "C" fn exotic_delete_property(
    _cx: *mut JsContext,
    _obj: JsValue,
    _prop: qjs::JSAtom,
) -> c_int {
    0
}

// --- StoreArray native Proxy handler traps ----------------------------------

#[expect(unsafe_code, reason = "QuickJS Proxy get trap on StoreArrayHandler")]
unsafe extern "C" fn array_trap_get(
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
        let atom = qjs::JS_ValueToAtom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        if atom == sc.handler_symbol {
            qjs::JS_FreeAtom(cx, atom);
            return qjs::JS_DupValue(cx, this);
        }
        let val = read_prop(cx, &node, atom);
        qjs::JS_FreeAtom(cx, atom);
        val
    }
}

#[expect(unsafe_code, reason = "QuickJS Proxy has trap on StoreArrayHandler")]
unsafe extern "C" fn array_trap_has(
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
        let atom = qjs::JS_ValueToAtom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        if atom == sc.raw_symbol || atom == sc.handler_symbol {
            qjs::JS_FreeAtom(cx, atom);
            return qjs::JS_TRUE;
        }
        if atom == sc.length_atom {
            track_own_keys(cx, &node);
        } else {
            track_prop(cx, &node, atom);
        }
        let raw = qjs::JS_DupValue(cx, node.borrow().raw);
        let res = qjs::JS_HasProperty(cx, raw, atom);
        qjs::JS_FreeValue(cx, raw);
        qjs::JS_FreeAtom(cx, atom);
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
unsafe extern "C" fn array_trap_own_keys(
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
        let raw = qjs::JS_DupValue(cx, node.borrow().raw);
        let mut tab: *mut qjs::JSPropertyEnum = ptr::null_mut();
        let mut len: u32 = 0;
        let flags = (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_SYMBOL_MASK) as c_int;
        let rc = qjs::JS_GetOwnPropertyNames(cx, &mut tab, &mut len, raw, flags);
        qjs::JS_FreeValue(cx, raw);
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
                qjs::JS_FreeValue(cx, arr);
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
unsafe extern "C" fn array_trap_get_own_prop_desc(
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
        let atom = qjs::JS_ValueToAtom(cx, prop);
        if atom == qjs::JS_ATOM_NULL {
            return qjs::JS_EXCEPTION;
        }
        if atom == sc.length_atom {
            track_own_keys(cx, &node);
        } else {
            track_prop(cx, &node, atom);
        }
        let raw = qjs::JS_DupValue(cx, node.borrow().raw);
        let mut desc = qjs::JSPropertyDescriptor {
            flags: 0,
            value: UNDEFINED,
            getter: UNDEFINED,
            setter: UNDEFINED,
        };
        let res = qjs::JS_GetOwnProperty(cx, &mut desc, raw, atom);
        qjs::JS_FreeValue(cx, raw);
        if res <= 0 {
            qjs::JS_FreeAtom(cx, atom);
            return if res < 0 {
                qjs::JS_EXCEPTION
            } else {
                UNDEFINED
            };
        }
        let out = qjs::JS_NewObject(cx);
        if qjs::JS_IsException(out) {
            qjs::JS_FreeAtom(cx, atom);
            qjs::JS_FreeValue(cx, desc.value);
            qjs::JS_FreeValue(cx, desc.getter);
            qjs::JS_FreeValue(cx, desc.setter);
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
        qjs::JS_FreeAtom(cx, atom);
        if ok {
            out
        } else {
            qjs::JS_FreeValue(cx, out);
            qjs::JS_EXCEPTION
        }
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS Proxy trap signature requires unsafe extern C"
)]
unsafe extern "C" fn trap_readonly_false(
    _cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    qjs::JS_FALSE
}

// --- Mutation core ----------------------------------------------------------

/// Assigns `next_val` (borrowed) to property `atom` on `node`, notifying only on change.
#[expect(
    unsafe_code,
    reason = "mutates raw object/array property and bumps version signals"
)]
fn set_prop_value(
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

        let rc = qjs::JS_SetProperty(cx, raw, atom, unwrapped);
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
fn delete_prop(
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
fn merge_object(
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
fn apply_path(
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

fn apply_at_atom(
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
fn apply_leaf(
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
                    let res = reconcile_node(cx, node, target_dup, &opts);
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
fn apply_field_update(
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

// --- Native reconcile -------------------------------------------------------

#[expect(
    unsafe_code,
    reason = "dispatches structural reconcile on object or array StoreNode"
)]
fn reconcile_node(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    next_val: JsValue,
    opts: &ReconcileOpts,
) -> Result<(), JsValue> {
    let next_raw = unwrap_raw_owned(cx, next_val);
    let is_array = node.borrow().is_array;
    // SAFETY: checks JS type of owned `next_raw` and frees it before returning.
    unsafe {
        let res = if is_array {
            if !qjs::JS_IsArray(next_raw) {
                Err(qjs::JS_ThrowTypeError(
                    cx,
                    c"reconcile expected an array".as_ptr(),
                ))
            } else if let Some(key_atom) = opts.key {
                reconcile_array_keyed(cx, node, next_raw, key_atom, opts)
            } else {
                reconcile_array_positional(cx, node, next_raw, opts)
            }
        } else if qjs::JS_IsObject(next_raw) && !qjs::JS_IsArray(next_raw) {
            reconcile_object(cx, node, next_raw, opts)
        } else {
            Err(qjs::JS_ThrowTypeError(
                cx,
                c"reconcile expected an object".as_ptr(),
            ))
        };
        qjs::JS_FreeValue(cx, next_raw);
        res
    }
}

#[expect(
    unsafe_code,
    reason = "recursively reconciles one property of a StoreNode"
)]
fn reconcile_prop(
    cx: *mut JsContext,
    parent: &Rc<RefCell<StoreNode>>,
    atom: qjs::JSAtom,
    next_val: JsValue,
    opts: &ReconcileOpts,
) -> Result<(), JsValue> {
    let next_raw = unwrap_raw_owned(cx, next_val);
    // SAFETY: compares and recursively diffs live QuickJS values on `cx`.
    unsafe {
        let parent_raw = qjs::JS_DupValue(cx, parent.borrow().raw);
        let existed = qjs::JS_GetOwnProperty(cx, ptr::null_mut(), parent_raw, atom);
        if existed < 0 {
            qjs::JS_FreeValue(cx, parent_raw);
            qjs::JS_FreeValue(cx, next_raw);
            return Err(qjs::JS_EXCEPTION);
        }
        if existed > 0 {
            let prev = qjs::JS_GetProperty(cx, parent_raw, atom);
            qjs::JS_FreeValue(cx, parent_raw);
            if qjs::JS_IsException(prev) {
                qjs::JS_FreeValue(cx, next_raw);
                return Err(prev);
            }
            if qjs::JS_IsSameValue(cx, prev, next_raw) {
                qjs::JS_FreeValue(cx, prev);
                qjs::JS_FreeValue(cx, next_raw);
                return Ok(());
            }
            let both_arrays = qjs::JS_IsArray(prev) && qjs::JS_IsArray(next_raw);
            let both_plain = !both_arrays
                && is_wrappable(cx, prev)
                && is_wrappable(cx, next_raw)
                && !qjs::JS_IsArray(prev)
                && !qjs::JS_IsArray(next_raw);
            qjs::JS_FreeValue(cx, prev);
            if both_arrays || both_plain {
                let child_proxy = r::untracked(JsHost(cx), || read_prop(cx, parent, atom));
                if qjs::JS_IsException(child_proxy) {
                    qjs::JS_FreeValue(cx, next_raw);
                    return Err(child_proxy);
                }
                if let Some(child_node) = node_of_proxy(cx, child_proxy) {
                    let res = reconcile_node(cx, &child_node, next_raw, opts);
                    qjs::JS_FreeValue(cx, child_proxy);
                    qjs::JS_FreeValue(cx, next_raw);
                    return res;
                }
                qjs::JS_FreeValue(cx, child_proxy);
            }
        } else {
            qjs::JS_FreeValue(cx, parent_raw);
        }
        let res = set_prop_value(cx, parent, atom, next_raw);
        qjs::JS_FreeValue(cx, next_raw);
        res
    }
}

#[expect(unsafe_code, reason = "diffs plain object own keys in Rust")]
fn reconcile_object(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    next_raw: JsValue,
    opts: &ReconcileOpts,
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
            let res = reconcile_prop(cx, node, atom, val, opts);
            qjs::JS_FreeValue(cx, val);
            if let Err(exc) = res {
                qjs::JS_FreePropertyEnum(cx, next_tab, next_len);
                return Err(exc);
            }
        }
        qjs::JS_FreePropertyEnum(cx, next_tab, next_len);

        if !opts.merge {
            let raw = qjs::JS_DupValue(cx, node.borrow().raw);
            let mut prev_tab: *mut qjs::JSPropertyEnum = ptr::null_mut();
            let mut prev_len: u32 = 0;
            let rc = qjs::JS_GetOwnPropertyNames(cx, &mut prev_tab, &mut prev_len, raw, flags);
            qjs::JS_FreeValue(cx, raw);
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
fn extract_item_key(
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
            qjs::JS_FreeValue(cx, kval);
            return Ok(None);
        }
        let key = make_key(cx, kval);
        qjs::JS_FreeValue(cx, kval);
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
fn reconcile_array_keyed(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    next_arr: JsValue,
    key_atom: qjs::JSAtom,
    opts: &ReconcileOpts,
) -> Result<(), JsValue> {
    struct OldItem {
        old_idx: u32,
        raw_item: JsValue,
        cached_proxy: Option<JsValue>,
    }

    // SAFETY: operates on live QuickJS arrays and frees all temporary handles before returning.
    unsafe {
        let raw = qjs::JS_DupValue(cx, node.borrow().raw);
        let (mut old_len_i64, mut new_len_i64) = (0i64, 0i64);
        if qjs::JS_GetLength(cx, raw, &mut old_len_i64) < 0
            || qjs::JS_GetLength(cx, next_arr, &mut new_len_i64) < 0
        {
            qjs::JS_FreeValue(cx, raw);
            return Err(qjs::JS_EXCEPTION);
        }
        let old_len = clamp_array_len(old_len_i64);
        let new_len = clamp_array_len(new_len_i64);

        let mut old_by_key: FxHashMap<SelectorKey, VecDeque<OldItem>> = FxHashMap::default();
        let mut owned_atoms: Vec<qjs::JSAtom> = Vec::new();
        let mut old_raw_at: Vec<JsValue> = Vec::with_capacity(old_len as usize);
        let mut result: Result<(), JsValue> = Ok(());

        for i in 0..old_len {
            let item = qjs::JS_GetPropertyUint32(cx, raw, i);
            if qjs::JS_IsException(item) {
                result = Err(item);
                break;
            }
            old_raw_at.push(qjs::JS_DupValue(cx, item));
            match extract_item_key(cx, item, key_atom) {
                Ok(Some((skey, opt_atom))) => {
                    if let Some(a) = opt_atom {
                        owned_atoms.push(a);
                    }
                    let idx_atom = qjs::JS_NewAtomUInt32(cx, i);
                    let cached_proxy = node
                        .borrow()
                        .children
                        .get(&idx_atom)
                        .map(|&p| qjs::JS_DupValue(cx, p));
                    qjs::JS_FreeAtom(cx, idx_atom);
                    old_by_key.entry(skey).or_default().push_back(OldItem {
                        old_idx: i,
                        raw_item: item,
                        cached_proxy,
                    });
                }
                Ok(None) => qjs::JS_FreeValue(cx, item),
                Err(exc) => {
                    qjs::JS_FreeValue(cx, item);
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
                qjs::JS_FreeValue(cx, next_item_val);

                let matched_old = match extract_item_key(cx, next_item, key_atom) {
                    Ok(Some((skey, opt_atom))) => {
                        if let Some(a) = opt_atom {
                            qjs::JS_FreeAtom(cx, a);
                        }
                        old_by_key.get_mut(&skey).and_then(VecDeque::pop_front)
                    }
                    Ok(None) => None,
                    Err(exc) => {
                        qjs::JS_FreeValue(cx, next_item);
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
                            qjs::JS_DupValue(cx, old_entry.raw_item),
                        );
                        if rc < 0 {
                            qjs::JS_FreeAtom(cx, idx_atom);
                            qjs::JS_FreeValue(cx, old_entry.raw_item);
                            if let Some(p) = old_entry.cached_proxy {
                                qjs::JS_FreeValue(cx, p);
                            }
                            qjs::JS_FreeValue(cx, next_item);
                            result = Err(qjs::JS_EXCEPTION);
                            break;
                        }
                        evict_child(cx, node, idx_atom);
                        if let Some(proxy) = old_entry.cached_proxy {
                            let owned_idx = qjs::JS_DupAtom(cx, idx_atom);
                            node.borrow_mut().children.insert(owned_idx, proxy);
                        }
                        bump_prop(cx, node, idx_atom);
                    } else if let Some(proxy) = old_entry.cached_proxy {
                        qjs::JS_FreeValue(cx, proxy);
                    }

                    let same_ref = qjs::JS_IsStrictEqual(cx, old_entry.raw_item, next_item);
                    if !same_ref
                        && is_wrappable(cx, old_entry.raw_item)
                        && is_wrappable(cx, next_item)
                    {
                        let child_proxy =
                            r::untracked(JsHost(cx), || read_prop(cx, node, idx_atom));
                        if qjs::JS_IsException(child_proxy) {
                            result = Err(child_proxy);
                        } else if let Some(child_node) = node_of_proxy(cx, child_proxy) {
                            result = reconcile_node(cx, &child_node, next_item, opts);
                            qjs::JS_FreeValue(cx, child_proxy);
                        } else {
                            qjs::JS_FreeValue(cx, child_proxy);
                        }
                    }
                    qjs::JS_FreeValue(cx, old_entry.raw_item);
                    qjs::JS_FreeValue(cx, next_item);
                    qjs::JS_FreeAtom(cx, idx_atom);
                    if result.is_err() {
                        break;
                    }
                } else {
                    let prev_same = (i as usize) < old_raw_at.len()
                        && qjs::JS_IsSameValue(cx, old_raw_at[i as usize], next_item);
                    if !prev_same {
                        structure_changed = true;
                    }
                    result = reconcile_prop(cx, node, idx_atom, next_item, opts);
                    qjs::JS_FreeValue(cx, next_item);
                    qjs::JS_FreeAtom(cx, idx_atom);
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
                qjs::JS_FreeAtom(cx, idx_atom);
            }
        }

        for v in old_raw_at {
            qjs::JS_FreeValue(cx, v);
        }
        for a in owned_atoms {
            qjs::JS_FreeAtom(cx, a);
        }
        for q in old_by_key.into_values() {
            for entry in q {
                qjs::JS_FreeValue(cx, entry.raw_item);
                if let Some(p) = entry.cached_proxy {
                    qjs::JS_FreeValue(cx, p);
                }
            }
        }
        qjs::JS_FreeValue(cx, raw);

        if result.is_ok() && structure_changed {
            bump_own_keys(cx, node);
        }
        result
    }
}

#[expect(unsafe_code, reason = "positional array reconciliation")]
fn reconcile_array_positional(
    cx: *mut JsContext,
    node: &Rc<RefCell<StoreNode>>,
    next_arr: JsValue,
    opts: &ReconcileOpts,
) -> Result<(), JsValue> {
    // SAFETY: operates on live QuickJS arrays belonging to `cx`.
    unsafe {
        let raw = qjs::JS_DupValue(cx, node.borrow().raw);
        let (mut old_len_i64, mut new_len_i64) = (0i64, 0i64);
        if qjs::JS_GetLength(cx, raw, &mut old_len_i64) < 0
            || qjs::JS_GetLength(cx, next_arr, &mut new_len_i64) < 0
        {
            qjs::JS_FreeValue(cx, raw);
            return Err(qjs::JS_EXCEPTION);
        }
        let old_len = clamp_array_len(old_len_i64);
        let new_len = clamp_array_len(new_len_i64);
        for i in 0..new_len {
            let next_item = qjs::JS_GetPropertyUint32(cx, next_arr, i);
            if qjs::JS_IsException(next_item) {
                qjs::JS_FreeValue(cx, raw);
                return Err(next_item);
            }
            let idx_atom = qjs::JS_NewAtomUInt32(cx, i);
            let res = reconcile_prop(cx, node, idx_atom, next_item, opts);
            qjs::JS_FreeAtom(cx, idx_atom);
            qjs::JS_FreeValue(cx, next_item);
            if let Err(exc) = res {
                qjs::JS_FreeValue(cx, raw);
                return Err(exc);
            }
        }
        if new_len < old_len {
            let _ = qjs::JS_SetLength(cx, raw, i64::from(new_len));
            for i in new_len..old_len {
                let idx_atom = qjs::JS_NewAtomUInt32(cx, i);
                evict_child(cx, node, idx_atom);
                bump_prop(cx, node, idx_atom);
                qjs::JS_FreeAtom(cx, idx_atom);
            }
        }
        qjs::JS_FreeValue(cx, raw);
        if new_len != old_len {
            bump_own_keys(cx, node);
        }
        Ok(())
    }
}

// --- Native produce (Draft Proxy) -------------------------------------------

#[expect(
    unsafe_code,
    reason = "creates a revocable draft Proxy routing writes back to StoreNode"
)]
fn wrap_draft(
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
fn produce_node(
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
unsafe extern "C" fn draft_trap_get(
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
unsafe extern "C" fn draft_trap_set(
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
unsafe extern "C" fn draft_trap_delete(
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
pub(super) unsafe extern "C" fn create_store(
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
unsafe extern "C" fn set_store_call(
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
pub(super) unsafe extern "C" fn reconcile_fn(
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
pub(super) unsafe extern "C" fn produce_fn(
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
pub(super) unsafe extern "C" fn unwrap_fn(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    unwrap_raw_owned(cx, reactive::arg(argc, argv, 0))
}

#[expect(unsafe_code, reason = "allocates a StoreModifier native object")]
fn make_modifier(cx: *mut JsContext, modifier: Modifier) -> JsValue {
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
fn free_modifier_ctx(cx: *mut JsContext, modifier: Modifier) {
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

// --- GC mark and finalizers -------------------------------------------------

#[expect(
    unsafe_code,
    reason = "QuickJS GC mark for StoreObject and StoreArrayHandler"
)]
unsafe extern "C" fn store_node_mark(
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

fn release_store_node(rt: *mut qjs::JSRuntime, node: Rc<RefCell<StoreNode>>) {
    if Rc::strong_count(&node) > 1 {
        return;
    }
    let (raw, props, own_keys, children) = {
        let mut state = node.borrow_mut();
        (
            std::mem::replace(&mut state.raw, UNDEFINED),
            std::mem::take(&mut state.props),
            state.own_keys.take(),
            std::mem::take(&mut state.children),
        )
    };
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
        qjs::JS_FreeValueRT(rt, raw);
        for (atom, _) in props {
            qjs::JS_FreeAtomRT(rt, atom);
        }
        for (atom, child) in children {
            qjs::JS_FreeAtomRT(rt, atom);
            qjs::JS_FreeValueRT(rt, child);
        }
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS finalizer for StoreObject and StoreArrayHandler"
)]
unsafe extern "C" fn store_node_finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: `obj` owns one strong `Rc` pointer stored in its opaque slot.
    let node = unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<RefCell<StoreNode>>();
        if ptr.is_null() {
            return;
        }
        Rc::from_raw(ptr)
    };
    release_store_node(rt, node);
}

#[expect(unsafe_code, reason = "QuickJS GC mark for StoreDraftHandler")]
unsafe extern "C" fn draft_mark(rt: *mut qjs::JSRuntime, obj: JsValue, mark_fn: qjs::JS_MarkFunc) {
    // SAFETY: `obj` is a live `StoreDraftHandler` instance on `rt`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<DraftData>();
        if ptr.is_null() {
            return;
        }
        let state = (*ptr).node.borrow();
        qjs::JS_MarkValue(rt, state.raw, mark_fn);
        for &child in state.children.values() {
            qjs::JS_MarkValue(rt, child, mark_fn);
        }
    }
}

#[expect(unsafe_code, reason = "QuickJS finalizer for StoreDraftHandler")]
unsafe extern "C" fn draft_finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: `obj` owns one boxed `DraftData` in its opaque slot.
    let draft = unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<DraftData>();
        if ptr.is_null() {
            return;
        }
        *Box::from_raw(ptr)
    };
    release_store_node(rt, draft.node);
}

#[expect(unsafe_code, reason = "QuickJS GC mark for StoreModifier")]
unsafe extern "C" fn modifier_mark(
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
unsafe extern "C" fn modifier_finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: `obj` owns one boxed `Modifier` whose JS values belong to `rt`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<Modifier>();
        if ptr.is_null() {
            return;
        }
        let modifier = *Box::from_raw(ptr);
        match modifier {
            Modifier::Reconcile { target, key, .. } => {
                qjs::JS_FreeValueRT(rt, target);
                if let Some(a) = key {
                    qjs::JS_FreeAtomRT(rt, a);
                }
            }
            Modifier::Produce { func } => qjs::JS_FreeValueRT(rt, func),
        }
    }
}

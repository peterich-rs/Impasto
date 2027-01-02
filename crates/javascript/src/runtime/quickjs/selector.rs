//! O(1) reactive `selector(source, equals?)` primitive.
//!
//! Tracks a single reactive `source()` computation and maintains an active
//! map from normalized JS keys to dedicated per-key boolean signal nodes.
//! Default equality (`Object.is`) updates at most two subscribers per change
//! (the previous key and the next key); non-tracking reads allocate nothing.

use std::{
    cell::RefCell,
    ffi::c_int,
    ptr,
    rc::{Rc, Weak},
};

use crate::reactive::{self as r, Equals, Kind};
use rquickjs::qjs;
use rustc_hash::FxHashMap;

use super::{
    opaque,
    reactive::{self, JsBackend, JsCleanup, JsFunc, finish, graph, release_held},
};

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;

/// Normalized hash key matching JavaScript `Object.is` semantics.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SelectorKey {
    Undefined,
    Null,
    Bool(bool),
    /// IEEE-754 bits with canonical NaN and distinct `+0.0` / `-0.0`.
    Number(u64),
    /// Interned string atom.
    StringAtom(u32),
    /// Interned BigInt atom (kept distinct from strings so `"1" != 1n`).
    BigIntAtom(u32),
    /// Object / function / symbol identity `(norm_tag, ptr_or_bits)`.
    Identity(i32, u64),
}

struct SubEntry {
    key_val: JsValue,
    owned_atom: Option<qjs::JSAtom>,
    sig_id: u32,
    sig_gen: u32,
    refcount: u32,
}

pub(crate) struct SelectorData {
    source: JsValue,
    custom_equals: Option<JsValue>,
    driver_id: u32,
    driver_gen: u32,
    initialized: bool,
    prev_val: JsValue,
    prev_key: SelectorKey,
    prev_atom: Option<qjs::JSAtom>,
    subs: FxHashMap<SelectorKey, SubEntry>,
    disposed: bool,
}

impl SelectorData {
    fn new(source: JsValue, custom_equals: Option<JsValue>) -> Self {
        Self {
            source,
            custom_equals,
            driver_id: r::NONE,
            driver_gen: 0,
            initialized: false,
            prev_val: UNDEFINED,
            prev_key: SelectorKey::Undefined,
            prev_atom: None,
            subs: FxHashMap::default(),
            disposed: false,
        }
    }
}

/// Registers the callable `Selector` class on `raw`'s runtime.
#[expect(unsafe_code, reason = "registering a class on the context's runtime")]
pub(super) fn register(raw: *mut JsContext) -> rquickjs::Result<qjs::JSClassID> {
    // SAFETY: registering a class on the context's runtime.
    unsafe {
        let rt = qjs::JS_GetRuntime(raw);
        let mut id: qjs::JSClassID = 0;
        qjs::JS_NewClassID(rt, &mut id);
        let def = qjs::JSClassDef {
            class_name: c"Selector".as_ptr(),
            finalizer: Some(finalize),
            gc_mark: Some(mark),
            call: Some(selector_call),
            exotic: ptr::null_mut(),
        };
        if qjs::JS_NewClass(rt, id, &def) < 0 {
            return Err(rquickjs::Error::Allocation);
        }
        let proto = qjs::JS_GetFunctionProto(raw);
        qjs::JS_SetClassProto(raw, id, proto);
        Ok(id)
    }
}

/// Extracts a normalized key and optional owned atom (when interned) for `val`.
#[expect(unsafe_code, reason = "inspects a live QuickJS value on this context")]
pub(crate) fn make_key(
    cx: *mut JsContext,
    val: JsValue,
) -> Result<(SelectorKey, Option<qjs::JSAtom>), ()> {
    // SAFETY: `val` is a live value on `cx`.
    unsafe {
        if qjs::JS_IsUndefined(val) {
            return Ok((SelectorKey::Undefined, None));
        }
        if qjs::JS_IsNull(val) {
            return Ok((SelectorKey::Null, None));
        }
        if qjs::JS_IsBool(val) {
            return Ok((SelectorKey::Bool(qjs::JS_ToBool(cx, val) != 0), None));
        }
        if qjs::JS_IsNumber(val) {
            let mut n = 0f64;
            if qjs::JS_ToFloat64(cx, &mut n, val) < 0 {
                return Err(());
            }
            let bits = if n.is_nan() {
                f64::NAN.to_bits()
            } else {
                n.to_bits()
            };
            return Ok((SelectorKey::Number(bits), None));
        }
        if qjs::JS_IsString(val) {
            let atom = crate::runtime::quickjs::ffi_counters::value_to_atom(cx, val);
            if atom == qjs::JS_ATOM_NULL {
                return Err(());
            }
            return Ok((SelectorKey::StringAtom(atom), Some(atom)));
        }
        if qjs::JS_IsBigInt(val) {
            let atom = crate::runtime::quickjs::ffi_counters::value_to_atom(cx, val);
            if atom == qjs::JS_ATOM_NULL {
                return Err(());
            }
            return Ok((SelectorKey::BigIntAtom(atom), Some(atom)));
        }
        let tag = qjs::JS_VALUE_GET_NORM_TAG(val);
        let bits = if qjs::JS_VALUE_HAS_REF_COUNT(val) {
            qjs::JS_VALUE_GET_PTR(val).addr() as u64
        } else {
            u64::from(qjs::JS_VALUE_GET_INT(val) as u32)
        };
        Ok((SelectorKey::Identity(tag, bits), None))
    }
}

/// Releases an optional atom on `cx`.
#[expect(unsafe_code, reason = "releases an owned QuickJS atom on its context")]
fn free_atom(cx: *mut JsContext, atom: Option<qjs::JSAtom>) {
    if let Some(atom) = atom {
        // SAFETY: `atom` is owned on `cx`.
        unsafe { crate::runtime::quickjs::ffi_counters::free_atom(cx, atom) };
    }
}

/// Checks whether `key` matches `current` using optional `custom_equals` or `Object.is`.
#[expect(unsafe_code, reason = "compares live QuickJS values on this context")]
fn match_value(
    cx: *mut JsContext,
    key: JsValue,
    current: JsValue,
    custom_equals: Option<JsValue>,
) -> Result<bool, JsValue> {
    match custom_equals {
        None => {
            // SAFETY: both values are live on `cx`; `JS_IsSameValue` runs no JS.
            Ok(unsafe { qjs::JS_IsSameValue(cx, key, current) })
        }
        Some(eq) => {
            // SAFETY: calls custom comparator with live arguments and inspects owned result.
            unsafe {
                let mut args = [key, current];
                let res = qjs::JS_Call(cx, eq, UNDEFINED, 2, args.as_mut_ptr());
                if qjs::JS_IsException(res) {
                    return Err(res);
                }
                let matched = qjs::JS_ToBool(cx, res) == 1;
                crate::runtime::quickjs::ffi_counters::free_value(cx, res);
                Ok(matched)
            }
        }
    }
}

/// Borrows the live `Rc<RefCell<SelectorData>>` from a `Selector` object without transferring ownership.
#[expect(unsafe_code, reason = "live Selector object owns a strong Rc pointer")]
fn rc_of(cx: *mut JsContext, obj: JsValue) -> Option<Rc<RefCell<SelectorData>>> {
    let class = reactive::selector_class(cx);
    // SAFETY: `obj` is live on `cx` and its opaque stores an `Rc::into_raw` pointer.
    unsafe {
        let ptr = qjs::JS_GetOpaque(obj, class).cast::<RefCell<SelectorData>>();
        if ptr.is_null() {
            return None;
        }
        Rc::increment_strong_count(ptr);
        Some(Rc::from_raw(ptr))
    }
}

/// `selector(source, equals?)`: creates a callable O(1) selector.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe extern "C" fn create_selector(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let source = reactive::arg(argc, argv, 0);
    let eq_arg = reactive::arg(argc, argv, 1);
    // SAFETY: validates borrowed arguments and constructs the native Selector on `cx`.
    unsafe {
        if !qjs::JS_IsFunction(cx, source) {
            return qjs::JS_ThrowTypeError(cx, c"selector expects a source accessor".as_ptr());
        }
        let custom_equals = if qjs::JS_IsUndefined(eq_arg) || qjs::JS_IsNull(eq_arg) {
            None
        } else if qjs::JS_IsFunction(cx, eq_arg) {
            Some(crate::runtime::quickjs::ffi_counters::dup_value(cx, eq_arg))
        } else {
            return qjs::JS_ThrowTypeError(cx, c"selector comparator must be a function".as_ptr());
        };
        let owned_source = crate::runtime::quickjs::ffi_counters::dup_value(cx, source);
        let data = Rc::new(RefCell::new(SelectorData::new(owned_source, custom_equals)));
        let weak = Rc::downgrade(&data);

        let class = reactive::selector_class(cx);
        let obj = qjs::JS_NewObjectClass(cx, class);
        if qjs::JS_IsException(obj) {
            crate::runtime::quickjs::ffi_counters::free_value(cx, owned_source);
            if let Some(eq) = custom_equals {
                crate::runtime::quickjs::ffi_counters::free_value(cx, eq);
            }
            return obj;
        }
        let raw_ptr = Rc::into_raw(Rc::clone(&data)).cast_mut().cast();
        if qjs::JS_SetOpaque(obj, raw_ptr) != 0 {
            let _ = Rc::from_raw(raw_ptr.cast::<RefCell<SelectorData>>());
            crate::runtime::quickjs::ffi_counters::free_value(cx, obj);
            crate::runtime::quickjs::ffi_counters::free_value(cx, owned_source);
            if let Some(eq) = custom_equals {
                crate::runtime::quickjs::ffi_counters::free_value(cx, eq);
            }
            return qjs::JS_ThrowInternalError(cx, c"selector initialization failed".as_ptr());
        }

        let (driver_id, driver_gen, gone) = {
            let g = graph(cx);
            let gone = g.owner() == r::DISPOSED;
            let id = g.computation(
                Kind::Memo,
                JsFunc::SelectorDriver(Weak::clone(&weak)),
                UNDEFINED,
            );
            g.set_equals(id, Equals::Default);
            let generation = g.generation(id);
            let _ = g.on_cleanup(JsCleanup::SelectorDispose { selector: weak });
            (id, generation, gone)
        };
        {
            let mut state = data.borrow_mut();
            state.driver_id = driver_id;
            state.driver_gen = driver_gen;
        }
        if gone {
            r::dispose(JsBackend(cx), driver_id);
            run_dispose(cx, Rc::downgrade(&data));
        }
        finish(cx, obj)
    }
}

/// Runs the selector's driver memo: reads `source()` and flips at most two per-key signals.
#[expect(
    unsafe_code,
    reason = "invokes the selector's live source function and writes per-key signals"
)]
pub(super) fn run_driver(
    cx: *mut JsContext,
    weak: &Weak<RefCell<SelectorData>>,
) -> Option<JsValue> {
    let Some(data) = weak.upgrade() else {
        return Some(UNDEFINED);
    };
    let source = {
        let state = data.borrow();
        if state.disposed {
            return Some(UNDEFINED);
        }
        // SAFETY: `state.source` is live on `cx`.
        unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, state.source) }
    };
    // SAFETY: calls `source()` under the driver's listener and checks for exceptions.
    let next_val = unsafe {
        let v = qjs::JS_Call(cx, source, UNDEFINED, 0, ptr::null_mut());
        crate::runtime::quickjs::ffi_counters::free_value(cx, source);
        if qjs::JS_IsException(v) {
            reactive::route_current_exception(cx);
            return None;
        }
        v
    };

    let (next_key, next_atom) = match make_key(cx, next_val) {
        Ok(pair) => pair,
        Err(()) => {
            // SAFETY: frees `next_val` on error before routing the pending exception.
            unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, next_val) };
            reactive::route_current_exception(cx);
            return None;
        }
    };

    enum Plan {
        Noop,
        DefaultFlip {
            old_sig: Option<(u32, u32)>,
            new_sig: Option<(u32, u32)>,
        },
        Custom {
            eq: JsValue,
            next_dup: JsValue,
            entries: Vec<(u32, u32, JsValue)>,
        },
    }

    let (plan, old_val_to_free, old_atom_to_free) = {
        let mut state = data.borrow_mut();
        if state.disposed {
            (None, Some(next_val), next_atom)
        } else if !state.initialized {
            state.initialized = true;
            state.prev_val = next_val;
            state.prev_key = next_key;
            state.prev_atom = next_atom;
            (Some(Plan::Noop), None, None)
        } else if let Some(eq) = state.custom_equals {
            let old_val = std::mem::replace(&mut state.prev_val, next_val);
            state.prev_key = next_key;
            let old_atom = std::mem::replace(&mut state.prev_atom, next_atom);
            // SAFETY: duplicates live values owned by `state` before releasing the RefCell borrow.
            let (entries, eq_dup, next_dup) = unsafe {
                let entries: Vec<(u32, u32, JsValue)> = state
                    .subs
                    .values()
                    .map(|e| {
                        (
                            e.sig_id,
                            e.sig_gen,
                            crate::runtime::quickjs::ffi_counters::dup_value(cx, e.key_val),
                        )
                    })
                    .collect();
                (
                    entries,
                    crate::runtime::quickjs::ffi_counters::dup_value(cx, eq),
                    crate::runtime::quickjs::ffi_counters::dup_value(cx, state.prev_val),
                )
            };
            (
                Some(Plan::Custom {
                    eq: eq_dup,
                    next_dup,
                    entries,
                }),
                Some(old_val),
                old_atom,
            )
        } else {
            // SAFETY: `JS_IsSameValue` compares live values without running JS.
            let unchanged = unsafe { qjs::JS_IsSameValue(cx, state.prev_val, next_val) };
            if unchanged {
                (Some(Plan::Noop), Some(next_val), next_atom)
            } else {
                let old_sig = state
                    .subs
                    .get(&state.prev_key)
                    .map(|e| (e.sig_id, e.sig_gen));
                let new_sig = state.subs.get(&next_key).map(|e| (e.sig_id, e.sig_gen));
                let old_val = std::mem::replace(&mut state.prev_val, next_val);
                state.prev_key = next_key;
                let old_atom = std::mem::replace(&mut state.prev_atom, next_atom);
                (
                    Some(Plan::DefaultFlip { old_sig, new_sig }),
                    Some(old_val),
                    old_atom,
                )
            }
        }
    };

    if let Some(old_val) = old_val_to_free {
        // SAFETY: `old_val` (or unused `next_val`) was moved out before freeing outside `borrow_mut`.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, old_val) };
    }
    free_atom(cx, old_atom_to_free);

    let Some(plan) = plan else {
        return Some(UNDEFINED);
    };

    let host = JsBackend(cx);
    match plan {
        Plan::Noop => {}
        Plan::DefaultFlip { old_sig, new_sig } => {
            if let Some((id, generation)) = old_sig
                // SAFETY: short borrow to verify signal slot liveness.
                && unsafe { graph(cx) }.live(id, generation, u32::MAX)
            {
                r::write(host, id, qjs::JS_FALSE);
            }
            if let Some((id, generation)) = new_sig
                // SAFETY: short borrow to verify signal slot liveness.
                && unsafe { graph(cx) }.live(id, generation, u32::MAX)
            {
                r::write(host, id, qjs::JS_TRUE);
            }
        }
        Plan::Custom {
            eq,
            next_dup,
            entries,
        } => {
            let mut failed = false;
            for (id, generation, key_val) in entries {
                if !failed {
                    match r::untracked(host, || match_value(cx, key_val, next_dup, Some(eq))) {
                        Ok(matched) => {
                            // SAFETY: short borrow to verify signal slot liveness.
                            if unsafe { graph(cx) }.live(id, generation, u32::MAX) {
                                r::write(
                                    host,
                                    id,
                                    if matched { qjs::JS_TRUE } else { qjs::JS_FALSE },
                                );
                            }
                        }
                        Err(_) => {
                            reactive::route_current_exception(cx);
                            failed = true;
                        }
                    }
                }
                // SAFETY: releases the duplicated `key_val`.
                unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, key_val) };
            }
            // SAFETY: releases the duplicated comparator and value.
            unsafe {
                crate::runtime::quickjs::ffi_counters::free_value(cx, eq);
                crate::runtime::quickjs::ffi_counters::free_value(cx, next_dup);
            }
            if failed {
                return None;
            }
        }
    }
    Some(UNDEFINED)
}

/// `isSelected(key)`: checks whether `source()` matches `key`, subscribing O(1) when tracked.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn selector_call(
    cx: *mut JsContext,
    func: JsValue,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _flags: c_int,
) -> JsValue {
    let Some(data) = rc_of(cx, func) else {
        return qjs::JS_FALSE;
    };
    let key_arg = reactive::arg(argc, argv, 0);
    let host = JsBackend(cx);

    let (driver_id, driver_gen, disposed) = {
        let state = data.borrow();
        (state.driver_id, state.driver_gen, state.disposed)
    };
    if !disposed && driver_id != r::NONE {
        // SAFETY: short borrow to check driver liveness before pulling.
        let live = unsafe { graph(cx) }.live(driver_id, driver_gen, u32::MAX);
        if live {
            r::ensure_current(host, driver_id);
        }
    }
    if reactive::has_pending_round_error(cx) {
        return finish(cx, UNDEFINED);
    }

    // SAFETY: short borrow to check whether a live, undisposed reactive listener with an owner is active.
    let can_subscribe = unsafe {
        let g = graph(cx);
        let listener = g.listener();
        listener < r::DISPOSED && !g.disposed(listener) && g.has_owner()
    };
    if !can_subscribe || data.borrow().disposed {
        let (prev_val, eq) = {
            let state = data.borrow();
            // SAFETY: duplicates live values owned by `state`.
            unsafe {
                (
                    crate::runtime::quickjs::ffi_counters::dup_value(cx, state.prev_val),
                    state
                        .custom_equals
                        .map(|e| crate::runtime::quickjs::ffi_counters::dup_value(cx, e)),
                )
            }
        };
        let res = match_value(cx, key_arg, prev_val, eq);
        // SAFETY: releases the duplicates acquired above.
        unsafe {
            crate::runtime::quickjs::ffi_counters::free_value(cx, prev_val);
            if let Some(eq) = eq {
                crate::runtime::quickjs::ffi_counters::free_value(cx, eq);
            }
        }
        return match res {
            Ok(matched) => finish(cx, if matched { qjs::JS_TRUE } else { qjs::JS_FALSE }),
            Err(exc) => exc,
        };
    }

    let (skey, opt_atom) = match make_key(cx, key_arg) {
        Ok(pair) => pair,
        Err(()) => return qjs::JS_EXCEPTION,
    };

    let existing_sig = {
        let mut state = data.borrow_mut();
        if let Some(entry) = state.subs.get_mut(&skey) {
            entry.refcount = entry.refcount.saturating_add(1);
            Some((entry.sig_id, entry.sig_gen))
        } else {
            None
        }
    };

    let sig_id = if let Some((sig_id, _)) = existing_sig {
        free_atom(cx, opt_atom);
        sig_id
    } else {
        let (prev_val, eq) = {
            let state = data.borrow();
            // SAFETY: duplicates live values owned by `state`.
            unsafe {
                (
                    crate::runtime::quickjs::ffi_counters::dup_value(cx, state.prev_val),
                    state
                        .custom_equals
                        .map(|e| crate::runtime::quickjs::ffi_counters::dup_value(cx, e)),
                )
            }
        };
        let matched = match r::untracked(host, || match_value(cx, key_arg, prev_val, eq)) {
            Ok(m) => m,
            Err(exc) => {
                // SAFETY: releases temporary duplicates before returning exception.
                unsafe {
                    crate::runtime::quickjs::ffi_counters::free_value(cx, prev_val);
                    if let Some(eq) = eq {
                        crate::runtime::quickjs::ffi_counters::free_value(cx, eq);
                    }
                }
                free_atom(cx, opt_atom);
                return exc;
            }
        };
        // SAFETY: releases temporary duplicates after comparison.
        unsafe {
            crate::runtime::quickjs::ffi_counters::free_value(cx, prev_val);
            if let Some(eq) = eq {
                crate::runtime::quickjs::ffi_counters::free_value(cx, eq);
            }
        }
        let (sig_id_opt, unused_atom) = {
            let mut state = data.borrow_mut();
            if state.disposed {
                (None, opt_atom)
            } else if let Some(entry) = state.subs.get_mut(&skey) {
                entry.refcount = entry.refcount.saturating_add(1);
                (Some(entry.sig_id), opt_atom)
            } else {
                let was_empty = state.subs.is_empty();
                let initial = if matched { qjs::JS_TRUE } else { qjs::JS_FALSE };
                // SAFETY: short borrow of graph to allocate per-key signal and pin driver.
                let (sig_id, sig_gen) = unsafe {
                    let g = graph(cx);
                    let id = g.signal(initial, Equals::Default);
                    let generation = g.generation(id);
                    if was_empty
                        && state.driver_id != r::NONE
                        && g.live(state.driver_id, state.driver_gen, u32::MAX)
                    {
                        g.pin_active(state.driver_id);
                    }
                    (id, generation)
                };
                // SAFETY: duplicates borrowed `key_arg` for storage in `SubEntry`.
                let key_val =
                    unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, key_arg) };
                state.subs.insert(
                    skey,
                    SubEntry {
                        key_val,
                        owned_atom: opt_atom,
                        sig_id,
                        sig_gen,
                        refcount: 1,
                    },
                );
                (Some(sig_id), None)
            }
        };
        free_atom(cx, unused_atom);
        let Some(sig_id) = sig_id_opt else {
            return finish(cx, if matched { qjs::JS_TRUE } else { qjs::JS_FALSE });
        };
        sig_id
    };

    let weak = Rc::downgrade(&data);
    // SAFETY: short borrow of graph to attach zero-allocation unsubscribe cleanup.
    let cleanup_res = unsafe { graph(cx) }.on_cleanup(JsCleanup::SelectorUnsub {
        selector: weak,
        key: skey,
    });
    if let Err(JsCleanup::SelectorUnsub { selector, key }) = cleanup_res {
        let value = r::untracked(host, || r::read(host, sig_id));
        run_unsub(cx, selector, key);
        return finish(cx, value);
    }

    let value = r::read(host, sig_id);
    finish(cx, value)
}

/// Decrements a key's subscriber refcount when its owning computation re-runs or disposes.
#[expect(
    unsafe_code,
    reason = "releases a retired per-key signal and its key value"
)]
pub(super) fn run_unsub(cx: *mut JsContext, weak: Weak<RefCell<SelectorData>>, key: SelectorKey) {
    let Some(data) = weak.upgrade() else {
        return;
    };
    let removed = {
        let mut state = data.borrow_mut();
        if state.disposed {
            return;
        }
        let remove = if let Some(entry) = state.subs.get_mut(&key) {
            entry.refcount = entry.refcount.saturating_sub(1);
            entry.refcount == 0
        } else {
            false
        };
        if remove {
            let entry = state.subs.remove(&key);
            let now_empty = state.subs.is_empty();
            Some((entry, now_empty, state.driver_id, state.driver_gen))
        } else {
            None
        }
    };
    if let Some((Some(entry), now_empty, driver_id, driver_gen)) = removed {
        // SAFETY: short borrow of graph to unpin driver and drop per-key signal handle.
        let held = unsafe {
            let g = graph(cx);
            if now_empty && driver_id != r::NONE && g.live(driver_id, driver_gen, u32::MAX) {
                g.unpin_active(driver_id);
            }
            if g.live(entry.sig_id, entry.sig_gen, u32::MAX) {
                g.drop_handle(entry.sig_id)
            } else {
                None
            }
        };
        if let Some(held) = held {
            held.free(JsBackend(cx));
        }
        // SAFETY: releases the retired entry's owned key value on `cx`.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, entry.key_val) };
        free_atom(cx, entry.owned_atom);
    }
}

/// Cleans up all active subscriptions when the selector's creating owner is disposed.
#[expect(
    unsafe_code,
    reason = "releases active selector subscriptions on owner disposal"
)]
pub(super) fn run_dispose(cx: *mut JsContext, weak: Weak<RefCell<SelectorData>>) {
    let Some(data) = weak.upgrade() else {
        return;
    };
    let (subs, driver_id, driver_gen) = {
        let mut state = data.borrow_mut();
        if state.disposed {
            return;
        }
        state.disposed = true;
        (
            std::mem::take(&mut state.subs),
            state.driver_id,
            state.driver_gen,
        )
    };
    let mut held_list = Vec::with_capacity(subs.len());
    // SAFETY: short borrow of graph to unpin driver and release all per-key signal handles.
    unsafe {
        let g = graph(cx);
        if !subs.is_empty() && driver_id != r::NONE && g.live(driver_id, driver_gen, u32::MAX) {
            g.unpin_active(driver_id);
        }
        for entry in subs.values() {
            if g.live(entry.sig_id, entry.sig_gen, u32::MAX)
                && let Some(held) = g.drop_handle(entry.sig_id)
            {
                held_list.push(held);
            }
        }
    }
    let host = JsBackend(cx);
    for held in held_list {
        held.free(host);
    }
    for entry in subs.into_values() {
        // SAFETY: releases each retired entry's owned JS value on `cx`.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, entry.key_val) };
        free_atom(cx, entry.owned_atom);
    }
}

/// # Safety
///
/// QuickJS invokes this during GC marking on the owning runtime.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live runtime"
)]
unsafe extern "C" fn mark(rt: *mut qjs::JSRuntime, obj: JsValue, mark_fn: qjs::JS_MarkFunc) {
    // SAFETY: `obj` is a live `Selector` instance on `rt`.
    unsafe {
        let ptr = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj)).cast::<RefCell<SelectorData>>();
        if ptr.is_null() {
            return;
        }
        // Invariant: no `SelectorData` borrow guard spans `JS_NewObject*`, `JS_Call`,
        // `JS_FreeValue*`, `JS_FreeAtom*`, or `JS_RunGC`. QuickJS only invokes `gc_mark`
        // from `JS_RunGC` (`js_trigger_gc` in `JS_NewObjectFromShape`, `JS_FreeRuntime`,
        // or explicit GC), so `try_borrow()` cannot conflict during GC marking; the
        // fail-closed abort guards against silently skipping live edges on regressions.
        let Ok(state) = (*ptr).try_borrow() else {
            // Never silently skip live GC references: abort rather than allow premature collection.
            std::process::abort();
        };
        qjs::JS_MarkValue(rt, state.source, mark_fn);
        if let Some(eq) = state.custom_equals {
            qjs::JS_MarkValue(rt, eq, mark_fn);
        }
        qjs::JS_MarkValue(rt, state.prev_val, mark_fn);
        for entry in state.subs.values() {
            qjs::JS_MarkValue(rt, entry.key_val, mark_fn);
        }
    }
}

/// # Safety
///
/// QuickJS invokes this once when the `Selector` object is finalized.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live runtime"
)]
unsafe extern "C" fn finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    // SAFETY: `obj` owns one strong `Rc` pointer stored in its opaque slot.
    let data = unsafe {
        let class_id = qjs::JS_GetClassID(obj);
        let ptr = qjs::JS_GetOpaque(obj, class_id).cast::<RefCell<SelectorData>>();
        if ptr.is_null() {
            return;
        }
        qjs::JS_SetOpaque(obj, ptr::null_mut());
        Rc::from_raw(ptr)
    };
    let (source, custom_equals, prev_val, prev_atom, subs, driver_id, driver_gen) = {
        let mut state = data.borrow_mut();
        state.disposed = true;
        (
            std::mem::replace(&mut state.source, UNDEFINED),
            state.custom_equals.take(),
            std::mem::replace(&mut state.prev_val, UNDEFINED),
            state.prev_atom.take(),
            std::mem::take(&mut state.subs),
            state.driver_id,
            state.driver_gen,
        )
    };
    if let Some(vm_state) = opaque::of_runtime(rt) {
        let mut held_list = Vec::with_capacity(subs.len());
        // SAFETY: `vm_state` owns the live graph; no QuickJS release happens during the borrow.
        unsafe {
            let g = &mut (*vm_state).graph;
            if !subs.is_empty() && driver_id != r::NONE && g.live(driver_id, driver_gen, u32::MAX) {
                g.unpin_active(driver_id);
            }
            for entry in subs.values() {
                if g.live(entry.sig_id, entry.sig_gen, u32::MAX)
                    && let Some(held) = g.drop_handle(entry.sig_id)
                {
                    held_list.push(held);
                }
            }
        }
        for held in held_list {
            release_held(held, rt);
        }
    }
    // SAFETY: releases all owned JS values and atoms on `rt`.
    unsafe {
        crate::runtime::quickjs::ffi_counters::free_value_rt(rt, source);
        if let Some(eq) = custom_equals {
            crate::runtime::quickjs::ffi_counters::free_value_rt(rt, eq);
        }
        crate::runtime::quickjs::ffi_counters::free_value_rt(rt, prev_val);
        if let Some(atom) = prev_atom {
            crate::runtime::quickjs::ffi_counters::free_atom_rt(rt, atom);
        }
        for entry in subs.into_values() {
            crate::runtime::quickjs::ffi_counters::free_value_rt(rt, entry.key_val);
            if let Some(atom) = entry.owned_atom {
                crate::runtime::quickjs::ffi_counters::free_atom_rt(rt, atom);
            }
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "selector FFI safety tests"
)]
mod tests {
    use crate::runtime::Runtime;
    use crate::runtime::quickjs::reactive::api_object;

    #[test]
    fn selector_driver_and_comparator_reentrancy_and_gc_cycles() {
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
                    // 1. Dispose selector inside source() to hit run_driver's disposed path
                    //    where next_val/next_atom must be freed outside RefCell::borrow_mut.
                    let disposeOuter;
                    const src = R.signal({ tag: "a" });
                    let sel;
                    R.root((stop) => {
                        disposeOuter = stop;
                        sel = R.selector(() => {
                            const v = src();
                            if (v.tag === "dispose-now") {
                                disposeOuter();
                            }
                            return "dyn_" + v.tag;
                        });
                        // Subscribe once so driver runs.
                        R.effect(() => sel("dyn_a"));
                    });
                    src.set({ tag: "dispose-now" });
                    R.flush();

                    // 2. Unchanged dynamic-string key path releases next_val/next_atom cleanly.
                    const num = R.signal(1);
                    let flips = 0;
                    let dispose2;
                    R.root((stop) => {
                        dispose2 = stop;
                        const isSel = R.selector(() => "key_" + (num() > 0 ? "pos" : "neg"));
                        R.effect(() => {
                            if (isSel("key_pos")) flips += 1;
                        });
                        num.set(2);
                        R.flush();
                        num.set(3);
                        R.flush();
                        gcNow();
                    });
                    dispose2();

                    // 3. Custom comparator re-entering and disposing during subscription.
                    let dispose3;
                    let cmpResult = false;
                    R.root((stop) => {
                        dispose3 = stop;
                        const val = R.signal({ id: 1 });
                        const isEq = R.selector(val, (a, b) => {
                            if (a && a.id === 99) {
                                dispose3();
                            }
                            return Boolean(a && b && a.id === b.id);
                        });
                        cmpResult = isEq({ id: 99 });
                        val.set({ id: 2 });
                        R.flush();
                    });

                    // 4. Cyclic selector source & comparator collected cleanly by GC.
                    for (let i = 0; i < 8; i++) {
                        let stop;
                        R.root((d) => {
                            stop = d;
                            const s = R.selector(() => s);
                            s(null);
                        });
                        stop();
                    }
                    gcNow();
                    [flips, cmpResult].join("|");
                    "#,
                )
                .unwrap_or_else(|e| {
                    let (msg, stack) = crate::runtime::quickjs::exception_text(&ctx, ctx.catch());
                    panic!("selector test JS error ({e:?}): {msg}\n{stack}");
                });
            assert_eq!(result, "1|false");
        });
        let _ = runtime.run_gc();
        runtime.shutdown();

        // Recreate fresh VM and verify selectors stay isolated.
        let mut fresh = Runtime::builder().build_unstarted().expect("fresh runtime");
        fresh.extension().with(|ctx| {
            ctx.globals().set("R", api_object(&ctx).unwrap()).unwrap();
            let hit: bool = ctx
                .eval(
                    r#"
                    const s = R.signal("x");
                    let out = false;
                    R.root(() => {
                        const isSel = R.selector(s);
                        R.effect(() => { out = isSel("y"); });
                        s.set("y");
                        R.flush();
                    });
                    out;
                    "#,
                )
                .unwrap();
            assert!(hit);
        });
        fresh.shutdown();
    }
}

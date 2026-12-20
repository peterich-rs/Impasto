//! Opt-in thread-local counters for QuickJS value and atom refcount FFI calls.
//!
//! When the `ffi-counters` feature is disabled, every wrapper compiles to a
//! direct `#[inline(always)]` call to `rquickjs::qjs`.

use rquickjs::qjs;

#[cfg(feature = "ffi-counters")]
use std::cell::Cell;

/// Snapshot of QuickJS refcount FFI call counts on the current thread.
#[cfg(feature = "ffi-counters")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FfiCounts {
    pub dup_value: u64,
    pub free_value: u64,
    pub free_value_rt: u64,
    pub dup_atom: u64,
    pub value_to_atom: u64,
    pub free_atom: u64,
    pub free_atom_rt: u64,
}

#[cfg(feature = "ffi-counters")]
impl FfiCounts {
    pub fn delta_since(self, baseline: Self) -> Self {
        Self {
            dup_value: self.dup_value.saturating_sub(baseline.dup_value),
            free_value: self.free_value.saturating_sub(baseline.free_value),
            free_value_rt: self.free_value_rt.saturating_sub(baseline.free_value_rt),
            dup_atom: self.dup_atom.saturating_sub(baseline.dup_atom),
            value_to_atom: self.value_to_atom.saturating_sub(baseline.value_to_atom),
            free_atom: self.free_atom.saturating_sub(baseline.free_atom),
            free_atom_rt: self.free_atom_rt.saturating_sub(baseline.free_atom_rt),
        }
    }

    pub fn net_live_values(self) -> i64 {
        let dups = i64::try_from(self.dup_value).unwrap_or(i64::MAX);
        let frees =
            i64::try_from(self.free_value.saturating_add(self.free_value_rt)).unwrap_or(i64::MAX);
        dups.saturating_sub(frees)
    }

    pub fn net_live_atoms(self) -> i64 {
        let acquired =
            i64::try_from(self.dup_atom.saturating_add(self.value_to_atom)).unwrap_or(i64::MAX);
        let freed =
            i64::try_from(self.free_atom.saturating_add(self.free_atom_rt)).unwrap_or(i64::MAX);
        acquired.saturating_sub(freed)
    }
}

#[cfg(feature = "ffi-counters")]
thread_local! {
    static COUNTS: Cell<FfiCounts> = const { Cell::new(FfiCounts {
        dup_value: 0,
        free_value: 0,
        free_value_rt: 0,
        dup_atom: 0,
        value_to_atom: 0,
        free_atom: 0,
        free_atom_rt: 0,
    }) };
}

#[cfg(feature = "ffi-counters")]
#[inline]
fn bump(update: impl FnOnce(&mut FfiCounts)) {
    COUNTS.with(|cell| {
        let mut counts = cell.get();
        update(&mut counts);
        cell.set(counts);
    });
}

/// Returns the current thread's accumulated QuickJS refcount FFI counts.
#[cfg(feature = "ffi-counters")]
pub fn snapshot() -> FfiCounts {
    COUNTS.with(Cell::get)
}

/// Resets the current thread's accumulated QuickJS refcount FFI counts to zero.
#[cfg(feature = "ffi-counters")]
pub fn reset() {
    COUNTS.with(|cell| cell.set(FfiCounts::default()));
}

#[inline(always)]
#[expect(unsafe_code, reason = "forwards directly to QuickJS JS_DupValue")]
pub(crate) unsafe fn dup_value(ctx: *mut qjs::JSContext, v: qjs::JSValue) -> qjs::JSValue {
    #[cfg(feature = "ffi-counters")]
    bump(|c| c.dup_value += 1);
    // SAFETY: Caller guarantees `ctx` and `v` satisfy `JS_DupValue`.
    unsafe { qjs::JS_DupValue(ctx, v) }
}

#[inline(always)]
#[expect(unsafe_code, reason = "forwards directly to QuickJS JS_FreeValue")]
pub(crate) unsafe fn free_value(ctx: *mut qjs::JSContext, v: qjs::JSValue) {
    #[cfg(feature = "ffi-counters")]
    bump(|c| c.free_value += 1);
    // SAFETY: Caller guarantees `ctx` and `v` satisfy `JS_FreeValue`.
    unsafe { qjs::JS_FreeValue(ctx, v) }
}

#[inline(always)]
#[expect(unsafe_code, reason = "forwards directly to QuickJS JS_FreeValueRT")]
pub(crate) unsafe fn free_value_rt(rt: *mut qjs::JSRuntime, v: qjs::JSValue) {
    #[cfg(feature = "ffi-counters")]
    bump(|c| c.free_value_rt += 1);
    // SAFETY: Caller guarantees `rt` and `v` satisfy `JS_FreeValueRT`.
    unsafe { qjs::JS_FreeValueRT(rt, v) }
}

#[inline(always)]
#[expect(unsafe_code, reason = "forwards directly to QuickJS JS_DupAtom")]
pub(crate) unsafe fn dup_atom(ctx: *mut qjs::JSContext, v: qjs::JSAtom) -> qjs::JSAtom {
    #[cfg(feature = "ffi-counters")]
    bump(|c| c.dup_atom += 1);
    // SAFETY: Caller guarantees `ctx` and `v` satisfy `JS_DupAtom`.
    unsafe { qjs::JS_DupAtom(ctx, v) }
}

#[inline(always)]
#[expect(unsafe_code, reason = "forwards directly to QuickJS JS_ValueToAtom")]
pub(crate) unsafe fn value_to_atom(ctx: *mut qjs::JSContext, v: qjs::JSValue) -> qjs::JSAtom {
    #[cfg(feature = "ffi-counters")]
    bump(|c| c.value_to_atom += 1);
    // SAFETY: Caller guarantees `ctx` and `v` satisfy `JS_ValueToAtom`.
    unsafe { qjs::JS_ValueToAtom(ctx, v) }
}

#[inline(always)]
#[expect(unsafe_code, reason = "forwards directly to QuickJS JS_FreeAtom")]
pub(crate) unsafe fn free_atom(ctx: *mut qjs::JSContext, v: qjs::JSAtom) {
    #[cfg(feature = "ffi-counters")]
    bump(|c| c.free_atom += 1);
    // SAFETY: Caller guarantees `ctx` and `v` satisfy `JS_FreeAtom`.
    unsafe { qjs::JS_FreeAtom(ctx, v) }
}

#[inline(always)]
#[expect(unsafe_code, reason = "forwards directly to QuickJS JS_FreeAtomRT")]
pub(crate) unsafe fn free_atom_rt(rt: *mut qjs::JSRuntime, v: qjs::JSAtom) {
    #[cfg(feature = "ffi-counters")]
    bump(|c| c.free_atom_rt += 1);
    // SAFETY: Caller guarantees `rt` and `v` satisfy `JS_FreeAtomRT`.
    unsafe { qjs::JS_FreeAtomRT(rt, v) }
}

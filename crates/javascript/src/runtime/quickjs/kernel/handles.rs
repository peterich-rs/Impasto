//! Revocable, runtime-checked GC roots and interned atoms for safe callers.
//!
//! Every [`GcRoot`] and [`GcAtom`] retains its QuickJS reference through an [`Rc`]
//! handle registered with [`HandleRegistry`]. On VM shutdown ([`HandleRegistry::revoke_all`]),
//! the registry frees every live QuickJS value and atom before the runtime tears down,
//! turning subsequent Rust `Drop`s into safe no-ops.

use std::borrow::Borrow;
use std::cell::{Cell, RefCell};
use std::hash::{Hash, Hasher};
use std::ptr;
use std::rc::Rc;

use rquickjs::{Ctx, Exception, Result, Value, qjs};

use crate::runtime::quickjs::opaque;

struct Slab<T> {
    slots: Vec<Option<T>>,
    free: Vec<u32>,
}

impl<T> Default for Slab<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }
}

impl<T> Slab<T> {
    fn insert(&mut self, value: T) -> Result<u32> {
        if let Some(index) = self.free.pop() {
            self.slots[index as usize] = Some(value);
            return Ok(index);
        }
        let index = u32::try_from(self.slots.len()).map_err(|_| rquickjs::Error::Allocation)?;
        self.slots.push(Some(value));
        Ok(index)
    }

    fn get(&self, index: u32) -> Option<&T> {
        self.slots.get(index as usize)?.as_ref()
    }

    fn take(&mut self, index: u32) -> Option<T> {
        let slot = self.slots.get_mut(index as usize)?;
        let taken = slot.take()?;
        self.free.push(index);
        Some(taken)
    }

    fn drain_all(&mut self) -> Vec<T> {
        self.free.clear();
        self.slots.drain(..).flatten().collect()
    }
}

/// Per-VM registry that tracks external GC roots and atoms so VM shutdown can
/// deterministically free them before destroying the underlying `JSRuntime`.
pub(crate) struct HandleRegistry {
    runtime_id: u64,
    rt: Cell<*mut qjs::JSRuntime>,
    revoked: Cell<bool>,
    roots: RefCell<Slab<qjs::JSValue>>,
    atoms: RefCell<Slab<qjs::JSAtom>>,
}

impl HandleRegistry {
    pub(crate) fn new(runtime_id: u64, rt: *mut qjs::JSRuntime) -> Self {
        Self {
            runtime_id,
            rt: Cell::new(rt),
            revoked: Cell::new(false),
            roots: RefCell::new(Slab::default()),
            atoms: RefCell::new(Slab::default()),
        }
    }

    #[inline]
    pub(crate) fn runtime_id(&self) -> u64 {
        self.runtime_id
    }

    #[inline]
    pub(crate) fn is_revoked(&self) -> bool {
        self.revoked.get()
    }

    #[inline]
    pub(crate) fn runtime_ptr(&self) -> Option<*mut qjs::JSRuntime> {
        if self.revoked.get() {
            None
        } else {
            let rt = self.rt.get();
            (!rt.is_null()).then_some(rt)
        }
    }

    /// Frees every registered QuickJS value and atom before the runtime closes.
    ///
    /// # Safety
    ///
    /// `self.rt` must still be a live `JSRuntime` owned by the current thread.
    #[expect(
        unsafe_code,
        reason = "VM shutdown frees every external root and atom while JSRuntime is still live"
    )]
    pub(crate) unsafe fn revoke_all(&self) {
        if self.revoked.replace(true) {
            return;
        }
        let rt = self.rt.replace(ptr::null_mut());
        if rt.is_null() {
            return;
        }
        let roots = self.roots.borrow_mut().drain_all();
        let atoms = self.atoms.borrow_mut().drain_all();
        // SAFETY: `rt` is still alive during `VmOpaque::uninstall`, and we drained the
        // slabs before invoking QuickJS so re-entrant finalizers cannot alias the borrows.
        unsafe {
            for val in roots {
                crate::runtime::quickjs::ffi_counters::free_value_rt(rt, val);
            }
            for atom in atoms {
                crate::runtime::quickjs::ffi_counters::free_atom_rt(rt, atom);
            }
        }
    }

    #[expect(
        unsafe_code,
        reason = "frees one external root on its live owning runtime if not yet revoked"
    )]
    fn free_root_slot(&self, slot: u32) {
        if self.revoked.get() {
            return;
        }
        let rt = self.rt.get();
        if rt.is_null() {
            return;
        }
        let val = self.roots.borrow_mut().take(slot);
        if let Some(val) = val {
            // SAFETY: `rt` is live on its owning thread and `val` owns one refcount.
            unsafe { crate::runtime::quickjs::ffi_counters::free_value_rt(rt, val) };
        }
    }

    #[expect(
        unsafe_code,
        reason = "frees one interned atom on its live owning runtime if not yet revoked"
    )]
    fn free_atom_slot(&self, slot: u32) {
        if self.revoked.get() {
            return;
        }
        let rt = self.rt.get();
        if rt.is_null() {
            return;
        }
        let atom = self.atoms.borrow_mut().take(slot);
        if let Some(atom) = atom {
            // SAFETY: `rt` is live on its owning thread and `atom` owns one atom ref.
            unsafe { crate::runtime::quickjs::ffi_counters::free_atom_rt(rt, atom) };
        }
    }
}

#[expect(
    unsafe_code,
    reason = "owned_context validates the primary context via RUNTIME_STATES"
)]
pub(crate) fn registry_for_ctx(ctx: &Ctx<'_>) -> Result<Rc<HandleRegistry>> {
    let state = opaque::owned_context(ctx)
        .ok_or_else(|| Exception::throw_type(ctx, "reactive state is unavailable"))?;
    // SAFETY: `owned_context` guarantees `state` points to the live `VmOpaque` for `ctx`.
    let handles = unsafe { Rc::clone(&(*state).handles) };
    if handles.is_revoked() {
        return Err(Exception::throw_type(ctx, "runtime is closed"));
    }
    Ok(handles)
}

pub(crate) fn check_ctx_runtime(
    ctx: &Ctx<'_>,
    expected_runtime_id: u64,
) -> Result<Rc<HandleRegistry>> {
    let handles = registry_for_ctx(ctx)?;
    if handles.runtime_id() != expected_runtime_id {
        return Err(Exception::throw_type(
            ctx,
            "handle belongs to a different runtime",
        ));
    }
    Ok(handles)
}

struct RootInner {
    registry: Rc<HandleRegistry>,
    slot: u32,
}

impl Drop for RootInner {
    fn drop(&mut self) {
        self.registry.free_root_slot(self.slot);
    }
}

/// A safe, revocable persistent root for a QuickJS [`Value`].
///
/// Unlike `rquickjs::Persistent`, [`GcRoot`] validates runtime identity in release
/// builds and becomes a safe no-op to drop after VM shutdown.
#[derive(Clone)]
pub struct GcRoot(Rc<RootInner>);

impl GcRoot {
    /// Pins a live value from `ctx` until this root is dropped or the VM closes.
    #[expect(
        unsafe_code,
        reason = "duplicates a live value validated to belong to `ctx`"
    )]
    pub fn new(ctx: &Ctx<'_>, value: Value<'_>) -> Result<Self> {
        if value.ctx().as_raw() != ctx.as_raw() {
            return Err(Exception::throw_type(
                ctx,
                "value belongs to a different context",
            ));
        }
        let registry = registry_for_ctx(ctx)?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: `value` is live on `cx`, so `JS_DupValue` acquires an owned reference.
        let duped = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, value.as_raw()) };
        let slot = match registry.roots.borrow_mut().insert(duped) {
            Ok(slot) => slot,
            Err(error) => {
                // SAFETY: `duped` was just acquired on `cx` and must be released on failure.
                unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, duped) };
                return Err(error);
            }
        };
        Ok(Self(Rc::new(RootInner { registry, slot })))
    }

    /// Restores the rooted value on `ctx`, rejecting closed or foreign runtimes.
    #[expect(
        unsafe_code,
        reason = "runtime identity and non-revoked status are checked before duplicating the slot value"
    )]
    pub fn restore<'js>(&self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        let _handles = check_ctx_runtime(ctx, self.0.registry.runtime_id())?;
        let raw = *self
            .0
            .registry
            .roots
            .borrow()
            .get(self.0.slot)
            .ok_or_else(|| Exception::throw_type(ctx, "handle has been revoked"))?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: `raw` is live in this same runtime and `cx` is active on its owning thread.
        let duped = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, raw) };
        // SAFETY: `duped` is an owned JSValue bound to `ctx`.
        Ok(unsafe { Value::from_raw(ctx.clone(), duped) })
    }

    /// Compares whether two roots refer to the exact same underlying QuickJS value.
    #[expect(
        unsafe_code,
        reason = "inspects raw JSValue tags and payload bits without dereferencing"
    )]
    pub fn same_handle(&self, other: &Self) -> bool {
        if Rc::ptr_eq(&self.0, &other.0) {
            return true;
        }
        if self.0.registry.runtime_id() != other.0.registry.runtime_id() {
            return false;
        }
        let roots = self.0.registry.roots.borrow();
        let (Some(a), Some(b)) = (roots.get(self.0.slot), roots.get(other.0.slot)) else {
            return false;
        };
        // SAFETY: compares only value representation fields on two values from the same runtime.
        unsafe { raw_value_eq(*a, *b) }
    }
}

#[expect(
    unsafe_code,
    reason = "reads tag and union payload of QuickJS JSValue for pointer identity comparison"
)]
pub(crate) unsafe fn raw_value_eq(a: qjs::JSValue, b: qjs::JSValue) -> bool {
    if a.tag != b.tag {
        return false;
    }
    // SAFETY: both `JSValue`s have the same `tag`, so accessing the matching union field is sound.
    unsafe {
        if qjs::JS_VALUE_HAS_REF_COUNT(a) {
            a.u.ptr == b.u.ptr
        } else if a.tag == i64::from(qjs::JS_TAG_FLOAT64) {
            a.u.float64.to_bits() == b.u.float64.to_bits()
        } else {
            a.u.int32 == b.u.int32
        }
    }
}

mod private {
    pub trait Sealed {}
}

/// Common interface for owned ([`GcAtom`]) and call-scoped borrowed ([`BorrowedAtom`]) QuickJS
/// property atoms.
pub trait AtomKey: private::Sealed {
    /// Returns the runtime-scoped [`AtomId`] for zero-allocation map lookups.
    fn id(&self) -> AtomId;

    #[doc(hidden)]
    fn raw_for(&self, ctx: &Ctx<'_>) -> Result<qjs::JSAtom>;

    /// Converts this atom into a JavaScript string [`Value`] on `ctx`.
    fn to_js_string<'js>(&self, ctx: &Ctx<'js>) -> Result<Value<'js>>;

    /// Promotes this atom key into an owned [`GcAtom`] bound to `ctx`'s runtime.
    fn to_owned_atom(&self, ctx: &Ctx<'_>) -> Result<GcAtom>;
}

#[expect(
    unsafe_code,
    reason = "runtime identity is verified before calling `JS_AtomToString`"
)]
fn atom_to_js_string<'js>(ctx: &Ctx<'js>, raw: qjs::JSAtom) -> Result<Value<'js>> {
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: `raw` is a live atom in the same runtime as `cx`.
    let val = unsafe { qjs::JS_AtomToString(cx, raw) };
    // SAFETY: check exception tag on newly returned `JSValue`.
    if unsafe { qjs::JS_IsException(val) } {
        return Err(rquickjs::Error::Exception);
    }
    // SAFETY: `val` is an owned string value on `cx`.
    Ok(unsafe { Value::from_raw(ctx.clone(), val) })
}

/// Zero-allocation hash lookup key corresponding to a [`GcAtom`] or [`BorrowedAtom`].
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct AtomId {
    runtime_id: u64,
    raw: qjs::JSAtom,
}

type InvariantLifetime<'a> = fn(&'a ()) -> &'a ();

/// Stack-only, non-escaping borrowed QuickJS atom backed by a live call-frame reference
/// (such as `reactive::FunctionGuard`'s owned `dup_atom`).
///
/// Invariant in both `'call` and `'js`: safe callers cannot store or return a
/// [`BorrowedAtom`] outside the callback frame that created it.
#[derive(Clone, Copy)]
pub struct BorrowedAtom<'call, 'js> {
    id: AtomId,
    _brand: std::marker::PhantomData<(InvariantLifetime<'call>, InvariantLifetime<'js>)>,
}

impl<'call, 'js> BorrowedAtom<'call, 'js> {
    /// Wraps a live raw `JSAtom` belonging to `runtime_id` for the duration of `'call`.
    ///
    /// # Safety
    ///
    /// `raw` must remain a live, owned atom reference in `runtime_id` for the entire `'call` lifetime.
    #[inline]
    #[expect(
        unsafe_code,
        reason = "caller guarantees `raw` remains live for `'call` in `runtime_id`"
    )]
    pub(crate) unsafe fn from_raw(runtime_id: u64, raw: qjs::JSAtom) -> Self {
        Self {
            id: AtomId { runtime_id, raw },
            _brand: std::marker::PhantomData,
        }
    }

    /// Returns the runtime-scoped [`AtomId`] for zero-allocation map lookups.
    #[inline]
    pub fn id(&self) -> AtomId {
        self.id
    }

    #[inline]
    pub(crate) fn raw_for(&self, ctx: &Ctx<'_>) -> Result<qjs::JSAtom> {
        let _ = check_ctx_runtime(ctx, self.id.runtime_id)?;
        Ok(self.id.raw)
    }

    /// Converts this atom into a JavaScript string [`Value`] on `ctx`.
    pub fn to_js_string<'a>(&self, ctx: &Ctx<'a>) -> Result<Value<'a>> {
        let raw = self.raw_for(ctx)?;
        atom_to_js_string(ctx, raw)
    }

    /// Promotes this borrowed atom into an owned [`GcAtom`] bound to `ctx`'s runtime.
    #[expect(
        unsafe_code,
        reason = "runtime identity is verified before duplicating the live borrowed atom"
    )]
    pub fn to_owned_atom(&self, ctx: &Ctx<'_>) -> Result<GcAtom> {
        let registry = check_ctx_runtime(ctx, self.id.runtime_id)?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: `self.id.raw` is live for `'call` on this verified runtime.
        let duped = unsafe { crate::runtime::quickjs::ffi_counters::dup_atom(cx, self.id.raw) };
        GcAtom::from_owned_raw(registry, cx, duped)
    }
}

impl private::Sealed for BorrowedAtom<'_, '_> {}

impl AtomKey for BorrowedAtom<'_, '_> {
    #[inline]
    fn id(&self) -> AtomId {
        self.id
    }

    #[inline]
    fn raw_for(&self, ctx: &Ctx<'_>) -> Result<qjs::JSAtom> {
        BorrowedAtom::raw_for(self, ctx)
    }

    fn to_js_string<'js>(&self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        BorrowedAtom::to_js_string(self, ctx)
    }

    fn to_owned_atom(&self, ctx: &Ctx<'_>) -> Result<GcAtom> {
        BorrowedAtom::to_owned_atom(self, ctx)
    }
}

impl PartialEq for BorrowedAtom<'_, '_> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for BorrowedAtom<'_, '_> {}

impl Hash for BorrowedAtom<'_, '_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl Borrow<AtomId> for BorrowedAtom<'_, '_> {
    fn borrow(&self) -> &AtomId {
        &self.id
    }
}

struct AtomInner {
    registry: Rc<HandleRegistry>,
    slot: u32,
    id: AtomId,
}

impl Drop for AtomInner {
    fn drop(&mut self) {
        self.registry.free_atom_slot(self.slot);
    }
}

/// A safe, runtime-checked reference-counted QuickJS property atom.
#[derive(Clone)]
pub struct GcAtom(Rc<AtomInner>);

impl GcAtom {
    /// Interns `name` as an atom on `ctx`.
    #[expect(
        unsafe_code,
        reason = "`name` is a valid UTF-8 slice for `JS_NewAtomLen` on the live context"
    )]
    pub fn new(ctx: &Ctx<'_>, name: &str) -> Result<Self> {
        let registry = registry_for_ctx(ctx)?;
        let len = qjs::size_t::try_from(name.len()).map_err(|_| rquickjs::Error::Allocation)?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: `cx` is live and `name` points to `len` readable bytes.
        let atom = unsafe { qjs::JS_NewAtomLen(cx, name.as_ptr().cast(), len) };
        if atom == qjs::JS_ATOM_NULL {
            return Err(rquickjs::Error::Exception);
        }
        Self::from_owned_raw(registry, cx, atom)
    }

    /// Converts a JavaScript property key value on `ctx` to an interned [`GcAtom`].
    #[expect(
        unsafe_code,
        reason = "`value` is verified to belong to live `ctx` before `JS_ValueToAtom`"
    )]
    pub fn from_value(ctx: &Ctx<'_>, value: &Value<'_>) -> Result<Self> {
        if value.ctx().as_raw() != ctx.as_raw() {
            return Err(Exception::throw_type(
                ctx,
                "value belongs to a different context",
            ));
        }
        let registry = registry_for_ctx(ctx)?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: `cx` and `value` are live on the owning thread.
        let atom =
            unsafe { crate::runtime::quickjs::ffi_counters::value_to_atom(cx, value.as_raw()) };
        if atom == qjs::JS_ATOM_NULL {
            return Err(rquickjs::Error::Exception);
        }
        Self::from_owned_raw(registry, cx, atom)
    }

    #[expect(
        unsafe_code,
        reason = "takes ownership of a newly created `JSAtom` on `cx` and cleans up on allocation error"
    )]
    pub(crate) fn from_owned_raw(
        registry: Rc<HandleRegistry>,
        cx: *mut qjs::JSContext,
        atom: qjs::JSAtom,
    ) -> Result<Self> {
        let slot = match registry.atoms.borrow_mut().insert(atom) {
            Ok(slot) => slot,
            Err(error) => {
                // SAFETY: `atom` is an owned reference just acquired on `cx`.
                unsafe { crate::runtime::quickjs::ffi_counters::free_atom(cx, atom) };
                return Err(error);
            }
        };
        let id = AtomId {
            runtime_id: registry.runtime_id(),
            raw: atom,
        };
        Ok(Self(Rc::new(AtomInner { registry, slot, id })))
    }

    /// Returns the runtime-scoped [`AtomId`] for zero-allocation map lookups.
    #[inline]
    pub fn id(&self) -> AtomId {
        self.0.id
    }

    #[inline]
    pub(crate) fn raw_for(&self, ctx: &Ctx<'_>) -> Result<qjs::JSAtom> {
        let _ = check_ctx_runtime(ctx, self.0.registry.runtime_id())?;
        Ok(self.0.id.raw)
    }

    /// Converts this atom into a JavaScript string [`Value`] on `ctx`.
    pub fn to_js_string<'js>(&self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        let raw = self.raw_for(ctx)?;
        atom_to_js_string(ctx, raw)
    }

    /// Returns a cloned owned [`GcAtom`] after verifying runtime identity against `ctx`.
    pub fn to_owned_atom(&self, ctx: &Ctx<'_>) -> Result<GcAtom> {
        let _ = check_ctx_runtime(ctx, self.0.registry.runtime_id())?;
        Ok(self.clone())
    }
}

impl private::Sealed for GcAtom {}

impl AtomKey for GcAtom {
    #[inline]
    fn id(&self) -> AtomId {
        self.0.id
    }

    #[inline]
    fn raw_for(&self, ctx: &Ctx<'_>) -> Result<qjs::JSAtom> {
        GcAtom::raw_for(self, ctx)
    }

    fn to_js_string<'js>(&self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        GcAtom::to_js_string(self, ctx)
    }

    fn to_owned_atom(&self, ctx: &Ctx<'_>) -> Result<GcAtom> {
        GcAtom::to_owned_atom(self, ctx)
    }
}

impl PartialEq for GcAtom {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}

impl Eq for GcAtom {}

impl Hash for GcAtom {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.id.hash(state);
    }
}

impl Borrow<AtomId> for GcAtom {
    fn borrow(&self) -> &AtomId {
        &self.0.id
    }
}

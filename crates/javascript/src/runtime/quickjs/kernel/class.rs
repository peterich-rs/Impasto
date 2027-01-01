//! Managed QuickJS native classes with isolated state borrows and GC edge tracing.
//!
//! Each instance stores `Box<Rc<ManagedSlot<S>>>` in its QuickJS opaque slot.
//! State (`RefCell<S>`) and GC-traced child edges (`RefCell<EdgeStore>`) live in
//! separate cells: `EdgeView` and `EdgeMut` only hold micro-borrows of `edges`
//! during individual `get`/`push`/`set`/`remove` calls (never across user closures
//! or JS execution), so QuickJS's `gc_mark` hook can always trace every live edge
//! even while `state: RefCell<S>` is mutably borrowed. Any displaced/removed QuickJS
//! values are queued in `deferred_free` and released after `state` borrows drop so
//! cascading finalizers cannot observe active borrows.

use std::any::TypeId;
use std::cell::{Cell, RefCell};
use std::ffi::c_char;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{self, NonNull};
use std::rc::{Rc, Weak};

use rquickjs::function::{Rest, This};
use rquickjs::{Ctx, Error, Exception, Function, Object, Result, Value, qjs};

use super::handles::{HandleRegistry, check_ctx_runtime, registry_for_ctx};
use crate::runtime::quickjs::opaque;

/// Copy handle to a GC-traced JS value stored inside a managed class's [`EdgeStore`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct EdgeSlot(u32);

#[derive(Default)]
struct EdgeStore {
    slots: Vec<Option<qjs::JSValue>>,
    free: Vec<u32>,
}

impl EdgeStore {
    fn insert(&mut self, value: qjs::JSValue) -> Result<EdgeSlot> {
        if let Some(index) = self.free.pop() {
            self.slots[index as usize] = Some(value);
            return Ok(EdgeSlot(index));
        }
        let index = u32::try_from(self.slots.len()).map_err(|_| Error::Allocation)?;
        self.slots.push(Some(value));
        Ok(EdgeSlot(index))
    }

    fn get(&self, slot: EdgeSlot) -> Option<qjs::JSValue> {
        self.slots.get(slot.0 as usize).copied().flatten()
    }

    fn replace_slot(&mut self, slot: EdgeSlot, next: qjs::JSValue) -> Option<qjs::JSValue> {
        let entry = self.slots.get_mut(slot.0 as usize)?;
        entry.replace(next)
    }

    fn take(&mut self, slot: EdgeSlot) -> Option<qjs::JSValue> {
        let entry = self.slots.get_mut(slot.0 as usize)?;
        let prev = entry.take()?;
        self.free.push(slot.0);
        Some(prev)
    }

    fn drain_all(&mut self) -> Vec<qjs::JSValue> {
        self.free.clear();
        self.slots.drain(..).flatten().collect()
    }
}

#[derive(Clone, Copy)]
/// Read-only view into the GC-traced [`EdgeSlot`]s of a managed object.
///
/// Only borrows the underlying edge slab briefly per call so `gc_mark` can always
/// traverse live edges even while caller code runs inside a `state` borrow.
pub struct EdgeView<'a> {
    handles: &'a HandleRegistry,
    edges: &'a RefCell<EdgeStore>,
}

impl EdgeView<'_> {
    /// Restores a JS value stored in `slot` onto `ctx`.
    #[expect(
        unsafe_code,
        reason = "runtime identity is checked and `edges` owns one live ref on this runtime"
    )]
    pub fn get<'js>(&self, ctx: &Ctx<'js>, slot: EdgeSlot) -> Result<Value<'js>> {
        let _ = check_ctx_runtime(ctx, self.handles.runtime_id())?;
        let raw = self
            .edges
            .borrow()
            .get(slot)
            .ok_or_else(|| Exception::throw_type(ctx, "invalid edge slot"))?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: `raw` is traced on this same runtime; `cx` acquires an independent ref.
        let duped = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, raw) };
        // SAFETY: `duped` is an owned JSValue bound to `ctx`.
        Ok(unsafe { Value::from_raw(ctx.clone(), duped) })
    }
}

/// Mutable view into the GC-traced [`EdgeSlot`]s of a managed object.
///
/// Each operation takes a short micro-borrow of `edges` (never held across user
/// closures or GC). Displaced/removed QuickJS values are queued in `deferred_free`
/// and released after all `state` borrows drop so cascading finalizers cannot observe
/// active `RefCell` borrows.
pub struct EdgeMut<'a> {
    handles: &'a HandleRegistry,
    edges: &'a RefCell<EdgeStore>,
    deferred_free: Vec<qjs::JSValue>,
}

impl Drop for EdgeMut<'_> {
    #[expect(
        unsafe_code,
        reason = "releases deferred QuickJS values after re-verifying that the owning runtime is still live"
    )]
    fn drop(&mut self) {
        if self.deferred_free.is_empty() {
            return;
        }
        let deferred = std::mem::take(&mut self.deferred_free);
        let Some(rt) = self.handles.runtime_ptr() else {
            return;
        };
        if opaque::of_runtime(rt).is_none() {
            return;
        }
        for val in deferred {
            // SAFETY: `rt` is still registered and live on its owning thread,
            // and each deferred value owns one refcount on `rt`.
            unsafe { crate::runtime::quickjs::ffi_counters::free_value_rt(rt, val) };
        }
    }
}

impl EdgeMut<'_> {
    /// Restores a JS value stored in `slot` onto `ctx`.
    #[expect(
        unsafe_code,
        reason = "runtime identity is checked and `edges` owns one live ref on this runtime"
    )]
    pub fn get<'js>(&self, ctx: &Ctx<'js>, slot: EdgeSlot) -> Result<Value<'js>> {
        let _ = check_ctx_runtime(ctx, self.handles.runtime_id())?;
        let raw = self
            .edges
            .borrow()
            .get(slot)
            .ok_or_else(|| Exception::throw_type(ctx, "invalid edge slot"))?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: `raw` is live on this runtime.
        let duped = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, raw) };
        // SAFETY: `duped` is an owned JSValue bound to `ctx`.
        Ok(unsafe { Value::from_raw(ctx.clone(), duped) })
    }

    /// Stores a new JS value in the managed object's traced edge table.
    #[expect(
        unsafe_code,
        reason = "runtime identity is checked before duplicating `value` into the edge table"
    )]
    pub fn push(&mut self, ctx: &Ctx<'_>, value: &Value<'_>) -> Result<EdgeSlot> {
        if value.ctx().as_raw() != ctx.as_raw() {
            return Err(Exception::throw_type(
                ctx,
                "edge value belongs to a different context",
            ));
        }
        let _ = check_ctx_runtime(ctx, self.handles.runtime_id())?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: `value` is live on `cx`.
        let duped = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, value.as_raw()) };
        let inserted = self.edges.borrow_mut().insert(duped);
        match inserted {
            Ok(slot) => Ok(slot),
            Err(error) => {
                self.deferred_free.push(duped);
                Err(error)
            }
        }
    }

    /// Replaces the JS value in an existing slot, deferring release of the previous value.
    #[expect(
        unsafe_code,
        reason = "runtime identity is checked before duplicating `value` into the slot"
    )]
    pub fn set(&mut self, ctx: &Ctx<'_>, slot: EdgeSlot, value: &Value<'_>) -> Result<()> {
        if value.ctx().as_raw() != ctx.as_raw() {
            return Err(Exception::throw_type(
                ctx,
                "edge value belongs to a different context",
            ));
        }
        let _ = check_ctx_runtime(ctx, self.handles.runtime_id())?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: `value` is live on `cx`.
        let duped = unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, value.as_raw()) };
        let prev = self.edges.borrow_mut().replace_slot(slot, duped);
        if let Some(prev) = prev {
            self.deferred_free.push(prev);
        } else {
            // Invalid slot index: release unused duplicate.
            self.deferred_free.push(duped);
            return Err(Exception::throw_type(ctx, "invalid edge slot"));
        }
        Ok(())
    }

    /// Replaces `slot` if present or inserts a new edge slot if `None`.
    pub fn replace(
        &mut self,
        ctx: &Ctx<'_>,
        slot: Option<EdgeSlot>,
        value: &Value<'_>,
    ) -> Result<EdgeSlot> {
        if let Some(slot) = slot {
            self.set(ctx, slot, value)?;
            Ok(slot)
        } else {
            self.push(ctx, value)
        }
    }

    /// Removes an edge slot, deferring release of its QuickJS reference.
    pub fn remove(&mut self, ctx: &Ctx<'_>, slot: EdgeSlot) -> Result<()> {
        let _ = check_ctx_runtime(ctx, self.handles.runtime_id())?;
        if let Some(prev) = self.edges.borrow_mut().take(slot) {
            self.deferred_free.push(prev);
        }
        Ok(())
    }
}

type FinalizeHook<S> = Rc<dyn Fn(&mut S)>;

struct ManagedSlot<S: 'static> {
    handles: Rc<HandleRegistry>,
    alive: Cell<bool>,
    self_value: Cell<qjs::JSValue>,
    state: RefCell<S>,
    edges: RefCell<EdgeStore>,
    on_finalize: Option<FinalizeHook<S>>,
}

#[expect(
    unsafe_code,
    reason = "QuickJS finalizer owns the `Box<Rc<ManagedSlot<S>>>` placed in the opaque slot"
)]
unsafe extern "C" fn finalize_managed<S: 'static>(rt: *mut qjs::JSRuntime, value: qjs::JSValue) {
    // SAFETY: `finalize_managed` is only registered on this exact `JSClassID` for `ManagedSlot<S>`.
    let class_id = unsafe { qjs::JS_GetClassID(value) };
    // SAFETY: reads our own opaque pointer from `value`.
    let raw: *mut Rc<ManagedSlot<S>> = unsafe { qjs::JS_GetOpaque(value, class_id).cast() };
    if raw.is_null() {
        return;
    }
    // SAFETY: clears the opaque slot before taking ownership so re-entrant lookups return null.
    unsafe { qjs::JS_SetOpaque(value, ptr::null_mut()) };
    // SAFETY: `raw` came from `Box::into_raw` on instantiation and is freed exactly once here.
    let slot = *unsafe { Box::from_raw(raw) };
    slot.alive.set(false);
    slot.self_value.set(qjs::JS_UNDEFINED);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(hook) = &slot.on_finalize
            && let Ok(mut state) = slot.state.try_borrow_mut()
        {
            hook(&mut state);
        }
    }));
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let edges = slot.edges.borrow_mut().drain_all();
        // SAFETY: `rt` is live on its owning thread and `edges` has released its borrow.
        unsafe {
            for edge in edges {
                crate::runtime::quickjs::ffi_counters::free_value_rt(rt, edge);
            }
        }
    }));
    let _ = catch_unwind(AssertUnwindSafe(|| {
        drop(slot);
    }));
}

#[expect(
    unsafe_code,
    reason = "QuickJS GC mark callback traces live edges in `EdgeStore`"
)]
unsafe extern "C" fn mark_managed<S: 'static>(
    rt: *mut qjs::JSRuntime,
    value: qjs::JSValue,
    mark: qjs::JS_MarkFunc,
) {
    // SAFETY: `mark_managed` is only registered for `ManagedSlot<S>`.
    let class_id = unsafe { qjs::JS_GetClassID(value) };
    // SAFETY: reads the live opaque `Rc<ManagedSlot<S>>` without taking ownership.
    let raw: *const Rc<ManagedSlot<S>> = unsafe { qjs::JS_GetOpaque(value, class_id).cast() };
    if raw.is_null() {
        return;
    }
    // SAFETY: the object is alive during GC mark and `raw` points to a valid `Rc<ManagedSlot<S>>`.
    let slot = unsafe { &**raw };
    // EdgeStore is only micro-borrowed during individual EdgeView/EdgeMut operations (never across JS/GC).
    // Never silently skip live edges on borrow conflict: abort rather than allow premature collection.
    let Ok(edges) = slot.edges.try_borrow() else {
        std::process::abort();
    };
    for edge in edges.slots.iter().flatten() {
        // SAFETY: each stored edge is a live `JSValue` owned by this runtime.
        unsafe { qjs::JS_MarkValue(rt, *edge, mark) };
    }
}

/// Strong handle to a live managed QuickJS instance of state `S`.
pub struct InstanceHandle<S: 'static>(Rc<ManagedSlot<S>>);

impl<S: 'static> Clone for InstanceHandle<S> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<S: 'static> InstanceHandle<S> {
    /// Immutable borrow of `S` and read-only view of its traced [`EdgeSlot`]s.
    /// Returns a JS `TypeError` on reentrant borrow conflict or closed/dead instances.
    pub fn borrow<R>(
        &self,
        ctx: &Ctx<'_>,
        f: impl FnOnce(&S, &EdgeView<'_>) -> Result<R>,
    ) -> Result<R> {
        let _ = check_ctx_runtime(ctx, self.0.handles.runtime_id())?;
        if !self.0.alive.get() {
            return Err(Exception::throw_type(ctx, "managed object has been freed"));
        }
        let state = self
            .0
            .state
            .try_borrow()
            .map_err(|_| Exception::throw_type(ctx, "reentrant access to managed object"))?;
        let view = EdgeView {
            handles: &self.0.handles,
            edges: &self.0.edges,
        };
        f(&state, &view)
    }

    /// Mutable borrow of `S` and its traced [`EdgeSlot`]s.
    ///
    /// Displaced JS values are freed after `state` borrow drops (both on normal return and panic unwind).
    pub fn borrow_mut<R>(
        &self,
        ctx: &Ctx<'_>,
        f: impl FnOnce(&mut S, &mut EdgeMut<'_>) -> Result<R>,
    ) -> Result<R> {
        let _ = check_ctx_runtime(ctx, self.0.handles.runtime_id())?;
        if !self.0.alive.get() {
            return Err(Exception::throw_type(ctx, "managed object has been freed"));
        }
        // Declare `edge_mut` BEFORE `state` so Rust drops `state` (`RefMut<S>`) before
        // `EdgeMut::drop` frees deferred values (whose finalizers may re-enter `S`).
        let mut edge_mut = EdgeMut {
            handles: &self.0.handles,
            edges: &self.0.edges,
            deferred_free: Vec::new(),
        };
        let mut state = self
            .0
            .state
            .try_borrow_mut()
            .map_err(|_| Exception::throw_type(ctx, "reentrant access to managed object"))?;
        f(&mut state, &mut edge_mut)
    }

    /// Reads only the GC edges of this object without borrowing `S`.
    pub fn edges<R>(&self, ctx: &Ctx<'_>, f: impl FnOnce(&EdgeView<'_>) -> Result<R>) -> Result<R> {
        let _ = check_ctx_runtime(ctx, self.0.handles.runtime_id())?;
        if !self.0.alive.get() {
            return Err(Exception::throw_type(ctx, "managed object has been freed"));
        }
        let view = EdgeView {
            handles: &self.0.handles,
            edges: &self.0.edges,
        };
        f(&view)
    }

    /// Mutates only the GC edges of this object without borrowing `S`.
    pub fn edges_mut<R>(
        &self,
        ctx: &Ctx<'_>,
        f: impl FnOnce(&mut EdgeMut<'_>) -> Result<R>,
    ) -> Result<R> {
        let _ = check_ctx_runtime(ctx, self.0.handles.runtime_id())?;
        if !self.0.alive.get() {
            return Err(Exception::throw_type(ctx, "managed object has been freed"));
        }
        let mut edge_mut = EdgeMut {
            handles: &self.0.handles,
            edges: &self.0.edges,
            deferred_free: Vec::new(),
        };
        f(&mut edge_mut)
    }

    /// Duplicates the underlying QuickJS object onto `ctx`.
    #[expect(
        unsafe_code,
        reason = "`alive` guarantees `self_value` is a live `JSObject` on the checked runtime"
    )]
    pub fn value<'js>(&self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        let _ = check_ctx_runtime(ctx, self.0.handles.runtime_id())?;
        if !self.0.alive.get() {
            return Err(Exception::throw_type(ctx, "managed object has been freed"));
        }
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: `self_value` points to the live JSObject on this same runtime.
        let duped = unsafe {
            crate::runtime::quickjs::ffi_counters::dup_value(cx, self.0.self_value.get())
        };
        // SAFETY: `duped` is a newly acquired owned reference bound to `ctx`.
        Ok(unsafe { Value::from_raw(ctx.clone(), duped) })
    }

    /// Downgrades to a non-owning [`WeakInstance<S>`] (does not prevent GC).
    pub fn downgrade(&self) -> WeakInstance<S> {
        WeakInstance(Rc::downgrade(&self.0))
    }
}

/// Weak non-owning handle to a managed QuickJS object (cleared automatically on finalization).
pub struct WeakInstance<S: 'static>(Weak<ManagedSlot<S>>);

impl<S: 'static> Clone for WeakInstance<S> {
    fn clone(&self) -> Self {
        Self(Weak::clone(&self.0))
    }
}

impl<S: 'static> WeakInstance<S> {
    /// Upgrades to a live [`InstanceHandle<S>`] if the JS object has not yet been finalized.
    pub fn upgrade(&self) -> Option<InstanceHandle<S>> {
        self.0
            .upgrade()
            .filter(|slot| slot.alive.get())
            .map(InstanceHandle)
    }

    /// Identity comparison between two weak handles targeting the same slot allocation.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.0, &other.0)
    }
}

/// Runtime-bound token for a registered managed QuickJS class of state `S`.
pub struct ClassToken<S: 'static> {
    runtime_id: u64,
    class_id: qjs::JSClassID,
    on_finalize: Option<FinalizeHook<S>>,
    _marker: PhantomData<fn() -> S>,
}

impl<S: 'static> Clone for ClassToken<S> {
    fn clone(&self) -> Self {
        Self {
            runtime_id: self.runtime_id,
            class_id: self.class_id,
            on_finalize: self.on_finalize.as_ref().map(Rc::clone),
            _marker: PhantomData,
        }
    }
}

impl<S: 'static> ClassToken<S> {
    /// Looks up a previously registered [`ClassToken<S>`] on `ctx`.
    #[expect(
        unsafe_code,
        reason = "reads per-runtime registered class table from validated `VmOpaque`"
    )]
    pub fn of(ctx: &Ctx<'_>) -> Result<Self> {
        let vm = opaque::owned_context(ctx)
            .ok_or_else(|| Exception::throw_type(ctx, "reactive state is unavailable"))?;
        // SAFETY: `owned_context` validated `vm` as the live primary context state.
        let (runtime_id, entry) = unsafe {
            let entry = (*vm).classes.borrow().get(&TypeId::of::<S>()).cloned();
            ((*vm).identity, entry)
        };
        let (class_id, finalizer) =
            entry.ok_or_else(|| Exception::throw_type(ctx, "managed class is not registered"))?;
        let on_finalize = finalizer
            .and_then(|any| any.downcast::<FinalizeHook<S>>().ok())
            .map(|hook| {
                let inner: &FinalizeHook<S> = &hook;
                Rc::clone(inner)
            });
        Ok(Self {
            runtime_id,
            class_id,
            on_finalize,
            _marker: PhantomData,
        })
    }

    /// Instantiates a new QuickJS object with state `state`.
    pub fn instantiate<'js>(&self, ctx: &Ctx<'js>, state: S) -> Result<Value<'js>> {
        let (value, _) = self.instantiate_with_ref(ctx, state)?;
        Ok(value)
    }

    /// Instantiates a new QuickJS object and returns both its JS value and a non-owning [`WeakInstance<S>`].
    pub fn instantiate_with_ref<'js>(
        &self,
        ctx: &Ctx<'js>,
        state: S,
    ) -> Result<(Value<'js>, WeakInstance<S>)> {
        self.instantiate_with_edges(ctx, state, |_| Ok(()))
    }

    /// Instantiates a managed QuickJS object, allowing initial edge population before returning to JS.
    #[expect(
        unsafe_code,
        reason = "creates a QuickJS object of our registered class ID and installs its managed slot"
    )]
    pub fn instantiate_with_edges<'js>(
        &self,
        ctx: &Ctx<'js>,
        state: S,
        init_edges: impl FnOnce(&mut EdgeMut<'_>) -> Result<()>,
    ) -> Result<(Value<'js>, WeakInstance<S>)> {
        let handles = check_ctx_runtime(ctx, self.runtime_id)?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: `class_id` was registered on this runtime and `cx` is live and locked.
        let raw_obj = unsafe { qjs::JS_NewObjectClass(cx, self.class_id) };
        // SAFETY: checks exception tag on allocated JSObject.
        if unsafe { qjs::JS_IsException(raw_obj) } {
            return Err(Error::Exception);
        }
        // SAFETY: wrap immediately in `Value` so any early error return releases it cleanly.
        let value = unsafe { Value::from_raw(ctx.clone(), raw_obj) };

        let slot = Rc::new(ManagedSlot {
            handles: Rc::clone(&handles),
            alive: Cell::new(true),
            self_value: Cell::new(value.as_raw()),
            state: RefCell::new(state),
            edges: RefCell::new(EdgeStore::default()),
            on_finalize: self.on_finalize.as_ref().map(Rc::clone),
        });

        let init_res = {
            let mut edge_mut = EdgeMut {
                handles: &handles,
                edges: &slot.edges,
                deferred_free: Vec::new(),
            };
            init_edges(&mut edge_mut)
        };
        if let Err(error) = init_res {
            slot.alive.set(false);
            slot.self_value.set(qjs::JS_UNDEFINED);
            let edges = slot.edges.borrow_mut().drain_all();
            if let Some(rt) = handles.runtime_ptr()
                && opaque::of_runtime(rt).is_some()
            {
                // SAFETY: `rt` is live on its owning thread.
                unsafe {
                    for edge in edges {
                        crate::runtime::quickjs::ffi_counters::free_value_rt(rt, edge);
                    }
                }
            }
            return Err(error);
        }

        let weak = WeakInstance(Rc::downgrade(&slot));
        let boxed = Box::into_raw(Box::new(slot));
        // SAFETY: on success QuickJS owns `boxed` and will pass it once to `finalize_managed`.
        let status = unsafe { qjs::JS_SetOpaque(value.as_raw(), boxed.cast()) };
        if status < 0 {
            // SAFETY: `JS_SetOpaque` failed; regain sole ownership of `boxed`.
            let leaked = *unsafe { Box::from_raw(boxed) };
            leaked.alive.set(false);
            leaked.self_value.set(qjs::JS_UNDEFINED);
            let edges = leaked.edges.borrow_mut().drain_all();
            if let Some(rt) = handles.runtime_ptr() {
                // SAFETY: `rt` is live on its owning thread.
                unsafe {
                    for edge in edges {
                        crate::runtime::quickjs::ffi_counters::free_value_rt(rt, edge);
                    }
                }
            }
            return Err(Error::Allocation);
        }

        Ok((value, weak))
    }

    /// Returns whether `value` is a live instance of this class in the matching runtime.
    pub fn is_instance(&self, ctx: &Ctx<'_>, value: &Value<'_>) -> bool {
        self.instance(ctx, value).is_some()
    }

    /// Extracts a typed [`InstanceHandle<S>`] after validating runtime identity and class ID.
    #[expect(
        unsafe_code,
        reason = "runtime identity and exact `class_id` are verified before reading `JS_GetOpaque`"
    )]
    pub fn instance(&self, ctx: &Ctx<'_>, value: &Value<'_>) -> Option<InstanceHandle<S>> {
        if value.ctx().as_raw() != ctx.as_raw() {
            return None;
        }
        let handles = check_ctx_runtime(ctx, self.runtime_id).ok()?;
        let _ = handles;
        // SAFETY: `JS_GetOpaque` returns non-null only if `value`'s class ID equals `self.class_id`.
        let raw: *const Rc<ManagedSlot<S>> =
            unsafe { qjs::JS_GetOpaque(value.as_raw(), self.class_id).cast() };
        let non_null = NonNull::new(raw.cast_mut())?;
        // SAFETY: `non_null` points to the live `Rc<ManagedSlot<S>>` owned by `value`.
        let slot = unsafe { Rc::clone(non_null.as_ref()) };
        slot.alive.get().then_some(InstanceHandle(slot))
    }

    /// Immutably borrows the native state and edges of `value`.
    pub fn borrow<R>(
        &self,
        ctx: &Ctx<'_>,
        value: &Value<'_>,
        f: impl FnOnce(&S, &EdgeView<'_>) -> Result<R>,
    ) -> Result<R> {
        let instance = self
            .instance(ctx, value)
            .ok_or_else(|| Exception::throw_type(ctx, "unexpected object type"))?;
        instance.borrow(ctx, f)
    }

    /// Mutably borrows the native state and edges of `value`.
    pub fn borrow_mut<R>(
        &self,
        ctx: &Ctx<'_>,
        value: &Value<'_>,
        f: impl FnOnce(&mut S, &mut EdgeMut<'_>) -> Result<R>,
    ) -> Result<R> {
        let instance = self
            .instance(ctx, value)
            .ok_or_else(|| Exception::throw_type(ctx, "unexpected object type"))?;
        instance.borrow_mut(ctx, f)
    }
}

type MethodFn<S> =
    Box<dyn for<'js> Fn(&Ctx<'js>, InstanceHandle<S>, &[Value<'js>]) -> Result<Value<'js>>>;
type GetterFn<S> = Box<dyn for<'js> Fn(&Ctx<'js>, InstanceHandle<S>) -> Result<Value<'js>>>;
type SetterFn<S> = Box<dyn for<'js> Fn(&Ctx<'js>, InstanceHandle<S>, Value<'js>) -> Result<()>>;
type AccessorEntry<S> = (&'static str, Option<GetterFn<S>>, Option<SetterFn<S>>);

/// Builder for registering a managed QuickJS class with safe Rust methods, accessors, and prototype.
pub struct ClassBuilder<S: 'static> {
    name: Vec<u8>,
    methods: Vec<(&'static str, MethodFn<S>)>,
    accessors: Vec<AccessorEntry<S>>,
    on_finalize: Option<FinalizeHook<S>>,
    create_proto: bool,
}

impl<S: 'static> ClassBuilder<S> {
    /// Starts defining a JS class named `name`.
    pub fn new(name: &str) -> Self {
        let mut bytes = Vec::with_capacity(name.len() + 1);
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(0);
        Self {
            name: bytes,
            methods: Vec::new(),
            accessors: Vec::new(),
            on_finalize: None,
            create_proto: false,
        }
    }

    /// Registers a hook executed on finalization before edges are freed.
    pub fn on_finalize(mut self, hook: impl Fn(&mut S) + 'static) -> Self {
        self.on_finalize = Some(Rc::new(hook));
        self
    }

    /// Adds a prototype method to this class.
    pub fn method(
        mut self,
        name: &'static str,
        f: impl for<'js> Fn(&Ctx<'js>, InstanceHandle<S>, &[Value<'js>]) -> Result<Value<'js>> + 'static,
    ) -> Self {
        self.methods.push((name, Box::new(f)));
        self.create_proto = true;
        self
    }

    /// Adds a read-only getter property on the class prototype.
    pub fn getter(
        mut self,
        name: &'static str,
        get: impl for<'js> Fn(&Ctx<'js>, InstanceHandle<S>) -> Result<Value<'js>> + 'static,
    ) -> Self {
        self.accessors.push((name, Some(Box::new(get)), None));
        self.create_proto = true;
        self
    }

    /// Adds a getter/setter accessor property on the class prototype.
    pub fn accessor(
        mut self,
        name: &'static str,
        get: impl for<'js> Fn(&Ctx<'js>, InstanceHandle<S>) -> Result<Value<'js>> + 'static,
        set: impl for<'js> Fn(&Ctx<'js>, InstanceHandle<S>, Value<'js>) -> Result<()> + 'static,
    ) -> Self {
        self.accessors
            .push((name, Some(Box::new(get)), Some(Box::new(set))));
        self.create_proto = true;
        self
    }

    /// Registers the class on `ctx`'s QuickJS runtime and returns its [`ClassToken<S>`].
    pub fn build<'js>(self, ctx: &Ctx<'js>) -> Result<ClassToken<S>> {
        self.build_inner(ctx, false)
    }

    /// Builds the class AND returns a JS `constructor` function (`new Class(...)`) wired to its prototype.
    #[expect(
        unsafe_code,
        reason = "configures constructor bit and prototype without retaining a cycle-forming strong reference"
    )]
    pub fn build_with_constructor<'js>(
        self,
        ctx: &Ctx<'js>,
        ctor: impl for<'a> Fn(&Ctx<'a>, &[Value<'a>]) -> Result<S> + 'static,
    ) -> Result<(ClassToken<S>, Value<'js>)> {
        let token = self.build_inner(ctx, true)?;
        let tok = token.clone();
        let func = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  _this: This<Value<'js>>,
                  args: Rest<Value<'js>>|
                  -> Result<Value<'js>> {
                let state = ctor(&ctx, &args.0)?;
                tok.instantiate(&ctx, state)
            },
        )?;
        let cx = ctx.as_raw().as_ptr();
        // SAFETY: `class_id` is registered with a prototype; `JS_GetClassProto` returns an owned proto.
        unsafe {
            qjs::JS_SetConstructorBit(cx, func.as_raw(), true);
            let proto = qjs::JS_GetClassProto(cx, token.class_id);
            if !qjs::JS_IsNull(proto) && !qjs::JS_IsUndefined(proto) {
                qjs::JS_SetConstructor(cx, func.as_raw(), proto);
            }
            crate::runtime::quickjs::ffi_counters::free_value(cx, proto);
        }
        Ok((token, func.into_value()))
    }

    #[expect(
        unsafe_code,
        reason = "registers a per-runtime JSClassDef and installs its prototype on `ctx`"
    )]
    fn build_inner<'js>(self, ctx: &Ctx<'js>, force_proto: bool) -> Result<ClassToken<S>> {
        let handles = registry_for_ctx(ctx)?;
        let vm = opaque::owned_context(ctx)
            .ok_or_else(|| Exception::throw_type(ctx, "reactive state is unavailable"))?;
        let cx = ctx.as_raw().as_ptr();
        let rt = handles
            .runtime_ptr()
            .ok_or_else(|| Exception::throw_type(ctx, "runtime is closed"))?;

        let mut class_id = 0;
        // SAFETY: `rt` is live on its owning thread and `self.name` is NUL-terminated.
        unsafe {
            qjs::JS_NewClassID(rt, &mut class_id);
            let def = qjs::JSClassDef {
                class_name: self.name.as_ptr().cast::<c_char>(),
                finalizer: Some(finalize_managed::<S>),
                gc_mark: Some(mark_managed::<S>),
                call: None,
                exotic: ptr::null_mut(),
            };
            if qjs::JS_NewClass(rt, class_id, &def) < 0 {
                return Err(Error::Allocation);
            }
        }

        let token = ClassToken {
            runtime_id: handles.runtime_id(),
            class_id,
            on_finalize: self.on_finalize,
            _marker: PhantomData,
        };

        if self.create_proto || force_proto {
            let proto = Object::new(ctx.clone())?;
            for (name, method_fn) in self.methods {
                let tok = token.clone();
                let func = Function::new(
                    ctx.clone(),
                    move |ctx: Ctx<'js>,
                          this: This<Value<'js>>,
                          args: Rest<Value<'js>>|
                          -> Result<Value<'js>> {
                        let instance = tok
                            .instance(&ctx, &this.0)
                            .ok_or_else(|| Exception::throw_type(&ctx, "invalid receiver"))?;
                        method_fn(&ctx, instance, &args.0)
                    },
                )?;
                func.set_name(name)?;
                proto.set(name, func)?;
            }
            for (name, getter, setter) in self.accessors {
                let get_raw = if let Some(getter) = getter {
                    let tok = token.clone();
                    let func = Function::new(
                        ctx.clone(),
                        move |ctx: Ctx<'js>, this: This<Value<'js>>| -> Result<Value<'js>> {
                            let instance = tok
                                .instance(&ctx, &this.0)
                                .ok_or_else(|| Exception::throw_type(&ctx, "invalid receiver"))?;
                            getter(&ctx, instance)
                        },
                    )?;
                    // SAFETY: duplicates `func` so QuickJS takes an owned ref for the descriptor.
                    unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, func.as_raw()) }
                } else {
                    qjs::JS_UNDEFINED
                };
                let set_raw = if let Some(setter) = setter {
                    let tok = token.clone();
                    let func = Function::new(
                        ctx.clone(),
                        move |ctx: Ctx<'js>,
                              this: This<Value<'js>>,
                              val: Value<'js>|
                              -> Result<()> {
                            let instance = tok
                                .instance(&ctx, &this.0)
                                .ok_or_else(|| Exception::throw_type(&ctx, "invalid receiver"))?;
                            setter(&ctx, instance, val)
                        },
                    )?;
                    // SAFETY: duplicates `func` so QuickJS takes an owned ref for the descriptor.
                    unsafe { crate::runtime::quickjs::ffi_counters::dup_value(cx, func.as_raw()) }
                } else {
                    qjs::JS_UNDEFINED
                };
                let len = qjs::size_t::try_from(name.len()).map_err(|_| Error::Allocation)?;
                // SAFETY: `name` is valid UTF-8 and `cx` owns the returned atom until freed below.
                let atom = unsafe { qjs::JS_NewAtomLen(cx, name.as_ptr().cast(), len) };
                if atom == qjs::JS_ATOM_NULL {
                    // SAFETY: release previously duplicated descriptor functions on failure.
                    unsafe {
                        crate::runtime::quickjs::ffi_counters::free_value(cx, get_raw);
                        crate::runtime::quickjs::ffi_counters::free_value(cx, set_raw);
                    }
                    return Err(Error::Exception);
                }
                let flags = (qjs::JS_PROP_CONFIGURABLE | qjs::JS_PROP_ENUMERABLE) as i32;
                // SAFETY: `JS_DefinePropertyGetSet` consumes both `get_raw` and `set_raw`.
                let status = unsafe {
                    qjs::JS_DefinePropertyGetSet(cx, proto.as_raw(), atom, get_raw, set_raw, flags)
                };
                // SAFETY: release our temporary atom reference.
                unsafe { crate::runtime::quickjs::ffi_counters::free_atom(cx, atom) };
                if status < 0 {
                    return Err(Error::Exception);
                }
            }
            // SAFETY: `JS_SetClassProto` consumes one owned duplicate of `proto`.
            unsafe {
                qjs::JS_SetClassProto(
                    cx,
                    class_id,
                    crate::runtime::quickjs::ffi_counters::dup_value(cx, proto.as_raw()),
                )
            };
        }

        let boxed_hook: Option<Rc<dyn std::any::Any>> = token
            .on_finalize
            .as_ref()
            .map(|hook| Rc::new(Rc::clone(hook)) as Rc<dyn std::any::Any>);
        // SAFETY: `vm` points to the live `VmOpaque` on this context.
        unsafe {
            (*vm)
                .classes
                .borrow_mut()
                .insert(TypeId::of::<S>(), (class_id, boxed_hook));
        }
        Ok(token)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::rc::Rc;

    use rquickjs::{Object, Value};

    use super::*;
    use crate::runtime::Runtime;

    #[test]
    fn edge_mut_drop_releases_deferred_values_on_panic_inside_borrow_mut() {
        struct State {
            slot: Option<EdgeSlot>,
        }

        let mut runtime = Runtime::builder().build_unstarted().expect("build runtime");
        runtime.extension().with(|ctx| {
            let token = ClassBuilder::<State>::new("EdgePanicTest")
                .build(&ctx)
                .expect("register class");
            let obj1 = Object::new(ctx.clone()).expect("obj1").into_value();
            let obj2 = Object::new(ctx.clone()).expect("obj2").into_value();
            let slot_cell = Cell::new(None);
            let (val, weak) = token
                .instantiate_with_edges(&ctx, State { slot: None }, |edges| {
                    let s = edges.push(&ctx, &obj1)?;
                    slot_cell.set(Some(s));
                    Ok(())
                })
                .expect("instantiate");
            let inst = weak.upgrade().expect("live instance");
            inst.borrow_mut(&ctx, |state, _| {
                state.slot = slot_cell.get();
                Ok(())
            })
            .expect("set slot");

            let panicked = catch_unwind(AssertUnwindSafe(|| {
                let _: Result<()> = inst.borrow_mut(&ctx, |state, edges| {
                    edges.set(&ctx, state.slot.expect("slot"), &obj2)?;
                    panic!("simulated panic after displacing edge");
                });
            }));
            assert!(panicked.is_err());

            // Verify borrow state was cleanly released and replacement edge is live.
            inst.borrow(&ctx, |state, view| {
                let current: Value<'_> = view.get(&ctx, state.slot.expect("slot"))?;
                assert!(current.is_object());
                Ok(())
            })
            .expect("borrow after panic unwind");
            drop(val);
        });
        let _ = runtime.run_gc();
        runtime.shutdown();
    }

    #[test]
    fn finalize_managed_drains_edges_even_when_on_finalize_hook_panics() {
        struct FinalizePanicState;

        let finalized = Rc::new(Cell::new(false));
        let finalized_hook = Rc::clone(&finalized);

        let mut runtime = Runtime::builder().build_unstarted().expect("build runtime");
        runtime.extension().with(|ctx| {
            let token = ClassBuilder::<FinalizePanicState>::new("FinalizePanicTest")
                .on_finalize(move |_| {
                    finalized_hook.set(true);
                    panic!("simulated hook panic during GC finalization");
                })
                .build(&ctx)
                .expect("register class");
            let retained = Object::new(ctx.clone()).expect("retained").into_value();
            let (instance, _weak) = token
                .instantiate_with_edges(&ctx, FinalizePanicState, |edges| {
                    let _ = edges.push(&ctx, &retained)?;
                    Ok(())
                })
                .expect("instantiate");
            drop(instance);
            drop(retained);
        });
        let _ = runtime.run_gc();
        assert!(finalized.get(), "on_finalize hook must have run");
        runtime.shutdown();
    }
}

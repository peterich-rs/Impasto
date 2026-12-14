//! The reactive graph JS runs on: the generic graph of
//! [`reactive`] with QuickJS values and functions, and the JS
//! objects and natives over it.
//!
//! Reading a signal or a memo is a call of a native callable object (a few
//! nanoseconds, cheaper than calling a JS function); writing one updates the
//! signal's value, marks dependants dirty, and notifies the host once via
//! [`FlushMode`] (`Microtask` or `HostScheduled`); `flush()` / `flush(fn)`
//! drains updates and effects synchronously on demand. Only user closures run
//! in the interpreter.
//!
//! Lifetimes: a signal lives as long as its JS object (the object's GC mark
//! reports the value, so cycles through it are collected); memos and
//! effects belong to the owner they were made under and are disposed with
//! it; a memo's object keeps reading its last value after that. Nothing
//! here holds a Rust reference across a call into JS (which may re-enter)
//! or across freeing a JS value (which may finalize a signal or memo object,
//! whose finalizer updates the graph): the graph is reached through the
//! context's opaque pointer, every access is short, and values leave their
//! node before they are freed.

use std::{
    ffi::{CStr, c_int, c_void},
    ptr,
};

use ::reactive::{self as r, Equals, Kind, UNOWNED};
use rquickjs::{Ctx, Object, Value, qjs};

use super::kernel::SafeApplyBinding;
use super::{loading, opaque, resource, selector, store};

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;

pub(crate) struct Binding {
    target: JsValue,
    getter: JsValue,
    name: qjs::JSAtom,
    apply: SafeApplyBinding,
}

pub(crate) enum JsFunc {
    Script(JsValue),
    // Live effects are graph-owned roots. These references are independent
    // QuickJS roots, with no JS wrapper whose edges need a class mark hook.
    Binding(Binding),
    /// Driver memo for a `Selector` object (weak back-reference avoids cycles).
    SelectorDriver(std::rc::Weak<std::cell::RefCell<selector::SelectorData>>),
}

pub(crate) enum JsCleanup {
    /// A JS callback registered via `cleanup(fn)` or effect return.
    Script(JsValue),
    /// Zero-JS-allocation unsubscribe hook for `selector(source)`.
    SelectorUnsub {
        selector: std::rc::Weak<std::cell::RefCell<selector::SelectorData>>,
        key: selector::SelectorKey,
    },
    /// Releases a selector's active subscriptions when its owning scope is disposed.
    SelectorDispose {
        selector: std::rc::Weak<std::cell::RefCell<selector::SelectorData>>,
    },
}

impl From<JsValue> for JsFunc {
    fn from(value: JsValue) -> Self {
        Self::Script(value)
    }
}

/// The graph's host: QuickJS values, functions as computations, equality
/// functions and cleanups, reached through the context's state.
#[derive(Clone, Copy)]
pub(crate) struct JsHost(pub(crate) *mut JsContext);

/// The graph JS runs on.
pub(crate) type Graph = r::Graph<JsHost>;

/// Controls how out-of-round reactive writes schedule their flush.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FlushMode {
    /// Automatically enqueue a QuickJS microtask job via `JS_EnqueueJob`.
    #[default]
    Microtask,
    /// Leave pending work queued until the host calls `reactive::flush`.
    HostScheduled,
}

/// What the JS host keeps in the graph.
pub(crate) struct JsData {
    classes: Classes,
    pub(super) store: Option<store::StoreClasses>,
    flush_mode: FlushMode,
    /// The first exception of a round, thrown when the round ends.
    error: Option<JsValue>,
    /// The context key of error boundaries (`ErrorBoundary`): its value is
    /// the boundary's signal of the error it shows (owned).
    boundary_key: JsValue,
    /// The context key of async loading boundaries (`Loading`).
    pub(super) loading_key: JsValue,
    /// Internal sentinel thrown when a computation reads an unsettled async node.
    suspended_sentinel: JsValue,
    /// Stored rejection values for failed async memos, keyed by `(id, generation)`.
    async_errors: rustc_hash::FxHashMap<(u32, u32), JsValue>,
    /// True while re-throwing a stored async rejection so intermediate memos can forward it.
    propagating_async_error: bool,
    /// Exceptions error boundaries caught, with the boundary's signal
    /// (owned): delivered once no computation runs ([`finish`]), as a
    /// boundary shows its fallback by running again.
    caught: Vec<(JsValue, JsValue)>,
    /// How many computations run now (nested).
    running: u32,
}

/// A context value set by a provider.
pub(crate) struct JsFrame {
    key: JsValue,
    value: JsValue,
    rt: *mut qjs::JSRuntime,
}

impl Drop for JsFrame {
    #[expect(
        unsafe_code,
        reason = "frames only live in a graph that is torn down before its context"
    )]
    fn drop(&mut self) {
        // SAFETY: frames only live in a graph, which is torn down before
        // its context.
        unsafe {
            qjs::JS_FreeValueRT(self.rt, self.key);
            qjs::JS_FreeValueRT(self.rt, self.value);
        }
    }
}

#[expect(
    unsafe_code,
    reason = "the native graph host projects the installed context state"
)]
// SAFETY: the graph is reached through the context's state, and the
// generic graph and the natives here take only short borrows of it.
unsafe impl r::Host for JsHost {
    type Value = JsValue;
    type Func = JsFunc;
    type Equals = JsValue;
    type Cleanup = JsCleanup;
    type Context = JsFrame;
    type Data = JsData;

    #[inline]
    /// # Safety
    ///
    /// The caller holds exclusive access to this context’s installed graph.
    #[expect(
        unsafe_code,
        reason = "QuickJS FFI operates on values owned by the live context"
    )]
    unsafe fn graph<'a>(self) -> &'a mut Graph {
        // SAFETY: as the caller promises; a projection of the state's field.
        unsafe { &mut (*opaque::of_context(self.0)).graph }
    }

    #[inline]
    fn empty() -> JsValue {
        UNDEFINED
    }

    #[inline]
    #[expect(unsafe_code, reason = "a live value")]
    fn dup(self, v: &JsValue) -> JsValue {
        // SAFETY: a live value.
        unsafe { qjs::JS_DupValue(self.0, *v) }
    }

    #[inline]
    #[expect(unsafe_code, reason = "an owned value")]
    fn free(self, v: JsValue) {
        // SAFETY: an owned value.
        unsafe { qjs::JS_FreeValue(self.0, v) }
    }

    #[inline]
    #[expect(unsafe_code, reason = "the binding holds a live atom on this context")]
    fn dup_func(self, f: &JsFunc) -> JsFunc {
        match f {
            JsFunc::Script(script) => JsFunc::Script(self.dup(script)),
            JsFunc::Binding(binding) => JsFunc::Binding(Binding {
                target: self.dup(&binding.target),
                getter: self.dup(&binding.getter),
                // SAFETY: the binding holds a live atom on this context.
                name: unsafe { qjs::JS_DupAtom(self.0, binding.name) },
                apply: binding.apply,
            }),
            JsFunc::SelectorDriver(weak) => JsFunc::SelectorDriver(std::rc::Weak::clone(weak)),
        }
    }

    #[inline]
    #[expect(unsafe_code, reason = "the binding owns its atom reference")]
    fn free_func(self, f: JsFunc) {
        match f {
            JsFunc::Script(script) => self.free(script),
            JsFunc::Binding(binding) => {
                // SAFETY: the binding owns its atom reference on this context.
                unsafe { qjs::JS_FreeAtom(self.0, binding.name) };
                self.free(binding.target);
                self.free(binding.getter);
            }
            JsFunc::SelectorDriver(weak) => drop(weak),
        }
    }

    fn dup_equals(self, e: &JsValue) -> JsValue {
        self.dup(e)
    }

    fn free_equals(self, e: JsValue) {
        self.free(e)
    }

    #[expect(
        unsafe_code,
        reason = "the callback runs on the owning thread of the installed context"
    )]
    fn should_abort(self) -> bool {
        // SAFETY: the callback runs on the owning thread of the installed context.
        unsafe { (*opaque::of_context(self.0)).execution.should_abort() }
    }

    #[expect(
        unsafe_code,
        reason = "the graph is borrowed only before and after the call"
    )]
    fn call(self, f: &JsFunc, prev: JsValue, token: r::AsyncToken) -> r::CallOutcome<JsValue> {
        let cx = self.0;
        // Clear any previous async rejection stored for this node before re-running.
        // SAFETY: short borrow of the installed graph on `cx`.
        if let Some(old_err) = unsafe { graph(cx) }
            .data
            .async_errors
            .remove(&(token.id, token.generation))
        {
            // SAFETY: `old_err` was owned by `async_errors` on `cx`.
            unsafe { qjs::JS_FreeValue(cx, old_err) };
        }
        if self.should_abort() {
            self.free(prev);
            return r::CallOutcome::Failed;
        }
        if let JsFunc::SelectorDriver(weak) = f {
            self.free(prev);
            // SAFETY: short borrow to increment running counter before driver call.
            unsafe { graph(cx).data.running += 1 };
            let out = selector::run_driver(cx, weak);
            // SAFETY: short borrow to decrement running counter after driver call.
            unsafe { graph(cx).data.running -= 1 };
            return match out {
                Some(v) => r::CallOutcome::Value(v),
                None => r::CallOutcome::Failed,
            };
        }
        // Keep the identity across a re-entrant rerun that disposes the current owner.
        let owner = owner_handle(cx);
        let mut args = [prev];
        // SAFETY: the graph is borrowed only before and after the call.
        let result = unsafe {
            graph(cx).data.running += 1;
            let result = match f {
                JsFunc::Script(script) => {
                    qjs::JS_Call(cx, *script, UNDEFINED, 1, args.as_mut_ptr())
                }
                JsFunc::Binding(binding) => call_safe_binding(
                    cx,
                    binding.target,
                    binding.name,
                    binding.getter,
                    binding.apply,
                ),
                JsFunc::SelectorDriver(_) => unreachable!("handled above"),
            };
            graph(cx).data.running -= 1;
            qjs::JS_FreeValue(cx, prev);
            result
        };
        // SAFETY: the result belongs to the live context. An exception is pending on failure.
        unsafe {
            if qjs::JS_IsException(result) {
                let exception = qjs::JS_GetException(cx);
                let from_async =
                    std::mem::replace(&mut graph(cx).data.propagating_async_error, false);
                let sentinel = graph(cx).data.suspended_sentinel;
                if qjs::JS_IsStrictEqual(cx, exception, sentinel) {
                    qjs::JS_FreeValue(cx, exception);
                    return r::CallOutcome::Suspended;
                }
                if qjs::JS_IsUncatchableError(exception) || self.should_abort() {
                    keep_abort(cx, exception);
                } else if let Some(boundary) = boundary_of(cx, owner) {
                    catch(cx, boundary, exception);
                } else if from_async && graph(cx).is_memo_with_observers(token.id, token.generation)
                {
                    let old = graph(cx)
                        .data
                        .async_errors
                        .insert((token.id, token.generation), exception);
                    if let Some(old) = old {
                        qjs::JS_FreeValue(cx, old);
                    }
                    r::propagate_async_error(self, token.id, token.generation);
                } else {
                    keep_error(cx, exception);
                }
                return r::CallOutcome::Failed;
            }
            if self.should_abort() {
                qjs::JS_FreeValue(cx, result);
                return r::CallOutcome::Failed;
            }
            // Only Memo nodes treat returned Promises / thenables as async graph values.
            let is_memo = graph(cx).live(token.id, token.generation, u32::MAX)
                && graph(cx).kind(token.id) == Kind::Memo;
            if is_memo && qjs::JS_IsObject(result) {
                if qjs::JS_IsPromise(result) {
                    match qjs::JS_PromiseState(cx, result) {
                        qjs::JSPromiseStateEnum_JS_PROMISE_FULFILLED => {
                            let settled = qjs::JS_PromiseResult(cx, result);
                            qjs::JS_FreeValue(cx, result);
                            return r::CallOutcome::Value(settled);
                        }
                        qjs::JSPromiseStateEnum_JS_PROMISE_REJECTED => {
                            qjs::JS_PromiseMarkAsHandled(cx, result);
                            let err = qjs::JS_PromiseResult(cx, result);
                            qjs::JS_FreeValue(cx, result);
                            if let Some(boundary) = boundary_of(cx, owner) {
                                catch(cx, boundary, err);
                            } else {
                                keep_error(cx, err);
                            }
                            return r::CallOutcome::Failed;
                        }
                        _ => {
                            return attach_async_memo(cx, result, token, owner);
                        }
                    }
                }
                // Generic thenable check (skip reactive store proxies so we never track `.then`).
                if !store::is_store_proxy(cx, result) {
                    let then = r::untracked(self, || {
                        qjs::JS_GetPropertyStr(cx, result, c"then".as_ptr())
                    });
                    if qjs::JS_IsException(then) {
                        qjs::JS_FreeValue(cx, result);
                        let exception = qjs::JS_GetException(cx);
                        if qjs::JS_IsUncatchableError(exception) || self.should_abort() {
                            keep_abort(cx, exception);
                        } else if let Some(boundary) = boundary_of(cx, owner) {
                            catch(cx, boundary, exception);
                        } else {
                            keep_error(cx, exception);
                        }
                        return r::CallOutcome::Failed;
                    }
                    if qjs::JS_IsFunction(cx, then) {
                        return attach_async_thenable(cx, result, then, token, owner);
                    }
                    qjs::JS_FreeValue(cx, then);
                }
            }
            r::CallOutcome::Value(result)
        }
    }

    fn on_suspend_change(self, id: u32, generation: u32, suspended: bool) {
        loading::notify_suspend(self.0, id, generation, suspended);
    }

    #[inline]
    #[expect(unsafe_code, reason = "live values; SameValue runs no JS")]
    fn same(self, a: &JsValue, b: &JsValue) -> bool {
        // SAFETY: live values; JS_IsSameValue implements Object.is without invoking JS.
        unsafe { qjs::JS_IsSameValue(self.0, *a, *b) }
    }

    #[inline]
    #[expect(unsafe_code, reason = "a live value; truthiness runs no JS")]
    fn truthy(self, v: &JsValue) -> bool {
        // SAFETY: a live value; truthiness runs no JS.
        unsafe { qjs::JS_ToBool(self.0, *v) == 1 }
    }

    fn custom_changed(self, e: &JsValue, prev: JsValue, next: &JsValue) -> bool {
        let mut args = [prev, self.dup(next)];
        let r = call(self.0, *e, &mut args);
        self.free(args[0]);
        self.free(args[1]);
        match r {
            Ok(same) => {
                let changed = !self.truthy(&same);
                self.free(same);
                changed
            }
            // A comparison that throws counts as a change.
            Err(()) => true,
        }
    }

    fn run_cleanup(self, cleanup: JsCleanup) {
        match cleanup {
            JsCleanup::Script(f) => {
                if !self.should_abort()
                    && let Ok(r) = call(self.0, f, &mut [])
                {
                    self.free(r);
                }
                self.free(f);
            }
            JsCleanup::SelectorUnsub { selector, key } => {
                selector::run_unsub(self.0, selector, key);
            }
            JsCleanup::SelectorDispose { selector } => {
                selector::run_dispose(self.0, selector);
            }
        }
    }

    fn free_cleanup(self, cleanup: JsCleanup) {
        match cleanup {
            JsCleanup::Script(f) => self.free(f),
            JsCleanup::SelectorUnsub { .. } | JsCleanup::SelectorDispose { .. } => {}
        }
    }

    #[expect(
        unsafe_code,
        reason = "throws on the live context before transferring the exception to the graph"
    )]
    fn runaway(self) {
        // SAFETY: throws on the live context before transferring the exception to the graph.
        unsafe {
            qjs::JS_ThrowInternalError(
                self.0,
                c"potential infinite loop: an effect keeps changing what it reads".as_ptr(),
            );
        }
        take_exception(self.0);
    }

    #[expect(
        unsafe_code,
        reason = "short borrow of the installed graph on its owning thread"
    )]
    fn schedule_flush(self) {
        let cx = self.0;
        // SAFETY: short borrow of the installed graph on its owning thread.
        let mode = unsafe { graph(cx) }.data.flush_mode;
        if mode != FlushMode::Microtask || self.should_abort() {
            return;
        }
        // SAFETY: `cx` is the live primary context on its owning thread.
        if unsafe { qjs::JS_EnqueueJob(cx, Some(flush_job), 0, ptr::null_mut()) } < 0 {
            take_exception(cx);
        }
    }
}

/// # Safety
///
/// QuickJS invokes this microtask job on the live primary context.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn flush_job(cx: *mut JsContext, _argc: c_int, _argv: *mut JsValue) -> JsValue {
    r::flush(JsHost(cx));
    finish(cx, UNDEFINED)
}

/// The class ids of the graph's JS objects.
#[derive(Clone, Copy)]
struct Classes {
    signal: qjs::JSClassID,
    memo: qjs::JSClassID,
    resource: qjs::JSClassID,
    selector: qjs::JSClassID,
    loading: qjs::JSClassID,
}

/// The graph of `cx`.
///
/// # Safety
///
/// `cx` has an installed VM state, and the caller holds no
/// other reference to the graph.
#[inline]
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe fn graph<'a>(cx: *mut JsContext) -> &'a mut Graph {
    // SAFETY: as the caller promises.
    unsafe { r::Host::graph(JsHost(cx)) }
}

/// Packs a node id and its generation into an opaque pointer (never null:
/// generations start at 1).
#[cfg(target_pointer_width = "64")]
fn pack(id: u32, generation: u32) -> *mut c_void {
    ptr::without_provenance_mut(((generation as usize) << 32) | id as usize)
}

#[cfg(target_pointer_width = "64")]
fn unpack(p: *mut c_void) -> (u32, u32) {
    let v = p.addr();
    let bytes = v.to_le_bytes();
    (
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
    )
}

/// The bits of a generation an opaque pointer keeps.
#[cfg(target_pointer_width = "64")]
const GENERATION_MASK: u32 = u32::MAX;

/// 32-bit pointers (WebAssembly) hold 20 bits of id and the low 11 bits of
/// the generation, under a set top bit (never null). Stale handles are
/// still caught unless a node was reused a multiple of 2048 times.
#[cfg(target_pointer_width = "32")]
const GENERATION_MASK: u32 = 0x7ff;

#[cfg(target_pointer_width = "32")]
fn pack(id: u32, generation: u32) -> *mut c_void {
    debug_assert!(id < 1 << 20, "node ids fit in 20 bits");
    ((1 << 31) | ((generation & GENERATION_MASK) << 20) | (id & 0xf_ffff)) as usize as *mut c_void
}

#[cfg(target_pointer_width = "32")]
fn unpack(p: *mut c_void) -> (u32, u32) {
    let v = p as usize as u32;
    (v & 0xf_ffff, (v >> 20) & GENERATION_MASK)
}

/// An exception of a JS call: kept as the round's error (the first wins).
#[expect(unsafe_code, reason = "an exception is pending")]
fn take_exception(cx: *mut JsContext) {
    // SAFETY: an exception is pending.
    let exception = unsafe { qjs::JS_GetException(cx) };
    // SAFETY: the exception is a live value on this context.
    if unsafe { qjs::JS_IsUncatchableError(exception) } || should_abort(cx) {
        keep_abort(cx, exception);
    } else {
        keep_error(cx, exception);
    }
}

pub(super) fn should_abort(cx: *mut JsContext) -> bool {
    r::Host::should_abort(JsHost(cx))
}

#[expect(
    unsafe_code,
    reason = "the VM owns the exception and the execution state on this thread"
)]
fn keep_abort(cx: *mut JsContext, exception: JsValue) {
    // SAFETY: the VM owns the exception and the execution state on this thread.
    unsafe {
        let execution = &(*opaque::of_context(cx)).execution;
        execution.interrupted.set(true);
        qjs::JS_SetUncatchableError(cx, exception);
        let exception = if qjs::JS_IsUncatchableError(exception) {
            exception
        } else {
            qjs::JS_FreeValue(cx, exception);
            abort_error(cx, c"interrupted")
        };
        let previous = graph(cx).data.error.replace(exception);
        if let Some(previous) = previous {
            qjs::JS_FreeValue(cx, previous);
        }
    }
}

/// Keeps `exception` (owned) as the round's error, unless one is kept.
#[expect(unsafe_code, reason = "no other reference to the graph is live here")]
fn keep_error(cx: *mut JsContext, exception: JsValue) {
    // SAFETY: no other reference to the graph is live here.
    let g = unsafe { graph(cx) };
    if g.data.error.is_none() {
        g.data.error = Some(exception);
    } else {
        // SAFETY: ours.
        unsafe { qjs::JS_FreeValue(cx, exception) };
    }
}

/// Error boundary `boundary` (its signal, owned) caught `exception`
/// (owned): it shows it once no computation runs. The first a boundary
/// catches wins: the fallback replaces what failed after.
#[expect(unsafe_code, reason = "a short borrow; strict equality runs no JS")]
fn catch(cx: *mut JsContext, boundary: JsValue, exception: JsValue) {
    // SAFETY: a short borrow; strict equality runs no JS.
    let g = unsafe { graph(cx) };
    let known = g.data.caught.iter().any(|&(b, _)| {
        // SAFETY: this compares two live values without invoking JS.
        unsafe { qjs::JS_IsStrictEqual(cx, b, boundary) }
    });
    if known {
        // SAFETY: ours.
        unsafe {
            qjs::JS_FreeValue(cx, boundary);
            qjs::JS_FreeValue(cx, exception);
        }
    } else {
        g.data.caught.push((boundary, exception));
    }
}

/// The error boundary (its signal, owned) of what owner `owner` (from
/// [`owner_handle`]) runs, if it is still live and under one.
#[expect(unsafe_code, reason = "short borrows")]
pub(crate) fn boundary_of(cx: *mut JsContext, (owner, generation): (u32, u32)) -> Option<JsValue> {
    // SAFETY: short borrows.
    let g = unsafe { graph(cx) };
    if !g.is_live_owner(owner) || !g.live(owner, generation, u32::MAX) {
        return None;
    }
    let key = g.data.boundary_key;
    find(cx, g.context_of(owner), key)
}

/// The current owner and its generation, for [`boundary_of`] later
/// (`NONE` without one).
#[expect(unsafe_code, reason = "a short borrow")]
pub(crate) fn owner_handle(cx: *mut JsContext) -> (u32, u32) {
    // SAFETY: a short borrow.
    let g = unsafe { graph(cx) };
    let owner = g.owner();
    if g.is_live_owner(owner) {
        (owner, g.generation(owner))
    } else {
        (r::NONE, 0)
    }
}

/// Hands a pending property getter exception to the active boundary.
#[expect(unsafe_code, reason = "an exception is pending on this context")]
fn catch_pending_at(cx: *mut JsContext, boundary: JsValue) {
    // SAFETY: an exception is pending on this context.
    unsafe {
        let exception = qjs::JS_GetException(cx);
        if qjs::JS_IsUncatchableError(exception) || should_abort(cx) {
            keep_abort(cx, exception);
        } else {
            catch(cx, qjs::JS_DupValue(cx, boundary), exception);
        }
    }
}

/// Shows what error boundaries caught: each boundary's signal is set to
/// `[error]`, which runs it again (its fallback may fail in turn, for the
/// boundary above).
#[expect(unsafe_code, reason = "a short borrow")]
fn deliver_caught(cx: *mut JsContext) {
    const MAX_BOUNDARY_ROUNDS: usize = 256;
    for round in 0..=MAX_BOUNDARY_ROUNDS {
        // SAFETY: a short borrow.
        let caught = std::mem::take(&mut unsafe { graph(cx) }.data.caught);
        if caught.is_empty() {
            return;
        }
        if round == MAX_BOUNDARY_ROUNDS {
            for (boundary, error) in caught {
                // SAFETY: Both values are owned by this delivery.
                unsafe {
                    qjs::JS_FreeValue(cx, boundary);
                    qjs::JS_FreeValue(cx, error);
                }
            }
            // SAFETY: Report directly to the caller so a boundary cannot catch its own limit.
            unsafe {
                qjs::JS_ThrowInternalError(cx, c"too many reactive error boundary resets".as_ptr());
                keep_error(cx, qjs::JS_GetException(cx));
            }
            return;
        }
        r::flush_with(JsHost(cx), || {
            for (boundary, error) in caught {
                let mut items = [error];
                // SAFETY: the array takes the error.
                let wrapped = unsafe { qjs::JS_NewArrayFrom(cx, 1, items.as_mut_ptr()) };
                // SAFETY: the array constructor consumes the error even on failure.
                if unsafe { qjs::JS_IsException(wrapped) } {
                    take_exception(cx);
                } else if should_abort(cx) {
                    // SAFETY: the array is owned here and is no longer needed.
                    unsafe { qjs::JS_FreeValue(cx, wrapped) };
                } else {
                    set_signal(cx, boundary, wrapped);
                }
                // SAFETY: ours.
                unsafe { qjs::JS_FreeValue(cx, boundary) };
            }
        });
    }
}

/// Calls `f` with `args`, keeping an exception as the round's error.
/// `Err` when it threw.
#[expect(
    clippy::cast_possible_truncation,
    reason = "native reactive callbacks receive at most one argument"
)]
#[expect(
    unsafe_code,
    reason = "f and args are live values; the call may re-enter the"
)]
fn call(cx: *mut JsContext, f: JsValue, args: &mut [JsValue]) -> Result<JsValue, ()> {
    // SAFETY: `f` and `args` are live values; the call may re-enter the
    // graph, which holds no reference here.
    let r = unsafe { qjs::JS_Call(cx, f, UNDEFINED, args.len() as c_int, args.as_mut_ptr()) };
    // SAFETY: inline tag check.
    if unsafe { qjs::JS_IsException(r) } {
        take_exception(cx);
        Err(())
    } else {
        Ok(r)
    }
}

// --- The JS objects -------------------------------------------------------

/// The node a signal or memo object names, if it is still live.
///
/// # Safety
///
/// `cx` is the live primary context and `obj` is a borrowed value on it.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe fn node_of(cx: *mut JsContext, obj: JsValue, class: qjs::JSClassID) -> Option<u32> {
    // SAFETY: an object of `class` holds a packed handle.
    let p = unsafe { qjs::JS_GetOpaque(obj, class) };
    if p.is_null() {
        return None;
    }
    let (id, generation) = unpack(p);
    // SAFETY: The packed handle was read from this context and the graph borrow is short.
    unsafe { graph(cx) }
        .live(id, generation, GENERATION_MASK)
        .then_some(id)
}

/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn signal_call(
    cx: *mut JsContext,
    func: JsValue,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _flags: c_int,
) -> JsValue {
    // SAFETY: The callback runs on the context with the registered classes.
    let classes = unsafe { graph(cx) }.data.classes;
    let id =
        // SAFETY: The callable object belongs to this context and no graph borrow is held.
        unsafe { node_of(cx, func, classes.signal).or_else(|| node_of(cx, func, classes.memo)) };
    match id {
        Some(id) => {
            // If this memo is clean and holds a stored async rejection, re-throw it to the
            // reader's ErrorBoundary without re-triggering the async fetcher (unless probing).
            // SAFETY: short borrow of the installed graph on `cx`.
            let stored_err = unsafe {
                let g = graph(cx);
                let outdated = g.kind(id) == Kind::Memo && g.outdated(id);
                if !outdated && !g.is_probing_pending() {
                    let generation = g.generation(id);
                    g.data
                        .async_errors
                        .get(&(id, generation))
                        .map(|&e| qjs::JS_DupValue(cx, e))
                } else {
                    None
                }
            };
            if let Some(err) = stored_err {
                // Still track dependency so upstream writes wake the reader to recover,
                // without re-triggering the failed async fetcher.
                // SAFETY: short borrow of graph followed by throwing owned `err` on `cx`.
                unsafe {
                    let g = graph(cx);
                    g.track_node(id);
                    g.data.propagating_async_error = true;
                    return qjs::JS_Throw(cx, err);
                }
            }
            match r::read_outcome(JsHost(cx), id) {
                r::ReadOutcome::Value(value) => finish(cx, value),
                r::ReadOutcome::Suspended => {
                    // SAFETY: `suspended_sentinel` is a live graph-owned object on `cx`.
                    unsafe {
                        let sentinel = qjs::JS_DupValue(cx, graph(cx).data.suspended_sentinel);
                        qjs::JS_Throw(cx, sentinel)
                    }
                }
            }
        }
        None => UNDEFINED,
    }
}

/// Returns `value`, or throws the error a round kept.
#[expect(
    unsafe_code,
    reason = "inline checks of a live result from this context"
)]
pub(super) fn finish(cx: *mut JsContext, value: JsValue) -> JsValue {
    // SAFETY: inline checks of a live result from this context.
    if unsafe { qjs::JS_IsException(value) } {
        return value;
    }
    // SAFETY: short borrows of the installed graph.
    unsafe {
        let g = graph(cx);
        if g.in_round() {
            return value;
        }
        g.reset_runs();
        if g.data.running == 0 && !g.data.caught.is_empty() {
            deliver_caught(cx);
        }
        let error = graph(cx).data.error.take();
        if let Some(error) = error {
            qjs::JS_FreeValue(cx, value);
            return qjs::JS_Throw(cx, error);
        }
        if should_abort(cx) {
            qjs::JS_FreeValue(cx, value);
            return throw_abort(cx);
        }
        value
    }
}

#[expect(
    unsafe_code,
    reason = "the context and its execution state are live on the VM thread"
)]
fn throw_abort(cx: *mut JsContext) -> JsValue {
    // SAFETY: the context and its execution state are live on the VM thread.
    unsafe {
        let execution = &(*opaque::of_context(cx)).execution;
        execution.interrupted.set(true);
        let message = if execution.exhausted() {
            c"out of memory"
        } else {
            c"interrupted"
        };
        qjs::JS_Throw(cx, abort_error(cx, message))
    }
}

#[expect(
    unsafe_code,
    reason = "allocation and exception handling take place on this live context"
)]
fn abort_error(cx: *mut JsContext, message: &CStr) -> JsValue {
    // SAFETY: allocation and exception handling take place on this live context.
    unsafe {
        qjs::JS_ThrowInternalError(cx, message.as_ptr());
        let error = qjs::JS_GetException(cx);
        qjs::JS_SetUncatchableError(cx, error);
        error
    }
}

#[expect(unsafe_code, reason = "the native call owns the VM's live context")]
fn exhausted(cx: *mut JsContext) -> bool {
    // SAFETY: the native call owns the VM's live context.
    unsafe { (*opaque::of_context(cx)).execution.exhausted() }
}

/// # Safety
///
/// QuickJS calls this once for the object with its owning runtime.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn finalize(rt: *mut qjs::JSRuntime, obj: JsValue) {
    let Some(state) = opaque::of_runtime(rt) else {
        return;
    };
    // SAFETY: the runtime owns the live registered state. No QuickJS release
    // occurs while borrowing the graph.
    let held = unsafe {
        let g = &mut (*state).graph;
        let class = qjs::JS_GetClassID(obj);
        let pointer = qjs::JS_GetOpaque(obj, class);
        if pointer.is_null() {
            return;
        }
        let (id, generation) = unpack(pointer);
        if !g.live(id, generation, GENERATION_MASK) {
            return;
        }
        g.drop_handle(id)
    };
    if let Some(held) = held {
        release_held(held, rt);
    }
}

/// # Safety
///
/// QuickJS calls this with a live object and mark function on its owning runtime.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn gc_mark(rt: *mut qjs::JSRuntime, obj: JsValue, mark: qjs::JS_MarkFunc) {
    let Some(state) = opaque::of_runtime(rt) else {
        return;
    };
    // SAFETY: the object and the registered state belong to this GC. A live
    // memo's values are graph roots, so only trace values the handle owns.
    let (value, equals) = unsafe {
        let g = &(*state).graph;
        let pointer = qjs::JS_GetOpaque(obj, qjs::JS_GetClassID(obj));
        if pointer.is_null() {
            return;
        }
        let (id, generation) = unpack(pointer);
        if !g.live(id, generation, GENERATION_MASK) || !g.held_by_handle(id) {
            return;
        }
        (*g.value(id), g.custom_equals(id).copied())
    };
    // SAFETY: these are live values from the object being marked.
    unsafe {
        qjs::JS_MarkValue(rt, value, mark);
        if let Some(equals) = equals {
            qjs::JS_MarkValue(rt, equals, mark);
        }
    }
}

/// Allocates a callable object or returns the pending exception.
///
/// # Safety
///
/// `cx` is live and `class` is registered on its runtime.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe fn new_object(cx: *mut JsContext, class: qjs::JSClassID) -> Result<JsValue, JsValue> {
    // SAFETY: the class is registered on this live context.
    unsafe {
        let obj = qjs::JS_NewObjectClass(cx, class);
        if qjs::JS_IsException(obj) {
            Err(obj)
        } else {
            Ok(obj)
        }
    }
}

#[expect(
    unsafe_code,
    reason = "this object belongs to the installed context and has no opaque yet"
)]
fn attach(cx: *mut JsContext, obj: JsValue, id: u32) -> Result<JsValue, JsValue> {
    // SAFETY: this object belongs to the installed context and has no opaque yet.
    unsafe {
        let generation = graph(cx).generation(id);
        #[cfg(target_pointer_width = "32")]
        if id >= 1 << 20 {
            qjs::JS_FreeValue(cx, obj);
            return Err(qjs::JS_ThrowRangeError(
                cx,
                c"reactive slot limit exceeded".as_ptr(),
            ));
        }
        if qjs::JS_SetOpaque(obj, pack(id, generation)) == 0 {
            Ok(obj)
        } else {
            qjs::JS_FreeValue(cx, obj);
            Err(qjs::JS_ThrowInternalError(
                cx,
                c"reactive class initialization failed".as_ptr(),
            ))
        }
    }
}

#[expect(
    unsafe_code,
    reason = "the inputs are owned values and the signal class is registered"
)]
fn signal_object(cx: *mut JsContext, value: JsValue, equals: Equals<JsValue>) -> JsValue {
    // SAFETY: the inputs are owned values and the signal class is registered.
    unsafe {
        let class = graph(cx).data.classes.signal;
        let id = graph(cx).signal(value, equals);
        match new_object(cx, class).and_then(|obj| attach(cx, obj, id)) {
            Ok(obj) => obj,
            Err(exception) => {
                let held = graph(cx).drop_handle(id);
                if let Some(held) = held {
                    release_held(held, qjs::JS_GetRuntime(cx));
                }
                exception
            }
        }
    }
}

#[expect(
    unsafe_code,
    reason = "all values belong to this runtime and have left the graph"
)]
pub(super) fn release_held(held: r::Held<JsHost>, rt: *mut qjs::JSRuntime) {
    let r::Held {
        value,
        func,
        equals,
        context,
    } = held;
    // SAFETY: all values belong to this runtime and have left the graph.
    unsafe {
        for value in std::iter::once(value).chain(equals) {
            qjs::JS_FreeValueRT(rt, value);
        }
        if let Some(func) = func {
            match func {
                JsFunc::Script(script) => qjs::JS_FreeValueRT(rt, script),
                JsFunc::Binding(binding) => {
                    qjs::JS_FreeAtomRT(rt, binding.name);
                    qjs::JS_FreeValueRT(rt, binding.target);
                    qjs::JS_FreeValueRT(rt, binding.getter);
                }
                JsFunc::SelectorDriver(weak) => drop(weak),
            }
        }
    }
    drop(context);
}

// --- Natives --------------------------------------------------------------

#[expect(unsafe_code, reason = "QuickJS passes argc values")]
pub(crate) fn arg(argc: c_int, argv: *mut JsValue, i: usize) -> JsValue {
    if argc > 0 && i < argc as usize {
        // SAFETY: QuickJS passes `argc` values.
        unsafe { *argv.add(i) }
    } else {
        UNDEFINED
    }
}

/// `equals` of an options object.
#[expect(unsafe_code, reason = "reading an option from a live value")]
fn equals_option(cx: *mut JsContext, options: JsValue) -> Result<Equals<JsValue>, JsValue> {
    // SAFETY: reading an option from a live value.
    unsafe {
        if !qjs::JS_IsObject(options) {
            return Ok(Equals::Default);
        }
        let equals = qjs::JS_GetPropertyStr(cx, options, c"equals".as_ptr());
        if qjs::JS_IsException(equals) {
            return Err(equals);
        }
        if qjs::JS_IsFunction(cx, equals) {
            return Ok(Equals::Custom(equals));
        }
        let never = qjs::JS_IsBool(equals) && !qjs::JS_VALUE_GET_BOOL(equals);
        qjs::JS_FreeValue(cx, equals);
        Ok(if never {
            Equals::Never
        } else {
            Equals::Default
        })
    }
}

pub(crate) type Native =
    unsafe extern "C" fn(*mut JsContext, JsValue, c_int, *mut JsValue) -> JsValue;

#[expect(
    unsafe_code,
    reason = "the class is registered and the values are owned by this call"
)]
fn make_memo(
    cx: *mut JsContext,
    func: JsValue,
    value: JsValue,
    equals: Equals<JsValue>,
) -> JsValue {
    // SAFETY: the class is registered and the values are owned by this call.
    unsafe {
        let class = graph(cx).data.classes.memo;
        let obj = match new_object(cx, class) {
            Ok(obj) => obj,
            Err(exception) => {
                qjs::JS_FreeValue(cx, func);
                qjs::JS_FreeValue(cx, value);
                if let Equals::Custom(equals) = equals {
                    qjs::JS_FreeValue(cx, equals);
                }
                return exception;
            }
        };
        let g = graph(cx);
        let gone = g.owner() == r::DISPOSED;
        let id = g.computation(Kind::Memo, func.into(), value);
        g.set_equals(id, equals);
        let obj = match attach(cx, obj, id) {
            Ok(obj) => obj,
            Err(exception) => {
                r::rollback_computation(JsHost(cx), id);
                return exception;
            }
        };
        graph(cx).set_handle(id);
        if gone {
            r::dispose(JsHost(cx), id);
        }
        obj
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the low 32 bits hold the node ID"
)]
#[expect(
    unsafe_code,
    reason = "The caller supplied a live context and a borrowed value"
)]
fn owner_of(cx: *mut JsContext, handle: JsValue) -> Option<u32> {
    // SAFETY: The caller supplied a live context and a borrowed value.
    unsafe {
        if qjs::JS_IsUndefined(handle) {
            return None;
        }
        let mut bits = 0;
        if !qjs::JS_IsBigInt(handle) || qjs::JS_ToBigUint64(cx, &mut bits, handle) != 0 {
            return Some(UNOWNED);
        }
        let (id, generation) = (bits as u32, (bits >> 32) as u32);
        Some(if r::is_owner_live(JsHost(cx), id, generation) {
            id
        } else {
            UNOWNED
        })
    }
}

/// # Safety
///
/// QuickJS supplies the live context and the disposer's two bound numbers.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn dispose_root(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    let (mut id, mut generation) = (0, 0);
    // SAFETY: The disposer was created with two numeric values, each an exact u32.
    unsafe {
        qjs::JS_ToInt32(cx, &mut id, *data);
        qjs::JS_ToInt32(cx, &mut generation, *data.add(1));
    }
    let id = u32::from_ne_bytes(id.to_ne_bytes());
    let generation = u32::from_ne_bytes(generation.to_ne_bytes());
    if r::is_owner_live(JsHost(cx), id, generation) {
        dispose_owner(cx, id)
    } else {
        finish(cx, UNDEFINED)
    }
}

/// `root(fn, parent?)`: creates an owner and passes its disposer to `fn`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn root(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let parent = owner_of(cx, arg(argc, argv, 1));
    let func = arg(argc, argv, 0);
    let host = JsHost(cx);
    let run = || {
        let (id, generation) = owner_handle(cx);
        let dispose = root_disposer(cx, id, generation);
        if crate::is_exception(dispose) {
            r::dispose_owner(host, id);
            return dispose;
        }
        let result = call(cx, func, &mut [dispose]);
        // SAFETY: The disposer is owned by this call.
        unsafe { qjs::JS_FreeValue(cx, dispose) };
        result.unwrap_or(UNDEFINED)
    };
    let (_, result) = match parent {
        Some(parent) => r::with_root_under(host, parent, run),
        None => r::with_root(host, run),
    };
    finish(cx, result)
}

#[expect(
    unsafe_code,
    reason = "The live context copies both numbers into the disposer"
)]
fn root_disposer(cx: *mut JsContext, id: u32, generation: u32) -> JsValue {
    let mut data = [
        qjs::JS_NewFloat64(f64::from(id)),
        qjs::JS_NewFloat64(f64::from(generation)),
    ];
    // SAFETY: The live context copies both numbers into the disposer.
    unsafe { qjs::JS_NewCFunctionData(cx, Some(dispose_root), 0, 0, 2, data.as_mut_ptr()) }
}

#[expect(
    unsafe_code,
    reason = "The context is live and ownership of the new value passes to the caller"
)]
fn owner_token(cx: *mut JsContext, id: u32, generation: u32) -> JsValue {
    let bits = (u64::from(generation) << 32) | u64::from(id);
    // SAFETY: The context is live and ownership of the new value passes to the caller.
    unsafe { qjs::JS_NewBigUint64(cx, bits) }
}

/// `untrack(fn)`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn untrack(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    // SAFETY: QuickJS supplies a live function argument for the duration of the call.
    r::untracked(JsHost(cx), || unsafe {
        qjs::JS_Call(cx, arg(argc, argv, 0), UNDEFINED, 0, ptr::null_mut())
    })
}

/// `flush()` or `flush(fn)`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn flush(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let first = arg(argc, argv, 0);
    // SAFETY: inline tag check on a borrowed QuickJS argument.
    if argc == 0 || unsafe { qjs::JS_IsUndefined(first) } {
        r::flush(JsHost(cx));
        return finish(cx, UNDEFINED);
    }
    // SAFETY: `first` is a live borrowed argument in this callback frame.
    if !unsafe { qjs::JS_IsFunction(cx, first) } {
        // SAFETY: throwing on a live context with a static C string.
        return unsafe { qjs::JS_ThrowTypeError(cx, c"flush expects a function".as_ptr()) };
    }
    // SAFETY: The callback argument is live. Keep a reference through the flush.
    let func = unsafe { qjs::JS_DupValue(cx, first) };
    let r = r::flush_with(JsHost(cx), || call(cx, func, &mut []));
    // SAFETY: This releases the duplicate kept through the flush.
    unsafe { qjs::JS_FreeValue(cx, func) };
    finish(cx, r.unwrap_or(UNDEFINED))
}

/// `onCleanup(fn)`: runs before the owner runs again or is disposed.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn on_cleanup(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let f = arg(argc, argv, 0);
    // SAFETY: The cleanup is live on the callback stack and the graph needs a reference.
    let owned = unsafe { qjs::JS_DupValue(cx, f) };
    // SAFETY: The context owns the graph and this access runs no JS.
    if let Err(JsCleanup::Script(owned)) = unsafe { graph(cx) }.on_cleanup(JsCleanup::Script(owned))
    {
        // SAFETY: The graph returned ownership of an unregistered cleanup.
        unsafe { qjs::JS_FreeValue(cx, owned) };
    }
    // SAFETY: Returning a callback argument transfers an owned reference.
    unsafe { qjs::JS_DupValue(cx, f) }
}

/// `owner()`: a handle, or `undefined`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn owner(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    // SAFETY: the caller owns this context and the graph is borrowed only while copying the owner.
    let graph = unsafe { graph(cx) };
    let id = graph.export_owner();
    if !graph.is_live_owner(id) {
        return UNDEFINED;
    }
    let generation = graph.generation(id);
    owner_token(cx, id, generation)
}

/// `withOwner(owner, fn)`.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn with_owner_token(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let owner = owner_of(cx, arg(argc, argv, 0)).unwrap_or(UNOWNED);
    // SAFETY: Keep the borrowed function alive through the nested owner call.
    let func = unsafe { qjs::JS_DupValue(cx, arg(argc, argv, 1)) };
    let r = r::with_owner(JsHost(cx), owner, || call(cx, func, &mut []));
    // SAFETY: This releases the duplicate kept for the nested owner call.
    unsafe { qjs::JS_FreeValue(cx, func) };
    finish(cx, r.unwrap_or(UNDEFINED))
}

/// The value of `key` in the current owner's context (owned), if set.
#[expect(
    unsafe_code,
    reason = "Get an owned reference to the frame before walking the chain"
)]
pub(crate) fn lookup(cx: *mut JsContext, key: JsValue) -> Option<JsValue> {
    // SAFETY: Get an owned reference to the frame before walking the chain.
    find(cx, unsafe { graph(cx) }.context(), key)
}

/// The value of `key` in `frame` or a frame it shadows (owned), if set.
#[expect(
    unsafe_code,
    reason = "The frame owns both values and QuickJS strict comparison runs no JS"
)]
fn find(
    cx: *mut JsContext,
    mut frame: Option<std::rc::Rc<r::Frame<JsHost>>>,
    key: JsValue,
) -> Option<JsValue> {
    while let Some(f) = frame {
        // SAFETY: The frame owns both values and QuickJS strict comparison runs no JS.
        if unsafe { qjs::JS_IsStrictEqual(cx, f.data.key, key) } {
            // SAFETY: The returned value needs its own reference to the frame value.
            return Some(unsafe { qjs::JS_DupValue(cx, f.data.value) });
        }
        frame = f.parent.clone();
    }
    None
}

/// Builds the graph and registers its classes.
///
/// # Safety
///
/// `raw` is the live primary context, locked on the owner thread.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe fn new_graph(raw: *mut JsContext) -> rquickjs::Result<Graph> {
    // SAFETY: the caller owns the live context and class registration exclusively.
    unsafe {
        let rt = qjs::JS_GetRuntime(raw);
        let function_proto = qjs::JS_GetFunctionProto(raw);
        let result = (|| {
            let class =
                |name: &'static CStr, call: qjs::JSClassCall, mark: bool, proto: JsValue| {
                    let mut id: qjs::JSClassID = 0;
                    qjs::JS_NewClassID(rt, &mut id);
                    let def = qjs::JSClassDef {
                        class_name: name.as_ptr(),
                        finalizer: Some(finalize),
                        gc_mark: if mark { Some(gc_mark) } else { None },
                        call,
                        exotic: ptr::null_mut(),
                    };
                    if qjs::JS_NewClass(rt, id, &def) < 0 {
                        qjs::JS_FreeValue(raw, proto);
                        return Err(rquickjs::Error::Allocation);
                    }
                    qjs::JS_SetClassProto(raw, id, proto);
                    Ok(id)
                };
            let signal_proto = qjs::JS_NewObjectProto(raw, function_proto);
            if qjs::JS_IsException(signal_proto) {
                return Err(rquickjs::Error::Exception);
            }
            for (name, getter) in [
                (c"set", signal_set_getter as Native),
                (c"update", signal_update_getter as Native),
            ] {
                let atom = qjs::JS_NewAtom(raw, name.as_ptr());
                let get = new_function(raw, name, getter, 0);
                if atom == qjs::JS_ATOM_NULL || qjs::JS_IsException(get) {
                    qjs::JS_FreeAtom(raw, atom);
                    qjs::JS_FreeValue(raw, get);
                    qjs::JS_FreeValue(raw, signal_proto);
                    return Err(rquickjs::Error::Exception);
                }
                let result = qjs::JS_DefinePropertyGetSet(
                    raw,
                    signal_proto,
                    atom,
                    get,
                    UNDEFINED,
                    qjs::JS_PROP_CONFIGURABLE as c_int,
                );
                qjs::JS_FreeAtom(raw, atom);
                if result < 0 {
                    qjs::JS_FreeValue(raw, signal_proto);
                    return Err(rquickjs::Error::Exception);
                }
            }
            let classes = Classes {
                signal: class(c"Signal", Some(signal_call), true, signal_proto)?,
                memo: class(
                    c"Memo",
                    Some(signal_call),
                    true,
                    qjs::JS_DupValue(raw, function_proto),
                )?,
                resource: resource::register(raw)?,
                selector: selector::register(raw)?,
                loading: loading::register(raw)?,
            };
            let boundary_key = qjs::JS_NewObject(raw);
            if qjs::JS_IsException(boundary_key) {
                return Err(rquickjs::Error::Exception);
            }
            let loading_key = qjs::JS_NewObject(raw);
            if qjs::JS_IsException(loading_key) {
                qjs::JS_FreeValue(raw, boundary_key);
                return Err(rquickjs::Error::Exception);
            }
            let suspended_sentinel = qjs::JS_NewObject(raw);
            if qjs::JS_IsException(suspended_sentinel) {
                qjs::JS_FreeValue(raw, boundary_key);
                qjs::JS_FreeValue(raw, loading_key);
                return Err(rquickjs::Error::Exception);
            }
            Ok(Graph::new(JsData {
                classes,
                store: None,
                flush_mode: FlushMode::Microtask,
                error: None,
                boundary_key,
                loading_key,
                suspended_sentinel,
                async_errors: rustc_hash::FxHashMap::default(),
                propagating_async_error: false,
                caught: Vec::new(),
                running: 0,
            }))
        })();
        qjs::JS_FreeValue(raw, function_proto);
        result
    }
}

/// Frees every JS value the graph holds (the state is unregistered:
/// finalizers that run meanwhile leave the graph alone).
#[expect(unsafe_code, reason = "the graph's own value; no JS runs from here on")]
pub(crate) fn free_all(graph: &mut Graph, raw: *mut JsContext) {
    graph.free_all(JsHost(raw));
    if let Some(e) = graph.data.error.take() {
        // SAFETY: the graph's own value; no JS runs from here on.
        unsafe { qjs::JS_FreeValue(raw, e) };
    }
    for (boundary, error) in std::mem::take(&mut graph.data.caught) {
        // SAFETY: the graph's own values.
        unsafe {
            qjs::JS_FreeValue(raw, boundary);
            qjs::JS_FreeValue(raw, error);
        }
    }
    let key = std::mem::replace(&mut graph.data.boundary_key, UNDEFINED);
    let loading_key = std::mem::replace(&mut graph.data.loading_key, UNDEFINED);
    let sentinel = std::mem::replace(&mut graph.data.suspended_sentinel, UNDEFINED);
    let async_errors = std::mem::take(&mut graph.data.async_errors);
    // SAFETY: the graph's own values.
    unsafe {
        qjs::JS_FreeValue(raw, key);
        qjs::JS_FreeValue(raw, loading_key);
        qjs::JS_FreeValue(raw, sentinel);
        for (_, err) in async_errors {
            qjs::JS_FreeValue(raw, err);
        }
    }
    if let Some(store) = graph.data.store.take() {
        store.free_all(raw);
    }
}

/// A native function named `name`.
#[expect(unsafe_code, reason = "a plain C function")]
pub(crate) fn new_function(cx: *mut JsContext, name: &CStr, f: Native, length: c_int) -> JsValue {
    // SAFETY: a plain C function.
    unsafe {
        qjs::JS_NewCFunction2(
            cx,
            Some(f),
            name.as_ptr(),
            length,
            qjs::JSCFunctionEnum_JS_CFUNC_generic,
            0,
        )
    }
}

pub(super) const EXPORTS: &[(&CStr, Native, c_int)] = &[
    (c"signal", signal, 2),
    (c"computed", computed, 2),
    (c"effect", effect, 1),
    (c"root", root, 1),
    (c"owner", owner, 0),
    (c"withOwner", with_owner_token, 2),
    (c"flush", flush, 1),
    (c"untracked", untrack, 1),
    (c"cleanup", on_cleanup, 1),
    (c"resource", resource::resource, 2),
    (c"selector", selector::create_selector, 2),
    (c"store", store::create_store, 1),
    (c"reconcile", store::reconcile_fn, 2),
    (c"produce", store::produce_fn, 1),
    (c"unwrap", store::unwrap_fn, 1),
    (c"context", context, 1),
    (c"ErrorBoundary", error_boundary, 1),
    (c"Loading", loading::loading_boundary, 1),
    (c"isPending", is_pending, 1),
];

pub(super) fn api_object<'js>(cx: &Ctx<'js>) -> rquickjs::Result<Object<'js>> {
    let object = Object::new(cx.clone())?;
    for &(name, native, length) in EXPORTS {
        let value = native_value(cx, name, native, length)?;
        object.set(name.to_str().map_err(|_| rquickjs::Error::Unknown)?, value)?;
    }
    Ok(object)
}

#[expect(
    unsafe_code,
    reason = "raw is an owned value of this context or the exception sentinel"
)]
pub(super) fn native_value<'js>(
    cx: &Ctx<'js>,
    name: &CStr,
    function: Native,
    length: c_int,
) -> rquickjs::Result<Value<'js>> {
    let raw = new_function(cx.as_raw().as_ptr(), name, function, length);
    // SAFETY: raw is an owned value of this context or the exception sentinel.
    unsafe { owned_value(cx, raw) }
}

/// # Safety
///
/// `value` is an owned value from `cx` or the exception sentinel.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(super) unsafe fn owned_value<'js>(
    cx: &Ctx<'js>,
    value: JsValue,
) -> rquickjs::Result<Value<'js>> {
    // SAFETY: ownership of a live value is transferred by the caller.
    unsafe {
        if qjs::JS_IsException(value) {
            Err(rquickjs::Error::Exception)
        } else {
            Ok(Value::from_raw(cx.clone(), value))
        }
    }
}

/// `signal(value, options)`: a signal object, read by calling it.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn signal(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let equals = match equals_option(cx, arg(argc, argv, 1)) {
        Ok(equals) => equals,
        Err(exception) => return exception,
    };
    // SAFETY: duplicate the borrowed argument for the graph.
    let value = unsafe { qjs::JS_DupValue(cx, arg(argc, argv, 0)) };
    signal_object(cx, value, equals)
}

/// `signal.set` and `signal.update`: methods of a signal of their own,
/// bound to it (cached on the signal on first use). They hold the node's
/// handle, not the signal, so they keep nothing alive and write nothing
/// once the signal is gone. Read off anything but a signal (the
/// prototype), they are the unbound methods, which throw.
#[expect(
    unsafe_code,
    reason = "The getter runs on the context that registered Signal"
)]
fn bound_method(cx: *mut JsContext, this: JsValue, name: &CStr, update: bool) -> JsValue {
    // SAFETY: The getter runs on the context that registered Signal.
    let class = unsafe { graph(cx) }.data.classes.signal;
    // SAFETY: The receiver is live on this context and no other graph borrow is held.
    let Some(id) = (unsafe { node_of(cx, this, class) }) else {
        let f: Native = if update { signal_update } else { signal_set };
        return new_function(cx, name, f, 1);
    };
    // SAFETY: The slot was just validated and nothing can run in between.
    let generation = unsafe { graph(cx) }.generation(id);
    // SAFETY: plain values as the function's data; `this` is a live signal.
    unsafe {
        let mut data = [
            qjs::JS_NewFloat64(id.into()),
            qjs::JS_NewFloat64(generation.into()),
        ];
        let func = qjs::JS_NewCFunctionData(
            cx,
            Some(bound_call),
            1,
            c_int::from(update),
            2,
            data.as_mut_ptr(),
        );
        if qjs::JS_IsException(func) {
            return func;
        }
        let name_value = qjs::JS_NewStringLen(cx, name.as_ptr(), name.count_bytes() as _);
        if qjs::JS_IsException(name_value) {
            qjs::JS_FreeValue(cx, func);
            return name_value;
        }
        if qjs::JS_DefinePropertyValueStr(
            cx,
            func,
            c"name".as_ptr(),
            name_value,
            qjs::JS_PROP_CONFIGURABLE as c_int,
        ) < 0
            || qjs::JS_DefinePropertyValueStr(
                cx,
                this,
                name.as_ptr(),
                qjs::JS_DupValue(cx, func),
                qjs::JS_PROP_CONFIGURABLE as c_int,
            ) < 0
        {
            qjs::JS_FreeValue(cx, func);
            return qjs::JS_EXCEPTION;
        }
        func
    }
}

/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn signal_set_getter(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    bound_method(cx, this, c"set", false)
}

/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn signal_update_getter(
    cx: *mut JsContext,
    this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
) -> JsValue {
    bound_method(cx, this, c"update", true)
}

/// A bound `set` (`magic` 0) or `update` (1); `data` is the node's id and
/// generation.
#[expect(
    clippy::cast_possible_truncation,
    reason = "bound_method stores two exact u32 values"
)]
/// # Safety
///
/// QuickJS supplies the live context and two bound numbers identifying the signal.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn bound_call(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    let (mut id, mut generation) = (0.0, 0.0);
    // SAFETY: the two numbers `bound_method` gave.
    unsafe {
        qjs::JS_ToFloat64(cx, &mut id, *data);
        qjs::JS_ToFloat64(cx, &mut generation, *data.add(1));
    }
    let (id, generation) = (id as u32, generation as u32);
    // SAFETY: The graph is installed. The generation may refer to an old slot.
    if !unsafe { graph(cx) }.live(id, generation, u32::MAX) {
        return UNDEFINED;
    }
    if magic == 0 {
        write_value(cx, id, arg(argc, argv, 0))
    } else {
        update_value(cx, id, arg(argc, argv, 0))
    }
}

/// The signal `this` names, or a thrown `TypeError`.
#[expect(unsafe_code, reason = "Copy the class ID from the installed context")]
fn this_signal(cx: *mut JsContext, this: JsValue) -> Result<u32, JsValue> {
    // SAFETY: Copy the class ID from the installed context.
    let class = unsafe { graph(cx) }.data.classes.signal;
    // SAFETY: The receiver is live on this context and no graph borrow is held.
    match unsafe { node_of(cx, this, class) } {
        Some(id) => Ok(id),
        // SAFETY: throwing on a live context.
        None => Err(unsafe { qjs::JS_ThrowTypeError(cx, c"not a live signal".as_ptr()) }),
    }
}

/// `signal.set(value)`, unbound.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn signal_set(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    match this_signal(cx, this) {
        Ok(id) => write_value(cx, id, arg(argc, argv, 0)),
        Err(e) => e,
    }
}

/// `signal.update(fn)`, unbound.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn signal_update(
    cx: *mut JsContext,
    this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    match this_signal(cx, this) {
        Ok(id) => update_value(cx, id, arg(argc, argv, 0)),
        Err(e) => e,
    }
}

/// Sets signal `id` to `value` (borrowed).
#[expect(
    unsafe_code,
    reason = "The callback borrows value so the graph needs a separate reference"
)]
fn write_value(cx: *mut JsContext, id: u32, value: JsValue) -> JsValue {
    // SAFETY: The callback borrows value so the graph needs a separate reference.
    let value = unsafe { qjs::JS_DupValue(cx, value) };
    r::write(JsHost(cx), id, value);
    finish(cx, UNDEFINED)
}

/// Sets signal `id` to `f(current value)`.
#[expect(
    unsafe_code,
    reason = "duplicate the current value before entering the user callback"
)]
fn update_value(cx: *mut JsContext, id: u32, f: JsValue) -> JsValue {
    let generation = generation(cx, id);
    // SAFETY: duplicate the current value before entering the user callback.
    let prev = unsafe { qjs::JS_DupValue(cx, *graph(cx).value(id)) };
    let mut args = [prev];
    // SAFETY: a live value; the graph is not borrowed across the call.
    let next = unsafe { qjs::JS_Call(cx, f, UNDEFINED, 1, args.as_mut_ptr()) };
    // SAFETY: The previous value was duplicated for the updater call.
    unsafe { qjs::JS_FreeValue(cx, args[0]) };
    // SAFETY: The result belongs to the updater call.
    if unsafe { qjs::JS_IsException(next) } {
        return next;
    }
    write_if_live(cx, id, generation, next);
    finish(cx, UNDEFINED)
}

/// `computed(fn, options)`: a memo object, read by calling it.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn computed(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let options = arg(argc, argv, 1);
    let equals = match equals_option(cx, options) {
        Ok(equals) => equals,
        Err(exception) => return exception,
    };
    // SAFETY: inspects the optional options object on the live context.
    let (initial_value, has_initial) = unsafe {
        if qjs::JS_IsObject(options) {
            let atom = qjs::JS_NewAtom(cx, c"initialValue".as_ptr());
            let present = qjs::JS_HasProperty(cx, options, atom);
            if present > 0 {
                let v = qjs::JS_GetProperty(cx, options, atom);
                qjs::JS_FreeAtom(cx, atom);
                if qjs::JS_IsException(v) {
                    if let Equals::Custom(eq) = equals {
                        qjs::JS_FreeValue(cx, eq);
                    }
                    return v;
                }
                (v, true)
            } else {
                qjs::JS_FreeAtom(cx, atom);
                if present < 0 {
                    if let Equals::Custom(eq) = equals {
                        qjs::JS_FreeValue(cx, eq);
                    }
                    return qjs::JS_EXCEPTION;
                }
                (UNDEFINED, false)
            }
        } else {
            (UNDEFINED, false)
        }
    };
    // SAFETY: Duplicate the borrowed callback before storing it in the graph.
    let func = unsafe { qjs::JS_DupValue(cx, arg(argc, argv, 0)) };
    let obj = make_memo(cx, func, initial_value, equals);
    // SAFETY: Inspecting the tag preserves the exception, if any.
    if unsafe { qjs::JS_IsException(obj) } {
        obj
    } else {
        if has_initial {
            // SAFETY: short borrow of graph to mark the newly created memo as settled.
            unsafe {
                let class = graph(cx).data.classes.memo;
                if let Some(id) = node_of(cx, obj, class) {
                    graph(cx).mark_settled(id);
                }
            }
        }
        finish(cx, obj)
    }
}

/// `isPending(read)`: runs `read()` without suspending and returns whether any
/// read touches an in-flight async computation.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn is_pending(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let read_fn = arg(argc, argv, 0);
    // SAFETY: validates and duplicates the borrowed callback on `cx`.
    let dup = unsafe {
        if !qjs::JS_IsFunction(cx, read_fn) {
            return qjs::JS_ThrowTypeError(cx, c"isPending expects a function".as_ptr());
        }
        qjs::JS_DupValue(cx, read_fn)
    };
    let (res, saw_pending) = r::probe_pending(JsHost(cx), || call(cx, dup, &mut []));
    // SAFETY: releases the duplicate kept across `probe_pending`.
    unsafe { qjs::JS_FreeValue(cx, dup) };
    match res {
        Ok(val) => {
            // SAFETY: releases the discarded return value of `read_fn`.
            unsafe { qjs::JS_FreeValue(cx, val) };
            finish(
                cx,
                if saw_pending {
                    qjs::JS_TRUE
                } else {
                    qjs::JS_FALSE
                },
            )
        }
        Err(()) => finish(cx, UNDEFINED),
    }
}

#[expect(
    unsafe_code,
    reason = "attaches native settlement handlers to a pending QuickJS Promise"
)]
fn attach_async_memo(
    cx: *mut JsContext,
    promise: JsValue,
    token: r::AsyncToken,
    owner: (u32, u32),
) -> r::CallOutcome<JsValue> {
    // SAFETY: `promise` is an owned live Promise on `cx`.
    let then = unsafe {
        let then = qjs::JS_GetPropertyStr(cx, promise, c"then".as_ptr());
        if qjs::JS_IsException(then) {
            qjs::JS_FreeValue(cx, promise);
            let exc = qjs::JS_GetException(cx);
            if qjs::JS_IsUncatchableError(exc) || should_abort(cx) {
                keep_abort(cx, exc);
            } else if let Some(boundary) = boundary_of(cx, owner) {
                catch(cx, boundary, exc);
            } else {
                keep_error(cx, exc);
            }
            return r::CallOutcome::Failed;
        }
        if !qjs::JS_IsFunction(cx, then) {
            qjs::JS_FreeValue(cx, then);
            return r::CallOutcome::Value(promise);
        }
        then
    };
    attach_async_thenable(cx, promise, then, token, owner)
}

#[expect(
    unsafe_code,
    reason = "invokes then(onFulfilled, onRejected) with native CFunctionData callbacks"
)]
fn attach_async_thenable(
    cx: *mut JsContext,
    thenable: JsValue,
    then: JsValue,
    token: r::AsyncToken,
    owner: (u32, u32),
) -> r::CallOutcome<JsValue> {
    // SAFETY: `thenable` and `then` are owned live values on `cx`.
    unsafe {
        let epoch_val = qjs::JS_NewBigUint64(cx, token.epoch);
        let mut data = [
            qjs::JS_NewFloat64(f64::from(token.id)),
            qjs::JS_NewFloat64(f64::from(token.generation)),
            epoch_val,
        ];
        let mut handlers = [UNDEFINED; 2];
        let call_res = if qjs::JS_IsException(epoch_val) {
            epoch_val
        } else {
            handlers = [
                qjs::JS_NewCFunctionData(cx, Some(async_memo_settled), 1, 0, 3, data.as_mut_ptr()),
                qjs::JS_NewCFunctionData(cx, Some(async_memo_settled), 1, 1, 3, data.as_mut_ptr()),
            ];
            if handlers.iter().any(|&v| qjs::JS_IsException(v)) {
                qjs::JS_EXCEPTION
            } else {
                qjs::JS_Call(cx, then, thenable, 2, handlers.as_mut_ptr())
            }
        };
        for v in [then, thenable, epoch_val, handlers[0], handlers[1]] {
            qjs::JS_FreeValue(cx, v);
        }
        if qjs::JS_IsException(call_res) {
            let exc = qjs::JS_GetException(cx);
            if qjs::JS_IsUncatchableError(exc) || should_abort(cx) {
                keep_abort(cx, exc);
            } else if let Some(boundary) = boundary_of(cx, owner) {
                catch(cx, boundary, exc);
            } else {
                keep_error(cx, exc);
            }
            r::CallOutcome::Failed
        } else {
            qjs::JS_FreeValue(cx, call_res);
            r::CallOutcome::Pending
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "node id and generation are stored as exact u32 values"
)]
#[expect(
    unsafe_code,
    reason = "QuickJS invokes this promise reaction handler on the live context"
)]
unsafe extern "C" fn async_memo_settled(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    magic: c_int,
    bound: *mut JsValue,
) -> JsValue {
    let (mut id_f, mut gen_f, mut epoch) = (0.0, 0.0, 0u64);
    // SAFETY: `bound` contains the three numeric token values passed by `attach_async_thenable`.
    unsafe {
        qjs::JS_ToFloat64(cx, &mut id_f, *bound);
        qjs::JS_ToFloat64(cx, &mut gen_f, *bound.add(1));
        let _ = qjs::JS_ToBigUint64(cx, &mut epoch, *bound.add(2));
    }
    let token = r::AsyncToken {
        id: id_f as u32,
        generation: gen_f as u32,
        epoch,
    };
    let val = arg(argc, argv, 0);
    if magic == 0 {
        // SAFETY: duplicates the borrowed fulfillment value for the graph.
        let owned = unsafe { qjs::JS_DupValue(cx, val) };
        r::resolve_async(JsHost(cx), token, owned);
    } else {
        // SAFETY: short borrow to check token liveness and record the rejection value.
        let live = unsafe { graph(cx).is_async_token_live(token) };
        if live {
            // SAFETY: duplicates `val` into `async_errors` and frees any replaced error on `cx`.
            unsafe {
                let err = qjs::JS_DupValue(cx, val);
                if let Some(old) = graph(cx)
                    .data
                    .async_errors
                    .insert((token.id, token.generation), err)
                {
                    qjs::JS_FreeValue(cx, old);
                }
            }
            let _ = r::reject_async(JsHost(cx), token);
        }
    }
    finish(cx, UNDEFINED)
}

/// `effect(fn)`: runs `fn` after rendering, and again when what it read
/// changes.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
pub(crate) unsafe extern "C" fn effect(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let mut data = [arg(argc, argv, 0)];
    // SAFETY: the function keeps a dup of `fn`; the effect a dup of it.
    unsafe {
        let run = qjs::JS_NewCFunctionData(cx, Some(effect_run), 0, 0, 1, data.as_mut_ptr());
        if qjs::JS_IsException(run) {
            return run;
        }
        r::effect(JsHost(cx), Kind::UserEffect, run.into(), UNDEFINED);
        finish(cx, UNDEFINED)
    }
}

/// A run of an `effect(fn)`: a function `fn` returns is its cleanup, as
/// `cleanup(f)` in it would be (React's habit): it runs before the effect
/// runs again or goes away. Anything else returned (an async effect's
/// promise) is dropped.
///
/// # Safety
///
/// QuickJS supplies the live context and the effect’s one bound function.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn effect_run(
    cx: *mut JsContext,
    _this: JsValue,
    _argc: c_int,
    _argv: *mut JsValue,
    _magic: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: one data value (`effect`); the result is owned.
    unsafe {
        let r = qjs::JS_Call(cx, *data, UNDEFINED, 0, ptr::null_mut());
        if qjs::JS_IsException(r) {
            return r;
        }
        if qjs::JS_IsFunction(cx, r) {
            // The effect is the running owner.
            add_cleanup(cx, r);
        } else {
            qjs::JS_FreeValue(cx, r);
        }
    }
    UNDEFINED
}

// --- For the renderer -------------------------------------------------------

/// Makes a render effect running `func` (owned) under the current owner,
/// runs it, and returns the value of that first run (owned).
#[expect(
    unsafe_code,
    reason = "the computation may have been disposed and reused while running"
)]
pub(crate) fn render_effect(cx: *mut JsContext, func: JsValue) -> JsValue {
    let (id, generation) = run_render_effect(cx, func);
    // SAFETY: the computation may have been disposed and reused while running.
    unsafe {
        let graph = graph(cx);
        if graph.live(id, generation, u32::MAX) {
            qjs::JS_DupValue(cx, *graph.value(id))
        } else {
            UNDEFINED
        }
    }
}

#[expect(
    unsafe_code,
    reason = "the graph is installed and we end its borrow before executing JS"
)]
fn run_render_effect(cx: *mut JsContext, run: JsValue) -> (u32, u32) {
    // SAFETY: the graph is installed and we end its borrow before executing JS.
    let g = unsafe { graph(cx) };
    let gone = g.owner() == r::DISPOSED;
    let id = g.computation(Kind::Effect, run.into(), UNDEFINED);
    let generation = g.generation(id);
    if gone {
        r::dispose(JsHost(cx), id);
    } else {
        r::update_computation(JsHost(cx), id);
    }
    (id, generation)
}

#[expect(
    unsafe_code,
    reason = "bridges a live QuickJS binding callback onto checked safe wrappers"
)]
unsafe fn call_safe_binding(
    cx: *mut JsContext,
    target: JsValue,
    name: qjs::JSAtom,
    getter: JsValue,
    apply: SafeApplyBinding,
) -> JsValue {
    let Some(non_null) = ptr::NonNull::new(cx) else {
        return qjs::JS_EXCEPTION;
    };
    // SAFETY: `cx` is the live primary QuickJS context on its owning thread.
    let ctx = unsafe { Ctx::from_raw(non_null) };
    let Some(state) = opaque::owned_context(&ctx) else {
        return qjs::JS_EXCEPTION;
    };
    // SAFETY: `state` is the live `VmOpaque` validating this primary context.
    let registry = unsafe { std::rc::Rc::clone(&(*state).handles) };
    // SAFETY: `target` is a live borrowed JSValue on `cx`; `JS_DupValue` acquires an owned
    // wrapper dropped before returning to QuickJS.
    let target_val = unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(cx, target)) };
    // SAFETY: `getter` is a live borrowed JSValue on `cx`; `JS_DupValue` acquires an owned
    // wrapper dropped before returning to QuickJS.
    let getter_val = unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(cx, getter)) };
    // SAFETY: `name` is live for the duration of this binding call; `JS_DupAtom` acquires an
    // owned reference tracked inside `GcAtom`.
    let duped_atom = unsafe { qjs::JS_DupAtom(cx, name) };
    let outcome = super::kernel::GcAtom::from_owned_raw(registry, cx, duped_atom)
        .and_then(|atom| apply(&ctx, target_val, atom, getter_val));
    match outcome {
        Ok(()) => UNDEFINED,
        Err(error) => {
            // SAFETY: check whether QuickJS already has a pending exception on `cx`.
            if !unsafe { qjs::JS_HasException(cx) } {
                let message = error.to_string();
                let _ = rquickjs::Exception::throw_type(&ctx, &message);
            }
            qjs::JS_EXCEPTION
        }
    }
}

#[expect(
    unsafe_code,
    reason = "registers a safe property binding under the active reactive owner"
)]
pub(crate) fn bind_safe(
    cx: *mut JsContext,
    target: JsValue,
    name: qjs::JSAtom,
    getter: JsValue,
    apply: SafeApplyBinding,
) {
    // SAFETY: `cx` is live, `target`/`getter`/`name` belong to `cx`, and the graph owns duplicates.
    let func = unsafe {
        JsFunc::Binding(Binding {
            target: qjs::JS_DupValue(cx, target),
            getter: qjs::JS_DupValue(cx, getter),
            name: qjs::JS_DupAtom(cx, name),
            apply,
        })
    };
    r::render_binding(JsHost(cx), func);
}

/// A new signal object holding `value` (borrowed).
#[expect(unsafe_code, reason = "borrowed arguments, as signal takes them")]
pub(crate) fn new_signal(cx: *mut JsContext, value: JsValue) -> JsValue {
    let mut args = [value];
    // SAFETY: borrowed arguments, as `signal` takes them.
    unsafe { signal(cx, UNDEFINED, 1, args.as_mut_ptr()) }
}

/// The class of resource objects (`crate::resource`).
#[expect(unsafe_code, reason = "Copy the class ID from the installed context")]
pub(crate) fn resource_class(cx: *mut JsContext) -> qjs::JSClassID {
    // SAFETY: Copy the class ID from the installed context.
    unsafe { graph(cx) }.data.classes.resource
}

/// The class of selector objects (`crate::selector`).
#[expect(unsafe_code, reason = "Copy the class ID from the installed context")]
pub(super) fn selector_class(cx: *mut JsContext) -> qjs::JSClassID {
    // SAFETY: Copy the class ID from the installed context.
    unsafe { graph(cx) }.data.classes.selector
}

/// The class of `<Loading>` state objects (`crate::loading`).
#[expect(unsafe_code, reason = "Copy the class ID from the installed context")]
pub(super) fn loading_class(cx: *mut JsContext) -> qjs::JSClassID {
    // SAFETY: Copy the class ID from the installed context.
    unsafe { graph(cx) }.data.classes.loading
}

/// Looks up the nearest enclosing `<Loading>` boundary handle for node `(id, generation)`.
#[expect(unsafe_code, reason = "short borrow of the installed graph")]
pub(super) fn loading_boundary_of(cx: *mut JsContext, id: u32, generation: u32) -> Option<JsValue> {
    // SAFETY: short borrow of the installed graph.
    let g = unsafe { graph(cx) };
    if !g.live(id, generation, u32::MAX) {
        return None;
    }
    let key = g.data.loading_key;
    find(cx, g.context_of(id), key)
}

/// Routes a pending QuickJS exception to the active error boundary or round error.
#[expect(unsafe_code, reason = "an exception is pending on this live context")]
pub(super) fn route_current_exception(cx: *mut JsContext) {
    let owner = owner_handle(cx);
    // SAFETY: an exception is pending on `cx`.
    unsafe {
        let exception = qjs::JS_GetException(cx);
        if qjs::JS_IsUncatchableError(exception) || should_abort(cx) {
            keep_abort(cx, exception);
        } else if let Some(boundary) = boundary_of(cx, owner) {
            catch(cx, boundary, exception);
        } else {
            keep_error(cx, exception);
        }
    }
}

/// Whether the current graph already recorded an error or abort.
#[expect(unsafe_code, reason = "short borrow of the installed graph")]
pub(super) fn has_pending_round_error(cx: *mut JsContext) -> bool {
    // SAFETY: short borrow of the installed graph.
    unsafe { graph(cx) }.data.error.is_some() || should_abort(cx)
}

/// Registers `f` (owned) to run before the current owner runs again or is
/// disposed (freed at once with no owner).
#[expect(
    unsafe_code,
    reason = "The context owns the graph and this access runs no JS"
)]
pub(crate) fn add_cleanup(cx: *mut JsContext, f: JsValue) {
    // SAFETY: The context owns the graph and this access runs no JS.
    if let Err(JsCleanup::Script(f)) = unsafe { graph(cx) }.on_cleanup(JsCleanup::Script(f)) {
        // SAFETY: The failed registration returned ownership of the cleanup.
        unsafe { qjs::JS_FreeValue(cx, f) };
    }
}

/// Writes `value` (owned) to signal object `obj` (does nothing for a dead
/// one).
#[expect(
    unsafe_code,
    reason = "Copy the class ID and validate the borrowed signal without throwing"
)]
pub(crate) fn set_signal(cx: *mut JsContext, obj: JsValue, value: JsValue) {
    // SAFETY: Copy the class ID and validate the borrowed signal without throwing.
    let id = unsafe {
        let class = graph(cx).data.classes.signal;
        node_of(cx, obj, class)
    };
    if let Some(id) = id {
        r::write(JsHost(cx), id, value);
    } else {
        // SAFETY: This call owns the unused value.
        unsafe { qjs::JS_FreeValue(cx, value) };
    }
}

/// The number signal object `obj` holds (untracked), if it holds one.
#[expect(
    unsafe_code,
    reason = "an inline check and a conversion of a live value"
)]
pub(crate) fn peek_number(cx: *mut JsContext, obj: JsValue) -> Option<f64> {
    let v = peek(cx, obj);
    // SAFETY: an inline check and a conversion of a live value.
    unsafe {
        if !qjs::JS_IsNumber(v) {
            return None;
        }
        let mut n = 0f64;
        qjs::JS_ToFloat64(cx, &mut n, v);
        Some(n)
    }
}

/// The current value of signal object `obj` (borrowed; untracked), if live.
#[expect(unsafe_code, reason = "Copy the class ID from the installed context")]
pub(crate) fn peek(cx: *mut JsContext, obj: JsValue) -> JsValue {
    // SAFETY: Copy the class ID from the installed context.
    let class = unsafe { graph(cx) }.data.classes.signal;
    // SAFETY: The object is live and no graph borrow is held.
    match unsafe { node_of(cx, obj, class) } {
        // SAFETY: The brand and generation were validated immediately above.
        Some(id) => *unsafe { graph(cx) }.value(id),
        None => UNDEFINED,
    }
}

/// Makes a memo of `func` (owned) under the current owner and returns its
/// object.
pub(crate) fn memo(cx: *mut JsContext, func: JsValue, equals_truthy: bool) -> JsValue {
    let equals = if equals_truthy {
        Equals::Truthiness
    } else {
        Equals::Default
    };
    make_memo(cx, func, UNDEFINED, equals)
}

/// Makes an eager, active-pinned memo for UI boundaries (such as `ErrorBoundary`)
/// that must mount immediately and respond to internal boundary signals even
/// when read outside an enclosing render effect.
#[expect(
    unsafe_code,
    reason = "the class is registered and the values are owned by this call"
)]
pub(crate) fn memo_pinned(cx: *mut JsContext, func: JsValue) -> JsValue {
    // SAFETY: the class is registered and the values are owned by this call.
    unsafe {
        let class = graph(cx).data.classes.memo;
        let obj = match new_object(cx, class) {
            Ok(obj) => obj,
            Err(exception) => {
                qjs::JS_FreeValue(cx, func);
                return exception;
            }
        };
        let g = graph(cx);
        let gone = g.owner() == r::DISPOSED;
        let id = g.computation(Kind::Memo, func.into(), UNDEFINED);
        g.set_equals(id, Equals::Default);
        let obj = match attach(cx, obj, id) {
            Ok(obj) => obj,
            Err(exception) => {
                r::rollback_computation(JsHost(cx), id);
                return exception;
            }
        };
        let g = graph(cx);
        g.set_handle(id);
        g.pin_active(id);
        if gone {
            r::dispose(JsHost(cx), id);
        } else {
            r::update_computation(JsHost(cx), id);
            if exhausted(cx) {
                r::rollback_computation(JsHost(cx), id);
                qjs::JS_FreeValue(cx, obj);
                let error = graph(cx).data.error.take();
                if let Some(error) = error {
                    qjs::JS_FreeValue(cx, error);
                }
                return throw_abort(cx);
            }
        }
        obj
    }
}

/// Configures how out-of-round reactive writes schedule their flush.
#[expect(
    unsafe_code,
    reason = "short borrow of the installed graph on its owning thread"
)]
pub(crate) fn set_flush_mode(cx: *mut JsContext, mode: FlushMode) {
    // SAFETY: short borrow of the installed graph on its owning thread.
    unsafe { graph(cx) }.data.flush_mode = mode;
}

/// Drains pending memo updates and effects synchronously.
pub(crate) fn flush_now(cx: *mut JsContext) {
    r::flush(JsHost(cx));
}

/// Runs `f` with writes auto-batched, then drains pending updates and effects synchronously.
pub(crate) fn flush_with<R>(cx: *mut JsContext, f: impl FnOnce() -> R) -> R {
    r::flush_with(JsHost(cx), f)
}

/// Runs `f` with no listener (untracked).
pub(crate) fn untracked_with<R>(cx: *mut JsContext, f: impl FnOnce() -> R) -> R {
    r::untracked(JsHost(cx), f)
}

/// Runs `f` in a new root owner, under the current one (context passes
/// through it); returns the root and `f`'s result. The root is disposed
/// with [`dispose_owner`].
pub(crate) fn with_root<R>(cx: *mut JsContext, f: impl FnOnce() -> R) -> (u32, R) {
    r::with_root(JsHost(cx), f)
}

/// Runs `f` under an existing owner, without making an independent root.
pub(crate) fn with_owner<R>(cx: *mut JsContext, owner: u32, f: impl FnOnce() -> R) -> R {
    r::with_owner(JsHost(cx), owner, f)
}

/// [`with_root`] as if run under `owner`, inheriting its context.
pub(crate) fn with_root_under<R>(
    cx: *mut JsContext,
    owner: u32,
    f: impl FnOnce() -> R,
) -> (u32, R) {
    r::with_root_under(JsHost(cx), owner, f)
}

/// Disposes owner `id` (a root from [`with_root`]), untracked, surfacing any
/// cleanup or abort error immediately even inside an active reactive round.
#[expect(
    unsafe_code,
    reason = "short borrow of the installed graph on its owner thread"
)]
pub(crate) fn dispose_owner(cx: *mut JsContext, id: u32) -> JsValue {
    // SAFETY: short borrow of the installed graph on its owner thread.
    let previous = unsafe { graph(cx) }.data.error.take();
    r::dispose_owner(JsHost(cx), id);
    // SAFETY: short borrow of the installed graph on its owner thread.
    let disposal = unsafe { graph(cx) }.data.error.take();
    if let Some(previous) = previous {
        keep_error(cx, previous);
    }
    if let Some(error) = disposal {
        // SAFETY: `error` is an owned JSValue from this context; `JS_Throw` takes ownership.
        return unsafe { qjs::JS_Throw(cx, error) };
    }
    if should_abort(cx) {
        return throw_abort(cx);
    }
    finish(cx, UNDEFINED)
}

/// Sets `key` to `value` (both borrowed) in the current owner's context.
#[expect(
    unsafe_code,
    reason = "Duplicate the key and value while both borrowed values are live"
)]
pub(crate) fn provide(cx: *mut JsContext, key: JsValue, value: JsValue) {
    // SAFETY: Duplicate the key and value while both borrowed values are live.
    let frame = unsafe {
        JsFrame {
            key: qjs::JS_DupValue(cx, key),
            value: qjs::JS_DupValue(cx, value),
            rt: qjs::JS_GetRuntime(cx),
        }
    };
    // SAFETY: Drop the replaced frame after ending the graph borrow.
    let replaced = unsafe { graph(cx) }.provide(frame);
    drop(replaced);
}

/// Throws the error the last round kept, if any (natives that ran JS
/// through the graph end with this).
pub(crate) fn finish_value(cx: *mut JsContext, value: JsValue) -> JsValue {
    finish(cx, value)
}

#[expect(unsafe_code, reason = "the slot exists in this installed context")]
fn generation(cx: *mut JsContext, id: u32) -> u32 {
    // SAFETY: the slot exists in this installed context.
    unsafe { graph(cx) }.generation(id)
}

#[expect(
    unsafe_code,
    reason = "the slot may have disappeared while user code ran"
)]
fn write_if_live(cx: *mut JsContext, id: u32, generation: u32, value: JsValue) {
    // SAFETY: the slot may have disappeared while user code ran.
    if unsafe { graph(cx) }.live(id, generation, u32::MAX) {
        r::write(JsHost(cx), id, value);
    } else {
        // SAFETY: the updater returned this owned value.
        unsafe { qjs::JS_FreeValue(cx, value) };
    }
}

/// Creates a callable context with its own key and a bound Provider.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn context(
    cx: *mut JsContext,
    _this: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    // SAFETY: native arguments are borrowed for the duration of the call.
    unsafe {
        let key = qjs::JS_NewObject(cx);
        if qjs::JS_IsException(key) {
            return key;
        }
        let accessor = qjs::JS_NewCFunctionData(
            cx,
            Some(context_read),
            0,
            0,
            2,
            [key, arg(argc, argv, 0)].as_mut_ptr(),
        );
        if qjs::JS_IsException(accessor) {
            qjs::JS_FreeValue(cx, key);
            return accessor;
        }
        let provider = qjs::JS_NewCFunctionData(cx, Some(provider), 1, 0, 1, [key].as_mut_ptr());
        qjs::JS_FreeValue(cx, key);
        if qjs::JS_IsException(provider) {
            qjs::JS_FreeValue(cx, accessor);
            return provider;
        }
        if qjs::JS_SetPropertyStr(cx, accessor, c"Provider".as_ptr(), provider) < 0 {
            qjs::JS_FreeValue(cx, accessor);
            return qjs::JS_EXCEPTION;
        }
        accessor
    }
}

/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn context_read(
    cx: *mut JsContext,
    _: JsValue,
    _: c_int,
    _: *mut JsValue,
    _: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: the function has two bound values, the key and the default.
    unsafe { lookup(cx, *data).unwrap_or_else(|| qjs::JS_DupValue(cx, *data.add(1))) }
}

/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn provider(
    cx: *mut JsContext,
    _: JsValue,
    argc: c_int,
    argv: *mut JsValue,
    _: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: binding the provider key and the borrowed props.
    unsafe {
        let func = qjs::JS_NewCFunctionData(
            cx,
            Some(provider_run),
            0,
            0,
            2,
            [*data, arg(argc, argv, 0)].as_mut_ptr(),
        );
        if qjs::JS_IsException(func) {
            return func;
        }
        let value = render_effect(cx, func);
        finish(cx, value)
    }
}

/// # Safety
///
/// QuickJS supplies the live context and the values bound by the provider.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn provider_run(
    cx: *mut JsContext,
    _: JsValue,
    _: c_int,
    _: *mut JsValue,
    _: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: the function has two bound values, the key and props.
    unsafe {
        let (key, props) = (*data, *data.add(1));
        let value = qjs::JS_GetPropertyStr(cx, props, c"value".as_ptr());
        if qjs::JS_IsException(value) {
            return value;
        }
        provide(cx, key, value);
        qjs::JS_FreeValue(cx, value);
        read_children(cx, props)
    }
}

/// Returns a memo showing the boundary's children or fallback.
///
/// # Safety
///
/// QuickJS supplies the live context and its borrowed callback arguments.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn error_boundary(
    cx: *mut JsContext,
    _: JsValue,
    argc: c_int,
    argv: *mut JsValue,
) -> JsValue {
    let failed = new_signal(cx, UNDEFINED);
    // SAFETY: function data keeps its own references to the signal and props.
    unsafe {
        if qjs::JS_IsException(failed) {
            return failed;
        }
        let run = qjs::JS_NewCFunctionData(
            cx,
            Some(boundary_run),
            0,
            0,
            2,
            [failed, arg(argc, argv, 0)].as_mut_ptr(),
        );
        qjs::JS_FreeValue(cx, failed);
        if qjs::JS_IsException(run) {
            return run;
        }
        let value = memo_pinned(cx, run);
        finish(cx, value)
    }
}

/// # Safety
///
/// QuickJS supplies the live context and the values bound by the boundary.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn boundary_run(
    cx: *mut JsContext,
    _: JsValue,
    _: c_int,
    _: *mut JsValue,
    _: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: the function has two bound values, the failure signal and props.
    unsafe {
        let (failed, props) = (*data, *data.add(1));
        let state = qjs::JS_Call(cx, failed, UNDEFINED, 0, ptr::null_mut());
        if qjs::JS_IsException(state) {
            return state;
        }
        if qjs::JS_IsUndefined(state) {
            let render = qjs::JS_NewCFunctionData(
                cx,
                Some(boundary_children),
                0,
                0,
                2,
                [failed, props].as_mut_ptr(),
            );
            if qjs::JS_IsException(render) {
                return render;
            }
            let child = memo(cx, render, false);
            if qjs::JS_IsException(child) {
                return child;
            }
            let value = qjs::JS_Call(cx, child, UNDEFINED, 0, ptr::null_mut());
            qjs::JS_FreeValue(cx, child);
            return value;
        }
        let error = qjs::JS_GetPropertyUint32(cx, state, 0);
        qjs::JS_FreeValue(cx, state);
        if qjs::JS_IsException(error) {
            return error;
        }
        let fallback = qjs::JS_GetPropertyStr(cx, props, c"fallback".as_ptr());
        if !qjs::JS_IsFunction(cx, fallback) {
            qjs::JS_FreeValue(cx, error);
            return fallback;
        }
        let reset =
            qjs::JS_NewCFunctionData(cx, Some(boundary_reset), 0, 0, 1, [failed].as_mut_ptr());
        let result = if qjs::JS_IsException(reset) {
            reset
        } else {
            qjs::JS_Call(cx, fallback, UNDEFINED, 2, [error, reset].as_mut_ptr())
        };
        for value in [reset, fallback, error] {
            qjs::JS_FreeValue(cx, value);
        }
        result
    }
}

/// # Safety
///
/// QuickJS supplies the live context and the values bound by the boundary.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn boundary_children(
    cx: *mut JsContext,
    _: JsValue,
    _: c_int,
    _: *mut JsValue,
    _: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: the function has two bound values, the failure signal and props.
    unsafe {
        let (failed, props) = (*data, *data.add(1));
        let key = graph(cx).data.boundary_key;
        provide(cx, key, failed);
        let result = read_children(cx, props);
        if qjs::JS_IsException(result) {
            catch_pending_at(cx, failed);
            UNDEFINED
        } else {
            result
        }
    }
}

/// # Safety
///
/// QuickJS supplies the live context and the values bound by the boundary.
#[expect(
    unsafe_code,
    reason = "QuickJS FFI operates on values owned by the live context"
)]
unsafe extern "C" fn boundary_reset(
    cx: *mut JsContext,
    _: JsValue,
    _: c_int,
    _: *mut JsValue,
    _: c_int,
    data: *mut JsValue,
) -> JsValue {
    // SAFETY: the function has one bound value, the failure signal.
    set_signal(cx, unsafe { *data }, UNDEFINED);
    finish(cx, UNDEFINED)
}

#[expect(unsafe_code, reason = "props is live and the property result is owned")]
pub(super) fn read_children(cx: *mut JsContext, props: JsValue) -> JsValue {
    // SAFETY: props is live and the property result is owned.
    unsafe {
        let children = qjs::JS_GetPropertyStr(cx, props, c"children".as_ptr());
        if !qjs::JS_IsFunction(cx, children) {
            return children;
        }
        let value = qjs::JS_Call(cx, children, UNDEFINED, 0, ptr::null_mut());
        qjs::JS_FreeValue(cx, children);
        value
    }
}

#[expect(
    unsafe_code,
    reason = "obj remains owned by the constructor while the effect runs"
)]
pub(super) fn start_resource(cx: *mut JsContext, run: JsValue, obj: JsValue) -> JsValue {
    let (id, generation) = run_render_effect(cx, run);
    // SAFETY: obj remains owned by the constructor while the effect runs.
    unsafe {
        let result = if exhausted(cx) {
            throw_abort(cx)
        } else {
            finish(cx, qjs::JS_DupValue(cx, obj))
        };
        if qjs::JS_IsException(result) && graph(cx).live(id, generation, u32::MAX) {
            r::rollback_computation(JsHost(cx), id);
        }
        if !qjs::JS_IsException(result) {
            qjs::JS_FreeValue(cx, obj);
        }
        result
    }
}

#[expect(
    unsafe_code,
    reason = "a failed brand check leaves an exception pending; value is owned"
)]
pub(super) fn write_signal(
    cx: *mut JsContext,
    obj: JsValue,
    value: JsValue,
) -> rquickjs::Result<()> {
    if let Ok(id) = this_signal(cx, obj) {
        r::write(JsHost(cx), id, value);
        Ok(())
    } else {
        // SAFETY: a failed brand check leaves an exception pending; value is owned.
        unsafe { qjs::JS_FreeValue(cx, value) };
        Err(rquickjs::Error::Exception)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Runtime;

    #[test]
    #[expect(
        unsafe_code,
        reason = "sets up a reused graph slot on the live test VM"
    )]
    fn owner_token_and_disposer_preserve_high_generation_bits() -> rquickjs::Result<()> {
        let runtime = Runtime::builder()
            .build_unstarted()
            .map_err(|_| rquickjs::Error::Unknown)?;
        runtime.extension().with(|ctx| {
            let host = JsHost(ctx.as_raw().as_ptr());
            for _ in 0..(1 << 21) {
                // SAFETY: This VM is active and the graph borrow ends before disposal.
                let root = unsafe { graph(host.0) }.root();
                r::dispose_owner(host, root);
            }
            ctx.globals().set("R", api_object(&ctx)?)?;
            let result: bool = ctx.eval(
                r#"
                let token, dispose, cleaned = false;
                R.root(stop => {
                    token = R.owner();
                    dispose = stop;
                    R.cleanup(() => { cleaned = true; });
                });
                const restored = R.withOwner(token, () => R.owner());
                dispose();
                const dead = R.withOwner(token, () => R.owner());
                token >> 32n >= 2n ** 21n && token === restored && cleaned && dead === undefined;
            "#,
            )?;
            assert!(result);
            Ok(())
        })
    }
}

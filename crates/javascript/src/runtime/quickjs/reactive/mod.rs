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

use crate::reactive::{self as r, Equals, Kind, UNOWNED};
use rquickjs::{Ctx, Object, Value, qjs};

use super::kernel::{SafeApplyBinding, SafeApplyBorrowedBinding};
use super::{loading, opaque, resource, selector, store};

type JsValue = qjs::JSValue;
type JsContext = qjs::JSContext;

const UNDEFINED: JsValue = qjs::JS_UNDEFINED;

#[derive(Clone, Copy)]
pub(crate) enum BindingApply {
    Owned(SafeApplyBinding),
    Borrowed(SafeApplyBorrowedBinding),
}

pub(crate) struct Binding {
    target: JsValue,
    getter: JsValue,
    name: qjs::JSAtom,
    apply: BindingApply,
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

/// The graph's backend: QuickJS values, functions as computations, equality
/// functions and cleanups, reached through the context's state.
#[derive(Clone, Copy)]
pub(crate) struct JsBackend(pub(crate) *mut JsContext);

/// The graph JS runs on.
pub(crate) type Graph = r::Graph<JsBackend>;

/// Controls how out-of-round reactive writes schedule their flush.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FlushMode {
    /// Automatically enqueue a QuickJS microtask job via `JS_EnqueueJob`.
    #[default]
    Microtask,
    /// Leave pending work queued until the host calls `reactive::flush`.
    HostScheduled,
}

/// What the JS backend keeps in the graph.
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
    /// Owned async rejection value currently being re-thrown so intermediate memos only
    /// forward the exact exception value rather than an unrelated sync throw.
    propagating_async_error: Option<JsValue>,
    /// Exceptions error boundaries caught, with the boundary's signal
    /// (owned): delivered once no computation runs ([`finish`]), as a
    /// boundary shows its fallback by running again.
    caught: Vec<(JsValue, JsValue)>,
    /// How many computations run now (nested).
    running: u32,
}

struct PropagatingAsyncGuard {
    cx: *mut JsContext,
    saved_outer: Option<JsValue>,
}

impl PropagatingAsyncGuard {
    #[expect(
        unsafe_code,
        reason = "short borrow of the installed graph to save outer async error state"
    )]
    fn enter(cx: *mut JsContext) -> Self {
        // SAFETY: short borrow of the installed graph on `cx`.
        let saved_outer = unsafe { graph(cx) }.data.propagating_async_error.take();
        Self { cx, saved_outer }
    }

    /// Takes `propagating_async_error`, compares via `JS_IsStrictEqual(self.cx, exception, propagated)`,
    /// frees `propagated`, and returns `true` ONLY when `exception === propagated`.
    #[expect(
        unsafe_code,
        reason = "compares live exception against owned propagated error without invoking JS"
    )]
    fn matches_and_clear(&self, exception: JsValue) -> bool {
        // SAFETY: short borrow of the installed graph on `self.cx`.
        let propagated = unsafe { graph(self.cx) }
            .data
            .propagating_async_error
            .take();
        match propagated {
            Some(propagated) => {
                // SAFETY: `JS_IsStrictEqual` compares two live values without invoking JS.
                let matched = unsafe { qjs::JS_IsStrictEqual(self.cx, exception, propagated) };
                // SAFETY: `propagated` was owned by `propagating_async_error`.
                unsafe { crate::runtime::quickjs::ffi_counters::free_value(self.cx, propagated) };
                matched
            }
            None => false,
        }
    }
}

impl Drop for PropagatingAsyncGuard {
    #[expect(
        unsafe_code,
        reason = "restores outer async error state and frees any unconsumed propagated error"
    )]
    fn drop(&mut self) {
        let saved = self.saved_outer.take();
        // SAFETY: short borrow of the installed graph on `self.cx`.
        let leftover =
            unsafe { std::mem::replace(&mut graph(self.cx).data.propagating_async_error, saved) };
        if let Some(leftover) = leftover {
            // SAFETY: `leftover` was owned by `propagating_async_error`.
            unsafe { crate::runtime::quickjs::ffi_counters::free_value(self.cx, leftover) };
        }
    }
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
            crate::runtime::quickjs::ffi_counters::free_value_rt(self.rt, self.key);
            crate::runtime::quickjs::ffi_counters::free_value_rt(self.rt, self.value);
        }
    }
}

#[expect(
    unsafe_code,
    reason = "the native graph backend projects the installed context state"
)]
// SAFETY: the graph is reached through the context's state, and the
// generic graph and the natives here take only short borrows of it.
unsafe impl r::Backend for JsBackend {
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
        unsafe { crate::runtime::quickjs::ffi_counters::dup_value(self.0, *v) }
    }

    #[inline]
    #[expect(unsafe_code, reason = "an owned value")]
    fn free(self, v: JsValue) {
        // SAFETY: an owned value.
        unsafe { crate::runtime::quickjs::ffi_counters::free_value(self.0, v) }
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
                name: unsafe {
                    crate::runtime::quickjs::ffi_counters::dup_atom(self.0, binding.name)
                },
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
                unsafe { crate::runtime::quickjs::ffi_counters::free_atom(self.0, binding.name) };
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
            unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, old_err) };
        }
        if self.should_abort() {
            self.free(prev);
            return r::CallOutcome::Failed;
        }
        let async_guard = PropagatingAsyncGuard::enter(cx);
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
            crate::runtime::quickjs::ffi_counters::free_value(cx, prev);
            result
        };
        // SAFETY: the result belongs to the live context. An exception is pending on failure.
        unsafe {
            if qjs::JS_IsException(result) {
                let exception = qjs::JS_GetException(cx);
                let from_async = async_guard.matches_and_clear(exception);
                let sentinel = graph(cx).data.suspended_sentinel;
                if qjs::JS_IsStrictEqual(cx, exception, sentinel) {
                    crate::runtime::quickjs::ffi_counters::free_value(cx, exception);
                    return r::CallOutcome::Suspended;
                }
                route_exception_for_owner(
                    cx,
                    owner,
                    exception,
                    from_async.then_some((self, token)),
                );
                return r::CallOutcome::Failed;
            }
            if self.should_abort() {
                crate::runtime::quickjs::ffi_counters::free_value(cx, result);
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
                            crate::runtime::quickjs::ffi_counters::free_value(cx, result);
                            return r::CallOutcome::Value(settled);
                        }
                        qjs::JSPromiseStateEnum_JS_PROMISE_REJECTED => {
                            qjs::JS_PromiseMarkAsHandled(cx, result);
                            let err = qjs::JS_PromiseResult(cx, result);
                            crate::runtime::quickjs::ffi_counters::free_value(cx, result);
                            route_exception_for_owner(cx, owner, err, None);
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
                        crate::runtime::quickjs::ffi_counters::free_value(cx, result);
                        let exception = qjs::JS_GetException(cx);
                        route_exception_for_owner(cx, owner, exception, None);
                        return r::CallOutcome::Failed;
                    }
                    if qjs::JS_IsFunction(cx, then) {
                        return attach_async_thenable(cx, result, then, token, owner);
                    }
                    crate::runtime::quickjs::ffi_counters::free_value(cx, then);
                }
            }
            r::CallOutcome::Value(result)
        }
    }

    fn on_suspend_change(self, id: u32, generation: u32, suspended: bool) {
        loading::notify_suspend(self.0, id, generation, suspended);
    }

    #[expect(
        unsafe_code,
        reason = "short borrow of the installed graph to remove and free any stored async error"
    )]
    fn on_node_disposed(self, id: u32, generation: u32) {
        let cx = self.0;
        // SAFETY: short borrow of the installed graph on `cx`.
        let err = unsafe { graph(cx) }
            .data
            .async_errors
            .remove(&(id, generation));
        if let Some(err) = err {
            // SAFETY: `err` was owned by `async_errors` on `cx`.
            unsafe { crate::runtime::quickjs::ffi_counters::free_value(cx, err) };
        }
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
    r::flush(JsBackend(cx));
    finish(cx, UNDEFINED)
}

/// The class ids of the graph's JS objects.
mod natives;
mod objects;
mod renderer;

use natives::*;
use objects::*;
use renderer::*;

pub(super) use natives::{EXPORTS, api_object, native_value, new_graph, owned_value};
pub(crate) use natives::{Native, arg, effect, free_all, lookup, new_function};
pub(crate) use objects::{context_should_abort, graph, owner_handle};
pub(super) use objects::{finish, release_held, should_abort};
pub(crate) use renderer::{
    add_cleanup, bind_safe, bind_safe_borrowed, dispose_owner, finish_value, flush_now, flush_with,
    memo, memo_pinned, new_signal, peek_number, provide, render_effect, resource_class,
    set_flush_mode, set_signal, untracked_with, with_owner, with_root, with_root_under,
};
pub(super) use renderer::{
    has_pending_round_error, loading_boundary_of, loading_class, read_children,
    route_current_exception, run_render_effect, selector_class, start_resource, write_signal,
};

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
            let host = JsBackend(ctx.as_raw().as_ptr());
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

    #[test]
    #[expect(
        unsafe_code,
        reason = "creates an uncatchable QuickJS error and checks execution abort state"
    )]
    fn rejected_promise_uncatchable_error_bypasses_error_boundary() -> rquickjs::Result<()> {
        let runtime = Runtime::builder()
            .build_unstarted()
            .map_err(|_| rquickjs::Error::Unknown)?;
        runtime.extension().with(|ctx| {
            let cx = ctx.as_raw().as_ptr();
            ctx.globals().set("R", api_object(&ctx)?)?;
            // Normal rejected Promise returned from a Memo inside an ErrorBoundary is still caught.
            let caught_normal: String = ctx.eval(
                r#"
                let normalView;
                R.root(() => {
                    normalView = R.ErrorBoundary({
                        fallback: (err) => "ERR:" + err.message,
                        children: () => {
                            const m = R.computed(() => Promise.reject(new Error("normal boom")));
                            return m();
                        },
                    });
                });
                let v = normalView();
                while (typeof v === "function") v = v();
                v;
                "#,
            )?;
            assert_eq!(caught_normal, "ERR:normal boom");
            let initial_interrupted =
                // SAFETY: live VM context on the owning thread.
                unsafe { &(*opaque::of_context(cx)).execution }
                    .interrupted
                    .get();
            assert!(!initial_interrupted);

            // Already-rejected Promise carrying an uncatchable error must bypass ErrorBoundary
            // and propagate as an uncatchable abort error.
            // SAFETY: `abort_error` returns an owned uncatchable error on `cx`.
            let uncatchable = unsafe {
                let err = abort_error(cx, c"abort boom");
                Value::from_raw(ctx.clone(), err)
            };
            ctx.globals().set("__uncatchable", uncatchable)?;
            let eval_result: rquickjs::Result<()> = ctx.eval(
                r#"
                globalThis.fallbackCalled = false;
                R.root(() => {
                    R.ErrorBoundary({
                        fallback: () => {
                            globalThis.fallbackCalled = true;
                            return "SWALLOWED";
                        },
                        children: () => {
                            const m = R.computed(() => Promise.reject(globalThis.__uncatchable));
                            return m();
                        },
                    });
                });
                "#,
            );
            assert!(eval_result.is_err());
            // SAFETY: live VM context; the pending exception was cleared by rquickjs catch.
            let interrupted = unsafe { &(*opaque::of_context(cx)).execution }
                .interrupted
                .get();
            assert!(
                interrupted,
                "uncatchable promise rejection must set interrupted"
            );
            let caught = ctx.catch();
            assert!(
                // SAFETY: `caught` belongs to `ctx`.
                unsafe { qjs::JS_IsUncatchableError(caught.as_raw()) },
                "propagated exception must remain uncatchable"
            );
            // Clear the interrupted flag to verify the boundary fallback was never invoked.
            // SAFETY: live VM context on the owning thread.
            unsafe { &(*opaque::of_context(cx)).execution }
                .interrupted
                .set(false);
            let fallback_called: bool = ctx.eval("globalThis.fallbackCalled")?;
            assert!(
                !fallback_called,
                "ErrorBoundary fallback must not swallow uncatchable promise rejections"
            );
            Ok(())
        })
    }

    #[test]
    #[expect(
        unsafe_code,
        reason = "inspects internal async_errors map on the live test VM"
    )]
    fn disposing_10k_roots_with_rejected_async_memos_leaves_no_stale_async_errors()
    -> rquickjs::Result<()> {
        let mut runtime = Runtime::builder()
            .build_unstarted()
            .map_err(|_| rquickjs::Error::Unknown)?;
        runtime.extension().with(|ctx| {
            let cx = ctx.as_raw().as_ptr();
            ctx.globals().set("R", api_object(&ctx)?)?;
            ctx.eval::<(), _>(
                r#"
                for (let i = 0; i < 10_000; i++) {
                    let dispose;
                    R.root((stop) => {
                        dispose = stop;
                        const asyncMemo = R.computed(() => Promise.reject(new Error("boom-" + i)));
                        const reader = R.computed(() => {
                            try { return asyncMemo(); } catch (e) { return "caught"; }
                        });
                        reader();
                    });
                    dispose();
                }
                "#,
            )?;
            // SAFETY: short read-only borrow of the live graph on `cx`.
            let remaining = unsafe { graph(cx) }.data.async_errors.len();
            assert_eq!(
                remaining, 0,
                "disposed async memos must not leave stale async_errors"
            );
            Ok::<_, rquickjs::Error>(())
        })?;
        let _ = runtime.run_gc();
        runtime.shutdown();
        Ok(())
    }

    #[test]
    fn catching_async_error_and_throwing_sync_error_routes_sync_error_properly()
    -> rquickjs::Result<()> {
        let mut runtime = Runtime::builder()
            .build_unstarted()
            .map_err(|_| rquickjs::Error::Unknown)?;
        runtime.extension().with(|ctx| {
            ctx.globals().set("R", api_object(&ctx)?)?;
            let caught: String = ctx.eval(
                r#"
                let captured = [];
                let outerView;
                R.root(() => {
                    const asyncMemo = R.computed(() => Promise.reject(new Error("async-fail")));
                    // Outer reader observes asyncMemo so asyncMemo stores the error in async_errors.
                    const observer = R.computed(() => asyncMemo());
                    outerView = R.ErrorBoundary({
                        fallback: (err) => {
                            captured.push(err.message);
                            return "BOUNDARY:" + err.message;
                        },
                        children: () => {
                            const middle = R.computed(() => {
                                try {
                                    return observer();
                                } catch (_) {
                                    throw new Error("sync-after-catch");
                                }
                            });
                            return middle();
                        },
                    });
                });
                let v = outerView();
                while (typeof v === "function") v = v();
                v + "|" + captured.join(",");
                "#,
            )?;
            assert_eq!(caught, "BOUNDARY:sync-after-catch|sync-after-catch");
            Ok::<_, rquickjs::Error>(())
        })?;
        runtime.shutdown();
        Ok(())
    }

    #[test]
    #[expect(
        unsafe_code,
        reason = "checks uncatchable error and interrupted flag on abort listener"
    )]
    fn abort_listener_uncatchable_error_not_swallowed_in_events_or_resource_stop()
    -> rquickjs::Result<()> {
        let mut runtime = Runtime::builder()
            .build()
            .map_err(|_| rquickjs::Error::Unknown)?;
        runtime.extension().with(|ctx| {
            let cx = ctx.as_raw().as_ptr();
            ctx.globals().set("R", api_object(&ctx)?)?;
            // SAFETY: creates an uncatchable abort error on `cx`.
            let uncatchable = unsafe {
                let err = abort_error(cx, c"abort-listener-boom");
                Value::from_raw(ctx.clone(), err)
            };
            ctx.globals().set("__uncatchable", uncatchable)?;
            // 1. Direct AbortController.abort() with a listener throwing an uncatchable error.
            let direct: rquickjs::Result<()> = ctx.eval(
                r#"
                const ac = new AbortController();
                ac.signal.addEventListener("abort", () => { throw globalThis.__uncatchable; });
                ac.abort();
                "#,
            );
            assert!(
                direct.is_err(),
                "AbortSignal listener uncatchable error must propagate"
            );
            let caught = ctx.catch();
            // SAFETY: inspects the caught QuickJS exception value on the active context.
            assert!(unsafe { qjs::JS_IsUncatchableError(caught.as_raw()) });

            // 2. Resource stop() triggering abort on disposal with a listener throwing uncatchable error.
            // SAFETY: creates an uncatchable abort error on `cx`.
            let uncatchable2 = unsafe {
                let err = abort_error(cx, c"resource-stop-boom");
                Value::from_raw(ctx.clone(), err)
            };
            ctx.globals().set("__uncatchable2", uncatchable2)?;
            let res: rquickjs::Result<()> = ctx.eval(
                r#"
                let stopRoot;
                R.root((dispose) => {
                    stopRoot = dispose;
                    const s = R.signal(1);
                    R.resource(s, (_v, { signal }) => {
                        signal.addEventListener("abort", () => { throw globalThis.__uncatchable2; });
                        return new Promise(() => {});
                    });
                });
                stopRoot();
                "#,
            );
            assert!(
                res.is_err(),
                "resource stop abort listener uncatchable error must not be swallowed"
            );
            // SAFETY: `cx` is a live context with an installed `VmOpaque`.
            let interrupted = unsafe { &(*opaque::of_context(cx)).execution }
                .interrupted
                .get();
            assert!(interrupted, "resource stop must mark VM interrupted");
            let caught2 = ctx.catch();
            // SAFETY: inspects the caught QuickJS exception value on the active context.
            assert!(unsafe { qjs::JS_IsUncatchableError(caught2.as_raw()) });
            // SAFETY: `cx` is a live context with an installed `VmOpaque`; reset flag for clean shutdown.
            unsafe { &(*opaque::of_context(cx)).execution }
                .interrupted
                .set(false);
            Ok::<_, rquickjs::Error>(())
        })?;
        runtime.shutdown();
        Ok(())
    }

    #[test]
    fn selector_under_disposed_owner_leaves_zero_subscriptions_and_slots() -> rquickjs::Result<()> {
        let mut runtime = Runtime::builder()
            .build_unstarted()
            .map_err(|_| rquickjs::Error::Unknown)?;
        runtime.extension().with(|ctx| {
            ctx.globals().set("R", api_object(&ctx)?)?;
            let (before_live, before_total) = crate::runtime::quickjs::reactive_api::slots(&ctx)?;
            let matched: bool = ctx.eval(
                r#"
                let res = false;
                let disposeOuter;
                R.root((stopOuter) => {
                    disposeOuter = stopOuter;
                    const sel = R.signal(42);
                    const isSelected = R.selector(sel);
                    let disposeInner;
                    R.root((stopInner) => {
                        disposeInner = stopInner;
                        R.effect(() => {
                            // Dispose our own owner before reading the selector.
                            disposeInner();
                            res = isSelected(42);
                        });
                    });
                });
                disposeOuter();
                res;
                "#,
            )?;
            assert!(matched);
            crate::runtime::quickjs::reactive_api::collect_and_compact(&ctx)?;
            let (after_live, _) = crate::runtime::quickjs::reactive_api::slots(&ctx)?;
            assert_eq!(
                after_live, before_live,
                "selector under DISPOSED owner must not leak reactive slots (before_total={before_total})"
            );
            Ok::<_, rquickjs::Error>(())
        })?;
        runtime.shutdown();
        Ok(())
    }

    #[test]
    fn loading_under_disposed_owner_does_not_mount_children() -> rquickjs::Result<()> {
        let mut runtime = Runtime::builder()
            .build_unstarted()
            .map_err(|_| rquickjs::Error::Unknown)?;
        runtime.extension().with(|ctx| {
            ctx.globals().set("R", api_object(&ctx)?)?;
            let mounted: bool = ctx.eval(
                r#"
                let childMounted = false;
                R.root((dispose) => {
                    dispose();
                    R.Loading({
                        fallback: () => "loading",
                        children: () => {
                            childMounted = true;
                            return "ok";
                        },
                    });
                });
                childMounted;
                "#,
            )?;
            assert!(
                !mounted,
                "<Loading> under a DISPOSED owner must not mount children"
            );
            Ok::<_, rquickjs::Error>(())
        })?;
        runtime.shutdown();
        Ok(())
    }

    #[test]
    #[expect(
        unsafe_code,
        reason = "sweeps QuickJS memory limit right around store::register to test OOM rollback"
    )]
    fn store_register_heap_limit_sweep_rolls_back_cleanly() -> rquickjs::Result<()> {
        let mut succeeded = false;
        let mut failures = 0usize;
        for headroom in (0usize..=65_536).step_by(256) {
            let mut runtime = Runtime::builder()
                .build_unstarted()
                .map_err(|_| rquickjs::Error::Unknown)?;
            let outcome = runtime.extension().with(|ctx| {
                ctx.globals().set("R", api_object(&ctx)?)?;
                let store_fn: rquickjs::Function =
                    ctx.globals().get::<_, Object>("R")?.get("store")?;
                let init = Object::new(ctx.clone())?;
                init.set("count", 1)?;
                let cx = ctx.as_raw().as_ptr();
                // SAFETY: live QuickJS runtime on its owning thread.
                let rt = unsafe { qjs::JS_GetRuntime(cx) };
                let mut usage = std::mem::MaybeUninit::<qjs::JSMemoryUsage>::zeroed();
                // SAFETY: `rt` is live and `usage` is a valid out-pointer.
                let used = unsafe {
                    qjs::JS_ComputeMemoryUsage(rt, usage.as_mut_ptr());
                    usage.assume_init().memory_used_size
                };
                let limit = qjs::size_t::try_from(used)
                    .unwrap_or(0)
                    .saturating_add(headroom as qjs::size_t);
                // SAFETY: tightens memory limit for the first `store(...)` call.
                unsafe { qjs::JS_SetMemoryLimit(rt, limit) };
                let res: rquickjs::Result<Value> = store_fn.call((init,));
                // SAFETY: restore unlimited memory so cleanup/teardown can verify zero leaks.
                unsafe { qjs::JS_SetMemoryLimit(rt, qjs::size_t::MAX) };
                if res.is_err() && ctx.has_exception() {
                    drop(ctx.catch());
                }
                Ok::<_, rquickjs::Error>(res.is_ok())
            });
            runtime.shutdown();
            match outcome {
                Ok(true) => {
                    succeeded = true;
                    break;
                }
                _ => {
                    failures += 1;
                }
            }
        }
        assert!(
            succeeded,
            "store() must eventually succeed as headroom grows"
        );
        assert!(
            failures >= 4,
            "sweep must exercise multiple OOM rollback points inside store::register (saw {failures})"
        );
        Ok(())
    }

    #[test]
    #[ignore]
    fn report_js_host_node_sizes() {
        let (node, node_edges, edges_store, sched_state) = Graph::layout_sizes();
        println!(
            "JS_HOST_SIZES sched=direct_fifo edges=edges_arena node={node} node_edges={node_edges} edges_store={edges_store} sched_state={sched_state}"
        );
    }
}

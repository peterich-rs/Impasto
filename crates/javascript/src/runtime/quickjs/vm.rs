use std::cell::{Cell, Ref, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicPtr, Ordering},
};
use std::time::Instant;

use rquickjs::{Context, Ctx, Function, Persistent, Runtime, Value, qjs};
use rustc_hash::FxHashMap;

use crate::runtime::{JsGcResult, JsMemoryDetail, SamplerConfig, StackSample, thread_cpu_ms};

use super::opaque::{Execution, VmOpaque};
use super::sampling::Sampler;
use super::sandbox::{
    HeapAllocator, clamped_threshold_for_auto, gc_threshold_ceiling, initial_gc_threshold,
};

pub type Saved = Persistent<Value<'static>>;

/// A script failure the UI maps onto its own fault record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsDiagnostic {
    pub message: String,
    pub stack: String,
}

/// One timer callback. `kind` 0 is timeout, 1 is interval, 2 is an animation frame.
///
/// `eligible_turn` is the timer-turn that may run this callback. The UI adapter
/// advances that counter once at its existing clock point. A headless runtime
/// advances it once per `drive`.
#[derive(Clone)]
pub struct Timer {
    pub id: u64,
    pub due: i64,
    pub interval: i64,
    pub eligible_turn: u64,
    pub kind: i32,
    pub function: Saved,
    pub extra: Vec<Saved>,
    pub active: bool,
}

/// Why a job checkpoint stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStop {
    /// The legacy checkpoint: more than 32 jobs in one drain.
    Limit,
    /// A job threw and the failure callback was invoked.
    Failed,
}

/// Cumulative native execution counts from the attached JIT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JitEntries {
    /// Entries into any native tier.
    pub native: u64,
    /// Entries into optimized native code.
    pub tier2: u64,
}

/// The QuickJS context and the generic bookkeeping that belongs to it.
pub struct Vm {
    #[cfg(all(
        feature = "jit",
        target_endian = "little",
        any(target_os = "macos", target_os = "linux", target_os = "windows"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    jit: RefCell<Option<rquickjs_jit::Jit>>,
    context: RefCell<Option<Context>>,
    runtime: RefCell<Option<Runtime>>,
    memory_limit: usize,
    clamped_gc_threshold: Cell<usize>,
    runtime_raw: Arc<AtomicPtr<qjs::JSRuntime>>,
    active: Cell<bool>,
    execution: Rc<Execution>,
    opaque: Cell<Option<NonNull<VmOpaque>>>,
    pub entry: Rc<Cell<(&'static str, u64)>>,
    pub error: RefCell<(String, String)>,
    pub rejections: Rc<RefCell<Vec<(Saved, Saved)>>>,
    pub promises: RefCell<FxHashMap<u64, (Saved, Saved)>>,
    pub rejection_overflows: Rc<Cell<usize>>,
    pub promise_peak: Cell<usize>,
    pub rejection_peak: Rc<Cell<usize>>,
    pub(crate) job_limit_hits: Cell<u64>,
    pub(crate) budget_overruns: Cell<u64>,
    eval_budget_ms: Cell<i64>,
    callback_budget_ms: Cell<i64>,
    armed: Cell<bool>,
    sampler: RefCell<Option<Rc<Sampler>>>,
    #[cfg(test)]
    probes: [Cell<Option<AcquireProbe>>; 2],
}

impl Vm {
    pub(crate) fn jit_entries(&self) -> Option<JitEntries> {
        #[cfg(all(
            feature = "jit",
            target_endian = "little",
            any(target_os = "macos", target_os = "linux", target_os = "windows"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        if let Some(jit) = self.jit.borrow().as_ref() {
            let metrics = jit.metrics();
            return Some(JitEntries {
                native: metrics.native_entries,
                tier2: metrics.tier2_entries,
            });
        }
        None
    }

    pub(crate) fn heap_bytes(&self) -> Option<usize> {
        usize::try_from(self.runtime()?.memory_usage().memory_used_size).ok()
    }

    pub(crate) fn memory_detail(&self) -> Option<JsMemoryDetail> {
        if self.is_active() {
            return None;
        }
        let usage = self.runtime()?.memory_usage();
        let unsigned = |value| u64::try_from(value).unwrap_or_default();
        Some(JsMemoryDetail {
            malloc_size: unsigned(usage.malloc_size),
            malloc_limit: u64::try_from(self.memory_limit).unwrap_or(u64::MAX),
            memory_used_size: unsigned(usage.memory_used_size),
            malloc_count: unsigned(usage.malloc_count),
            memory_used_count: unsigned(usage.memory_used_count),
            atom_count: unsigned(usage.atom_count),
            atom_size: unsigned(usage.atom_size),
            str_count: unsigned(usage.str_count),
            str_size: unsigned(usage.str_size),
            obj_count: unsigned(usage.obj_count),
            obj_size: unsigned(usage.obj_size),
            prop_count: unsigned(usage.prop_count),
            prop_size: unsigned(usage.prop_size),
            shape_count: unsigned(usage.shape_count),
            shape_size: unsigned(usage.shape_size),
            js_func_count: unsigned(usage.js_func_count),
            js_func_size: unsigned(usage.js_func_size),
            js_func_code_size: unsigned(usage.js_func_code_size),
            js_func_pc2line_count: unsigned(usage.js_func_pc2line_count),
            js_func_pc2line_size: unsigned(usage.js_func_pc2line_size),
            c_func_count: unsigned(usage.c_func_count),
            array_count: unsigned(usage.array_count),
            fast_array_count: unsigned(usage.fast_array_count),
            fast_array_elements: unsigned(usage.fast_array_elements),
            binary_object_count: unsigned(usage.binary_object_count),
            binary_object_size: unsigned(usage.binary_object_size),
        })
    }

    pub(crate) fn run_gc(&self) -> Option<JsGcResult> {
        let before = self.memory_detail()?;
        let start = Instant::now();
        let runtime = self.runtime()?;
        runtime.run_gc();
        let duration_ms = start.elapsed().as_secs_f64() * 1000.0;
        let after = self.memory_detail()?;
        self.clamp_gc_threshold(
            &runtime,
            usize::try_from(after.malloc_size).unwrap_or(usize::MAX),
        );
        Some(JsGcResult {
            before,
            after,
            duration_ms,
            freed_bytes: before
                .memory_used_size
                .saturating_sub(after.memory_used_size),
        })
    }

    fn bounded_gc_threshold(live_bytes: usize, limit: usize) -> usize {
        if limit == 0 {
            return live_bytes.saturating_add(live_bytes / 2).max(256 << 10);
        }
        let floor = (256 << 10).min(limit / 2);
        let ceiling = gc_threshold_ceiling(limit);
        if live_bytes >= ceiling {
            let headroom = limit.saturating_sub(live_bytes);
            live_bytes
                .saturating_add((headroom / 2).max(1))
                .clamp(floor, limit.saturating_sub(1))
        } else {
            live_bytes
                .saturating_add(live_bytes / 2)
                .clamp(floor, ceiling)
        }
    }

    fn clamp_gc_threshold(&self, runtime: &Runtime, live_bytes: usize) {
        let target = Self::bounded_gc_threshold(live_bytes, self.memory_limit);
        self.clamped_gc_threshold.set(target);
        runtime.set_gc_threshold(target);
    }

    #[expect(
        unsafe_code,
        reason = "rt is the live JSRuntime owned exclusively by this thread"
    )]
    fn enforce_gc_threshold_raw(&self, rt: *mut qjs::JSRuntime) {
        if self.memory_limit == 0 {
            return;
        }
        // SAFETY: `rt` is the live JSRuntime owned exclusively by this thread.
        let current = unsafe { qjs::JS_GetGCThreshold(rt) };
        let current = usize::try_from(current).unwrap_or(usize::MAX);
        if let Some(target) =
            clamped_threshold_for_auto(current, self.memory_limit, self.clamped_gc_threshold.get())
            && let Ok(raw_target) = qjs::size_t::try_from(target)
        {
            self.clamped_gc_threshold.set(target);
            // SAFETY: `rt` is live on its owning thread and `raw_target` bounds automatic GC triggering.
            unsafe { qjs::JS_SetGCThreshold(rt, raw_target) };
        }
    }

    pub(crate) fn set_sampler(&self, config: SamplerConfig) -> bool {
        if let Some(sampler) = self.sampler.borrow().as_ref() {
            sampler.set_config(config);
            true
        } else {
            false
        }
    }

    pub(crate) fn note_job_limit(&self) {
        self.job_limit_hits
            .set(self.job_limit_hits.get().saturating_add(1));
    }

    #[expect(
        unsafe_code,
        reason = "this runtime stays alive until Vm::close clears runtime_raw"
    )]
    pub(crate) fn configured(
        limits: &crate::runtime::RuntimeLimits,
        stop: Option<AcquireStop>,
        sampling: Option<Box<dyn Fn() -> bool>>,
    ) -> Result<Self, &'static str> {
        if stop == Some(AcquireStop::Runtime) {
            return Err("runtime did not start");
        }
        let (allocator, exhausted, suppress_exhausted, runtime_raw) =
            HeapAllocator::new(limits.heap_bytes);
        let runtime = Runtime::new_with_alloc(allocator).map_err(|_| "runtime did not start")?;
        #[cfg(all(
            feature = "jit",
            target_endian = "little",
            any(target_os = "macos", target_os = "linux", target_os = "windows"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        let jit = rquickjs_jit::Jit::attach(&runtime, rquickjs_jit::JitConfig::default())
            .map_err(|_| "JavaScript JIT did not attach")?;
        #[cfg(test)]
        let runtime_probe = AcquireProbe::new(0);
        let initial_threshold = initial_gc_threshold(limits.heap_bytes);
        runtime.set_gc_threshold(initial_threshold);
        runtime.set_max_stack_size(limits.stack_bytes);
        if stop == Some(AcquireStop::Context) {
            return Err("context did not start");
        }
        let context = Context::full(&runtime).map_err(|_| "context did not start")?;
        #[cfg(test)]
        let context_probe = AcquireProbe::new(1);
        let sampler = sampling
            .map(|enabled| {
                Sampler::new(
                    &runtime,
                    enabled,
                    Arc::clone(&exhausted),
                    Arc::clone(&suppress_exhausted),
                )
            })
            .transpose()
            .map_err(|_| "sampling context did not start")?;
        let execution = Rc::new(Execution::new(exhausted));
        let opaque = context.with(|ctx| {
            // SAFETY: this runtime stays alive until `Vm::close` clears `runtime_raw`.
            let rt = unsafe { qjs::JS_GetRuntime(ctx.as_raw().as_ptr()) };
            runtime_raw.store(rt, Ordering::Relaxed);
            VmOpaque::install(&ctx, Rc::clone(&execution))
        });
        let opaque = opaque.map_err(|_| {
            runtime_raw.store(std::ptr::null_mut(), Ordering::Relaxed);
            "reactive context did not start"
        })?;
        Ok(Self {
            #[cfg(all(
                feature = "jit",
                target_endian = "little",
                any(target_os = "macos", target_os = "linux", target_os = "windows"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            ))]
            jit: RefCell::new(Some(jit)),
            context: RefCell::new(Some(context)),
            runtime: RefCell::new(Some(runtime)),
            memory_limit: limits.heap_bytes,
            clamped_gc_threshold: Cell::new(initial_threshold),
            runtime_raw,
            active: Cell::new(false),
            execution,
            opaque: Cell::new(Some(opaque)),
            entry: Rc::new(Cell::new(("", 0))),
            error: RefCell::new((String::new(), String::new())),
            rejections: Rc::default(),
            promises: RefCell::new(FxHashMap::default()),
            rejection_overflows: Rc::default(),
            promise_peak: Cell::new(0),
            rejection_peak: Rc::default(),
            job_limit_hits: Cell::new(0),
            budget_overruns: Cell::new(0),
            eval_budget_ms: Cell::new(limits.eval_budget_ms),
            callback_budget_ms: Cell::new(limits.callback_budget_ms),
            armed: Cell::new(false),
            sampler: RefCell::new(sampler.map(Rc::new)),
            #[cfg(test)]
            probes: [
                Cell::new(Some(runtime_probe)),
                Cell::new(Some(context_probe)),
            ],
        })
    }

    /// Allocate one promise and remember its resolve and reject functions.
    #[expect(
        unsafe_code,
        reason = "sets the promise token property directly on the QuickJS promise value"
    )]
    pub fn make_promise<'js>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<(u64, Value<'js>)> {
        let token = crate::runtime::resources::next_id()
            .ok_or_else(|| rquickjs::Exception::throw_range(ctx, "request IDs exhausted"))?;
        let (promise, resolve, reject) = ctx.promise()?;
        let promise = promise.into_value();
        let cx = ctx.as_raw().as_ptr();
        let token_val = crate::runtime::resources::number(token);
        // SAFETY: `promise` is a live object on `cx`; `JS_SetPropertyStr` takes ownership of the number value.
        let status = unsafe {
            qjs::JS_SetPropertyStr(
                cx,
                promise.as_raw(),
                c"token".as_ptr(),
                qjs::JS_NewFloat64(token_val),
            )
        };
        if status < 0 {
            return Err(rquickjs::Error::Exception);
        }
        let mut promises = self.promises.borrow_mut();
        promises.insert(
            token,
            (
                Persistent::save(ctx, resolve.into_value()),
                Persistent::save(ctx, reject.into_value()),
            ),
        );
        self.promise_peak
            .set(self.promise_peak.get().max(promises.len()));
        Ok((token, promise))
    }

    /// Settle a token once. An unknown or already settled token is ignored.
    pub fn settle<'js>(
        &self,
        ctx: &Ctx<'js>,
        token: u64,
        ok: bool,
        value: Value<'js>,
    ) -> rquickjs::Result<()> {
        let Some((resolve, reject)) = self.promises.borrow_mut().remove(&token) else {
            return Ok(());
        };
        let saved = if ok { resolve } else { reject };
        let function = Function::from_value(saved.restore(ctx)?)?;
        function.call((value,))
    }

    pub fn owns(&self, ctx: &Ctx<'_>) -> bool {
        self.owns_raw(ctx.as_raw().as_ptr())
    }

    pub(super) fn owns_raw(&self, raw: *mut qjs::JSContext) -> bool {
        self.context
            .borrow()
            .as_ref()
            .is_some_and(|context| context.as_raw().as_ptr() == raw)
    }

    pub fn is_active(&self) -> bool {
        self.active.get()
    }

    #[expect(
        unsafe_code,
        reason = "the active context owns this live runtime under its existing lock"
    )]
    pub fn jobs_pending(&self) -> bool {
        if self.is_active() {
            self.with(|ctx| {
                // SAFETY: the active context owns this live runtime under its existing lock.
                unsafe {
                    let runtime = qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
                    qjs::JS_IsJobPending(runtime)
                }
            })
        } else {
            self.runtime
                .borrow()
                .as_ref()
                .is_some_and(Runtime::is_job_pending)
        }
    }

    pub fn runtime(&self) -> Option<Ref<'_, Runtime>> {
        Ref::filter_map(self.runtime.borrow(), Option::as_ref).ok()
    }

    pub fn is_open(&self) -> bool {
        self.context.borrow().is_some()
    }

    /// Install the interrupt and rejection tracker.
    pub fn arm(&self) {
        if self.armed.replace(true) {
            return;
        }
        if let Some(runtime) = self.runtime() {
            let execution = Rc::clone(&self.execution);
            let entry = Rc::clone(&self.entry);
            let sampler = self.sampler.borrow().clone();
            runtime.set_interrupt_handler(Some(Box::new(move || {
                let abort = execution.should_abort_exact();
                if abort {
                    execution.interrupted.set(true);
                } else if let Some(sampler) = &sampler {
                    sampler.poll(entry.get().0);
                }
                abort
            })));
            let rejections = Rc::clone(&self.rejections);
            let peak = Rc::clone(&self.rejection_peak);
            let overflows = Rc::clone(&self.rejection_overflows);
            runtime.set_host_promise_rejection_tracker(Some(Box::new(
                move |ctx, promise, reason, handled| {
                    let mut rejections = rejections.borrow_mut();
                    let saved = Persistent::save(&ctx, promise);
                    if handled {
                        rejections.retain(|(pending, _)| *pending != saved);
                    } else if !rejections.iter().any(|(pending, _)| *pending == saved) {
                        if rejections.len() < 64 {
                            rejections.push((saved, Persistent::save(&ctx, reason)));
                            peak.set(peak.get().max(rejections.len()));
                        } else {
                            overflows.set(overflows.get().saturating_add(1));
                        }
                    }
                },
            )));
        }
    }

    pub fn disarm(&self) {
        if let Some(runtime) = self.runtime() {
            runtime.set_host_promise_rejection_tracker(None);
            runtime.set_interrupt_handler(None);
        }
        self.armed.set(false);
    }

    pub(crate) fn prepare_migration(&self) {
        assert!(!self.is_active(), "cannot move a running QuickJS VM");
        self.disarm();
        if let Some(sampler) = self.sampler.borrow().as_ref() {
            sampler.reset_interval();
        }
    }

    #[expect(
        unsafe_code,
        reason = "QuickJS must refresh its native stack limit after a thread handoff"
    )]
    pub(crate) fn finish_migration(&self, eval_ms: i64, callback_ms: i64) {
        assert!(
            !self.is_active() && !self.armed.get(),
            "QuickJS must be disarmed before resuming"
        );
        if let Some(context) = self.context.borrow().as_ref() {
            // SAFETY: the owning thread has exclusive access to the idle runtime.
            unsafe {
                let runtime = qjs::JS_GetRuntime(context.as_raw().as_ptr());
                qjs::JS_UpdateStackTop(runtime);
            }
            self.arm();
        }
        self.eval_budget_ms.set(eval_ms);
        self.callback_budget_ms.set(callback_ms);
    }

    #[expect(
        unsafe_code,
        reason = "this VM owns the allocation and is shutting down its context"
    )]
    pub fn close(&self) {
        self.disarm();
        self.runtime_raw
            .store(std::ptr::null_mut(), Ordering::Relaxed);
        debug_assert!(!self.is_active());
        if let Some(opaque) = self.opaque.take()
            && let Some(context) = self.context.borrow().as_ref()
        {
            context.with(|ctx| {
                // SAFETY: this VM owns the allocation and is shutting down its context.
                unsafe {
                    VmOpaque::uninstall(opaque, &ctx);
                    drop(Box::from_raw(opaque.as_ptr()));
                }
            });
        }
        // Drop promise roots while the QuickJS runtime is still alive.
        self.promises.borrow_mut().clear();
        self.rejections.borrow_mut().clear();
        let sampler = self.sampler.borrow_mut().take();
        drop(sampler);
        #[cfg(all(
            feature = "jit",
            target_endian = "little",
            any(target_os = "macos", target_os = "linux", target_os = "windows"),
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        drop(self.jit.borrow_mut().take());
        let context = self.context.borrow_mut().take();
        drop(context);
        #[cfg(test)]
        drop(self.probes[1].take());
        let runtime = self.runtime.borrow_mut().take();
        drop(runtime);
        #[cfg(test)]
        drop(self.probes[0].take());
    }

    #[expect(
        unsafe_code,
        reason = "the guard borrows the context for the duration of the entry"
    )]
    pub(crate) fn enter<'a, 'js>(&'a self, ctx: &'a Ctx<'js>) -> Active<'a> {
        // SAFETY: the guard borrows the context for the duration of the entry.
        unsafe { self.enter_callback(ctx) }
    }

    /// Enters from a native callback on this VM's primary context.
    ///
    /// # Safety
    ///
    /// The runtime must remain locked until the guard is dropped.
    #[expect(
        unsafe_code,
        reason = "the caller must hold the runtime lock through the guard"
    )]
    pub(crate) unsafe fn enter_callback(&self, ctx: &Ctx<'_>) -> Active<'_> {
        // SAFETY: the caller holds the runtime lock and Ctx supplies the live context.
        unsafe { self.enter_raw_callback(ctx.as_raw().as_ptr()) }
    }

    /// # Safety
    ///
    /// The runtime must remain locked until the guard is dropped.
    #[allow(unsafe_code, reason = "raw callback callers hold the runtime lock")]
    pub(super) unsafe fn enter_raw_callback(&self, raw: *mut qjs::JSContext) -> Active<'_> {
        assert!(
            self.owns_raw(raw),
            "native callback belongs to another runtime"
        );
        Active {
            vm: self,
            previous: self.active.replace(true),
        }
    }

    #[expect(
        unsafe_code,
        reason = "an active entry holds the runtime lock and this VM owns the context"
    )]
    pub fn with<R>(&self, body: impl for<'js> FnOnce(Ctx<'js>) -> R) -> R {
        let context = self.context.borrow();
        let Some(context) = context.as_ref() else {
            panic!("VM entry after shutdown")
        };
        if self.is_active() {
            // SAFETY: an active entry holds the runtime lock and this VM owns the context.
            return body(unsafe { Ctx::from_raw(context.as_raw()) });
        }
        context.with(|ctx| {
            let _active = self.enter(&ctx);
            body(ctx.clone())
        })
    }

    pub fn take_stack_samples(&self) -> Vec<StackSample> {
        if let Some(sampler) = self.sampler.borrow().as_ref()
            && !self.is_active()
        {
            return sampler.take();
        }
        Vec::new()
    }

    pub fn budget(&self, kind: &'static str) -> Budget<'_> {
        let previous_entry = self.entry.replace((kind, 0));
        let limit = if kind == "eval" {
            self.eval_budget_ms.get()
        } else {
            self.callback_budget_ms.get()
        };
        let deadline = thread_cpu_ms()
            .saturating_add(limit)
            .min(self.execution.deadline.get());
        let previous_deadline = self.execution.deadline.replace(deadline);
        self.execution.deadline_checks.set(0);
        Budget {
            vm: self,
            previous_entry,
            previous_deadline,
            previous_interrupt: self.execution.interrupted.get(),
        }
    }

    pub(crate) fn exhausted(&self) -> bool {
        self.execution.exhausted()
    }

    pub(crate) fn past_deadline(&self) -> bool {
        self.execution.past_deadline()
    }

    pub(crate) fn should_abort(&self) -> bool {
        self.execution.should_abort()
    }

    pub(crate) fn was_interrupted(&self) -> bool {
        self.execution.interrupted.get()
    }

    pub(crate) fn mark_interrupted(&self) {
        self.execution.interrupted.set(true);
    }

    pub fn diagnostic(&self) -> JsDiagnostic {
        let error = self.error.borrow();
        JsDiagnostic {
            message: error.0.clone(),
            stack: error.1.clone(),
        }
    }

    pub fn annotate(&self, message: String) -> String {
        let (kind, id) = self.entry.get();
        if !kind.is_empty()
            && (message.contains("interrupted") || message == "quickjs job round limit")
        {
            if id == 0 {
                format!("{message} ({kind})")
            } else {
                format!("{message} ({kind} node {id})")
            }
        } else {
            message
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AcquireStop {
    Runtime,
    Context,
}

#[cfg(test)]
thread_local! {
    static ACQUIRES: Cell<[(usize, usize); 2]> = const { Cell::new([(0, 0); 2]) };
}

#[cfg(test)]
struct AcquireProbe(usize);

#[cfg(test)]
impl AcquireProbe {
    fn new(index: usize) -> Self {
        ACQUIRES.with(|counts| {
            let mut next = counts.get();
            next[index].0 += 1;
            counts.set(next);
        });
        Self(index)
    }
}

#[cfg(test)]
impl Drop for AcquireProbe {
    fn drop(&mut self) {
        ACQUIRES.with(|counts| {
            let mut next = counts.get();
            next[self.0].1 += 1;
            counts.set(next);
        });
    }
}

#[cfg(test)]
pub(crate) fn acquires() -> [(usize, usize); 2] {
    ACQUIRES.with(Cell::get)
}

impl Drop for Vm {
    fn drop(&mut self) {
        self.close();
    }
}

pub struct Active<'a> {
    vm: &'a Vm,
    previous: bool,
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.vm.active.set(self.previous);
    }
}

pub struct Budget<'a> {
    vm: &'a Vm,
    previous_entry: (&'static str, u64),
    previous_deadline: i64,
    previous_interrupt: bool,
}

impl Drop for Budget<'_> {
    #[expect(
        unsafe_code,
        reason = "context belongs to this thread and stays alive until Vm::close"
    )]
    fn drop(&mut self) {
        if let Some(context) = self.vm.context.borrow().as_ref() {
            // SAFETY: `context` belongs to this thread and stays alive until `Vm::close`.
            let rt = unsafe { qjs::JS_GetRuntime(context.as_raw().as_ptr()) };
            if self.vm.is_active() {
                self.vm.enforce_gc_threshold_raw(rt);
            } else {
                context.with(|_| self.vm.enforce_gc_threshold_raw(rt));
            }
        }
        let interrupted = self.vm.execution.interrupted.get();
        let outermost = self.previous_deadline == i64::MAX;
        if outermost && interrupted {
            let count = self.vm.budget_overruns.get();
            self.vm.budget_overruns.set(count.saturating_add(1));
        }
        self.vm.execution.interrupted.set(if outermost {
            false
        } else {
            self.previous_interrupt || interrupted
        });
        self.vm.entry.set(self.previous_entry);
        self.vm.execution.deadline.set(self.previous_deadline);
    }
}

pub(crate) fn run_job_batch(
    runtime: &Runtime,
    limit: u32,
    should_abort: impl Fn() -> bool,
    mut failed: impl FnMut(&Ctx<'_>),
) -> Result<JobReport, JobStop> {
    let mut rounds = 0;
    while rounds < limit && !should_abort() && runtime.is_job_pending() {
        match runtime.execute_pending_job() {
            Ok(false) => break,
            Ok(true) => rounds += 1,
            Err(error) => {
                error.0.with(|ctx| failed(&ctx));
                return Err(JobStop::Failed);
            }
        }
    }
    Ok(JobReport {
        ran: rounds,
        pending: runtime.is_job_pending(),
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JobReport {
    pub ran: u32,
    pub pending: bool,
}

/// Take the next ready timer callback and apply the legacy reschedule rule.
///
/// Interval callbacks (`kind == 1`) stay active and move to the next turn.
/// Other kinds run once. The caller invokes the callback outside the timer borrow.
pub fn poll_timer(
    timers: &mut [Timer],
    animation_frame: bool,
    turn: u64,
    mono: i64,
) -> Option<(Saved, Vec<Saved>)> {
    let timer = timers.iter_mut().find(|timer| {
        timer.active
            && (timer.kind == 2) == animation_frame
            && timer.eligible_turn <= turn
            && (animation_frame || timer.due <= mono)
    })?;
    let callback = (timer.function.clone(), timer.extra.clone());
    if timer.kind == 1 {
        timer.due = mono.saturating_add(timer.interval.max(0));
        timer.eligible_turn = turn.saturating_add(1);
    } else {
        timer.active = false;
    }
    Some(callback)
}

//! The single render-thread VM and the references it owns.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use rquickjs::function::Args;
use rquickjs::{Array, Ctx, Function, IntoJs, Object, Persistent, Value};

use javascript::runtime::extension::{exception_text, reactive};

use super::Inner;
use crate::js::{Error, compiler};

mod bindings;
pub(super) mod canvas;
mod dom;
mod drivers;
mod modules;
mod protocol;
mod turns;
pub(super) use canvas::{
    CanvasSession, CanvasStats, begin_shutdown, deliver_errors, finish_shutdown, paint,
};
pub(crate) use modules::{compile_declarations, prepare_compile};

type Saved = Persistent<Value<'static>>;

struct Keymap {
    id: u64,
    node: crate::tree::NodeId,
    bindings: HashMap<String, String>,
}

#[derive(Default)]
struct References {
    routed_counts: [usize; 32],
    routes: HashMap<u64, u128>,
    scroll_thresholds: HashMap<u32, crate::NodeId>,
    shader_ids: std::collections::HashSet<crate::scene::ShaderProgramId>,
    hooks: HashMap<&'static str, Saved>,
    backs: Vec<(u64, Saved)>,
    keymaps: Vec<Keymap>,
    images: HashMap<crate::NodeId, crate::session::ImageObservation>,
    prefetches: HashMap<Arc<str>, Vec<(u64, Saved)>>,
    cache_clears: Vec<(crate::session::ImageCacheScope, Saved)>,
}

pub(super) use javascript::runtime::extension::Timer;

pub(in crate::js::player) struct Host {
    /// The shared VM. Animation frames and UI references stay on this host.
    pub(in crate::js::player) runtime: javascript::runtime::Runtime,
    inner: Rc<Inner>,
    pub(super) ids: Rc<crate::tree::NodeIds>,
    driver_ids: Rc<crate::tree::list::DriverIds>,
    pub(super) ops: RefCell<Vec<crate::tree::ops::Op>>,
    pub(super) interaction: Cell<crate::tree::ops::InteractionTargets>,
    scene_fault: RefCell<Option<String>>,
    turn_depth: Cell<u32>,
    weak: Weak<Host>,
    refs: RefCell<References>,
    roots: RefCell<Vec<(u64, reactive::Owner)>>,
    dom: dom::Dom,
    raf: RefCell<Vec<Timer>>,
    paused: Cell<bool>,
    wants_frame: Cell<bool>,
    halted: Cell<bool>,
    back_enabled: Cell<Option<bool>>,
    closing: Cell<bool>,
}

impl Host {
    pub(super) fn take_node_releases(&self) -> Vec<crate::NodeId> {
        let lists = self.dom.list_releases.take();
        for id in lists {
            self.dom.forget_list(id);
            self.enqueue(crate::tree::ops::Op::ListRelease(id));
        }
        self.dom.take_releases()
    }

    pub(super) fn resources_snapshot(&self) -> javascript::runtime::JsResourcesSnapshot {
        use javascript::runtime::{TimerKind, TimerSnapshot};
        let now = self.runtime.clock_ms();
        let raf = self.raf.borrow();
        self.runtime
            .resources_snapshot(raf.iter().filter(|timer| timer.active).map(|timer| {
                TimerSnapshot {
                    id: timer.id,
                    kind: TimerKind::AnimationFrame,
                    due_in_ms: timer.due.saturating_sub(now),
                    interval_ms: 0,
                }
            }))
    }

    pub(super) fn inner(&self) -> &Inner {
        &self.inner
    }

    pub(super) fn downgrade(&self) -> Weak<Self> {
        Weak::clone(&self.weak)
    }

    fn with_current<R>(&self, ctx: &Ctx<'_>, body: impl FnOnce() -> R) -> R {
        self.runtime.extension().with_current(ctx, body)
    }

    #[cfg(all(test, feature = "gallery-tests"))]
    pub(super) fn reactive_slots(&self) -> usize {
        self.with(|ctx| reactive::slots(&ctx).map_or(0, |(live, _)| live))
    }

    pub(super) fn has_paints(&self) -> bool {
        !self.is_halted() && self.with(|ctx| reactive::has_paints(&ctx).unwrap_or(false))
    }

    pub(in crate::js::player) fn has_deferred(&self) -> bool {
        !self.is_halted() && self.with(|ctx| reactive::has_deferred(&ctx).unwrap_or(false))
    }

    pub(in crate::js::player) fn has_pending_reactive(&self) -> bool {
        !self.is_halted() && self.with(|ctx| reactive::has_pending(&ctx).unwrap_or(false))
    }

    pub(in crate::js::player) fn take_reactive_updates(&self) -> u32 {
        if self.is_halted() {
            return 0;
        }
        self.with(|ctx| reactive::take_flush_count(&ctx).unwrap_or(0))
    }

    pub(super) fn notify_native_edit(&self, id: crate::NodeId, text: &str) {
        if let Err(error) = self.dispatch_input(id.to_raw(), 16, Some(text), None) {
            (self.inner().log)(3, &error);
        }
    }

    pub(super) fn input_config(&self, id: crate::NodeId) -> Option<(bool, bool)> {
        self.with_turn(|ctx| self.finish(&ctx, "input", protocol::input_config(self, &ctx, id)))
            .ok()
            .flatten()
    }

    pub(in crate::js::player) fn is_halted(&self) -> bool {
        self.halted.get()
    }

    pub(in crate::js::player) fn check_exhausted(&self) -> Result<(), String> {
        const MESSAGE: &str = "out of memory";
        if self.is_halted() {
            return Err(self
                .scene_fault
                .borrow()
                .clone()
                .unwrap_or_else(|| MESSAGE.to_owned()));
        }
        let extension = self.runtime.extension();
        if !extension.exhausted() {
            return Ok(());
        }

        self.halted.set(true);
        self.wants_frame.set(false);
        if !extension.diagnostic().message.contains(MESSAGE) {
            extension.record_error(MESSAGE.to_owned(), String::new());
        }
        let mut faults = self.inner.faults.borrow_mut();
        if !faults.iter().any(|fault| fault.message.contains(MESSAGE)) {
            faults.push(crate::session::ScriptFault {
                source: "runtime",
                message: MESSAGE.to_owned(),
                stack: String::new(),
            });
        }
        Err(MESSAGE.to_owned())
    }

    pub(super) fn scene_fault(&self) -> Option<String> {
        self.scene_fault.borrow().clone()
    }

    pub(super) fn halt_scene(&self, error: &crate::Error) {
        let message = format!("scene replay failed: {error}");
        self.scene_fault.replace(Some(message.clone()));
        self.halted.set(true);
        self.wants_frame.set(false);
        self.inner
            .faults
            .borrow_mut()
            .push(crate::session::ScriptFault {
                source: "scene",
                message,
                stack: String::new(),
            });
    }

    #[cfg(test)]
    pub(super) fn verify_topology(&self) {
        self.dom.mirror.borrow().verify(&self.inner.tree.borrow());
    }

    pub(super) fn mark_retired(&self, ids: &[crate::NodeId]) {
        self.dom.mirror.borrow_mut().mark_retired(ids);
    }

    pub(super) fn update_input_baseline(&self, id: crate::NodeId, text: String) {
        dom::node::update_input_baseline(self, id, text);
    }

    fn enter_script(&self) {
        if self.turn_depth.get() == 0 {
            self.interaction
                .set(self.inner.tree.borrow().interaction_targets());
        }
        self.turn_depth.set(self.turn_depth.get() + 1);
    }

    fn leave_script(&self) -> Result<(), String> {
        self.turn_depth.set(self.turn_depth.get() - 1);
        if self.turn_depth.get() == 0
            && let Err(error) = self.commit_pending()
        {
            self.check_exhausted()?;
            return Err(error.to_string());
        }
        Ok(())
    }

    pub(super) fn with_turn<R>(
        &self,
        body: impl for<'js> FnOnce(Ctx<'js>) -> Result<R, String>,
    ) -> Result<R, String> {
        self.check_exhausted()?;
        self.enter_script();
        let result = self.with(body);
        self.leave_script()?;
        self.check_exhausted()?;
        result
    }

    pub(super) fn with<R>(&self, body: impl for<'js> FnOnce(Ctx<'js>) -> R) -> R {
        self.runtime.extension().with(body)
    }
    fn budget(&self, kind: &'static str, id: u64) -> javascript::runtime::extension::Budget<'_> {
        self.runtime.extension().budget(kind, id)
    }
    /// Replace the interrupt label without restarting the turn's deadline.
    fn retarget(&self, kind: &'static str, id: u64) {
        self.runtime.extension().retarget(kind, id);
    }
    pub(super) fn past_deadline(&self) -> bool {
        self.runtime.extension().past_deadline()
    }
    pub(super) fn should_abort(&self) -> bool {
        self.runtime.extension().should_abort()
    }
    fn stash(&self, ctx: &Ctx<'_>, error: rquickjs::Error) {
        self.runtime.extension().stash(ctx, error);
    }
    fn record_fault(&self, source: &'static str, ctx: Option<&Ctx<'_>>) -> String {
        let mut diagnostic = self.runtime.extension().diagnostic();
        if let Some(ctx) = ctx
            && let Ok(Some(hot)) = ctx.globals().get::<_, Option<Object>>("__impasto_hot")
            && let Ok(symbolize) = hot.get::<_, Function>("symbolize")
        {
            match symbolize.call::<_, String>((diagnostic.stack.as_str(),)) {
                Ok(stack) => diagnostic.stack = stack,
                Err(error) if error.is_exception() => {
                    let _ = ctx.catch();
                }
                Err(_) => {}
            }
        }
        let display = super::display_fault(&diagnostic.message, &diagnostic.stack);
        self.inner
            .faults
            .borrow_mut()
            .push(crate::session::ScriptFault {
                source,
                message: diagnostic.message,
                stack: diagnostic.stack,
            });
        display
    }

    fn report(&self, source: &'static str) {
        (self.inner.log)(3, &self.record_fault(source, None));
    }

    pub(super) fn finish<T>(
        &self,
        ctx: &Ctx<'_>,
        source: &'static str,
        result: rquickjs::Result<T>,
    ) -> Result<T, String> {
        if let Err(message) = self.check_exhausted() {
            if ctx.has_exception() {
                drop(ctx.catch());
            }
            return Err(message);
        }
        result.map_err(|error| self.stash_fault(ctx, source, error))
    }

    fn stash_fault(&self, ctx: &Ctx<'_>, source: &'static str, error: rquickjs::Error) -> String {
        self.stash(ctx, error);
        self.record_fault(source, Some(ctx))
    }

    fn call<'js>(
        &self,
        ctx: &Ctx<'js>,
        saved: &Saved,
        values: Vec<Value<'js>>,
    ) -> rquickjs::Result<Value<'js>> {
        if self.is_halted() || self.runtime.extension().exhausted() {
            return Err(rquickjs::Error::Allocation);
        }
        let func = Function::from_value(saved.clone().restore(ctx)?)?;
        let mut args = Args::new(ctx.clone(), values.len());
        args.push_args(values)?;
        let value = func.call_arg(args)?;
        if self.runtime.extension().exhausted() {
            return Err(rquickjs::Error::Allocation);
        }
        Ok(value)
    }
    #[expect(
        unsafe_code,
        reason = "the result transfers its owned reference on this context"
    )]
    fn call_node_listener<'js>(
        &self,
        ctx: &Ctx<'js>,
        callback: &Value<'js>,
        args: Vec<Value<'js>>,
    ) -> rquickjs::Result<Value<'js>> {
        if self.is_halted() || self.runtime.extension().exhausted() {
            return Err(rquickjs::Error::Allocation);
        }
        let context = dom::raw::Context::from_ctx(ctx);
        let mut raw_args: Vec<_> = args.iter().map(Value::as_raw).collect();
        let result = context.call(
            callback.as_raw(),
            rquickjs::qjs::JS_UNDEFINED,
            &mut raw_args,
        )?;
        if self.runtime.extension().exhausted() {
            return Err(rquickjs::Error::Allocation);
        }
        // SAFETY: the result transfers its owned reference on this context.
        Ok(unsafe { Value::from_raw(ctx.clone(), result.take()) })
    }

    fn listener_result(
        &self,
        ctx: &Ctx<'_>,
        result: rquickjs::Result<Value<'_>>,
        source: &'static str,
    ) -> Result<(), String> {
        if self.runtime.extension().exhausted() {
            return self.finish(ctx, source, result).map(|_| ());
        }
        match result {
            Ok(_) => Ok(()),
            Err(error) => {
                self.stash(ctx, error);
                self.report("listener");
                Ok(())
            }
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn devtools_eval(&self, expression: &str) -> Result<String, String> {
        let _budget = self.budget("console", 0);
        let source = format!(
            "((value) => {{ if (typeof value === 'string') return value.slice(0, 32768);              try {{ const json = JSON.stringify(value, null, 2); if (json !== undefined) return json.slice(0, 32768); }} catch {{}}              return String(value).slice(0, 32768); }})(({expression}\n))"
        );
        self.with_turn(|ctx| {
            let mut options = rquickjs::context::EvalOptions::default();
            options.filename = Some("<devtools console>".to_owned());
            self.finish(
                &ctx,
                "console",
                ctx.eval_with_options::<String, _>(source, options),
            )
        })
    }

    fn eval(&self, source: &[u8], name: &str, module: bool) -> Result<(), Error> {
        self.check_exhausted().map_err(Error::Script)?;
        let _budget = self.budget("eval", 0);
        let promise = self
            .with_turn(|ctx| {
                let result = if module {
                    rquickjs::Module::evaluate(ctx.clone(), name, source)
                        .map(|p| Some(Persistent::save(&ctx, p)))
                } else {
                    let mut options = rquickjs::context::EvalOptions::default();
                    options.filename = Some(name.to_owned());
                    ctx.eval_with_options::<(), _>(source, options)
                        .map(|()| None)
                };
                self.finish(&ctx, "eval", result)
            })
            .map_err(Error::Script)?;
        self.drain()?;
        if let Some(promise) = promise {
            self.with_turn(|ctx| {
                let result = promise
                    .restore(&ctx)
                    .and_then(|promise| promise.result::<()>().unwrap_or(Ok(())));
                self.finish(&ctx, "eval", result)
            })
            .map_err(Error::Script)?;
        }
        self.check_exhausted().map_err(Error::Script)
    }
    fn script_error(&self) -> Error {
        let diagnostic = self.runtime.extension().diagnostic();
        Error::Script(super::display_fault(&diagnostic.message, &diagnostic.stack))
    }
    pub(super) fn drain(&self) -> Result<(), Error> {
        self.check_exhausted().map_err(Error::Script)?;
        let _budget = self.budget("jobs", 0);
        self.enter_script();
        let checkpoint = self.runtime.checkpoint(|ctx| {
            if self.runtime.extension().exhausted() {
                drop(ctx.catch());
            } else {
                self.stash(ctx, rquickjs::Error::Exception);
            }
        });
        self.leave_script().map_err(Error::Script)?;
        if let Err(stop) = checkpoint {
            self.check_exhausted().map_err(Error::Script)?;
            if stop == javascript::runtime::extension::JobStop::Limit {
                self.runtime
                    .extension()
                    .record_error("quickjs job round limit".to_owned(), String::new());
            }
            return Err(self.script_error());
        }
        self.enter_script();
        self.with(|ctx| {
            for reason in self.runtime.extension().take_rejections() {
                if self.runtime.extension().exhausted() {
                    break;
                }
                if let Ok(reason) = reason.restore(&ctx) {
                    let (message, stack) = exception_text(&ctx, reason);
                    let message = format!(
                        "unhandled rejection: {}",
                        super::display_fault(&message, &stack)
                    );
                    self.inner()
                        .faults
                        .borrow_mut()
                        .push(crate::session::ScriptFault {
                            source: "rejection",
                            message: message.clone(),
                            stack,
                        });
                    if let Ok(hook) = ctx.globals().get::<_, Function>("__reportUnhandled") {
                        let _ = hook.call::<_, ()>((message.clone(),));
                        if ctx.has_exception() {
                            drop(ctx.catch());
                        }
                    }
                    (self.inner().log)(3, &message);
                }
            }
        });
        self.leave_script().map_err(Error::Script)?;
        self.check_exhausted().map_err(Error::Script)
    }
}

fn type_error(ctx: &Ctx<'_>, message: &str) -> rquickjs::Error {
    rquickjs::Exception::throw_type(ctx, message)
}

pub(super) fn array_len(
    ctx: &Ctx<'_>,
    array: &Array<'_>,
    limit: usize,
    message: &str,
) -> rquickjs::Result<usize> {
    let length: f64 = array.as_object().get("length")?;
    if !length.is_finite() || length < 0.0 || length > limit as f64 {
        return Err(rquickjs::Exception::throw_range(ctx, message));
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounds verified against [0, limit] before casting"
    )]
    Ok(length as usize)
}
/// Source text, or bytecode the caller has already promised came from `compile`.
pub(in crate::js::player) enum ProgramKind<'a> {
    Source(&'a [u8]),
    Trusted(javascript::runtime::TrustedBytecode<'a>),
}

fn trace_user_timing(entry: javascript::runtime::UserTiming<'_>) {
    let now = std::time::Instant::now();
    let Some(age) = now.checked_duration_since(entry.start) else {
        return;
    };
    let Some(duration) = entry.end.checked_duration_since(entry.start) else {
        return;
    };
    if entry.end > now {
        return;
    }
    let age_ns = u64::try_from(age.as_nanos()).unwrap_or(u64::MAX);
    match entry.kind {
        javascript::runtime::UserTimingKind::Mark => tracing::event!(
            name: "performance_mark", target: "impasto::user_timing", tracing::Level::DEBUG,
            trace_event = true, queue = "ui", label = entry.name, age_ns, kind = "mark"
        ),
        javascript::runtime::UserTimingKind::Measure => {
            let duration_ns = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
            tracing::event!(name: "performance_measure", target: "impasto::user_timing", tracing::Level::DEBUG,
                trace_event = true, queue = "ui", label = entry.name, age_ns, duration_ns, kind = "measure");
        }
    }
}

pub(in crate::js::player) struct JsVm {
    live_sampling: Cell<bool>,
    live_samples: RefCell<Vec<javascript::runtime::StackSample>>,
    pub(super) host: Rc<Host>,
}
impl JsVm {
    pub(super) fn apply_source_patch(&self, source: &str) -> Result<bool, String> {
        let Some(state) = source.strip_prefix("// impasto:hot-patch/1\n") else {
            return Ok(false);
        };
        let _budget = self.host.budget("source patch", 0);
        let applied = self.host.with_turn(|ctx| {
            let hot = ctx.globals().get::<_, Option<Object>>("__impasto_hot");
            let result = hot.and_then(|hot| {
                let Some(hot) = hot else {
                    return Ok(false);
                };
                let update: Function = hot.get("patch")?;
                let state = ctx.json_parse(state)?;
                update.call((rquickjs::function::This(hot), state))
            });
            self.host.finish(&ctx, "source patch", result)
        })?;
        if !applied {
            return Err("development patch does not match the running module graph".to_owned());
        }
        Ok(applied)
    }

    pub(super) fn set_sampler(&self, config: javascript::runtime::SamplerConfig) -> bool {
        let applied = self.host.runtime.set_sampler_config(config);
        self.live_sampling.set(applied && config.enabled);
        if !self.live_sampling.get() {
            self.live_samples.borrow_mut().clear();
        }
        applied
    }

    pub(super) fn take_live_samples(&self) -> Vec<javascript::runtime::StackSample> {
        std::mem::take(&mut *self.live_samples.borrow_mut())
    }

    pub(super) fn record_stack_samples(&self) {
        for sample in self.host.runtime.take_stack_samples() {
            let age_ns = u64::try_from(sample.at.elapsed().as_nanos()).unwrap_or(u64::MAX);
            tracing::event!(name: "js_stack_sample", target: "impasto::js_profile",
                tracing::Level::TRACE, trace_event = true, queue = "ui", age_ns,
                js_entry = sample.entry, js_stack = sample.stack.as_str());
            if self.live_sampling.get() {
                let mut live = self.live_samples.borrow_mut();
                if live.len() < 512 {
                    live.push(sample);
                }
            }
        }
    }

    pub(super) fn new(
        inner: Rc<Inner>,
        app_dir: Option<&str>,
        development: bool,
    ) -> Result<Self, Error> {
        let log = Rc::clone(&inner.log);
        let mut builder = javascript::runtime::Runtime::builder()
            .log(move |level, text| log(level, text))
            .user_timing(trace_user_timing)
            .stack_sampling(|| {
                tracing::event_enabled!(
                    target: "impasto::js_profile", tracing::Level::TRACE, trace_event
                )
            });
        if let Some(clock) = &inner.config.transport_clock {
            builder = builder.transport_clock(Arc::clone(clock));
        }
        builder = builder.limits(execution_limits(inner.config.script_execution, development));
        let runtime = builder.build_unstarted().map_err(|_| Error::Runtime)?;
        let (ids, driver_ids) = {
            let tree = inner.tree.borrow();
            (tree.node_ids(), tree.drivers.ids())
        };
        let host = Rc::new_cyclic(|weak| Host {
            runtime,
            inner,
            ids,
            driver_ids,
            ops: RefCell::default(),
            interaction: Cell::default(),
            scene_fault: RefCell::default(),
            turn_depth: Cell::new(0),
            weak: Weak::clone(weak),
            refs: RefCell::new(References::default()),
            roots: RefCell::default(),
            dom: dom::Dom::default(),
            raf: RefCell::new(Vec::new()),
            paused: Cell::new(false),
            wants_frame: Cell::new(false),
            halted: Cell::new(false),
            back_enabled: Cell::new(None),
            closing: Cell::new(false),
        });
        host.runtime
            .extension()
            .install_loader(
                modules::AppResolver::new(app_dir, Arc::clone(&host.inner.config.registry)),
                modules::AppLoader::new(app_dir, Arc::clone(&host.inner.config.registry)),
            )
            .map_err(|_| Error::Runtime)?;
        Ok(Self {
            host,
            live_sampling: Cell::new(false),
            live_samples: RefCell::default(),
        })
    }

    pub(super) fn install(&self) -> Result<(), Error> {
        self.host.with(|ctx| {
            #[expect(
                unsafe_code,
                reason = "bind the thread-owned Host to its QuickJS context"
            )]
            // SAFETY: self.host owns the Host on this thread. prepare_shutdown clears
            // the slot before self.host drops, and readers only take shared access.
            unsafe { reactive::set_host_slot::<Host>(&ctx, Rc::as_ptr(&self.host).cast_mut()) }
                .map_err(|_| Error::Runtime)?;
            reactive::set_flush_mode(&ctx, reactive::FlushMode::HostScheduled)
                .map_err(|_| Error::Runtime)?;
            dom::install(&self.host, &ctx).map_err(|_| Error::Runtime)?;
            bindings::install(&self.host, &ctx).map_err(|error| {
                self.host.stash(&ctx, error);
                self.host.script_error()
            })
        })?;
        let profile = javascript::standard::StandardProfile;
        {
            let _budget = self.host.budget("eval", 0);
            self.host.with(|ctx| {
                javascript::runtime::extension::install_web(&ctx, profile).map_err(|error| {
                    self.host.stash(&ctx, error);
                    self.host.script_error()
                })
            })?;
            self.host.drain()?;
        }
        self.host.runtime.finish_installation();
        Ok(())
    }

    pub(super) fn start(&self, program: ProgramKind<'_>, name: &str) -> Result<(), Error> {
        match program {
            ProgramKind::Trusted(bytecode) => {
                let _budget = self.host.budget("eval", 0);
                self.host.check_exhausted().map_err(Error::Script)?;
                self.host.enter_script();
                let promise = self.host.runtime.load_trusted(bytecode);
                self.host.leave_script().map_err(Error::Script)?;
                self.host.check_exhausted().map_err(Error::Script)?;
                let promise = promise.map_err(compiler::map_bytecode)?;
                self.host.drain()?;
                if let Some(promise) = promise {
                    self.host
                        .with_turn(|ctx| {
                            let result = promise
                                .restore(&ctx)
                                .and_then(|promise| promise.result::<()>().unwrap_or(Ok(())));
                            self.host.finish(&ctx, "eval", result)
                        })
                        .map_err(Error::Script)?;
                }
            }
            ProgramKind::Source(source) => {
                // Module detection uses the engine parser; bootstrap scripts always use global mode.
                let module = javascript::runtime::extension::is_module(source);
                self.host.eval(source, name, module)?;
            }
        }
        self.host.drain()?;
        self.host.run_updates().map_err(Error::Script)?;
        if self.host.jobs_pending() {
            self.host.drain()?;
            self.host.run_updates().map_err(Error::Script)?;
        }
        let _ = self.host.take_reactive_updates();
        Ok(())
    }
    pub(super) fn drain_local_io(&self) {
        if self.host.check_exhausted().is_ok() {
            self.host.enter_script();
            self.host.runtime.drain_local_io(|_error| {});
            let _ = self.host.leave_script();
        }
    }

    pub(super) fn deliver_event(&self, event: crate::session::IoEvent) {
        if self.host.check_exhausted().is_err() {
            return;
        }
        if let crate::session::IoEvent::Host(event) = event {
            self.emit_host_event(event);
            return;
        }
        self.host.enter_script();
        let _ = self.host.runtime.deliver_event(event);
        let _ = self.host.leave_script();
    }

    pub(super) fn deliver_routed(&self, delivery: crate::session::Delivery) {
        if self.host.check_exhausted().is_err() {
            return;
        }
        if delivery.runtime == self.host.runtime.key()
            && let crate::session::IoEvent::Host(event) = delivery.event
        {
            self.emit_host_event(event);
            return;
        }
        self.host.enter_script();
        let _ = self.host.runtime.deliver_routed(delivery);
        let _ = self.host.leave_script();
    }

    pub(super) fn emit_host_event(&self, event: javascript::host::HostEvent) {
        if self.host.check_exhausted().is_err() {
            return;
        }
        self.host.enter_script();
        let _ = self.host.runtime.emit_host_event(event, |ctx, _error| {
            if ctx.has_exception() {
                drop(ctx.catch());
            }
            !self.host.runtime.extension().exhausted()
        });
        let _ = self.host.leave_script();
    }

    fn prepare_shutdown(&self) {
        if self.host.closing.get() {
            return;
        }
        self.host.closing.set(true);
        // Close leases before owner cleanup so recorders can refund against a live budget.
        begin_shutdown(self.host.inner());
        self.host.with(|ctx| {
            let _budget = self.host.budget("reactive", 0);
            let roots = self.host.roots.take();
            for (_, root) in roots {
                let _ = reactive::dispose_owner(&ctx, root);
                if ctx.has_exception() {
                    drop(ctx.catch());
                }
            }
            if ctx.has_exception() {
                drop(ctx.catch());
            }
            self.host.runtime.begin_shutdown();
            finish_shutdown(&self.host);
            self.host.dom.clear(&ctx);
            self.host.raf.borrow_mut().clear();
            *self.host.refs.borrow_mut() = References::default();
            let _ = reactive::clear_host_slot(&ctx);
        });
    }
}

impl Drop for JsVm {
    fn drop(&mut self) {
        self.prepare_shutdown();
        // Runtime drops before Inner, so native class finalizers can still release resources.
    }
}

#[expect(
    unsafe_code,
    reason = "the slot is set from JsVm's Rc on its owning thread and cleared before that Rc drops"
)]
fn host_from_ctx(ctx: &Ctx<'_>) -> rquickjs::Result<Rc<Host>> {
    let pointer = reactive::host_slot::<Host>(ctx);
    if pointer.is_null() {
        return Err(type_error(ctx, "session is closed"));
    }
    // SAFETY: the slot is set from JsVm's Rc on its owning thread and cleared before that Rc drops.
    let host = unsafe { &*pointer };
    host.weak
        .upgrade()
        .ok_or_else(|| type_error(ctx, "session is closed"))
}

pub(in crate::js::player) fn execution_limits(
    mode: crate::session::ScriptExecution,
    development: bool,
) -> javascript::runtime::RuntimeLimits {
    use crate::session::ScriptExecution;
    use javascript::runtime::RuntimeLimits;
    let mut limits = match mode {
        ScriptExecution::DedicatedUi => RuntimeLimits {
            heap_bytes: 128 << 20,
            eval_budget_ms: 1_000,
            callback_budget_ms: 128,
            ..Default::default()
        },
        ScriptExecution::PlatformUi => RuntimeLimits {
            heap_bytes: 128 << 20,
            eval_budget_ms: 500,
            callback_budget_ms: 128,
            ..Default::default()
        },
        ScriptExecution::HeadlessTest => RuntimeLimits {
            heap_bytes: 128 << 20,
            eval_budget_ms: 5_000,
            callback_budget_ms: 5_000,
            job_batch: 256,
            ..Default::default()
        },
    };
    if development {
        // Source factories initialize their dependency graph on the first
        // turn. The frame callback limit remains the host's normal limit.
        limits.eval_budget_ms = 5_000;
    }
    limits
}

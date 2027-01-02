//! The single render-thread VM and the references it owns.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use crate::runtime::extension::{exception_text, reactive};
use crate::runtime::js::{
    self, Args, Array, Ctx, EvalOptions, Exception, Function, IntoJs, Object, This, Value,
};
use crate::runtime::kernel::{self, GcRoot};

use super::Inner;
use crate::session::{Error, compiler};

mod bindings;
pub(super) mod canvas;
mod dom;
#[cfg(test)]
pub(crate) use dom::{
    test_last_reclaimed_key_slots, test_set_fail_key_edge_at, test_set_fail_stage_edge,
    test_set_fail_stage3_diff, test_take_stage3_publish_log,
};
mod drivers;
mod modules;
mod protocol;
mod routed_event;
mod turns;
pub(super) use canvas::{
    CanvasSession, CanvasStats, begin_shutdown, deliver_errors, finish_shutdown, paint,
};
pub(crate) use modules::compile_declarations;
#[cfg(test)]
pub(crate) use modules::declared_prop_and_gesture_names;

type Saved = GcRoot;

pub(super) enum RetiredIds<'a> {
    Small(&'a [u64]),
    Large(rustc_hash::FxHashSet<u64>),
}

impl<'a> RetiredIds<'a> {
    const SMALL_THRESHOLD: usize = 8;

    pub(super) fn new(ids: &'a [u64]) -> Self {
        if ids.len() <= Self::SMALL_THRESHOLD {
            Self::Small(ids)
        } else {
            Self::Large(ids.iter().copied().collect())
        }
    }

    #[inline]
    pub(super) fn contains(&self, id: u64) -> bool {
        match self {
            Self::Small(slice) => slice.contains(&id),
            Self::Large(set) => set.contains(&id),
        }
    }
}

pub(super) struct RafTimer {
    pub(super) id: u64,
    pub(super) eligible_turn: u64,
    pub(super) function: Option<GcRoot>,
    pub(super) active: bool,
}

#[derive(Default)]
pub(super) struct RafQueue {
    entries: Vec<RafTimer>,
    by_id: rustc_hash::FxHashMap<u64, usize>,
    scan_cursor: usize,
    active_count: usize,
}

impl RafQueue {
    pub(super) fn schedule(&mut self, id: u64, eligible_turn: u64, function: GcRoot) {
        let index = self.entries.len();
        self.entries.push(RafTimer {
            id,
            eligible_turn,
            function: Some(function),
            active: true,
        });
        self.by_id.insert(id, index);
        self.active_count += 1;
    }

    pub(super) fn cancel(&mut self, id: u64) -> Option<GcRoot> {
        let index = self.by_id.remove(&id)?;
        let entry = self.entries.get_mut(index)?;
        if !entry.active {
            return None;
        }
        entry.active = false;
        self.active_count -= 1;
        let dropped = entry.function.take();
        if self.active_count == 0 {
            self.entries.clear();
            self.by_id.clear();
            self.scan_cursor = 0;
        }
        dropped
    }

    pub(super) fn begin_drain(&mut self) {
        self.scan_cursor = 0;
    }

    pub(super) fn poll_due(&mut self, turn: u64) -> Option<GcRoot> {
        while self.scan_cursor < self.entries.len() {
            let index = self.scan_cursor;
            self.scan_cursor += 1;
            let entry = &mut self.entries[index];
            if !entry.active {
                continue;
            }
            if entry.eligible_turn <= turn {
                entry.active = false;
                self.active_count -= 1;
                self.by_id.remove(&entry.id);
                return entry.function.take();
            }
        }
        None
    }

    pub(super) fn compact(&mut self) {
        self.scan_cursor = 0;
        if self.active_count == 0 {
            self.entries.clear();
            self.by_id.clear();
            return;
        }
        if self.entries.len() == self.active_count {
            return;
        }
        self.entries.retain(|entry| entry.active);
        self.by_id.clear();
        for (index, entry) in self.entries.iter().enumerate() {
            self.by_id.insert(entry.id, index);
        }
    }

    #[inline]
    pub(super) fn has_active(&self) -> bool {
        self.active_count > 0
    }

    pub(super) fn active_entries(&self) -> impl Iterator<Item = &RafTimer> {
        self.entries.iter().filter(|timer| timer.active)
    }

    pub(super) fn clear(&mut self) -> Vec<RafTimer> {
        self.by_id.clear();
        self.scan_cursor = 0;
        self.active_count = 0;
        std::mem::take(&mut self.entries)
    }
}

struct Keymap {
    id: u64,
    node: impasto::ui::tree::NodeId,
    bindings: HashMap<String, String>,
}

#[derive(Default)]
struct EventRouter {
    routed_counts: [usize; impasto::ui::input::EventKind::COUNT],
    routes: HashMap<u64, u128>,
    scroll_thresholds: HashMap<u32, impasto::ui::NodeId>,
    keymaps: Vec<Keymap>,
}

#[derive(Default)]
struct ImagePipeline {
    observations: HashMap<impasto::ui::NodeId, impasto::session::ImageObservation>,
    prefetches: HashMap<Arc<str>, Vec<(u64, Saved)>>,
    cache_clears: Vec<(impasto::session::ImageCacheScope, Saved)>,
}

#[derive(Default)]
struct NavigationHooks {
    hooks: HashMap<&'static str, Saved>,
    backs: Vec<(u64, Saved)>,
}

#[derive(Default)]
struct ShaderRegistry {
    ids: std::collections::HashSet<impasto::ui::scene::ShaderProgramId>,
}

pub(in crate::session::player) struct Host {
    /// The shared VM. Animation frames and UI references stay on this host.
    pub(in crate::session::player) runtime: crate::runtime::Runtime,
    inner: Rc<Inner>,
    driver_ids: Rc<impasto::ui::tree::list::DriverIds>,
    pub(super) ops: RefCell<Vec<impasto::ui::tree::ops::Op>>,
    scene_fault: RefCell<Option<String>>,
    turn_depth: Cell<u32>,
    weak: Weak<Host>,
    events: RefCell<EventRouter>,
    images: RefCell<ImagePipeline>,
    nav: RefCell<NavigationHooks>,
    shaders: RefCell<ShaderRegistry>,
    roots: RefCell<Vec<(u64, reactive::Owner)>>,
    dom: dom::Dom,
    raf: RefCell<RafQueue>,
    wants_frame: Cell<bool>,
    halted: Cell<bool>,
    back_enabled: Cell<Option<bool>>,
    frame_rate_policy: Cell<Option<impasto::session::FrameRatePolicy>>,
    frame_rate_requests: RefCell<Vec<(u64, impasto::session::FrameRatePolicy)>>,
    closing: Cell<bool>,
}

impl Host {
    pub(in crate::session::player) fn is_paused(&self) -> bool {
        self.inner.paused.get()
    }

    pub(super) fn take_node_releases(&self) -> Vec<impasto::ui::NodeId> {
        let lists = self.dom.list_releases.take();
        for id in lists {
            self.dom.forget_list(id);
            self.enqueue(impasto::ui::tree::ops::Op::ListRelease(id));
        }
        self.dom.take_releases()
    }

    pub(super) fn resources_snapshot(&self) -> crate::runtime::JsResourcesSnapshot {
        use crate::runtime::{TimerKind, TimerSnapshot};
        let raf = self.raf.borrow();
        self.runtime
            .resources_snapshot(raf.active_entries().map(|timer| TimerSnapshot {
                id: timer.id,
                kind: TimerKind::AnimationFrame,
                due_in_ms: 0,
                interval_ms: 0,
            }))
    }

    pub(super) fn inner(&self) -> &Inner {
        &self.inner
    }

    pub(super) fn downgrade(&self) -> Weak<Self> {
        Weak::clone(&self.weak)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(in crate::session::player) fn pending_timeline_resolvers(&self) -> usize {
        self.dom.timeline_resolvers.borrow().len()
    }

    pub(super) fn with_current<R>(
        &self,
        ctx: &Ctx<'_>,
        body: impl FnOnce() -> js::Result<R>,
    ) -> js::Result<R> {
        self.runtime.extension().with_current(ctx, body)?
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn reactive_slots(&self) -> usize {
        self.with(|ctx| reactive::slots(&ctx).map_or(0, |(live, _)| live))
    }

    pub(super) fn has_paints(&self) -> bool {
        !self.is_halted() && self.with(|ctx| reactive::has_paints(&ctx).unwrap_or(false))
    }

    pub(in crate::session::player) fn has_deferred(&self) -> bool {
        !self.is_halted() && self.with(|ctx| reactive::has_deferred(&ctx).unwrap_or(false))
    }

    pub(in crate::session::player) fn has_pending_reactive(&self) -> bool {
        !self.is_halted() && self.with(|ctx| reactive::has_pending(&ctx).unwrap_or(false))
    }

    pub(in crate::session::player) fn take_reactive_updates(&self) -> u32 {
        if self.is_halted() {
            return 0;
        }
        self.with(|ctx| reactive::take_flush_count(&ctx).unwrap_or(0))
    }

    pub(super) fn notify_native_edit(&self, id: impasto::ui::NodeId, text: &str) {
        if let Err(error) = self.dispatch_input(
            id.to_raw(),
            impasto::ui::input::EventKind::TextReplaced,
            Some(text),
            None,
        ) {
            (self.inner().log)(3, &error);
        }
    }

    pub(super) fn input_config(&self, id: impasto::ui::NodeId) -> Option<(bool, bool)> {
        self.with_turn(|ctx| self.finish(&ctx, "input", protocol::input_config(self, &ctx, id)))
            .ok()
            .flatten()
    }

    pub(in crate::session::player) fn is_halted(&self) -> bool {
        self.halted.get()
    }

    pub(in crate::session::player) fn check_exhausted(&self) -> Result<(), String> {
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
            faults.push(impasto::session::ScriptFault {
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

    pub(super) fn halt_scene(&self, error: &impasto::ui::Error) {
        let message = format!("scene replay failed: {error}");
        self.scene_fault.replace(Some(message.clone()));
        self.halted.set(true);
        self.wants_frame.set(false);
        self.inner
            .faults
            .borrow_mut()
            .push(impasto::session::ScriptFault {
                source: "scene",
                message,
                stack: String::new(),
            });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn verify_topology(&self) {
        self.with(|ctx| dom::node::verify_topology(self, &ctx));
    }

    pub(super) fn update_input_baseline(&self, id: impasto::ui::NodeId, text: String) {
        dom::node::update_input_baseline(self, id, text);
    }

    pub(super) fn enter_turn(&self) -> TurnGuard<'_> {
        self.turn_depth.set(self.turn_depth.get() + 1);
        TurnGuard(Some(self))
    }

    pub(super) fn with_turn<R>(
        &self,
        body: impl for<'js> FnOnce(Ctx<'js>) -> Result<R, String>,
    ) -> Result<R, String> {
        self.check_exhausted()?;
        let guard = self.enter_turn();
        let result = self.with(body);
        guard.finish()?;
        self.check_exhausted()?;
        result
    }

    pub(super) fn with<R>(&self, body: impl for<'js> FnOnce(Ctx<'js>) -> R) -> R {
        self.runtime.extension().with(body)
    }
    fn budget(&self, kind: &'static str, id: u64) -> crate::runtime::extension::Budget<'_> {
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
    fn stash(&self, ctx: &Ctx<'_>, error: js::Error) {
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
            .push(impasto::session::ScriptFault {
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
        result: js::Result<T>,
    ) -> Result<T, String> {
        if let Err(message) = self.check_exhausted() {
            if ctx.has_exception() {
                drop(ctx.catch());
            }
            return Err(message);
        }
        result.map_err(|error| self.stash_fault(ctx, source, error))
    }

    fn stash_fault(&self, ctx: &Ctx<'_>, source: &'static str, error: js::Error) -> String {
        self.stash(ctx, error);
        self.record_fault(source, Some(ctx))
    }

    fn call<'js>(
        &self,
        ctx: &Ctx<'js>,
        saved: &Saved,
        values: Vec<Value<'js>>,
    ) -> js::Result<Value<'js>> {
        if self.is_halted() || self.runtime.extension().exhausted() {
            return Err(js::Error::Allocation);
        }
        let func = Function::from_value(saved.restore(ctx)?)?;
        let mut args = Args::new(ctx.clone(), values.len());
        args.push_args(values)?;
        let value = func.call_arg(args)?;
        if self.runtime.extension().exhausted() {
            return Err(js::Error::Allocation);
        }
        Ok(value)
    }

    fn call_node_listener<'js>(
        &self,
        ctx: &Ctx<'js>,
        callback: &Value<'js>,
        values: Vec<Value<'js>>,
    ) -> js::Result<Value<'js>> {
        if self.is_halted() || self.runtime.extension().exhausted() {
            return Err(js::Error::Allocation);
        }
        let func = Function::from_value(callback.clone())?;
        let mut args = Args::new(ctx.clone(), values.len());
        args.push_args(values)?;
        let value = func.call_arg(args)?;
        if self.runtime.extension().exhausted() {
            return Err(js::Error::Allocation);
        }
        Ok(value)
    }

    fn listener_result(
        &self,
        ctx: &Ctx<'_>,
        result: js::Result<Value<'_>>,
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
            let mut options = EvalOptions::default();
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
                    kernel::eval_module(&ctx, name, source).map(Some)
                } else {
                    let mut options = EvalOptions::default();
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
                let result = kernel::check_promise(&ctx, &promise);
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
        let guard = self.enter_turn();
        let checkpoint = self.runtime.checkpoint(|ctx| {
            if self.runtime.extension().exhausted() {
                drop(ctx.catch());
            } else {
                self.stash(ctx, js::Error::Exception);
            }
        });
        guard.finish().map_err(Error::Script)?;
        if let Err(stop) = checkpoint {
            self.check_exhausted().map_err(Error::Script)?;
            if stop == crate::runtime::extension::JobStop::Limit {
                self.runtime
                    .extension()
                    .record_error("quickjs job round limit".to_owned(), String::new());
            }
            return Err(self.script_error());
        }
        let guard = self.enter_turn();
        self.with(|ctx| {
            for reason in self.runtime.extension().take_rejection_values(&ctx) {
                if self.runtime.extension().exhausted() {
                    break;
                }
                let (message, stack) = exception_text(&ctx, reason);
                let message = format!(
                    "unhandled rejection: {}",
                    super::display_fault(&message, &stack)
                );
                self.inner()
                    .faults
                    .borrow_mut()
                    .push(impasto::session::ScriptFault {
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
        });
        guard.finish().map_err(Error::Script)?;
        self.check_exhausted().map_err(Error::Script)
    }
}

pub(super) struct TurnGuard<'a>(Option<&'a Host>);

impl TurnGuard<'_> {
    pub(super) fn finish(mut self) -> Result<(), String> {
        let Some(host) = self.0.take() else {
            return Ok(());
        };
        let depth = host.turn_depth.get().saturating_sub(1);
        host.turn_depth.set(depth);
        if depth == 0
            && !host.closing.get()
            && let Err(error) = host.commit_pending()
        {
            host.check_exhausted()?;
            return Err(error.to_string());
        }
        Ok(())
    }
}

impl Drop for TurnGuard<'_> {
    fn drop(&mut self) {
        if let Some(host) = self.0.take() {
            host.turn_depth.set(host.turn_depth.get().saturating_sub(1));
        }
    }
}

fn type_error(ctx: &Ctx<'_>, message: &str) -> js::Error {
    Exception::throw_type(ctx, message)
}

pub(super) fn array_len(
    ctx: &Ctx<'_>,
    array: &Array<'_>,
    limit: usize,
    message: &str,
) -> js::Result<usize> {
    let length: f64 = array.as_object().get("length")?;
    if !length.is_finite() || length < 0.0 || length > limit as f64 {
        return Err(Exception::throw_range(ctx, message));
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "bounds verified against [0, limit] before casting"
    )]
    Ok(length as usize)
}
/// Source text, or bytecode the caller has already promised came from `compile`.
pub(in crate::session::player) enum ProgramKind<'a> {
    Source(&'a [u8]),
    Trusted(crate::runtime::TrustedBytecode<'a>),
}

fn trace_user_timing(entry: crate::runtime::UserTiming<'_>) {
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
        crate::runtime::UserTimingKind::Mark => tracing::event!(
            name: "performance_mark", target: "impasto::user_timing", tracing::Level::DEBUG,
            trace_event = true, queue = "ui", label = entry.name, age_ns, kind = "mark"
        ),
        crate::runtime::UserTimingKind::Measure => {
            let duration_ns = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
            tracing::event!(name: "performance_measure", target: "impasto::user_timing", tracing::Level::DEBUG,
                trace_event = true, queue = "ui", label = entry.name, age_ns, duration_ns, kind = "measure");
        }
    }
}

pub(in crate::session::player) struct JsVm {
    live_sampling: Cell<bool>,
    live_samples: RefCell<Vec<crate::runtime::StackSample>>,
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
                update.call((This(hot), state))
            });
            self.host.finish(&ctx, "source patch", result)
        })?;
        if !applied {
            return Err("development patch does not match the running module graph".to_owned());
        }
        Ok(applied)
    }

    pub(super) fn set_sampler(&self, config: crate::runtime::SamplerConfig) -> bool {
        let applied = self.host.runtime.set_sampler_config(config);
        self.live_sampling.set(applied && config.enabled);
        if !self.live_sampling.get() {
            self.live_samples.borrow_mut().clear();
        }
        applied
    }

    pub(super) fn take_live_samples(&self) -> Vec<crate::runtime::StackSample> {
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
        let mut builder = crate::runtime::Runtime::builder()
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
        let driver_ids = inner.tree.borrow().drivers.ids();
        let host = Rc::new_cyclic(|weak| Host {
            runtime,
            inner,
            driver_ids,
            ops: RefCell::default(),
            scene_fault: RefCell::default(),
            turn_depth: Cell::new(0),
            weak: Weak::clone(weak),
            events: RefCell::default(),
            images: RefCell::default(),
            nav: RefCell::default(),
            shaders: RefCell::default(),
            roots: RefCell::default(),
            dom: dom::Dom::default(),
            raf: RefCell::new(RafQueue::default()),
            wants_frame: Cell::new(false),
            halted: Cell::new(false),
            back_enabled: Cell::new(None),
            frame_rate_policy: Cell::new(None),
            frame_rate_requests: RefCell::new(Vec::new()),
            closing: Cell::new(false),
        });
        kernel::install_loader(
            host.runtime.extension(),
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
            kernel::install_host(&ctx, &self.host).map_err(|_| Error::Runtime)?;
            reactive::set_flush_mode(&ctx, reactive::FlushMode::HostScheduled)
                .map_err(|_| Error::Runtime)?;
            dom::install(&self.host, &ctx).map_err(|_| Error::Runtime)?;
            routed_event::install_routed_event_class(&ctx).map_err(|_| Error::Runtime)?;
            bindings::install(&self.host, &ctx).map_err(|error| {
                self.host.stash(&ctx, error);
                self.host.script_error()
            })
        })?;
        let profile = crate::standard::StandardProfile;
        {
            let _budget = self.host.budget("eval", 0);
            self.host.with(|ctx| {
                crate::runtime::extension::install_web(&ctx, profile).map_err(|error| {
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
                let guard = self.host.enter_turn();
                let promise = self.host.runtime.load_trusted_root(bytecode);
                guard.finish().map_err(Error::Script)?;
                self.host.check_exhausted().map_err(Error::Script)?;
                let promise = promise.map_err(compiler::map_bytecode)?;
                self.host.drain()?;
                if let Some(promise) = promise {
                    self.host
                        .with_turn(|ctx| {
                            let result = kernel::check_promise(&ctx, &promise);
                            self.host.finish(&ctx, "eval", result)
                        })
                        .map_err(Error::Script)?;
                }
            }
            ProgramKind::Source(source) => {
                // Module detection uses the engine parser; bootstrap scripts always use global mode.
                let module = crate::runtime::extension::is_module(source);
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
            let guard = self.host.enter_turn();
            self.host.runtime.drain_local_io(|error| {
                self.host
                    .runtime
                    .extension()
                    .record_error(error.message, String::new());
                self.host.report("io");
            });
            let _ = guard.finish();
        }
    }

    pub(super) fn deliver_event(&self, event: impasto::session::IoEvent) {
        if self.host.check_exhausted().is_err() {
            return;
        }
        if let impasto::session::IoEvent::Host(event) = event {
            self.emit_host_event(event);
            return;
        }
        let guard = self.host.enter_turn();
        if let Err(error) = self.host.runtime.deliver_event(event) {
            self.host
                .runtime
                .extension()
                .record_error(error.message, String::new());
            self.host.report("event");
        }
        let _ = guard.finish();
    }

    pub(super) fn deliver_routed(&self, delivery: impasto::session::Delivery) {
        if self.host.check_exhausted().is_err() {
            return;
        }
        if delivery.runtime == self.host.runtime.key()
            && let impasto::session::IoEvent::Host(event) = delivery.event
        {
            self.emit_host_event(event);
            return;
        }
        let guard = self.host.enter_turn();
        if let Err(error) = self.host.runtime.deliver_routed(delivery) {
            self.host
                .runtime
                .extension()
                .record_error(error.message, String::new());
            self.host.report("event");
        }
        let _ = guard.finish();
    }

    pub(super) fn emit_host_event(&self, event: impasto::abi::HostEvent) {
        if self.host.check_exhausted().is_err() {
            return;
        }
        let guard = self.host.enter_turn();
        let _ = self.host.runtime.emit_host_event(event, |ctx, error| {
            if !self.host.runtime.extension().exhausted() {
                self.host.stash(ctx, error);
                let _ = self.host.record_fault("event", Some(ctx));
            } else if ctx.has_exception() {
                drop(ctx.catch());
            }
            !self.host.runtime.extension().exhausted()
        });
        let _ = guard.finish();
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
            dom::motion::dispose_all_timelines(&self.host, &ctx);
            finish_shutdown(&self.host);
            self.host.dom.clear(&ctx);
            let cleared_raf = self.host.raf.borrow_mut().clear();
            drop(cleared_raf);
            *self.host.events.borrow_mut() = EventRouter::default();
            *self.host.images.borrow_mut() = ImagePipeline::default();
            *self.host.nav.borrow_mut() = NavigationHooks::default();
            *self.host.shaders.borrow_mut() = ShaderRegistry::default();
            let _ = kernel::clear_host(&ctx);
        });
    }
}

impl Drop for JsVm {
    fn drop(&mut self) {
        self.prepare_shutdown();
        // Runtime drops before Inner, so native class finalizers can still release resources.
    }
}

fn host_from_ctx(ctx: &Ctx<'_>) -> js::Result<Rc<Host>> {
    kernel::host::<Host>(ctx)
}

pub(in crate::session::player) fn execution_limits(
    mode: impasto::session::ScriptExecution,
    development: bool,
) -> crate::runtime::RuntimeLimits {
    use crate::runtime::RuntimeLimits;
    use impasto::session::ScriptExecution;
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

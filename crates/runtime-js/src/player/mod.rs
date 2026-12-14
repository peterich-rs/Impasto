//! Live QuickJS session. Tap handlers are JS values owned by the interpreter.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use engine::session::{
    Brightness, InputEvent, Key, Metrics, ModuleConfig, PlatformSettings, Session,
};
use engine::{
    text::{Affinity, Shaper},
    tree::{FocusDirection, NodeId, Rect, Tree},
};
use style::tailwind::{ClassEnvironment, Platform, Pointer};

use crate::Error;

mod driver;

mod bridge;
mod commit;
mod frame;
mod keys;
mod nodes;
mod vm;
use bridge::*;
use frame::*;
use keys::*;
use nodes::*;
use vm::*;

macro_rules! vm_entry {
    ($fallback:expr, $body:block) => {{
        match ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(|| $body)) {
            Ok(value) => value,
            Err(_) => {
                tracing::error!(target: "impasto::script", "host callback panicked");
                $fallback
            }
        }
    }};
}
pub(super) use vm::compile_declarations;
pub(super) use vm_entry;

const MAX_SETTLE_PASSES: usize = 4;

type SharedConsoleLog = Rc<dyn Fn(u8, &str)>;

fn drain_fonts(inner: &Inner, tree: &mut Tree) {
    for (family, bytes) in inner.fonts.borrow_mut().take() {
        tree.register_shared_font(&family, bytes);
    }
}

struct Inner {
    pub(super) tree: RefCell<Tree>,
    pub(super) log: SharedConsoleLog,
    pub(super) ime: RefCell<ImeSlot>,
    pub(super) text_scale: Cell<f32>,
    pub(super) reduce_motion: Cell<bool>,
    pub(super) platform: RefCell<PlatformSettings>,
    pub(super) window_metrics: Cell<Metrics>,
    pub(super) window_display: RefCell<engine::session::WindowDisplay>,
    pub(super) settings_frame: Cell<bool>,
    /// Copy or Cut text waiting for the platform clipboard.
    pub(super) clipboard: RefCell<Option<String>>,
    pub(super) config: ModuleConfig,
    pub(super) paused: Cell<bool>,
    pub(super) fonts: RefCell<FontBook>,
    pub(super) prefetches: RefCell<Vec<String>>,
    pub(super) cache_clears: RefCell<Vec<engine::session::ImageCacheScope>>,
    pub(super) nodes_changed_since_gc: Cell<bool>,
    pub(super) marks: FrameMarks,
    pub(super) driver_frame: Cell<bool>,
    last_pointer: Cell<Option<engine::input::PointerEvent>>,
    active_pointers:
        RefCell<std::collections::HashMap<engine::input::PointerId, engine::input::PointerEvent>>,
    trace: Cell<bool>,
    counters: Cell<bool>,
    /// Script failures waiting for [`engine::session::Session::take_faults`].
    #[cfg(debug_assertions)]
    pub(super) dev_fonts: RefCell<std::collections::HashMap<String, String>>,
    pub(super) faults: RefCell<Vec<engine::session::ScriptFault>>,
    pub(super) canvas: RefCell<CanvasSession>,
    pub(super) canvas_budget: Rc<engine::canvas::Budget>,
}

fn class_environment(settings: &PlatformSettings, dark: bool) -> ClassEnvironment {
    let (platform, pointer) = if cfg!(target_os = "android") {
        (Platform::Android, Pointer::Coarse)
    } else if cfg!(target_os = "ios") {
        (Platform::Ios, Pointer::Coarse)
    } else if cfg!(target_arch = "wasm32") {
        (Platform::Web, Pointer::Fine)
    } else {
        (Platform::Ios, Pointer::Fine)
    };
    ClassEnvironment {
        dark,
        reduce_motion: settings.reduce_motion,
        platform,
        pointer,
        terminal: false,
    }
}

impl Inner {
    fn apply_viewport(&self, metrics: Metrics) {
        let mut tree = self.tree.borrow_mut();
        let _ = tree.set_viewport(0.0, 0.0, metrics.width.max(0.0), metrics.height.max(0.0));
    }

    fn new(shaper: impl Shaper + 'static, log: crate::ConsoleLog, config: ModuleConfig) -> Self {
        let settings = PlatformSettings::default();
        let tree = Tree::with_config(
            shaper,
            engine::tree::TreeConfig {
                class_env: class_environment(&settings, settings.brightness == Brightness::Dark),
                ..engine::tree::TreeConfig::default()
            },
        );
        Self {
            tree: RefCell::new(tree),
            log: Rc::from(log),
            ime: RefCell::new(ImeSlot::new()),
            text_scale: Cell::new(1.0),
            reduce_motion: Cell::new(false),
            platform: RefCell::new(settings),
            window_metrics: Cell::new(Metrics::new(0.0, 0.0, 1.0)),
            window_display: RefCell::new(engine::session::WindowDisplay::default()),
            settings_frame: Cell::new(false),
            clipboard: RefCell::new(None),
            config,
            paused: Cell::new(false),
            fonts: RefCell::new(FontBook::new()),
            prefetches: RefCell::new(Vec::new()),
            cache_clears: RefCell::new(Vec::new()),
            nodes_changed_since_gc: Cell::new(false),
            marks: FrameMarks::default(),
            driver_frame: Cell::new(false),
            last_pointer: Cell::new(None),
            active_pointers: RefCell::default(),
            trace: Cell::new(std::env::var("IMPASTO_TRACE").as_deref() == Ok("1")),
            counters: Cell::new(false),
            #[cfg(debug_assertions)]
            dev_fonts: RefCell::default(),
            faults: RefCell::new(Vec::new()),
            canvas: RefCell::new(CanvasSession::new()),
            canvas_budget: Rc::new(engine::canvas::Budget::session()),
        }
    }
}
struct ImeSlot {
    shown: bool,
    announced: bool,
    dirty: bool,
    state: engine::session::ImeState,
    /// Last editor revision copied into [`ImeSlot::state`].
    revision: u64,
    target: Option<NodeId>,
}

impl ImeSlot {
    fn new() -> Self {
        Self {
            shown: false,
            announced: false,
            dirty: false,
            state: engine::session::ImeState::at_end(""),
            revision: 0,
            target: None,
        }
    }

    /// Recomputes the platform keyboard state when the focused editor moved.
    fn sync_editor(&mut self, tree: &mut Tree) {
        static NEXT_CLIENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let editor = tree
            .focused()
            .and_then(|id| tree.editor_snapshot(id).map(|snapshot| (id, snapshot)));
        let Some((id, (revision, value))) = editor else {
            self.target = None;
            self.revision = 0;
            self.state.client = 0;
            self.state.ack = 0;
            self.state.node = None;
            self.state.text.clear();
            self.state.selection = 0..0;
            self.state.composing = None;
            self.state.autofill = None;
            self.dirty |= self.shown || self.announced;
            self.shown = false;
            return;
        };
        if self.target != Some(id) {
            self.target = Some(id);
            self.revision = 0;
            self.state.client = NEXT_CLIENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.state.ack = 0;
            self.state.node = Some(id.to_raw());
            self.state.caret = engine::session::ImeState::at_end("").caret;
            self.announced = false;
            self.dirty = self.dirty || self.shown;
        }
        let autofill = tree.editor_autofill_hint(id);
        if self.state.autofill != autofill {
            self.state.autofill = autofill;
            self.dirty = self.dirty || self.shown;
        }
        let (start, end) = value.selection.ordered();
        let caret = tree
            .caret_for(id, value.selection.extent, Affinity::Downstream)
            .ok();
        let origin = tree.scene_rect(id).unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        });
        let caret_rect = caret
            .map(|caret| Rect {
                x: origin.x + caret.x,
                y: origin.y + caret.y,
                w: caret.w,
                h: caret.h,
            })
            .unwrap_or(self.state.caret);
        let composing = value.composing.map(|range| range.start..range.end);
        let changed = revision != self.revision
            || self.state.text != value.text
            || self.state.selection != (start..end)
            || self.state.composing != composing
            || self.state.caret != caret_rect;
        if !changed {
            return;
        }
        self.revision = revision;
        self.state.text = value.text;
        self.state.selection = start..end;
        self.state.composing = composing;
        self.state.caret = caret_rect;
        self.dirty = true;
    }

    fn take(&mut self) -> Option<engine::session::ImeUpdate> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        if !self.shown {
            self.announced = false;
            return Some(engine::session::ImeUpdate::Hide);
        }
        let state = self.state.clone();
        if self.announced {
            Some(engine::session::ImeUpdate::Update(state))
        } else {
            self.announced = true;
            Some(engine::session::ImeUpdate::Show(state))
        }
    }
}

fn app_directory(name: &str) -> Option<&str> {
    let index = name.rfind('/')?;
    let dir = &name[..index];
    if dir.is_empty() { None } else { Some(dir) }
}

pub struct JsSession {
    inner: Rc<Inner>,
    vm: JsVm,
    layer_epoch: u64,
    platform_views: Arc<[engine::tree::PlatformViewPlacement]>,
    image_generation: u64,
    script_error: RefCell<Option<String>>,
    halt_reported: Cell<bool>,
    exit: Cell<bool>,
    /// A failed frame must not schedule another frame by itself.
    suppress_demand: Cell<bool>,
    ui_work_pending: bool,
    prefetching_list: bool,
    layout_notified_epoch: Option<u64>,
    reload_frame: Option<engine::session::FrameOutput>,
    record_failing: bool,
    record_frames: u32,
    development: bool,
    /// Offset from the host's monotonic clock to the platform event clock.
    gesture_clock_offset_ms: f64,
    /// Host monotonic timestamp of the last active frame, used to compute truthful `onFrame(dtMs)`.
    last_frame_mono_ms: Option<f64>,
}

impl JsSession {
    pub fn open(
        script: &str,
        name: &str,
        shaper: impl Shaper + 'static,
        log: crate::ConsoleLog,
    ) -> Result<Self, Error> {
        Self::open_with(script, name, shaper, log, ModuleConfig::disconnected())
    }

    pub fn open_with(
        script: &str,
        name: &str,
        shaper: impl Shaper + 'static,
        log: crate::ConsoleLog,
        config: ModuleConfig,
    ) -> Result<Self, Error> {
        Self::open_source(script.as_bytes(), name, shaper, log, config)
    }

    pub fn open_source(
        script: &[u8],
        name: &str,
        shaper: impl Shaper + 'static,
        log: crate::ConsoleLog,
        config: ModuleConfig,
    ) -> Result<Self, Error> {
        Self::open_program(ProgramKind::Source(script), name, shaper, log, config)
    }

    pub(crate) fn open_trusted(
        program: javascript::runtime::TrustedBytecode<'_>,
        name: &str,
        shaper: impl Shaper + 'static,
        log: crate::ConsoleLog,
        config: ModuleConfig,
    ) -> Result<Self, Error> {
        Self::open_program(ProgramKind::Trusted(program), name, shaper, log, config)
    }

    fn open_program(
        program: ProgramKind<'_>,
        name: &str,
        shaper: impl Shaper + 'static,
        log: crate::ConsoleLog,
        config: ModuleConfig,
    ) -> Result<Self, Error> {
        let inner = Rc::new(Inner::new(shaper, log, config));
        let development = cfg!(debug_assertions)
            && matches!(&program, ProgramKind::Source(bytes) if bytes.starts_with(b"// impasto:hot/1\n"));
        let vm = JsVm::new(Rc::clone(&inner), app_directory(name), development)?;
        vm.install()?;
        vm.start(program, name)?;
        sweep_detached(&vm.host);
        Ok(Self {
            inner,
            vm,
            layer_epoch: u64::MAX,
            platform_views: Arc::default(),
            image_generation: u64::MAX,
            script_error: RefCell::new(None),
            halt_reported: Cell::new(false),
            exit: Cell::new(false),
            suppress_demand: Cell::new(false),
            ui_work_pending: false,
            prefetching_list: false,
            layout_notified_epoch: None,
            reload_frame: None,
            record_failing: false,
            record_frames: 0,
            development,
            gesture_clock_offset_ms: 0.0,
            last_frame_mono_ms: None,
        })
    }

    fn hold_frame(&mut self, message: String) -> engine::session::FrameOutput {
        self.note_script_error(message);
        self.suppress_demand.set(true);
        let inner = &self.inner;
        if !self.vm.host.is_halted() {
            sweep_detached(&self.vm.host);
        }
        inner.marks.reset();
        engine::session::FrameOutput::unchanged()
    }

    #[cfg(all(test, feature = "gallery-tests"))]
    pub(super) fn test_live_counts(&self) -> (usize, usize) {
        let inner = &self.inner;
        (
            self.vm.host.reactive_slots(),
            inner.tree.borrow().live_node_count(),
        )
    }

    #[cfg(test)]
    pub(crate) fn test_eval(&self, script: &str) -> Result<(), String> {
        self.vm.host.with_turn(|ctx| {
            let result = ctx.eval::<(), _>(script);
            self.vm.host.finish(&ctx, "test", result)
        })
    }

    #[cfg(test)]
    pub(crate) fn test_verify_topology(&self) {
        self.vm.host.verify_topology();
    }

    #[cfg(test)]
    pub(crate) fn test_motion_active(&self) -> bool {
        self.inner.tree.borrow().motion_active()
    }

    #[cfg(test)]
    pub(crate) fn test_motion_counts(&self) -> (usize, usize, usize) {
        let tree = self.inner.tree.borrow();
        (
            tree.live_motion_value_count(),
            tree.active_timeline_count(),
            self.vm.host.pending_timeline_resolvers(),
        )
    }

    #[cfg(test)]
    pub(crate) fn test_install_gc_binding(&self) -> javascript::runtime::js::Result<()> {
        self.vm.host.with(|ctx| {
            let gc = javascript::runtime::js::Function::new(
                ctx.clone(),
                |ctx: javascript::runtime::js::Ctx<'_>| ctx.run_gc(),
            )?;
            ctx.globals().set("collectGarbage", gc)
        })
    }

    #[cfg(test)]
    pub(crate) fn test_install_deadline_probes(
        &self,
    ) -> javascript::runtime::js::Result<Rc<Cell<bool>>> {
        use javascript::runtime::js::{Error as JsErr, Function};
        let reached_probe = Rc::new(Cell::new(false));
        let probe = Rc::clone(&reached_probe);
        let host = Rc::downgrade(&self.vm.host);
        self.vm.host.with(|ctx| {
            let expire = Function::new(ctx.clone(), move || {
                let host = host.upgrade().ok_or(JsErr::Unknown)?;
                let extension = host.runtime.extension();
                let limit = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while !extension.past_deadline() {
                    if std::time::Instant::now() >= limit {
                        return Err(JsErr::Unknown);
                    }
                    std::hint::spin_loop();
                }
                Ok(0)
            })?;
            let after = Function::new(ctx.clone(), move || {
                probe.set(true);
                64
            })?;
            ctx.globals().set("expireNativeDeadline", expire)?;
            ctx.globals().set("afterNativeDeadline", after)?;
            Ok(reached_probe)
        })
    }

    #[cfg(test)]
    pub(crate) fn test_reactive_slots(&self) -> (usize, usize) {
        self.vm
            .host
            .with(|ctx| javascript::runtime::extension::reactive::slots(&ctx).unwrap_or_default())
    }

    #[cfg(test)]
    pub(crate) fn test_collect_garbage(&mut self) -> Result<(), String> {
        self.vm.host.commit_pending().map_err(|e| e.to_string())?;
        self.inner.nodes_changed_since_gc.set(false);
        self.vm.host.with_turn(|ctx| {
            let result = javascript::runtime::extension::reactive::collect_and_compact(&ctx);
            self.vm.host.finish(&ctx, "GC", result)
        })?;
        sweep_detached(&self.vm.host);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn test_text_spans(&self) -> Vec<engine::scene::TextSpan> {
        self.inner.tree.borrow().test_text_spans()
    }

    /// Focus a node by its scene identity and dispatch its focus events.
    pub fn focus_node(&mut self, node: NodeId) -> bool {
        if self.script_halted() {
            return false;
        }
        let focused = self
            .vm
            .host
            .execute_sync(engine::tree::ops::SyncOp::Focus(node))
            .is_ok();
        !self.script_halted() && focused
    }

    pub fn semantics(&mut self) -> Option<engine::semantics::SemanticsUpdate> {
        let inner = &self.inner;
        inner.tree.borrow().semantics()
    }

    pub fn take_script_error(&self) -> Option<String> {
        self.script_error.borrow_mut().take()
    }

    pub fn take_faults(&mut self) -> Vec<engine::session::ScriptFault> {
        let inner = &self.inner;
        std::mem::take(&mut *inner.faults.borrow_mut())
    }

    /// Flush pending graph updates at a frame boundary.
    fn settle_styles_and_layout(
        &mut self,
        style_flush_ms: &mut f64,
        span: &'static str,
    ) -> Result<bool, String> {
        let vm_host = Rc::clone(&self.vm.host);
        let host = &*vm_host;
        let inner = host.inner();
        let mut laid_out = false;
        for _ in 0..MAX_SETTLE_PASSES {
            host.commit_pending().map_err(|e| e.to_string())?;
            let style_notices = {
                let _trace =
                    tracing::debug_span!(target: "impasto::layout", "styles", stage = span)
                        .entered();
                let mut tree = inner.tree.borrow_mut();
                measure(style_flush_ms, || {
                    drain_fonts(inner, &mut tree);
                    tree.flush_styles()
                })
                .map_err(|error| error.to_string())?;
                tree.take_style_gestures()
            };
            if !style_notices.is_empty() {
                if let Err(message) = dispatch_gestures(host, style_notices) {
                    self.note_script_error(message);
                }
                if let Err(message) = self.run_reactive() {
                    self.note_script_error(message);
                }
                continue;
            }
            let post_layout_notices = {
                let mut tree = inner.tree.borrow_mut();
                if tree.needs_layout() {
                    let _trace = tracing::debug_span!(
                        target: "impasto::layout",
                        "layout_settle",
                        stage = span
                    )
                    .entered();
                    tree.layout().map_err(|error| error.to_string())?;
                    laid_out = true;
                }
                {
                    let _trace = tracing::debug_span!(
                        target: "impasto::layout",
                        "layout_lists",
                        stage = span
                    )
                    .entered();
                    laid_out |= tree
                        .layout_and_measure_lists()
                        .map_err(|error| error.to_string())?;
                }
                tree.take_style_gestures()
            };
            if post_layout_notices.is_empty() {
                return Ok(laid_out);
            }
            if let Err(message) = dispatch_gestures(host, post_layout_notices) {
                self.note_script_error(message);
            }
            if let Err(message) = self.run_reactive() {
                self.note_script_error(message);
            }
        }
        let mut tree = inner.tree.borrow_mut();
        measure(style_flush_ms, || {
            drain_fonts(inner, &mut tree);
            tree.flush_styles()
        })
        .map_err(|error| error.to_string())?;
        let _ = tree.take_style_gestures();
        if tree.needs_layout() {
            let _trace = tracing::debug_span!(
                target: "impasto::layout",
                "layout_settle",
                stage = span
            )
            .entered();
            tree.layout().map_err(|error| error.to_string())?;
            laid_out = true;
            let _ = tree.take_style_gestures();
        }
        {
            let _trace = tracing::debug_span!(
                target: "impasto::layout",
                "layout_lists",
                stage = span
            )
            .entered();
            laid_out |= tree
                .layout_and_measure_lists()
                .map_err(|error| error.to_string())?;
        }
        Ok(laid_out)
    }

    fn run_reactive(&mut self) -> Result<(), String> {
        self.vm.host.run_updates()
    }

    fn script_halted(&self) -> bool {
        if let Err(message) = self.vm.host.check_exhausted() {
            self.note_script_error(message);
            return true;
        }
        false
    }

    fn note_script_error(&self, message: String) {
        let message = match self.vm.host.check_exhausted() {
            Ok(()) => message,
            Err(message) => {
                self.vm.host.take_wants_frame();
                self.inner.settings_frame.set(false);
                if self.halt_reported.replace(true) {
                    return;
                }
                message
            }
        };
        tracing::error!(target: "impasto::script", "{message}");
        *self.script_error.borrow_mut() = Some(message);
    }

    fn note_record_ok(&mut self) {
        if !self.record_failing {
            return;
        }
        tracing::info!(
            target: "impasto::render::record",
            frames = self.record_frames,
            "record recovered"
        );
        self.record_failing = false;
        self.record_frames = 0;
    }

    fn push_fault(&self, source: &'static str, message: &str) {
        let inner = &self.inner;
        inner
            .faults
            .borrow_mut()
            .push(engine::session::ScriptFault {
                source,
                message: message.to_owned(),
                stack: String::new(),
            });
    }

    fn hold_layout(&mut self, message: String) -> engine::session::FrameOutput {
        if self.script_halted() {
            self.inner.marks.reset();
            return engine::session::FrameOutput::unchanged();
        }
        tracing::error!(target: "impasto::layout", error = %message, "layout failed");
        self.push_fault("layout", &message);
        self.hold_frame(message)
    }

    fn note_record_err(&mut self, message: &str) {
        self.record_frames = self.record_frames.saturating_add(1);
        if self.record_failing {
            return;
        }
        self.record_failing = true;
        tracing::error!(target: "impasto::render::record", error = message, "record failed");
    }

    pub fn jobs_pending(&self) -> bool {
        self.vm.host.jobs_pending()
    }

    pub fn tap_count(&self) -> usize {
        self.vm.host.tap_count()
    }
}

impl Session for JsSession {
    fn prepare_platform_handoff(&mut self) -> bool {
        self.vm.host.runtime.prepare_migration();
        true
    }

    fn finish_platform_handoff(&mut self) {
        self.vm.host.runtime.finish_migration(&execution_limits(
            engine::session::ScriptExecution::PlatformUi,
            self.development,
        ));
    }

    fn register_shader_program(
        &mut self,
        source: &str,
        clock: engine::scene::ShaderClock,
    ) -> Result<engine::scene::ShaderProgramId, engine::scene::ShaderError> {
        self.inner
            .tree
            .borrow_mut()
            .register_shader_program(source, clock)
    }
    fn set_counters(&mut self, enabled: bool) {
        self.inner.counters.set(enabled);
    }

    fn runtime_sample(&self) -> Option<engine::session::RuntimeSample> {
        let mut sample = self.runtime_counters()?;
        sample.heap_bytes = self.vm.host.runtime.heap_bytes();
        Some(sample)
    }

    fn runtime_counters(&self) -> Option<engine::session::RuntimeSample> {
        let counts = self.vm.host.runtime.counts();
        Some(engine::session::RuntimeSample {
            promises: counts.promises,
            timers: counts.timers,
            requests: counts.requests,
            queued_events: counts.queued_events,
            queued_bytes: counts.queued_bytes,
            heap_bytes: None,
        })
    }

    #[cfg(debug_assertions)]
    fn devtools_eval(&mut self, source: &str) -> Result<String, String> {
        self.vm.host.devtools_eval(source)
    }

    fn js_memory_detail(&self) -> Option<engine::session::JsMemoryDetail> {
        self.vm.host.runtime.memory_detail()
    }

    fn js_resources_snapshot(&self) -> Option<engine::session::JsResourcesSnapshot> {
        Some(self.vm.host.resources_snapshot())
    }

    fn run_js_gc(&mut self) -> Option<engine::session::JsGcResult> {
        self.vm.host.commit_pending().ok()?;
        let result = self.vm.host.runtime.run_gc();
        if result.is_some() {
            self.inner.nodes_changed_since_gc.set(false);
            sweep_detached(&self.vm.host);
            let _ = self.vm.host.settle_timelines();
            let _ = self.vm.host.drain_jobs();
        }
        result
    }

    fn set_js_sampler_config(&mut self, config: engine::session::SamplerConfig) -> bool {
        self.vm.set_sampler(config)
    }

    fn take_js_stack_samples(&mut self) -> Vec<engine::session::StackSample> {
        self.vm.take_live_samples()
    }

    fn set_trace(&mut self, enabled: bool) {
        self.inner.trace.set(enabled);
    }

    fn take_script_error(&mut self) -> Option<String> {
        JsSession::take_script_error(self)
    }

    fn image_observations(&self) -> Vec<engine::session::ImageObservation> {
        self.vm.host.image_observations()
    }

    fn image_status(
        &mut self,
        observation: engine::session::ImageObservation,
        status: engine::session::ImageLoadStatus,
    ) {
        if let Err(message) = self.vm.host.image_status(observation, status) {
            self.note_script_error(message);
        }
    }

    fn take_image_prefetches(&mut self) -> Vec<String> {
        std::mem::take(&mut *self.inner.prefetches.borrow_mut())
    }

    fn take_image_cache_clears(&mut self) -> Vec<engine::session::ImageCacheScope> {
        std::mem::take(&mut *self.inner.cache_clears.borrow_mut())
    }

    fn image_prefetch_done(
        &mut self,
        source: Arc<str>,
        status: Result<(), (engine::session::ImageErrorCode, String)>,
    ) {
        if let Err(message) = self.vm.host.image_prefetch_done(&source, status) {
            self.note_script_error(message);
        }
    }

    fn image_cache_cleared(&mut self, scope: engine::session::ImageCacheScope) {
        if let Err(message) = self.vm.host.image_cache_cleared(scope) {
            self.note_script_error(message);
        }
    }

    fn take_faults(&mut self) -> Vec<engine::session::ScriptFault> {
        JsSession::take_faults(self)
    }

    fn metrics(&mut self, metrics: &Metrics) {
        let inner = &self.inner;
        let previous = inner.window_metrics.replace(*metrics);
        if previous.width != metrics.width || previous.height != metrics.height {
            inner.apply_viewport(*metrics);
        }
        let mut tree = inner.tree.borrow_mut();
        let _ = tree.set_safe_area(
            metrics.width,
            metrics.height,
            metrics.padding.left,
            metrics.padding.top,
            metrics.padding.right,
            metrics.padding.bottom,
        );
        let keyboard_height = metrics
            .keyboard_occlusion
            .map_or(metrics.view_insets.bottom, |rect| rect.h);
        let _ = tree.set_style_keyboard_height(keyboard_height.max(0.0));
        if metrics.device_pixel_ratio.is_finite() && metrics.device_pixel_ratio > 0.0 {
            let _ = tree.set_pixel_scale(metrics.device_pixel_ratio);
        }
        drop(tree);
        if previous != *metrics
            && let Err(message) = self.vm.host.apply_window_metrics()
        {
            self.note_script_error(message);
        }
    }

    fn window_display(&mut self, display: engine::session::WindowDisplay) {
        let inner = &self.inner;
        {
            let mut current = inner.window_display.borrow_mut();
            if *current == display {
                return;
            }
            *current = display;
        }
        if let Err(message) = self.vm.host.apply_window_metrics() {
            self.note_script_error(message);
        }
    }

    fn prepare_frame_input(&mut self, time: engine::session::FrameTime) {
        self.inner
            .tree
            .borrow_mut()
            .set_motion_clock(time.target_ms);
    }

    fn pointer(&mut self, event: engine::input::PointerEvent) {
        self.pointer_moves(event, &[]);
    }

    fn pointer_moves(
        &mut self,
        event: engine::input::PointerEvent,
        history: &[engine::input::PointerSample],
    ) {
        if self.script_halted() {
            return;
        }
        use engine::input::Phase;
        if event.phase == Phase::Move {
            for sample in history
                .iter()
                .filter(|sample| sample.time_ms <= event.time_ms)
            {
                let intermediate = engine::input::PointerEvent {
                    x: sample.x,
                    y: sample.y,
                    time_ms: sample.time_ms,
                    ..event
                };
                if let Err(message) = self.vm.host.raw_pointer(intermediate) {
                    self.note_script_error(message);
                }
            }
        }
        let prevented = match self.vm.host.raw_pointer(event) {
            Ok(value) => value,
            Err(message) => {
                self.note_script_error(message);
                false
            }
        };
        if self.script_halted() {
            return;
        }
        let inner = &self.inner;
        inner.last_pointer.set(Some(event));
        {
            let mut active = inner.active_pointers.borrow_mut();
            match event.phase {
                Phase::Down => {
                    active.insert(event.pointer, event);
                }
                Phase::Move => {
                    if let Some(sample) = active.get_mut(&event.pointer) {
                        *sample = event;
                    }
                }
                Phase::Up | Phase::Cancel => {
                    active.remove(&event.pointer);
                }
                _ => {}
            }
        }
        let gestures = if prevented && event.phase == Phase::Up {
            inner
                .tree
                .borrow_mut()
                .pointer(engine::input::PointerEvent {
                    phase: Phase::Cancel,
                    ..event
                })
        } else if prevented && event.phase == Phase::Wheel {
            inner.tree.borrow_mut().cancel_wheel_scroll();
            Vec::new()
        } else if prevented && matches!(event.phase, Phase::Down | Phase::Move) {
            Vec::new()
        } else {
            inner.tree.borrow_mut().pointer_with_history(event, history)
        };
        bump(&inner.marks.pointers);
        if let Err(message) = dispatch_pointer(&self.vm.host, gestures) {
            self.note_script_error(message);
        }
    }

    fn take_back_enabled(&mut self) -> Option<bool> {
        self.vm.host.take_back_enabled()
    }

    fn frame_rate_policy(&self) -> engine::session::FrameRatePolicy {
        self.vm
            .host
            .effective_frame_rate_policy()
            .unwrap_or(engine::session::FrameRatePolicy::High)
    }

    fn explicit_frame_rate_policy(&self) -> Option<engine::session::FrameRatePolicy> {
        self.vm.host.effective_frame_rate_policy()
    }

    fn back_gesture(&mut self, event: engine::session::BackGesture) -> bool {
        use engine::session::BackGesture;
        let progress = if let BackGesture::Progress(value) = event {
            value
        } else {
            0.0
        };
        self.inner.tree.borrow_mut().set_back_progress(progress);
        match self.vm.host.back_gesture(event) {
            Ok(handled) => handled,
            Err(message) => {
                self.note_script_error(message);
                true
            }
        }
    }

    fn input(&mut self, event: InputEvent) {
        if self.script_halted() {
            return;
        }
        let inner = &self.inner;
        let event = match event {
            InputEvent::ReplaceIme {
                client,
                sequence,
                text,
                start,
                end,
                compose_start,
                compose_end,
            } => {
                let focused = inner.tree.borrow().focused();
                let mut ime = inner.ime.borrow_mut();
                if !ime.shown
                    || focused != ime.target
                    || client != ime.state.client
                    || sequence <= ime.state.ack
                {
                    return;
                }
                ime.state.ack = sequence;
                ime.dirty = true;
                InputEvent::Replace {
                    text,
                    start,
                    end,
                    compose_start,
                    compose_end,
                }
            }
            InputEvent::DismissIme(client) => {
                let matches = {
                    let ime = inner.ime.borrow();
                    ime.shown
                        && ime.target == inner.tree.borrow().focused()
                        && client == ime.state.client
                };
                if matches {
                    self.ime_dismissed();
                }
                return;
            }
            InputEvent::ImeAction { client, action } => {
                use engine::session::TextInputAction;

                let focused = inner.tree.borrow().focused();
                let Some(node) = focused else { return };
                {
                    let ime = inner.ime.borrow();
                    if !ime.shown || ime.target != focused || ime.state.client != client {
                        return;
                    }
                }
                bump(&inner.marks.edits);
                match self.vm.host.ime_action(node.to_raw(), action) {
                    Ok(false) => {}
                    Ok(true) => return,
                    Err(error) => {
                        self.note_script_error(error);
                        return;
                    }
                }
                if inner.tree.borrow().focused() != focused {
                    return;
                }
                let direction = match action {
                    TextInputAction::Next => Some(FocusDirection::Next),
                    TextInputAction::Previous => Some(FocusDirection::Previous),
                    _ => None,
                };
                let result = if let Some(direction) = direction {
                    let gestures = inner.tree.borrow_mut().focus_step(direction);
                    dispatch_gestures(&self.vm.host, gestures)
                } else {
                    dispatch_input(&self.vm.host, node, 8, Some("Enter"), None)
                };
                if let Err(message) = result {
                    self.note_script_error(message);
                }
                return;
            }
            event => event,
        };
        match &event {
            InputEvent::Key(_) | InputEvent::KeyUp(_) | InputEvent::Back => bump(&inner.marks.keys),
            InputEvent::Text(_)
            | InputEvent::Composing(_)
            | InputEvent::Copy
            | InputEvent::Cut
            | InputEvent::Paste { .. }
            | InputEvent::SelectAll
            | InputEvent::Edit(_)
            | InputEvent::Replace { .. }
            | InputEvent::ReplaceIme { .. }
            | InputEvent::DismissIme(_)
            | InputEvent::ImeAction { .. } => bump(&inner.marks.edits),
        }
        if let InputEvent::Key(press) | InputEvent::KeyUp(press) = &event {
            let focused = inner.tree.borrow().focused();
            if let Some(id) = focused {
                let kind = if matches!(event, InputEvent::Key(_)) {
                    28
                } else {
                    23
                };
                match self
                    .vm
                    .host
                    .route_event(id, kind, None, Some(&key_name(*press)), [0.0; 2])
                {
                    Ok(true) => return,
                    Err(message) => {
                        self.note_script_error(message);
                        return;
                    }
                    _ => {}
                }
                if kind == 23 {
                    return;
                }
            }
        }
        if let InputEvent::Key(press) = &event {
            let gestures = inner.tree.borrow_mut().focus_group_key(press.key);
            if let Some(gestures) = gestures {
                if let Err(message) = dispatch_gestures(&self.vm.host, gestures) {
                    self.note_script_error(message);
                }
                return;
            }
        }
        let shortcut = match &event {
            InputEvent::Key(press) => Some(shortcut_spec(press)),
            InputEvent::Copy => Some("mod+c".to_owned()),
            InputEvent::SelectAll => Some("mod+a".to_owned()),
            _ => None,
        };
        if let Some(spec) = shortcut {
            if let Some(action) = match spec.as_str() {
                "mod+c" => Some("Copy"),
                "mod+a" => Some("SelectAll"),
                _ => None,
            } {
                let node = inner.tree.borrow().focused().map(NodeId::to_raw);
                if let Err(message) = self.vm.host.edit_shortcut(node, action, &spec) {
                    self.note_script_error(message);
                }
                return;
            }
            if !spec.contains('\0') {
                match self.vm.host.try_shortcut(&spec) {
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(message) => {
                        self.note_script_error(message);
                        return;
                    }
                }
            }
        }
        let escape = matches!(event, InputEvent::Key(press) if press.key == Key::Escape);
        if matches!(event, InputEvent::Back) || escape {
            match self.vm.host.dispatch_back("input") {
                Ok(false) if !escape => self.exit.set(true),
                Err(message) => self.note_script_error(message),
                Ok(_) => {}
            }
            return;
        }
        if let InputEvent::Key(press) = &event
            && press.key == Key::Tab
        {
            let direction = if press.shift {
                FocusDirection::Previous
            } else {
                FocusDirection::Next
            };
            let gestures = inner.tree.borrow_mut().focus_step(direction);
            if let Err(message) = dispatch_gestures(&self.vm.host, gestures) {
                self.note_script_error(message);
            }
            return;
        }
        let Some(id) = inner.tree.borrow().focused() else {
            return;
        };
        if let Some((read_only, multiline)) = self.vm.host.input_config(id) {
            use engine::text::Edit;
            let edit = match &event {
                InputEvent::Text(text) => Some(Edit::Insert(text.clone())),
                InputEvent::Paste { plain, .. } => Some(Edit::Paste(plain.clone())),
                InputEvent::Composing(text) => Some(Edit::Composing(text.clone())),
                InputEvent::Copy => Some(Edit::Copy),
                InputEvent::Cut => Some(Edit::Cut),
                InputEvent::SelectAll => Some(Edit::SelectAll),
                InputEvent::Edit(edit) => Some(edit.clone()),
                InputEvent::Key(press) => match (press.key, press.shift) {
                    (Key::Backspace, _) => Some(Edit::Backspace),
                    (Key::Delete, _) => Some(Edit::ForwardDelete),
                    (Key::Left, false) => Some(Edit::Left),
                    (Key::Left, true) => Some(Edit::ExtendLeft),
                    (Key::Right, false) => Some(Edit::Right),
                    (Key::Right, true) => Some(Edit::ExtendRight),
                    (Key::Up, false) => Some(Edit::Up),
                    (Key::Up, true) => Some(Edit::ExtendUp),
                    (Key::Down, false) => Some(Edit::Down),
                    (Key::Down, true) => Some(Edit::ExtendDown),
                    (Key::Home, false) => Some(Edit::LineStart),
                    (Key::Home, true) => Some(Edit::ExtendLineStart),
                    (Key::End, false) => Some(Edit::LineEnd),
                    (Key::End, true) => Some(Edit::ExtendLineEnd),
                    (Key::WordLeft, false) => Some(Edit::WordLeft),
                    (Key::WordLeft, true) => Some(Edit::ExtendWordLeft),
                    (Key::WordRight, false) => Some(Edit::WordRight),
                    (Key::WordRight, true) => Some(Edit::ExtendWordRight),
                    (Key::Enter, _) if multiline => Some(Edit::Newline),
                    (Key::Enter, _) => {
                        let _ = self
                            .vm
                            .host
                            .ime_action(id.to_raw(), engine::session::TextInputAction::Done);
                        return;
                    }
                    _ => None,
                },
                _ => None,
            };
            if let InputEvent::Replace {
                text,
                start,
                end,
                compose_start,
                compose_end,
            } = &event
            {
                if !read_only {
                    let edit = Edit::SetValue(engine::text::TextEditingValue {
                        text: text.clone(),
                        selection: engine::text::TextSelection {
                            base: *start,
                            extent: *end,
                            affinity: Affinity::Downstream,
                        },
                        composing: u32::try_from(*compose_start)
                            .ok()
                            .zip(u32::try_from(*compose_end).ok())
                            .map(|(start, end)| start..end),
                    });
                    let value = inner.tree.borrow_mut().text_edit(id, edit);
                    if let Ok(value) = value {
                        self.vm.host.notify_native_edit(id, &value.text);
                    }
                }
                return;
            }
            if let Some(edit) = edit {
                let copy = matches!(&edit, Edit::Copy | Edit::Cut);
                if !read_only
                    || matches!(
                        &edit,
                        Edit::Copy
                            | Edit::SelectAll
                            | Edit::Left
                            | Edit::Right
                            | Edit::ExtendLeft
                            | Edit::ExtendRight
                            | Edit::Up
                            | Edit::Down
                            | Edit::ExtendUp
                            | Edit::ExtendDown
                            | Edit::LineStart
                            | Edit::LineEnd
                            | Edit::ExtendLineStart
                            | Edit::ExtendLineEnd
                            | Edit::WordLeft
                            | Edit::WordRight
                            | Edit::ExtendWordLeft
                            | Edit::ExtendWordRight
                            | Edit::DocumentStart
                            | Edit::DocumentEnd
                            | Edit::ExtendDocumentStart
                            | Edit::ExtendDocumentEnd
                            | Edit::SetCaret(_)
                            | Edit::ExtendCaret(_)
                            | Edit::SetSelection { .. }
                    )
                {
                    let value = inner.tree.borrow_mut().text_edit(id, edit);
                    if let Ok(value) = value {
                        if copy {
                            *inner.clipboard.borrow_mut() =
                                inner.tree.borrow().text_clipboard(id).ok().flatten();
                        }
                        self.vm.host.notify_native_edit(id, &value.text);
                        let raw_event = match &event {
                            InputEvent::Text(text) => Some((9, Some(text.as_str()))),
                            InputEvent::Composing(text) => Some((10, text.as_deref())),
                            _ => None,
                        };
                        if let Some((kind, text)) = raw_event
                            && let Err(error) = dispatch_input(&self.vm.host, id, kind, text, None)
                        {
                            self.note_script_error(error);
                        }
                    }
                }
                return;
            }
        }
        if let InputEvent::Replace {
            text,
            start,
            end,
            compose_start,
            compose_end,
        } = event
        {
            if let Err(message) = dispatch_input(
                &self.vm.host,
                id,
                16,
                Some(&text),
                Some((start as i32, end as i32, compose_start, compose_end)),
            ) {
                self.note_script_error(message);
            }
            return;
        }
        let (kind, text) = match event {
            InputEvent::Edit(edit) => {
                let value = inner.tree.borrow_mut().text_edit(id, edit.clone());
                if let Ok(value) = value {
                    let _ = dispatch_text(&self.vm.host, id, &value.text);
                    return;
                }
                // The focused control is the field chrome. The editor lives on
                // its text child, so a buffer edit is delivered as a key or text.
                let (kind, forwarded) = match edit {
                    engine::text::Edit::DeleteRange { .. } | engine::text::Edit::Backspace => {
                        (8, Some("Backspace".to_string()))
                    }
                    engine::text::Edit::ForwardDelete => (8, Some("Delete".to_string())),
                    engine::text::Edit::Insert(text) => (9, Some(text)),
                    _ => return,
                };
                if let Err(message) =
                    dispatch_input(&self.vm.host, id, kind, forwarded.as_deref(), None)
                {
                    self.note_script_error(message);
                }
                return;
            }
            InputEvent::Key(press) => (8, Some(key_name(press))),
            InputEvent::KeyUp(press) => (23, Some(key_name(press))),
            InputEvent::Text(text) | InputEvent::Paste { plain: text, .. } => (9, Some(text)),
            InputEvent::Composing(text) => (10, text),
            InputEvent::Copy => (8, Some("Copy".to_string())),
            InputEvent::Cut => (8, Some("Cut".to_string())),
            InputEvent::SelectAll => (8, Some("SelectAll".to_string())),
            InputEvent::Back
            | InputEvent::Replace { .. }
            | InputEvent::ReplaceIme { .. }
            | InputEvent::DismissIme(_)
            | InputEvent::ImeAction { .. } => return,
        };
        if let Err(message) = dispatch_input(&self.vm.host, id, kind, text.as_deref(), None) {
            self.note_script_error(message);
        }
    }

    fn take_ime(&mut self) -> Option<engine::session::ImeUpdate> {
        let inner = &self.inner;
        inner.ime.borrow_mut().take()
    }

    fn settings(&mut self, settings: &PlatformSettings) {
        let inner = &self.inner;
        let previous = inner.platform.borrow().clone();
        let changed = previous != *settings;
        let scale_changed = (previous.text_scale - settings.text_scale).abs() > f32::EPSILON;
        inner.text_scale.set(settings.text_scale);
        inner.reduce_motion.set(settings.reduce_motion);
        *inner.platform.borrow_mut() = settings.clone();
        {
            let mut tree = inner.tree.borrow_mut();
            tree.set_class_environment(class_environment(settings, self.vm.host.effective_dark()));
            if scale_changed {
                let _ = tree.set_text_scale(settings.text_scale);
            }
        }
        if !changed {
            return;
        }
        inner.settings_frame.set(true);
        if let Err(message) = self.vm.host.apply_settings() {
            self.note_script_error(message);
        }
    }

    fn semantics_action(&mut self, action: engine::semantics::SemanticsAction) {
        let inner = &self.inner;
        let wrapper_edit = match &action {
            engine::semantics::SemanticsAction::SetText { id, text }
            | engine::semantics::SemanticsAction::Autofill { id, text } => {
                let tree = inner.tree.borrow();
                let autofill =
                    matches!(action, engine::semantics::SemanticsAction::Autofill { .. });
                tree.semantics_edit_target(*id, autofill)
                    .filter(|node| tree.is_text(*node).is_ok_and(|is_text| !is_text))
                    .map(|node| (node, text))
            }
            _ => None,
        };
        let result = if let Some((node, text)) = wrapper_edit {
            dispatch_text(&self.vm.host, node, text)
        } else {
            let gestures = inner.tree.borrow_mut().semantics_action(action);
            dispatch_gestures(&self.vm.host, gestures)
        };
        if let Err(message) = result {
            self.note_script_error(message);
        }
    }

    #[cfg(debug_assertions)]
    fn set_dev_error(&mut self, overlay: Option<engine::tree::DevErrorOverlay>) -> bool {
        self.inner.tree.borrow_mut().set_dev_error(overlay)
    }

    #[cfg(debug_assertions)]
    fn reload_dev_font(&mut self, relative: &str, bytes: Option<Arc<[u8]>>) -> Result<(), String> {
        let families = self.inner.dev_fonts.borrow();
        let Some(family) = families.get(relative) else {
            return Ok(());
        };
        let mut tree = self.inner.tree.borrow_mut();
        let updated = match bytes {
            Some(bytes) => tree.register_shared_font(family, bytes),
            None => {
                tree.unregister_dev_font(family);
                true
            }
        };
        if !updated {
            return Err(format!("Could not register updated font {family}"));
        }
        Ok(())
    }

    fn apply_source_patch(&mut self, source: &str) -> Result<bool, String> {
        self.vm.apply_source_patch(source)
    }

    fn update_source(
        &mut self,
        source: &str,
        shaper: Box<dyn Shaper>,
        time: engine::session::FrameTime,
    ) -> Result<(), String> {
        let prior = &self.inner;
        let log = Rc::clone(&prior.log);
        let mut candidate = Self::open_source(
            source.as_bytes(),
            "app.js",
            shaper,
            Box::new(move |level, line| log(level, line)),
            prior.config.clone(),
        )
        .map_err(|error| error.to_string())?;
        candidate.metrics(&prior.window_metrics.get());
        candidate.settings(&prior.platform.borrow());
        candidate.window_display(prior.window_display.borrow().clone());
        candidate.set_semantics_enabled(prior.tree.borrow().semantics_enabled());
        candidate.set_autofill_enabled(prior.tree.borrow().autofill_enabled());
        candidate.set_trace(prior.trace.get());
        let mut output = candidate.frame(time);
        if let Some(fault) = candidate.take_faults().into_iter().next() {
            return Err(fault.message);
        }
        if output
            .layers
            .as_ref()
            .is_none_or(|tree| tree.layers.is_empty())
            || output.exit
        {
            return Err("updated script did not produce a scene".to_owned());
        }
        if output.platform_views.is_none() {
            // The previous runtime may have placed views with overlapping node IDs.
            output.platform_views = Some(Arc::default());
        }
        if prior.paused.get() {
            candidate.inner.paused.set(true);
            candidate.last_frame_mono_ms = None;
            output.again = candidate.wants_frame();
        }
        candidate.reload_frame = Some(output);
        *self = candidate;
        Ok(())
    }

    fn set_semantics_enabled(&mut self, enabled: bool) {
        let inner = &self.inner;
        inner.tree.borrow_mut().set_semantics_enabled(enabled);
    }

    fn set_autofill_enabled(&mut self, enabled: bool) {
        let inner = &self.inner;
        inner.tree.borrow_mut().set_autofill_enabled(enabled);
    }

    fn take_exit(&mut self) -> bool {
        self.exit.replace(false)
    }

    fn take_clipboard(&mut self) -> Option<String> {
        let inner = &self.inner;
        inner.clipboard.borrow_mut().take()
    }

    fn ime_dismissed(&mut self) {
        let inner = &self.inner;
        bump(&inner.marks.ime);
        {
            let mut ime = inner.ime.borrow_mut();
            ime.shown = false;
            ime.dirty = true;
        }
        let gestures = inner.tree.borrow_mut().blur();
        if let Err(message) = dispatch_gestures(&self.vm.host, gestures) {
            self.note_script_error(message);
        }
    }

    fn frame(&mut self, time: engine::session::FrameTime) -> engine::session::FrameOutput {
        if self.script_halted() {
            return engine::session::FrameOutput::unchanged();
        }
        let offset = time.vsync_ms - time.mono_ms;
        if offset.is_finite() {
            self.gesture_clock_offset_ms = offset;
        }
        if let Some(mut output) = self.reload_frame.take() {
            output.again |= self.wants_frame();
            return output;
        }
        self.vm.record_stack_samples();
        let vm_host = Rc::clone(&self.vm.host);
        let host = &*vm_host;
        let inner = host.inner();
        inner.settings_frame.set(false);
        let script = match self.run_script_stage(host, inner, time) {
            Ok(timing) => timing,
            Err(hold) => return hold.into_output(self),
        };
        let settled = match self.settle_frame_layout(host, inner, script.paused) {
            Ok(outcome) => outcome,
            Err(hold) => return hold.into_output(self),
        };
        let snapshot = self.record_and_snapshot(inner);
        self.assemble_frame_output(host, inner, script, settled, snapshot)
    }

    fn advance_script_deadline(&mut self, mono_ms: i64) -> engine::session::ScriptInvalidation {
        use engine::session::ScriptInvalidation;

        let host = Rc::clone(&self.vm.host);
        if self.script_halted() || self.inner.paused.get() {
            return ScriptInvalidation::Unchanged;
        }
        host.set_clock(mono_ms);
        self.vm.drain_local_io();
        let result = host
            .fire_timers()
            .and_then(|()| host.drain_jobs())
            .and_then(|()| self.run_reactive());
        if let Err(error) = result {
            self.note_script_error(error);
            return ScriptInvalidation::Ui;
        }
        let inner = &self.inner;
        let tree = inner.tree.borrow();
        if tree.needs_layout()
            || tree.has_pending_styles()
            || tree.semantics_pending()
            || tree
                .next_gesture_deadline_ms()
                .is_some_and(|deadline| deadline - self.gesture_clock_offset_ms <= mono_ms as f64)
            || tree
                .drivers
                .next_wake_ms()
                .is_some_and(|deadline| deadline - self.gesture_clock_offset_ms <= mono_ms as f64)
            || inner.driver_frame.get()
            || inner.settings_frame.get()
            || host.jobs_pending()
            || host.needs_frame()
            || host.has_frame_request()
        {
            ScriptInvalidation::Ui
        } else if tree.needs_paint() || self.vm.host.has_paints() {
            ScriptInvalidation::Content
        } else {
            ScriptInvalidation::Unchanged
        }
    }

    fn next_motion_deadline_ms(&self) -> Option<f64> {
        if self.script_halted() || self.inner.paused.get() {
            return None;
        }
        self.inner.tree.borrow().next_motion_deadline_ms()
    }

    fn advance_motion_deadline(
        &mut self,
        time: engine::session::FrameTime,
    ) -> engine::session::MotionInvalidation {
        use engine::session::MotionInvalidation;
        if self.script_halted() || self.inner.paused.get() {
            return MotionInvalidation::Unchanged;
        }
        let inner = &self.inner;
        let had_active = inner.tree.borrow().motion_active();
        if !had_active {
            return MotionInvalidation::Unchanged;
        }
        {
            let mut tree = inner.tree.borrow_mut();
            if inner.reduce_motion.get() {
                tree.finish_motions_with(engine::motion::MotionEndReason::ReducedMotion);
            } else {
                tree.tick_motions(time.target_ms);
            }
            drop(tree.take_motion_end_events());
        }
        let settled = inner.tree.borrow().has_timeline_end_events();
        if settled {
            let host = Rc::clone(&self.vm.host);
            if let Err(message) = host.settle_timelines() {
                self.note_script_error(message);
            }
            let _ = host.drain_jobs();
            MotionInvalidation::Settled
        } else {
            MotionInvalidation::Unchanged
        }
    }

    fn prefetch_compositor_window(
        &mut self,
        time: engine::session::FrameTime,
    ) -> engine::session::FrameOutput {
        self.prefetching_list = true;
        let output = self.frame(time);
        self.prefetching_list = false;
        output
    }

    fn wants_frame(&mut self) -> bool {
        if self.script_halted() {
            self.ui_work_pending = false;
            return false;
        }
        let inner = &self.inner;
        if self.suppress_demand.replace(false) {
            self.ui_work_pending = true;
            inner.settings_frame.set(false);
            self.vm.host.take_wants_frame();
            return false;
        }
        let (visual, motion) = {
            let tree = inner.tree.borrow();
            (
                tree.needs_layout()
                    || tree.needs_paint()
                    || tree.has_pending_styles()
                    || tree.semantics_pending()
                    || tree.overlay_animating(),
                tree.motion_active(),
            )
        };
        let jobs = self.vm.host.jobs_pending();
        let soon = self.vm.host.needs_frame();
        let explicit = inner.settings_frame.take() || self.vm.host.take_wants_frame();
        let driver = inner.driver_frame.get();
        let paints = !inner.paused.get() && self.vm.host.has_paints();
        self.ui_work_pending =
            explicit || visual || jobs || soon || (!self.prefetching_list && driver) || paints;
        self.ui_work_pending || driver || motion
    }

    fn compositor_eligibility(
        &self,
        tracks: &[engine::scene::CompositorTrack],
    ) -> engine::scene::CompositorEligibility {
        use engine::scene::CompositorBlockReason;

        let inner = &self.inner;
        let host = &self.vm.host;
        if inner.tree.borrow().overlay_visible() {
            return Err(CompositorBlockReason::PendingUiWork);
        }
        if host.observes_frame() {
            return Err(CompositorBlockReason::GlobalFrameHook);
        }
        let tree = inner.tree.borrow();
        if let Some(node) = canvas::compositor_observer(inner, &tree) {
            return Err(CompositorBlockReason::CanvasVisibilityObserver {
                node: node.to_raw(),
            });
        }
        tree.compositor_eligibility(tracks, |node| host.observes_scroll(node.to_raw()))?;
        if self.ui_work_pending || host.has_deferred() || inner.paused.get() {
            return Err(CompositorBlockReason::PendingUiWork);
        }
        Ok(())
    }

    fn commit_compositor_state(&mut self, snapshot: &engine::scene::CompositorSnapshot) {
        self.inner
            .tree
            .borrow_mut()
            .commit_compositor_state(snapshot);
    }

    fn memory_pressure(&mut self) {
        if self.script_halted() {
            return;
        }
        if let Err(error) = self.vm.host.memory_pressure() {
            self.note_script_error(error);
        }
        if let Err(error) = self.run_reactive() {
            self.note_script_error(error);
        }
        if !self.script_halted() {
            let _ = self.run_js_gc();
        }
    }

    fn idle_gc_needed(&self) -> bool {
        !self.script_halted() && self.inner.nodes_changed_since_gc.get()
    }

    fn run_idle_gc(&mut self) {
        if self.script_halted() || !self.inner.nodes_changed_since_gc.get() {
            return;
        }
        if let Err(error) = self.vm.host.commit_pending() {
            self.note_script_error(error.to_string());
            return;
        }
        self.inner.nodes_changed_since_gc.set(false);
        if let Err(error) = self.vm.host.run_idle_gc() {
            self.note_script_error(error);
        } else {
            sweep_detached(&self.vm.host);
            let _ = self.vm.host.settle_timelines();
        }
    }

    fn lifecycle(&mut self, event: engine::session::Lifecycle) {
        let inner = &self.inner;
        let paused = matches!(
            event,
            engine::session::Lifecycle::Hidden | engine::session::Lifecycle::Paused
        );
        inner.paused.set(paused);
        if paused {
            self.last_frame_mono_ms = None;
            self.window_focus(false);
        }
    }

    fn pointer_exit(&mut self, event: engine::input::PointerEvent) {
        let locked = self.inner.tree.borrow().pointer_locked(event.pointer);
        if !locked
            && self
                .inner
                .active_pointers
                .borrow()
                .contains_key(&event.pointer)
        {
            self.pointer(engine::input::PointerEvent {
                phase: engine::input::Phase::Cancel,
                ..event
            });
        }
        let leave = self.inner.tree.borrow_mut().clear_hover();
        if let Err(message) = dispatch_pointer(&self.vm.host, leave) {
            self.note_script_error(message);
        }
    }

    fn window_focus(&mut self, focused: bool) {
        if !focused {
            let active = std::mem::take(&mut *self.inner.active_pointers.borrow_mut());
            for (_, sample) in active {
                let event = engine::input::PointerEvent {
                    phase: engine::input::Phase::Cancel,
                    buttons: engine::input::Buttons::empty(),
                    ..sample
                };
                if let Err(message) = self.vm.host.raw_pointer(event) {
                    self.note_script_error(message);
                }
            }
            let gestures = self.inner.tree.borrow_mut().cancel_all_pointers();
            if let Err(message) = dispatch_pointer(&self.vm.host, gestures) {
                self.note_script_error(message);
            }
        }
    }

    fn io_event(&mut self, event: engine::session::IoEvent) {
        self.vm.deliver_event(event);
        self.script_halted();
    }

    fn io_delivery(&mut self, delivery: engine::session::Delivery) {
        self.vm.deliver_routed(delivery);
        self.script_halted();
    }

    fn next_wake_ms(&mut self) -> Option<f64> {
        if self.script_halted() {
            return None;
        }
        let inner = &self.inner;
        if inner.paused.get() {
            return None;
        }
        let gesture = inner
            .tree
            .borrow()
            .next_gesture_deadline_ms()
            .map(|deadline| (deadline - self.gesture_clock_offset_ms).ceil());
        let list_wake = inner
            .tree
            .borrow()
            .drivers
            .next_wake_ms()
            .map(|deadline| (deadline - self.gesture_clock_offset_ms).ceil());
        self.vm
            .host
            .next_deadline()
            .map(|deadline| deadline as f64)
            .into_iter()
            .chain(gesture)
            .chain(list_wake)
            .min_by(f64::total_cmp)
    }

    fn take_cursor(&mut self) -> Option<style::Cursor> {
        self.inner.tree.borrow_mut().take_cursor()
    }

    fn begin_repaint_frame(&mut self, enabled: bool, frame_number: u64) {
        self.inner
            .tree
            .borrow_mut()
            .begin_repaint_frame(enabled, frame_number);
    }

    fn set_remote_overlay(&mut self, config: engine::tree::RemoteOverlayConfig) {
        self.inner.settings_frame.set(true);
        self.inner.tree.borrow_mut().set_remote_overlay(config);
    }

    fn repaint_leaderboard(&self, limit: usize) -> Vec<engine::tree::NodeRepaintStats> {
        self.inner.tree.borrow().repaint_leaderboard(limit)
    }

    fn take_picked_view(&mut self) -> Option<engine::tree::PickedViewEvent> {
        self.inner.tree.borrow_mut().take_picked_view()
    }

    fn inspector_revision(&self) -> Option<(u64, u64)> {
        let tree = self.inner.tree.borrow();
        Some((tree.layer_epoch(), tree.canvas_geometry_epoch()))
    }

    fn inspector_snapshot(&self) -> Option<String> {
        Some(self.inner.tree.borrow().debug_snapshot_limited(512))
    }

    fn inspector_snapshot_limited(&self, max_nodes: usize) -> Option<String> {
        Some(self.inner.tree.borrow().debug_inspector_snapshot(max_nodes))
    }

    fn inspect_layout_issues(&mut self) -> Option<String> {
        Some(self.inner.tree.borrow_mut().inspect_layout_issues())
    }

    fn inspector_probe(&self, x: f32, y: f32) -> Option<String> {
        Some(self.inner.tree.borrow().debug_probe(x, y))
    }
}

fn display_fault(message: &str, stack: &str) -> String {
    if stack.is_empty() {
        message.to_owned()
    } else {
        format!("{message}\n{stack}")
    }
}

impl JsSession {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "JavaScript f64 timestamps convert to milliseconds for the host clock"
    )]
    fn run_script_stage(
        &mut self,
        host: &Host,
        inner: &Inner,
        time: engine::session::FrameTime,
    ) -> Result<ScriptStageTiming, FrameHold> {
        let script_started = std::time::Instant::now();
        let _script_trace = tracing::debug_span!(target: "impasto::script", "script").entered();
        if let Err(error) = host.commit_pending() {
            return Err(FrameHold::Frame(error.to_string()));
        }
        let input_sync_layout_ms = inner.marks.sync_layout_ms.get();
        let mut io_ms = 0.0;
        let mut job_checkpoints_ms = [0.; 4];
        let mut cleanup_ms = 0.0;
        let mut flush_before_callbacks_ms = 0.0;
        let mut flush_after_callbacks_ms = 0.0;

        let stamp = std::time::Instant::now();
        let motion_span = tracing::trace_span!(target: "impasto::script", "motion_tick").entered();
        let mut tree = inner.tree.borrow_mut();
        let trace_enabled = tracing::enabled!(target: "impasto::layout", tracing::Level::DEBUG)
            || inner.trace.get()
            || inner.counters.get();
        inner.marks.trace_enabled.set(trace_enabled);
        tree.trace_text_probes(trace_enabled);
        tree.prepare_sync_stats();
        inner.ime.borrow_mut().sync_editor(&mut tree);
        if inner.reduce_motion.get() {
            tree.finish_motions_with(engine::motion::MotionEndReason::ReducedMotion);
        } else {
            tree.tick_motions(time.target_ms);
        }
        tree.sync_scroll_offsets();
        let mut notices = tree.tick(time.vsync_ms);
        notices.extend(tree.take_scroll_notices());
        drop(tree);
        drop(motion_span);
        let motion_ms = elapsed_ms(stamp);

        let mut dispatch_ms = 0.;
        if let Err(message) = measure_script(&inner.marks, &mut dispatch_ms, || {
            let _dispatch_span =
                tracing::trace_span!(target: "impasto::script", "dispatch_gestures").entered();
            dispatch_gestures(host, notices)
        }) {
            return Err(FrameHold::Frame(message));
        }
        if let Err(message) =
            drain_job_checkpoint(host, &inner.marks, &mut job_checkpoints_ms[0], 0)
        {
            return Err(FrameHold::Frame(message));
        }

        let paused = inner.paused.get();
        host.set_clock(time.mono_ms as i64);
        measure_script(&inner.marks, &mut io_ms, || {
            let _span = tracing::trace_span!(target: "impasto::script", "local_io").entered();
            if !paused {
                for message in deliver_errors(host) {
                    self.note_script_error(message);
                }
            }
            self.vm.drain_local_io();
        });

        let mut timer_ms = 0.;
        measure_script(&inner.marks, &mut timer_ms, || {
            let _timer_span = tracing::trace_span!(target: "impasto::script", "timers").entered();
            if let Err(message) = host.fire_timers() {
                self.note_script_error(message);
            }
        });
        if let Err(message) =
            drain_job_checkpoint(host, &inner.marks, &mut job_checkpoints_ms[1], 1)
        {
            return Err(FrameHold::Frame(message));
        }

        let mut raf_ms = 0.;
        measure_script(&inner.marks, &mut raf_ms, || {
            let _raf_span = tracing::trace_span!(target: "impasto::script", "raf").entered();
            if let Err(message) = host.fire_raf() {
                self.note_script_error(message);
            }
        });
        if let Err(message) =
            drain_job_checkpoint(host, &inner.marks, &mut job_checkpoints_ms[2], 2)
        {
            return Err(FrameHold::Frame(message));
        }

        // Settle completed/interrupted native timelines into JS Promises (zero JS cost if empty).
        if let Err(message) = host.settle_timelines() {
            self.note_script_error(message);
        }
        // Consume the tree's legacy completion queue even without JavaScript listeners.
        drop(inner.tree.borrow_mut().take_motion_end_events());
        // Frame listeners can read the graph updated by input, timers, and rAF.
        {
            let _trace = tracing::debug_span!(target: "impasto::script", "reactive").entered();
            if let Err(error) = measure_script(&inner.marks, &mut flush_before_callbacks_ms, || {
                self.run_reactive()
            }) {
                return Err(FrameHold::Frame(error));
            }
        }

        let frame_dt_ms = if paused {
            self.last_frame_mono_ms = None;
            time.interval_ms
        } else {
            let elapsed = self
                .last_frame_mono_ms
                .map(|previous| time.mono_ms - previous)
                .filter(|dt| dt.is_finite() && *dt > 0.0)
                .unwrap_or(time.interval_ms);
            self.last_frame_mono_ms = Some(time.mono_ms);
            elapsed
        };
        let mut callback_ms = 0.;
        if let Err(message) = measure_script(&inner.marks, &mut callback_ms, || {
            let _trace =
                tracing::debug_span!(target: "impasto::script", "frame_callbacks").entered();
            host.frame(time.target_ms, frame_dt_ms)
        }) {
            return Err(FrameHold::Frame(message));
        }
        if let Err(message) =
            drain_job_checkpoint(host, &inner.marks, &mut job_checkpoints_ms[3], 3)
        {
            return Err(FrameHold::Frame(message));
        }

        // Commit frame listeners' signal writes before layout reads the tree.
        {
            let _trace = tracing::debug_span!(target: "impasto::script", "reactive_post").entered();
            if let Err(error) = measure_script(&inner.marks, &mut flush_after_callbacks_ms, || {
                self.run_reactive()
            }) {
                return Err(FrameHold::Frame(error));
            }
        }
        measure_script(&inner.marks, &mut cleanup_ms, || {
            let _span = tracing::trace_span!(target: "impasto::script", "sweep_detached").entered();
            sweep_detached(host);
            if let Err(message) = host.settle_timelines() {
                self.note_script_error(message);
            }
        });
        let script_ms = elapsed_ms(script_started);
        let script_sync_layout_ms = inner.marks.sync_layout_ms.get() - input_sync_layout_ms;
        Ok(ScriptStageTiming {
            paused,
            input_sync_layout_ms,
            motion_ms,
            dispatch_ms,
            io_ms,
            timer_ms,
            raf_ms,
            callback_ms,
            job_checkpoints_ms,
            flush_before_callbacks_ms,
            flush_after_callbacks_ms,
            cleanup_ms,
            script_ms,
            script_sync_layout_ms,
        })
    }

    fn settle_frame_layout(
        &mut self,
        host: &Host,
        inner: &Inner,
        paused: bool,
    ) -> Result<LayoutSettleOutcome, FrameHold> {
        let mut style_flush_ms = 0.0;
        let mut layout_cb_sync_ms = 0.0;
        let before_layout = self.layout_notified_epoch;
        if let Err(message) = self.settle_styles_and_layout(&mut style_flush_ms, "layout") {
            return Err(FrameHold::Layout(message));
        }
        inner.tree.borrow_mut().sync_scroll_offsets();
        let (mut driver_ms, list_ops) =
            self.settle_drivers_and_lists(host, inner, &mut style_flush_ms)?;

        let layout_epoch = || {
            let tree = inner.tree.borrow();
            tree.has_layout().then(|| tree.layout_geometry_epoch())
        };
        let layout_due = || {
            host.observes_layout()
                && layout_epoch().is_some_and(|epoch| Some(epoch) != before_layout)
        };
        let mut sent_layout = false;
        let mut layout_cb_ms = 0.0;
        if layout_due() {
            sent_layout = true;
            let _trace =
                tracing::debug_span!(target: "impasto::script", "layout_callbacks").entered();
            let callback_started = std::time::Instant::now();
            let sync_before = inner.marks.sync_layout_ms.get();
            if let Err(message) = host.layout() {
                return Err(FrameHold::Frame(message));
            }
            // Layout listeners may schedule a further update for this frame.
            if let Err(error) = self.run_reactive() {
                return Err(FrameHold::Frame(error));
            }
            layout_cb_ms = elapsed_ms(callback_started);
            layout_cb_sync_ms += inner.marks.sync_layout_ms.get() - sync_before;
        }
        if let Err(message) =
            self.settle_styles_and_layout(&mut style_flush_ms, "layout_after_callbacks")
        {
            return Err(FrameHold::Layout(message));
        }

        let driver_started = std::time::Instant::now();
        let sync_before = inner.marks.sync_layout_ms.get();
        let thresholds = inner.tree.borrow_mut().update_scroll_thresholds();
        if thresholds.is_empty() {
            driver_ms += elapsed_ms(driver_started);
        } else {
            for (id, active) in thresholds {
                if let Err(message) = host.scroll_threshold(id, active) {
                    self.note_script_error(message);
                }
            }
            if let Err(error) = self.run_reactive() {
                return Err(FrameHold::Frame(error));
            }
            driver_ms +=
                elapsed_ms(driver_started) - (inner.marks.sync_layout_ms.get() - sync_before);
            match self.settle_styles_and_layout(&mut style_flush_ms, "layout_after_thresholds") {
                Err(message) => return Err(FrameHold::Layout(message)),
                Ok(true) if !sent_layout && layout_due() => {
                    let started = std::time::Instant::now();
                    let sync_before = inner.marks.sync_layout_ms.get();
                    if let Err(error) = host.layout().and_then(|()| self.run_reactive()) {
                        return Err(FrameHold::Frame(error));
                    }
                    layout_cb_ms += elapsed_ms(started);
                    layout_cb_sync_ms += inner.marks.sync_layout_ms.get() - sync_before;
                    if let Err(message) =
                        self.settle_styles_and_layout(&mut style_flush_ms, "layout_after_callbacks")
                    {
                        return Err(FrameHold::Layout(message));
                    }
                }
                _ => {}
            }
        }

        {
            let mut tree = inner.tree.borrow_mut();
            if let Err(error) = tree.solve_post_layout_constraints() {
                let message = error.to_string();
                drop(tree);
                return Err(FrameHold::Layout(message));
            }
        }
        let changes = inner.tree.borrow_mut().take_rect_changes();
        if !changes.is_empty() {
            if let Err(message) = host
                .rect_changes(&changes)
                .and_then(|()| self.run_reactive())
            {
                return Err(FrameHold::Frame(message));
            }
            match self.settle_styles_and_layout(&mut style_flush_ms, "layout_after_rect_changes") {
                Ok(true) => {}
                Ok(false) => {
                    let result = inner.tree.borrow_mut().solve_post_layout_constraints();
                    if let Err(error) = result {
                        return Err(FrameHold::Layout(error.to_string()));
                    }
                }
                Err(message) => return Err(FrameHold::Layout(message)),
            }
        }

        if layout_epoch() != before_layout || inner.tree.borrow().hover_needs_refresh() {
            let driver_started = std::time::Instant::now();
            let sync_before = inner.marks.sync_layout_ms.get();
            let hover_gestures = inner.tree.borrow_mut().refresh_hover();
            if hover_gestures.is_empty() {
                driver_ms += elapsed_ms(driver_started);
            } else {
                if let Err(message) = dispatch_gestures(host, hover_gestures) {
                    self.note_script_error(message);
                }
                if let Err(error) = self.run_reactive() {
                    return Err(FrameHold::Frame(error));
                }
                driver_ms +=
                    elapsed_ms(driver_started) - (inner.marks.sync_layout_ms.get() - sync_before);
                if let Err(message) =
                    self.settle_styles_and_layout(&mut style_flush_ms, "layout_after_hover")
                {
                    return Err(FrameHold::Layout(message));
                }
            }
        }

        self.layout_notified_epoch = layout_epoch();
        {
            let mut tree = inner.tree.borrow_mut();
            inner.driver_frame.set(tree.drivers.wants_frame(&tree));
            if tree.motion_active() || self.prefetching_list {
                tree.with_drivers(|drivers, tree| drivers.refresh_compositor_windows(tree));
            }
        }
        let canvas_stats = if paused {
            CanvasStats::default()
        } else {
            let _trace = tracing::debug_span!(target: "impasto::canvas", "canvas").entered();
            paint(host)
        };
        if let Some(message) = host.scene_fault() {
            return Err(FrameHold::Frame(message));
        }
        Ok(LayoutSettleOutcome {
            style_flush_ms,
            driver_ms,
            layout_cb_ms,
            layout_cb_sync_ms,
            list_ops,
            canvas_stats,
        })
    }

    fn settle_drivers_and_lists(
        &mut self,
        host: &Host,
        inner: &Inner,
        style_flush_ms: &mut f64,
    ) -> Result<(f64, u32), FrameHold> {
        let _driver_trace =
            tracing::debug_span!(target: "impasto::layout", "list_driver").entered();
        let driver_started = std::time::Instant::now();
        let sync_before = inner.marks.sync_layout_ms.get();
        const MAX_LIST_ROUNDS: usize = 4;
        let mut list_ops = 0_u32;
        let driver_events = driver::collect_driver_tick(inner);
        if !driver_events.is_empty() {
            if let Err(message) = host.driver_batch(&driver_events) {
                self.note_script_error(message);
            }
            if let Err(message) = self.run_reactive() {
                return Err(FrameHold::Frame(message));
            }
            if let Err(message) =
                self.settle_styles_and_layout(style_flush_ms, "layout_after_drivers")
            {
                return Err(FrameHold::Layout(message));
            }
        }
        for _ in 0..MAX_LIST_ROUNDS {
            let batches = inner
                .tree
                .borrow_mut()
                .with_drivers(|drivers, tree| drivers.tick_lists(tree));
            if batches.is_empty() {
                break;
            }
            for batch in &batches {
                list_ops = list_ops.saturating_add(engine::cast::u32_from_usize(batch.binds.len()));
            }
            if let Err(message) = host.bind_lists(&batches) {
                inner.tree.borrow_mut().with_drivers(|drivers, tree| {
                    drivers.hide_failed_list_binds(tree, &batches);
                });
                self.note_script_error(message);
                break;
            }
            if let Err(message) = self.run_reactive() {
                return Err(FrameHold::Frame(message));
            }
            if let Err(message) =
                self.settle_styles_and_layout(style_flush_ms, "layout_after_lists")
            {
                return Err(FrameHold::Layout(message));
            }
        }
        let driver_ms =
            elapsed_ms(driver_started) - (inner.marks.sync_layout_ms.get() - sync_before);
        Ok((driver_ms, list_ops))
    }

    fn record_and_snapshot(&mut self, inner: &Inner) -> RecordSnapshot {
        let mut tree = inner.tree.borrow_mut();
        tree.advance_overlay();
        let record_started = std::time::Instant::now();
        if tree.needs_paint() {
            let _trace =
                tracing::debug_span!(target: "impasto::render::record", "record_layers").entered();
            match tree.record_layers() {
                Ok(()) => self.note_record_ok(),
                Err(error) => {
                    let message = error.to_string();
                    self.note_record_err(&message);
                }
            }
            tracing::debug!(
                target: "impasto::render::record",
                visits = tree.layer_record_visits(),
                ops = tree.picture_writes(),
                "record_work"
            );
            tree.clear_paint();
        }
        // Fresh overflow findings go to the log as warnings; the
        // devtools layout page reads the full report on demand.
        for issue in tree.take_layout_issues() {
            tracing::warn!(
                target: "impasto::layout",
                axis = issue.axis.name(),
                parent = issue.parent.to_raw(),
                parent_size = issue.parent_size,
                used = issue.used,
                excess = issue.excess,
                child = issue.worst_child.to_raw(),
                "overflow"
            );
        }
        let record_ms = elapsed_ms(record_started);
        let epoch = tree.layer_epoch();
        let layers = if epoch != self.layer_epoch {
            self.layer_epoch = epoch;
            let _trace =
                tracing::debug_span!(target: "impasto::render::record", "publish_layer_tree")
                    .entered();
            Some(Arc::new(tree.layer_tree()))
        } else {
            None
        };
        let scene_delta = tree.take_scene_delta();
        let repaints = tree.take_repaints();
        let generation = tree.image_generation();
        let images = if generation != self.image_generation {
            self.image_generation = generation;
            Some(Arc::new(tree.image_census()))
        } else {
            None
        };
        let layout_report = tree.debug_scan_enabled().then(|| tree.layout_issues_json());
        let semantics_started = std::time::Instant::now();
        let semantics_span = tracing::debug_span!(target: "impasto::layout", "semantics").entered();
        let semantics = tree.semantics_patch();
        drop(semantics_span);
        let semantics_ms = elapsed_ms(semantics_started);
        let platform_views_started = std::time::Instant::now();
        let placements = tree.platform_views();
        let platform_views = if self.platform_views.as_ref() == placements.as_slice() {
            None
        } else {
            self.platform_views = placements.into();
            Some(Arc::clone(&self.platform_views))
        };
        let platform_views_ms = elapsed_ms(platform_views_started);
        let semantics_mode = tree.semantics_mode();
        let semantics_nodes = tree.semantics_count();
        let (layout_ms, sync_ms) = tree.layout_timing();
        let (sync_visited, sync_synced) = tree.sync_stats();
        let scroll_paint_updates = tree.take_scroll_paint_updates();
        let layout_trace = tree.take_layout_trace();
        let style_resolves = tree.take_style_resolves();
        let repaint_boundaries_dirtied = tree.take_repaint_boundaries_dirtied();
        if let Some(trigger) = layout_trace.root_trigger {
            let node = trigger.node.map_or(0, NodeId::to_raw);
            if let Some(rect) = trigger.node.and_then(|id| tree.rect(id).ok()) {
                tracing::debug!(
                    target: "impasto::layout",
                    cause = %trigger.cause,
                    node,
                    x = rect.x,
                    y = rect.y,
                    w = rect.w,
                    h = rect.h,
                    "root_layout_trigger"
                );
            } else {
                tracing::debug!(
                    target: "impasto::layout",
                    cause = %trigger.cause,
                    node,
                    "root_layout_trigger"
                );
            }
        }
        inner.ime.borrow_mut().sync_editor(&mut tree);
        drop(tree);
        self.vm.record_stack_samples();
        RecordSnapshot {
            layers,
            scene_delta,
            repaints,
            images,
            layout_report,
            semantics,
            platform_views,
            record_ms,
            semantics_ms,
            platform_views_ms,
            semantics_mode,
            semantics_nodes,
            layout_ms,
            sync_ms,
            sync_visited,
            sync_synced,
            scroll_paint_updates,
            layout_trace,
            style_resolves,
            repaint_boundaries_dirtied,
        }
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "JavaScript f64 trace metrics convert to integer microsecond trace fields"
    )]
    fn assemble_frame_output(
        &mut self,
        host: &Host,
        inner: &Inner,
        script: ScriptStageTiming,
        settled: LayoutSettleOutcome,
        snapshot: RecordSnapshot,
    ) -> engine::session::FrameOutput {
        let trace = engine::session::FrameTrace {
            nodes_created: inner.marks.nodes_created.take(),
            ffi_batches: 0,
            ffi_calls: inner.marks.ffi_calls.take(),
            mutation_ms: inner.marks.mutation_time.get().as_secs_f64() * 1000.0,
            sync_layout_ms: inner.marks.sync_layout_ms.get(),
            sync_layout_work_ms: inner.marks.sync_layout_work_ms.get(),
            sync_layout_count: inner.marks.sync_layout_count.get(),
            style_resolves: snapshot.style_resolves,
            repaint_boundaries_dirtied: snapshot.repaint_boundaries_dirtied,
            laywork_ms: snapshot.layout_trace.laywork_ms,
            layout_passes: snapshot.layout_trace.passes,
            root_layouts: snapshot.layout_trace.root_layouts,
            local_layouts: snapshot.layout_trace.local_layouts,
            same_text_layouts: snapshot.layout_trace.same_text_layouts,
            list_ops: settled.list_ops,
            text_reused: snapshot.layout_trace.text_reused,
            text_shaped: snapshot.layout_trace.text_shaped,
            layout_cause: snapshot.layout_trace.cause.name(),
            pointers: inner.marks.pointers.take(),
            keys: inner.marks.keys.take(),
            edits: inner.marks.edits.take(),
            ime: inner.marks.ime.take(),
            scrolls: inner.marks.scrolls.take(),
            focus: inner.marks.focus.take(),
            blur: inner.marks.blur.take(),
            gestures: inner.marks.gestures.take(),
            updates: host.take_reactive_updates(),
            sets: inner.marks.sets.take(),
            canvas_record_ms: settled.canvas_stats.record_ms,
            canvas_prepare_ms: settled.canvas_stats.prepare_ms,
            canvas_ops: settled.canvas_stats.ops,
            canvas_segments: settled.canvas_stats.segments,
            canvas_redraws: settled.canvas_stats.redraws,
            canvas_callbacks: settled.canvas_stats.callbacks,
            canvas_preparations: settled.canvas_stats.preparations,
            canvas_reused: settled.canvas_stats.reused,
        };
        tracing::debug!(
            target: "impasto::layout",
            roots = trace.root_layouts,
            local = trace.local_layouts,
            same_text = trace.same_text_layouts,
            pointer = trace.pointers,
            updates = trace.updates,
            sets = trace.sets,
            list_ops = trace.list_ops,
            draw = trace.canvas_callbacks,
            prepare = trace.canvas_preparations,
            commit = trace.canvas_redraws,
            "frame_work"
        );
        if snapshot.layout_trace.passes != 0 || snapshot.sync_visited != 0 {
            tracing::debug!(
                target: "impasto::layout",
                taffy_us = snapshot.layout_ms * 1000.0,
                sync_us = snapshot.sync_ms * 1000.0,
                hits = snapshot.layout_trace.cache_hits,
                misses = snapshot.layout_trace.cache_misses,
                shaped = snapshot.layout_trace.text_shaped,
                checked = snapshot.sync_visited,
                synced = snapshot.sync_synced,
                "layout_work"
            );
        }
        if snapshot.scroll_paint_updates != 0 {
            tracing::debug!(
                target: "impasto::layout",
                changes = snapshot.scroll_paint_updates,
                "scroll_work"
            );
        }
        let probes = snapshot.layout_trace.text_probes;
        if !probes.check_time.is_zero() {
            tracing::debug!(
                target: "impasto::layout",
                check_us = probes.check_time.as_micros() as u64,
                measure_us = probes.measure_time.as_micros() as u64,
                queries = probes.queries,
                intrinsic = probes.intrinsic,
                repeat = probes.repeated,
                hit = probes.cache_hits,
                miss = probes.cache_misses,
                "text_probes"
            );
        }
        if inner.marks.mutation_calls.get() != 0 {
            tracing::debug!(
                target: "impasto::script",
                mutations = inner.marks.mutation_calls.get(),
                equal = inner.marks.mutation_equal.get(),
                mutation_us = inner.marks.mutation_time.get().as_micros() as u64,
                text = inner.marks.text_writes.get(),
                "script_work"
            );
        }
        if inner.trace.get() {
            tracing::info!(
                target: "impasto::script",
                script_us = ((script.script_ms + settled.layout_cb_ms) * 1000.0).round() as u64,
                updates = trace.updates,
                sets = trace.sets,
                text_writes = inner.marks.text_writes.get(),
                text_probe_us = probes.check_time.as_micros() as u64,
                text_measure_us = probes.measure_time.as_micros() as u64,
                text_queries = probes.queries,
                text_intrinsic = probes.intrinsic,
                text_queries_repeated = probes.repeated,
                measure_hits = probes.cache_hits,
                measure_misses = probes.cache_misses,
                "frame"
            );
        }
        inner.marks.reset_trace();
        let again = self.wants_frame();
        engine::session::FrameOutput {
            layers: snapshot.layers,
            scene_delta: snapshot.scene_delta,
            again,
            ime: self.take_ime(),
            semantics: snapshot.semantics,
            platform_views: snapshot.platform_views,
            reloads: self.take_reloads(),
            clipboard: self.take_clipboard(),
            exit: self.take_exit(),
            images: snapshot.images,
            phases: Some(engine::session::FramePhases {
                script_ms: script.script_ms,
                layout_ms: snapshot.layout_ms,
                layout_cb_ms: settled.layout_cb_ms,
                layout_cb_sync_ms: settled.layout_cb_sync_ms,
                style_flush_ms: settled.style_flush_ms,
                driver_ms: settled.driver_ms,
                sync_ms: snapshot.sync_ms,
                record_ms: snapshot.record_ms,
                semantics_ms: snapshot.semantics_ms,
                platform_views_ms: snapshot.platform_views_ms,
                accessibility_ms: 0.0,
                semantics_mode: snapshot.semantics_mode,
                semantics_nodes: snapshot.semantics_nodes,
                script: engine::session::ScriptPhases {
                    motion_ms: script.motion_ms,
                    dispatch_ms: script.dispatch_ms,
                    timer_ms: script.timer_ms,
                    raf_ms: script.raf_ms,
                    callback_ms: script.callback_ms,
                    flush_ms: script.flush_before_callbacks_ms + script.flush_after_callbacks_ms,
                    flush_before_callbacks_ms: script.flush_before_callbacks_ms,
                    io_ms: script.io_ms,
                    microtask_ms: script.job_checkpoints_ms.iter().sum(),
                    job_checkpoints_ms: script.job_checkpoints_ms,
                    cleanup_ms: script.cleanup_ms,
                    input_sync_layout_ms: script.input_sync_layout_ms,
                    script_sync_layout_ms: script.script_sync_layout_ms,
                },
                trace,
            }),
            layout_report: snapshot.layout_report,
            repaints: snapshot.repaints,
        }
    }
}

struct ScriptStageTiming {
    paused: bool,
    input_sync_layout_ms: f64,
    motion_ms: f64,
    dispatch_ms: f64,
    io_ms: f64,
    timer_ms: f64,
    raf_ms: f64,
    callback_ms: f64,
    job_checkpoints_ms: [f64; 4],
    flush_before_callbacks_ms: f64,
    flush_after_callbacks_ms: f64,
    cleanup_ms: f64,
    script_ms: f64,
    script_sync_layout_ms: f64,
}

struct LayoutSettleOutcome {
    style_flush_ms: f64,
    driver_ms: f64,
    layout_cb_ms: f64,
    layout_cb_sync_ms: f64,
    list_ops: u32,
    canvas_stats: CanvasStats,
}

struct RecordSnapshot {
    layers: Option<Arc<engine::scene::LayerTree>>,
    scene_delta: Option<engine::scene::SceneDelta>,
    repaints: Option<engine::tree::FrameRepaintBatch>,
    images: Option<Arc<engine::semantics::ImageCensus>>,
    layout_report: Option<String>,
    semantics: Option<engine::semantics::SemanticsPatch>,
    platform_views: Option<Arc<[engine::tree::PlatformViewPlacement]>>,
    record_ms: f64,
    semantics_ms: f64,
    platform_views_ms: f64,
    semantics_mode: engine::semantics::SemanticsMode,
    semantics_nodes: u32,
    layout_ms: f64,
    sync_ms: f64,
    sync_visited: u32,
    sync_synced: u32,
    scroll_paint_updates: u32,
    layout_trace: engine::tree::LayoutTrace,
    style_resolves: u32,
    repaint_boundaries_dirtied: u32,
}

fn drain_job_checkpoint(
    host: &Host,
    marks: &FrameMarks,
    slot: &mut f64,
    checkpoint: u8,
) -> Result<(), String> {
    measure_script(marks, slot, || {
        let _span =
            tracing::trace_span!(target: "impasto::script", "drain_jobs", checkpoint).entered();
        host.drain_jobs()
    })
}

enum FrameHold {
    Frame(String),
    Layout(String),
}

impl FrameHold {
    fn into_output(self, session: &mut JsSession) -> engine::session::FrameOutput {
        match self {
            Self::Frame(message) => session.hold_frame(message),
            Self::Layout(message) => session.hold_layout(message),
        }
    }
}

//! Live QuickJS session. Tap handlers are JS values owned by the interpreter.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use impasto::session::{
    Brightness, InputEvent, Key, Metrics, ModuleConfig, PlatformSettings, Session,
};
use impasto::style::tailwind::{ClassEnvironment, Platform, Pointer};
use impasto::ui::{
    text::{Affinity, Shaper},
    tree::{FocusDirection, NodeId, Rect, Tree},
};

use crate::session::Error;

mod driver;

mod bridge;
mod commit;
mod frame;
mod ime;
mod input;
mod keys;
mod nodes;
mod pipeline;
mod session;
mod vm;
use bridge::*;
use frame::*;
use ime::ImeSync;
use keys::*;
use nodes::*;
use session::display_fault;
use vm::*;
#[cfg(test)]
pub(crate) use vm::{
    test_last_reclaimed_key_slots, test_set_fail_key_edge_at, test_set_fail_stage_edge,
    test_set_fail_stage3_diff, test_take_stage3_publish_log,
};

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
#[cfg(test)]
pub(super) use vm::declared_prop_and_gesture_names;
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
    pub(super) ime: RefCell<ImeSync>,
    pub(super) text_scale: Cell<f32>,
    pub(super) reduce_motion: Cell<bool>,
    pub(super) platform: RefCell<PlatformSettings>,
    pub(super) window_metrics: Cell<Metrics>,
    pub(super) window_display: RefCell<impasto::session::WindowDisplay>,
    pub(super) settings_frame: Cell<bool>,
    /// Copy or Cut text waiting for the platform clipboard.
    pub(super) clipboard: RefCell<Option<String>>,
    pub(super) config: ModuleConfig,
    pub(super) paused: Cell<bool>,
    pub(super) fonts: RefCell<FontBook>,
    pub(super) prefetches: RefCell<Vec<String>>,
    pub(super) cache_clears: RefCell<Vec<impasto::session::ImageCacheScope>>,
    pub(super) nodes_changed_since_gc: Cell<bool>,
    pub(super) marks: FrameMarks,
    pub(super) driver_frame: Cell<bool>,
    last_pointer: Cell<Option<impasto::ui::input::PointerEvent>>,
    active_pointers: RefCell<
        std::collections::HashMap<impasto::ui::input::PointerId, impasto::ui::input::PointerEvent>,
    >,
    trace: Cell<bool>,
    counters: Cell<bool>,
    /// Script failures waiting for [`impasto::session::Session::take_faults`].
    #[cfg(debug_assertions)]
    pub(super) dev_fonts: RefCell<std::collections::HashMap<String, String>>,
    pub(super) faults: RefCell<Vec<impasto::session::ScriptFault>>,
    pub(super) canvas: RefCell<CanvasSession>,
    pub(super) canvas_budget: Rc<impasto::ui::canvas::Budget>,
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

    fn new(
        shaper: impl Shaper + 'static,
        log: crate::session::ConsoleLog,
        config: ModuleConfig,
    ) -> Self {
        let settings = PlatformSettings::default();
        let tree = Tree::with_config(
            shaper,
            impasto::ui::tree::TreeConfig {
                class_env: class_environment(&settings, settings.brightness == Brightness::Dark),
                ..impasto::ui::tree::TreeConfig::default()
            },
        );
        Self {
            tree: RefCell::new(tree),
            log: Rc::from(log),
            ime: RefCell::new(ImeSync::new()),
            text_scale: Cell::new(1.0),
            reduce_motion: Cell::new(false),
            platform: RefCell::new(settings),
            window_metrics: Cell::new(Metrics::new(0.0, 0.0, 1.0)),
            window_display: RefCell::new(impasto::session::WindowDisplay::default()),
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
            trace: Cell::new(false),
            counters: Cell::new(false),
            #[cfg(debug_assertions)]
            dev_fonts: RefCell::default(),
            faults: RefCell::new(Vec::new()),
            canvas: RefCell::new(CanvasSession::new()),
            canvas_budget: Rc::new(impasto::ui::canvas::Budget::session()),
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
    platform_views: Arc<[impasto::ui::tree::PlatformViewPlacement]>,
    window_drag_regions: Arc<[impasto::ui::tree::WindowDragRegion]>,
    image_generation: u64,
    script_error: RefCell<Option<String>>,
    halt_reported: Cell<bool>,
    exit: Cell<bool>,
    /// A failed frame must not schedule another frame by itself.
    suppress_demand: Cell<bool>,
    ui_work_pending: bool,
    prefetching_list: bool,
    layout_notified_epoch: Option<u64>,
    reload_frame: Option<impasto::session::FrameOutput>,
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
        log: crate::session::ConsoleLog,
    ) -> Result<Self, Error> {
        Self::open_with(script, name, shaper, log, ModuleConfig::disconnected())
    }

    pub fn open_with(
        script: &str,
        name: &str,
        shaper: impl Shaper + 'static,
        log: crate::session::ConsoleLog,
        config: ModuleConfig,
    ) -> Result<Self, Error> {
        Self::open_source(script.as_bytes(), name, shaper, log, config)
    }

    pub fn open_source(
        script: &[u8],
        name: &str,
        shaper: impl Shaper + 'static,
        log: crate::session::ConsoleLog,
        config: ModuleConfig,
    ) -> Result<Self, Error> {
        Self::open_program(ProgramKind::Source(script), name, shaper, log, config)
    }

    pub(crate) fn open_trusted(
        program: crate::runtime::TrustedBytecode<'_>,
        name: &str,
        shaper: impl Shaper + 'static,
        log: crate::session::ConsoleLog,
        config: ModuleConfig,
    ) -> Result<Self, Error> {
        Self::open_program(ProgramKind::Trusted(program), name, shaper, log, config)
    }

    fn open_program(
        program: ProgramKind<'_>,
        name: &str,
        shaper: impl Shaper + 'static,
        log: crate::session::ConsoleLog,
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
            window_drag_regions: Arc::default(),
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

    fn hold_frame(&mut self, message: String) -> impasto::session::FrameOutput {
        self.note_script_error(message);
        self.suppress_demand.set(true);
        let inner = &self.inner;
        if !self.vm.host.is_halted() {
            sweep_detached(&self.vm.host);
        }
        inner.marks.reset();
        impasto::session::FrameOutput::unchanged()
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_live_counts(&self) -> (usize, usize) {
        let inner = &self.inner;
        (
            self.vm.host.reactive_slots(),
            inner.tree.borrow().live_node_count(),
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_eval(&self, script: &str) -> Result<(), String> {
        self.vm.host.with_turn(|ctx| {
            let result = ctx.eval::<(), _>(script);
            self.vm.host.finish(&ctx, "test", result)
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_verify_topology(&self) {
        self.vm.host.verify_topology();
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_motion_active(&self) -> bool {
        self.inner.tree.borrow().motion_active()
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_motion_counts(&self) -> (usize, usize, usize) {
        let tree = self.inner.tree.borrow();
        (
            tree.live_motion_value_count(),
            tree.active_timeline_count(),
            self.vm.host.pending_timeline_resolvers(),
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_install_gc_binding(&self) -> crate::runtime::js::Result<()> {
        self.vm.host.with(|ctx| {
            let gc = crate::runtime::js::Function::new(
                ctx.clone(),
                |ctx: crate::runtime::js::Ctx<'_>| ctx.run_gc(),
            )?;
            ctx.globals().set("collectGarbage", gc)
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_install_deadline_probes(&self) -> crate::runtime::js::Result<Rc<Cell<bool>>> {
        use crate::runtime::js::{Error as JsErr, Function};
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

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_reactive_slots(&self) -> (usize, usize) {
        self.vm
            .host
            .with(|ctx| crate::runtime::extension::reactive::slots(&ctx).unwrap_or_default())
    }

    #[cfg(feature = "ffi-counters")]
    pub fn ffi_reactive_slots(&self) -> (usize, usize) {
        self.vm
            .host
            .with(|ctx| crate::runtime::extension::reactive::slots(&ctx).unwrap_or_default())
    }

    #[cfg(feature = "ffi-counters")]
    pub fn ffi_eval(&mut self, source: &str) -> Result<String, String> {
        self.vm.host.devtools_eval(source)
    }

    #[cfg(feature = "ffi-counters")]
    pub fn ffi_collect_garbage(&mut self) -> Result<(), String> {
        self.vm.host.commit_pending().map_err(|e| e.to_string())?;
        self.inner.nodes_changed_since_gc.set(false);
        self.vm.host.with_turn(|ctx| {
            let result = crate::runtime::extension::reactive::collect_and_compact(&ctx);
            self.vm.host.finish(&ctx, "GC", result)
        })?;
        sweep_detached(&self.vm.host);
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_collect_garbage(&mut self) -> Result<(), String> {
        self.vm.host.commit_pending().map_err(|e| e.to_string())?;
        self.inner.nodes_changed_since_gc.set(false);
        self.vm.host.with_turn(|ctx| {
            let result = crate::runtime::extension::reactive::collect_and_compact(&ctx);
            self.vm.host.finish(&ctx, "GC", result)
        })?;
        sweep_detached(&self.vm.host);
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn test_text_spans(&self) -> Vec<impasto::ui::scene::TextSpan> {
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
            .execute_sync(impasto::ui::tree::ops::SyncOp::Focus(node))
            .is_ok();
        !self.script_halted() && focused
    }

    pub fn semantics(&mut self) -> Option<impasto::ui::semantics::SemanticsUpdate> {
        let inner = &self.inner;
        inner.tree.borrow().semantics()
    }

    pub fn take_script_error(&self) -> Option<String> {
        self.script_error.borrow_mut().take()
    }

    pub fn take_faults(&mut self) -> Vec<impasto::session::ScriptFault> {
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
            .push(impasto::session::ScriptFault {
                source,
                message: message.to_owned(),
                stack: String::new(),
            });
    }

    fn hold_layout(&mut self, message: String) -> impasto::session::FrameOutput {
        if self.script_halted() {
            self.inner.marks.reset();
            return impasto::session::FrameOutput::unchanged();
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

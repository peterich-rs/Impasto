use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use crate::session::{FrameOutput, FrameTime, IoEvent, Metrics};

use super::raster_engine::{RasterEngine, RasterPort};
use super::ui_frame::{fault_followup, on_frame};
use super::{
    AccessibilityState, Acks, CompositorState, DiagnosticsState, DropWait, ExitGuard,
    FramePipeline, ImageState, SurfaceState, UiEngine, WakeTimer, lock, on_command, refresh_wake,
    start_async,
};
use crate::host::command::{Command, FrameToken, SurfaceId, SurfaceTarget};
use crate::host::images::{ImageHandle, ImageReady};
use crate::host::queue::Inbox;
use crate::host::scheduler::FrameScheduler;
use crate::host::scheduler::Gpu;
use crate::host::surface::{SURFACE_OPEN_ATTEMPTS, SurfaceLifecycle};
use crate::host::{NativePtr, Presented, Surface, Vsync};

#[test]
fn a_rejected_font_is_logged_without_its_bytes() {
    let secret = b"SECRET-FONT-BYTES-DO-NOT-LOG";
    let lines = Arc::new(Mutex::new(Vec::new()));
    let capture = Capture(Arc::clone(&lines));
    tracing::subscriber::with_default(capture, || {
        let mut shaper = crate::raster::SkiaShaper::new(crate::raster::FontLibrary::new());
        assert!(!shaper.register("Custom", secret));
    });
    let lines = lines.lock().unwrap_or_else(|error| error.into_inner());
    assert!(!lines.is_empty(), "a bad face must be reported");
    let message = &lines[0];
    assert!(message.contains("Custom"), "{message}");
    assert!(message.contains("font"), "{message}");
    assert!(!message.contains("SECRET-FONT-BYTES"), "{message}");
}

struct NullServices;

impl crate::host::Services for NullServices {
    fn font(&self, _: &str) -> Option<&[u8]> {
        None
    }

    fn apply_ime(&self, _: &crate::session::ImeUpdate) {}
}

struct NullSurface;

impl Surface for NullSurface {
    fn present(
        &mut self,
        _: &mut dyn embedder::RasterBackendHost,
        _: crate::raster::PixelSize,
    ) -> Result<Presented, crate::raster::Status> {
        Ok(Presented::Continue)
    }
}

struct CountSurface {
    presents: Arc<AtomicU32>,
    pixels: Arc<Mutex<crate::raster::PixelSize>>,
}

impl Surface for CountSurface {
    fn present(
        &mut self,
        _: &mut dyn embedder::RasterBackendHost,
        pixels: crate::raster::PixelSize,
    ) -> Result<Presented, crate::raster::Status> {
        self.presents.fetch_add(1, Ordering::Relaxed);
        *lock(&self.pixels) = pixels;
        Ok(Presented::Continue)
    }
}

struct RecVsync {
    tokens: Mutex<Vec<FrameToken>>,
    hints: Mutex<Vec<(FrameToken, crate::host::FrameRateHint)>>,
    cancels: Mutex<u32>,
}

impl RecVsync {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            tokens: Mutex::new(Vec::new()),
            hints: Mutex::new(Vec::new()),
            cancels: Mutex::new(0),
        })
    }

    fn token_count(&self) -> usize {
        lock(&self.tokens).len()
    }

    fn last_token(&self) -> Option<FrameToken> {
        lock(&self.tokens).last().copied()
    }

    fn cancel_count(&self) -> u32 {
        *lock(&self.cancels)
    }
}

impl Vsync for RecVsync {
    fn bind(&self, _: Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>) {}

    fn request_frame(&self, token: FrameToken) {
        self.request_frame_with_rate(token, crate::host::FrameRateHint::Display);
    }

    fn request_frame_with_rate(&self, token: FrameToken, hint: crate::host::FrameRateHint) {
        lock(&self.tokens).push(token);
        lock(&self.hints).push((token, hint));
    }

    fn cancel_if_token(&self, _token: FrameToken) {
        *lock(&self.cancels) += 1;
    }
}

struct SessionLog {
    reloads: Vec<String>,
    io: Vec<IoEvent>,
    frames: Vec<FrameTime>,
    input_frame: Option<FrameTime>,
    pointer_frames: Vec<Option<FrameTime>>,
    wants: bool,
    launch_urls: Vec<String>,
    clipboard: Option<String>,
    idle_gc_needed: bool,
    frame_rate_policy: Option<crate::session::FrameRatePolicy>,
    script_deadline_ms: Option<f64>,
    gesture_deadline_ms: Option<f64>,
    list_wake_ms: Option<f64>,
    script_advances: Vec<i64>,
    script_invalidation: crate::session::ScriptInvalidation,
    motion_advances: Vec<FrameTime>,
}

struct MockSession {
    log: Rc<RefCell<SessionLog>>,
}

impl crate::session::Session for MockSession {
    fn prepare_platform_handoff(&mut self) -> bool {
        true
    }

    fn idle_gc_needed(&self) -> bool {
        self.log.borrow().idle_gc_needed
    }

    fn metrics(&mut self, _: &Metrics) {}

    fn prepare_frame_input(&mut self, time: FrameTime) {
        self.log.borrow_mut().input_frame = Some(time);
    }

    fn pointer(&mut self, _: crate::input::PointerEvent) {
        let mut log = self.log.borrow_mut();
        let time = log.input_frame;
        log.pointer_frames.push(time);
    }

    fn frame(&mut self, time: FrameTime) -> FrameOutput {
        let mut log = self.log.borrow_mut();
        log.frames.push(time);
        let mut output = FrameOutput::unchanged();
        output.clipboard = log.clipboard.take();
        output.reloads = std::mem::take(&mut log.reloads);
        output
    }

    fn advance_script_deadline(&mut self, mono_ms: i64) -> crate::session::ScriptInvalidation {
        let mut log = self.log.borrow_mut();
        log.script_advances.push(mono_ms);
        if log
            .script_deadline_ms
            .is_some_and(|deadline| deadline <= mono_ms as f64)
        {
            log.script_deadline_ms = None;
        }
        log.script_invalidation
    }

    fn advance_motion_deadline(&mut self, time: FrameTime) -> crate::session::MotionInvalidation {
        self.log.borrow_mut().motion_advances.push(time);
        crate::session::MotionInvalidation::Unchanged
    }

    fn next_script_deadline_ms(&mut self) -> Option<f64> {
        self.log.borrow().script_deadline_ms
    }

    fn next_gesture_deadline_ms(&self) -> Option<f64> {
        self.log.borrow().gesture_deadline_ms
    }

    fn next_list_wake_ms(&self) -> Option<f64> {
        self.log.borrow().list_wake_ms
    }

    fn wants_frame(&mut self) -> bool {
        self.log.borrow().wants
    }

    fn frame_rate_policy(&self) -> crate::session::FrameRatePolicy {
        self.log
            .borrow()
            .frame_rate_policy
            .unwrap_or(crate::session::FrameRatePolicy::High)
    }

    fn explicit_frame_rate_policy(&self) -> Option<crate::session::FrameRatePolicy> {
        self.log.borrow().frame_rate_policy
    }

    fn io_event(&mut self, event: IoEvent) {
        self.log.borrow_mut().io.push(event);
    }

    fn set_launch_url(&mut self, url: &str) {
        self.log.borrow_mut().launch_urls.push(url.to_owned());
    }
}

struct TestHarness {
    runtime: UiEngine,
    acks: Arc<Acks>,
    vsync: Arc<RecVsync>,
    session: Rc<RefCell<SessionLog>>,
    wake_runner: Arc<crate::host::ManualTaskRunner>,
    wake_inbox: Arc<Inbox>,
}

impl TestHarness {
    fn new() -> Self {
        let library = crate::raster::FontLibrary::new();
        let raster = Rc::new(RefCell::new(
            crate::raster::Rasterizer::create(
                crate::raster::RasterOptions::default(),
                library.clone(),
            )
            .unwrap_or_else(|error| panic!("{error}")),
        ));
        let vsync = RecVsync::new();
        let log = Rc::new(RefCell::new(SessionLog {
            reloads: Vec::new(),
            io: Vec::new(),
            frames: Vec::new(),
            input_frame: None,
            pointer_frames: Vec::new(),
            wants: false,
            launch_urls: Vec::new(),
            clipboard: None,
            idle_gc_needed: false,
            frame_rate_policy: None,
            script_deadline_ms: None,
            gesture_deadline_ms: None,
            list_wake_ms: None,
            script_advances: Vec::new(),
            script_invalidation: crate::session::ScriptInvalidation::Unchanged,
            motion_advances: Vec::new(),
        }));
        let wake_runner = Arc::new(crate::host::ManualTaskRunner::default());
        let wake_inbox = Arc::new(Inbox::new());
        let shaper = Rc::new(RefCell::new(crate::raster::SkiaShaper::new(library)));
        let aliases = Arc::default();
        let runtime = UiEngine {
            inbox: Arc::new(Inbox::new()),
            graphics: RasterPort::Local(Box::new(RasterEngine::new(
                super::raster_engine::RasterEngineConfig {
                    raster,
                    load_image: Arc::new(|_| true),
                    busy: Arc::new(crate::host::watchdog::Busy::new()),
                    clock: Arc::new(crate::host::ManualTaskRunner::default()),
                    aliases: Arc::clone(&aliases),
                    surfaces: SurfaceLifecycle::new(),
                    open_surface: Box::new(|_, _| Ok(Box::new(NullSurface))),
                    upload: Arc::new(Mutex::new(None)),
                    performance_hint: None,
                },
            ))),
            busy: Arc::new(crate::host::watchdog::Busy::new()),
            loop_state: super::FrameLoopState {
                frames: FramePipeline::default(),
                scheduler: FrameScheduler::new(),
                vsync: Arc::clone(&vsync) as Arc<dyn Vsync>,
                power_source: crate::host::PowerSource::default(),
                last_vsync: None,
                frame_number: 0,
                interaction: None,
                queue_placement: "shared",
                wake: WakeTimer::new(
                    Arc::clone(&wake_runner) as Arc<dyn crate::host::TaskRunner>,
                    Arc::clone(&wake_inbox),
                ),
                compositor: CompositorState::new(Arc::default(), false),
                surface: SurfaceState::new(),
                performance_hint: None,
                startup: None,
            },
            host: super::SessionHost {
                shaper,
                services: Box::new(NullServices),
                session: Some(Box::new(MockSession {
                    log: Rc::clone(&log),
                })),
                plugins: None,
                registry: Arc::new(crate::session::ModuleRegistry::new(Vec::new())),
                _window: Arc::new(super::Poster::detached(Arc::new(Inbox::new()))),
                latest: None,
                input: crate::host::input::Input::new(),
                idle_gc: Default::default(),
                images: ImageState::new(aliases, None),
                accessibility: AccessibilityState::new(true),
                diagnostics: DiagnosticsState::new(None, None, None, false, Vec::new(), None),
            },
        };
        Self {
            runtime,
            acks: Arc::new(Acks::new()),
            vsync,
            session: log,
            wake_runner,
            wake_inbox,
        }
    }

    fn command(&mut self, command: Command) -> bool {
        on_command(&mut self.runtime, command, None, &self.acks)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    fn open_dummy(&mut self) -> SurfaceId {
        let id = SurfaceId::fresh();
        assert!(!self.command(Command::SurfaceReady(SurfaceTarget::new(
            id,
            NativePtr(std::ptr::null_mut()),
            Metrics::new(360.0, 640.0, 2.0),
        ))));
        assert!(self.runtime.graphics.local().surface_is_open());
        id
    }

    fn frame_count(&self) -> usize {
        self.session.borrow().frames.len()
    }
}

pub(super) fn runtime_with_pending_idle_gc() -> UiEngine {
    let harness = TestHarness::new();
    harness.session.borrow_mut().idle_gc_needed = true;
    harness.runtime
}

fn now() -> FrameTime {
    FrameTime {
        vsync_ms: 1.0,
        target_ms: 1.0,
        interval_ms: 16.0,
        mono_ms: 1.0,
    }
}

#[test]
fn queued_pointer_uses_the_frame_time_before_dispatch() {
    let mut harness = TestHarness::new();
    harness.open_dummy();
    let token = harness
        .vsync
        .last_token()
        .expect("surface requests a frame");
    assert!(!harness.command(Command::Frame { token, time: now() }));
    let release = crate::input::PointerEvent::wheel_with_phase(
        10.0,
        10.0,
        500.0,
        0.0,
        0.0,
        crate::input::ScrollPhase::Ended,
    );
    assert!(!harness.command(Command::Pointer(release)));
    let time = FrameTime {
        vsync_ms: 500.0,
        target_ms: 508.0,
        interval_ms: 8.0,
        mono_ms: 120.0,
    };
    let token = harness
        .vsync
        .last_token()
        .expect("pointer requests a frame");
    assert!(!harness.command(Command::Frame { token, time }));
    assert_eq!(harness.session.borrow().pointer_frames, [Some(time)]);
}

#[test]
fn a_full_frame_pipeline_defers_while_one_frame_is_in_flight() {
    let mut harness = TestHarness::new();
    harness.open_dummy();
    assert!(harness.runtime.loop_state.frames.admit());
    harness.runtime.loop_state.frames.submit();
    assert!(harness.runtime.loop_state.frames.is_busy());
    let token = harness
        .vsync
        .last_token()
        .expect("surface requests a frame");
    assert!(!harness.command(Command::Frame { token, time: now() }));
    assert_eq!(harness.frame_count(), 0);
    assert!(harness.runtime.loop_state.frames.waiting);
    assert!(harness.runtime.loop_state.frames.complete());
    assert!(!harness.runtime.loop_state.frames.is_busy());
    assert!(harness.runtime.loop_state.frames.admit());
}

#[test]
fn ui_frame_rate_follows_policy_without_unrequested_slow_track_throttling() {
    use crate::{
        motion::{AnimProp, Easing, Tween},
        session::FrameRatePolicy,
        text::MonoShaper,
        tree::Tree,
    };

    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.column(0.0).unwrap();
    let node = tree.opacity(200).unwrap();
    let child = tree.decorated([200, 0, 0, 255], 0.0).unwrap();
    tree.set_size(child, 40.0, 40.0).unwrap();
    tree.add_child(node, child).unwrap();
    tree.add_child(root, node).unwrap();
    tree.layout().unwrap();
    tree.animate(
        node,
        AnimProp::Opacity,
        Box::new(Tween {
            from: 0.2,
            to: 0.7,
            duration_ms: 1000.0,
            easing: Easing::Linear,
        }),
    );
    tree.record_layers().unwrap();
    let scene = Arc::new(tree.layer_tree());
    assert_eq!(scene.tracks.len(), 1);

    let mut harness = TestHarness::new();
    harness.runtime.host.latest = Some(scene);
    harness.runtime.loop_state.last_vsync = Some(now());

    // Default High policy stays Interactive even when idle without pointer activity.
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Interactive
    );
    harness.runtime.loop_state.interaction = Some(1);
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Interactive
    );
    harness.runtime.loop_state.interaction = None;
    for _ in 0..4 {
        assert_eq!(
            super::ui_frame_rate(&mut harness.runtime),
            crate::host::FrameRateHint::Interactive
        );
    }

    // Adaptive policy steps down to Hz30 for slow tracks once idle.
    harness.session.borrow_mut().frame_rate_policy = Some(FrameRatePolicy::Adaptive);
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Hz30
    );
    harness.runtime.loop_state.interaction = Some(1);
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Interactive
    );
    harness.runtime.loop_state.interaction = None;
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Interactive
    );
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Interactive
    );
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Hz30
    );

    // Explicit policies apply immediately even when pointer interaction is active.
    harness.runtime.loop_state.interaction = Some(1);
    harness.session.borrow_mut().frame_rate_policy = Some(FrameRatePolicy::Hz60);
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Hz60
    );
    harness.session.borrow_mut().frame_rate_policy = Some(FrameRatePolicy::Hz30);
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Hz30
    );
    harness.session.borrow_mut().frame_rate_policy = Some(FrameRatePolicy::Hz24);
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Low
    );
}

#[test]
fn default_frame_rate_policy_follows_power_source_unless_explicitly_overridden() {
    use crate::session::FrameRatePolicy;

    let mut harness = TestHarness::new();
    // External power defaults to High (Interactive).
    assert_eq!(
        super::effective_frame_rate_policy(&harness.runtime),
        FrameRatePolicy::High
    );
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Interactive
    );

    // Unplugging switches the default policy to Display without interrupting compositor state.
    assert!(!harness.command(Command::PowerSource(crate::host::PowerSource::Battery)));
    assert_eq!(
        super::effective_frame_rate_policy(&harness.runtime),
        FrameRatePolicy::Display
    );
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Display
    );
    assert_eq!(
        harness.runtime.loop_state.compositor.mode.policy(),
        FrameRatePolicy::Display
    );

    // Explicit script override wins even on battery.
    harness.session.borrow_mut().frame_rate_policy = Some(FrameRatePolicy::High);
    assert_eq!(
        super::effective_frame_rate_policy(&harness.runtime),
        FrameRatePolicy::High
    );
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Interactive
    );

    // Clearing the explicit override returns to battery Display, and re-plugging returns to High.
    harness.session.borrow_mut().frame_rate_policy = None;
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Display
    );
    assert!(!harness.command(Command::PowerSource(crate::host::PowerSource::External)));
    assert_eq!(
        super::ui_frame_rate(&mut harness.runtime),
        crate::host::FrameRateHint::Interactive
    );
    assert_eq!(
        harness.runtime.loop_state.compositor.mode.policy(),
        FrameRatePolicy::High
    );
}

#[test]
fn launch_url_delivers_and_arms_an_idle_surface() {
    let mut harness = TestHarness::new();
    harness.open_dummy();
    harness.runtime.loop_state.scheduler.cancel();
    assert!(!harness.runtime.loop_state.scheduler.token_armed());

    assert!(!harness.command(Command::LaunchUrl("https://app.example/item".into())));
    assert!(harness.runtime.loop_state.scheduler.token_armed());
    assert_eq!(
        harness.session.borrow().launch_urls.as_slice(),
        ["https://app.example/item"]
    );
}

#[test]
fn empty_launch_url_does_not_reach_the_session() {
    let mut harness = TestHarness::new();
    assert!(!harness.command(Command::LaunchUrl(String::new())));
    assert!(harness.session.borrow().launch_urls.is_empty());
}

#[test]
fn wake_while_paused_does_not_frame() {
    let mut harness = TestHarness::new();
    harness.open_dummy();
    assert!(!harness.command(Command::Lifecycle(crate::session::Lifecycle::Paused)));
    assert!(harness.runtime.host.input.is_paused());
    assert!(!harness.command(Command::Wake));
    assert_eq!(harness.frame_count(), 0);
}

#[test]
fn wake_does_not_cancel_an_armed_vsync() {
    let mut harness = TestHarness::new();
    harness.open_dummy();
    let token = harness
        .vsync
        .last_token()
        .expect("SurfaceReady arms one vsync token");
    let cancels_before = harness.vsync.cancel_count();
    assert!(!harness.command(Command::Wake));
    assert_eq!(harness.frame_count(), 0);
    assert_eq!(harness.vsync.cancel_count(), cancels_before);
    assert!(!harness.command(Command::Frame { token, time: now() }));
    assert_eq!(harness.frame_count(), 1);
}

#[test]
fn wake_without_an_armed_token_runs_a_frame() {
    let mut harness = TestHarness::new();
    harness.open_dummy();
    let token = harness
        .vsync
        .last_token()
        .expect("SurfaceReady arms one vsync token");
    assert!(!harness.command(Command::Frame { token, time: now() }));
    // SurfaceReady arms twice; the leftover pending token is not a timer wake.
    harness.runtime.cancel_vsync();
    let frames_before = harness.frame_count();
    assert!(!harness.command(Command::Wake));
    assert!(
        harness.frame_count() > frames_before,
        "an idle surface must still run a timer wake"
    );
}

#[test]
fn resumed_replaces_a_stuck_armed_token() {
    let mut harness = TestHarness::new();
    harness.open_dummy();
    let stuck = harness
        .vsync
        .last_token()
        .expect("SurfaceReady arms one vsync token");
    assert!(
        harness.runtime.loop_state.scheduler.request().is_none(),
        "an armed token must block the next request"
    );
    let cancels_before = harness.vsync.cancel_count();
    assert!(!harness.command(Command::Lifecycle(crate::session::Lifecycle::Resumed)));
    assert!(harness.vsync.cancel_count() > cancels_before);
    let next = harness
        .vsync
        .last_token()
        .expect("Resumed arms a replacement token");
    assert_ne!(next, stuck);
    assert!(harness.runtime.loop_state.scheduler.accept(next));
}

#[test]
fn resumed_clears_present_backoff_and_rearms() {
    let mut harness = TestHarness::new();
    let target = SurfaceTarget::new(
        SurfaceId::fresh(),
        NativePtr(std::ptr::null_mut()),
        Metrics::new(360.0, 640.0, 2.0),
    );
    harness
        .runtime
        .graphics
        .local()
        .fail_surface_attempt(target, SURFACE_OPEN_ATTEMPTS - 1);
    assert!(
        harness
            .runtime
            .graphics
            .local()
            .take_pending_surface_attempt()
            .is_none()
    );
    harness.runtime.graphics.local().set_needs_present(false);
    harness.runtime.graphics.local().set_present_failures(3);
    harness.runtime.loop_state.surface.present_retry_at = Some(1);
    assert!(!harness.command(Command::Lifecycle(crate::session::Lifecycle::Resumed)));
    assert!(harness.runtime.graphics.local().needs_present());
    assert_eq!(harness.runtime.graphics.local().present_failures(), 0);
    assert!(
        harness
            .runtime
            .loop_state
            .surface
            .present_retry_at
            .is_none()
    );
    assert!(
        harness
            .runtime
            .graphics
            .local()
            .take_pending_surface_attempt()
            .is_some()
    );
}

#[test]
fn visible_inactive_window_recovers_frames_after_being_hidden() {
    let mut harness = TestHarness::new();
    harness.open_dummy();
    let before = harness.vsync.last_token();
    assert!(!harness.command(Command::Lifecycle(crate::session::Lifecycle::Hidden)));
    assert!(harness.runtime.host.input.is_paused());

    assert!(!harness.command(Command::Lifecycle(crate::session::Lifecycle::Inactive)));
    assert!(!harness.runtime.host.input.is_paused());
    let token = harness
        .vsync
        .last_token()
        .expect("visible window arms vsync");
    assert_ne!(Some(token), before);
    assert!(!harness.command(Command::Frame { token, time: now() }));
    assert_eq!(harness.frame_count(), 1);
}

#[test]
fn memory_warning_drops_installed_list_and_trims_images() {
    let mut harness = TestHarness::new();
    let request = harness
        .runtime
        .graphics
        .local()
        .request_image("asset:logo", 1)
        .expect("pending decode");
    let img = test_rgba_handle("asset:logo", request.generation, false, [0; 4]);
    harness
        .runtime
        .graphics
        .local()
        .apply_image_for_test(ImageReady::Decoded(img));
    assert!(
        harness
            .runtime
            .graphics
            .local()
            .contains_image("asset:logo", 1)
    );
    harness.runtime.graphics.local().set_installed_scale(2.0);
    let tokens_before = harness.vsync.token_count();
    assert!(!harness.command(Command::MemoryWarning));
    assert!(!harness.runtime.graphics.local().has_installed_scene());
    assert!(
        !harness
            .runtime
            .graphics
            .local()
            .contains_image("asset:logo", 1)
    );
    assert_eq!(harness.runtime.graphics.local().gpu(), Gpu::Flush);
    assert!(harness.vsync.token_count() > tokens_before);
}

#[test]
fn hidden_flushes_the_gpu_and_does_not_acquire() {
    let presents = Arc::new(AtomicU32::new(0));
    let mut harness = TestHarness::new();
    let counted = Arc::clone(&presents);
    harness
        .runtime
        .graphics
        .local()
        .set_open_surface(Box::new(move |_, _| {
            let presents = Arc::clone(&counted);
            Ok(Box::new(CountSurface {
                presents,
                pixels: Arc::new(Mutex::new(crate::raster::PixelSize::default())),
            }))
        }));
    harness.open_dummy();
    harness.runtime.host.latest = Some(Arc::new(crate::scene::LayerTree::empty()));
    harness.runtime.graphics.local().set_installed_scale(2.0);
    harness.runtime.graphics.local().set_needs_present(true);
    assert!(!harness.command(Command::Lifecycle(crate::session::Lifecycle::Hidden)));
    assert_eq!(harness.runtime.graphics.local().gpu(), Gpu::Flush);
    assert!(!harness.runtime.graphics.local().has_installed_scene());
    assert!(harness.runtime.host.input.is_paused());
    assert!(!on_frame(&mut harness.runtime, now(), false, None, &harness.acks).unwrap());
    assert_eq!(presents.load(Ordering::Relaxed), 0);
    harness.runtime.graphics.local().set_gpu(Gpu::Dead);
    harness.runtime.host.input.resume();
    assert!(!on_frame(&mut harness.runtime, now(), false, None, &harness.acks).unwrap());
    assert_eq!(presents.load(Ordering::Relaxed), 0);
}

#[test]
fn present_passes_the_pixels_the_host_posted() {
    let seen = Arc::new(Mutex::new(crate::raster::PixelSize::default()));
    let mut harness = TestHarness::new();
    let seen_open = Arc::clone(&seen);
    harness
        .runtime
        .graphics
        .local()
        .set_open_surface(Box::new(move |_, _| {
            Ok(Box::new(CountSurface {
                presents: Arc::new(AtomicU32::new(0)),
                pixels: Arc::clone(&seen_open),
            }))
        }));
    harness.open_dummy();
    harness.runtime.host.latest = Some(Arc::new(crate::scene::LayerTree::empty()));
    harness.runtime.graphics.local().set_installed_scale(2.0);
    harness.runtime.loop_state.surface.point_scale = 2.0;
    harness.runtime.graphics.local().set_needs_present(true);
    assert!(!on_frame(&mut harness.runtime, now(), false, None, &harness.acks).unwrap());
    assert_eq!(*lock(&seen), crate::raster::PixelSize::new(720, 1280));
}

#[test]
fn device_loss_keeps_the_latest_layers_and_requests_a_fresh_submission() {
    struct LostDevice(Arc<AtomicU32>);

    impl Surface for LostDevice {
        fn present(
            &mut self,
            _: &mut dyn embedder::RasterBackendHost,
            _: crate::raster::PixelSize,
        ) -> Result<Presented, crate::raster::Status> {
            Err(crate::raster::Status::DeviceLost)
        }

        fn recover_device(
            &mut self,
            _: &mut dyn embedder::RasterBackendHost,
            _: crate::raster::PixelSize,
        ) -> Result<(), crate::raster::Status> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    let recoveries = Arc::new(AtomicU32::new(0));
    let counted = Arc::clone(&recoveries);
    let mut harness = TestHarness::new();
    harness
        .runtime
        .graphics
        .local()
        .set_open_surface(Box::new(move |_, _| {
            Ok(Box::new(LostDevice(Arc::clone(&counted))))
        }));
    harness.open_dummy();
    let latest = Arc::new(crate::scene::LayerTree::empty());
    harness.runtime.host.latest = Some(Arc::clone(&latest));
    harness.runtime.graphics.local().set_installed_scale(2.0);
    harness.runtime.loop_state.surface.point_scale = 2.0;
    harness.runtime.graphics.local().set_needs_present(true);

    let token = harness.vsync.last_token().expect("initial vsync");
    assert!(!harness.command(Command::Frame { token, time: now() }));
    assert_eq!(recoveries.load(Ordering::Relaxed), 1);
    assert!(!harness.runtime.graphics.local().has_installed_scene());
    assert_eq!(harness.runtime.graphics.local().gpu(), Gpu::Flush);
    assert!(
        harness
            .runtime
            .host
            .latest
            .as_ref()
            .is_some_and(|tree| Arc::ptr_eq(tree, &latest))
    );
    assert_ne!(harness.vsync.last_token(), Some(token));
}

#[test]
fn io_event_arms_only_when_session_wants_frame() {
    let mut harness = TestHarness::new();
    let tokens_before = harness.vsync.token_count();
    assert!(!harness.command(Command::Io(IoEvent::Plugin {
        token: 7,
        result: crate::session::PluginResult::Failed {
            message: "offline".into(),
        },
    })));
    assert!(
        matches!(
            harness.session.borrow().io.last(),
            Some(IoEvent::Plugin { token: 7, .. })
        ),
        "plugin failure completion must reach the session"
    );
    assert_eq!(harness.vsync.token_count(), tokens_before);
    harness.session.borrow_mut().wants = true;
    assert!(!harness.command(Command::Io(IoEvent::Plugin {
        token: 8,
        result: crate::session::PluginResult::Done(crate::session::PluginValue::Null),
    })));
    assert!(
        matches!(
            harness.session.borrow().io.last(),
            Some(IoEvent::Plugin { token: 8, .. })
        ),
        "plugin completion must reach the session"
    );
    assert!(harness.vsync.token_count() > tokens_before);
}

#[test]
fn faults_arm_one_extra_frame_then_stop_when_held() {
    let listener = crate::session::ScriptFault {
        source: "listener",
        message: "boom".into(),
        stack: "at f".into(),
    };
    let frame = crate::session::ScriptFault {
        source: "frame",
        message: "interrupted (frame)".into(),
        stack: String::new(),
    };
    let first = fault_followup(false, std::slice::from_ref(&listener));
    assert!(first.arm_extra);
    assert!(!first.stop_again);
    assert!(first.diag_armed);
    let second = fault_followup(true, &[frame]);
    assert!(!second.arm_extra);
    assert!(second.stop_again);
    let quiet = fault_followup(true, &[]);
    assert!(!quiet.diag_armed);
}

#[test]
fn a_panicking_frame_stays_on_the_render_thread() {
    struct PanicSession;
    impl crate::session::Session for PanicSession {
        fn metrics(&mut self, _: &Metrics) {}
        fn pointer(&mut self, _: crate::input::PointerEvent) {}
        fn frame(&mut self, _: FrameTime) -> FrameOutput {
            panic!("js host");
        }
    }
    let mut harness = TestHarness::new();
    harness.open_dummy();
    harness.runtime.host.session = Some(Box::new(PanicSession));
    let token = harness
        .vsync
        .last_token()
        .expect("SurfaceReady arms one vsync token");
    assert!(!harness.command(Command::Frame { token, time: now() }));
}

#[test]
fn stale_frame_token_is_dropped() {
    let mut harness = TestHarness::new();
    harness.open_dummy();
    let armed = harness
        .vsync
        .last_token()
        .expect("SurfaceReady arms one vsync token");
    assert!(!harness.command(Command::Frame {
        token: FrameToken(armed.0.wrapping_add(1)),
        time: now(),
    }));
    assert_eq!(harness.frame_count(), 0);
}

#[test]
fn dropped_surface_cancels_vsync_and_scheduler() {
    let mut harness = TestHarness::new();
    let id = harness.open_dummy();
    assert!(harness.acks.arm(id));
    assert!(!harness.acks.poll(id));
    harness.runtime.graphics.local().set_installed_scale(1.0);
    let cancels_before = harness.vsync.cancel_count();
    assert!(!harness.command(Command::SurfaceDestroyed { id }));
    assert!(!harness.runtime.graphics.local().has_installed_scene());
    assert!(!harness.runtime.graphics.local().surface_is_open());
    assert!(harness.acks.poll(id));
    assert!(harness.vsync.cancel_count() > cancels_before);
    assert!(
        harness.runtime.loop_state.scheduler.request().is_some(),
        "cancel must drop the armed token so the next request is accepted"
    );
}

#[test]
fn renderer_exit_completes_existing_and_future_surface_teardown() {
    let acks = Arc::new(Acks::new());
    let pending = SurfaceId::fresh();
    let late = SurfaceId::fresh();
    assert!(acks.arm(pending));
    assert!(!acks.poll(pending));
    let (done, exited) = mpsc::channel();
    ExitGuard {
        done: Some(done),
        acks: Arc::clone(&acks),
        inbox: Arc::new(Inbox::new()),
    }
    .finish(Ok(()));

    assert!(matches!(exited.try_recv(), Ok(Ok(()))));
    assert!(!acks.arm(late));
    assert!(acks.poll(pending));
    assert!(acks.poll(late));
    DropWait { acks }.wait(pending);
}

#[test]
fn closing_during_preparation_reports_cancelled_once() {
    use crate::host::BootError;
    use std::time::Duration;

    let (entered, preparing) = mpsc::channel();
    let (proceed, released) = mpsc::channel();
    let (report, ready) = mpsc::channel();
    let timeout = Duration::from_secs(5);
    let worker_pool = crate::host::WorkerPool::new().expect("host runtime");
    let link = start_async(
        worker_pool,
        move || {
            entered.send(()).unwrap();
            released.recv_timeout(timeout).unwrap();
            Err(BootError::Platform("injected preparation failure".into()))
        },
        move |status| report.send(status).unwrap(),
    )
    .expect("spawn render thread");

    preparing
        .recv_timeout(timeout)
        .expect("preparation started");
    assert!(matches!(ready.try_recv(), Err(mpsc::TryRecvError::Empty)));
    link.request_shutdown();
    proceed.send(()).unwrap();

    assert!(matches!(
        ready.recv_timeout(timeout),
        Ok(Err(BootError::Cancelled))
    ));
    assert!(matches!(
        link.shutdown_and_join(),
        Err(BootError::Cancelled)
    ));
    assert!(matches!(
        ready.recv_timeout(timeout),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
}

#[test]
fn platform_shutdown_joins_ui_boot_and_raster_with_or_without_pending_handoff() {
    use crate::host::runtime::boot::{PlatformHandoff, WindowRuntime, new_link};
    use crate::host::task_runner::{
        SwitchableTaskRunner, TaskRunner, ThreadBound, ThreadTaskRunner,
    };
    use std::time::Duration;

    for pending in [false, true] {
        let (link, startup, guard) = new_link(Box::new(|_| {}));
        let boot = ThreadTaskRunner::start("test-ui-boot").unwrap();
        let raster = ThreadTaskRunner::start("test-raster").unwrap();
        let platform = Arc::new(crate::host::ManualTaskRunner::default());
        let ui = Arc::new(SwitchableTaskRunner::new(
            Arc::clone(&boot) as Arc<dyn TaskRunner>
        ));
        let slot = Arc::new(ThreadBound::new(Arc::clone(&raster) as Arc<dyn TaskRunner>));
        let shell = Arc::new(WindowRuntime {
            inbox: Arc::clone(&link.inbox),
            acks: Arc::clone(&link.acks),
            ui: ThreadBound::new(Arc::clone(&ui) as Arc<dyn TaskRunner>),
            remote_raster: Mutex::new(Some(Arc::clone(&slot))),
            handoff: Some(PlatformHandoff {
                ui,
                source: Arc::clone(&boot),
                platform: Arc::clone(&platform) as Arc<dyn TaskRunner>,
                pending: Mutex::default(),
            }),
            owned_threads: Some((Arc::clone(&boot), Arc::clone(&raster))),
            worker_pool: Mutex::new(None),
            cancelled: startup.cancelled,
            ready: Default::default(),
            queued: Default::default(),
            draining: Default::default(),
            exit: Mutex::new(Some((guard, Box::new(|_| {})))),
        });
        *lock(&link.shell) = Some(Arc::clone(&shell));
        let (ready, installed) = mpsc::channel();
        let shell = Arc::clone(&shell);
        assert!(boot.post(Box::new(move || {
            let mut runtime = TestHarness::new().runtime;
            runtime.graphics = RasterPort::Remote(slot);
            runtime.inbox = Arc::clone(&shell.inbox);
            runtime.loop_state.queue_placement = "ui-boot";
            runtime.loop_state.compositor.handoff_ready = pending;
            shell.ui.install(runtime);
            if pending {
                assert!(shell.migrate());
            }
            let weak = Arc::downgrade(&shell);
            shell.inbox.bind(Arc::new(move || {
                if let Some(shell) = weak.upgrade() {
                    shell.schedule();
                }
            }));
            ready.send(()).unwrap();
        })));
        installed.recv_timeout(Duration::from_secs(5)).unwrap();

        assert!(link.shutdown_and_join().is_ok());
        assert!(!boot.post(Box::new(|| {})));
        assert!(!raster.post(Box::new(|| {})));
        while platform.run_next() {}
    }
}

#[test]
fn buffer_resize_repaints_even_when_logical_metrics_are_unchanged() {
    let mut harness = TestHarness::new();
    let id = harness.open_dummy();
    // An idle frame has already delivered these logical metrics.
    let metrics = Metrics::new(360.0, 640.0, 2.0);
    assert_eq!(
        harness.runtime.host.input.begin_frame().metrics,
        Some(metrics)
    );
    harness.runtime.graphics.local().set_needs_present(false);
    harness.runtime.loop_state.scheduler.cancel();

    assert!(!harness.command(Command::SurfaceChanged {
        id,
        metrics,
        pixels: crate::raster::PixelSize::new(800, 1280),
    }));
    assert!(harness.runtime.graphics.local().needs_present());
    assert!(harness.runtime.loop_state.scheduler.token_armed());
    assert!(harness.runtime.host.input.begin_frame().metrics.is_none());
}

#[test]
fn remaining_command_arms_are_reachable() {
    let mut harness = TestHarness::new();
    harness.session.borrow_mut().wants = true;
    let id = harness.open_dummy();
    assert!(!harness.command(Command::SurfaceChanged {
        id,
        metrics: Metrics::new(400.0, 800.0, 2.0),
        pixels: crate::raster::PixelSize::new(800, 1600),
    }));
    assert!(
        !harness.command(Command::Pointer(crate::input::PointerEvent::new(
            crate::input::Phase::Move,
            1.0,
            1.0,
            0.0,
        )))
    );
    assert!(!harness.command(Command::Input(crate::session::InputEvent::Back)));
    assert!(!harness.command(Command::ImeDismissed));
    assert!(!harness.command(Command::Metrics(Metrics::new(360.0, 640.0, 3.0))));
    assert!(!harness.command(Command::Invalidate));
    assert!(harness.runtime.graphics.local().needs_present());
    assert!(!harness.command(Command::Settings(
        crate::session::PlatformSettings::default()
    )));
    assert!(!harness.command(Command::WindowFocus(true)));
    assert!(!harness.command(Command::LaunchUrl("https://app.example/item".into())));
    assert!(!harness.command(Command::SemanticsAction(
        crate::semantics::SemanticsAction::Activate(crate::semantics::SemanticsId(1))
    )));
    assert!(!harness.command(Command::ReloadImage("asset:logo".into())));
    assert!(!harness.command(Command::ImageReady(ImageReady::Missing {
        source: Arc::from("asset:missing"),
        generation: 1,
    })));
    assert!(!harness.command(Command::Io(IoEvent::Plugin {
        token: 11,
        result: crate::session::PluginResult::Failed {
            message: "retry".into(),
        },
    })));
    assert!(!harness.command(Command::Lifecycle(crate::session::Lifecycle::Inactive)));
    let replaced = SurfaceId::fresh();
    assert!(!harness.command(Command::SurfaceReady(SurfaceTarget::new(
        replaced,
        NativePtr(std::ptr::null_mut()),
        Metrics::new(360.0, 640.0, 2.0),
    ))));
    let frames_before = harness.frame_count();
    assert!(!harness.command(Command::Wake));
    assert_eq!(
        harness.frame_count(),
        frames_before,
        "Wake must not steal the vsync token SurfaceReady just armed"
    );
    assert!(!harness.command(Command::Lifecycle(crate::session::Lifecycle::Hidden)));
    assert!(harness.runtime.host.input.is_paused());
    assert!(harness.command(Command::Shutdown));
}

#[test]
fn accepted_frame_token_runs_the_session() {
    let mut harness = TestHarness::new();
    harness.open_dummy();
    let token = match harness.vsync.last_token() {
        Some(token) => token,
        None => panic!("SurfaceReady arms one vsync token"),
    };
    assert!(!harness.command(Command::Frame { token, time: now() }));
    assert_eq!(harness.frame_count(), 1);
}

#[test]
fn editor_copy_calls_clipboard_set_string() {
    let buffer = Arc::new(Mutex::new(String::new()));
    let writer = Arc::clone(&buffer);
    let reader = Arc::clone(&buffer);
    let module = crate::session::Module {
        name: "Clipboard",
        specifier: "@impasto/clipboard",
        exports: Default::default(),
        methods: vec![
            crate::session::Method::sync("setString", move |args| {
                let Some(crate::session::PluginValue::Str(text)) = args.first() else {
                    return Err("expected string".into());
                };
                *writer.lock().unwrap_or_else(|e| e.into_inner()) = text.clone();
                Ok(crate::session::PluginValue::Null)
            }),
            crate::session::Method::sync("getString", move |_| {
                let text = reader.lock().unwrap_or_else(|e| e.into_inner()).clone();
                Ok(crate::session::PluginValue::Str(text))
            }),
        ],
    };
    let mut harness = TestHarness::new();
    harness.runtime.host.registry = Arc::new(crate::session::ModuleRegistry::new(vec![module]));
    harness.open_dummy();
    harness.session.borrow_mut().clipboard = Some("copied".into());
    let token = match harness.vsync.last_token() {
        Some(token) => token,
        None => panic!("SurfaceReady arms one vsync token"),
    };
    assert!(!harness.command(Command::Frame { token, time: now() }));
    match harness
        .runtime
        .host
        .registry
        .call("Clipboard", "getString", &[])
    {
        Ok(crate::session::PluginValue::Str(text)) => assert_eq!(text, "copied"),
        other => panic!("unexpected clipboard contents {other:?}"),
    }
}

struct Capture(Arc<Mutex<Vec<String>>>);

struct MessageVisit<'a>(&'a mut String);

impl tracing::field::Visit for MessageVisit<'_> {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            *self.0 = value.to_owned();
        } else {
            self.0.push(' ');
            self.0.push_str(field.name());
            self.0.push('=');
            self.0.push_str(value);
        }
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            *self.0 = format!("{value:?}");
        } else {
            self.0.push(' ');
            self.0.push_str(field.name());
            self.0.push('=');
            self.0.push_str(&format!("{value:?}"));
        }
    }
}

impl tracing::Subscriber for Capture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut message = String::new();
        event.record(&mut MessageVisit(&mut message));
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(message);
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
fn editor_copy_without_clipboard_logs_not_linked() {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestHarness::new();
    harness.open_dummy();
    harness.session.borrow_mut().clipboard = Some("copied".into());
    let token = match harness.vsync.last_token() {
        Some(token) => token,
        None => panic!("SurfaceReady arms one vsync token"),
    };
    let capture = Capture(Arc::clone(&lines));
    tracing::subscriber::with_default(capture, || {
        assert!(!harness.command(Command::Frame { token, time: now() }));
    });
    let lines = lines
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    assert!(
        lines.iter().any(|message| message.contains("not linked")),
        "{lines:?}"
    );
}

#[test]
fn not_ready_surface_waits_and_a_gave_up_change_rearms() {
    let mut harness = TestHarness::new();
    harness
        .runtime
        .graphics
        .local()
        .set_open_surface(Box::new(|_, _| Err(crate::raster::Status::NotReady)));
    let id = SurfaceId::fresh();
    assert!(!harness.command(Command::SurfaceReady(SurfaceTarget::new(
        id,
        NativePtr(std::ptr::null_mut()),
        Metrics::new(360.0, 640.0, 2.0),
    ))));
    assert!(!harness.runtime.graphics.local().surface_is_open());
    harness.runtime.graphics.local().fail_surface_attempt(
        SurfaceTarget::new(
            id,
            NativePtr(std::ptr::null_mut()),
            Metrics::new(360.0, 640.0, 2.0),
        ),
        SURFACE_OPEN_ATTEMPTS - 1,
    );
    assert!(!harness.command(Command::SurfaceChanged {
        id,
        metrics: Metrics::new(400.0, 800.0, 2.0),
        pixels: crate::raster::PixelSize::new(800, 1600),
    }));
    assert!(
        harness
            .runtime
            .graphics
            .local()
            .take_pending_surface_attempt()
            .is_some()
    );
}

#[test]
fn noop_pointer_move_does_not_record_telemetry_frame_or_present() {
    let presents = Arc::new(AtomicU32::new(0));
    let counted = Arc::clone(&presents);
    let mut harness = TestHarness::new();
    let telemetry = Arc::new(crate::host::diagnostics::DiagnosticsStore::new());
    harness.runtime.host.diagnostics.telemetry = Some(Arc::clone(&telemetry));
    harness
        .runtime
        .graphics
        .local()
        .set_open_surface(Box::new(move |_, _| {
            Ok(Box::new(CountSurface {
                presents: Arc::clone(&counted),
                pixels: Arc::new(Mutex::new(crate::raster::PixelSize::default())),
            }))
        }));
    harness.open_dummy();
    harness.runtime.host.latest = Some(Arc::new(crate::scene::LayerTree::empty()));
    harness.runtime.graphics.local().set_installed_scale(2.0);
    harness.runtime.graphics.local().set_needs_present(true);
    let first_token = harness.vsync.last_token().expect("initial frame token");
    assert!(!harness.command(Command::Frame {
        token: first_token,
        time: now(),
    }));
    let (seq_after_first, first_frames) = telemetry.frames_since(0);
    let timing = first_frames[0].schedule;
    assert_eq!(
        timing.trigger,
        crate::host::diagnostics::telemetry::FrameTrigger::Vsync
    );
    assert!(timing.target_present_ns.is_some());
    let presents_after_first = presents.load(Ordering::Relaxed);
    assert_eq!(presents_after_first, 1);

    assert!(
        !harness.command(Command::Pointer(crate::input::PointerEvent::new(
            crate::input::Phase::Move,
            12.0,
            18.0,
            16.0,
        )))
    );
    let move_token = harness.vsync.last_token().expect("move frame token");
    assert_ne!(move_token, first_token);
    assert!(!harness.command(Command::Frame {
        token: move_token,
        time: FrameTime {
            vsync_ms: 17.0,
            target_ms: 17.0,
            interval_ms: 16.0,
            mono_ms: 17.0,
        },
    }));
    let (seq_after_move, new_frames) = telemetry.frames_since(seq_after_first);
    assert_eq!(seq_after_move, seq_after_first);
    assert!(new_frames.is_empty(), "unexpected frames: {new_frames:?}");
    assert_eq!(presents.load(Ordering::Relaxed), presents_after_first);
}

#[test]
fn resource_wait_retries_without_counting_drawable_failures() {
    struct PendingSurface;
    impl Surface for PendingSurface {
        fn present(
            &mut self,
            _: &mut dyn embedder::RasterBackendHost,
            _: crate::raster::PixelSize,
        ) -> Result<Presented, crate::raster::Status> {
            Err(crate::raster::Status::ResourcesPending)
        }
    }

    let mut harness = TestHarness::new();
    let telemetry = Arc::new(crate::host::diagnostics::DiagnosticsStore::new());
    harness.runtime.host.diagnostics.telemetry = Some(Arc::clone(&telemetry));
    let clock = Arc::new(crate::host::ManualTaskRunner::default());
    let graphics = harness.runtime.graphics.local();
    graphics.set_clock(Arc::clone(&clock) as Arc<dyn crate::host::TaskRunner>);
    graphics.set_open_surface(Box::new(|_, _| Ok(Box::new(PendingSurface))));
    harness.open_dummy();
    harness.runtime.host.latest = Some(Arc::new(crate::scene::LayerTree::empty()));
    let graphics = harness.runtime.graphics.local();
    graphics.set_installed_scale(2.0);
    graphics.set_needs_present(true);

    let mut elapsed = 0;
    for delay in [16, 32, 64, 128, 128] {
        harness.runtime.cancel_vsync();
        assert!(!harness.command(Command::Wake));
        elapsed += delay;
        let graphics = harness.runtime.graphics.local();
        assert!(graphics.needs_present());
        assert_eq!(graphics.present_failures(), 0);
        assert_eq!(graphics.frame_retry_at(), Some(elapsed));
        clock.advance(std::time::Duration::from_millis(delay.unsigned_abs()));
    }
    let (_, frames) = telemetry.frames_since(0);
    assert_eq!(frames.len(), 5);
    assert!(frames.iter().all(|frame| !frame.presented
        && frame.present_error == Some(crate::raster::Status::ResourcesPending)
        && frame.schedule.trigger == crate::host::diagnostics::telemetry::FrameTrigger::Wake
        && frame.schedule.target_present_ns.is_none()));
}

#[test]
fn presentation_target_uses_the_display_lead_or_a_valid_interval() {
    let base = 41_000_000;
    let time = FrameTime {
        vsync_ms: 900_000.,
        target_ms: 900_012.5,
        interval_ms: 16.,
        mono_ms: 100.,
    };
    assert_eq!(super::target_present_ns(base, time), Some(53_500_000));
    assert_eq!(
        super::target_present_ns(
            base,
            FrameTime {
                target_ms: f64::NAN,
                ..time
            }
        ),
        Some(57_000_000)
    );
    assert_eq!(
        super::target_present_ns(
            base,
            FrameTime {
                target_ms: 901_001.,
                ..time
            }
        ),
        Some(57_000_000)
    );
    assert_eq!(super::target_present_ns(base, FrameTime::at(100.)), None);
}

#[test]
fn external_aliases_keep_shared_producer_updates_live_until_unregister() {
    let mut harness = TestHarness::new();
    let target: Arc<str> = Arc::from("external:native_test");
    let owner = Arc::new(());
    for uri in ["cache:a", "cache:b"] {
        let request = harness
            .runtime
            .graphics
            .local()
            .request_image(uri, 1)
            .unwrap();
        harness.command(Command::ImageReady(ImageReady::Aliased {
            source: request.source,
            generation: request.generation,
            target: Arc::clone(&target),
            keep_alive: Some(Arc::clone(&owner) as _),
        }));
    }
    assert_eq!(Arc::strong_count(&owner), 3);
    harness.runtime.host.images.requirements = Arc::from([(Arc::from("cache:b"), false)]);
    harness.command(Command::ReloadImage("cache:a".into()));
    assert_eq!(Arc::strong_count(&owner), 2);
    for _ in 0..2 {
        harness.runtime.loop_state.surface.raster_dirty = false;
        harness.command(Command::ExternalGpuTexture {
            source: target.to_string(),
            frame: Some(Box::new(|_| None)),
        });
        assert!(harness.runtime.loop_state.surface.raster_dirty);
    }
    harness.runtime.loop_state.surface.raster_dirty = false;
    harness.command(Command::ExternalTextureGeometry {
        source: target.to_string(),
        geometry: Default::default(),
    });
    assert!(harness.runtime.loop_state.surface.raster_dirty);
    harness.command(Command::ExternalGpuTexture {
        source: target.to_string(),
        frame: None,
    });
    assert_eq!(Arc::strong_count(&owner), 2);
    harness.command(Command::ImageSchemeChanged("cache".into()));
    assert_eq!(Arc::strong_count(&owner), 1);
    harness.runtime.loop_state.surface.raster_dirty = false;
    harness.command(Command::ExternalGpuTexture {
        source: target.to_string(),
        frame: None,
    });
    assert!(!harness.runtime.loop_state.surface.raster_dirty);
}

#[test]
fn performance_hint_receives_presented_frames_interactions_and_lifecycle() {
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    #[derive(Default)]
    struct SpyHint {
        frames: Mutex<Vec<(Duration, Duration)>>,
        interactions: AtomicUsize,
        active_transitions: Mutex<Vec<bool>>,
    }

    impl crate::host::FramePerformanceHint for SpyHint {
        fn report_frame(&self, target: Duration, actual_cpu: Duration) {
            self.frames.lock().unwrap().push((target, actual_cpu));
        }

        fn notify_interaction(&self) {
            self.interactions.fetch_add(1, Ordering::Relaxed);
        }

        fn set_active(&self, active: bool) {
            self.active_transitions.lock().unwrap().push(active);
        }
    }

    let spy = Arc::new(SpyHint::default());
    let mut harness = TestHarness::new();
    let hint: Arc<dyn crate::host::FramePerformanceHint> =
        Arc::clone(&spy) as Arc<dyn crate::host::FramePerformanceHint>;
    harness.runtime.loop_state.performance_hint = Some(Arc::clone(&hint));
    harness
        .runtime
        .graphics
        .local()
        .set_performance_hint(Some(hint));
    harness.runtime.host.latest = Some(Arc::new(crate::scene::LayerTree::empty()));

    harness.open_dummy();
    let token = harness.vsync.last_token().expect("vsync token");
    harness.command(Command::Frame {
        token,
        time: FrameTime {
            vsync_ms: 100.0,
            target_ms: 116.666,
            interval_ms: 16.666,
            mono_ms: 100.0,
        },
    });
    assert_eq!(spy.frames.lock().unwrap().len(), 1);
    assert!(spy.frames.lock().unwrap()[0].0 >= Duration::from_millis(16));

    harness.command(Command::Pointer(crate::input::PointerEvent::new(
        crate::input::Phase::Down,
        10.0,
        20.0,
        120.0,
    )));
    harness.command(Command::Pointer(crate::input::PointerEvent::new(
        crate::input::Phase::Move,
        12.0,
        20.0,
        124.0,
    )));
    assert_eq!(spy.interactions.load(Ordering::Relaxed), 1);

    harness.command(Command::Lifecycle(crate::session::Lifecycle::Hidden));
    harness.command(Command::Lifecycle(crate::session::Lifecycle::Resumed));
    assert_eq!(*spy.active_transitions.lock().unwrap(), vec![false, true]);
}

fn wait_with_timeout(wait: DropWait, id: SurfaceId, timeout: std::time::Duration) -> bool {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        wait.wait(id);
        let _ = tx.send(());
    });
    rx.recv_timeout(timeout).is_ok()
}

fn dummy_surface_target(id: SurfaceId) -> SurfaceTarget {
    SurfaceTarget {
        id,
        layer: NativePtr(std::ptr::null_mut()),
        metrics: Metrics::new(320.0, 240.0, 1.0),
        pixels: crate::raster::PixelSize::new(320, 240),
    }
}

#[test]
fn early_surface_destroy_before_inbox_bind_fast_acks_without_blocking_on_boot() {
    let Ok(runtime) = crate::host::WorkerPool::new() else {
        panic!("WorkerPool::new failed");
    };
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let Ok(link) = start_async(
        runtime,
        move || {
            let _ = release_rx.recv();
            Err(crate::host::BootError::Cancelled)
        },
        |_| {},
    ) else {
        panic!("start_async failed");
    };

    let id = SurfaceId::fresh();
    link.post(Command::SurfaceReady(dummy_surface_target(id)));
    link.begin_destroy(id);
    assert!(
        wait_with_timeout(link.drop_wait(), id, std::time::Duration::from_secs(2)),
        "DropWait must resolve immediately when SurfaceReady was discarded before Inbox::bind"
    );
    // Duplicate destroy on the same surface ID stays idempotent and non-blocking.
    link.begin_destroy(id);
    assert!(wait_with_timeout(
        link.drop_wait(),
        id,
        std::time::Duration::from_secs(2),
    ));

    let _ = release_tx.send(());
    let _ = link.shutdown_and_join();
}

#[test]
fn rapid_surface_recreate_during_boot_discards_first_and_keeps_second() {
    let inbox = Inbox::new();
    let first = SurfaceId::fresh();
    let second = SurfaceId::fresh();
    inbox.post(Command::SurfaceReady(dummy_surface_target(first)));
    assert!(inbox.discard_surface(first));
    inbox.post(Command::SurfaceReady(dummy_surface_target(second)));
    assert!(!inbox.admits_surface(first));
    assert!(inbox.admits_surface(second));
    assert!(matches!(
        inbox.pop(),
        Some(Command::SurfaceReady(target)) if target.id == second
    ));
}

#[test]
fn discard_surface_after_inbox_bind_never_fast_acks_even_if_queued() {
    let inbox = Inbox::new();
    inbox.bind(Arc::new(|| {}));
    let id = SurfaceId::fresh();
    inbox.post(Command::SurfaceReady(dummy_surface_target(id)));
    assert!(
        !inbox.discard_surface(id),
        "fast-ack must only apply while Inbox is unbound"
    );
}

#[test]
fn destroy_after_surface_dequeued_waits_for_raster_retirement_ack() {
    let mut harness = TestHarness::new();
    let id = SurfaceId::fresh();
    harness.runtime.inbox.bind(Arc::new(|| {}));
    harness.command(Command::SurfaceReady(dummy_surface_target(id)));
    assert_eq!(harness.runtime.loop_state.surface.active, Some(id));

    assert!(harness.acks.arm(id));
    assert!(!harness.runtime.inbox.discard_surface(id));
    assert!(!harness.acks.poll(id));

    harness.command(Command::SurfaceDestroyed { id });
    assert!(wait_with_timeout(
        DropWait {
            acks: Arc::clone(&harness.acks),
        },
        id,
        std::time::Duration::from_secs(2),
    ));
    assert_eq!(harness.runtime.loop_state.surface.active, None);
}

#[test]
fn startup_failure_unblocks_pending_drop_wait() {
    let Ok(runtime) = crate::host::WorkerPool::new() else {
        panic!("WorkerPool::new failed");
    };
    let (fail_tx, fail_rx) = mpsc::channel::<()>();
    let (started_tx, started_rx) = mpsc::channel();
    let Ok(link) = start_async(
        runtime,
        move || {
            let _ = fail_rx.recv();
            Err(crate::host::BootError::Platform(
                "injected boot failure".into(),
            ))
        },
        move |res| {
            let _ = started_tx.send(res);
        },
    ) else {
        panic!("start_async failed");
    };

    // Arm DropWait for a surface id that was never in Inbox (so fast-ack does not fire).
    let id = SurfaceId::fresh();
    link.begin_destroy(id);
    let _ = fail_tx.send(());
    assert!(
        started_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .is_ok()
    );
    assert!(
        wait_with_timeout(link.drop_wait(), id, std::time::Duration::from_secs(2)),
        "startup failure must close Acks and unblock DropWait"
    );
    let _ = link.shutdown_and_join();
}

#[test]
fn surfaceless_script_deadline_advances_once_and_marks_raster_dirty() {
    let mut harness = TestHarness::new();
    {
        let mut log = harness.session.borrow_mut();
        log.script_deadline_ms = Some(50.0);
        log.script_invalidation = crate::session::ScriptInvalidation::Ui;
    }
    harness.runtime.loop_state.surface.raster_dirty = false;
    refresh_wake(&mut harness.runtime);

    harness
        .wake_runner
        .advance(std::time::Duration::from_millis(50));
    assert!(harness.wake_runner.run_next());
    let cmd = harness
        .wake_inbox
        .pop()
        .expect("script deadline must enqueue Command::Deadline");
    assert!(!harness.command(cmd));

    {
        let log = harness.session.borrow();
        assert_eq!(log.script_advances, vec![50]);
        assert_eq!(log.motion_advances.len(), 1);
        assert_eq!(log.frames.len(), 0);
    }
    assert!(harness.runtime.loop_state.surface.raster_dirty);
    assert!(
        !harness.wake_runner.run_next(),
        "consumed script deadline must not re-arm a 0ms spin loop"
    );
    assert!(harness.wake_inbox.pop().is_none());
}

#[test]
fn surfaceless_excludes_gesture_and_list_deadlines_until_surface_restored() {
    let mut harness = TestHarness::new();
    {
        let mut log = harness.session.borrow_mut();
        log.gesture_deadline_ms = Some(10.0);
        log.list_wake_ms = Some(20.0);
    }
    refresh_wake(&mut harness.runtime);
    harness
        .wake_runner
        .advance(std::time::Duration::from_millis(100));
    assert!(
        !harness.wake_runner.run_next(),
        "surfaceless refresh_wake must exclude gesture and list deadlines"
    );
    assert!(harness.wake_inbox.pop().is_none());

    // A direct Wake while surfaceless must also not re-arm gesture/list deadlines.
    assert!(!harness.command(Command::Wake));
    assert!(!harness.wake_runner.run_next());
    assert!(harness.wake_inbox.pop().is_none());

    // Restoring a surface re-arms the excluded deadlines via refresh_wake.
    let _surface = harness.open_dummy();
    assert!(
        harness.wake_runner.run_next(),
        "surface open must schedule excluded gesture/list deadlines"
    );
    assert!(matches!(
        harness.wake_inbox.pop(),
        Some(Command::Deadline { .. })
    ));

    // Verify list_wake_ms alone also stays excluded when surfaceless and re-arms on surface open.
    let mut list_only = TestHarness::new();
    list_only.session.borrow_mut().list_wake_ms = Some(120.0);
    refresh_wake(&mut list_only.runtime);
    list_only
        .wake_runner
        .advance(std::time::Duration::from_millis(100));
    assert!(!list_only.wake_runner.run_next());

    let _surface2 = list_only.open_dummy();
    assert!(!list_only.wake_runner.run_next());
    list_only
        .wake_runner
        .advance(std::time::Duration::from_millis(20));
    assert!(list_only.wake_runner.run_next());
    assert!(matches!(
        list_only.wake_inbox.pop(),
        Some(Command::Deadline { .. })
    ));
}

#[test]
fn closed_inbox_stops_animation_frame_sink_immediately() {
    use super::cache_cmds::InboxImageSink;
    use crate::host::images::ImageSink;

    let inbox = Arc::new(Inbox::new());
    let sink = InboxImageSink::new(Arc::downgrade(&inbox));
    let make_handle = || test_rgba_handle("asset:anim.gif", 1, true, [0u8, 0, 0, 255]);
    let token = Arc::new(embedder::plugin::CancelToken::new());
    assert!(sink.on_animation_frame(1, make_handle(), Arc::clone(&token)));
    inbox.close();
    assert!(
        !sink.on_animation_frame(1, make_handle(), token),
        "closed inbox must return false so animated decoders stop immediately"
    );
}

#[test]
fn paused_host_suppresses_vsync_and_frames_for_background_commands() {
    let mut harness = TestHarness::new();
    harness.open_dummy();
    // Arm a real token so we can deliver an in-flight Frame after pause, and start a pointer press
    // so pause() creates frozen cancel input.
    let inflight_token = harness
        .vsync
        .last_token()
        .expect("surface open arms initial vsync");
    assert!(
        !harness.command(Command::Pointer(crate::input::PointerEvent::new(
            crate::input::Phase::Down,
            10.0,
            10.0,
            1.0,
        )))
    );
    // Schedule a pending deadline before pausing.
    harness.session.borrow_mut().script_deadline_ms = Some(10.0);
    refresh_wake(&mut harness.runtime);
    harness
        .wake_runner
        .advance(std::time::Duration::from_millis(20));
    assert!(harness.wake_runner.run_next());
    let pending_deadline = harness
        .wake_inbox
        .pop()
        .expect("deadline queued before pause");

    let vsync_before_pause = harness.vsync.token_count();
    let frames_before_pause = harness.frame_count();
    let pointers_before_pause = harness.session.borrow().pointer_frames.len();

    assert!(!harness.command(Command::Lifecycle(crate::session::Lifecycle::Paused)));
    assert!(harness.runtime.host.input.is_paused());
    // Frozen pointer cancel was flushed directly to session.pointer without invoking session.frame or arming vsync.
    assert!(harness.session.borrow().pointer_frames.len() > pointers_before_pause);
    assert_eq!(harness.vsync.token_count(), vsync_before_pause);
    assert_eq!(harness.frame_count(), frames_before_pause);

    // Deliver ImageReady, Settings, stale Deadline, and in-flight Frame while paused.
    harness.session.borrow_mut().wants = true;
    assert!(!harness.command(Command::ImageReady(ImageReady::Missing {
        source: Arc::from("asset:paused.png"),
        generation: 1,
    })));
    assert!(!harness.command(Command::Settings(
        crate::session::PlatformSettings::default()
    )));
    assert!(!harness.command(pending_deadline));
    assert!(!harness.command(Command::Frame {
        token: inflight_token,
        time: now(),
    }));

    assert_eq!(
        harness.vsync.token_count(),
        vsync_before_pause,
        "paused host must issue zero vsync requests"
    );
    assert_eq!(
        harness.frame_count(),
        frames_before_pause,
        "paused host must run zero session.frame calls"
    );
}

#[test]
fn drop_wait_warns_after_stall_threshold_and_still_waits_for_ack() {
    let acks = Arc::new(Acks::new());
    let id = SurfaceId::fresh();
    assert!(acks.arm(id));

    let lines = Arc::new(Mutex::new(Vec::new()));
    let capture = Capture(Arc::clone(&lines));
    let signal_acks = Arc::clone(&acks);
    let signaler = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(60));
        signal_acks.signal(id);
    });

    tracing::subscriber::with_default(capture, || {
        let wait = DropWait {
            acks: Arc::clone(&acks),
        };
        wait.wait_with_timeout(id, std::time::Duration::from_millis(15));
    });
    signaler.join().unwrap();

    let lines = lock(&lines);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("surface destroy wait exceeded stall threshold")),
        "expected stall warning log, got: {lines:?}"
    );
}

#[test]
fn shutdown_during_pending_platform_handoff_drops_ui_on_eligible_thread() {
    use crate::host::TaskRunner;
    use std::sync::atomic::AtomicBool;

    let boot_thread = crate::host::ThreadTaskRunner::start("test-handoff-boot").unwrap();
    let platform = Arc::new(crate::host::ManualTaskRunner::default());
    let switchable = Arc::new(crate::host::SwitchableTaskRunner::new(
        Arc::clone(&boot_thread) as Arc<dyn TaskRunner>,
    ));
    let inbox = Arc::new(Inbox::new());
    let acks = Arc::new(Acks::new());
    let (done_tx, done_rx) = mpsc::channel();
    let dropped_on_boot = Arc::new(AtomicBool::new(false));
    let boot_id_slot = Arc::new(Mutex::new(None::<std::thread::ThreadId>));

    struct ThreadCheckSession {
        expected: Arc<Mutex<Option<std::thread::ThreadId>>>,
        dropped_on_expected: Arc<AtomicBool>,
    }
    impl crate::session::Session for ThreadCheckSession {
        fn prepare_platform_handoff(&mut self) -> bool {
            true
        }
        fn finish_platform_handoff(&mut self) {}
        fn metrics(&mut self, _: &Metrics) {}
        fn pointer(&mut self, _: crate::input::PointerEvent) {}
        fn frame(&mut self, _: FrameTime) -> FrameOutput {
            FrameOutput::unchanged()
        }
    }
    impl Drop for ThreadCheckSession {
        fn drop(&mut self) {
            let expected = *lock(&self.expected);
            assert_eq!(
                Some(std::thread::current().id()),
                expected,
                "MigratedUi must never drop on an arbitrary caller thread"
            );
            self.dropped_on_expected.store(true, Ordering::Release);
        }
    }

    let handoff = super::boot::PlatformHandoff {
        ui: Arc::clone(&switchable),
        source: Arc::clone(&boot_thread),
        platform: Arc::clone(&platform) as Arc<dyn TaskRunner>,
        pending: Mutex::new(None),
    };
    let shell = Arc::new(super::boot::WindowRuntime {
        inbox: Arc::clone(&inbox),
        acks: Arc::clone(&acks),
        ui: crate::host::task_runner::ThreadBound::new(
            Arc::clone(&switchable) as Arc<dyn TaskRunner>
        ),
        remote_raster: Mutex::default(),
        handoff: Some(handoff),
        owned_threads: None,
        worker_pool: Mutex::new(None),
        cancelled: Arc::new(AtomicBool::new(false)),
        ready: AtomicBool::new(true),
        queued: AtomicBool::new(false),
        draining: AtomicBool::new(false),
        exit: Mutex::new(Some((
            ExitGuard {
                done: Some(done_tx),
                acks: Arc::clone(&acks),
                inbox: Arc::clone(&inbox),
            },
            Box::new(|_| {}),
        ))),
    });

    // Install UiEngine on `ui-boot` and trigger `migrate()` while `platform` is NOT pumped.
    let (migrated_tx, migrated_rx) = mpsc::channel();
    let shell_boot = Arc::clone(&shell);
    let boot_id_write = Arc::clone(&boot_id_slot);
    let dropped_flag = Arc::clone(&dropped_on_boot);
    assert!(boot_thread.post(Box::new(move || {
        *lock(&boot_id_write) = Some(std::thread::current().id());
        let mut harness = TestHarness::new();
        harness.runtime.loop_state.queue_placement = "ui-boot";
        harness.runtime.loop_state.compositor.handoff_ready = true;
        harness.runtime.host.session = Some(Box::new(ThreadCheckSession {
            expected: boot_id_write,
            dropped_on_expected: dropped_flag,
        }));
        shell_boot.ui.install(harness.runtime);
        assert!(shell_boot.migrate());
        migrated_tx.send(()).unwrap();
    })));
    migrated_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();

    // Shutdown from a third arbitrary thread while `platform` has not drained `finish_pending_handoff`.
    let shell_bg = Arc::clone(&shell);
    let bg = std::thread::spawn(move || {
        shell_bg.cancelled.store(true, Ordering::Release);
        shell_bg.retire_pending_handoff();
    });
    bg.join().unwrap();

    assert!(dropped_on_boot.load(Ordering::Acquire));
    assert!(
        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .is_ok()
    );
    boot_thread.shutdown_and_join().unwrap();
}

fn test_rgba_handle(source: &str, generation: u64, animated: bool, px: [u8; 4]) -> ImageHandle {
    ImageHandle {
        geometry: Default::default(),
        source: Arc::from(source),
        generation,
        size: [1, 1],
        original_size: [1, 1],
        animated,
        pixels: Arc::from(px),
        gpu: None,
        hardware: None,
    }
}

mod external_images;
mod sync_input;

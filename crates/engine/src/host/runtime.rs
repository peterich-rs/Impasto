//! Dispatches platform commands and coordinates the UI and raster owners.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use crate::session::FrameTime;

use crate::host::command::{Command, SurfaceId};
use crate::host::diagnostics::DiagnosticsStore;
use crate::host::error::BootError;
use crate::host::images::{self, ImageService};
use crate::host::input::Input;
use crate::host::queue::Inbox;
use crate::host::scheduler::FrameScheduler;
use crate::host::task_runner::TaskRunner;
use crate::host::{Services, TaskHandle};

mod boot;
use boot::WindowRuntime;
pub(crate) use boot::host_os_version;
pub use boot::{start, start_async, start_async_with_exit, start_on};

mod cache_cmds;
mod compositor_animation;
mod frame_cmds;
mod idle_gc;
mod raster_engine;
use raster_engine::{RasterEngine, RasterPort};
mod session_cmds;
mod surface_cmds;
mod ui_frame;

pub fn console_log() -> crate::host::ConsoleLog {
    Box::new(|level, message| {
        // QuickJS console levels: 0 log, 1 info, 2 warn, 3 error, 4 debug.
        if message.starts_with("unhandled rejection:") {
            tracing::error!(target: "impasto::script::promise", "{message}");
            return;
        }
        match level {
            3 => tracing::error!(target: "impasto::script::console", "{message}"),
            2 => tracing::warn!(target: "impasto::script::console", "{message}"),
            4 => tracing::debug!(target: "impasto::script::console", "{message}"),
            _ => tracing::info!(target: "impasto::script::console", "{message}"),
        }
    })
}

#[derive(Clone)]
pub struct Poster {
    inbox: Arc<Inbox>,
    shell: Arc<OnceLock<Weak<WindowRuntime>>>,
}

impl Poster {
    fn new(inbox: Arc<Inbox>, shell: Arc<OnceLock<Weak<WindowRuntime>>>) -> Self {
        Self { inbox, shell }
    }

    fn from_shell(inbox: Arc<Inbox>, shell: &Arc<WindowRuntime>) -> Self {
        let slot = OnceLock::new();
        let _ = slot.set(Arc::downgrade(shell));
        Self {
            inbox,
            shell: Arc::new(slot),
        }
    }

    #[cfg(test)]
    fn detached(inbox: Arc<Inbox>) -> Self {
        Self {
            inbox,
            shell: Arc::new(OnceLock::new()),
        }
    }

    pub fn post(&self, command: Command) {
        if command.is_interactive_input() {
            self.inbox.note_input_entry();
            if let Some(shell) = self.shell.get().and_then(Weak::upgrade) {
                let _ = shell.post_inline_or_schedule(command);
                return;
            }
        }
        self.inbox.post(command);
    }

    pub fn post_batch<I>(&self, commands: I)
    where
        I: IntoIterator<Item = Command>,
    {
        if let Some(shell) = self.shell.get().and_then(Weak::upgrade) {
            shell.post_batch(commands);
            return;
        }
        for command in commands {
            if command.is_interactive_input() {
                self.inbox.note_input_entry();
            }
            if !self.inbox.post(command) {
                break;
            }
        }
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    pub(crate) fn post_devtools(&self, command: Command) -> bool {
        self.inbox.post_devtools(command)
    }

    #[cfg(debug_assertions)]
    pub(crate) fn post_development(&self, command: Command) -> bool {
        self.inbox.post_development(command)
    }

    /// Delete one image cache key and arm a single frame so the next paint requests it again.
    pub fn reload_image(&self, source: &str) {
        self.inbox.post(Command::ReloadImage(source.to_owned()));
    }
}

struct Acks {
    state: Mutex<AckState>,
    cv: Condvar,
}

#[derive(Default)]
struct AckState {
    pending: HashMap<SurfaceId, bool>,
    closed: bool,
}

impl Acks {
    fn new() -> Self {
        Self {
            state: Mutex::new(AckState::default()),
            cv: Condvar::new(),
        }
    }

    fn arm(&self, id: SurfaceId) -> bool {
        let mut state = lock(&self.state);
        if state.closed {
            return false;
        }
        state.pending.entry(id).or_insert(false);
        true
    }

    fn signal(&self, id: SurfaceId) {
        if let Some(done) = lock(&self.state).pending.get_mut(&id) {
            *done = true;
        }
        self.cv.notify_all();
    }

    fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        state.pending.clear();
        self.cv.notify_all();
    }

    fn poll(&self, id: SurfaceId) -> bool {
        let mut state = lock(&self.state);
        if state.closed || state.pending.get(&id) == Some(&true) {
            state.pending.remove(&id);
            true
        } else {
            false
        }
    }
}

/// Waits until the render thread has dropped `id`. Clones only the ack map.
pub struct DropWait {
    acks: Arc<Acks>,
}

impl DropWait {
    /// Blocks until `id` is signalled, or until shutdown marks every ack done.
    /// Returns immediately when `id` was never armed or was already taken.
    pub fn wait(self, id: SurfaceId) {
        self.wait_with_timeout(id, Duration::from_millis(crate::host::watchdog::STALL_MS));
    }

    pub(super) fn wait_with_timeout(self, id: SurfaceId, warn_after: Duration) {
        let _wait = tracing::info_span!(
            target: "impasto::render::surface",
            "surface_destroy_wait",
            surface = id.0,
            queue = "platform",
        )
        .entered();
        let mut state = lock(&self.acks.state);
        let warn_deadline = Instant::now() + warn_after;
        let mut warned = false;
        loop {
            match state.pending.get(&id).copied() {
                Some(true) => {
                    state.pending.remove(&id);
                    return;
                }
                None => return,
                Some(false) => {
                    if !warned {
                        let remaining = warn_deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            warned = true;
                            tracing::warn!(
                                target: "impasto::render::surface",
                                surface = id.0,
                                waited_ms = u64::try_from(warn_after.as_millis()).unwrap_or(u64::MAX),
                                "surface destroy wait exceeded stall threshold; continuing to wait for raster ack"
                            );
                            continue;
                        }
                        let (next, timeout) = self
                            .acks
                            .cv
                            .wait_timeout(state, remaining)
                            .unwrap_or_else(|error| error.into_inner());
                        state = next;
                        if timeout.timed_out() && state.pending.get(&id).copied() == Some(false) {
                            warned = true;
                            tracing::warn!(
                                target: "impasto::render::surface",
                                surface = id.0,
                                waited_ms = u64::try_from(warn_after.as_millis()).unwrap_or(u64::MAX),
                                "surface destroy wait exceeded stall threshold; continuing to wait for raster ack"
                            );
                        }
                    } else {
                        state = self
                            .acks
                            .cv
                            .wait(state)
                            .unwrap_or_else(|error| error.into_inner());
                    }
                }
            }
        }
    }
}

pub struct Link {
    inbox: Arc<Inbox>,
    done: Mutex<Option<Receiver<Result<(), BootError>>>>,
    acks: Arc<Acks>,
    cancelled: Arc<AtomicBool>,
    shell: Arc<Mutex<Option<Arc<WindowRuntime>>>>,
    weak_shell: Arc<OnceLock<Weak<WindowRuntime>>>,
}

impl Link {
    pub fn poster(&self) -> Poster {
        Poster::new(Arc::clone(&self.inbox), Arc::clone(&self.weak_shell))
    }

    pub fn post(&self, command: Command) {
        if command.is_interactive_input() {
            self.inbox.note_input_entry();
            if let Some(shell) = self.weak_shell.get().and_then(Weak::upgrade) {
                let _ = shell.post_inline_or_schedule(command);
                return;
            }
        }
        self.inbox.post(command);
    }

    pub fn post_batch<I>(&self, commands: I)
    where
        I: IntoIterator<Item = Command>,
    {
        if let Some(shell) = self.weak_shell.get().and_then(Weak::upgrade) {
            shell.post_batch(commands);
            return;
        }
        for command in commands {
            if command.is_interactive_input() {
                self.inbox.note_input_entry();
            }
            if !self.inbox.post(command) {
                break;
            }
        }
    }

    /// Delete one image cache key and arm a single frame so the next paint requests it again.
    pub fn reload_image(&self, source: &str) {
        self.poster().reload_image(source);
    }

    /// Posts destruction and remembers `id`. The platform thread keeps the window
    /// until [`DropWait::wait`] sees this ack. [`Link::poll_dropped`] is the same bit.
    pub fn begin_destroy(&self, id: SurfaceId) {
        if !self.acks.arm(id) {
            return;
        }
        tracing::event!(name: "surface_retire_requested", target: "impasto::render::surface",
            tracing::Level::DEBUG, trace_event = true, surface = id.0);
        if self.inbox.discard_surface(id) {
            self.acks.signal(id);
            return;
        }
        let shell = lock(&self.shell).clone();
        if let Some(shell) = shell
            && shell.retire_surface_on_raster(id)
        {
            return;
        }
        self.inbox.post(Command::SurfaceDestroyed { id });
        self.drain_inline();
    }

    pub fn poll_dropped(&self, id: SurfaceId) -> bool {
        self.acks.poll(id)
    }

    /// A waiter for [`Self::begin_destroy`] when the platform requires synchronous teardown.
    pub fn drop_wait(&self) -> DropWait {
        DropWait {
            acks: Arc::clone(&self.acks),
        }
    }

    /// Requests shutdown without waiting for the render thread. A caller owning
    /// a published native surface must acknowledge its destruction separately.
    pub fn request_shutdown(&self) {
        if !self.cancelled.swap(true, Ordering::AcqRel) {
            self.inbox.post(Command::Shutdown);
        }
    }

    pub fn shutdown_and_join(&self) -> Result<(), BootError> {
        self.request_shutdown();
        let shell = lock(&self.shell).clone();
        if let Some(shell) = &shell {
            shell.finish_pending_handoff();
            shell.retire_pending_handoff();
        }
        self.drain_inline();
        if let Some(shell) = shell
            && shell.ui.runner().runs_on_current_thread()
            && lock(&shell.exit).is_some()
        {
            return Err(BootError::Platform(
                "cannot join a busy UI queue from the UI thread".into(),
            ));
        }
        self.join()
    }

    fn drain_inline(&self) {
        let shell = lock(&self.shell).clone();
        if let Some(shell) = shell
            && shell.ui.runner().runs_on_current_thread()
        {
            shell.drain(usize::MAX);
        }
    }

    fn join(&self) -> Result<(), BootError> {
        let receiver = lock(&self.done).take();
        let Some(receiver) = receiver else {
            return Ok(());
        };
        let result = receiver.recv().unwrap_or(Err(BootError::Panicked));
        let shell = lock(&self.shell).clone();
        if let Some(shell) = shell
            && let Some((ui, raster)) = &shell.owned_threads
        {
            let ui = ui.shutdown_and_join();
            let raster = raster.shutdown_and_join();
            if ui.is_err() || raster.is_err() {
                return Err(BootError::Panicked);
            }
        }
        result
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.request_shutdown();
    }
}

struct ExitGuard {
    done: Option<std::sync::mpsc::Sender<Result<(), BootError>>>,
    acks: Arc<Acks>,
    inbox: Arc<Inbox>,
}

impl ExitGuard {
    fn finish(mut self, result: Result<(), BootError>) {
        self.acks.close();
        self.inbox.close();
        if let Some(done) = self.done.take() {
            let _ = done.send(result);
        }
    }
}

impl Drop for ExitGuard {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            self.acks.close();
            self.inbox.close();
            let _ = done.send(Err(BootError::Panicked));
        }
    }
}

struct Installed {
    scale: f32,
}

struct PendingCacheClear {
    scope: crate::session::ImageCacheScope,
    memory_done: bool,
    disk_done: bool,
}

pub(super) struct ImageState {
    requirements: Arc<[(Arc<str>, bool)]>,
    observations: HashSet<(crate::NodeId, u64)>,
    status_dirty: bool,
    next_cache_clear_id: u64,
    pending_cache_clears: BTreeMap<u64, PendingCacheClear>,
    aliases: Arc<Mutex<images::AliasIndex>>,
    service: Option<Arc<ImageService>>,
}

impl ImageState {
    fn new(aliases: Arc<Mutex<images::AliasIndex>>, service: Option<Arc<ImageService>>) -> Self {
        Self {
            requirements: Arc::default(),
            observations: HashSet::new(),
            status_dirty: false,
            next_cache_clear_id: 0,
            pending_cache_clears: BTreeMap::new(),
            aliases,
            service,
        }
    }
}

pub(super) struct CompositorState {
    cadence: compositor_animation::FrameCadence,
    mode: Arc<compositor_animation::CompositorMode>,
    enabled: bool,
    epoch: u64,
    generation: Option<u64>,
    animated_effects: bool,
    gpu_views: bool,
    handoff_ready: bool,
}

impl CompositorState {
    fn new(mode: Arc<compositor_animation::CompositorMode>, enabled: bool) -> Self {
        Self {
            cadence: compositor_animation::FrameCadence::default(),
            mode,
            enabled,
            epoch: 0,
            generation: None,
            animated_effects: false,
            gpu_views: false,
            handoff_ready: false,
        }
    }
}

pub(super) struct SurfaceState {
    active: Option<SurfaceId>,
    try_open: bool,
    revision: u64,
    point_scale: f32,
    present_retry_at: Option<i64>,
    raster_dirty: bool,
}

impl SurfaceState {
    fn new() -> Self {
        Self {
            active: None,
            try_open: false,
            revision: 0,
            point_scale: 1.0,
            present_retry_at: None,
            raster_dirty: true,
        }
    }
}

pub(super) struct AccessibilityState {
    semantics: Option<crate::host::semantics::Projection>,
    semantics_enabled: bool,
    autofill_enabled: bool,
    platform_views: Arc<[crate::scene::PlatformViewPlacement]>,
    published_views: Option<(SurfaceId, Arc<[crate::scene::PlatformViewPlacement]>)>,
    window_drag_regions: Arc<[crate::scene::WindowDragRegion]>,
    published_drag_regions: Option<(SurfaceId, Arc<[crate::scene::WindowDragRegion]>)>,
}

impl AccessibilityState {
    fn new(semantics_enabled: bool) -> Self {
        Self {
            semantics: None,
            semantics_enabled,
            autofill_enabled: false,
            platform_views: Arc::default(),
            published_views: None,
            window_drag_regions: Arc::default(),
            published_drag_regions: None,
        }
    }
}

pub(super) struct DiagnosticsState {
    telemetry: Option<Arc<DiagnosticsStore>>,
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    _remote: Option<crate::host::diagnostics::remote::Server>,
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    console_eval: bool,
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    overlay_owner: Option<u64>,
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    sampler_owner: Option<u64>,
    last_runtime_sample: Option<Instant>,
    inspect: Option<std::path::PathBuf>,
    inspect_dir: Option<std::path::PathBuf>,
    inspect_written: bool,
    dump_list: bool,
    listeners: Vec<Box<dyn crate::host::timing::FrameListener>>,
    fps: Option<Arc<Mutex<crate::host::timing::FpsReporter>>>,
    /// One extra frame was already armed for the latest script fault.
    diag_armed: bool,
}

impl DiagnosticsState {
    fn new(
        telemetry: Option<Arc<DiagnosticsStore>>,
        inspect: Option<std::path::PathBuf>,
        inspect_dir: Option<std::path::PathBuf>,
        dump_list: bool,
        listeners: Vec<Box<dyn crate::host::timing::FrameListener>>,
        fps: Option<Arc<Mutex<crate::host::timing::FpsReporter>>>,
    ) -> Self {
        Self {
            telemetry,
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            _remote: None,
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            console_eval: false,
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            overlay_owner: None,
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            sampler_owner: None,
            last_runtime_sample: None,
            inspect,
            inspect_dir,
            inspect_written: false,
            dump_list,
            listeners,
            fps,
            diag_armed: false,
        }
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    fn attach_remote(
        &mut self,
        remote: Option<crate::host::diagnostics::remote::Server>,
        console_eval: bool,
    ) {
        self._remote = remote;
        self.console_eval = cfg!(debug_assertions) && console_eval;
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    fn console_eval_enabled(&self) -> bool {
        self.console_eval
    }

    fn collects_frames(&self) -> bool {
        self.telemetry
            .as_ref()
            .is_some_and(|hub| hub.collects_frames())
    }

    fn collects_gpu(&self) -> bool {
        self.telemetry
            .as_ref()
            .is_some_and(|hub| hub.collects_gpu())
    }

    fn reads_runtime(&self) -> bool {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        {
            self.telemetry
                .as_deref()
                .is_some_and(DiagnosticsStore::reads_runtime)
        }
        #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
        {
            false
        }
    }

    fn reads_resources(&self) -> bool {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        {
            self.telemetry
                .as_deref()
                .is_some_and(DiagnosticsStore::reads_resources)
        }
        #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
        {
            false
        }
    }

    fn begin_repaint_frame(
        &self,
        session: &mut dyn crate::session::Session,
        frame_number: u64,
        schedule: &mut Option<crate::host::diagnostics::telemetry::ScheduleTiming>,
    ) {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        {
            let tracks_repaints = self
                .telemetry
                .as_deref()
                .is_some_and(DiagnosticsStore::tracks_repaints);
            session.begin_repaint_frame(tracks_repaints, frame_number);
            if tracks_repaints && let Some(schedule) = schedule.as_mut() {
                schedule.repainted_view_count = Some(0);
            }
        }
        #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
        let _ = (session, frame_number, schedule);
    }

    fn note_session_output(
        &self,
        session: &mut dyn crate::session::Session,
        output: &mut crate::session::FrameOutput,
        latest: Option<&Arc<crate::scene::LayerTree>>,
        frame_number: u64,
        schedule: &mut Option<crate::host::diagnostics::telemetry::ScheduleTiming>,
    ) {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        if let Some(hub) = self.telemetry.as_ref() {
            if let (Some(schedule), Some(batch)) = (schedule.as_mut(), &output.repaints) {
                schedule.repainted_view_count =
                    Some(u32::try_from(batch.total_repainted_views).unwrap_or(u32::MAX));
            }
            hub.note_repaints(output.repaints.take(), session.take_picked_view());
            if let Some(tree) = output.layers.as_ref().or(latest) {
                hub.note_layers(frame_number, tree);
            }
        }
        #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
        let _ = (session, output, latest, frame_number, schedule);
    }

    fn note_runtime_detail(
        &self,
        reads_runtime: bool,
        reads_resources: bool,
        memory: Option<crate::session::JsMemoryDetail>,
        session: &dyn crate::session::Session,
    ) {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        if let Some(hub) = &self.telemetry {
            use crate::host::diagnostics::remote_runtime;
            if reads_runtime && let Some(detail) = memory {
                hub.note_runtime(
                    serde_json::json!({"kind": "memory", "detail": remote_runtime::memory(detail)}),
                );
            }
            if reads_resources && let Some(snapshot) = session.js_resources_snapshot() {
                hub.note_resources(
                    serde_json::json!({"kind": "async", "detail": remote_runtime::resources(snapshot)}),
                );
            }
        }
        #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
        let _ = (reads_runtime, reads_resources, memory, session);
    }

    fn note_js_samples(&self, session: &mut dyn crate::session::Session, frame_number: u64) {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        if let Some(hub) = &self.telemetry {
            hub.note_js_samples(frame_number, session.take_js_stack_samples());
        }
        #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
        let _ = (session, frame_number);
    }

    fn note_refresh_rate(&self, refresh_rate: Option<f32>) {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        if let Some(hub) = &self.telemetry {
            hub.note_refresh_rate(refresh_rate);
        }
        #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
        let _ = refresh_rate;
    }

    pub(super) fn note_actual_refresh_rate(&self, refresh_rate: Option<f32>) {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        if let Some(hub) = &self.telemetry {
            hub.note_actual_refresh_rate(refresh_rate);
        }
        #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
        let _ = refresh_rate;
    }

    fn should_sample_runtime(&self, counters: bool) -> bool {
        (counters || self.reads_runtime() || self.reads_resources())
            && self
                .last_runtime_sample
                .is_none_or(|last| last.elapsed() >= Duration::from_secs(1))
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    fn set_sampler_owner(&mut self, owner: u64) {
        self.sampler_owner = Some(owner);
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    fn clear_sampler_owner(&mut self, owner: u64) -> bool {
        if self.sampler_owner == Some(owner) {
            self.sampler_owner = None;
            true
        } else {
            false
        }
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    fn set_overlay_owner(&mut self, owner: u64) {
        self.overlay_owner = Some(owner);
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    fn clear_overlay_owner(&mut self, owner: u64) -> bool {
        if self.overlay_owner == Some(owner) {
            self.overlay_owner = None;
            true
        } else {
            false
        }
    }
}

pub(super) struct StartupTimings {
    pub(super) emit_stderr: bool,
    pub(super) prepare_ms: f64,
    pub(super) collect_fonts_ms: f64,
    pub(super) shaper_init_ms: f64,
    pub(super) raster_open_ms: f64,
    pub(super) plugins_attach_ms: f64,
    pub(super) js_open_ms: f64,
    pub(super) raster_wait_ms: f64,
    pub(super) boot_ready_ms: f64,
    pub(super) surface_open_ms: Option<f64>,
    pub(super) surface_ready_at_ms: Option<f64>,
}

struct FrameLoopState {
    frames: FramePipeline,
    scheduler: FrameScheduler,
    vsync: Arc<dyn crate::host::Vsync>,
    power_source: crate::host::PowerSource,
    last_vsync: Option<FrameTime>,
    frame_number: u64,
    interaction: Option<u64>,
    queue_placement: &'static str,
    wake: WakeTimer,
    compositor: CompositorState,
    surface: SurfaceState,
    performance_hint: Option<Arc<dyn crate::host::FramePerformanceHint>>,
    startup: Option<StartupTimings>,
}

struct SessionHost {
    shaper: Rc<RefCell<crate::raster::SkiaShaper>>,
    services: Box<dyn Services>,
    session: Option<Box<dyn crate::session::Session>>,
    registry: Arc<crate::session::ModuleRegistry>,
    plugins: Option<crate::host::plugins::PluginSession>,
    // WindowSession keeps a weak subscription to this poster.
    _window: Arc<Poster>,
    latest: Option<Arc<crate::scene::LayerTree>>,
    input: Input,
    idle_gc: idle_gc::IdleGc,
    images: ImageState,
    accessibility: AccessibilityState,
    diagnostics: DiagnosticsState,
}

pub(crate) struct UiEngine {
    inbox: Arc<Inbox>,
    graphics: RasterPort,
    busy: Arc<crate::host::watchdog::Busy>,
    loop_state: FrameLoopState,
    host: SessionHost,
}

impl UiEngine {
    fn update_raster<R: Send + 'static>(
        &mut self,
        work: impl FnOnce(&mut RasterEngine) -> R + Send + 'static,
        apply: impl FnOnce(&mut Self, R) + Send + 'static,
    ) {
        let result = self.update_raster_checked(work, move |runtime, result| {
            apply(runtime, result);
            Ok(())
        });
        debug_assert!(result.is_ok(), "infallible raster update");
    }

    fn update_raster_checked<R: Send + 'static>(
        &mut self,
        work: impl FnOnce(&mut RasterEngine) -> R + Send + 'static,
        apply: impl FnOnce(&mut Self, R) -> Result<(), BootError> + Send + 'static,
    ) -> Result<(), BootError> {
        match &mut self.graphics {
            RasterPort::Local(graphics) => {
                let result = work(graphics);
                apply(self, result)
            }
            RasterPort::Remote(_) => {
                let inbox = Arc::clone(&self.inbox);
                self.graphics.post(move |graphics| {
                    let result = work(graphics);
                    inbox.complete(Box::new(move |ui| {
                        apply(ui, result)?;
                        Ok(false)
                    }));
                });
                Ok(())
            }
        }
    }
}

impl UiEngine {
    fn cancel_vsync(&mut self) {
        if let Some(token) = self.loop_state.scheduler.cancel() {
            self.loop_state.vsync.cancel_if_token(token);
        }
    }
}

impl Drop for UiEngine {
    fn drop(&mut self) {
        if let Some(service) = self.host.images.service.take() {
            service.stop_all_animations();
        }
        self.host.idle_gc.cancel();
        self.loop_state
            .compositor
            .mode
            .cancel(self.loop_state.vsync.as_ref());
        self.cancel_vsync();
        self.host.session.take();
        self.host.plugins.take();
        self.graphics.retire();
    }
}

#[derive(Default)]
struct FramePipeline {
    in_flight: bool,
    waiting: bool,
}

impl FramePipeline {
    fn is_busy(&self) -> bool {
        self.in_flight
    }

    fn admit(&mut self) -> bool {
        if self.in_flight {
            self.waiting = true;
            false
        } else {
            true
        }
    }

    fn submit(&mut self) {
        debug_assert!(!self.in_flight);
        self.in_flight = true;
    }

    fn complete(&mut self) -> bool {
        debug_assert!(self.in_flight);
        self.in_flight = false;
        std::mem::take(&mut self.waiting)
    }
}

fn publish_back_ownership(runtime: &mut UiEngine) {
    if let Some(session) = runtime.host.session.as_mut() {
        session_call(|| {
            if let Some(enabled) = session.take_back_enabled() {
                runtime.host.services.back_enabled(enabled);
            }
        });
    }
}

pub(super) fn session_call(body: impl FnOnce()) {
    session_call_result(body);
}

pub(super) fn session_call_result<R>(body: impl FnOnce() -> R) -> Option<R> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(value) => Some(value),
        Err(_) => {
            tracing::error!(target: "impasto::script", "session call panicked");
            None
        }
    }
}

fn on_command(
    runtime: &mut UiEngine,
    command: Command,
    acks: &Arc<Acks>,
) -> Result<bool, BootError> {
    let busy = Arc::clone(&runtime.busy);
    let busy_guard = busy.enter_guard(crate::host::command::command_tag(&command));
    if let Command::Deadline { ticket } = command {
        let outcome = frame_cmds::deadline(runtime, ticket, acks);
        drop(busy_guard);
        return match outcome {
            Some(result) => result,
            None => on_command(runtime, Command::Wake, acks),
        };
    }
    if matches!(
        &command,
        Command::Input(_) | Command::BackGesture(_) | Command::PointerMoves { .. }
    ) || matches!(
        &command,
        Command::Pointer(event)
            if matches!(
                event.phase,
                crate::input::Phase::Down
                    | crate::input::Phase::Move
                    | crate::input::Phase::Up
                    | crate::input::Phase::Wheel
                    | crate::input::Phase::Zoom
            )
    ) {
        idle_gc::note_input_activity(runtime, Instant::now());
        if matches!(&command, Command::Input(_) | Command::BackGesture(_))
            || matches!(
                &command,
                Command::Pointer(event)
                    if matches!(
                        event.phase,
                        crate::input::Phase::Down
                            | crate::input::Phase::Wheel
                            | crate::input::Phase::Zoom
                    )
            )
        {
            static NEXT_INTERACTION: AtomicU64 = AtomicU64::new(1);
            let id = NEXT_INTERACTION.fetch_add(1, Ordering::Relaxed);
            runtime.loop_state.interaction = Some(id);
            tracing::event!(name: "interaction_received", target: "impasto::frame", tracing::Level::DEBUG,
                trace_event = true, interaction = id, surface = runtime.loop_state.surface.active.map(|surface| surface.0));
        }
    }
    let wake_command = matches!(command, Command::Wake);
    let prefetch_image = match &command {
        Command::ImageReady(ready) => compositor_animation::prefetch_image(runtime, ready.source()),
        _ => false,
    };
    let interrupted = if prefetch_image
        || matches!(
            command,
            Command::Frame { .. }
                | Command::PowerSource(_)
                | Command::CommitCompositorState { .. }
                | Command::PrefetchCompositorWindow { .. }
        ) {
        false
    } else {
        runtime.loop_state.compositor.epoch = runtime.loop_state.compositor.epoch.wrapping_add(1);
        compositor_animation::stop(runtime, None)
    };
    let result = dispatch_command(runtime, command, acks);
    if interrupted
        && !wake_command
        && matches!(result, Ok(false))
        && !runtime.host.input.is_paused()
        && !runtime.loop_state.scheduler.token_armed()
    {
        arm(runtime);
    }
    drop(busy_guard);
    result
}

fn dispatch_command(
    runtime: &mut UiEngine,
    command: Command,
    acks: &Arc<Acks>,
) -> Result<bool, BootError> {
    match command {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        command @ Command::Devtools { .. } => session_cmds::handle(runtime, command),
        Command::Shutdown => Ok(true),
        command @ (Command::SurfaceDestroyed { .. }
        | Command::SurfaceReady(_)
        | Command::SurfaceChanged { .. }) => surface_cmds::handle(runtime, command, acks),
        #[cfg(debug_assertions)]
        command @ Command::Development { .. } => session_cmds::handle(runtime, command),
        command @ (Command::Pointer(_)
        | Command::PointerMoves { .. }
        | Command::Input(_)
        | Command::BackGesture(_)
        | Command::ImeDismissed
        | Command::Metrics(_)
        | Command::WindowDisplay(_)
        | Command::PowerSource(_)
        | Command::WindowStateChanged(_)
        | Command::Lifecycle(_)
        | Command::Settings(_)
        | Command::PointerExit(_)
        | Command::WindowFocus(_)
        | Command::SemanticsEnabled(_)
        | Command::AutofillEnabled(_)
        | Command::SemanticsAction(_)
        | Command::LaunchUrl(_)
        | Command::JsIo(_)
        | Command::Io(_)) => session_cmds::handle(runtime, command),
        command @ (Command::Invalidate
        | Command::MemoryWarning
        | Command::ImageReady(_)
        | Command::AnimationFrame { .. }
        | Command::PrefetchReady { .. }
        | Command::DiskCacheCleared(..)
        | Command::ExternalTexture { .. }
        | Command::ExternalTextureRejected
        | Command::ExternalTextureGeometry { .. }
        | Command::ExternalGpuTexture { .. }
        | Command::PollRetiredTextures
        | Command::ImageSchemeChanged(_)
        | Command::ReloadImage(_)) => cache_cmds::handle(runtime, command),
        command @ (Command::Wake
        | Command::Frame { .. }
        | Command::Deadline { .. }
        | Command::PrefetchCompositorWindow { .. }
        | Command::CommitCompositorState { .. }) => frame_cmds::handle(runtime, command, acks),
    }
}

fn layer_tree_line(tree: &crate::scene::LayerTree) -> String {
    let pictures: Vec<String> = tree
        .pictures
        .iter()
        .map(|picture| {
            format!(
                "{}:gen{}:{}cmds",
                picture.id.0,
                picture.generation,
                picture.commands().len()
            )
        })
        .collect();
    format!(
        "layer_tree epoch={} layers={} pictures=[{}]",
        tree.epoch,
        tree.layers.len(),
        pictures.join(", ")
    )
}

fn target_present_ns(base_ns: u64, time: FrameTime) -> Option<u64> {
    // Platform display timestamps and the process clock can have different origins.
    let lead_ms = time.target_ms - time.vsync_ms;
    let lead_ms = if lead_ms > 0.0 && lead_ms <= 1_000.0 {
        lead_ms
    } else {
        time.interval_ms
    };
    (lead_ms.is_finite() && lead_ms > 0.0).then(|| base_ns.saturating_add(ms_to_ns(lead_ms)))
}

fn ms_to_ns(ms: f64) -> u64 {
    Duration::try_from_secs_f64(ms / 1_000.0)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_nanos()).ok())
        .unwrap_or_default()
}

fn next_frame_number() -> u64 {
    static NEXT_FRAME: AtomicU64 = AtomicU64::new(1);
    NEXT_FRAME.fetch_add(1, Ordering::Relaxed)
}

fn end_frame(runtime: &mut UiEngine, again: bool, stop: bool) -> bool {
    if stop {
        runtime.cancel_vsync();
        runtime.loop_state.wake.set(None);
        runtime.host.idle_gc.cancel();
        return true;
    }
    if runtime.host.input.is_paused() {
        runtime.cancel_vsync();
        let _ = runtime.loop_state.scheduler.finish(false);
        refresh_wake(runtime);
        return false;
    }
    refresh_wake(runtime);
    let armed = runtime.loop_state.scheduler.armed();
    if let Some(token) = runtime.loop_state.scheduler.finish(again) {
        let rate = ui_frame_rate(runtime);
        runtime
            .loop_state
            .vsync
            .request_frame_with_rate(token, rate);
    } else if let Some(token) = armed.filter(|_| !runtime.loop_state.scheduler.token_armed()) {
        runtime.loop_state.vsync.cancel_if_token(token);
    }
    false
}

fn session_wake_deadline_ms(
    session: &mut dyn crate::session::Session,
    has_surface_or_compositor: bool,
) -> Option<i64> {
    let deadline = if has_surface_or_compositor {
        session.next_wake_ms()
    } else {
        session.next_script_deadline_ms()
    };
    deadline.map(crate::host::timing::ms_i64)
}

fn refresh_wake(runtime: &mut UiEngine) {
    /// Grace window before firing a background motion deadline when display frames stall.
    const OCCLUDED_MOTION_GRACE_MS: f64 = 50.0;
    let last_vsync = runtime.loop_state.last_vsync;
    let has_surface_or_compositor = runtime.loop_state.surface.active.is_some()
        || runtime.loop_state.compositor.generation.is_some();
    let can_arm_motion_deadline = !runtime.host.input.is_paused()
        && !runtime.loop_state.frames.waiting
        && !runtime.loop_state.scheduler.token_armed()
        && runtime.loop_state.compositor.generation.is_none();
    let session_deadline = runtime.host.session.as_mut().and_then(|session| {
        if runtime.host.input.is_paused() {
            None
        } else {
            let script = session_wake_deadline_ms(session.as_mut(), has_surface_or_compositor);
            let motion = if can_arm_motion_deadline {
                session.next_motion_deadline_ms().map(|deadline_target_ms| {
                    let mono_deadline = match last_vsync {
                        Some(last) => last.mono_ms + (deadline_target_ms - last.target_ms).max(0.0),
                        None => deadline_target_ms,
                    };
                    crate::host::timing::ms_i64(mono_deadline + OCCLUDED_MOTION_GRACE_MS)
                })
            } else {
                None
            };
            match (script, motion) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            }
        }
    });
    let retry = runtime
        .loop_state
        .surface
        .present_retry_at
        .filter(|_| !runtime.host.input.is_paused());
    let deadline = match (session_deadline, retry) {
        (Some(session), Some(retry)) if session < retry => Some((session, false)),
        (_, Some(retry)) => Some((retry, true)),
        (session, None) => session.map(|at| (at, false)),
    };
    runtime
        .loop_state
        .wake
        .set(deadline.filter(|_| !runtime.loop_state.frames.waiting));
}

struct WakeTimer {
    runner: Arc<dyn TaskRunner>,
    inbox: Arc<Inbox>,
    pending: RefCell<Option<(i64, bool, u64, TaskHandle)>>,
    next_ticket: std::cell::Cell<u64>,
}

impl WakeTimer {
    fn new(runner: Arc<dyn TaskRunner>, inbox: Arc<Inbox>) -> Self {
        Self {
            runner,
            inbox,
            pending: RefCell::default(),
            next_ticket: std::cell::Cell::default(),
        }
    }

    fn set(&self, next: Option<(i64, bool)>) {
        let mut pending = self.pending.borrow_mut();
        if let Some((deadline, retry, ticket, handle)) = pending.take() {
            if next == Some((deadline, retry)) {
                *pending = Some((deadline, retry, ticket, handle));
                return;
            }
            handle.cancel();
        }
        if let Some((deadline, retry)) = next {
            let ticket = self.next_ticket.get().wrapping_add(1);
            self.next_ticket.set(ticket);
            let now = crate::host::timing::ms_i64(self.runner.monotonic_ms());
            let millis = u64::try_from(deadline.saturating_sub(now)).unwrap_or(0);
            let inbox = Arc::downgrade(&self.inbox);
            let handle = self.runner.post_delayed(
                Duration::from_millis(millis),
                Box::new(move || {
                    if let Some(inbox) = inbox.upgrade() {
                        inbox.post(Command::Deadline { ticket });
                    }
                }),
            );
            *pending = Some((deadline, retry, ticket, handle));
        }
    }

    fn accept(&self, ticket: u64) -> Option<bool> {
        let mut pending = self.pending.borrow_mut();
        if pending.as_ref()?.2 != ticket {
            return None;
        }
        pending.take().map(|(_, retry, _, _)| retry)
    }
}

impl Drop for WakeTimer {
    fn drop(&mut self) {
        self.set(None);
    }
}

fn arm(runtime: &mut UiEngine) {
    if runtime.host.input.is_paused() {
        return;
    }
    if runtime.loop_state.compositor.generation.is_none()
        && let Some(token) = runtime.loop_state.scheduler.request()
    {
        let rate = ui_frame_rate(runtime);
        runtime
            .loop_state
            .vsync
            .request_frame_with_rate(token, rate);
    }
}

pub(super) fn effective_frame_rate_policy(runtime: &UiEngine) -> crate::session::FrameRatePolicy {
    let default_policy = match runtime.loop_state.power_source {
        crate::host::PowerSource::External => crate::session::FrameRatePolicy::High,
        crate::host::PowerSource::Battery => crate::session::FrameRatePolicy::Display,
    };
    runtime
        .host
        .session
        .as_ref()
        .and_then(|session| session.explicit_frame_rate_policy())
        .unwrap_or(default_policy)
}

fn ui_frame_rate(runtime: &mut UiEngine) -> crate::host::FrameRateHint {
    let policy = effective_frame_rate_policy(runtime);
    runtime.loop_state.compositor.mode.set_policy(policy);
    let interactive = runtime.loop_state.queue_placement == "ui-boot"
        || runtime.loop_state.interaction.is_some()
        || runtime.host.input.has_recent_pointer_activity()
        || runtime.loop_state.compositor.animated_effects;
    let hint = match policy {
        crate::session::FrameRatePolicy::High => crate::host::FrameRateHint::Interactive,
        crate::session::FrameRatePolicy::Display => crate::host::FrameRateHint::Display,
        crate::session::FrameRatePolicy::Adaptive => {
            if interactive {
                crate::host::FrameRateHint::Interactive
            } else if let Some(scene) = &runtime.host.latest {
                let target = runtime
                    .loop_state
                    .last_vsync
                    .map_or(0.0, |time| time.target_ms);
                compositor_animation::frame_rate(&scene.tracks, target)
            } else {
                crate::host::FrameRateHint::Display
            }
        }
        crate::session::FrameRatePolicy::Hz60 => crate::host::FrameRateHint::Hz60,
        crate::session::FrameRatePolicy::Hz30 => crate::host::FrameRateHint::Hz30,
        crate::session::FrameRatePolicy::Hz24 => crate::host::FrameRateHint::Low,
    };
    runtime
        .loop_state
        .compositor
        .cadence
        .update_for_policy(policy, hint)
}

fn frame_listeners() -> Vec<Box<dyn crate::host::timing::FrameListener>> {
    vec![
        Box::new(crate::host::timing::BudgetEdge::default()),
        Box::new(crate::host::timing::WorkEdge::default()),
    ]
}

/// Releases GPU caches and refuses acquire until a later submit rebuilds them.
fn flush_gpu(runtime: &mut UiEngine, reason: &'static str) {
    tracing::info!(target: "impasto::render::gpu", reason, "gpu flush");
    runtime.loop_state.surface.revision = runtime.loop_state.surface.revision.wrapping_add(1);
    runtime.graphics.post(RasterEngine::flush_gpu);
    runtime.loop_state.surface.present_retry_at = None;
    runtime.loop_state.wake.set(None);
}

fn note_scale(runtime: &mut UiEngine, next: f32) {
    if (next - runtime.loop_state.surface.point_scale).abs() > f32::EPSILON {
        runtime.graphics.post(RasterEngine::clear_installed_scene);
    }
    runtime.loop_state.surface.point_scale = next;
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests;

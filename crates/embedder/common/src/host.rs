//! Dispatches platform commands and coordinates the UI and raster owners.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use engine::session::FrameTime;

use crate::command::{Command, SurfaceId};
use crate::diagnostics::TelemetryHub;
use crate::diagnostics::telemetry::{TelemetryProfile, mono_ns};
use crate::error::BootError;
use crate::images::{self, ImageCache, ImageDecoder, ImageError, ImageReady, ImageRequest};
use crate::input::Input;
use crate::queue::Inbox;
use crate::scheduler::{FrameScheduler, Gpu};

use crate::surface::SurfaceHost;
use crate::task_runner::{RunnerSlot, ThreadRole, WorkerTaskRunner};
use crate::{
    Boot, Launch, Services, SwitchableTaskRunner, TaskHandle, TaskRunner, TaskRunners,
    ThreadTaskRunner,
};

mod boot;
use boot::Shell;
pub(crate) use boot::host_os_version;
#[cfg(test)]
use boot::{PlatformHandoff, new_link};
pub use boot::{start, start_async, start_async_with_exit, start_on};
#[cfg(test)]
use ui_frame::fault_followup;

mod cache_cmds;
mod compositor_animation;
mod frame_cmds;
mod idle_gc;
mod image_loader;
mod raster_host;
use raster_host::{FrameSubmission, RasterCompletion, RasterHost, RasterPort, raster_frame};
mod session_cmds;
mod surface_cmds;
mod ui_frame;

use ui_frame::{on_frame, skipped_frame};

pub fn console_log() -> crate::ConsoleLog {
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
}

impl Poster {
    pub fn post(&self, command: Command) {
        self.inbox.post(command);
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
        let _wait = tracing::info_span!(
            target: "impasto::render::surface",
            "surface_destroy_wait",
            surface = id.0,
            queue = "platform",
        )
        .entered();
        let mut state = lock(&self.acks.state);
        loop {
            match state.pending.get(&id).copied() {
                Some(true) => {
                    state.pending.remove(&id);
                    return;
                }
                None => return,
                Some(false) => {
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

pub struct Link {
    inbox: Arc<Inbox>,
    done: Mutex<Option<Receiver<Result<(), BootError>>>>,
    acks: Arc<Acks>,
    cancelled: Arc<AtomicBool>,
    shell: Arc<Mutex<Option<Arc<Shell>>>>,
}

impl Link {
    pub fn poster(&self) -> Poster {
        Poster {
            inbox: Arc::clone(&self.inbox),
        }
    }

    pub fn post(&self, command: Command) {
        self.inbox.post(command);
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
        self.inbox.discard_surface(id);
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
    done: Option<Sender<Result<(), BootError>>>,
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

type ImageLoader = Arc<dyn Fn(ImageRequest) -> bool + Send + Sync>;

struct Installed {
    scale: f32,
}

struct PendingCacheClear {
    scope: engine::session::ImageCacheScope,
    memory_done: bool,
    disk_done: bool,
}

pub(super) struct ImageCoordinator {
    requirements: Arc<[(Arc<str>, bool)]>,
    observations: HashSet<(engine::NodeId, u64)>,
    status_dirty: bool,
    next_cache_clear_id: u64,
    pending_cache_clears: BTreeMap<u64, PendingCacheClear>,
    aliases: Arc<Mutex<images::AliasIndex>>,
    service: Option<Arc<image_loader::ImageService>>,
}

impl ImageCoordinator {
    fn new(
        aliases: Arc<Mutex<images::AliasIndex>>,
        service: Option<Arc<image_loader::ImageService>>,
    ) -> Self {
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

pub(super) struct CompositorCoordinator {
    cadence: compositor_animation::FrameCadence,
    mode: Arc<compositor_animation::CompositorMode>,
    enabled: bool,
    epoch: u64,
    generation: Option<u64>,
    animated_effects: bool,
    gpu_views: bool,
    handoff_ready: bool,
}

impl CompositorCoordinator {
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

pub(super) struct SurfaceCoordinator {
    active: Option<SurfaceId>,
    try_open: bool,
    revision: u64,
    point_scale: f32,
    present_retry_at: Option<i64>,
    raster_dirty: bool,
    gpu_poll: bool,
}

impl SurfaceCoordinator {
    fn new() -> Self {
        Self {
            active: None,
            try_open: false,
            revision: 0,
            point_scale: 1.0,
            present_retry_at: None,
            raster_dirty: true,
            gpu_poll: false,
        }
    }
}

pub(super) struct AccessibilityState {
    semantics: Option<crate::semantics::Projection>,
    semantics_enabled: bool,
    autofill_enabled: bool,
    platform_views: Arc<[engine::tree::PlatformViewPlacement]>,
    published_views: Option<(SurfaceId, Arc<[engine::tree::PlatformViewPlacement]>)>,
}

impl AccessibilityState {
    fn new(semantics_enabled: bool) -> Self {
        Self {
            semantics: None,
            semantics_enabled,
            autofill_enabled: false,
            platform_views: Arc::default(),
            published_views: None,
        }
    }
}

pub(super) struct DiagnosticsBridge {
    telemetry: Option<Arc<TelemetryHub>>,
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    _remote: Option<crate::diagnostics::remote::Server>,
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    overlay_owner: Option<u64>,
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    sampler_owner: Option<u64>,
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    inspector_refresh_pending: bool,
    last_runtime_sample: Option<Instant>,
    inspect: Option<std::path::PathBuf>,
    hub: Option<Arc<crate::diagnostics::DiagnosticsHub>>,
    inspect_dir: Option<std::path::PathBuf>,
    inspect_written: bool,
    dump_list: bool,
    listeners: Vec<Box<dyn crate::timing::FrameListener>>,
    fps: Option<Arc<Mutex<crate::timing::FpsReporter>>>,
    /// One extra frame was already armed for the latest script fault.
    diag_armed: bool,
}

impl DiagnosticsBridge {
    fn new(
        telemetry: Option<Arc<TelemetryHub>>,
        hub: Option<Arc<crate::diagnostics::DiagnosticsHub>>,
        inspect: Option<std::path::PathBuf>,
        inspect_dir: Option<std::path::PathBuf>,
        dump_list: bool,
        listeners: Vec<Box<dyn crate::timing::FrameListener>>,
        fps: Option<Arc<Mutex<crate::timing::FpsReporter>>>,
    ) -> Self {
        Self {
            telemetry,
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            _remote: None,
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            overlay_owner: None,
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            sampler_owner: None,
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            inspector_refresh_pending: false,
            last_runtime_sample: None,
            inspect,
            hub,
            inspect_dir,
            inspect_written: false,
            dump_list,
            listeners,
            fps,
            diag_armed: false,
        }
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    fn attach_remote(&mut self, remote: Option<crate::diagnostics::remote::Server>) {
        self._remote = remote;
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
                .is_some_and(TelemetryHub::reads_runtime)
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
                .is_some_and(TelemetryHub::reads_resources)
        }
        #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
        {
            false
        }
    }

    fn begin_repaint_frame(
        &self,
        session: &mut dyn engine::session::Session,
        frame_number: u64,
        schedule: &mut Option<crate::diagnostics::telemetry::ScheduleTiming>,
    ) {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        {
            let tracks_repaints = self
                .telemetry
                .as_deref()
                .is_some_and(TelemetryHub::tracks_repaints);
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
        session: &mut dyn engine::session::Session,
        output: &mut engine::session::FrameOutput,
        latest: Option<&Arc<engine::scene::LayerTree>>,
        frame_number: u64,
        schedule: &mut Option<crate::diagnostics::telemetry::ScheduleTiming>,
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
        memory: Option<engine::session::JsMemoryDetail>,
        session: &dyn engine::session::Session,
    ) {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        if let Some(hub) = &self.telemetry {
            use crate::diagnostics::remote_runtime;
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

    fn note_js_samples(&self, session: &mut dyn engine::session::Session, frame_number: u64) {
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

pub(crate) struct UiHost {
    shaper: Rc<RefCell<raster::SkiaShaper>>,
    graphics: RasterPort,
    frames: FramePipeline,
    inbox: Arc<Inbox>,
    services: Box<dyn Services>,
    session: Option<Box<dyn engine::session::Session>>,
    registry: Arc<engine::session::ModuleRegistry>,
    plugins: Option<crate::plugins::PluginSession>,
    // WindowSession keeps a weak subscription to this poster.
    _window: Arc<Poster>,
    latest: Option<Arc<engine::scene::LayerTree>>,
    input: Input,
    scheduler: FrameScheduler,
    vsync: Arc<dyn crate::Vsync>,
    power_source: crate::PowerSource,
    last_vsync: Option<FrameTime>,
    frame_number: u64,
    interaction: Option<u64>,
    queue_placement: &'static str,
    wake: WakeTimer,
    idle_gc: idle_gc::IdleGc,
    busy: Arc<crate::watchdog::Busy>,
    images: ImageCoordinator,
    compositor: CompositorCoordinator,
    surface: SurfaceCoordinator,
    accessibility: AccessibilityState,
    diagnostics: DiagnosticsBridge,
    performance_hint: Option<Arc<dyn crate::FramePerformanceHint>>,
}

impl UiHost {
    fn update_raster<R: Send + 'static>(
        &mut self,
        work: impl FnOnce(&mut RasterHost) -> R + Send + 'static,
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
        work: impl FnOnce(&mut RasterHost) -> R + Send + 'static,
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

impl UiHost {
    fn cancel_vsync(&mut self) {
        if let Some(token) = self.scheduler.cancel() {
            self.vsync.cancel_if_token(token);
        }
    }
}

impl Drop for UiHost {
    fn drop(&mut self) {
        self.idle_gc.cancel();
        self.compositor.mode.cancel(self.vsync.as_ref());
        self.cancel_vsync();
        self.session.take();
        self.plugins.take();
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

#[cfg(debug_assertions)]
fn update_source(runtime: &mut UiHost, patch: bool, source: &str) -> Result<&'static str, String> {
    let session = runtime
        .session
        .as_mut()
        .ok_or("the UI session is unavailable")?;
    if patch {
        if !session.apply_source_patch(source)? {
            return Err("the running script has no hot module graph".to_owned());
        }
        session.set_dev_error(None);
        arm(runtime);
        return Ok("patched");
    }
    let restoration = runtime.services.restoration();
    let staged = restoration.as_ref().map(crate::Restoration::stage_update);
    let now = runtime.wake.runner.monotonic_ms();
    let result = session.update_source(
        source,
        Box::new(Rc::clone(&runtime.shaper)),
        FrameTime {
            vsync_ms: now,
            target_ms: now,
            interval_ms: 16.0,
            mono_ms: now,
        },
    );
    if result.is_ok() {
        if let Some(update) = staged {
            update.commit();
        }
        runtime.input.reset_for_source_update();
        runtime.surface.revision = runtime.surface.revision.wrapping_add(1);
        runtime.surface.raster_dirty = true;
        runtime.graphics.post(|graphics| {
            graphics.raster.borrow_mut().invalidate_pictures();
            graphics.installed = None;
        });
        runtime.accessibility.semantics = None;
        runtime.diagnostics.diag_armed = false;
        let services = &*runtime.services;
        services.apply_ime(&engine::session::ImeUpdate::Hide);
        services.semantics(&[]);
        runtime.accessibility.platform_views = Arc::default();
        runtime.accessibility.published_views = None;
        if let Some(surface) = runtime.surface.active {
            services.platform_views(surface, &[]);
        }
        arm(runtime);
    }
    result.map(|()| "reloaded")
}

#[cfg(debug_assertions)]
fn development(
    runtime: &mut UiHost,
    action: crate::dev_channel::Action,
) -> Result<&'static str, String> {
    use crate::dev_channel::{Action, runtime_overlay};
    use engine::tree::DevErrorCategory;

    match action {
        Action::Source { patch, code } => {
            let result = update_source(runtime, patch, &code);
            if let Err(error) = &result {
                let category = if patch {
                    DevErrorCategory::HmrRejected
                } else {
                    DevErrorCategory::Runtime
                };
                tracing::error!(target: "impasto::script", "{error}");
                if let Some(session) = &mut runtime.session {
                    session.set_dev_error(Some(runtime_overlay(
                        category,
                        "Script update failed",
                        error,
                        "",
                    )));
                }
                arm(runtime);
            }
            result
        }
        Action::Image(path) => {
            let (stem, extension) = path.rsplit_once('.').unwrap_or((&path, ""));
            let base = stem
                .strip_suffix("@2x")
                .or_else(|| stem.strip_suffix("@3x"))
                .unwrap_or(stem);
            let _ = cache_cmds::handle(runtime, Command::ReloadImage(format!("asset:{base}")));
            let _ = cache_cmds::handle(
                runtime,
                Command::ReloadImage(format!("asset:{base}.{extension}")),
            );
            if base != stem {
                let _ = cache_cmds::handle(runtime, Command::ReloadImage(format!("asset:{path}")));
            }
            Ok("asset")
        }
        Action::Font { path, bytes } => {
            if let Some(session) = &mut runtime.session {
                session.reload_dev_font(&path, bytes)?;
            }
            arm(runtime);
            Ok("asset")
        }
        Action::Overlay(error) => {
            if let Some(session) = &mut runtime.session {
                session.set_dev_error(error);
            }
            arm(runtime);
            Ok("overlay")
        }
    }
}

fn publish_back_ownership(runtime: &mut UiHost) {
    if let Some(session) = runtime.session.as_mut() {
        session_call(|| {
            if let Some(enabled) = session.take_back_enabled() {
                runtime.services.back_enabled(enabled);
            }
        });
    }
}

pub(super) fn session_call(body: impl FnOnce()) {
    session_call_result(body);
}

fn session_call_result<R>(body: impl FnOnce() -> R) -> Option<R> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(value) => Some(value),
        Err(_) => {
            tracing::error!(target: "impasto::script", "session call panicked");
            None
        }
    }
}

fn on_command(runtime: &mut UiHost, command: Command, acks: &Arc<Acks>) -> Result<bool, BootError> {
    runtime.busy.enter(crate::command::command_tag(&command));
    if let Command::Deadline { ticket } = command {
        let Some(present_retry) = runtime.wake.accept(ticket) else {
            runtime.busy.leave();
            return Ok(false);
        };
        if !present_retry
            && let Some(generation) = runtime.compositor.generation
            && let Some(session) = runtime.session.as_mut()
        {
            use engine::session::ScriptInvalidation;

            let now = runtime.wake.runner.monotonic_ms();
            let invalidation =
                session_call_result(|| session.advance_script_deadline(crate::timing::ms_i64(now)));
            let policy = effective_frame_rate_policy(runtime);
            runtime.compositor.mode.set_policy(policy);
            match invalidation {
                Some(ScriptInvalidation::Unchanged) => {
                    refresh_wake(runtime);
                    runtime.busy.leave();
                    return Ok(false);
                }
                Some(ScriptInvalidation::Content)
                    if runtime.compositor.mode.prepare_content(generation) =>
                {
                    let time = frame_cmds::wake_time(now, runtime.last_vsync);
                    let result = on_frame(runtime, time, false, Some(generation), acks);
                    runtime.busy.leave();
                    return result;
                }
                _ => {}
            }
        }
        runtime.busy.leave();
        return on_command(runtime, Command::Wake, acks);
    }
    if matches!(
        &command,
        Command::Input(_) | Command::BackGesture(_) | Command::PointerMoves { .. }
    ) || matches!(&command, Command::Pointer(event)
            if matches!(event.phase, engine::input::Phase::Down | engine::input::Phase::Wheel | engine::input::Phase::Zoom))
    {
        idle_gc::note_input_activity(runtime, Instant::now());
        if matches!(&command, Command::Input(_) | Command::BackGesture(_))
            || matches!(&command, Command::Pointer(event)
                if matches!(event.phase, engine::input::Phase::Down | engine::input::Phase::Wheel | engine::input::Phase::Zoom))
        {
            static NEXT_INTERACTION: AtomicU64 = AtomicU64::new(1);
            let id = NEXT_INTERACTION.fetch_add(1, Ordering::Relaxed);
            runtime.interaction = Some(id);
            tracing::event!(name: "interaction_received", target: "impasto::frame", tracing::Level::DEBUG,
                trace_event = true, interaction = id, surface = runtime.surface.active.map(|surface| surface.0));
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
        runtime.compositor.epoch = runtime.compositor.epoch.wrapping_add(1);
        compositor_animation::stop(runtime, None)
    };
    let result = dispatch_command(runtime, command, acks);
    if interrupted
        && !wake_command
        && matches!(result, Ok(false))
        && !runtime.input.is_paused()
        && !runtime.scheduler.token_armed()
    {
        arm(runtime);
    }
    runtime.busy.leave();
    result
}

fn dispatch_command(
    runtime: &mut UiHost,
    command: Command,
    acks: &Arc<Acks>,
) -> Result<bool, BootError> {
    match command {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        command @ Command::Devtools { .. } => session_cmds::handle(runtime, command),
        Command::Shutdown => Ok(true),
        Command::Deadline { .. } => Ok(false),
        #[cfg(debug_assertions)]
        Command::Development { action, reply } => {
            let _ = reply.try_send(development(runtime, action));
            Ok(false)
        }
        command @ (Command::SurfaceDestroyed { .. }
        | Command::SurfaceReady(_)
        | Command::SurfaceChanged { .. }) => surface_cmds::handle(runtime, command, acks),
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
        | Command::ImageSchemeChanged(_)
        | Command::ReloadImage(_)) => cache_cmds::handle(runtime, command),
        command @ (Command::Wake | Command::Frame { .. }) => {
            frame_cmds::handle(runtime, command, acks)
        }
        Command::PrefetchCompositorWindow { generation, time } => {
            if runtime.compositor.generation == Some(generation)
                && runtime.compositor.mode.running()
                && !runtime.input.is_paused()
            {
                on_frame(runtime, time, false, Some(generation), acks)
            } else {
                Ok(false)
            }
        }
        Command::CommitCompositorState {
            generation,
            snapshot,
            time,
        } => {
            if runtime.compositor.generation != Some(generation) {
                return Ok(false);
            }
            compositor_animation::stop(runtime, snapshot);
            if runtime.input.is_paused() {
                return Ok(false);
            }
            if let Some(time) = time
                && let Some(token) = runtime.scheduler.request()
            {
                return frame_cmds::handle(runtime, Command::Frame { token, time }, acks);
            }
            arm(runtime);
            Ok(false)
        }
    }
}

fn layer_tree_line(tree: &engine::scene::LayerTree) -> String {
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

fn end_frame(runtime: &mut UiHost, again: bool, stop: bool) -> bool {
    if stop {
        runtime.cancel_vsync();
        runtime.wake.set(None);
        runtime.idle_gc.cancel();
        return true;
    }
    refresh_wake(runtime);
    let armed = runtime.scheduler.armed();
    if let Some(token) = runtime.scheduler.finish(again) {
        let rate = ui_frame_rate(runtime);
        runtime.vsync.request_frame_with_rate(token, rate);
    } else if let Some(token) = armed.filter(|_| !runtime.scheduler.token_armed()) {
        runtime.vsync.cancel_if_token(token);
    }
    false
}

fn refresh_wake(runtime: &mut UiHost) {
    /// Grace window before firing a background motion deadline when display frames stall.
    const OCCLUDED_MOTION_GRACE_MS: f64 = 50.0;
    let last_vsync = runtime.last_vsync;
    let can_arm_motion_deadline = !runtime.input.is_paused()
        && !runtime.frames.waiting
        && !runtime.scheduler.token_armed()
        && runtime.compositor.generation.is_none();
    let session_deadline = runtime.session.as_mut().and_then(|session| {
        if runtime.input.is_paused() {
            None
        } else {
            let script = session.next_wake_ms().map(crate::timing::ms_i64);
            let motion = if can_arm_motion_deadline {
                session.next_motion_deadline_ms().map(|deadline_target_ms| {
                    let mono_deadline = match last_vsync {
                        Some(last) => last.mono_ms + (deadline_target_ms - last.target_ms).max(0.0),
                        None => deadline_target_ms,
                    };
                    crate::timing::ms_i64(mono_deadline + OCCLUDED_MOTION_GRACE_MS)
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
        .surface
        .present_retry_at
        .filter(|_| !runtime.input.is_paused());
    let deadline = match (session_deadline, retry) {
        (Some(session), Some(retry)) if session < retry => Some((session, false)),
        (_, Some(retry)) => Some((retry, true)),
        (session, None) => session.map(|at| (at, false)),
    };
    runtime
        .wake
        .set(deadline.filter(|_| !runtime.frames.waiting));
}

fn resource_ready(runtime: &mut UiHost, ready: bool) {
    if ready {
        runtime.surface.raster_dirty = true;
        runtime.surface.present_retry_at = None;
        refresh_wake(runtime);
        if !runtime.input.is_paused() {
            arm(runtime);
        }
    }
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
            let now = crate::timing::ms_i64(self.runner.monotonic_ms());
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

fn arm(runtime: &mut UiHost) {
    if runtime.compositor.generation.is_none()
        && let Some(token) = runtime.scheduler.request()
    {
        let rate = ui_frame_rate(runtime);
        runtime.vsync.request_frame_with_rate(token, rate);
    }
}

pub(super) fn effective_frame_rate_policy(runtime: &UiHost) -> engine::session::FrameRatePolicy {
    let default_policy = match runtime.power_source {
        crate::PowerSource::External => engine::session::FrameRatePolicy::High,
        crate::PowerSource::Battery => engine::session::FrameRatePolicy::Display,
    };
    runtime
        .session
        .as_ref()
        .and_then(|session| session.explicit_frame_rate_policy())
        .unwrap_or(default_policy)
}

fn ui_frame_rate(runtime: &mut UiHost) -> crate::FrameRateHint {
    let policy = effective_frame_rate_policy(runtime);
    runtime.compositor.mode.set_policy(policy);
    let interactive = runtime.queue_placement == "ui-boot"
        || runtime.interaction.is_some()
        || runtime.input.has_recent_pointer_activity()
        || runtime.compositor.animated_effects;
    let hint = match policy {
        engine::session::FrameRatePolicy::High => crate::FrameRateHint::Interactive,
        engine::session::FrameRatePolicy::Display => crate::FrameRateHint::Display,
        engine::session::FrameRatePolicy::Adaptive => {
            if interactive {
                crate::FrameRateHint::Interactive
            } else if let Some(scene) = &runtime.latest {
                let target = runtime.last_vsync.map_or(0.0, |time| time.target_ms);
                compositor_animation::frame_rate(&scene.tracks, target)
            } else {
                crate::FrameRateHint::Display
            }
        }
        engine::session::FrameRatePolicy::Hz60 => crate::FrameRateHint::Hz60,
        engine::session::FrameRatePolicy::Hz30 => crate::FrameRateHint::Hz30,
        engine::session::FrameRatePolicy::Hz24 => crate::FrameRateHint::Low,
    };
    runtime.compositor.cadence.update_for_policy(policy, hint)
}

fn frame_listeners() -> Vec<Box<dyn crate::timing::FrameListener>> {
    vec![
        Box::new(crate::timing::BudgetEdge::default()),
        Box::new(crate::timing::WorkEdge::default()),
    ]
}

fn schedule_gpu_poll(runtime: &mut UiHost) {
    let Some(hub) = runtime.diagnostics.telemetry.clone() else {
        return;
    };
    if let RasterPort::Remote(slot) = &runtime.graphics {
        raster_host::schedule_gpu_poll(Arc::clone(slot), hub);
        return;
    }
    if runtime.surface.gpu_poll {
        return;
    }
    runtime.surface.gpu_poll = true;
    let inbox = Arc::downgrade(&runtime.inbox);
    runtime.wake.runner.post_delayed(
        Duration::from_millis(8),
        Box::new(move || {
            if let Some(inbox) = inbox.upgrade() {
                inbox.complete(Box::new(move |runtime| {
                    runtime.update_raster(
                        move |graphics| raster_host::drain_gpu(graphics, &hub),
                        |runtime, pending| {
                            runtime.surface.gpu_poll = false;
                            if pending {
                                schedule_gpu_poll(runtime);
                            }
                        },
                    );
                    Ok(false)
                }));
            }
        }),
    );
}

/// Releases GPU caches and refuses acquire until a later submit rebuilds them.
fn flush_gpu(runtime: &mut UiHost, reason: &'static str) {
    tracing::info!(target: "impasto::render::gpu", reason, "gpu flush");
    runtime.surface.revision = runtime.surface.revision.wrapping_add(1);
    runtime.graphics.post(|graphics| {
        graphics.raster.borrow_mut().trim();
        graphics.installed = None;
        graphics.gpu = Gpu::Flush;
        graphics.needs_present = false;
        graphics.present_failures = 0;
        graphics.frame_retry_at = None;
    });
    runtime.surface.present_retry_at = None;
    runtime.wake.set(None);
}

fn note_scale(runtime: &mut UiHost, next: f32) {
    if (next - runtime.surface.point_scale).abs() > f32::EPSILON {
        runtime.graphics.post(|graphics| graphics.installed = None);
    }
    runtime.surface.point_scale = next;
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests;

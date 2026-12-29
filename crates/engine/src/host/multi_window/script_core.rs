//! Script execution unit (`ImpastoScriptContext`) owning `JsVm + ReactiveGraph + SceneRoot(Tree)`.
//!
//! Strictly unidirectional ownership: `ScriptCore` never strongly retains
//! `SurfaceCore`, `WindowCore`, or `RuntimeCore`. All surface communication flows
//! through a generation-gated weak endpoint ([`WeakSurfaceEndpoint`]).
//!
//! Under [`ScriptExecutionPolicy::MainInteractive`], scripts pre-warm off-window
//! on a background `ui-boot` lane and dynamically hand off to the attached
//! window's OS platform UI thread after their first frame via
//! [`SwitchableTaskRunner`].

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::time::Duration;

use embedder::plugin::{
    PluginBundle, RuntimePluginScope, ScriptPluginScope, SurfacePluginEndpoint, WindowPluginAnchor,
};
use embedder::types::{PlatformSettings, WindowDisplay};
use embedder::{
    AttachmentGeneration, BootError, FrameTime, Lifecycle, Metrics, PlatformCommand,
    ScriptContextId, ScriptExecutionPolicy, ScriptHandle, ScriptSpec, ScriptState, SessionError,
    SurfaceHandle, SurfaceId, SwitchableTaskRunner, TaskHandle, TaskRunner, WorkerPool,
};

use super::plugin_router::{BuildScriptPlugins, ScriptPlugins, build_for_script};
use super::shared_images::SharedImageService;
use super::shared_raster::SharedRasterEngine;
use super::shared_resources::{AcquiredLane, SharedFontRegistry};
use super::surface_core::SurfaceCore;
use crate::host::exec::RtExec;
use crate::host::input::Input;
use crate::host::task_runner::{ThreadBound, WorkerTaskRunner};
use crate::session::{
    Delivery, ImageCacheScope, ImageErrorCode, IoEvent, ModuleConfig, ProgramLoader,
    ScriptExecution, Session, SessionOpen, Settle,
};

pub(super) struct SurfaceSnapshot {
    pub(super) metrics: Metrics,
    pub(super) settings: PlatformSettings,
    pub(super) display: WindowDisplay,
    pub(super) lifecycle: Lifecycle,
    pub(super) focused: bool,
    pub(super) window_anchor: Arc<WindowPluginAnchor>,
    pub(super) surface_endpoint: Arc<SurfacePluginEndpoint>,
    pub(super) platform_runner: Option<Arc<dyn TaskRunner>>,
    pub(super) supports_window_drag_regions: bool,
}

#[derive(Clone)]
pub(super) struct WeakSurfaceEndpoint {
    pub(super) surface_id: SurfaceId,
    pub(super) generation: AttachmentGeneration,
    pub(super) surface: Weak<SurfaceCore>,
}

/// Wrapper allowing a prepared `Session` to cross from `ui-boot` to `platform-ui`
/// during the controlled `SwitchableTaskRunner` handoff (no concurrent access).
struct MigratedSession(Box<dyn Session>);

#[expect(
    unsafe_code,
    reason = "Session has been quiesced via prepare_platform_handoff and extracted exclusively from ThreadBound on ui-boot before transfer to platform-ui"
)]
// SAFETY: `prepare_platform_handoff()` quiesces thread-affine JS state, `SwitchableTaskRunner::begin_migration()`
// buffers all subsequent work, and `ThreadBound::extract` ensures unique ownership across the single handoff.
unsafe impl Send for MigratedSession {}

struct ScriptInner {
    state: ScriptState,
    spec: Option<ScriptSpec>,
    attachment: Option<WeakSurfaceEndpoint>,
    platform_runner: Option<Arc<dyn TaskRunner>>,
    plugins: Option<ScriptPlugins>,
    input: Input,
    wake_timer: Option<(u64, TaskHandle)>,
    next_wake_ticket: u64,
    last_error: Option<BootError>,
}

/// Rust backend for one `ImpastoScriptContext`.
pub struct ScriptCore {
    id: ScriptContextId,
    self_weak: Weak<Self>,
    execution_policy: ScriptExecutionPolicy,
    fonts: Arc<SharedFontRegistry>,
    images: Arc<SharedImageService>,
    raster: Arc<SharedRasterEngine>,
    loader: Arc<dyn ProgramLoader>,
    bundle: Option<PluginBundle>,
    runtime_scope: Arc<RuntimePluginScope>,
    script_scope: Arc<ScriptPluginScope>,
    worker_pool: WorkerPool,
    lane: Arc<dyn TaskRunner>,
    switchable: Option<Arc<SwitchableTaskRunner>>,
    boot_source: Arc<dyn TaskRunner>,
    migrated_to_platform: AtomicBool,
    handoff_started: AtomicBool,
    session: Arc<ThreadBound<Box<dyn Session>>>,
    inner: Mutex<ScriptInner>,
    #[cfg(target_os = "android")]
    initial_android: Mutex<Option<embedder::plugin::os::android::AndroidContext>>,
    next_cache_clear_id: AtomicU64,
}

impl ScriptCore {
    #[expect(
        clippy::too_many_arguments,
        reason = "explicit shared runtime handles avoid implicit globals"
    )]
    pub(super) fn new(
        spec: ScriptSpec,
        execution_policy: ScriptExecutionPolicy,
        fonts: Arc<SharedFontRegistry>,
        images: Arc<SharedImageService>,
        raster: Arc<SharedRasterEngine>,
        loader: Arc<dyn ProgramLoader>,
        bundle: Option<PluginBundle>,
        runtime_scope: Arc<RuntimePluginScope>,
        worker_pool: WorkerPool,
        acquired: AcquiredLane,
    ) -> Arc<Self> {
        let id = ScriptContextId::fresh();
        let cancel_token = runtime_scope.register_script(id);
        let script_scope =
            ScriptPluginScope::new(id, cancel_token, spec.shared_state_group.clone());
        let session = Arc::new(ThreadBound::new(Arc::clone(&acquired.runner)));
        #[cfg(target_os = "android")]
        let initial_android = spec.plugin_services.android.clone();
        Arc::new_cyclic(|self_weak| Self {
            id,
            self_weak: Weak::clone(self_weak),
            execution_policy,
            fonts,
            images,
            raster,
            loader,
            bundle,
            runtime_scope,
            script_scope,
            worker_pool,
            lane: acquired.runner,
            switchable: acquired.switchable,
            boot_source: acquired.boot_source,
            migrated_to_platform: AtomicBool::new(false),
            handoff_started: AtomicBool::new(false),
            session,
            inner: Mutex::new(ScriptInner {
                state: ScriptState::Created,
                spec: Some(spec),
                attachment: None,
                platform_runner: None,
                plugins: None,
                input: Input::new(),
                wake_timer: None,
                next_wake_ticket: 0,
                last_error: None,
            }),
            #[cfg(target_os = "android")]
            initial_android: Mutex::new(initial_android),
            next_cache_clear_id: AtomicU64::new(1),
        })
    }

    pub(super) fn self_arc(&self) -> Option<Arc<Self>> {
        self.self_weak.upgrade()
    }

    pub fn plugin_scope(&self) -> &Arc<ScriptPluginScope> {
        &self.script_scope
    }

    fn is_endpoint_current(&self, surface_id: SurfaceId, generation: AttachmentGeneration) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        guard.attachment.as_ref().is_some_and(|endpoint| {
            endpoint.surface_id == surface_id && endpoint.generation == generation
        })
    }

    fn current_endpoint(&self) -> Option<(SurfaceId, AttachmentGeneration, Arc<SurfaceCore>)> {
        let guard = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        let endpoint = guard.attachment.as_ref()?;
        let surface = endpoint.surface.upgrade()?;
        Some((endpoint.surface_id, endpoint.generation, surface))
    }

    pub(super) fn attach_to_surface(
        self: &Arc<Self>,
        surface: &Arc<SurfaceCore>,
        generation: AttachmentGeneration,
        snapshot: SurfaceSnapshot,
    ) -> Result<(), SessionError> {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            match inner.state {
                ScriptState::Ready | ScriptState::Detached => {}
                ScriptState::Attached
                | ScriptState::Created
                | ScriptState::Preparing
                | ScriptState::Failed
                | ScriptState::Disposed => return Err(SessionError::Runtime),
            }
            inner.attachment = Some(WeakSurfaceEndpoint {
                surface_id: surface.id(),
                generation,
                surface: Arc::downgrade(surface),
            });
            inner.platform_runner = snapshot.platform_runner.clone();
            inner.state = ScriptState::Attached;
            if let Some(plugins) = inner.plugins.as_ref() {
                plugins.dispatch_lifecycle(snapshot.lifecycle);
                plugins.dispatch_window_focus(snapshot.focused);
            }
        }
        self.script_scope
            .attach(snapshot.window_anchor, snapshot.surface_endpoint);

        let script = Arc::clone(self);
        let surface_id = surface.id();
        let _ = self.lane.post(Box::new(move || {
            if !script.is_endpoint_current(surface_id, generation) {
                return;
            }
            let (wants_frame, next_wake) = script
                .session
                .with(|session| {
                    session.set_window_drag_regions_enabled(snapshot.supports_window_drag_regions);
                    session.metrics(&snapshot.metrics);
                    session.settings(&snapshot.settings);
                    session.window_display(snapshot.display);
                    session.lifecycle(snapshot.lifecycle);
                    session.window_focus(snapshot.focused);
                    (session.wants_frame(), session.next_wake_ms())
                })
                .unwrap_or((false, None));
            script.refresh_wake_timer(next_wake);
            if wants_frame && let Some(surface) = script.upgrade_endpoint(surface_id, generation) {
                surface.request_frame_from_script(generation);
            }
        }));
        Ok(())
    }

    pub(super) fn detach_from_surface(
        &self,
        surface_id: SurfaceId,
        expected_generation: AttachmentGeneration,
    ) {
        let should_detach = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.attachment.as_ref().is_some_and(|endpoint| {
                endpoint.surface_id == surface_id && endpoint.generation == expected_generation
            }) {
                inner.attachment = None;
                inner.platform_runner = None;
                if let Some((_, handle)) = inner.wake_timer.take() {
                    handle.cancel();
                }
                if inner.state == ScriptState::Attached {
                    inner.state = ScriptState::Detached;
                }
                if let Some(plugins) = inner.plugins.as_ref() {
                    plugins.dispatch_window_focus(false);
                    plugins.dispatch_lifecycle(Lifecycle::Hidden);
                }
                true
            } else {
                false
            }
        };
        if should_detach {
            self.script_scope.detach();
        }
    }

    fn upgrade_endpoint(
        &self,
        surface_id: SurfaceId,
        generation: AttachmentGeneration,
    ) -> Option<Arc<SurfaceCore>> {
        let guard = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        let endpoint = guard.attachment.as_ref()?;
        if endpoint.surface_id == surface_id && endpoint.generation == generation {
            endpoint.surface.upgrade()
        } else {
            None
        }
    }

    fn refresh_wake_timer(self: &Arc<Self>, deadline_ms: Option<f64>) {
        let now_ms = self.lane.monotonic_ms();
        let (old_handle, next_schedule) = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if matches!(inner.state, ScriptState::Disposed | ScriptState::Failed) {
                return;
            }
            let old = inner.wake_timer.take().map(|(_, h)| h);
            let next = deadline_ms.map(|when| {
                let delay_ms = (when - now_ms).max(0.0);
                let delay = Duration::from_secs_f64(delay_ms / 1000.0);
                inner.next_wake_ticket = inner.next_wake_ticket.wrapping_add(1);
                (inner.next_wake_ticket, delay)
            });
            (old, next)
        };
        if let Some(handle) = old_handle {
            handle.cancel();
        }
        let Some((ticket, delay)) = next_schedule else {
            return;
        };
        let weak = Arc::downgrade(self);
        let handle = self.lane.post_delayed(
            delay,
            Box::new(move || {
                if let Some(script) = weak.upgrade() {
                    script.on_wake_timer(ticket);
                }
            }),
        );
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        if inner.next_wake_ticket == ticket
            && !matches!(inner.state, ScriptState::Disposed | ScriptState::Failed)
        {
            inner.wake_timer = Some((ticket, handle));
        } else {
            drop(inner);
            handle.cancel();
        }
    }

    fn on_wake_timer(self: &Arc<Self>, ticket: u64) {
        let still_current = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner
                .wake_timer
                .as_ref()
                .is_some_and(|(active, _)| *active == ticket)
            {
                inner.wake_timer = None;
                true
            } else {
                false
            }
        };
        if !still_current {
            return;
        }
        let mono_ms = crate::host::timing::ms_i64(self.lane.monotonic_ms());
        let (wants_frame, next_wake) = self
            .session
            .with(|session| {
                let _ = session.advance_script_deadline(mono_ms);
                (session.wants_frame(), session.next_wake_ms())
            })
            .unwrap_or((false, None));
        self.refresh_wake_timer(next_wake);
        if wants_frame && let Some((_, generation, surface)) = self.current_endpoint() {
            surface.request_frame_from_script(generation);
        }
    }

    fn deliver_io_event(self: &Arc<Self>, event: IoEvent) {
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let (wants_frame, next_wake) = script
                .session
                .with(|session| {
                    session.io_event(event);
                    (session.wants_frame(), session.next_wake_ms())
                })
                .unwrap_or((false, None));
            script.refresh_wake_timer(next_wake);
            if wants_frame && let Some((_, generation, surface)) = script.current_endpoint() {
                surface.request_frame_from_script(generation);
            }
        }));
    }

    fn deliver_js_io(self: &Arc<Self>, delivery: Delivery) {
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let (wants_frame, next_wake) = script
                .session
                .with(|session| {
                    session.io_delivery(delivery);
                    (session.wants_frame(), session.next_wake_ms())
                })
                .unwrap_or((false, None));
            script.refresh_wake_timer(next_wake);
            if wants_frame && let Some((_, generation, surface)) = script.current_endpoint() {
                surface.request_frame_from_script(generation);
            }
        }));
    }

    pub(super) fn notify_prefetch_done(
        self: &Arc<Self>,
        source: Arc<str>,
        status: Result<(), (ImageErrorCode, String)>,
    ) {
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let wants_frame = script
                .session
                .with(|session| {
                    session.image_prefetch_done(source, status);
                    session.wants_frame()
                })
                .unwrap_or(false);
            if wants_frame && let Some((_, generation, surface)) = script.current_endpoint() {
                surface.request_frame_from_script(generation);
            }
        }));
    }

    pub(super) fn notify_image_cache_cleared(self: &Arc<Self>, scope: ImageCacheScope) {
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let wants_frame = script
                .session
                .with(|session| {
                    session.image_cache_cleared(scope);
                    session.wants_frame()
                })
                .unwrap_or(false);
            if wants_frame && let Some((_, generation, surface)) = script.current_endpoint() {
                surface.request_frame_from_script(generation);
            }
        }));
    }

    pub(super) fn deliver_command(
        self: &Arc<Self>,
        surface_id: SurfaceId,
        generation: AttachmentGeneration,
        command: PlatformCommand,
    ) {
        self.deliver_command_batch(surface_id, generation, std::iter::once(command));
    }

    pub(super) fn deliver_command_batch<I>(
        self: &Arc<Self>,
        surface_id: SurfaceId,
        generation: AttachmentGeneration,
        commands: I,
    ) where
        I: IntoIterator<Item = PlatformCommand>,
    {
        if !self.is_endpoint_current(surface_id, generation) {
            return;
        }
        let commands: Vec<PlatformCommand> = commands.into_iter().collect();
        if commands.is_empty() {
            return;
        }
        {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(plugins) = inner.plugins.as_ref() {
                for command in &commands {
                    match command {
                        PlatformCommand::Lifecycle(state) => plugins.dispatch_lifecycle(*state),
                        PlatformCommand::WindowFocus(focused) => {
                            plugins.dispatch_window_focus(*focused)
                        }
                        PlatformCommand::LaunchUrl(url) => plugins.dispatch_open_url(url),
                        PlatformCommand::WindowStateChanged(key) => {
                            plugins.dispatch_window_state(key)
                        }
                        _ => {}
                    }
                }
            }
        }
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            if !script.is_endpoint_current(surface_id, generation) {
                return;
            }
            let mut back_enabled_update = None;
            let mut unhandled_back = false;
            let mut cursor_update = None;
            let mut ime_update = None;
            let mut next_wake = None;

            let wants_frame = script
                .session
                .with(|session| {
                    for command in commands {
                        match command {
                            PlatformCommand::Pointer(event) => {
                                let _ = script
                                    .inner
                                    .lock()
                                    .unwrap_or_else(|error| error.into_inner())
                                    .input
                                    .push_pointer(event);
                                session.pointer(event);
                            }
                            PlatformCommand::PointerMoves { event, history } => {
                                let _ = script
                                    .inner
                                    .lock()
                                    .unwrap_or_else(|error| error.into_inner())
                                    .input
                                    .push_pointer(event);
                                session.pointer_moves(event, history.as_slice());
                            }
                            PlatformCommand::Input(event) => session.input(event),
                            PlatformCommand::BackGesture(gesture) => {
                                if !session.back_gesture(gesture) {
                                    unhandled_back = true;
                                }
                            }
                            PlatformCommand::ImeDismissed => session.ime_dismissed(),
                            PlatformCommand::Metrics(metrics) => session.metrics(&metrics),
                            PlatformCommand::WindowDisplay(display) => {
                                session.window_display(display)
                            }
                            PlatformCommand::Settings(settings) => session.settings(&settings),
                            PlatformCommand::Lifecycle(state) => {
                                if matches!(state, Lifecycle::Hidden | Lifecycle::Paused) {
                                    let frozen = {
                                        let mut inner = script
                                            .inner
                                            .lock()
                                            .unwrap_or_else(|error| error.into_inner());
                                        let _ = inner.input.pause();
                                        inner.input.take_frozen()
                                    };
                                    for ev in frozen.into_iter().flatten() {
                                        if let crate::host::input::FrameInput::Pointer(cancel) = ev
                                        {
                                            session.pointer(cancel);
                                        }
                                    }
                                } else if state == Lifecycle::Resumed {
                                    let _ = script
                                        .inner
                                        .lock()
                                        .unwrap_or_else(|error| error.into_inner())
                                        .input
                                        .resume();
                                }
                                session.lifecycle(state);
                            }
                            PlatformCommand::WindowFocus(focused) => session.window_focus(focused),
                            PlatformCommand::PointerExit(event) => session.pointer_exit(event),
                            PlatformCommand::SemanticsEnabled(enabled) => {
                                session.set_semantics_enabled(enabled);
                            }
                            PlatformCommand::AutofillEnabled(enabled) => {
                                session.set_autofill_enabled(enabled);
                            }
                            PlatformCommand::SemanticsAction(action) => {
                                session.semantics_action(action);
                            }
                            PlatformCommand::LaunchUrl(url) => session.set_launch_url(&url),
                            PlatformCommand::WindowStateChanged(key) => {
                                session.window_state_changed(key);
                            }
                            PlatformCommand::MemoryWarning => session.memory_pressure(),
                            PlatformCommand::Invalidate => return true,
                            #[cfg(debug_assertions)]
                            PlatformCommand::Development { action, reply } => {
                                let res = script.apply_development(session.as_mut(), action);
                                let _ = reply.send(res);
                            }
                            _ => {}
                        }
                    }
                    back_enabled_update = session.take_back_enabled();
                    cursor_update = session.take_cursor();
                    ime_update = session.take_ime();
                    next_wake = session.next_wake_ms();
                    session.wants_frame()
                })
                .unwrap_or(false);

            script.refresh_wake_timer(next_wake);
            let Some(surface) = script.upgrade_endpoint(surface_id, generation) else {
                return;
            };
            if let Some(enabled) = back_enabled_update {
                surface.note_script_back_enabled(generation, enabled);
            }
            if let Some(cursor) = cursor_update {
                surface.note_script_cursor(generation, cursor);
            }
            if let Some(ime) = ime_update {
                surface.note_script_ime(generation, ime);
            }
            if unhandled_back {
                surface.note_unhandled_back(generation);
            }
            if wants_frame {
                surface.request_frame_from_script(generation);
            }
        }));
    }

    #[cfg(debug_assertions)]
    fn apply_development(
        &self,
        session: &mut dyn Session,
        action: embedder::dev_channel::Action,
    ) -> Result<&'static str, String> {
        match action {
            embedder::dev_channel::Action::Source { patch, code } => {
                if patch && session.apply_source_patch(&code)? {
                    return Ok("patched");
                }
                let shaper = Box::new(self.fonts.create_shaper());
                let now = FrameTime::at(self.lane.monotonic_ms());
                session.update_source(&code, shaper, now)?;
                Ok("reloaded")
            }
            embedder::dev_channel::Action::Image(relative) => {
                self.raster.reload_image(relative);
                Ok("image_reloaded")
            }
            embedder::dev_channel::Action::Font { path, bytes } => {
                session.reload_dev_font(&path, bytes)?;
                Ok("font_reloaded")
            }
            embedder::dev_channel::Action::Overlay(overlay) => {
                let _ = session.set_dev_error(overlay);
                Ok("overlay_updated")
            }
        }
    }

    pub(super) fn tick_frame(
        self: &Arc<Self>,
        surface_id: SurfaceId,
        generation: AttachmentGeneration,
        time: FrameTime,
    ) {
        if !self.is_endpoint_current(surface_id, generation) {
            return;
        }
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            if !script.is_endpoint_current(surface_id, generation) {
                return;
            }
            let result = script.session.with(|session| {
                session.prepare_frame_input(time);
                let output = session.frame(time);
                let back_enabled = session.take_back_enabled();
                let cursor = session.take_cursor();
                let prefetches = session.take_image_prefetches();
                let cancels = session.take_image_prefetch_cancels();
                let cache_clears = session.take_image_cache_clears();
                let next_wake = session.next_wake_ms();
                (
                    output,
                    back_enabled,
                    cursor,
                    prefetches,
                    cancels,
                    cache_clears,
                    next_wake,
                )
            });
            if let Some((
                output,
                back_enabled,
                cursor,
                prefetches,
                cancels,
                cache_clears,
                next_wake,
            )) = result
            {
                script.refresh_wake_timer(next_wake);
                for reload in &output.reloads {
                    script.raster.reload_image(reload.clone());
                }
                if let Some(surface) = script.upgrade_endpoint(surface_id, generation) {
                    let dpr = surface.current_metrics().device_pixel_ratio;
                    let bucket = embedder::scale_bucket(dpr);
                    for src in prefetches {
                        script.images.enqueue_prefetch(src, bucket, dpr);
                    }
                    for src in cancels {
                        script.images.cancel_prefetch(&src);
                    }
                    for scope in cache_clears {
                        let id = script.next_cache_clear_id.fetch_add(1, Ordering::Relaxed);
                        script.images.clear_disk_cache(id, scope);
                    }
                    let has_tree = output.layers.is_some();
                    surface.on_script_frame(generation, output, back_enabled, cursor);
                    if has_tree {
                        script.try_handoff_to_platform_ui();
                    }
                }
            }
        }));
    }

    /// Dynamically migrates this script from its background `ui-boot` lane onto
    /// the attached window's `platform_runner` after the first frame under
    /// [`ScriptExecutionPolicy::MainInteractive`].
    fn try_handoff_to_platform_ui(self: &Arc<Self>) {
        if self.execution_policy != ScriptExecutionPolicy::MainInteractive {
            return;
        }
        let Some(switchable) = self.switchable.as_ref() else {
            return;
        };
        let target_platform = {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.state != ScriptState::Attached {
                return;
            }
            inner.platform_runner.clone()
        };
        let Some(platform) = target_platform else {
            return;
        };
        if self
            .handoff_started
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        if !self.boot_source.runs_on_current_thread() {
            self.handoff_started.store(false, Ordering::Release);
            return;
        }
        let prepared = self
            .session
            .with(|session| session.prepare_platform_handoff())
            .unwrap_or(false);
        if !prepared {
            self.handoff_started.store(false, Ordering::Release);
            return;
        }
        switchable.begin_migration();
        let Some(extracted) = self.session.extract(self.boot_source.as_ref()) else {
            switchable.abort_migration(Arc::clone(&self.boot_source));
            self.handoff_started.store(false, Ordering::Release);
            return;
        };
        let migrated = Arc::new(Mutex::new(Some(MigratedSession(extracted))));
        let migrated_target = Arc::clone(&migrated);
        let script = Arc::clone(self);
        let switchable_target = Arc::clone(switchable);
        let platform_target = Arc::clone(&platform);
        let posted = platform.post(Box::new(move || {
            let Some(MigratedSession(mut session)) = migrated_target
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
            else {
                return;
            };
            session.finish_platform_handoff();
            script
                .session
                .install_migrated(platform_target.as_ref(), session);
            script.migrated_to_platform.store(true, Ordering::Release);
            switchable_target.complete_migration(platform_target);
        }));
        if !posted {
            // Re-install back on boot_source so Session drops on its owning thread.
            let script = Arc::clone(self);
            let boot = Arc::clone(&self.boot_source);
            let switchable_abort = Arc::clone(switchable);
            let _ = self.boot_source.post(Box::new(move || {
                if let Some(MigratedSession(session)) = migrated
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take()
                {
                    script.session.install_migrated(boot.as_ref(), session);
                }
                switchable_abort.abort_migration(boot);
            }));
        }
    }

    pub(super) fn prepare_inner(
        self: &Arc<Self>,
        on_ready: Box<dyn FnOnce(Result<(), BootError>) + Send>,
    ) {
        let spec = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            match inner.state {
                ScriptState::Ready | ScriptState::Attached | ScriptState::Detached => {
                    drop(inner);
                    on_ready(Ok(()));
                    return;
                }
                ScriptState::Failed => {
                    let error = inner.last_error.clone().unwrap_or(BootError::Cancelled);
                    drop(inner);
                    on_ready(Err(error));
                    return;
                }
                ScriptState::Disposed => {
                    drop(inner);
                    on_ready(Err(BootError::Cancelled));
                    return;
                }
                ScriptState::Preparing => {
                    drop(inner);
                    on_ready(Err(BootError::Platform(
                        "script context is already preparing".to_owned(),
                    )));
                    return;
                }
                ScriptState::Created => {
                    inner.state = ScriptState::Preparing;
                    inner.spec.take()
                }
            }
        };

        let Some(spec) = spec else {
            on_ready(Err(BootError::Cancelled));
            return;
        };

        let notify = Arc::new(Mutex::new(Some(on_ready)));
        let notify_in_lane = Arc::clone(&notify);
        let script = Arc::clone(self);
        let posted = self.lane.post(Box::new(move || {
            let open_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let shaper = script.fonts.create_shaper();
                let open = SessionOpen {
                    shaper: Box::new(shaper),
                    log: crate::host::console_log(),
                };
                let io: Arc<dyn TaskRunner> =
                    Arc::new(WorkerTaskRunner::new(script.worker_pool.handle()));
                let weak_for_host_ev = Arc::downgrade(&script);
                let post_event = Arc::new(move |event: embedder::plugin::abi::HostEvent| {
                    let Some(target) = weak_for_host_ev.upgrade() else {
                        return false;
                    };
                    if target.script_scope.cancel_token().is_cancelled() {
                        return false;
                    }
                    target.deliver_io_event(IoEvent::Host(event));
                    true
                });

                #[cfg(target_os = "android")]
                let android = script
                    .initial_android
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();

                let (registry, script_plugins) = build_for_script(BuildScriptPlugins {
                    bundle: script.bundle,
                    runtime_scope: Arc::clone(&script.runtime_scope),
                    script_scope: Arc::clone(&script.script_scope),
                    initial_url: spec.initial_url.clone(),
                    runtime_handle: script.worker_pool.handle(),
                    io: Arc::clone(&io),
                    main: None,
                    post_event,
                    #[cfg(target_os = "android")]
                    android,
                })?;

                let weak_for_settle = Arc::downgrade(&script);
                let settle: Arc<dyn Fn(u64) -> Settle + Send + Sync> = Arc::new(move |token| {
                    let weak = Weak::clone(&weak_for_settle);
                    Settle::new(move |result| {
                        if let Some(target) = weak.upgrade()
                            && !target.script_scope.cancel_token().is_cancelled()
                        {
                            target.deliver_io_event(IoEvent::Plugin { token, result });
                        }
                    })
                });
                let weak_for_delivery = Arc::downgrade(&script);
                let post_delivery = Arc::new(move |delivery: Delivery| {
                    if let Some(target) = weak_for_delivery.upgrade()
                        && !target.script_scope.cancel_token().is_cancelled()
                    {
                        target.deliver_js_io(delivery);
                    }
                });

                let clock = Arc::clone(&script.lane);
                let decoder = Arc::clone(&spec.decoder);
                let script_execution = match script.execution_policy {
                    ScriptExecutionPolicy::MainInteractive => ScriptExecution::PlatformUi,
                    ScriptExecutionPolicy::BackgroundPool { .. } => ScriptExecution::DedicatedUi,
                };
                let config = ModuleConfig {
                    registry: Arc::new(registry),
                    exec: Arc::new(RtExec {
                        runtime: script.worker_pool.handle(),
                        io,
                        main: None,
                    }),
                    settle,
                    post_delivery: Some(post_delivery),
                    transport_clock: Some(Arc::new(move || {
                        crate::host::timing::ms_i64(clock.monotonic_ms())
                    })),
                    asset_reader: Some(Arc::new(move |relative, limit| {
                        decoder.read_packaged_asset(relative, limit)
                    })),
                    platform_view_capabilities: None,
                    script_execution,
                };
                let session = script
                    .loader
                    .open(&spec.program, open, config)
                    .map_err(BootError::Session)?;
                Ok((session, script_plugins))
            }))
            .unwrap_or(Err(BootError::Panicked));

            let final_result = {
                let mut inner = script
                    .inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if inner.state == ScriptState::Disposed {
                    Err(BootError::Cancelled)
                } else {
                    match open_result {
                        Ok((mut session, plugins)) => {
                            if let Some(url) = spec.initial_url.as_deref() {
                                session.set_launch_url(url);
                            }
                            let next_wake = session.next_wake_ms();
                            script.session.install(session);
                            inner.plugins = Some(plugins);
                            inner.state = ScriptState::Ready;
                            drop(inner);
                            script.refresh_wake_timer(next_wake);
                            Ok(())
                        }
                        Err(error) => {
                            inner.state = ScriptState::Failed;
                            inner.last_error = Some(error.clone());
                            Err(error)
                        }
                    }
                }
            };
            if let Some(callback) = notify_in_lane
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
            {
                callback(final_result);
            }
        }));

        if !posted {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            inner.state = ScriptState::Failed;
            inner.last_error = Some(BootError::Cancelled);
            drop(inner);
            if let Some(callback) = notify
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
            {
                callback(Err(BootError::Cancelled));
            }
        }
    }

    pub(super) fn run_gc_inner(self: &Arc<Self>) {
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let _ = script.session.with(|session| {
                let _ = session.run_js_gc();
            });
        }));
    }

    pub(super) fn run_idle_gc_inner(self: &Arc<Self>) {
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let _ = script.session.with(|session| {
                if session.idle_gc_needed() {
                    session.run_idle_gc();
                }
            });
        }));
    }

    pub(super) fn close_inner(&self) {
        let (plugins, wake_handle) = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.state == ScriptState::Disposed {
                return;
            }
            inner.state = ScriptState::Disposed;
            inner.attachment = None;
            inner.platform_runner = None;
            inner.spec = None;
            (
                inner.plugins.take(),
                inner.wake_timer.take().map(|(_, h)| h),
            )
        };
        if let Some(handle) = wake_handle {
            handle.cancel();
        }
        // Step 5: Cancel ScriptScope & RuntimeScope child token atomically.
        self.runtime_scope.cancel_script(self.id);
        self.script_scope.close();
        if let Some(plugins) = plugins {
            plugins.close();
        }
        // Step 6: Destroy Session + Tree on the owning script lane.
        if self.lane.runs_on_current_thread() {
            self.session.clear();
            return;
        }
        let session = Arc::clone(&self.session);
        let (tx, rx) = mpsc::sync_channel(1);
        if self.lane.post(Box::new(move || {
            session.clear();
            let _ = tx.send(());
        })) {
            let _ = rx.recv();
        }
    }
}

impl ScriptHandle for ScriptCore {
    fn id(&self) -> ScriptContextId {
        self.id
    }

    fn state(&self) -> ScriptState {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .state
    }

    fn attached_surface(&self) -> Option<(SurfaceId, AttachmentGeneration)> {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .attachment
            .as_ref()
            .map(|endpoint| (endpoint.surface_id, endpoint.generation))
    }

    fn is_running_on_platform_ui(&self) -> bool {
        self.migrated_to_platform.load(Ordering::Acquire)
    }

    fn prepare(&self, on_ready: Box<dyn FnOnce(Result<(), BootError>) + Send>) {
        if let Some(script) = self.self_arc() {
            script.prepare_inner(on_ready);
        } else {
            on_ready(Err(BootError::Cancelled));
        }
    }

    fn run_gc(&self) {
        if let Some(script) = self.self_arc() {
            script.run_gc_inner();
        }
    }

    fn close(&self) {
        self.close_inner();
    }

    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
        self
    }
}

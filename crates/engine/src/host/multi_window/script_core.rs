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
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use embedder::plugin::{PluginBundle, RuntimePluginScope, ScriptPluginScope};
use embedder::{
    AttachmentGeneration, BootError, FrameTime, Lifecycle, PlatformCommand, RuntimeId,
    ScriptContextId, ScriptExecutionPolicy, ScriptHandle, ScriptSpec, ScriptState, SessionError,
    SurfaceHandle, SurfaceId, SwitchableTaskRunner, TaskHandle, TaskRunner, WorkerPool,
};

#[cfg(any(debug_assertions, feature = "devtools-server"))]
mod devtools;
mod prepare;
mod support;

pub(super) use support::SurfaceSnapshot;

use self::support::{
    CloseReceipt, DEFAULT_CLOSE_ACK_TIMEOUT, DynamicMainRunner, MigratedSession, PendingHandoff,
    SessionGuard, SignalOnDrop, WeakSurfaceEndpoint,
};
use super::plugin_router::ScriptPlugins;
use super::runtime_core::RuntimeCore;
use super::shared_images::SharedImageService;
use super::shared_raster::SharedRasterEngine;
use super::shared_resources::{AcquiredLane, SharedFontRegistry};
use super::surface_core::{FrameTicket, SurfaceCore};
use crate::host::diagnostics::DiagnosticsStore;
use crate::host::diagnostics::telemetry::mono_ns;
use crate::host::input::{FrameInput, Input};
use crate::host::task_runner::ThreadBound;
use crate::scene::CompositorSnapshot;
use crate::session::{Delivery, ImageCacheScope, ImageErrorCode, IoEvent, ProgramLoader, Session};

struct ScriptInner {
    state: ScriptState,
    spec: Option<ScriptSpec>,
    attachment: Option<WeakSurfaceEndpoint>,
    platform_runner: Option<Arc<dyn TaskRunner>>,
    plugins: Option<ScriptPlugins>,
    input: Input,
    wake_timer: Option<(u64, TaskHandle)>,
    next_wake_ticket: u64,
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    overlay_owner: Option<u64>,
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    sampler_owner: Option<u64>,
    last_error: Option<BootError>,
}

/// Rust backend for one `ImpastoScriptContext`.
pub struct ScriptCore {
    id: ScriptContextId,
    runtime_id: RuntimeId,
    self_weak: Weak<Self>,
    runtime: Weak<RuntimeCore>,
    execution_policy: ScriptExecutionPolicy,
    fonts: Arc<SharedFontRegistry>,
    images: Arc<SharedImageService>,
    raster: Arc<SharedRasterEngine>,
    loader: Arc<dyn ProgramLoader>,
    bundle: Option<PluginBundle>,
    diagnostics: Option<Arc<DiagnosticsStore>>,
    runtime_scope: Arc<RuntimePluginScope>,
    script_scope: Arc<ScriptPluginScope>,
    worker_pool: WorkerPool,
    lane: Arc<dyn TaskRunner>,
    switchable: Option<Arc<SwitchableTaskRunner>>,
    boot_source: Arc<dyn TaskRunner>,
    main_runner: Arc<DynamicMainRunner>,
    close_receipt: Arc<CloseReceipt>,
    migrated_to_platform: AtomicBool,
    handoff_started: AtomicBool,
    disposed: AtomicBool,
    in_session: AtomicBool,
    pending_handoff: Mutex<Option<PendingHandoff>>,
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
        runtime_id: RuntimeId,
        runtime: Weak<RuntimeCore>,
        spec: ScriptSpec,
        execution_policy: ScriptExecutionPolicy,
        fonts: Arc<SharedFontRegistry>,
        images: Arc<SharedImageService>,
        raster: Arc<SharedRasterEngine>,
        loader: Arc<dyn ProgramLoader>,
        bundle: Option<PluginBundle>,
        diagnostics: Option<Arc<DiagnosticsStore>>,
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
            runtime_id,
            self_weak: Weak::clone(self_weak),
            runtime,
            execution_policy,
            fonts,
            images,
            raster,
            loader,
            bundle,
            diagnostics,
            runtime_scope,
            script_scope,
            worker_pool,
            lane: acquired.runner,
            switchable: acquired.switchable,
            boot_source: acquired.boot_source,
            main_runner: Arc::new(DynamicMainRunner::new()),
            close_receipt: Arc::new(CloseReceipt::new()),
            migrated_to_platform: AtomicBool::new(false),
            handoff_started: AtomicBool::new(false),
            disposed: AtomicBool::new(false),
            in_session: AtomicBool::new(false),
            pending_handoff: Mutex::new(None),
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
                #[cfg(any(debug_assertions, feature = "devtools-server"))]
                overlay_owner: None,
                #[cfg(any(debug_assertions, feature = "devtools-server"))]
                sampler_owner: None,
                last_error: None,
            }),
            #[cfg(target_os = "android")]
            initial_android: Mutex::new(initial_android),
            next_cache_clear_id: AtomicU64::new(1),
        })
    }

    pub fn runtime_id(&self) -> RuntimeId {
        self.runtime_id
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

    /// Validates and atomically reserves this script for attachment to `surface`
    /// at `generation` without firing side effects. Must be followed by
    /// [`Self::finish_attach`] once `surface` has committed the binding.
    pub(super) fn reserve_attach(
        &self,
        surface: &Arc<SurfaceCore>,
        generation: AttachmentGeneration,
        snapshot: &SurfaceSnapshot,
    ) -> Result<(), SessionError> {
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
        drop(inner);
        self.main_runner.set(snapshot.platform_runner.clone());
        Ok(())
    }

    pub(super) fn finish_attach(
        self: &Arc<Self>,
        surface_id: SurfaceId,
        generation: AttachmentGeneration,
        snapshot: SurfaceSnapshot,
    ) {
        {
            let inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(plugins) = inner.plugins.as_ref() {
                plugins.dispatch_lifecycle(snapshot.lifecycle);
                plugins.dispatch_window_focus(snapshot.focused);
            }
        }
        self.script_scope
            .attach(snapshot.window_anchor, snapshot.surface_endpoint);

        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            if !script.is_endpoint_current(surface_id, generation) {
                return;
            }
            let _guard = SessionGuard::try_enter(&script.in_session);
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
            self.main_runner.set(None);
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
        let _guard = SessionGuard::try_enter(&self.in_session);
        let mono_ms = crate::host::timing::ms_i64(self.lane.monotonic_ms());
        let (wants_frame, next_wake) = self
            .session
            .with(|session| {
                let _ = session.advance_script_deadline(mono_ms);
                (session.wants_frame(), session.next_wake_ms())
            })
            .unwrap_or((false, None));
        drop(_guard);
        self.refresh_wake_timer(next_wake);
        if wants_frame && let Some((_, generation, surface)) = self.current_endpoint() {
            surface.request_frame_from_script(generation);
        }
    }

    fn deliver_io_event(self: &Arc<Self>, event: IoEvent) {
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let _guard = SessionGuard::try_enter(&script.in_session);
            let (wants_frame, next_wake) = script
                .session
                .with(|session| {
                    session.io_event(event);
                    (session.wants_frame(), session.next_wake_ms())
                })
                .unwrap_or((false, None));
            drop(_guard);
            script.refresh_wake_timer(next_wake);
            if wants_frame && let Some((_, generation, surface)) = script.current_endpoint() {
                surface.request_frame_from_script(generation);
            }
        }));
    }

    fn deliver_js_io(self: &Arc<Self>, delivery: Delivery) {
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let _guard = SessionGuard::try_enter(&script.in_session);
            let (wants_frame, next_wake) = script
                .session
                .with(|session| {
                    session.io_delivery(delivery);
                    (session.wants_frame(), session.next_wake_ms())
                })
                .unwrap_or((false, None));
            drop(_guard);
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
            let _guard = SessionGuard::try_enter(&script.in_session);
            let wants_frame = script
                .session
                .with(|session| {
                    session.image_prefetch_done(source, status);
                    session.wants_frame()
                })
                .unwrap_or(false);
            drop(_guard);
            if wants_frame && let Some((_, generation, surface)) = script.current_endpoint() {
                surface.request_frame_from_script(generation);
            }
        }));
    }

    pub(super) fn notify_image_cache_cleared(self: &Arc<Self>, scope: ImageCacheScope) {
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let _guard = SessionGuard::try_enter(&script.in_session);
            let wants_frame = script
                .session
                .with(|session| {
                    session.image_cache_cleared(scope);
                    session.wants_frame()
                })
                .unwrap_or(false);
            drop(_guard);
            if wants_frame && let Some((_, generation, surface)) = script.current_endpoint() {
                surface.request_frame_from_script(generation);
            }
        }));
    }

    fn can_run_inline(&self) -> bool {
        self.migrated_to_platform.load(Ordering::Acquire)
            && !self.disposed.load(Ordering::Acquire)
            && !self.in_session.load(Ordering::Acquire)
            && self
                .switchable
                .as_ref()
                .is_some_and(|sw| sw.can_run_inline())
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
        let any_interactive = commands.iter().any(PlatformCommand::is_interactive_input);
        let entry_ns = any_interactive.then(mono_ns);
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
        if any_interactive
            && self.can_run_inline()
            && let Some(guard) = SessionGuard::try_enter(&self.in_session)
        {
            self.process_command_batch(surface_id, generation, commands, entry_ns);
            drop(guard);
            return;
        }
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let _guard = SessionGuard::try_enter(&script.in_session);
            script.process_command_batch(surface_id, generation, commands, entry_ns);
        }));
    }

    fn process_command_batch(
        self: &Arc<Self>,
        surface_id: SurfaceId,
        generation: AttachmentGeneration,
        commands: Vec<PlatformCommand>,
        entry_ns: Option<u64>,
    ) {
        if self.disposed.load(Ordering::Acquire)
            || !self.is_endpoint_current(surface_id, generation)
        {
            return;
        }
        let mut back_enabled_update = None;
        let mut unhandled_back = false;
        let mut cursor_update = None;
        let mut ime_update = None;
        let mut next_wake = None;
        let mut arm_frame = false;

        let wants_frame = self
            .session
            .with(|session| {
                for command in commands {
                    self.apply_platform_command(
                        session.as_mut(),
                        command,
                        entry_ns,
                        &mut unhandled_back,
                        &mut arm_frame,
                    );
                }
                back_enabled_update = session.take_back_enabled();
                cursor_update = session.take_cursor();
                ime_update = session.take_ime();
                next_wake = session.next_wake_ms();
                arm_frame || session.wants_frame()
            })
            .unwrap_or(false);

        self.refresh_wake_timer(next_wake);
        let Some(surface) = self.upgrade_endpoint(surface_id, generation) else {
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
    }

    fn apply_platform_command(
        &self,
        session: &mut dyn Session,
        command: PlatformCommand,
        entry_ns: Option<u64>,
        unhandled_back: &mut bool,
        arm_frame: &mut bool,
    ) {
        match command {
            PlatformCommand::Pointer(event) => {
                if self
                    .inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .input
                    .push_pointer_at(event, entry_ns)
                {
                    *arm_frame = true;
                }
            }
            PlatformCommand::PointerMoves { event, history } => {
                if self
                    .inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .input
                    .push_pointer_moves_at(event, history, entry_ns)
                {
                    *arm_frame = true;
                }
            }
            PlatformCommand::Input(event) => {
                if self
                    .inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .input
                    .push_input_at(event, entry_ns)
                {
                    *arm_frame = true;
                }
            }
            PlatformCommand::BackGesture(gesture) => {
                if !session.back_gesture(gesture) {
                    *unhandled_back = true;
                }
                self.inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .input
                    .note_direct_input(entry_ns);
                *arm_frame = true;
            }
            PlatformCommand::ImeDismissed => {
                if self
                    .inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .input
                    .dismiss_ime_at(entry_ns)
                {
                    *arm_frame = true;
                }
            }
            PlatformCommand::Metrics(metrics) => {
                session.metrics(&metrics);
                *arm_frame = true;
            }
            PlatformCommand::WindowDisplay(display) => {
                session.window_display(display);
                *arm_frame = true;
            }
            PlatformCommand::Settings(settings) => {
                session.settings(&settings);
                *arm_frame = true;
            }
            PlatformCommand::Lifecycle(state) => {
                self.apply_lifecycle_command(session, state, arm_frame);
            }
            PlatformCommand::WindowFocus(focused) => {
                session.window_focus(focused);
                if !focused {
                    *arm_frame = true;
                }
            }
            PlatformCommand::PointerExit(event) => {
                session.pointer_exit(event);
                self.inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .input
                    .note_direct_input(entry_ns);
                *arm_frame = true;
            }
            PlatformCommand::SemanticsEnabled(enabled) => {
                session.set_semantics_enabled(enabled);
                *arm_frame = true;
            }
            PlatformCommand::AutofillEnabled(enabled) => {
                session.set_autofill_enabled(enabled);
                *arm_frame = true;
            }
            PlatformCommand::SemanticsAction(action) => {
                session.semantics_action(action);
                self.inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .input
                    .note_direct_input(entry_ns);
                *arm_frame = true;
            }
            PlatformCommand::LaunchUrl(url) => session.set_launch_url(&url),
            PlatformCommand::WindowStateChanged(key) => {
                session.window_state_changed(key);
            }
            PlatformCommand::MemoryWarning => session.memory_pressure(),
            PlatformCommand::Invalidate => {
                *arm_frame = true;
            }
            #[cfg(debug_assertions)]
            PlatformCommand::Development { action, reply } => {
                let res = self.apply_development(session, action);
                let _ = reply.send(res);
                *arm_frame = true;
            }
            _ => {}
        }
    }

    fn apply_lifecycle_command(
        &self,
        session: &mut dyn Session,
        state: Lifecycle,
        arm_frame: &mut bool,
    ) {
        if matches!(state, Lifecycle::Hidden | Lifecycle::Paused) {
            let frozen = {
                let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
                if inner.input.pause() {
                    inner.input.take_frozen()
                } else {
                    None
                }
            };
            for ev in frozen.into_iter().flatten() {
                match ev {
                    FrameInput::Pointer(cancel) => session.pointer(cancel),
                    FrameInput::PointerMoves { event, history } => {
                        session.pointer_moves(event, history.as_slice());
                    }
                    FrameInput::Session(input) => session.input(input),
                    FrameInput::DismissIme => session.ime_dismissed(),
                }
            }
        } else if state == Lifecycle::Resumed
            || (state == Lifecycle::Inactive
                && self
                    .inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .input
                    .is_paused())
        {
            let _ = self
                .inner
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .input
                .resume();
            *arm_frame = true;
        }
        session.lifecycle(state);
    }

    pub(super) fn commit_compositor_state(
        self: &Arc<Self>,
        surface_id: SurfaceId,
        generation: AttachmentGeneration,
        snapshot: Arc<CompositorSnapshot>,
    ) {
        if self.disposed.load(Ordering::Acquire) {
            return;
        }
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            if script.disposed.load(Ordering::Acquire) {
                return;
            }
            // Allow committing even if the script just detached, unless it was reattached
            // to a newer surface/generation.
            let stale = {
                let inner = script
                    .inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                inner
                    .attachment
                    .as_ref()
                    .is_some_and(|ep| ep.surface_id != surface_id || ep.generation != generation)
            };
            if stale {
                return;
            }
            let _guard = SessionGuard::try_enter(&script.in_session);
            let _ = script.session.with(|session| {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    session.commit_compositor_state(&snapshot);
                }));
            });
        }));
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    pub(super) fn dispatch_devtools_query(
        self: &Arc<Self>,
        query: crate::host::command::DevtoolsQuery,
        reply: tokio::sync::oneshot::Sender<Result<Vec<u8>, String>>,
        console_eval: bool,
    ) -> bool {
        if self.disposed.load(Ordering::Acquire) {
            return false;
        }
        let script = Arc::clone(self);
        self.lane.post(Box::new(move || {
            if script.disposed.load(Ordering::Acquire) {
                let _ = reply.send(Err("session closed".to_owned()));
                return;
            }
            let _guard = SessionGuard::try_enter(&script.in_session);
            let mut should_arm = false;
            let outcome = script
                .session
                .with(|session| {
                    script.run_devtools_query(
                        session.as_mut(),
                        query,
                        console_eval,
                        &mut should_arm,
                    )
                })
                .unwrap_or_else(|| Err("session closed".to_owned()));
            drop(_guard);
            if should_arm && let Some((_, generation, surface)) = script.current_endpoint() {
                surface.request_frame_from_script(generation);
            }
            let _ = reply.send(outcome);
        }))
    }

    pub(super) fn tick_frame(
        self: &Arc<Self>,
        surface_id: SurfaceId,
        generation: AttachmentGeneration,
        time: FrameTime,
        ticket: FrameTicket,
    ) {
        if self.disposed.load(Ordering::Acquire)
            || !self.is_endpoint_current(surface_id, generation)
        {
            drop(ticket);
            return;
        }
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let ticket = ticket;
            if script.disposed.load(Ordering::Acquire)
                || !script.is_endpoint_current(surface_id, generation)
            {
                return;
            }
            let _guard = SessionGuard::try_enter(&script.in_session);
            let frame_in = script
                .inner
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .input
                .begin_frame();
            let result = script.session.with(|session| {
                session.prepare_frame_input(time);
                if let Some(metrics) = frame_in.metrics {
                    session.metrics(&metrics);
                }
                for ev in frame_in.events {
                    match ev {
                        FrameInput::Pointer(event) => session.pointer(event),
                        FrameInput::PointerMoves { event, history } => {
                            session.pointer_moves(event, history.as_slice());
                        }
                        FrameInput::Session(event) => session.input(event),
                        FrameInput::DismissIme => session.ime_dismissed(),
                    }
                }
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
                        let resolved = script
                            .images
                            .resolve_source_for_script(Some(script.id), &src);
                        script.images.enqueue_prefetch(resolved, bucket, dpr);
                    }
                    for src in cancels {
                        let resolved = script
                            .images
                            .resolve_source_for_script(Some(script.id), &src);
                        script.images.cancel_prefetch(&resolved);
                    }
                    for scope in cache_clears {
                        let id = script.next_cache_clear_id.fetch_add(1, Ordering::Relaxed);
                        script.images.clear_disk_cache(id, scope);
                    }
                    let has_tree = output.layers.is_some();
                    ticket.finish(&surface, script.id, output, back_enabled, cursor);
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
        if self.execution_policy != ScriptExecutionPolicy::MainInteractive
            || self.disposed.load(Ordering::Acquire)
        {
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

        // Hold `pending_handoff` across `begin_migration` + `extract` + install of
        // the `PendingHandoff` payload so `close_inner` can never observe a gap
        // where migration has paused the lane without a retrievable payload.
        let mut handoff_guard = self
            .pending_handoff
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if self.disposed.load(Ordering::Acquire) {
            drop(handoff_guard);
            let _ = self
                .session
                .with(|session| session.finish_platform_handoff());
            self.session.clear();
            self.close_receipt.signal();
            return;
        }
        switchable.begin_migration();
        let Some(mut extracted) = self.session.extract(self.boot_source.as_ref()) else {
            switchable.abort_migration(Arc::clone(&self.boot_source));
            drop(handoff_guard);
            self.handoff_started.store(false, Ordering::Release);
            return;
        };
        if self.disposed.load(Ordering::Acquire) {
            extracted.finish_platform_handoff();
            drop(extracted);
            switchable.abort_migration(Arc::clone(&self.boot_source));
            self.close_receipt.signal();
            return;
        }
        *handoff_guard = Some(PendingHandoff {
            session: Some(MigratedSession(extracted)),
            target_platform: Arc::clone(&platform),
        });
        drop(handoff_guard);

        let script = Arc::clone(self);
        let posted = platform.post(Box::new(move || {
            script.finish_pending_handoff();
        }));
        if !posted {
            let mut handoff_guard = self
                .pending_handoff
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(mut pending) = handoff_guard.take()
                && let Some(MigratedSession(mut session)) = pending.session.take()
            {
                session.finish_platform_handoff();
                if self.disposed.load(Ordering::Acquire) {
                    drop(session);
                    switchable.abort_migration(Arc::clone(&self.boot_source));
                    self.close_receipt.signal();
                } else {
                    self.session
                        .install_migrated(self.boot_source.as_ref(), session);
                    switchable.abort_migration(Arc::clone(&self.boot_source));
                    self.handoff_started.store(false, Ordering::Release);
                }
            }
        }
    }

    fn finish_pending_handoff(self: &Arc<Self>) {
        let Some(switchable) = self.switchable.as_ref() else {
            return;
        };
        let pending = self
            .pending_handoff
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        let Some(mut pending) = pending else {
            return;
        };
        let Some(MigratedSession(mut session)) = pending.session.take() else {
            return;
        };
        session.finish_platform_handoff();
        if self.disposed.load(Ordering::Acquire) {
            drop(session);
            switchable.abort_migration(pending.target_platform);
            self.close_receipt.signal();
            return;
        }
        self.session
            .install_migrated(pending.target_platform.as_ref(), session);
        self.migrated_to_platform.store(true, Ordering::Release);
        switchable.complete_migration(pending.target_platform);
    }

    pub(super) fn run_gc_inner(self: &Arc<Self>) {
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let _guard = SessionGuard::try_enter(&script.in_session);
            let _ = script.session.with(|session| {
                let _ = session.run_js_gc();
            });
        }));
    }

    pub(super) fn run_idle_gc_inner(self: &Arc<Self>) {
        let script = Arc::clone(self);
        let _ = self.lane.post(Box::new(move || {
            let _guard = SessionGuard::try_enter(&script.in_session);
            let _ = script.session.with(|session| {
                if session.idle_gc_needed() {
                    session.run_idle_gc();
                }
            });
        }));
    }

    pub(super) fn close_inner(&self, notify_runtime: bool) {
        self.close_inner_with_timeout(notify_runtime, DEFAULT_CLOSE_ACK_TIMEOUT);
    }

    pub(super) fn close_inner_with_timeout(&self, notify_runtime: bool, ack_timeout: Duration) {
        let (already_disposed, plugins, wake_handle, attached_endpoint) = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if inner.state == ScriptState::Disposed {
                (true, None, None, None)
            } else {
                inner.state = ScriptState::Disposed;
                self.disposed.store(true, Ordering::Release);
                let endpoint = inner.attachment.take();
                inner.platform_runner = None;
                inner.spec = None;
                (
                    false,
                    inner.plugins.take(),
                    inner.wake_timer.take().map(|(_, h)| h),
                    endpoint,
                )
            }
        };
        if already_disposed {
            // Never self-deadlock on the owning thread; complete session teardown inline if
            // we are already on it, otherwise wait boundedly for the in-flight close receipt.
            if self.lane.runs_on_current_thread() {
                self.session.clear();
                self.close_receipt.signal();
            } else {
                let _ = self.close_receipt.wait_timeout(ack_timeout);
            }
            return;
        }
        self.main_runner.set(None);
        if let Some(handle) = wake_handle {
            handle.cancel();
        }
        if let Some(endpoint) = attached_endpoint
            && let Some(surface) = endpoint.surface.upgrade()
        {
            surface.on_script_disposed(endpoint.generation, self.id);
        }
        // Step 5: Cancel ScriptScope & RuntimeScope child token atomically.
        self.runtime_scope.cancel_script(self.id);
        self.script_scope.close();
        if let Some(plugins) = plugins {
            plugins.close();
        }
        if notify_runtime {
            if let Some(runtime) = self.runtime.upgrade() {
                runtime.unregister_script(self.id);
            } else {
                self.images.unregister_script_decoder(self.id);
            }
        }
        // Step 6: Destroy Session + Tree on the owning thread and await the completion
        // receipt on off-thread callers (bounded so stalled/rejected queues exit safely).
        let pending = self
            .pending_handoff
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(pending) = pending {
            self.teardown_pending_handoff(pending, ack_timeout);
            return;
        }
        if self.lane.runs_on_current_thread() {
            self.session.clear();
            self.close_receipt.signal();
            return;
        }
        let session = Arc::clone(&self.session);
        let receipt = Arc::clone(&self.close_receipt);
        let migrated = self.migrated_to_platform.load(Ordering::Acquire);
        if self.lane.post(Box::new(move || {
            let _done = SignalOnDrop(receipt);
            session.clear();
        })) {
            if !self.close_receipt.wait_timeout(ack_timeout) {
                tracing::warn!(
                    target: "impasto::script",
                    script = self.id.0,
                    migrated,
                    "script close ack timed out waiting for owning thread; continuing teardown"
                );
            }
        } else {
            tracing::warn!(
                target: "impasto::script",
                script = self.id.0,
                migrated,
                "script close rejected by owning thread queue"
            );
            self.close_receipt.signal();
        }
    }

    fn teardown_pending_handoff(&self, mut pending: PendingHandoff, ack_timeout: Duration) {
        let Some(MigratedSession(mut session)) = pending.session.take() else {
            self.close_receipt.signal();
            return;
        };
        if pending.target_platform.runs_on_current_thread() {
            if let Some(switchable) = self.switchable.as_ref() {
                switchable.abort_migration(Arc::clone(&pending.target_platform));
            }
            session.finish_platform_handoff();
            drop(session);
            self.close_receipt.signal();
            return;
        }
        if self.boot_source.runs_on_current_thread() {
            if let Some(switchable) = self.switchable.as_ref() {
                switchable.abort_migration(Arc::clone(&self.boot_source));
            }
            session.finish_platform_handoff();
            drop(session);
            self.close_receipt.signal();
            return;
        }
        if let Some(switchable) = self.switchable.as_ref() {
            switchable.abort_migration(Arc::clone(&self.boot_source));
        }
        let payload = Arc::new(Mutex::new(Some(MigratedSession(session))));
        let payload_boot = Arc::clone(&payload);
        let receipt_boot = Arc::clone(&self.close_receipt);
        if self.boot_source.post(Box::new(move || {
            let _done = SignalOnDrop(receipt_boot);
            if let Some(MigratedSession(mut session)) = payload_boot
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
            {
                session.finish_platform_handoff();
                drop(session);
            }
        })) {
            if !self.close_receipt.wait_timeout(ack_timeout) {
                tracing::warn!(
                    target: "impasto::script",
                    script = self.id.0,
                    "script pending-handoff close ack timed out on boot lane"
                );
            }
            return;
        }
        let receipt_platform = Arc::clone(&self.close_receipt);
        if pending.target_platform.post(Box::new(move || {
            let _done = SignalOnDrop(receipt_platform);
            if let Some(MigratedSession(mut session)) = payload
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
            {
                session.finish_platform_handoff();
                drop(session);
            }
        })) {
            if !self.close_receipt.wait_timeout(ack_timeout) {
                tracing::warn!(
                    target: "impasto::script",
                    script = self.id.0,
                    "script pending-handoff close ack timed out on platform lane"
                );
            }
        } else {
            tracing::warn!(
                target: "impasto::script",
                script = self.id.0,
                "script pending-handoff close rejected by both boot and platform lanes"
            );
            self.close_receipt.signal();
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
        self.close_inner(true);
    }

    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
        self
    }
}

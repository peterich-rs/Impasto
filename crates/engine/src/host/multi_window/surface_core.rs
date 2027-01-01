//! Embeddable visual surface (`ImpastoSurface`) strongly owned by one [`WindowCore`].

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use embedder::plugin::{ExternalTextureRegistry, SurfacePluginEndpoint};
use embedder::types::semantics_project::Projection;
use embedder::types::{PixelSize, PlatformSettings, Rect, WindowDisplay};
use embedder::{
    AttachScriptOptions, AttachmentGeneration, DropWait, EvictReport, FrameRateHint, FrameToken,
    Lifecycle, Metrics, PlatformCommand, Poster, Presented, Restoration, RuntimeId,
    ScriptContextId, ScriptHandle, Services, SessionError, SharedStateGroup, StateEndpointId,
    SurfaceId, SurfaceSpec, SurfaceTarget, SurfaceVsync, TaskHandle, Vsync, WindowId,
};

mod handle;
mod services_bridge;
mod setup;

use self::services_bridge::{FrameSideEffects, ProjectedFrameOverlays};
use self::setup::AttachCandidate;
use super::compositor::SurfaceCompositorState;
use super::script_core::ScriptCore;
use super::shared_raster::{
    CompositorFrameOutcome, NativeSurfaceOpenOutcome, SharedRasterEngine, SurfaceDropAcks,
};
use super::window_core::WindowCore;
use crate::host::diagnostics::DiagnosticsStore;
use crate::host::present::{AfterPresent, after_present, present_retry_delay_ms};
use crate::host::scheduler::FrameScheduler;
use crate::host::surface::{Changed, OpenRetry, PendingMetrics};
use crate::scene::{CompositorSnapshot, LayerTree, PlatformViewPlacement};
use crate::session::{FrameOutput, FrameRatePolicy};

/// One-shot RAII settlement voucher for a frame accepted by [`SurfaceCore`].
///
/// Guarantees that every accepted vsync frame is settled at most once and never
/// orphans `FrameScheduler::in_flight` on detach, rebind, lane shutdown, or
/// early return, while preventing a stale generation from settling a newer frame.
pub(super) struct FrameTicket {
    surface: Weak<SurfaceCore>,
    generation: AttachmentGeneration,
    seq: u64,
    settled: bool,
}

impl FrameTicket {
    fn new(surface: Weak<SurfaceCore>, generation: AttachmentGeneration, seq: u64) -> Self {
        Self {
            surface,
            generation,
            seq,
            settled: false,
        }
    }

    pub(super) fn finish(
        mut self,
        surface: &SurfaceCore,
        script_id: ScriptContextId,
        output: FrameOutput,
        back_enabled: Option<bool>,
        cursor: Option<crate::style::Cursor>,
    ) {
        self.settled = true;
        surface.on_script_frame(
            self.generation,
            self.seq,
            script_id,
            output,
            back_enabled,
            cursor,
        );
    }
}

impl Drop for FrameTicket {
    fn drop(&mut self) {
        if !self.settled
            && let Some(surface) = self.surface.upgrade()
        {
            surface.abort_script_frame(self.generation, self.seq);
        }
    }
}

struct SurfaceStateInner {
    bounds_in_window: Rect,
    pixels: PixelSize,
    metrics: Metrics,
    lifecycle: Lifecycle,
    focused: bool,
    settings: PlatformSettings,
    display: WindowDisplay,
    attached_script: Option<(AttachmentGeneration, Arc<ScriptCore>)>,
    latest_tree: Option<Arc<LayerTree>>,
    semantics: Option<Projection>,
    last_platform_views: Option<Arc<[PlatformViewPlacement]>>,
    snapshot_retained: bool,
    in_flight_present: Option<(AttachmentGeneration, u64)>,
    next_present_seq: u64,
    present_failures: u32,
    present_retry_timer: Option<TaskHandle>,
    open_retry_timer: Option<TaskHandle>,
    pending_open_retry: bool,
    last_open_error: Option<crate::raster::Status>,
    gpu_dead: bool,
    scheduler: FrameScheduler,
    in_flight_frame: Option<(AttachmentGeneration, u64)>,
    next_frame_seq: u64,
    compositor_generation: Option<u64>,
    last_vsync_ms: f64,
    frame_rate_policy: FrameRatePolicy,
    active_native_surface: Option<SurfaceId>,
    surface_open: bool,
    closed: bool,
}

impl SurfaceStateInner {
    fn is_paused(&self) -> bool {
        matches!(
            self.lifecycle,
            Lifecycle::Hidden | Lifecycle::Paused | Lifecycle::Detached
        )
    }

    fn can_schedule_frame(&self) -> bool {
        !self.closed
            && !self.gpu_dead
            && self.surface_open
            && !self.is_paused()
            && self.attached_script.is_some()
            && self.compositor_generation.is_none()
    }

    fn cancel_armed_and_in_flight(&mut self) -> (Option<FrameToken>, Option<TaskHandle>) {
        let armed = self.scheduler.cancel();
        if self.in_flight_frame.take().is_some() {
            let _ = self.scheduler.finish(false);
        }
        let timer = self.present_retry_timer.take();
        (armed, timer)
    }

    fn cancel_all_scheduling(
        &mut self,
    ) -> (Option<FrameToken>, Option<TaskHandle>, Option<TaskHandle>) {
        let (armed, present_timer) = self.cancel_armed_and_in_flight();
        let open_timer = self.open_retry_timer.take();
        (armed, present_timer, open_timer)
    }

    fn clear_attached_presentation_state(&mut self, clear_tree: bool) {
        self.semantics = None;
        self.last_platform_views = None;
        self.in_flight_present = None;
        if clear_tree {
            self.latest_tree = None;
        }
    }
}

fn tree_has_compositor_tracks(tree: &LayerTree) -> bool {
    !tree.tracks.is_empty() || !tree.programs.is_empty() || !tree.scroll_programs.is_empty()
}

/// Rust backend for one `ImpastoSurface`.
pub(crate) struct SurfaceCore {
    id: SurfaceId,
    runtime_id: RuntimeId,
    self_weak: Weak<Self>,
    window_id: WindowId,
    window: Weak<WindowCore>,
    raster: Arc<SharedRasterEngine>,
    vsync: Arc<SurfaceVsync>,
    compositor_enabled: bool,
    compositor: Arc<SurfaceCompositorState>,
    diagnostics: Option<Arc<DiagnosticsStore>>,
    generation: AtomicU64,
    retired_surface_gate: Arc<AtomicU64>,
    acks: Arc<SurfaceDropAcks>,
    restoration: Arc<Mutex<Restoration>>,
    shared_state: Option<SharedStateGroup>,
    state_endpoint_id: Mutex<Option<StateEndpointId>>,
    _state_poster: Mutex<Option<Arc<Poster>>>,
    textures: ExternalTextureRegistry,
    plugin_endpoint: Mutex<Option<Arc<SurfacePluginEndpoint>>>,
    services: Mutex<Box<dyn Services>>,
    attach_op: Mutex<()>,
    inner: Mutex<SurfaceStateInner>,
}

impl SurfaceCore {
    #[expect(
        clippy::too_many_arguments,
        reason = "internal constructor passing window snapshot and shared engine handles"
    )]
    pub(super) fn new(
        window: &Arc<WindowCore>,
        raster: Arc<SharedRasterEngine>,
        vsync: Arc<SurfaceVsync>,
        spec: SurfaceSpec,
        initial_metrics: Metrics,
        initial_lifecycle: Lifecycle,
        initial_focus: bool,
        initial_settings: PlatformSettings,
        initial_display: WindowDisplay,
        compositor_enabled: bool,
        diagnostics: Option<Arc<DiagnosticsStore>>,
    ) -> Arc<Self> {
        let surface = Self::new_unbound(
            window,
            raster,
            Arc::clone(&vsync),
            spec,
            initial_metrics,
            initial_lifecycle,
            initial_focus,
            initial_settings,
            initial_display,
            compositor_enabled,
            diagnostics,
            FrameScheduler::new(),
        );
        let weak = Arc::downgrade(&surface);
        vsync.bind(Arc::new(move |token, time| {
            if let Some(surface) = weak.upgrade() {
                if SurfaceCompositorState::is_raster_token(token) {
                    surface.on_compositor_vsync_tick(token, time);
                } else {
                    surface.on_vsync_tick(token, time);
                }
            }
        }));
        surface
    }

    fn lock_inner(&self) -> MutexGuard<'_, SurfaceStateInner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn lock_attach_op(&self) -> MutexGuard<'_, ()> {
        self.attach_op
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn cancel_scheduling_handles(
        &self,
        token: Option<FrameToken>,
        present_timer: Option<TaskHandle>,
        open_timer: Option<TaskHandle>,
    ) {
        if let Some(timer) = present_timer {
            timer.cancel();
        }
        if let Some(timer) = open_timer {
            timer.cancel();
        }
        if let Some(token) = token {
            self.vsync.cancel_if_token(token);
        }
    }

    fn apply_power_source(&self, source: embedder::PowerSource) {
        let policy = match source {
            embedder::PowerSource::Battery => FrameRatePolicy::Adaptive,
            embedder::PowerSource::External => FrameRatePolicy::High,
        };
        self.lock_inner().frame_rate_policy = policy;
        self.compositor.set_policy(policy);
    }

    pub(super) fn id(&self) -> SurfaceId {
        self.id
    }

    #[cfg(test)]
    pub(super) fn compositor_running(&self) -> bool {
        self.compositor.running() || self.lock_inner().compositor_generation.is_some()
    }

    fn admits_native_surface(&self, id: SurfaceId) -> bool {
        id.0 > self.retired_surface_gate.load(Ordering::Acquire)
    }

    pub(super) fn current_generation(&self) -> AttachmentGeneration {
        AttachmentGeneration(self.generation.load(Ordering::Acquire))
    }

    fn bump_generation(&self) -> AttachmentGeneration {
        let next = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        AttachmentGeneration(next)
    }

    /// Stops Raster `CompositorMode` first, cancels its vsync token, clears the
    /// raster installed scene if motion tracks were active, and commits the latest
    /// compositor snapshot back to the attached script.
    fn stop_compositor(&self, announced: Option<Arc<CompositorSnapshot>>) -> bool {
        let (comp_gen, attached) = {
            let mut inner = self.lock_inner();
            let Some(comp_gen) = inner.compositor_generation.take() else {
                return false;
            };
            (comp_gen, inner.attached_script.clone())
        };
        let stopped = self
            .compositor
            .cancel_and_take(self.vsync.as_ref(), comp_gen);
        let (attach_gen, snapshot) = if let Some(stopped) = stopped {
            if stopped.has_motion_tracks {
                self.raster.clear_installed_scene(self.id);
            }
            if let Some(last_vsync) = stopped.last_vsync {
                self.lock_inner().last_vsync_ms = last_vsync.target_ms;
            }
            (
                Some(stopped.attach_generation),
                stopped.latest.or(announced),
            )
        } else {
            (None, announced)
        };
        if let Some(snapshot) = snapshot
            && let Some((att_gen, script)) = attached
            && attach_gen.is_none_or(|expected| expected == att_gen)
        {
            script.commit_compositor_state(self.id, att_gen, snapshot);
        }
        true
    }

    fn on_compositor_vsync_tick(&self, token: FrameToken, time: embedder::FrameTime) {
        if !self.compositor.expects(token) {
            return;
        }
        let weak = Weak::clone(&self.self_weak);
        let vsync: Arc<dyn Vsync> = Arc::clone(&self.vsync) as Arc<dyn Vsync>;
        let posted =
            self.raster
                .run_compositor_frame(self.id, token, time, vsync, move |outcome| {
                    if let Some(surface) = weak.upgrade() {
                        surface.on_compositor_frame_outcome(outcome);
                    }
                });
        if !posted && self.compositor.cancel_callback(token) {
            let _ = self.stop_compositor(None);
        }
    }

    fn on_compositor_frame_outcome(&self, outcome: CompositorFrameOutcome) {
        match outcome {
            CompositorFrameOutcome::Ignored | CompositorFrameOutcome::Continued => {}
            CompositorFrameOutcome::Handoff {
                generation,
                attach_generation,
                snapshot,
            } => {
                let matches_active = {
                    let inner = self.lock_inner();
                    !inner.closed
                        && inner.compositor_generation == Some(generation)
                        && self.current_generation() == attach_generation
                };
                if !matches_active {
                    return;
                }
                let _ = self.stop_compositor(snapshot);
                self.arm_vsync(FrameRateHint::Display);
            }
            CompositorFrameOutcome::Stop {
                attach_generation,
                fatal,
            } => {
                if self.current_generation() != attach_generation {
                    return;
                }
                let _ = self.stop_compositor(None);
                let (cancel_token, old_present_timer, old_open_timer) = {
                    let mut inner = self.lock_inner();
                    if inner.closed {
                        return;
                    }
                    if fatal {
                        inner.gpu_dead = true;
                    }
                    inner.cancel_all_scheduling()
                };
                self.cancel_scheduling_handles(cancel_token, old_present_timer, old_open_timer);
                self.lock_services().request_exit();
            }
        }
    }

    fn cancel_all_scheduling(&self) {
        let (token, present_timer, open_timer) = self.lock_inner().cancel_all_scheduling();
        self.cancel_scheduling_handles(token, present_timer, open_timer);
    }

    fn arm_vsync(&self, hint: FrameRateHint) {
        let token = {
            let mut inner = self.lock_inner();
            if !inner.can_schedule_frame() {
                return;
            }
            inner.scheduler.request()
        };
        if let Some(token) = token {
            self.vsync.request_frame_with_rate(token, hint);
        }
    }

    fn on_vsync_tick(&self, token: FrameToken, time: embedder::FrameTime) {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        if let Some(hub) = self.diagnostics.as_ref() {
            hub.note_actual_refresh_rate(embedder::snapped_refresh_rate(time.interval_ms));
        }
        let target = {
            let mut inner = self.lock_inner();
            if inner.closed || !inner.scheduler.accept(token) {
                return;
            }
            inner.last_vsync_ms = time.target_ms;
            if !inner.can_schedule_frame() {
                let _ = inner.scheduler.cancel();
                let _ = inner.scheduler.finish(false);
                return;
            }
            if inner.in_flight_present.is_some() {
                // Backpressure: wait for the current raster present to complete before ticking next frame.
                let next = inner.scheduler.finish(true);
                drop(inner);
                if let Some(next_token) = next {
                    self.vsync
                        .request_frame_with_rate(next_token, FrameRateHint::Display);
                }
                return;
            }
            if let Some((generation, script)) = inner
                .attached_script
                .as_ref()
                .map(|(generation, script)| (*generation, Arc::clone(script)))
            {
                inner.next_frame_seq = inner.next_frame_seq.wrapping_add(1);
                let seq = inner.next_frame_seq;
                inner.in_flight_frame = Some((generation, seq));
                let ticket = FrameTicket::new(Weak::clone(&self.self_weak), generation, seq);
                Some((generation, script, ticket))
            } else {
                let _ = inner.scheduler.cancel();
                let _ = inner.scheduler.finish(false);
                None
            }
        };
        if let Some((generation, script, ticket)) = target {
            script.tick_frame(self.id, generation, time, ticket);
        }
    }

    fn abort_script_frame(&self, generation: AttachmentGeneration, seq: u64) {
        let next_token = {
            let mut inner = self.lock_inner();
            if inner.in_flight_frame != Some((generation, seq)) {
                return;
            }
            inner.in_flight_frame = None;
            if !inner.can_schedule_frame() {
                let _ = inner.scheduler.cancel();
                let _ = inner.scheduler.finish(false);
                None
            } else {
                inner.scheduler.finish(false)
            }
        };
        if let Some(token) = next_token {
            self.vsync
                .request_frame_with_rate(token, FrameRateHint::Display);
        }
    }

    fn on_present_complete(
        &self,
        generation: AttachmentGeneration,
        present_seq: u64,
        result: Result<Presented, crate::raster::Status>,
        again: bool,
        compositor_candidate: Option<(Arc<LayerTree>, Arc<[PlatformViewPlacement]>)>,
    ) {
        let after = after_present(result, again);
        let (
            rearm_now,
            retry_delay_ms,
            cancel_token,
            old_present_timer,
            old_open_timer,
            request_exit,
        ) = {
            let mut inner = self.lock_inner();
            if inner.closed {
                return;
            }
            // Generation check MUST run before mutating `in_flight_present` or acting on
            // `Stop`/`Fatal`/`Retry`/`Shown` so a stale callback cannot clobber a new binding.
            let same_gen =
                self.current_generation() == generation && inner.attached_script.is_some();
            if !same_gen {
                return;
            }
            if inner.in_flight_present == Some((generation, present_seq)) {
                inner.in_flight_present = None;
            }
            let can_schedule = inner.can_schedule_frame();
            match after {
                AfterPresent::Shown { again } => {
                    inner.present_failures = 0;
                    let old_timer = inner.present_retry_timer.take();
                    let activated_compositor = if again
                        && can_schedule
                        && self.compositor_enabled
                        && inner.in_flight_frame.is_none()
                        && inner.in_flight_present.is_none()
                        && let Some((tree, views)) = compositor_candidate
                        && inner
                            .latest_tree
                            .as_ref()
                            .is_some_and(|latest| Arc::ptr_eq(latest, &tree))
                    {
                        let cancel_ui = inner.scheduler.cancel();
                        let raster_token = self.compositor.activate(
                            self.vsync.as_ref(),
                            cancel_ui,
                            generation,
                            tree,
                            views,
                            inner.frame_rate_policy,
                            inner.last_vsync_ms,
                        );
                        inner.compositor_generation = Some(raster_token.0);
                        true
                    } else {
                        false
                    };
                    (
                        again && can_schedule && !activated_compositor,
                        None,
                        None,
                        old_timer,
                        None,
                        false,
                    )
                }
                AfterPresent::Retry => {
                    inner.present_failures = inner.present_failures.saturating_add(1);
                    let delay_ms = present_retry_delay_ms(inner.present_failures);
                    let old_timer = inner.present_retry_timer.take();
                    if can_schedule {
                        match delay_ms {
                            None => (true, None, None, old_timer, None, false),
                            Some(ms) => {
                                tracing::warn!(
                                    target: "impasto::render::surface",
                                    surface = self.id.0,
                                    failures = inner.present_failures,
                                    delay_ms = ms,
                                    "multi-window present retry entering backoff"
                                );
                                (false, Some(ms), None, old_timer, None, false)
                            }
                        }
                    } else {
                        (false, None, None, old_timer, None, false)
                    }
                }
                AfterPresent::Rejected => {
                    inner.present_failures = 0;
                    let old_timer = inner.present_retry_timer.take();
                    (false, None, None, old_timer, None, false)
                }
                AfterPresent::Stop => {
                    inner.present_failures = 0;
                    let (token, old_timer, open_timer) = inner.cancel_all_scheduling();
                    (false, None, token, old_timer, open_timer, true)
                }
                AfterPresent::Fatal => {
                    inner.present_failures = 0;
                    inner.gpu_dead = true;
                    tracing::error!(
                        target: "impasto::render::surface",
                        surface = self.id.0,
                        "fatal raster device error on surface; stopping presentation"
                    );
                    let (token, old_timer, open_timer) = inner.cancel_all_scheduling();
                    (false, None, token, old_timer, open_timer, true)
                }
            }
        };
        self.cancel_scheduling_handles(cancel_token, old_present_timer, old_open_timer);
        if request_exit {
            self.lock_services().request_exit();
            return;
        }
        if rearm_now {
            self.arm_vsync(FrameRateHint::Display);
        } else if let Some(ms) = retry_delay_ms {
            self.schedule_present_retry(generation, ms);
        }
    }

    fn schedule_present_retry(&self, generation: AttachmentGeneration, delay_ms: i64) {
        let weak = Weak::clone(&self.self_weak);
        let handle = self.raster.schedule_after(
            Duration::from_millis(u64::try_from(delay_ms).unwrap_or(16)),
            move || {
                if let Some(surface) = weak.upgrade() {
                    surface.on_present_retry_timer(generation);
                }
            },
        );
        let mut inner = self.lock_inner();
        if self.current_generation() == generation && inner.can_schedule_frame() {
            if let Some(prev) = inner.present_retry_timer.replace(handle) {
                prev.cancel();
            }
        } else {
            drop(inner);
            handle.cancel();
        }
    }

    fn on_present_retry_timer(&self, generation: AttachmentGeneration) {
        let should_arm = {
            let mut inner = self.lock_inner();
            inner.present_retry_timer = None;
            self.current_generation() == generation && inner.can_schedule_frame()
        };
        if should_arm {
            self.arm_vsync(FrameRateHint::Display);
        }
    }

    fn trigger_pending_open_retry(&self, generation: AttachmentGeneration, rearm_gave_up: bool) {
        let should_post = {
            let inner = self.lock_inner();
            !inner.closed
                && !inner.gpu_dead
                && !inner.surface_open
                && !inner.is_paused()
                && inner.pending_open_retry
        };
        if !should_post {
            return;
        }
        let weak = Weak::clone(&self.self_weak);
        self.raster.retry_pending_native_surface(
            self.id,
            rearm_gave_up,
            Arc::clone(&self.acks),
            move |outcome| {
                if let Some(surface) = weak.upgrade() {
                    surface.on_native_surface_open_result(generation, outcome);
                }
            },
        );
    }

    fn on_open_retry_timer(&self, generation: AttachmentGeneration, native_id: SurfaceId) {
        let should_retry = {
            let mut inner = self.lock_inner();
            inner.open_retry_timer = None;
            !inner.closed
                && !inner.gpu_dead
                && !inner.surface_open
                && !inner.is_paused()
                && inner.pending_open_retry
                && self.admits_native_surface(native_id)
        };
        if should_retry {
            self.trigger_pending_open_retry(generation, false);
        }
    }

    fn on_native_surface_open_result(
        &self,
        generation: AttachmentGeneration,
        outcome: NativeSurfaceOpenOutcome,
    ) {
        match outcome {
            NativeSurfaceOpenOutcome::Stale => {}
            NativeSurfaceOpenOutcome::Opened { id, .. } => self.handle_native_surface_opened(id),
            NativeSurfaceOpenOutcome::Retry {
                id,
                attempts,
                retry,
            } => self.handle_native_surface_open_retry(generation, id, attempts, retry),
            NativeSurfaceOpenOutcome::Failed { id, status } => {
                self.handle_native_surface_open_failed(generation, id, status);
            }
        }
    }

    fn handle_native_surface_opened(&self, id: SurfaceId) {
        let (accepted, old_present_timer, old_open_timer, should_arm) = {
            let mut inner = self.lock_inner();
            if inner.closed
                || !self.admits_native_surface(id)
                || inner
                    .active_native_surface
                    .is_some_and(|active| active.0 > id.0)
            {
                (false, None, None, false)
            } else {
                inner.active_native_surface = Some(id);
                inner.surface_open = true;
                inner.pending_open_retry = false;
                inner.last_open_error = None;
                inner.present_failures = 0;
                let old_present_timer = inner.present_retry_timer.take();
                let old_open_timer = inner.open_retry_timer.take();
                let should_arm = inner.can_schedule_frame();
                (true, old_present_timer, old_open_timer, should_arm)
            }
        };
        self.cancel_scheduling_handles(None, old_present_timer, old_open_timer);
        if !accepted {
            return;
        }
        self.lock_services().surface_attached(id);
        if should_arm {
            self.arm_vsync(FrameRateHint::Display);
        }
    }

    fn handle_native_surface_open_retry(
        &self,
        generation: AttachmentGeneration,
        id: SurfaceId,
        attempts: u32,
        retry: OpenRetry,
    ) {
        let (should_schedule, old_open_timer) = {
            let mut inner = self.lock_inner();
            if inner.closed
                || inner.gpu_dead
                || !self.admits_native_surface(id)
                || inner
                    .active_native_surface
                    .is_some_and(|active| active.0 >= id.0)
            {
                (false, None)
            } else {
                inner.pending_open_retry = true;
                inner.last_open_error = Some(crate::raster::Status::NotReady);
                let old_open_timer = inner.open_retry_timer.take();
                let should_schedule = matches!(retry, OpenRetry::Again) && !inner.is_paused();
                (should_schedule, old_open_timer)
            }
        };
        self.cancel_scheduling_handles(None, None, old_open_timer);
        if should_schedule {
            tracing::warn!(
                target: "impasto::render::surface",
                surface = self.id.0,
                native = id.0,
                attempts,
                "native surface open not ready; scheduling retry"
            );
            let weak = Weak::clone(&self.self_weak);
            let handle = self
                .raster
                .schedule_after(Duration::from_millis(16), move || {
                    if let Some(surface) = weak.upgrade() {
                        surface.on_open_retry_timer(generation, id);
                    }
                });
            let mut inner = self.lock_inner();
            if !inner.closed
                && !inner.gpu_dead
                && !inner.surface_open
                && !inner.is_paused()
                && inner.pending_open_retry
                && self.admits_native_surface(id)
            {
                if let Some(prev) = inner.open_retry_timer.replace(handle) {
                    prev.cancel();
                }
            } else {
                drop(inner);
                handle.cancel();
            }
        } else if matches!(retry, OpenRetry::GaveUp) {
            tracing::error!(
                target: "impasto::render::surface",
                surface = self.id.0,
                native = id.0,
                attempts,
                "native surface open failed; stopping retry until resume or resize"
            );
        }
    }

    fn handle_native_surface_open_failed(
        &self,
        generation: AttachmentGeneration,
        id: SurfaceId,
        status: crate::raster::Status,
    ) {
        let (cancel_token, old_present_timer, old_open_timer, request_exit) = {
            let mut inner = self.lock_inner();
            if inner.closed
                || !self.admits_native_surface(id)
                || inner
                    .active_native_surface
                    .is_some_and(|active| active.0 > id.0)
            {
                return;
            }
            inner.last_open_error = Some(status);
            inner.pending_open_retry = false;
            let same_gen = self.current_generation() == generation;
            if same_gen
                && matches!(
                    status,
                    crate::raster::Status::DeviceLost | crate::raster::Status::NoDevice(_)
                )
            {
                inner.gpu_dead = true;
                let (token, present_timer, open_timer) = inner.cancel_all_scheduling();
                (token, present_timer, open_timer, true)
            } else {
                let open_timer = inner.open_retry_timer.take();
                (None, None, open_timer, false)
            }
        };
        self.cancel_scheduling_handles(cancel_token, old_present_timer, old_open_timer);
        tracing::error!(
            target: "impasto::render::surface",
            surface = self.id.0,
            native = id.0,
            %status,
            "native surface open failed"
        );
        if request_exit {
            self.lock_services().request_exit();
        }
    }

    fn on_native_surface_changed(
        &self,
        generation: AttachmentGeneration,
        native_id: SurfaceId,
        changed: Changed,
        pending: PendingMetrics,
    ) {
        match (changed, pending) {
            (Changed::Staged { resized: true }, _) => {
                let should_arm = {
                    let inner = self.lock_inner();
                    inner.active_native_surface == Some(native_id) && inner.can_schedule_frame()
                };
                if should_arm {
                    self.arm_vsync(FrameRateHint::Display);
                }
            }
            (_, PendingMetrics::Rearm) => {
                let should_retry = {
                    let mut inner = self.lock_inner();
                    if !inner.closed
                        && !inner.gpu_dead
                        && !inner.surface_open
                        && self.admits_native_surface(native_id)
                    {
                        inner.pending_open_retry = true;
                        !inner.is_paused()
                    } else {
                        false
                    }
                };
                if should_retry {
                    self.trigger_pending_open_retry(generation, false);
                }
            }
            _ => {}
        }
    }

    fn on_native_surface_retired(&self, native_id: SurfaceId, dropped: bool) {
        if self.lock_inner().active_native_surface == Some(native_id) {
            let _ = self.stop_compositor(None);
        }
        let (token, present_timer, open_timer) = {
            let mut inner = self.lock_inner();
            if inner.active_native_surface == Some(native_id) {
                inner.active_native_surface = None;
                inner.surface_open = false;
                inner.in_flight_present = None;
                inner.cancel_all_scheduling()
            } else {
                (None, None, None)
            }
        };
        self.cancel_scheduling_handles(token, present_timer, open_timer);
        if dropped {
            tracing::info!(
                target: "impasto::render::surface",
                surface = self.id.0,
                native = native_id.0,
                "native surface retired"
            );
        }
    }

    pub(super) fn on_script_disposed(
        &self,
        generation: AttachmentGeneration,
        script_id: ScriptContextId,
    ) {
        let _op = self.lock_attach_op();
        let is_current = self
            .lock_inner()
            .attached_script
            .as_ref()
            .is_some_and(|(g, s)| *g == generation && s.id() == script_id);
        if !is_current {
            return;
        }
        let _ = self.stop_compositor(None);
        let (matched, token, timer) = {
            let mut inner = self.lock_inner();
            let is_current = inner
                .attached_script
                .as_ref()
                .is_some_and(|(g, s)| *g == generation && s.id() == script_id);
            if !is_current {
                return;
            }
            inner.attached_script = None;
            inner.clear_attached_presentation_state(true);
            let (token, timer) = inner.cancel_armed_and_in_flight();
            (true, token, timer)
        };
        if matched {
            let _ = self.bump_generation();
            self.cancel_scheduling_handles(token, timer, None);
            self.clear_surface_ui_overlays();
            self.clear_window_surface_controls();
        }
    }

    pub(super) fn notify_image_updated(&self) {
        self.arm_vsync(FrameRateHint::Display);
    }

    pub(super) fn request_frame_from_script(&self, generation: AttachmentGeneration) {
        if self.current_generation() != generation {
            return;
        }
        let _ = self.stop_compositor(None);
        self.arm_vsync(FrameRateHint::Display);
    }

    pub(super) fn on_script_frame(
        &self,
        generation: AttachmentGeneration,
        seq: u64,
        script_id: ScriptContextId,
        output: FrameOutput,
        back_enabled: Option<bool>,
        cursor: Option<crate::style::Cursor>,
    ) {
        if self.current_generation() != generation {
            self.abort_script_frame(generation, seq);
            return;
        }
        if let Some(enabled) = back_enabled
            && let Some(window) = self.window.upgrade()
        {
            window.set_surface_back_enabled(self.id, enabled);
        }

        let include_pv_semantics = self.lock_services().semantics_include_platform_views();
        let output_again = output.again;
        let (tree_to_present, present_seq, scale, next_token, side_effects, views_for_raster) = {
            let mut inner = self.lock_inner();
            if inner.in_flight_frame != Some((generation, seq)) {
                return;
            }
            inner.in_flight_frame = None;
            if self.current_generation() != generation || !inner.can_schedule_frame() {
                let _ = inner.scheduler.cancel();
                let _ = inner.scheduler.finish(false);
                return;
            }
            if let Some(layers) = output.layers {
                let non_empty = !layers.layers.is_empty();
                inner.latest_tree = Some(Arc::clone(&layers));
                if non_empty {
                    inner.snapshot_retained = false;
                }
            }
            let ProjectedFrameOverlays {
                semantics_nodes,
                platform_views,
                views_for_raster,
            } = inner.project_frame_semantics_and_views(
                output.semantics,
                output.platform_views,
                include_pv_semantics,
            );
            let tree = inner.latest_tree.clone();
            let scale = inner.metrics.device_pixel_ratio;
            let has_compositor_tracks = self.compositor_enabled
                && output.again
                && tree.as_deref().is_some_and(tree_has_compositor_tracks);
            // Defer pre-arming the next UI token when this frame is eligible to hand off
            // to Raster `CompositorMode` on present completion.
            let next_token = inner
                .scheduler
                .finish(output.again && !has_compositor_tracks);
            let present_seq = if tree.is_some() {
                inner.next_present_seq = inner.next_present_seq.wrapping_add(1);
                let seq = inner.next_present_seq;
                inner.in_flight_present = Some((generation, seq));
                seq
            } else {
                0
            };
            let side_effects = FrameSideEffects {
                drag_regions: output.window_drag_regions,
                ime: output.ime,
                clipboard: output.clipboard,
                exit: output.exit,
                cursor,
                semantics_nodes,
                platform_views,
            };
            (
                tree,
                present_seq,
                scale,
                next_token,
                side_effects,
                views_for_raster,
            )
        };

        self.apply_frame_side_effects(side_effects);
        if let Some(tree) = tree_to_present {
            self.record_frame_diagnostics(present_seq, &tree);
            let compositor_candidate =
                (self.compositor_enabled && output_again && tree_has_compositor_tracks(&tree))
                    .then(|| (Arc::clone(&tree), Arc::clone(&views_for_raster)));
            let weak_self = Weak::clone(&self.self_weak);
            let posted = self.raster.submit_and_present(
                self.id,
                Some(script_id),
                tree,
                scale,
                views_for_raster,
                move |result| {
                    if let Some(surface) = weak_self.upgrade() {
                        surface.on_present_complete(
                            generation,
                            present_seq,
                            result,
                            output_again,
                            compositor_candidate,
                        );
                    }
                },
            );
            if !posted {
                let mut inner = self.lock_inner();
                if inner.in_flight_present == Some((generation, present_seq)) {
                    inner.in_flight_present = None;
                }
            }
        }
        if let Some(token) = next_token {
            self.vsync
                .request_frame_with_rate(token, FrameRateHint::Display);
        }
    }

    pub(super) fn apply_projected_metrics(&self, metrics: Metrics) {
        let _ = self.stop_compositor(None);
        let target = {
            let mut inner = self.lock_inner();
            if inner.closed || inner.metrics == metrics {
                return;
            }
            inner.metrics = metrics;
            inner
                .attached_script
                .as_ref()
                .map(|(generation, script)| (*generation, Arc::clone(script)))
        };
        if let Some(hub) = self.diagnostics.as_ref() {
            hub.note_metrics(metrics);
        }
        if let Some((generation, script)) = target {
            script.deliver_command(self.id, generation, PlatformCommand::Metrics(metrics));
        }
    }

    fn transition_lifecycle(
        &self,
        lifecycle: Lifecycle,
    ) -> Option<(AttachmentGeneration, Arc<ScriptCore>)> {
        let entering_pause = matches!(
            lifecycle,
            Lifecycle::Hidden | Lifecycle::Paused | Lifecycle::Detached
        );
        // Stop CompositorMode FIRST before cancelling UI vsync on Hidden/Paused/Detached.
        if entering_pause {
            let _ = self.stop_compositor(None);
        }
        let (
            changed,
            target,
            cancel_token,
            old_present_timer,
            old_open_timer,
            should_arm,
            should_retry_open,
        ) = {
            let mut inner = self.lock_inner();
            if inner.closed || inner.lifecycle == lifecycle {
                return None;
            }
            let was_paused = inner.is_paused();
            inner.lifecycle = lifecycle;
            let now_paused = inner.is_paused();
            let target = inner
                .attached_script
                .as_ref()
                .map(|(generation, script)| (*generation, Arc::clone(script)));
            if now_paused {
                let (token, present_timer, open_timer) = inner.cancel_all_scheduling();
                (true, target, token, present_timer, open_timer, false, false)
            } else if was_paused {
                let should_arm = inner.can_schedule_frame();
                let should_retry_open = !should_arm
                    && inner.pending_open_retry
                    && !inner.surface_open
                    && !inner.gpu_dead;
                (
                    true,
                    target,
                    None,
                    None,
                    None,
                    should_arm,
                    should_retry_open,
                )
            } else {
                (true, target, None, None, None, false, false)
            }
        };
        if !changed {
            return None;
        }
        self.cancel_scheduling_handles(cancel_token, old_present_timer, old_open_timer);
        if should_arm {
            self.arm_vsync(FrameRateHint::Display);
        } else if should_retry_open {
            self.trigger_pending_open_retry(self.current_generation(), true);
        }
        target
    }

    pub(super) fn apply_window_lifecycle(&self, lifecycle: Lifecycle) {
        if let Some((generation, script)) = self.transition_lifecycle(lifecycle) {
            script.deliver_command(self.id, generation, PlatformCommand::Lifecycle(lifecycle));
        }
    }

    pub(super) fn close_inner(&self, notify_window: bool) {
        let _op = self.lock_attach_op();
        let _ = self.stop_compositor(None);
        let detached_script = {
            let mut inner = self.lock_inner();
            if inner.closed {
                return;
            }
            inner.closed = true;
            inner.snapshot_retained = false;
            inner.clear_attached_presentation_state(true);
            inner.attached_script.take()
        };
        let _ = self.bump_generation();
        self.cancel_all_scheduling();
        self.clear_surface_ui_overlays();
        if let Some((generation, script)) = detached_script {
            script.detach_from_surface(self.id, generation);
        }
        self.teardown_surface_endpoints(notify_window);
    }

    fn native_surface_ready_inner(&self, target: SurfaceTarget) {
        let native_id = target.id;
        if !self.admits_native_surface(native_id) {
            return;
        }
        let _ = self.stop_compositor(None);
        let generation = self.current_generation();
        let (old_present_timer, old_open_timer) = {
            let mut inner = self.lock_inner();
            if inner.closed || inner.gpu_dead {
                return;
            }
            inner.present_failures = 0;
            inner.pending_open_retry = false;
            inner.last_open_error = None;
            (
                inner.present_retry_timer.take(),
                inner.open_retry_timer.take(),
            )
        };
        self.cancel_scheduling_handles(None, old_present_timer, old_open_timer);
        let weak = Weak::clone(&self.self_weak);
        self.raster
            .open_native_surface(self.id, target, Arc::clone(&self.acks), move |outcome| {
                if let Some(surface) = weak.upgrade() {
                    surface.on_native_surface_open_result(generation, outcome);
                }
            });
    }

    fn native_surface_changed_inner(&self, id: SurfaceId, pixels: PixelSize) {
        let generation = self.current_generation();
        let metrics = self.lock_inner().metrics;
        let weak = Weak::clone(&self.self_weak);
        self.raster
            .change_native_surface(self.id, id, metrics, pixels, move |changed, pending| {
                if let Some(surface) = weak.upgrade() {
                    surface.on_native_surface_changed(generation, id, changed, pending);
                }
            });
    }

    fn begin_destroy_native_surface_inner(&self, id: SurfaceId) -> DropWait {
        self.retired_surface_gate.fetch_max(id.0, Ordering::AcqRel);
        if self.acks.arm(id) {
            // Stop CompositorMode FIRST, then cancel armed UI vsync and timers.
            let _ = self.stop_compositor(None);
            let (token, present_timer, open_timer) = {
                let mut inner = self.lock_inner();
                if inner
                    .active_native_surface
                    .is_none_or(|active| active.0 <= id.0)
                {
                    inner.active_native_surface = None;
                    inner.surface_open = false;
                    inner.pending_open_retry = false;
                    inner.in_flight_present = None;
                    inner.cancel_all_scheduling()
                } else {
                    (None, None, None)
                }
            };
            self.cancel_scheduling_handles(token, present_timer, open_timer);
            let weak = Weak::clone(&self.self_weak);
            self.raster.retire_native_surface(
                self.id,
                id,
                Arc::clone(&self.acks),
                move |dropped| {
                    if let Some(surface) = weak.upgrade() {
                        surface.on_native_surface_retired(id, dropped);
                    }
                },
            );
        }
        self.acks.waiter()
    }

    fn attach_script_inner(
        &self,
        script: Arc<dyn ScriptHandle>,
        options: AttachScriptOptions,
    ) -> Result<AttachmentGeneration, SessionError> {
        let _op = self.lock_attach_op();
        let AttachCandidate {
            script_core,
            self_arc,
            window,
            snapshot,
        } = self.validate_attach_candidate(script)?;

        // Reserve the candidate script BEFORE mutating restoration, detaching
        // the current script, or bumping generation so a failed attach leaves
        // the existing script and surface state completely intact.
        let generation = AttachmentGeneration(self.generation.load(Ordering::Acquire) + 1);
        script_core.reserve_attach(&self_arc, generation, &snapshot)?;

        if !options.restore_from_surface_state {
            self.clear_restoration_state();
        }
        self.generation.store(generation.0, Ordering::Release);
        let _ = self.stop_compositor(None);
        let script_id = script_core.id();
        let (previous, armed_token, retry_timer) = {
            let mut inner = self.lock_inner();
            let (armed_token, retry_timer) = inner.cancel_armed_and_in_flight();
            inner.in_flight_present = None;
            let previous = inner
                .attached_script
                .replace((generation, Arc::clone(&script_core)));
            if previous.is_some() {
                inner.semantics = None;
                inner.last_platform_views = None;
            }
            (previous, armed_token, retry_timer)
        };
        self.cancel_scheduling_handles(armed_token, retry_timer, None);
        if let Some((prev_gen, prev_script)) = previous {
            self.clear_surface_ui_overlays();
            prev_script.detach_from_surface(self.id, prev_gen);
            window.note_script_detached(prev_script.id());
            window.set_surface_back_enabled(self.id, false);
            window.set_surface_ime_active(self.id, false);
        }
        script_core.finish_attach(self.id, generation, snapshot);
        window.note_script_attached(script_id);
        self.arm_vsync(FrameRateHint::Display);
        Ok(generation)
    }

    fn detach_script_inner(&self, keep_snapshot: bool) -> Option<Arc<dyn ScriptHandle>> {
        let _op = self.lock_attach_op();
        // Stop CompositorMode FIRST, then cancel UI vsync and timers.
        let _ = self.stop_compositor(None);
        let detached = {
            let mut inner = self.lock_inner();
            let taken = inner.attached_script.take();
            if taken.is_some() {
                inner.clear_attached_presentation_state(!keep_snapshot);
            }
            taken
        };
        let (old_gen, script) = detached?;
        let _ = self.bump_generation();
        self.cancel_all_scheduling();
        let _ = self.latch_snapshot_and_clear_tree(keep_snapshot);
        self.clear_surface_ui_overlays();
        script.detach_from_surface(self.id, old_gen);
        self.note_window_script_detached(script.id());
        Some(script as Arc<dyn ScriptHandle>)
    }

    fn evict_script_inner(&self, keep_snapshot: bool) -> EvictReport {
        let _op = self.lock_attach_op();
        // Section 4.2 exact 6-step eviction sequence:
        // 1. Atomic bump of attachment_generation (revokes all in-flight FrameOutput/IME/callbacks).
        let revoked_generation = self.bump_generation();
        // 2. Stop CompositorMode FIRST, then cancel armed UI vsync (preserves VsyncOwnership.tla invariants).
        let _ = self.stop_compositor(None);
        self.cancel_all_scheduling();
        let detached = {
            let mut inner = self.lock_inner();
            let taken = inner.attached_script.take();
            inner.clear_attached_presentation_state(false);
            taken
        };
        // 3. Zero-copy latch Tier 1 GPU SkImage snapshot + theme backdrop color on SharedRasterEngine.
        let kept_snapshot = self.latch_snapshot_and_clear_tree(keep_snapshot);
        // 4. SurfaceStateStore (Restoration) remains intact on SurfaceCore automatically.
        // 5. Destroy PlatformView instances & clear IME/A11y/Back arbiter immediately.
        self.clear_surface_ui_overlays();
        self.clear_window_surface_controls();
        // 6. Trigger ScriptScope CancelToken and destroy ImpastoScriptContext (JsVm + Tree) on its lane.
        let evicted_script = detached.map(|(old_gen, script)| {
            let id = script.id();
            script.detach_from_surface(self.id, old_gen);
            script.close_inner(true);
            if let Some(window) = self.window.upgrade() {
                window.note_script_evicted(id);
            }
            id
        });
        EvictReport {
            evicted_script,
            kept_snapshot,
            revoked_generation,
        }
    }

    fn post_command_inner(&self, command: PlatformCommand) {
        if let PlatformCommand::PowerSource(source) = command {
            self.apply_power_source(source);
            return;
        }
        let _ = self.stop_compositor(None);
        match self.try_apply_raster_command(command) {
            None => self.arm_vsync(FrameRateHint::Display),
            Some(PlatformCommand::Lifecycle(lifecycle)) => {
                if let Some((generation, script)) = self.transition_lifecycle(lifecycle) {
                    script.deliver_command(
                        self.id,
                        generation,
                        PlatformCommand::Lifecycle(lifecycle),
                    );
                }
            }
            Some(other) => {
                if let Some((generation, script)) = self.attached_target_if_open() {
                    script.deliver_command(self.id, generation, other);
                }
            }
        }
    }

    fn post_command_batch_inner(&self, commands: &mut dyn Iterator<Item = PlatformCommand>) {
        let mut script_cmds = Vec::new();
        let mut rearm = false;
        let mut interrupt_compositor = false;
        for command in commands {
            match command {
                PlatformCommand::PowerSource(source) => self.apply_power_source(source),
                PlatformCommand::Lifecycle(lifecycle) => {
                    interrupt_compositor = true;
                    let _ = self.transition_lifecycle(lifecycle);
                    script_cmds.push(PlatformCommand::Lifecycle(lifecycle));
                }
                other => {
                    interrupt_compositor = true;
                    match self.try_apply_raster_command(other) {
                        None => rearm = true,
                        Some(cmd) => script_cmds.push(cmd),
                    }
                }
            }
        }
        if interrupt_compositor {
            let _ = self.stop_compositor(None);
        }
        if rearm {
            self.arm_vsync(FrameRateHint::Display);
        }
        if !script_cmds.is_empty()
            && let Some((generation, script)) = self.attached_target_if_open()
        {
            script.deliver_command_batch(self.id, generation, script_cmds);
        }
    }
}

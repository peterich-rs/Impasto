//! Routes one display-link callback at a time to an idle UI's compositor.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::scene::{CompositorProp, CompositorSnapshot, CompositorTrack};
use crate::session::{FrameRatePolicy, FrameTime};

use super::raster_engine::{
    FrameSubmission, RasterCompletion, RasterEngine, images_ready, install_scene, raster_frame,
};
use super::{
    UiEngine, end_frame, lock, ms_to_ns, next_frame_number, refresh_wake, target_present_ns,
};
use crate::host::FrameRateHint;
use crate::host::command::{Command, FrameToken, SurfaceId};
use crate::host::diagnostics::telemetry::{FrameTrigger, ScheduleTiming, mono_ns_at};
use crate::host::error::BootError;
use crate::host::queue::Inbox;
use crate::host::task_runner::ThreadBound;
use crate::host::timing::{FpsReporter, FrameListener};

// Keep callback tokens positive in platforms that transport them as signed longs.
const RASTER_TOKEN: u64 = 1 << 62;

/// The callback routing word is zero on UI and holds the expected token on Raster.
#[derive(Default)]
pub(super) struct CompositorMode {
    expected: AtomicU64,
    next: AtomicU64,
    policy: AtomicU8,
    active: Mutex<Option<Active>>,
    callback_gate: Mutex<()>,
}

struct Active {
    generation: u64,
    plan: Arc<Plan>,
    latest: Option<Arc<CompositorSnapshot>>,
    last_vsync: Option<FrameTime>,
    window: ListWindow,
    surface: Option<SurfaceId>,
    retry_at: Option<i64>,
    cadence: FrameCadence,
}

enum ListWindow {
    Idle,
    Preparing,
    Ready(Box<FrameSubmission>),
}

struct Plan {
    platform_views: Arc<[crate::scene::PlatformViewPlacement]>,
    window_drag_regions: Arc<[crate::scene::WindowDragRegion]>,
    tree: Arc<crate::scene::LayerTree>,
    revision: u64,
    requirements: Arc<[(Arc<str>, bool)]>,
    scale: f32,
    topology: &'static str,
    vsync: Option<Arc<dyn crate::host::Vsync>>,
    fps: Option<Arc<Mutex<FpsReporter>>>,
    telemetry: Option<Arc<crate::host::diagnostics::DiagnosticsStore>>,
}

#[derive(Default)]
pub(super) struct FrameCadence {
    policy: FrameRatePolicy,
    requested: FrameRateHint,
    candidate: FrameRateHint,
    frames: u8,
}

impl FrameCadence {
    pub(super) fn update_for_policy(
        &mut self,
        policy: FrameRatePolicy,
        hint: FrameRateHint,
    ) -> FrameRateHint {
        if policy != self.policy {
            self.policy = policy;
            self.candidate = hint;
            self.frames = 0;
            if hint != self.requested {
                self.requested = hint;
                tracing::event!(
                    name: "frame_cadence",
                    target: "impasto::frame",
                    tracing::Level::DEBUG,
                    trace_event = true,
                    cadence = ?hint
                );
            }
            return self.requested;
        }
        self.update(hint)
    }

    pub(super) fn update(&mut self, hint: FrameRateHint) -> FrameRateHint {
        if hint != self.candidate {
            self.candidate = hint;
            self.frames = 0;
        }
        self.frames = self.frames.saturating_add(1);
        if hint != self.requested
            && (hint.priority() > self.requested.priority() || self.frames >= 3)
        {
            self.requested = hint;
            tracing::event!(
                name: "frame_cadence",
                target: "impasto::frame",
                tracing::Level::DEBUG,
                trace_event = true,
                cadence = ?hint
            );
        }
        self.requested
    }
}

pub(super) fn frame_rate(tracks: &[CompositorTrack], target_ms: f64) -> FrameRateHint {
    if tracks.is_empty() {
        return FrameRateHint::Display;
    }
    tracks
        .iter()
        .map(|track| {
            let velocity = track.speed(target_ms);
            match track.prop {
                CompositorProp::ScrollX | CompositorProp::ScrollY if velocity < 24.0 => {
                    FrameRateHint::Hz30
                }
                CompositorProp::ScrollX | CompositorProp::ScrollY if velocity < 160.0 => {
                    FrameRateHint::Hz60
                }
                CompositorProp::Opacity if velocity <= 0.9 => FrameRateHint::Hz30,
                CompositorProp::Opacity => FrameRateHint::Hz60,
                _ => FrameRateHint::Interactive,
            }
        })
        .max_by_key(|rate| rate.priority())
        .unwrap_or_default()
}

pub(super) fn compositor_rate(
    policy: FrameRatePolicy,
    tracks: &[CompositorTrack],
    target_ms: f64,
) -> FrameRateHint {
    match policy {
        FrameRatePolicy::High => {
            if tracks.is_empty() {
                FrameRateHint::Display
            } else {
                FrameRateHint::Interactive
            }
        }
        FrameRatePolicy::Display => FrameRateHint::Display,
        FrameRatePolicy::Adaptive => frame_rate(tracks, target_ms),
        FrameRatePolicy::Hz60 => FrameRateHint::Hz60,
        FrameRatePolicy::Hz30 => FrameRateHint::Hz30,
        FrameRatePolicy::Hz24 => FrameRateHint::Low,
    }
}

impl CompositorMode {
    pub(super) fn set_policy(&self, policy: FrameRatePolicy) {
        self.policy.store(policy.to_u8(), Ordering::Release);
    }

    pub(super) fn policy(&self) -> FrameRatePolicy {
        FrameRatePolicy::from_u8(self.policy.load(Ordering::Acquire))
    }

    pub(super) fn is_raster_token(token: FrameToken) -> bool {
        token.0 & RASTER_TOKEN != 0
    }

    fn next_token(&self) -> FrameToken {
        FrameToken(RASTER_TOKEN | (self.next.fetch_add(1, Ordering::Relaxed) & (RASTER_TOKEN - 1)))
    }

    fn begin(
        &self,
        plan: Plan,
        surface: Option<SurfaceId>,
        policy: FrameRatePolicy,
        initial_rate: FrameRateHint,
    ) -> FrameToken {
        let token = self.next_token();
        *lock(&self.active) = Some(Active {
            generation: token.0,
            plan: Arc::new(plan),
            latest: None,
            last_vsync: None,
            window: ListWindow::Idle,
            surface,
            retry_at: None,
            cadence: FrameCadence {
                policy,
                requested: initial_rate,
                candidate: initial_rate,
                frames: 0,
            },
        });
        self.expected.store(token.0, Ordering::Release);
        token
    }

    fn expects(&self, token: FrameToken) -> bool {
        self.expected.load(Ordering::Acquire) == token.0
    }

    pub(super) fn cancel(&self, vsync: &dyn crate::host::Vsync) {
        let _gate = lock(&self.callback_gate);
        let token = self.expected.swap(0, Ordering::AcqRel);
        if token != 0 {
            vsync.cancel_if_token(FrameToken(token));
        }
    }

    fn cancel_callback(&self, token: FrameToken) -> bool {
        self.expected
            .compare_exchange(token.0, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn continue_callback(&self, token: FrameToken) -> Option<FrameToken> {
        let next = self.next_token();
        self.expected
            .compare_exchange(token.0, next.0, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(next)
    }

    pub(super) fn route(
        self: &Arc<Self>,
        slot: &Arc<ThreadBound<RasterEngine>>,
        inbox: &Arc<Inbox>,
        token: FrameToken,
        time: FrameTime,
    ) {
        if !self.expects(token) {
            return;
        }
        let posted_at = Instant::now();
        let mode = Arc::clone(self);
        let slot = Arc::clone(slot);
        let result_inbox = Arc::clone(inbox);
        let posted = Arc::clone(slot.runner()).post(Box::new(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                slot.with(|graphics| mode.frame(graphics, &result_inbox, token, time, posted_at))
                    .unwrap_or(Err(BootError::Panicked))
            }))
            .unwrap_or(Err(BootError::Panicked));
            if let Err(error) = result {
                result_inbox.complete(Box::new(move |_| Err(error)));
            }
        }));
        if !posted && self.cancel_callback(token) {
            inbox.complete(Box::new(|_| Err(BootError::Panicked)));
        }
    }

    fn frame(
        &self,
        graphics: &mut RasterEngine,
        inbox: &Inbox,
        token: FrameToken,
        time: FrameTime,
        posted_at: Instant,
    ) -> Result<(), BootError> {
        if !self.expects(token) {
            return Ok(());
        }
        let Some((generation, mut plan)) = lock(&self.active)
            .as_ref()
            .map(|run| (run.generation, Arc::clone(&run.plan)))
        else {
            return Ok(());
        };
        if !graphics.can_present_compositor() {
            self.handoff(inbox, token, generation, None);
            return Ok(());
        }
        let raster_started = Instant::now();
        let installed_window = self.install_window(graphics, token, generation, time)?;
        let motion_digest = if let Some(window) = installed_window {
            plan = window;
            graphics.tick_compositor_window(plan.tree.epoch, time.target_ms)
        } else {
            graphics.tick_compositor_tracks(plan.tree.epoch, time.target_ms)
        };
        let Some(motion_digest) = motion_digest else {
            if plan
                .tree
                .tracks
                .iter()
                .any(|track| track.crosses_scroll_threshold(time.target_ms))
            {
                tracing::event!(name: "compositor_threshold_handoff", target: "impasto::compositor",
                    tracing::Level::DEBUG, trace_event = true, queue = "raster",
                    ui_woken = true, target_ms = time.target_ms);
            }
            self.handoff(inbox, token, generation, Some(time));
            return Ok(());
        };
        if !self.expects(token) {
            return Ok(());
        }
        if plan
            .tree
            .tracks
            .iter()
            .any(|track| track.needs_list_prefetch(time.target_ms, time.interval_ms))
        {
            self.request_window(inbox, generation, time);
        }
        if let Some(hub) = &plan.telemetry {
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            hub.note_actual_refresh_rate(crate::host::snapped_refresh_rate(time.interval_ms));
            #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
            let _ = hub;
        }
        let submission = plan.submission(time, posted_at, raster_started, motion_digest);
        let span = tracing::info_span!(target: "impasto::compositor", "compositor_frame",
            frame_id = submission.number, queue = "raster", active_tracks = plan.tree.tracks.len(),
            ui_woken = false, target_ms = time.target_ms, missed_vsync = tracing::field::Empty,
        )
        .entered();
        graphics.mark_needs_present();
        let completion = raster_frame(graphics, submission, true, || {})?;
        let output = completion.output;
        if let Some(timing) = output.timing {
            if timing.schedule.topology.is_some() {
                span.record("missed_vsync", timing.schedule.missed_vsync);
            }
            if let Some(fps) = &plan.fps {
                lock(fps).on_frame(&timing, &completion.submission.phases);
            }
        }
        let mut rate = FrameRateHint::Display;
        if let Some(run) = lock(&self.active).as_mut()
            && run.generation == generation
        {
            run.surface = completion.surface;
            run.retry_at = completion.retry_at;
            if output.shown {
                run.last_vsync = Some(time);
                let policy = self.policy();
                rate = run.cadence.update_for_policy(
                    policy,
                    compositor_rate(policy, &run.plan.tree.tracks, time.target_ms),
                );
                if !run.plan.tree.tracks.is_empty()
                    || !run.plan.tree.programs.is_empty()
                    || !run.plan.tree.scroll_programs.is_empty()
                {
                    let latest = run.latest.get_or_insert_with(|| {
                        Arc::new(CompositorSnapshot {
                            target_ms: time.target_ms,
                            samples: Vec::new(),
                            program_samples: Vec::new(),
                            scroll_program_samples: Vec::new(),
                        })
                    });
                    graphics.export_shown_compositor_state_into(Arc::make_mut(latest));
                }
            }
        }
        if output.stop {
            self.cancel_callback(token);
            inbox.complete(Box::new(|runtime| {
                runtime.host.services.request_exit();
                Ok(end_frame(runtime, false, true))
            }));
        } else if output.shown {
            let _gate = lock(&self.callback_gate);
            if let Some(next) = self.continue_callback(token)
                && let Some(vsync) = &plan.vsync
            {
                vsync.request_frame_with_rate(next, rate);
            }
        } else {
            self.handoff(inbox, token, generation, None);
        }
        Ok(())
    }

    fn request_window(&self, inbox: &Inbox, generation: u64, time: FrameTime) {
        let requested = {
            let mut active = lock(&self.active);
            active.as_mut().is_some_and(|run| {
                if run.generation != generation || !matches!(run.window, ListWindow::Idle) {
                    return false;
                }
                run.window = ListWindow::Preparing;
                true
            })
        };
        if requested {
            tracing::event!(name: "compositor_list_prefetch", target: "impasto::compositor",
                tracing::Level::DEBUG, trace_event = true, queue = "raster",
                ui_woken = true, target_ms = time.target_ms);
            inbox.post(Command::PrefetchCompositorWindow { generation, time });
        }
    }

    pub(super) fn running(&self) -> bool {
        self.expected.load(Ordering::Acquire) != 0
    }

    pub(super) fn active_surface(&self) -> Option<SurfaceId> {
        lock(&self.active).as_ref().and_then(|run| run.surface)
    }

    pub(super) fn prepare_content(&self, generation: u64) -> bool {
        if !self.running() {
            return false;
        }
        let mut active = lock(&self.active);
        if !self.running() {
            return false;
        }
        let Some(run) = active.as_mut().filter(|run| run.generation == generation) else {
            return false;
        };
        if !matches!(run.window, ListWindow::Idle) {
            return false;
        }
        run.window = ListWindow::Preparing;
        true
    }

    /// Publish one UI-built window for installation at the next compositor vsync.
    pub(super) fn publish_window(
        &self,
        generation: u64,
        epoch: u64,
        submission: FrameSubmission,
    ) -> bool {
        let mut active = lock(&self.active);
        let Some(run) = active.as_mut().filter(|run| run.generation == generation) else {
            return false;
        };
        if !matches!(run.window, ListWindow::Preparing) {
            return false;
        }
        run.window = ListWindow::Idle;
        if submission.compositor_epoch != Some(epoch)
            || submission.revision != run.plan.revision
            || submission.placements_changed
            || submission.drag_regions_changed
            || !submission.reloads.is_empty()
            || !self.running()
            || submission.tree.as_ref().is_none_or(|tree| {
                tree.tracks.len() != run.plan.tree.tracks.len()
                    || tree.programs.len() != run.plan.tree.programs.len()
                    || tree.scroll_programs.len() != run.plan.tree.scroll_programs.len()
                    || tree
                        .tracks
                        .iter()
                        .any(|track| !run.plan.tree.tracks.iter().any(|old| old.id == track.id))
                    || tree
                        .programs
                        .iter()
                        .any(|prog| !run.plan.tree.programs.iter().any(|old| old.id == prog.id))
                    || tree.scroll_programs.iter().any(|sp| {
                        !run.plan.tree.scroll_programs.iter().any(|old| {
                            old.id == sp.id && old.topology_version == sp.topology_version
                        })
                    })
            })
        {
            return false;
        }
        if submission.layers_changed {
            run.window = ListWindow::Ready(Box::new(submission));
        }
        true
    }

    fn install_window(
        &self,
        graphics: &mut RasterEngine,
        token: FrameToken,
        generation: u64,
        time: FrameTime,
    ) -> Result<Option<Arc<Plan>>, BootError> {
        let Some((old_plan, mut submission)) = lock(&self.active)
            .as_mut()
            .filter(|run| {
                run.generation == generation && matches!(run.window, ListWindow::Ready(_))
            })
            .and_then(|run| {
                if let ListWindow::Ready(pending) =
                    std::mem::replace(&mut run.window, ListWindow::Idle)
                {
                    Some((Arc::clone(&run.plan), pending))
                } else {
                    None
                }
            })
        else {
            return Ok(None);
        };
        let Some(tree) = submission.tree.clone() else {
            return Ok(None);
        };
        if !tree
            .tracks
            .iter()
            .all(|track| track.sample(time.target_ms).is_some())
        {
            return Ok(None);
        }
        graphics.set_image_layout_targets(tree.image_decode_extents(), submission.scale);
        if !images_ready(
            graphics,
            &submission.requirements,
            submission.scale,
            submission.census.take().as_deref(),
        ) {
            if let Some(run) = lock(&self.active).as_mut()
                && run.generation == generation
                && matches!(run.window, ListWindow::Idle)
            {
                run.window = ListWindow::Ready(submission);
            }
            return Ok(None);
        }
        if !self.expects(token) || install_scene(graphics, &submission)?.0.is_none() {
            return Ok(None);
        }
        let plan = Arc::new(Plan {
            platform_views: submission.platform_views,
            window_drag_regions: submission.window_drag_regions,
            tree,
            revision: submission.revision,
            scale: submission.scale,
            requirements: submission.requirements,
            topology: old_plan.topology,
            vsync: old_plan.vsync.clone(),
            fps: old_plan.fps.clone(),
            telemetry: old_plan.telemetry.clone(),
        });
        if let Some(run) = lock(&self.active).as_mut()
            && run.generation == generation
        {
            run.plan = Arc::clone(&plan);
        }
        Ok(Some(plan))
    }

    fn handoff(&self, inbox: &Inbox, token: FrameToken, generation: u64, time: Option<FrameTime>) {
        if self.cancel_callback(token) {
            let snapshot = lock(&self.active)
                .as_ref()
                .and_then(|run| run.latest.clone());
            inbox.post(Command::CommitCompositorState {
                generation,
                snapshot,
                time,
            });
        }
    }
}

/// Allows the next raster sample to request another UI turn while rows settle.
pub(super) fn defer_window(runtime: &UiEngine, generation: u64) {
    if let Some(run) = lock(&runtime.loop_state.compositor.mode.active).as_mut()
        && run.generation == generation
        && matches!(run.window, ListWindow::Preparing)
    {
        run.window = ListWindow::Idle;
    }
}

/// A newly decoded asset for a pending window can be installed without stopping the old one.
pub(super) fn prefetch_image(runtime: &UiEngine, source: &str) -> bool {
    let active = lock(&runtime.loop_state.compositor.mode.active);
    active.as_ref().is_some_and(|run| {
        runtime.loop_state.compositor.generation == Some(run.generation)
            && !run
                .plan
                .requirements
                .iter()
                .any(|(key, _)| key.as_ref() == source)
    })
}

impl Plan {
    fn submission(
        &self,
        time: FrameTime,
        frame_started: Instant,
        raster_started: Instant,
        motion_digest: u64,
    ) -> FrameSubmission {
        let telemetry = self.telemetry.clone().filter(|hub| hub.collects_frames());
        let posted_ns = mono_ns_at(frame_started);
        let schedule = (telemetry.is_some() || self.fps.is_some()).then(|| ScheduleTiming {
            trigger: FrameTrigger::Compositor,
            vsync_ns: Some(posted_ns),
            target_present_ns: target_present_ns(posted_ns, time),
            ui_start_ns: posted_ns,
            ui_done_ns: posted_ns,
            raster_start_ns: mono_ns_at(raster_started),
            topology: Some(self.topology),
            budget_ns: ms_to_ns(time.interval_ms),
            compositor_only: true,
            motion_digest,
            ..ScheduleTiming::default()
        });
        FrameSubmission {
            capture_frame: telemetry
                .as_ref()
                .and_then(|hub| hub.track_frame(posted_ns)),
            sample_gpu: telemetry.as_ref().is_some_and(|hub| hub.collects_gpu()),
            revision: self.revision,
            surface: None,
            interaction: None,
            number: next_frame_number(),
            time,
            frame_started,
            ui_work: std::time::Duration::ZERO,
            input_received_ns: None,
            schedule,
            telemetry,
            runtime_sample: None,
            session_ms: 0.0,
            gesture_ms: 0.0,
            phases: Default::default(),
            layout_report: None,
            measure: Default::default(),
            scale: self.scale,
            paused: false,
            again: true,
            tree: Some(Arc::clone(&self.tree)),
            scene_delta: None,
            requirements: Arc::default(),
            image_observations: Vec::new(),
            platform_views: Arc::clone(&self.platform_views),
            placements_changed: false,
            window_drag_regions: Arc::clone(&self.window_drag_regions),
            drag_regions_changed: false,
            layers_changed: false,
            reloads: Vec::new(),
            census: None,
            compositor_epoch: None,
            compositor_frame: true,
            animated_effects: false,
            gpu_views: false,
        }
    }
}

/// Give Raster display-link ownership only after all preceding UI frames are installed.
pub(super) fn activate(runtime: &mut UiEngine, completion: &RasterCompletion) -> bool {
    let submission = &completion.submission;
    if submission.compositor_epoch != Some(runtime.loop_state.compositor.epoch) {
        return false;
    }
    if !completion.output.shown
        || !completion.output.again
        || completion.retry_at.is_some()
        || submission.revision != runtime.loop_state.surface.revision
        || runtime.loop_state.compositor.generation.is_some()
        || runtime.loop_state.frames.is_busy()
        || runtime.host.input.is_paused()
        || runtime.inbox.has_pending()
    {
        tracing::event!(name: "compositor_deferred", target: "impasto::compositor",
            tracing::Level::DEBUG, trace_event = true, queue = "ui",
            status = "queued_work", shown = completion.output.shown,
            in_flight = usize::from(runtime.loop_state.frames.is_busy()), armed = runtime.loop_state.scheduler.token_armed(),
            pending = runtime.inbox.has_pending());
        return false;
    }
    let Some(tree) = submission.tree.clone() else {
        return false;
    };
    if tree.tracks.is_empty() && tree.programs.is_empty() && !completion.output.renderer_work {
        return false;
    }
    // A preceding UI frame may have prearmed the next tick while Raster
    // was encoding. Retire that token before transferring vsync ownership.
    if runtime.loop_state.scheduler.token_armed() {
        runtime.cancel_vsync();
    }
    let policy = super::effective_frame_rate_policy(runtime);
    runtime.loop_state.compositor.mode.set_policy(policy);
    let initial_rate = compositor_rate(
        policy,
        &tree.tracks,
        runtime
            .loop_state
            .last_vsync
            .map_or(0.0, |time| time.target_ms),
    );
    let token = runtime.loop_state.compositor.mode.begin(
        Plan {
            platform_views: Arc::clone(&submission.platform_views),
            window_drag_regions: Arc::clone(&submission.window_drag_regions),
            tree,
            revision: submission.revision,
            requirements: Arc::clone(&submission.requirements),
            scale: submission.scale,
            topology: runtime.loop_state.queue_placement,
            vsync: Some(Arc::clone(&runtime.loop_state.vsync)),
            fps: runtime.host.diagnostics.fps.clone(),
            telemetry: runtime.host.diagnostics.telemetry.clone(),
        },
        completion.surface,
        policy,
        initial_rate,
    );
    runtime.loop_state.compositor.generation = Some(token.0);
    refresh_wake(runtime);
    runtime
        .loop_state
        .vsync
        .request_frame_with_rate(token, initial_rate);
    true
}

/// Cancel callbacks and commit the latest completed sample without waiting for Raster.
pub(super) fn stop(runtime: &mut UiEngine, announced: Option<Arc<CompositorSnapshot>>) -> bool {
    let Some(generation) = runtime.loop_state.compositor.generation.take() else {
        return false;
    };
    runtime
        .loop_state
        .compositor
        .mode
        .cancel(runtime.loop_state.vsync.as_ref());
    let active = lock(&runtime.loop_state.compositor.mode.active)
        .take()
        .filter(|active| active.generation == generation);
    let latest = active.and_then(|active| {
        if active.plan.revision == runtime.loop_state.surface.revision
            && let Some(id) = active.surface
            && runtime.inbox.admits_surface(id)
            && runtime
                .loop_state
                .surface
                .active
                .is_none_or(|cur| id.0 >= cur.0)
        {
            runtime.loop_state.surface.active = Some(id);
            runtime.loop_state.surface.present_retry_at = active.retry_at;
        }
        if let Some(last_vsync) = active.last_vsync {
            runtime.loop_state.last_vsync = Some(last_vsync);
        }
        if !active.plan.tree.tracks.is_empty() || !active.plan.tree.programs.is_empty() {
            // The raster queue invalidates its sampled tree before the next UI submission.
            runtime.loop_state.surface.raster_dirty = true;
            runtime.graphics.post(RasterEngine::clear_installed_scene);
        }
        active.latest
    });
    let snapshot = latest.or(announced);
    let _span = tracing::info_span!(target: "impasto::compositor", "anim_sync",
        queue = "ui", active_tracks = snapshot.as_ref().map_or(0, |snapshot| snapshot.samples.len()),
        ui_woken = true,
    ).entered();
    if let Some(snapshot) = snapshot
        && let Some(session) = runtime.host.session.as_mut()
    {
        super::session_call(|| session.commit_compositor_state(&snapshot));
    }
    true
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::scene::LayerTree;
    use crate::session::FrameRatePolicy;

    use super::{CompositorMode, FrameCadence, ListWindow, Plan, compositor_rate};
    use crate::host::FrameRateHint;

    fn plan() -> Plan {
        Plan {
            platform_views: Arc::default(),
            window_drag_regions: Arc::default(),
            tree: Arc::new(LayerTree::empty()),
            revision: 0,
            requirements: Arc::default(),
            scale: 1.0,
            topology: "platform-ui",
            vsync: None,
            fps: None,
            telemetry: None,
        }
    }

    #[test]
    fn aborted_prefetch_releases_only_the_list_window() {
        for active_surface in [None, Some(crate::host::SurfaceId::fresh())] {
            let mut runtime = super::super::tests::runtime_with_pending_idle_gc();
            runtime.loop_state.surface.active = active_surface;
            runtime.host.session = None;
            let ui_token = runtime.loop_state.scheduler.request().unwrap();
            assert!(runtime.loop_state.scheduler.accept(ui_token));
            assert!(runtime.loop_state.scheduler.request().is_none());
            let mode = Arc::clone(&runtime.loop_state.compositor.mode);
            let raster_token = mode.begin(
                plan(),
                active_surface,
                FrameRatePolicy::High,
                FrameRateHint::Interactive,
            );
            runtime.loop_state.compositor.generation = Some(raster_token.0);
            assert!(mode.prepare_content(raster_token.0));

            assert!(
                !super::super::ui_frame::on_frame(
                    &mut runtime,
                    crate::session::FrameTime::at(16.0),
                    false,
                    Some(raster_token.0),
                    &Arc::new(super::super::Acks::new()),
                )
                .unwrap()
            );
            assert!(mode.expects(raster_token));
            assert!(mode.prepare_content(raster_token.0));
            assert!(!runtime.loop_state.scheduler.token_armed());
        }
    }

    #[test]
    fn compositor_stop_does_not_restore_retired_or_discarded_surface() {
        let mut runtime = super::super::tests::runtime_with_pending_idle_gc();
        let id1 = crate::host::SurfaceId::fresh();
        runtime.loop_state.surface.active = Some(id1);

        let mut p1 = plan();
        p1.revision = runtime.loop_state.surface.revision;
        p1.vsync = Some(Arc::clone(&runtime.loop_state.vsync));
        let token = runtime.loop_state.compositor.mode.begin(
            p1,
            Some(id1),
            FrameRatePolicy::High,
            FrameRateHint::Interactive,
        );
        runtime.loop_state.compositor.generation = Some(token.0);

        // Discard id1 and deliver did_retire(id1): compositor must stop and active surface must be None.
        let _ = runtime.inbox.discard_surface(id1);
        let epoch_before = runtime.loop_state.compositor.epoch;
        super::super::surface_cmds::did_retire(&mut runtime, id1, true);
        assert_eq!(runtime.loop_state.surface.active, None);
        assert_eq!(runtime.loop_state.compositor.generation, None);
        assert_eq!(
            runtime.loop_state.compositor.epoch,
            epoch_before.wrapping_add(1)
        );

        // Even if stop() runs directly after discard_surface(id1) without did_retire bumping revision,
        // admits_surface(id1) rejects restoring id1.
        let mut p2 = plan();
        p2.revision = runtime.loop_state.surface.revision;
        p2.vsync = Some(Arc::clone(&runtime.loop_state.vsync));
        let token2 = runtime.loop_state.compositor.mode.begin(
            p2,
            Some(id1),
            FrameRatePolicy::High,
            FrameRateHint::Interactive,
        );
        runtime.loop_state.compositor.generation = Some(token2.0);
        assert!(super::stop(&mut runtime, None));
        assert_eq!(runtime.loop_state.surface.active, None);
    }

    #[test]
    fn compositor_fps_reporting_has_timing_without_telemetry() {
        let plan = Plan {
            fps: Some(Arc::new(std::sync::Mutex::new(
                crate::host::timing::FpsReporter::new(),
            ))),
            ..plan()
        };
        let now = std::time::Instant::now();
        let submission = plan.submission(crate::session::FrameTime::at(16.0), now, now, 0xABCD);
        assert!(submission.telemetry.is_none());
        let schedule = submission.schedule.unwrap();
        assert!(schedule.compositor_only);
        assert_eq!(schedule.motion_digest, 0xABCD);
    }

    #[test]
    fn raster_vsync_submission_carries_its_trigger_and_target() {
        use crate::host::diagnostics::{DiagnosticsStore, telemetry::FrameTrigger};
        use crate::session::FrameTime;
        use std::time::Instant;

        let plan = Plan {
            telemetry: Some(Arc::new(DiagnosticsStore::new())),
            ..plan()
        };
        let time = FrameTime {
            vsync_ms: 100.,
            target_ms: 108.,
            interval_ms: 16.,
            mono_ms: 12.,
        };
        let posted = Instant::now();
        let raster_started = posted + std::time::Duration::from_millis(3);
        let schedule = plan
            .submission(time, posted, raster_started, 0)
            .schedule
            .unwrap();
        assert_eq!(schedule.trigger, FrameTrigger::Compositor);
        assert_eq!(schedule.target_lead_ms(), Some(8.));
        assert_eq!(schedule.ui_ms(), 0.);
        assert_eq!(schedule.queue_ms(), 3.);
    }

    #[test]
    fn compositor_submission_keeps_native_views_in_record_order() -> Result<(), crate::Error> {
        use crate::{
            motion::{AnimProp, Easing, Tween},
            scene::LayerKind,
            session::FrameTime,
            text::MonoShaper,
            tree::Tree,
        };
        use std::time::Instant;

        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.column(0.0)?;
        let a = tree.sized(40.0, 20.0)?;
        let b = tree.sized(40.0, 20.0)?;
        let scroll = tree.scroll()?;
        let content = tree.sized(40.0, 200.0)?;
        tree.add_child(root, b)?;
        tree.add_child(root, a)?;
        tree.add_child(root, scroll)?;
        tree.add_child(scroll, content)?;
        tree.set_size(scroll, 40.0, 50.0)?;
        tree.set_platform_view(a, "a")?;
        tree.set_platform_view(b, "b")?;
        tree.layout()?;
        tree.animate(
            scroll,
            AnimProp::ScrollY,
            Box::new(Tween {
                from: 0.0,
                to: 100.0,
                duration_ms: 500.0,
                easing: Easing::Linear,
            }),
        );
        tree.record_layers()?;
        tree.clear_paint();
        let scene = tree.layer_tree();
        assert_eq!(
            tree.compositor_eligibility(&scene.tracks, |_| false),
            Ok(())
        );
        assert_eq!(scene.tracks.len(), 1);
        let native_layers: Vec<_> = scene
            .layers
            .iter()
            .filter_map(|layer| match layer.kind {
                LayerKind::PlatformView { node, .. } => Some(node),
                _ => None,
            })
            .collect();
        let plan = Plan {
            tree: Arc::new(scene),
            platform_views: tree.platform_views().into(),
            ..plan()
        };
        let now = Instant::now();
        assert_eq!(native_layers, [b.to_raw(), a.to_raw()]);
        for target in [120.0, 136.0] {
            let frame = plan.submission(FrameTime::at(target), now, now, 0);
            assert!(frame.compositor_frame);
            assert!(!frame.placements_changed);
            assert_eq!(
                frame
                    .platform_views
                    .iter()
                    .map(|view| view.node.to_raw())
                    .collect::<Vec<_>>(),
                native_layers
            );
            assert!(Arc::ptr_eq(&frame.platform_views, &plan.platform_views));
        }
        Ok(())
    }

    #[test]
    fn publishing_a_new_window_keeps_raster_vsync_ownership() {
        use crate::session::FrameTime;
        use std::time::Instant;

        let mode = CompositorMode::default();
        let first = mode.begin(
            plan(),
            None,
            FrameRatePolicy::High,
            FrameRateHint::Interactive,
        );
        let make_window = || {
            let now = Instant::now();
            let mut next = plan().submission(FrameTime::at(100.0), now, now, 0);
            next.layers_changed = true;
            next.compositor_epoch = Some(1);
            next
        };
        let preparing =
            || super::lock(&mode.active).as_mut().unwrap().window = ListWindow::Preparing;
        preparing();
        assert!(!mode.publish_window(first.0 + 1, 1, make_window()));
        assert!(!mode.publish_window(first.0, 2, make_window()));
        preparing();
        assert!(mode.publish_window(first.0, 1, make_window()));
        assert!(mode.expects(first));
        assert!(matches!(
            super::lock(&mode.active).as_ref().unwrap().window,
            ListWindow::Ready(_)
        ));
        let next = mode.continue_callback(first).unwrap();
        assert!(mode.cancel_callback(next));
        assert!(!mode.publish_window(first.0, 1, make_window()));
    }

    #[test]
    fn recycled_list_window_publishes_without_a_second_ui_turn() -> Result<(), crate::Error> {
        use crate::{
            motion::{AnimProp, Easing, Tween},
            session::FrameTime,
            text::MonoShaper,
            tree::{
                Tree,
                list::{DriverSet, ListAxis, ListDiff, ListNodes},
            },
        };
        use std::time::Instant;

        let mut tree = Tree::new(MonoShaper::default());
        let scroll = tree.scroll()?;
        let content = tree.column(0.0)?;
        tree.set_size(scroll, 120.0, 80.0)?;
        tree.add_child(scroll, content)?;
        tree.layout()?;
        let mut drivers = DriverSet::new();
        let list = drivers.list_create(2, 20.0);
        assert!(drivers.list_bind(
            list,
            ListNodes {
                viewport: Some(scroll),
                content: Some(content),
                ..ListNodes::default()
            },
        ));
        assert!(
            drivers
                .apply_list_diff(
                    &mut tree,
                    list,
                    ListDiff::Splice {
                        at: 0,
                        removed: 0,
                        added: 500,
                        new_len: 500,
                    }
                )
                .is_empty()
        );
        let mut cells = std::collections::HashMap::new();
        let mut prepare_window = |tree: &mut Tree, drivers: &mut DriverSet| {
            drivers.layout_and_measure_lists(tree)?;
            for batch in drivers.tick_lists(tree) {
                for bind in batch.binds {
                    let slot = bind.slot;
                    let Ok(index) = u32::try_from(bind.index) else {
                        continue;
                    };
                    let node = if let Some(&node) = cells.get(&slot) {
                        node
                    } else {
                        let node = tree.create_list_cell(ListAxis::Vertical)?;
                        let row = tree.sized(120.0, 20.0)?;
                        tree.add_child(node, row)?;
                        tree.add_child(content, node)?;
                        cells.insert(slot, node);
                        node
                    };
                    drivers.note_cell_bound(list, slot, node, index);
                }
            }
            drivers.layout_and_measure_lists(tree)?;
            drivers.refresh_compositor_windows(tree);
            tree.record_layers()?;
            tree.clear_paint();
            let scene = tree.layer_tree();
            assert_eq!(
                tree.compositor_eligibility(&scene.tracks, |_| false),
                Ok(())
            );
            Ok::<_, crate::Error>(Arc::new(scene))
        };

        drivers.layout_and_measure_lists(&mut tree)?;
        tree.set_scroll_offset(scroll, 0.0, 8.0)?;
        tree.animate(
            scroll,
            AnimProp::ScrollY,
            Box::new(Tween {
                from: 8.0,
                to: 800.0,
                duration_ms: 500.0,
                easing: Easing::Linear,
            }),
        );
        let old_scene = prepare_window(&mut tree, &mut drivers)?;
        let old_bounds = old_scene.tracks[0]
            .scroll_window
            .expect("initial list bounds");
        let mode = CompositorMode::default();
        let token = mode.begin(
            Plan {
                tree: old_scene,
                ..plan()
            },
            None,
            FrameRatePolicy::High,
            FrameRateHint::Interactive,
        );
        super::lock(&mode.active).as_mut().unwrap().window = ListWindow::Preparing;

        let time = FrameTime::at(90.0);
        tree.tick_motions(time.target_ms);
        let new_scene = prepare_window(&mut tree, &mut drivers)?;
        assert_ne!(new_scene.tracks[0].scroll_window, Some(old_bounds));
        let next = Plan {
            tree: new_scene,
            ..plan()
        };
        let now = Instant::now();
        let mut submission = next.submission(time, now, now, 0);
        submission.compositor_epoch = Some(1);
        submission.layers_changed = true;
        assert!(mode.publish_window(token.0, 1, submission));
        assert!(matches!(
            super::lock(&mode.active).as_ref().unwrap().window,
            ListWindow::Ready(_)
        ));
        assert!(mode.expects(token));
        Ok(())
    }

    #[test]
    fn stale_and_cancelled_callbacks_cannot_rearm_raster() {
        let mode = CompositorMode::default();
        let first = mode.begin(
            plan(),
            None,
            FrameRatePolicy::High,
            FrameRateHint::Interactive,
        );
        assert!(CompositorMode::is_raster_token(first));
        assert!(mode.expects(first));
        let second = mode.continue_callback(first).expect("next raster callback");
        assert_ne!(first, second);
        assert!(!mode.expects(first));
        assert!(mode.cancel_callback(second));
        assert!(!mode.expects(second));
        assert!(mode.continue_callback(second).is_none());

        let resumed = mode.begin(
            plan(),
            None,
            FrameRatePolicy::High,
            FrameRateHint::Interactive,
        );
        assert_ne!(resumed, second);
        assert!(!mode.cancel_callback(second));
        assert!(mode.expects(resumed));
    }

    #[test]
    fn compositor_rate_respects_policy_and_updates_cadence_immediately() {
        use crate::{
            motion::{AnimProp, Easing, Tween},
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
        let scene = tree.layer_tree();
        assert_eq!(scene.tracks.len(), 1);

        assert_eq!(
            compositor_rate(FrameRatePolicy::High, &scene.tracks, 100.0),
            FrameRateHint::Interactive
        );
        assert_eq!(
            compositor_rate(FrameRatePolicy::High, &[], 100.0),
            FrameRateHint::Display
        );
        assert_eq!(
            compositor_rate(FrameRatePolicy::Display, &scene.tracks, 100.0),
            FrameRateHint::Display
        );
        assert_eq!(
            compositor_rate(FrameRatePolicy::Adaptive, &scene.tracks, 100.0),
            FrameRateHint::Hz30
        );
        assert_eq!(
            compositor_rate(FrameRatePolicy::Hz60, &scene.tracks, 100.0),
            FrameRateHint::Hz60
        );
        assert_eq!(
            compositor_rate(FrameRatePolicy::Hz30, &scene.tracks, 100.0),
            FrameRateHint::Hz30
        );
        assert_eq!(
            compositor_rate(FrameRatePolicy::Hz24, &scene.tracks, 100.0),
            FrameRateHint::Low
        );

        let mode = CompositorMode::default();
        assert_eq!(mode.policy(), FrameRatePolicy::High);
        mode.set_policy(FrameRatePolicy::Display);
        assert_eq!(mode.policy(), FrameRatePolicy::Display);
        mode.set_policy(FrameRatePolicy::Hz30);
        assert_eq!(mode.policy(), FrameRatePolicy::Hz30);

        let mut cadence = FrameCadence::default();
        assert_eq!(
            cadence.update_for_policy(FrameRatePolicy::High, FrameRateHint::Interactive),
            FrameRateHint::Interactive
        );
        // Same policy requires 3 frames to step down.
        assert_eq!(
            cadence.update_for_policy(FrameRatePolicy::High, FrameRateHint::Display),
            FrameRateHint::Interactive
        );
        // Policy change takes effect immediately on the first frame.
        assert_eq!(
            cadence.update_for_policy(FrameRatePolicy::Hz30, FrameRateHint::Hz30),
            FrameRateHint::Hz30
        );
    }
}

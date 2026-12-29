//! UI frame admission, input delivery, and handoff to the raster queue.

use std::sync::Arc;
use std::time::Instant;

use crate::scene::SceneDelta;
use crate::session::{FrameOutput, FramePhases, FrameTime, RuntimeSample};

use super::raster_engine::{
    FrameSubmission, RasterCompletion, RasterEngine, RasterPort, raster_frame,
};
use super::{
    Acks, FramePipeline, UiEngine, arm, compositor_animation, elapsed_ms, end_frame,
    layer_tree_line, ms_to_ns, next_frame_number, refresh_wake, session_call, surface_cmds,
    target_present_ns,
};
use crate::host::diagnostics::telemetry::{FrameTrigger, ScheduleTiming, mono_ns, mono_ns_at};
use crate::host::error::BootError;
use crate::host::input::FrameInput;
use crate::host::queue::Inbox;
use crate::host::task_runner::ThreadBound;
use crate::host::timing::{FrameListener, FrameTiming};

pub(super) fn on_frame(
    runtime: &mut UiEngine,
    time: FrameTime,
    from_vsync: bool,
    prefetch_generation: Option<u64>,
    acks: &Arc<Acks>,
) -> Result<bool, BootError> {
    let frame_started = Instant::now();
    let counters = runtime.host.diagnostics.collects_frames();
    let mut schedule = frame_schedule(runtime, time, frame_started, counters, from_vsync);
    if let Some(schedule) = schedule.as_mut()
        && prefetch_generation.is_some()
    {
        schedule.trigger = FrameTrigger::Prefetch;
    }
    if runtime.host.input.is_paused() {
        flush_frozen_input_on_pause(runtime);
        note_admission_failure(runtime, schedule, time.interval_ms, "paused");
        return Ok(abort_prepared_frame(runtime, prefetch_generation));
    }
    if prefetch_generation.is_none() && !runtime.loop_state.frames.admit() {
        note_admission_failure(runtime, schedule, time.interval_ms, "queue_full");
        return Ok(end_frame(runtime, false, false));
    }
    if prefetch_generation.is_none() && runtime.loop_state.surface.try_open {
        surface_cmds::retry(runtime, acks)?;
    }
    if runtime.loop_state.surface.active.is_none() {
        note_admission_failure(runtime, schedule, time.interval_ms, "no_surface");
        return Ok(abort_prepared_frame(runtime, prefetch_generation));
    }
    runtime.loop_state.frame_number = next_frame_number();
    let capture_frame = schedule.and_then(|schedule| {
        runtime
            .host
            .diagnostics
            .telemetry
            .as_ref()?
            .track_frame(schedule.ui_start_ns)
    });
    let frame_span = tracing::info_span!(
        target: "impasto::frame",
        "frame",
        frame = runtime.loop_state.frame_number,
        surface = runtime.loop_state.surface.active.map(|id| id.0),
        interaction = runtime.loop_state.interaction,
        queue = "ui",
        topology = runtime.loop_state.queue_placement,
        vsync_ms = time.vsync_ms,
        target_ms = time.target_ms
    );
    let entered = frame_span.enter();
    if from_vsync {
        let vsync_us = ms_to_ns(time.mono_ms) / 1_000;
        tracing::debug!(target: "impasto::frame", id = runtime.loop_state.frame_number, vsync_us, "Impasto frame");
    } else {
        tracing::debug!(target: "impasto::frame", id = runtime.loop_state.frame_number, "Impasto frame");
    }
    if let Some(session) = runtime.host.session.as_deref_mut() {
        runtime.host.diagnostics.begin_repaint_frame(
            session,
            runtime.loop_state.frame_number,
            &mut schedule,
        );
    }
    let (paused, gesture_ms, input_received_ns) =
        deliver_frame_input(runtime, time, prefetch_generation.is_none());
    if let (Some(schedule), Some(received_ns)) = (schedule.as_mut(), input_received_ns) {
        schedule.input_received_ns = Some(received_ns);
    }
    let session_started = Instant::now();
    let Some(SessionFrame {
        again,
        leave,
        reloads,
        prefetches,
        prefetch_cancels,
        cache_clears,
        census,
        layers_changed,
        scene_delta,
        placements_changed,
        drag_regions_changed,
        phases,
        runtime_sample,
        layout_report,
        compositor_epoch,
        prefetch_wait,
    }) = run_session(
        runtime,
        time,
        counters,
        paused,
        prefetch_generation,
        &mut schedule,
    )
    else {
        return Ok(abort_prepared_frame(runtime, prefetch_generation));
    };
    if !prefetches.is_empty() || !prefetch_cancels.is_empty() {
        let scale = runtime.loop_state.surface.point_scale;
        let bucket = crate::host::images::scale_bucket(scale);
        if let Some(service) = runtime.host.images.service.as_ref() {
            for source in prefetches {
                service.enqueue_prefetch(source, bucket, scale);
            }
            for source in prefetch_cancels {
                service.cancel_prefetch(&source);
            }
        }
    }
    for scope in cache_clears {
        handle_cache_clear(runtime, scope);
    }
    let mut submission = FrameSubmission {
        capture_frame,
        sample_gpu: runtime.host.diagnostics.collects_gpu(),
        revision: runtime.loop_state.surface.revision,
        surface: runtime.loop_state.surface.active,
        interaction: runtime.loop_state.interaction,
        number: runtime.loop_state.frame_number,
        time,
        frame_started,
        ui_work: frame_started.elapsed(),
        input_received_ns,
        schedule,
        telemetry: runtime
            .host
            .diagnostics
            .telemetry
            .clone()
            .filter(|_| counters),
        runtime_sample,
        session_ms: elapsed_ms(session_started),
        gesture_ms,
        phases: phases.unwrap_or_default(),
        layout_report,
        measure: runtime.host.shaper.borrow_mut().take_shape_stats(),
        scale: runtime.loop_state.surface.point_scale,
        paused,
        again,
        tree: runtime.host.latest.clone(),
        scene_delta,
        requirements: Arc::clone(&runtime.host.images.requirements),
        image_observations: {
            let mut observations = Vec::new();
            if let Some(session) = runtime.host.session.as_ref() {
                session_call(|| observations = session.image_observations());
            }
            observations
        },
        platform_views: Arc::clone(&runtime.host.accessibility.platform_views),
        placements_changed,
        window_drag_regions: Arc::clone(&runtime.host.accessibility.window_drag_regions),
        drag_regions_changed,
        layers_changed,
        reloads,
        census,
        compositor_epoch,
        compositor_frame: false,
        animated_effects: runtime.loop_state.compositor.animated_effects,
        gpu_views: runtime.loop_state.compositor.gpu_views,
    };
    drop(entered);
    if let Some(schedule) = submission.schedule.as_mut() {
        schedule.ui_done_ns = mono_ns();
    }
    super::idle_gc::note_frame_activity(
        runtime,
        Instant::now(),
        again || compositor_epoch.is_some() || runtime.loop_state.compositor.generation.is_some(),
    );
    if let Some(generation) = prefetch_generation {
        note_prefetch(&submission);
        if prefetch_wait
            && !leave
            && !placements_changed
            && !drag_regions_changed
            && submission.reloads.is_empty()
        {
            compositor_animation::defer_window(runtime, generation);
            return Ok(false);
        }
        if !leave
            && runtime.loop_state.compositor.mode.publish_window(
                generation,
                runtime.loop_state.compositor.epoch,
                submission,
            )
        {
            refresh_wake(runtime);
            return Ok(false);
        }
        compositor_animation::stop(runtime, None);
        if leave {
            return Ok(end_frame(runtime, false, true));
        }
        arm(runtime);
        return Ok(false);
    }
    submit_frame(runtime, submission)
}

fn abort_prepared_frame(runtime: &mut UiEngine, generation: Option<u64>) -> bool {
    if let Some(generation) = generation {
        compositor_animation::defer_window(runtime, generation);
        refresh_wake(runtime);
        return false;
    }
    end_frame(runtime, false, false)
}

fn note_prefetch(submission: &FrameSubmission) {
    let (Some(hub), Some(schedule)) = (&submission.telemetry, submission.schedule) else {
        return;
    };
    let phases = submission.phases;
    let measure = submission.measure;
    crate::host::timing::record_frame(
        hub,
        &FrameTiming {
            number: submission.number,
            work_ms: submission.ui_work.as_secs_f64() * 1000.0,
            interval_ms: submission.time.interval_ms,
            session_ms: submission.session_ms,
            gesture_ms: submission.gesture_ms,
            script_ms: phases.script_ms,
            layout_ms: phases.layout_ms,
            record_ms: phases.record_ms,
            runtime: submission.runtime_sample,
            shapes_built: measure.built,
            shapes_measure_hit: measure.measure_hit,
            shapes_measure_miss: measure.measure_miss,
            shapes_paint_hit: measure.paint_hit,
            shapes_paint_miss: measure.paint_miss,
            shapes_ascii_fast_hits: measure.ascii_fast_hits,
            schedule,
            ..Default::default()
        },
        &phases,
    );
}

fn raster_needed(runtime: &UiEngine, submission: &FrameSubmission) -> bool {
    submission.layers_changed
        || submission.placements_changed
        || submission.drag_regions_changed
        || !submission.reloads.is_empty()
        || submission.census.is_some()
        || submission.again
        || submission.animated_effects
        || submission.gpu_views
        || runtime.loop_state.surface.raster_dirty
        || runtime.loop_state.surface.present_retry_at.is_some()
}

fn submit_frame(runtime: &mut UiEngine, submission: FrameSubmission) -> Result<bool, BootError> {
    let observations: std::collections::HashSet<_> = submission
        .image_observations
        .iter()
        .map(|observation| (observation.node, observation.generation))
        .collect();
    let new_observation = !observations.is_subset(&runtime.host.images.observations);
    runtime.host.images.observations = observations;
    if !raster_needed(runtime, &submission) {
        if !submission.image_observations.is_empty()
            && (std::mem::take(&mut runtime.host.images.status_dirty) || new_observation)
        {
            let observations = submission.image_observations;
            let scale = submission.scale;
            runtime.update_raster(
                move |graphics| super::raster_engine::image_statuses(graphics, observations, scale),
                |runtime, results| {
                    if let Some(session) = runtime.host.session.as_mut()
                        && !results.is_empty()
                    {
                        for (observation, status) in results {
                            session_call(|| session.image_status(observation, status));
                        }
                        arm(runtime);
                    }
                },
            );
        }
        skipped_frame("unchanged_ui");
        return Ok(end_frame(runtime, false, false));
    }
    runtime.loop_state.surface.raster_dirty = false;
    runtime.host.images.status_dirty = false;
    let rate = if matches!(runtime.graphics, RasterPort::Local(_)) {
        super::ui_frame_rate(runtime)
    } else {
        crate::host::FrameRateHint::Display
    };
    match &mut runtime.graphics {
        RasterPort::Local(graphics) => {
            let completion = raster_frame(graphics, submission, false, || {
                if let Some(token) = runtime.loop_state.scheduler.prepare_next() {
                    runtime
                        .loop_state
                        .vsync
                        .request_frame_with_rate(token, rate);
                }
            });
            finish_raster_frame(runtime, completion, false)
        }
        RasterPort::Remote(slot) => {
            let first_tree =
                runtime.loop_state.queue_placement == "ui-boot" && submission.tree.is_some();
            post_raster_frame(
                slot,
                &runtime.inbox,
                &mut runtime.loop_state.frames,
                submission,
            )?;
            runtime.loop_state.compositor.handoff_ready |= first_tree;
            Ok(end_frame(runtime, false, false))
        }
    }
}

fn post_raster_frame(
    slot: &Arc<ThreadBound<RasterEngine>>,
    inbox: &Arc<Inbox>,
    frames: &mut FramePipeline,
    submission: FrameSubmission,
) -> Result<(), BootError> {
    let slot = Arc::clone(slot);
    let inbox = Arc::clone(inbox);
    frames.submit();
    let posted = Arc::clone(slot.runner()).post(Box::new(move || {
        let completion = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            slot.with(|graphics| raster_frame(graphics, submission, true, || {}))
                .unwrap_or(Err(BootError::Panicked))
        }))
        .unwrap_or(Err(BootError::Panicked));
        inbox.complete(Box::new(move |runtime| {
            finish_raster_frame(runtime, completion, true)
        }));
    }));
    if !posted {
        frames.complete();
        skipped_frame("raster_closed");
        return Err(BootError::Panicked);
    }
    Ok(())
}

fn note_admission_failure(
    runtime: &UiEngine,
    schedule: Option<ScheduleTiming>,
    budget_ms: f64,
    reason: &'static str,
) {
    skipped_frame(reason);
    if let (Some(hub), Some(mut schedule)) = (&runtime.host.diagnostics.telemetry, schedule)
        && hub.collects_frames()
    {
        schedule.ui_done_ns = mono_ns();
        schedule.skip_reason = Some(reason);
        hub.push_frame(crate::host::diagnostics::FrameSample {
            number: next_frame_number(),
            at_ms: crate::host::timing::mono_ms(),
            budget_ms,
            schedule,
            ..Default::default()
        });
    }
}

pub(super) fn skipped_frame(status: &'static str) {
    tracing::event!(name: "frame_skipped", target: "impasto::frame", tracing::Level::DEBUG,
        trace_event = true, queue = "ui", status);
}

fn finish_raster_frame(
    runtime: &mut UiEngine,
    completion: Result<RasterCompletion, BootError>,
    split: bool,
) -> Result<bool, BootError> {
    let waiting = split && runtime.loop_state.frames.complete();
    let completion = completion?;
    if let (Some(fps), Some(timing)) = (&runtime.host.diagnostics.fps, &completion.output.timing) {
        super::lock(fps).on_frame(timing, &completion.submission.phases);
    }
    let activated = split
        && completion.image_results.is_empty()
        && compositor_animation::activate(runtime, &completion);
    let RasterCompletion {
        submission,
        output,
        surface,
        retry_at,
        image_results,
    } = completion;
    let present_error = output
        .timing
        .as_ref()
        .and_then(|timing| timing.present_error);
    let first_frame_timing = output.timing.as_ref().map(|timing| {
        (
            timing.layout_ms,
            timing.record_ms,
            timing.submit_ms,
            timing.present_ms,
        )
    });
    if output.shown
        && let Some(startup) = runtime.loop_state.startup.take()
    {
        let ttff_proxy_ms = mono_ns() as f64 / 1_000_000.0;
        let first_frame_ui_ms = submission.ui_work.as_secs_f64() * 1_000.0;
        let (layout_ms, record_ms, submit_ms, present_proxy_ms) =
            first_frame_timing.unwrap_or((0.0, 0.0, 0.0, 0.0));
        let surface_open_ms = startup.surface_open_ms.unwrap_or(0.0);
        let surface_ready_at_ms = startup.surface_ready_at_ms.unwrap_or(0.0);
        tracing::info!(
            target: "impasto::startup",
            prepare_ms = startup.prepare_ms,
            collect_fonts_ms = startup.collect_fonts_ms,
            shaper_init_ms = startup.shaper_init_ms,
            raster_open_ms = startup.raster_open_ms,
            plugins_attach_ms = startup.plugins_attach_ms,
            js_open_ms = startup.js_open_ms,
            raster_wait_ms = startup.raster_wait_ms,
            boot_ready_ms = startup.boot_ready_ms,
            surface_open_ms,
            surface_ready_at_ms,
            first_frame_ui_ms,
            first_frame_layout_ms = layout_ms,
            first_frame_record_ms = record_ms,
            first_frame_submit_ms = submit_ms,
            first_frame_present_proxy_ms = present_proxy_ms,
            ttff_proxy_ms,
            "first_frame_presented_proxy"
        );
        if startup.emit_stderr {
            eprintln!(
                "IMPASTO_STARTUP prepare_ms={:.3} collect_fonts_ms={:.3} shaper_init_ms={:.3} \
                 raster_open_ms={:.3} plugins_attach_ms={:.3} js_open_ms={:.3} \
                 raster_wait_ms={:.3} boot_ready_ms={:.3} surface_open_ms={:.3} \
                 surface_ready_at_ms={:.3} first_frame_ui_ms={:.3} layout_ms={:.3} \
                 record_ms={:.3} submit_ms={:.3} present_proxy_ms={:.3} ttff_proxy_ms={:.3}",
                startup.prepare_ms,
                startup.collect_fonts_ms,
                startup.shaper_init_ms,
                startup.raster_open_ms,
                startup.plugins_attach_ms,
                startup.js_open_ms,
                startup.raster_wait_ms,
                startup.boot_ready_ms,
                surface_open_ms,
                surface_ready_at_ms,
                first_frame_ui_ms,
                layout_ms,
                record_ms,
                submit_ms,
                present_proxy_ms,
                ttff_proxy_ms,
            );
        }
    }
    if let Some(timing) = output.timing {
        for listener in &mut runtime.host.diagnostics.listeners {
            listener.on_frame(&timing, &submission.phases);
        }
        if runtime.host.diagnostics.inspect_dir.is_none()
            && let Some(dir) = &runtime.host.diagnostics.inspect
            && let Err(error) =
                crate::host::timing::write_inspect(dir, &timing, submission.tree.as_deref())
        {
            tracing::warn!(target: "impasto::shell", %error, "inspect write failed");
        }
        if (submission.revision == runtime.loop_state.surface.revision || output.stop)
            && output.shown
            && let Some(tree) = submission.tree
        {
            write_inspect(
                runtime,
                &tree,
                &timing,
                &submission.phases,
                issue_list(submission.layout_report.as_deref().unwrap_or("[]")),
            );
        }
    }
    if output.stop {
        runtime.host.services.request_exit();
        return Ok(end_frame(runtime, false, true));
    }
    if submission.revision != runtime.loop_state.surface.revision
        || surface.is_some_and(|id| !runtime.inbox.admits_surface(id))
    {
        if waiting && !runtime.host.input.is_paused() {
            arm(runtime);
        }
        return Ok(false);
    }
    runtime.loop_state.surface.active = surface.filter(|&id| runtime.inbox.admits_surface(id));
    let delivered_images = !image_results.is_empty() && runtime.host.session.is_some();
    if let Some(session) = runtime.host.session.as_mut() {
        for (observation, status) in image_results {
            session_call(|| session.image_status(observation, status));
        }
    }
    runtime.loop_state.surface.present_retry_at = retry_at;
    if !output.shown && (retry_at.is_some() || (output.again && present_error.is_some())) {
        crate::host::input::merge_earliest_ns(
            &mut runtime.loop_state.surface.pending_present_input_ns,
            submission.input_received_ns,
        );
    }
    if output.again || retry_at.is_some() {
        runtime.loop_state.surface.raster_dirty = true;
    }
    if output.shown {
        if submission.interaction == runtime.loop_state.interaction {
            runtime.loop_state.interaction = None;
        }
        runtime.busy.arm();
        if let Some(surface) = surface {
            let views = submission.platform_views;
            let changed = runtime.host.accessibility.published_views.as_ref().map_or(
                !views.is_empty(),
                |(id, prior)| {
                    (*id == surface && !Arc::ptr_eq(prior, &views))
                        || (*id != surface && !views.is_empty())
                },
            );
            if changed {
                runtime.host.services.platform_views(surface, &views);
                runtime.host.accessibility.published_views = Some((surface, views));
            }
            if runtime.host.services.supports_window_drag_regions() {
                let regions = submission.window_drag_regions;
                let drag_changed = runtime
                    .host
                    .accessibility
                    .published_drag_regions
                    .as_ref()
                    .is_none_or(|(id, prior)| *id != surface || !Arc::ptr_eq(prior, &regions));
                if drag_changed {
                    runtime.host.services.window_drag_regions(surface, &regions);
                    runtime.host.accessibility.published_drag_regions = Some((surface, regions));
                }
            }
        }
    }
    if activated {
        return Ok(false);
    }
    let again = (waiting || output.again || delivered_images) && !runtime.host.input.is_paused();
    if split {
        refresh_wake(runtime);
        if again {
            arm(runtime);
        }
        return Ok(false);
    }
    Ok(end_frame(runtime, again, false))
}

fn frame_schedule(
    runtime: &UiEngine,
    time: FrameTime,
    frame_started: Instant,
    counters: bool,
    from_vsync: bool,
) -> Option<ScheduleTiming> {
    let inspect = runtime.host.diagnostics.inspect.is_some()
        || runtime.host.diagnostics.inspect_dir.is_some();
    let has_frame_listeners =
        !runtime.host.diagnostics.listeners.is_empty() || runtime.host.diagnostics.fps.is_some();
    (counters || inspect || has_frame_listeners).then(|| {
        let ui_start_ns = mono_ns_at(frame_started);
        // FrameTime::mono_ms was stamped when the callback posted to the
        // inbox. Use that runner's elapsed time so custom epochs also work.
        let vsync_ns = from_vsync.then(|| {
            let queued_ms = (runtime.loop_state.wake.runner.monotonic_ms() - time.mono_ms).max(0.0);
            ui_start_ns.saturating_sub(ms_to_ns(queued_ms))
        });
        ScheduleTiming {
            trigger: if from_vsync {
                FrameTrigger::Vsync
            } else {
                FrameTrigger::Wake
            },
            vsync_ns,
            target_present_ns: vsync_ns.and_then(|base_ns| target_present_ns(base_ns, time)),
            ui_start_ns,
            topology: Some(runtime.loop_state.queue_placement),
            in_flight_depth: Some(u32::from(runtime.loop_state.frames.is_busy())),
            budget_ns: ms_to_ns(time.interval_ms),
            ..ScheduleTiming::default()
        }
    })
}

/// Forwards any `Input::take_frozen()` synthetic pointer cancels directly to `session`
/// inside `session_call` WITHOUT invoking `session.frame(...)` or arming vsync.
pub(super) fn flush_frozen_input_on_pause(runtime: &mut UiEngine) {
    let Some(events) = runtime.host.input.take_frozen() else {
        return;
    };
    let Some(session) = runtime.host.session.as_mut() else {
        return;
    };
    for event in events {
        match event {
            FrameInput::Pointer(event) => {
                session_call(|| session.pointer(event));
            }
            FrameInput::PointerMoves { event, history } => {
                session_call(|| session.pointer_moves(event, history.as_slice()));
            }
            FrameInput::Session(event) => {
                session_call(|| session.input(event));
            }
            FrameInput::DismissIme => {
                session_call(|| session.ime_dismissed());
            }
        }
    }
}

fn deliver_frame_input(
    runtime: &mut UiEngine,
    time: FrameTime,
    include_retry_input: bool,
) -> (bool, f64, Option<u64>) {
    let frame = runtime.host.input.begin_frame();
    let mut input_received_ns = frame.earliest_input_ns;
    if include_retry_input {
        crate::host::input::merge_earliest_ns(
            &mut input_received_ns,
            runtime.loop_state.surface.pending_present_input_ns.take(),
        );
    }
    if let Some(session) = runtime.host.session.as_mut() {
        session_call(|| session.prepare_frame_input(time));
    }
    if let Some(metrics) = frame.metrics {
        runtime.loop_state.surface.point_scale = metrics.device_pixel_ratio;
        if let Some(session) = runtime.host.session.as_mut() {
            session_call(|| session.metrics(&metrics));
        }
    }
    let gesture_started = Instant::now();
    let input_trace = tracing::debug_span!(target: "impasto::frame", "input").entered();
    if let Some(session) = runtime.host.session.as_mut() {
        for event in frame.events {
            if tracing::enabled!(target: "impasto::shell", tracing::Level::TRACE)
                && let FrameInput::Pointer(event) | FrameInput::PointerMoves { event, .. } = &event
            {
                tracing::trace!(
                    target: "impasto::shell",
                    kind = phase_name(event.phase),
                    x = event.x,
                    y = event.y,
                    "pointer"
                );
            }
            match event {
                FrameInput::Pointer(event) => {
                    session_call(|| session.pointer(event));
                }
                FrameInput::PointerMoves { event, history } => {
                    session_call(|| session.pointer_moves(event, history.as_slice()));
                }
                FrameInput::Session(event) => {
                    tracing::trace!(target: "impasto::shell", kind = input_kind(&event), "input");
                    session_call(|| session.input(event));
                }
                FrameInput::DismissIme => {
                    tracing::trace!(target: "impasto::shell", "ime dismissed");
                    session_call(|| session.ime_dismissed());
                }
            }
        }
    }
    let gesture_ms = gesture_started.elapsed().as_secs_f64() * 1000.0;
    drop(input_trace);
    (frame.paused, gesture_ms, input_received_ns)
}

struct SessionFrame {
    again: bool,
    leave: bool,
    reloads: Vec<String>,
    prefetches: Vec<String>,
    prefetch_cancels: Vec<String>,
    cache_clears: Vec<crate::session::ImageCacheScope>,
    census: Option<Arc<crate::semantics::ImageCensus>>,
    layers_changed: bool,
    scene_delta: Option<SceneDelta>,
    placements_changed: bool,
    drag_regions_changed: bool,
    phases: Option<FramePhases>,
    runtime_sample: Option<RuntimeSample>,
    layout_report: Option<String>,
    compositor_epoch: Option<u64>,
    prefetch_wait: bool,
}

fn aborted_session_frame() -> SessionFrame {
    SessionFrame {
        again: false,
        leave: false,
        reloads: Vec::new(),
        prefetches: Vec::new(),
        prefetch_cancels: Vec::new(),
        cache_clears: Vec::new(),
        census: None,
        layers_changed: false,
        scene_delta: None,
        placements_changed: false,
        drag_regions_changed: false,
        phases: None,
        runtime_sample: None,
        layout_report: None,
        compositor_epoch: None,
        prefetch_wait: false,
    }
}

fn run_session(
    runtime: &mut UiEngine,
    time: FrameTime,
    counters: bool,
    paused: bool,
    prefetch_generation: Option<u64>,
    schedule: &mut Option<ScheduleTiming>,
) -> Option<SessionFrame> {
    let session = runtime.host.session.as_mut()?;
    session.set_counters(counters);
    let framed = {
        let _trace = tracing::debug_span!(target: "impasto::frame", "session").entered();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match prefetch_generation {
            Some(_) => session.prefetch_compositor_window(time),
            None => session.frame(time),
        }))
    };
    let frame = match framed {
        Ok(output) => process_session_output(
            runtime,
            output,
            counters,
            paused,
            prefetch_generation,
            schedule,
        ),
        Err(_) => {
            tracing::error!(target: "impasto::script", "session call panicked");
            aborted_session_frame()
        }
    };
    if frame.leave {
        runtime.host.services.request_exit();
    }
    Some(frame)
}

fn apply_fault_overlay(
    session: &mut dyn crate::session::Session,
    faults: &[crate::session::ScriptFault],
) -> bool {
    #[cfg(debug_assertions)]
    {
        let Some(fault) = (crate::host::dev_channel::current().is_some())
            .then(|| faults.last())
            .flatten()
        else {
            return false;
        };
        let changed = session.set_dev_error(Some(crate::host::dev_channel::runtime_overlay(
            crate::session::DevErrorCategory::Runtime,
            "Script error",
            &fault.message,
            &fault.stack,
        )));
        if changed {
            tracing::error!(target: "impasto::script", "{}\n{}", fault.message, fault.stack);
        }
        changed
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (session, faults);
        false
    }
}

fn sample_runtime_metrics(runtime: &mut UiEngine, counters: bool) -> Option<RuntimeSample> {
    if !runtime.host.diagnostics.should_sample_runtime(counters) {
        return None;
    }
    runtime.host.diagnostics.last_runtime_sample = Some(Instant::now());
    let reads_runtime = runtime.host.diagnostics.reads_runtime();
    let reads_resources = runtime.host.diagnostics.reads_resources();
    let recording = runtime
        .host
        .diagnostics
        .telemetry
        .as_deref()
        .is_some_and(crate::host::diagnostics::DiagnosticsStore::recording);
    let session = runtime.host.session.as_deref()?;
    let needs_heap = reads_runtime || recording;
    let memory = needs_heap.then(|| session.js_memory_detail()).flatten();
    let sample = if counters {
        session.runtime_counters().map(|mut sample| {
            sample.heap_bytes = memory
                .and_then(|detail| usize::try_from(detail.memory_used_size).ok())
                .or(sample.heap_bytes);
            sample
        })
    } else {
        None
    };
    runtime
        .host
        .diagnostics
        .note_runtime_detail(reads_runtime, reads_resources, memory, session);
    sample
}

fn sync_layer_tree_output(
    runtime: &mut UiEngine,
    output: &mut FrameOutput,
) -> (bool, Option<SceneDelta>) {
    let Some(tree) = output.layers.take() else {
        return (false, None);
    };
    if runtime.host.diagnostics.dump_list {
        tracing::debug!(target: "impasto::render", "{}", layer_tree_line(&tree));
    }
    let scene_delta = output.scene_delta.take().filter(|delta| {
        runtime
            .host
            .latest
            .as_ref()
            .is_some_and(|old| old.epoch == delta.base_epoch)
    });
    let demand_changed = runtime
        .host
        .latest
        .as_ref()
        .is_some_and(|old| old.hidden_image_demands != tree.hidden_image_demands);
    let values_only = scene_delta
        .as_ref()
        .is_some_and(|delta| matches!(delta.changes, crate::scene::SceneChanges::LayerValues));
    if demand_changed || !values_only {
        let next_reqs: Arc<[(Arc<str>, bool)]> = tree.image_requirements().into();
        if let Some(service) = runtime.host.images.service.as_ref() {
            service.sync_active_animations(&next_reqs, runtime.loop_state.surface.point_scale);
        }
        runtime.host.images.requirements = next_reqs;
        runtime.loop_state.compositor.animated_effects = tree.has_animated_effects();
        runtime.loop_state.compositor.gpu_views = tree.has_gpu_views();
    }
    runtime.host.latest = Some(tree);
    (true, scene_delta)
}

fn evaluate_compositor_handoff(
    runtime: &UiEngine,
    paused: bool,
    leave: bool,
    faults: &[crate::session::ScriptFault],
    again: bool,
    prefetch_generation: Option<u64>,
    schedule: &mut Option<ScheduleTiming>,
) -> (Option<u64>, bool) {
    if paused || leave || !faults.is_empty() {
        return (None, false);
    }
    let Some(tree) = runtime.host.latest.as_ref() else {
        return (None, false);
    };
    if !again
        && !runtime.loop_state.compositor.animated_effects
        && !runtime.loop_state.compositor.gpu_views
        && prefetch_generation.is_none()
    {
        return (None, false);
    }
    let Some(session) = runtime.host.session.as_ref() else {
        return (None, false);
    };
    use crate::scene::CompositorBlockReason;
    let has_compositor_work = !tree.tracks.is_empty()
        || !tree.programs.is_empty()
        || runtime.loop_state.compositor.animated_effects
        || runtime.loop_state.compositor.gpu_views;
    let topology_ok = if !has_compositor_work || runtime.loop_state.compositor.enabled {
        Ok(())
    } else if matches!(runtime.graphics, RasterPort::Local(_)) {
        Err(CompositorBlockReason::SharedTopology)
    } else {
        Err(CompositorBlockReason::Disabled)
    };
    match session
        .compositor_eligibility(&tree.tracks)
        .and(topology_ok)
    {
        Ok(()) if has_compositor_work => (Some(runtime.loop_state.compositor.epoch), false),
        Ok(()) => (None, false),
        Err(reason) => {
            let prefetch_wait =
                matches!(reason, CompositorBlockReason::ListWindowNotSettled { .. });
            if let Some(schedule) = schedule.as_mut() {
                schedule.compositor_block = Some(reason);
            }
            tracing::event!(name: "compositor_deferred", target: "impasto::compositor",
                tracing::Level::DEBUG, trace_event = true, queue = "ui",
                status = reason.name(), node = reason.node(),
                active_tracks = tree.tracks.len());
            (None, prefetch_wait)
        }
    }
}

fn process_session_output(
    runtime: &mut UiEngine,
    mut output: FrameOutput,
    counters: bool,
    paused: bool,
    prefetch_generation: Option<u64>,
    schedule: &mut Option<ScheduleTiming>,
) -> SessionFrame {
    if let Some(session) = runtime.host.session.as_deref_mut() {
        runtime.host.diagnostics.note_session_output(
            session,
            &mut output,
            runtime.host.latest.as_ref(),
            runtime.loop_state.frame_number,
            schedule,
        );
    }
    let runtime_sample = sample_runtime_metrics(runtime, counters);
    let mut again = output.again;
    let leave = output.exit;
    let (faults, error_overlay) = if let Some(session) = runtime.host.session.as_deref_mut() {
        runtime
            .host
            .diagnostics
            .note_js_samples(session, runtime.loop_state.frame_number);
        if let Some(cursor) = session.take_cursor() {
            runtime.host.services.set_cursor(cursor);
        }
        let faults = session.take_faults();
        let error_overlay = apply_fault_overlay(session, &faults);
        (faults, error_overlay)
    } else {
        (Vec::new(), false)
    };
    let plan = fault_followup(runtime.host.diagnostics.diag_armed, &faults);
    runtime.host.diagnostics.diag_armed = plan.diag_armed;
    if plan.stop_again {
        again = false;
    }
    again |= error_overlay;
    if let Some(devtools) = runtime.host.diagnostics.telemetry.as_ref() {
        for fault in &faults {
            devtools.error(
                fault.source,
                &fault.message,
                (!fault.stack.is_empty()).then_some(fault.stack.as_str()),
                Some(runtime.loop_state.frame_number),
            );
        }
    }
    let (layers_changed, scene_delta) = sync_layer_tree_output(runtime, &mut output);
    if let (Some(schedule), Some(tree)) = (schedule.as_mut(), runtime.host.latest.as_deref()) {
        schedule.motion_digest = crate::host::timing::tree_motion_digest(tree);
    }
    let (compositor_epoch, prefetch_wait) = evaluate_compositor_handoff(
        runtime,
        paused,
        leave,
        &faults,
        again,
        prefetch_generation,
        schedule,
    );
    let (prefetches, prefetch_cancels, cache_clears) =
        if let Some(session) = runtime.host.session.as_mut() {
            (
                session.take_image_prefetches(),
                session.take_image_prefetch_cancels(),
                session.take_image_cache_clears(),
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
    if plan.arm_extra {
        arm(runtime);
    }
    let (placements_changed, drag_regions_changed) = apply_session_updates(runtime, &mut output);
    let reloads = std::mem::take(&mut output.reloads);
    let census = output.images.take();
    let phases = output.phases.take();
    let layout_report = output.layout_report.take();
    if let Some(devtools) = runtime.host.diagnostics.telemetry.as_ref()
        && let Some(report) = layout_report.as_deref()
    {
        devtools.set_layout_report(report);
    }
    SessionFrame {
        again,
        leave,
        reloads,
        prefetches,
        prefetch_cancels,
        cache_clears,
        census,
        layers_changed,
        scene_delta,
        placements_changed,
        drag_regions_changed,
        phases,
        runtime_sample,
        layout_report,
        compositor_epoch,
        prefetch_wait,
    }
}

fn phase_name(phase: crate::input::Phase) -> &'static str {
    match phase {
        crate::input::Phase::Down => "down",
        crate::input::Phase::Move => "move",
        crate::input::Phase::Up => "up",
        crate::input::Phase::Cancel => "cancel",
        crate::input::Phase::Wheel => "wheel",
        crate::input::Phase::Zoom => "zoom",
    }
}

fn input_kind(event: &crate::session::InputEvent) -> &'static str {
    match event {
        crate::session::InputEvent::Key(_)
        | crate::session::InputEvent::KeyUp(_)
        | crate::session::InputEvent::Back => "key",
        crate::session::InputEvent::Text(_) | crate::session::InputEvent::Paste { .. } => "text",
        crate::session::InputEvent::SetComposing(_)
        | crate::session::InputEvent::ClearComposing
        | crate::session::InputEvent::CommitComposing
        | crate::session::InputEvent::DismissIme(_)
        | crate::session::InputEvent::ImeAction { .. } => "ime",
        crate::session::InputEvent::Copy
        | crate::session::InputEvent::Cut
        | crate::session::InputEvent::SelectAll
        | crate::session::InputEvent::Edit(_)
        | crate::session::InputEvent::Replace { .. }
        | crate::session::InputEvent::ReplaceIme { .. } => "edit",
    }
}

fn apply_session_updates(runtime: &mut UiEngine, output: &mut FrameOutput) -> (bool, bool) {
    if let Some(text) = output.clipboard.take()
        && let Err(message) = runtime.host.registry.call(
            "Clipboard",
            "setString",
            &[crate::session::PluginValue::Str(text.clone())],
        )
        && !runtime.host.services.set_clipboard(&text)
    {
        tracing::error!(target: "impasto::shell", "{message}");
    }
    if let Some(update) = output.ime.take() {
        runtime.host.services.apply_ime(&update);
    }
    if let Some(patch) = output.semantics.take() {
        let started = Instant::now();
        let _trace = tracing::debug_span!(target: "impasto::frame", "accessibility").entered();
        let services = &*runtime.host.services;
        let projection = runtime
            .host
            .accessibility
            .semantics
            .get_or_insert_with(|| crate::host::semantics::Projection::new(patch.root));
        if let Some(nodes) = projection.apply(&patch, services.semantics_include_platform_views()) {
            services.semantics(nodes);
        }
        if let Some(phases) = &mut output.phases {
            phases.accessibility_ms += elapsed_ms(started);
        }
    }
    let mut placements_changed = false;
    if let Some(placements) = output.platform_views.take() {
        runtime.host.accessibility.platform_views = placements;
        placements_changed = true;
    }
    let mut drag_regions_changed = false;
    if let Some(regions) = output.window_drag_regions.take() {
        runtime.host.accessibility.window_drag_regions = regions;
        drag_regions_changed = true;
    }
    (placements_changed, drag_regions_changed)
}

fn handle_cache_clear(runtime: &mut UiEngine, scope: crate::session::ImageCacheScope) {
    use crate::session::ImageCacheScope;
    let clear_mem = matches!(scope, ImageCacheScope::Memory | ImageCacheScope::All);
    let clear_disk = matches!(scope, ImageCacheScope::Disk | ImageCacheScope::All);
    runtime.host.images.next_cache_clear_id =
        runtime.host.images.next_cache_clear_id.wrapping_add(1);
    let id = runtime.host.images.next_cache_clear_id;
    runtime.host.images.pending_cache_clears.insert(
        id,
        super::PendingCacheClear {
            scope,
            memory_done: !clear_mem,
            disk_done: !clear_disk,
        },
    );
    if clear_mem {
        if let Some(service) = runtime.host.images.service.as_ref() {
            service.clear_inactive_animations(&runtime.host.images.requirements);
        }
        runtime.update_raster(
            RasterEngine::clear_inactive_memory_images,
            move |runtime, ()| complete_cache_clear(runtime, id, true, false),
        );
    }
    if clear_disk {
        if let Some(service) = runtime.host.images.service.as_ref() {
            service.clear_disk_cache(id, scope);
        } else {
            complete_cache_clear(runtime, id, false, true);
        }
    }
}

pub(super) fn complete_cache_clear(runtime: &mut UiEngine, id: u64, memory: bool, disk: bool) {
    let Some(pending) = runtime.host.images.pending_cache_clears.get_mut(&id) else {
        return;
    };
    pending.memory_done |= memory;
    pending.disk_done |= disk;
    let scope = pending.scope;
    // The session resolves same-scope callbacks in submission order.
    while let Some((&id, pending)) = runtime
        .host
        .images
        .pending_cache_clears
        .iter()
        .find(|(_, pending)| pending.scope == scope)
    {
        if !pending.memory_done || !pending.disk_done {
            break;
        }
        runtime.host.images.pending_cache_clears.remove(&id);
        if let Some(session) = runtime.host.session.as_mut() {
            session_call(|| session.image_cache_cleared(scope));
            arm(runtime);
        }
    }
}

fn issue_list(report: &str) -> &str {
    report
        .strip_prefix("{\"issues\":")
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or("[]")
}

/// Writes `frame.json` once, then asks the host to leave. A missing directory
/// or a failed write is logged and not retried.
fn write_inspect(
    runtime: &mut UiEngine,
    tree: &crate::scene::LayerTree,
    timing: &FrameTiming,
    phases: &FramePhases,
    issues: &str,
) {
    if runtime.host.diagnostics.inspect_written {
        return;
    }
    let Some(dir) = runtime.host.diagnostics.inspect_dir.clone() else {
        return;
    };
    match crate::host::diagnostics::write_frame(&dir, tree, timing, Some(phases), issues) {
        Ok(()) => {
            runtime.host.diagnostics.inspect_written = true;
            runtime.host.services.inspect_finished();
        }
        Err(error) => {
            runtime.host.diagnostics.inspect_written = true;
            tracing::error!(target: "impasto::shell", %error, "inspect write failed");
        }
    }
}

pub(super) struct FaultPlan {
    pub(super) diag_armed: bool,
    pub(super) arm_extra: bool,
    pub(super) stop_again: bool,
}

pub(super) fn fault_followup(
    diag_armed: bool,
    faults: &[crate::session::ScriptFault],
) -> FaultPlan {
    if faults.is_empty() {
        return FaultPlan {
            diag_armed: false,
            arm_extra: false,
            stop_again: false,
        };
    }
    let held = faults
        .iter()
        .any(|fault| fault.source != "listener" && fault.source != "rejection");
    if !diag_armed {
        FaultPlan {
            diag_armed: true,
            arm_extra: true,
            stop_again: false,
        }
    } else {
        FaultPlan {
            diag_armed: true,
            arm_extra: false,
            stop_again: held,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use crate::session::FrameTime;

    use super::frame_schedule;
    use crate::host::diagnostics::telemetry::FrameTrigger;

    #[test]
    fn fps_listener_alone_enables_ui_schedule_timing() {
        let mut runtime = super::super::tests::runtime_with_pending_idle_gc();
        assert!(runtime.host.diagnostics.telemetry.is_none());
        assert!(runtime.host.diagnostics.listeners.is_empty());
        runtime.host.diagnostics.fps = Some(Arc::new(std::sync::Mutex::new(
            crate::host::timing::FpsReporter::new(),
        )));
        let schedule =
            frame_schedule(&runtime, FrameTime::at(16.0), Instant::now(), false, false).unwrap();
        assert_eq!(schedule.trigger, FrameTrigger::Wake);
    }
}

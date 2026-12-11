//! UI frame admission, input delivery, and handoff to the raster queue.

use std::sync::Arc;
use std::time::Instant;

use engine::scene::SceneDelta;
use engine::session::{FrameOutput, FramePhases, FrameTime, RuntimeSample};

use super::schedule_gpu_poll;
use super::{
    Acks, FramePipeline, FrameSubmission, Inbox, RasterCompletion, RasterHost, RasterPort,
    RunnerSlot, UiHost, arm, compositor_animation, elapsed_ms, end_frame, layer_tree_line,
    ms_to_ns, next_frame_number, raster_frame, refresh_wake, session_call, surface_cmds,
    target_present_ns,
};
use crate::diagnostics::telemetry::{FrameTrigger, ScheduleTiming, mono_ns, mono_ns_at};
use crate::error::BootError;
use crate::input::FrameInput;
use crate::timing::{FrameListener, FrameTiming};

pub(super) fn on_frame(
    runtime: &mut UiHost,
    time: FrameTime,
    from_vsync: bool,
    prefetch_generation: Option<u64>,
    acks: &Arc<Acks>,
) -> Result<bool, BootError> {
    let frame_started = Instant::now();
    let counters = runtime
        .telemetry
        .as_ref()
        .is_some_and(|hub| hub.collects_frames());
    let mut schedule = frame_schedule(runtime, time, frame_started, counters, from_vsync);
    if let Some(schedule) = schedule.as_mut()
        && prefetch_generation.is_some()
    {
        schedule.trigger = FrameTrigger::Prefetch;
    }
    let interacting = runtime.interaction.is_some() || runtime.input.has_pointer_activity();
    let depth = runtime.frames.depth(interacting);
    let raster_admitted = prefetch_generation.is_some() || runtime.frames.has_room(depth);
    if !raster_admitted && (depth == 1 || runtime.input.is_paused()) {
        note_admission_failure(runtime, schedule, time.interval_ms, "queue_full");
        return Ok(end_frame(runtime, false, false));
    }
    if prefetch_generation.is_none() && runtime.try_surface {
        surface_cmds::retry(runtime, acks)?;
    }
    if runtime.active_surface.is_none() {
        note_admission_failure(runtime, schedule, time.interval_ms, "no_surface");
        return Ok(abort_prepared_frame(runtime, prefetch_generation));
    }
    runtime.frame_number = next_frame_number();
    let capture_frame = schedule.and_then(|schedule| {
        runtime
            .telemetry
            .as_ref()?
            .track_frame(schedule.ui_start_ns)
    });
    let frame_span = tracing::info_span!(
        target: "impasto::frame",
        "frame",
        frame = runtime.frame_number,
        surface = runtime.active_surface.map(|id| id.0),
        interaction = runtime.interaction,
        queue = "ui",
        topology = runtime.queue_placement,
        vsync_ms = time.vsync_ms,
        target_ms = time.target_ms
    );
    let entered = frame_span.enter();
    if from_vsync {
        let vsync_us = ms_to_ns(time.mono_ms) / 1_000;
        tracing::debug!(target: "impasto::frame", id = runtime.frame_number, vsync_us, "Impasto frame");
    } else {
        tracing::debug!(target: "impasto::frame", id = runtime.frame_number, "Impasto frame");
    }
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    if let Some(session) = runtime.session.as_mut() {
        let tracks_repaints = runtime
            .telemetry
            .as_deref()
            .is_some_and(crate::diagnostics::TelemetryHub::tracks_repaints);
        session.begin_repaint_frame(tracks_repaints, runtime.frame_number);
        if tracks_repaints && let Some(schedule) = schedule.as_mut() {
            schedule.repainted_view_count = Some(0);
        }
    }
    let (paused, gesture_ms) = deliver_frame_input(runtime, time);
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
        let scale = runtime.point_scale;
        let bucket = crate::images::scale_bucket(scale);
        if let Some(service) = runtime.image_service.as_ref() {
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
        sample_gpu: runtime
            .telemetry
            .as_ref()
            .is_some_and(|hub| hub.collects_gpu()),
        revision: runtime.revision,
        surface: runtime.active_surface,
        interaction: runtime.interaction,
        number: runtime.frame_number,
        time,
        frame_started,
        ui_work: frame_started.elapsed(),
        interacting,
        schedule,
        telemetry: runtime.telemetry.clone().filter(|_| counters),
        runtime_sample,
        session_ms: elapsed_ms(session_started),
        gesture_ms,
        phases: phases.unwrap_or_default(),
        layout_report,
        measure: runtime.shaper.borrow_mut().take_shape_stats(),
        scale: runtime.point_scale,
        paused,
        again,
        tree: runtime.latest.clone(),
        scene_delta,
        requirements: Arc::clone(&runtime.image_requirements),
        image_observations: {
            let mut observations = Vec::new();
            if let Some(session) = runtime.session.as_ref() {
                session_call(|| observations = session.image_observations());
            }
            observations
        },
        platform_views: Arc::clone(&runtime.platform_views),
        placements_changed,
        layers_changed,
        reloads,
        census,
        hub: runtime.hub.clone(),
        compositor_epoch,
        compositor_frame: false,
        animated_effects: runtime.animated_effects,
        gpu_views: runtime.gpu_views,
    };
    drop(entered);
    if let Some(schedule) = submission.schedule.as_mut() {
        schedule.ui_done_ns = mono_ns();
    }
    super::idle_gc::note_frame_activity(
        runtime,
        Instant::now(),
        again || compositor_epoch.is_some() || runtime.compositor_generation.is_some(),
    );
    if let Some(generation) = prefetch_generation {
        note_prefetch(&submission);
        if prefetch_wait && !leave && !placements_changed && submission.reloads.is_empty() {
            compositor_animation::defer_window(runtime, generation);
            return Ok(false);
        }
        if !leave
            && runtime.compositor_mode.publish_window(
                generation,
                runtime.compositor_epoch,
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
    let result = submit_frame(runtime, submission, raster_admitted);
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    if result.is_ok() && raster_admitted {
        refresh_inspector(runtime);
    }
    result
}

fn abort_prepared_frame(runtime: &mut UiHost, generation: Option<u64>) -> bool {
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
    crate::timing::record_frame(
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

#[cfg(any(debug_assertions, feature = "devtools-server"))]
fn refresh_inspector(runtime: &mut UiHost) {
    let (Some(hub), Some(session)) = (&runtime.telemetry, &runtime.session) else {
        return;
    };
    let (layers, geometry) = session
        .inspector_revision()
        .unwrap_or((runtime.frame_number, 0));
    let revision = (runtime.revision, layers, geometry);
    match hub.inspector_refresh_delay(revision) {
        Some(delay) if delay.is_zero() => {
            let _span =
                tracing::debug_span!(target: "impasto::frame", "inspector_snapshot").entered();
            hub.refresh_inspector(revision, || session.inspector_snapshot());
        }
        Some(delay) if !runtime.inspector_refresh_pending => {
            runtime.inspector_refresh_pending = true;
            let inbox = Arc::downgrade(&runtime.inbox);
            runtime.wake.runner.post_delayed(
                delay,
                Box::new(move || {
                    if let Some(inbox) = inbox.upgrade() {
                        inbox.complete(Box::new(|runtime| {
                            runtime.inspector_refresh_pending = false;
                            refresh_inspector(runtime);
                            Ok(false)
                        }));
                    }
                }),
            );
        }
        _ => {}
    }
}

fn raster_needed(runtime: &UiHost, submission: &FrameSubmission) -> bool {
    submission.layers_changed
        || submission.placements_changed
        || !submission.reloads.is_empty()
        || submission.census.is_some()
        || submission.again
        || submission.animated_effects
        || submission.gpu_views
        || runtime.raster_dirty
        || runtime.present_retry_at.is_some()
        || runtime.frames.pending.is_some()
}

fn submit_frame(
    runtime: &mut UiHost,
    submission: FrameSubmission,
    raster_admitted: bool,
) -> Result<bool, BootError> {
    let observations: std::collections::HashSet<_> = submission
        .image_observations
        .iter()
        .map(|observation| (observation.node, observation.generation))
        .collect();
    let new_observation = !observations.is_subset(&runtime.image_observations);
    runtime.image_observations = observations;
    if !raster_needed(runtime, &submission) {
        if !submission.image_observations.is_empty()
            && (std::mem::take(&mut runtime.image_status_dirty) || new_observation)
        {
            let observations = submission.image_observations;
            let scale = submission.scale;
            runtime.update_raster(
                move |graphics| super::raster_host::image_statuses(graphics, observations, scale),
                |runtime, results| {
                    if let Some(session) = runtime.session.as_mut()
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
    let again = submission.again;
    let compositor_epoch = submission.compositor_epoch;
    if !raster_admitted {
        skipped_frame("checkpoint_deferred");
        runtime.frames.keep_latest(submission);
        return Ok(end_frame(runtime, false, false));
    }
    runtime.raster_dirty = false;
    runtime.image_status_dirty = false;
    let submission = if runtime.frames.pending.is_some() {
        runtime.frames.keep_latest(submission);
        if let Some(pending) = runtime.frames.pending.take() {
            *pending
        } else {
            return Err(BootError::Panicked);
        }
    } else {
        submission
    };
    let rate = if matches!(runtime.graphics, RasterPort::Local(_)) {
        super::ui_frame_rate(runtime)
    } else {
        crate::FrameRateHint::Display
    };
    match &mut runtime.graphics {
        RasterPort::Local(graphics) => {
            let completion = raster_frame(graphics, submission, false, || {
                if let Some(token) = runtime.scheduler.prepare_next() {
                    runtime.vsync.request_frame_with_rate(token, rate);
                }
            });
            finish_raster_frame(runtime, completion, false)
        }
        RasterPort::Remote(slot) => {
            let first_tree = runtime.queue_placement == "ui-boot" && submission.tree.is_some();
            post_raster_frame(slot, &runtime.inbox, &mut runtime.frames, submission)?;
            runtime.handoff_ready |= first_tree;
            Ok(end_frame(
                runtime,
                compositor_epoch.is_none()
                    && again
                    && runtime.frames.in_flight
                        < runtime.frames.depth(
                            runtime.interaction.is_some() || runtime.input.has_pointer_activity(),
                        ),
                false,
            ))
        }
    }
}

fn post_raster_frame(
    slot: &Arc<RunnerSlot<RasterHost>>,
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
    runtime: &UiHost,
    schedule: Option<ScheduleTiming>,
    budget_ms: f64,
    reason: &'static str,
) {
    skipped_frame(reason);
    if let (Some(hub), Some(mut schedule)) = (&runtime.telemetry, schedule)
        && hub.collects_frames()
    {
        schedule.ui_done_ns = mono_ns();
        schedule.skip_reason = Some(reason);
        hub.push_frame(crate::diagnostics::FrameSample {
            number: next_frame_number(),
            at_ms: crate::timing::mono_ms(),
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
    runtime: &mut UiHost,
    completion: Result<RasterCompletion, BootError>,
    split: bool,
) -> Result<bool, BootError> {
    let waiting = split && runtime.frames.complete();
    let completion = completion?;
    if let (Some(fps), Some(timing)) = (&runtime.fps, &completion.output.timing) {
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
        raster_work,
        image_results,
    } = completion;
    if split && submission.revision == runtime.revision {
        runtime.frames.observe(
            submission.time.interval_ms,
            (submission.ui_work + raster_work).as_secs_f64() * 1_000.0,
            submission.again && output.shown,
            submission.interacting
                || runtime.interaction.is_some()
                || runtime.input.has_pointer_activity(),
        );
    }
    if !activated && output.gpu_pending {
        schedule_gpu_poll(runtime);
    }
    if let Some(timing) = output.timing {
        for listener in &mut runtime.listeners {
            listener.on_frame(&timing, &submission.phases);
        }
        if runtime.inspect_dir.is_none()
            && let Some(dir) = &runtime.inspect
            && let Err(error) =
                crate::timing::write_inspect(dir, &timing, submission.tree.as_deref())
        {
            tracing::warn!(target: "impasto::shell", %error, "inspect write failed");
        }
        if (submission.revision == runtime.revision || output.stop)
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
        runtime.services.request_exit();
        return Ok(end_frame(runtime, false, true));
    }
    if submission.revision != runtime.revision
        || surface.is_some_and(|id| !runtime.inbox.admits_surface(id))
    {
        if waiting && !runtime.input.is_paused() {
            arm(runtime);
        }
        return Ok(false);
    }
    runtime.active_surface = surface.filter(|&id| runtime.inbox.admits_surface(id));
    let delivered_images = !image_results.is_empty() && runtime.session.is_some();
    if let Some(session) = runtime.session.as_mut() {
        for (observation, status) in image_results {
            session_call(|| session.image_status(observation, status));
        }
    }
    runtime.present_retry_at = retry_at;
    if output.again || output.gpu_pending || retry_at.is_some() {
        runtime.raster_dirty = true;
    }
    if output.shown {
        if submission.interaction == runtime.interaction {
            runtime.interaction = None;
        }
        runtime.busy.arm();
        if let Some(surface) = surface {
            let views = submission.platform_views;
            let changed =
                runtime
                    .published_views
                    .as_ref()
                    .map_or(!views.is_empty(), |(id, prior)| {
                        (*id == surface && !Arc::ptr_eq(prior, &views))
                            || (*id != surface && !views.is_empty())
                    });
            if changed {
                runtime.services.platform_views(surface, &views);
                runtime.published_views = Some((surface, views));
            }
        }
    }
    if activated {
        return Ok(false);
    }
    if split
        && !waiting
        && !runtime.input.is_paused()
        && runtime.frames.in_flight
            < runtime
                .frames
                .depth(runtime.interaction.is_some() || runtime.input.has_pointer_activity())
        && runtime.frames.pending.as_ref().is_some_and(|pending| {
            runtime.interaction.is_none() || pending.interaction == runtime.interaction
        })
        && let Some(pending) = runtime.frames.pending.take()
        && pending.revision == runtime.revision
        && let RasterPort::Remote(slot) = &runtime.graphics
    {
        post_raster_frame(slot, &runtime.inbox, &mut runtime.frames, *pending)?;
    }
    let again = (waiting || output.again || delivered_images || runtime.frames.pending.is_some())
        && !runtime.input.is_paused();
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
    runtime: &UiHost,
    time: FrameTime,
    frame_started: Instant,
    counters: bool,
    from_vsync: bool,
) -> Option<ScheduleTiming> {
    let inspect = runtime.inspect.is_some() || runtime.inspect_dir.is_some();
    let has_frame_listeners = !runtime.listeners.is_empty() || runtime.fps.is_some();
    (counters || inspect || has_frame_listeners).then(|| {
        let ui_start_ns = mono_ns_at(frame_started);
        // FrameTime::mono_ms was stamped when the callback posted to the
        // inbox. Use that runner's elapsed time so custom epochs also work.
        let vsync_ns = from_vsync.then(|| {
            let queued_ms = (runtime.wake.runner.monotonic_ms() - time.mono_ms).max(0.0);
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
            topology: Some(runtime.queue_placement),
            in_flight_depth: u32::try_from(runtime.frames.in_flight).ok(),
            budget_ns: ms_to_ns(time.interval_ms),
            ..ScheduleTiming::default()
        }
    })
}

fn deliver_frame_input(runtime: &mut UiHost, time: FrameTime) -> (bool, f64) {
    let frame = runtime.input.begin_frame();
    if let Some(session) = runtime.session.as_mut() {
        session_call(|| session.prepare_frame_input(time));
    }
    if let Some(metrics) = frame.metrics {
        runtime.point_scale = metrics.device_pixel_ratio;
        if let Some(session) = runtime.session.as_mut() {
            session_call(|| session.metrics(&metrics));
        }
    }
    let gesture_started = Instant::now();
    let input_trace = tracing::debug_span!(target: "impasto::frame", "input").entered();
    if let Some(session) = runtime.session.as_mut() {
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
    (frame.paused, gesture_ms)
}

struct SessionFrame {
    again: bool,
    leave: bool,
    reloads: Vec<String>,
    prefetches: Vec<String>,
    prefetch_cancels: Vec<String>,
    cache_clears: Vec<engine::session::ImageCacheScope>,
    census: Option<Arc<engine::semantics::ImageCensus>>,
    layers_changed: bool,
    scene_delta: Option<SceneDelta>,
    placements_changed: bool,
    phases: Option<FramePhases>,
    runtime_sample: Option<RuntimeSample>,
    layout_report: Option<String>,
    compositor_epoch: Option<u64>,
    prefetch_wait: bool,
}

fn run_session(
    runtime: &mut UiHost,
    time: FrameTime,
    counters: bool,
    paused: bool,
    prefetch_generation: Option<u64>,
    schedule: &mut Option<ScheduleTiming>,
) -> Option<SessionFrame> {
    let mut leave = false;
    let mut again;
    let mut reloads = Vec::new();
    let mut prefetches = Vec::new();
    let mut prefetch_cancels = Vec::new();
    let mut cache_clears = Vec::new();
    let mut census = None;
    let mut layers_changed = false;
    let mut scene_delta = None;
    let mut placements_changed = false;
    let mut phases = None;
    let mut runtime_sample = None;
    let mut layout_report = None;
    let mut compositor_epoch = None;
    let mut prefetch_wait = false;
    let session = runtime.session.as_mut()?;
    session.set_counters(counters);
    let framed = {
        let _trace = tracing::debug_span!(target: "impasto::frame", "session").entered();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match prefetch_generation {
            Some(_) => session.prefetch_compositor_window(time),
            None => session.frame(time),
        }))
    };
    match framed {
        Ok(mut output) => {
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            if let Some(hub) = runtime.telemetry.as_ref() {
                if let (Some(schedule), Some(batch)) = (schedule.as_mut(), &output.repaints) {
                    schedule.repainted_view_count =
                        Some(u32::try_from(batch.total_repainted_views).unwrap_or(u32::MAX));
                }
                hub.note_repaints(output.repaints.take(), session.take_picked_view());
                if let Some(tree) = output.layers.as_ref().or(runtime.latest.as_ref()) {
                    hub.note_layers(runtime.frame_number, tree);
                }
            }
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            let reads_runtime = runtime
                .telemetry
                .as_deref()
                .is_some_and(crate::diagnostics::TelemetryHub::reads_runtime);
            #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
            let reads_runtime = false;
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            let reads_resources = runtime
                .telemetry
                .as_deref()
                .is_some_and(crate::diagnostics::TelemetryHub::reads_resources);
            #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
            let reads_resources = false;
            if (counters || reads_runtime || reads_resources)
                && runtime
                    .last_runtime_sample
                    .is_none_or(|last| last.elapsed() >= std::time::Duration::from_secs(1))
            {
                runtime.last_runtime_sample = Some(Instant::now());
                let recording = runtime
                    .telemetry
                    .as_deref()
                    .is_some_and(crate::diagnostics::TelemetryHub::recording);
                let needs_heap = reads_runtime || recording;
                let memory = needs_heap.then(|| session.js_memory_detail()).flatten();
                if counters {
                    runtime_sample = session.runtime_counters().map(|mut sample| {
                        sample.heap_bytes = memory
                            .and_then(|detail| usize::try_from(detail.memory_used_size).ok())
                            .or(sample.heap_bytes);
                        sample
                    });
                }
                #[cfg(any(debug_assertions, feature = "devtools-server"))]
                if let Some(hub) = &runtime.telemetry {
                    use crate::diagnostics::remote_runtime;
                    if reads_runtime && let Some(detail) = memory {
                        hub.note_runtime(serde_json::json!({"kind": "memory", "detail": remote_runtime::memory(detail)}));
                    }
                    if reads_resources && let Some(snapshot) = session.js_resources_snapshot() {
                        hub.note_resources(serde_json::json!({"kind": "async", "detail": remote_runtime::resources(snapshot)}));
                    }
                }
            }
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            if let Some(hub) = &runtime.telemetry {
                hub.note_js_samples(runtime.frame_number, session.take_js_stack_samples());
            }
            if let Some(cursor) = session.take_cursor() {
                runtime.services.set_cursor(cursor);
            }
            again = output.again;
            leave = output.exit;
            let faults = session.take_faults();
            #[cfg(debug_assertions)]
            let error_overlay = if crate::dev_channel::current().is_some()
                && let Some(fault) = faults.last()
            {
                let changed = session.set_dev_error(Some(crate::dev_channel::runtime_overlay(
                    engine::tree::DevErrorCategory::Runtime,
                    "Script error",
                    &fault.message,
                    &fault.stack,
                )));
                if changed {
                    tracing::error!(target: "impasto::script", "{}\n{}", fault.message, fault.stack);
                }
                changed
            } else {
                false
            };
            #[cfg(not(debug_assertions))]
            let error_overlay = false;
            let plan = fault_followup(runtime.diag_armed, &faults);
            runtime.diag_armed = plan.diag_armed;
            if plan.stop_again {
                again = false;
            }
            again |= error_overlay;
            if let Some(hub) = runtime.hub.as_ref() {
                for fault in &faults {
                    hub.error(
                        fault.source,
                        &fault.message,
                        (!fault.stack.is_empty()).then_some(fault.stack.as_str()),
                        Some(runtime.frame_number),
                    );
                }
            }
            if let Some(tree) = output.layers.take() {
                if runtime.dump_list {
                    tracing::debug!(
                        target: "impasto::render",
                        "{}",
                        layer_tree_line(&tree)
                    );
                }
                scene_delta = output.scene_delta.take().filter(|delta| {
                    runtime
                        .latest
                        .as_ref()
                        .is_some_and(|old| old.epoch == delta.base_epoch)
                });
                let demand_changed = runtime
                    .latest
                    .as_ref()
                    .is_some_and(|old| old.hidden_image_demands != tree.hidden_image_demands);
                if demand_changed
                    || scene_delta.as_ref().is_none_or(|delta| {
                        !matches!(delta.changes, engine::scene::SceneChanges::LayerValues)
                    })
                {
                    let next_reqs: Arc<[(Arc<str>, bool)]> = tree.image_requirements().into();
                    if let Some(service) = runtime.image_service.as_ref() {
                        service.sync_active_animations(&next_reqs, runtime.point_scale);
                    }
                    runtime.image_requirements = next_reqs;
                    runtime.animated_effects = tree.has_animated_effects();
                    runtime.gpu_views = tree.has_gpu_views();
                }
                runtime.latest = Some(tree);
                layers_changed = true;
            }
            if !paused
                && !leave
                && faults.is_empty()
                && let Some(tree) = runtime.latest.as_ref()
                && (again
                    || runtime.animated_effects
                    || runtime.gpu_views
                    || prefetch_generation.is_some())
            {
                use engine::scene::CompositorBlockReason;
                let has_compositor_work =
                    !tree.tracks.is_empty() || runtime.animated_effects || runtime.gpu_views;
                let eligible = session.compositor_eligibility(&tree.tracks).and({
                    if !has_compositor_work || runtime.compositor_enabled {
                        Ok(())
                    } else if matches!(runtime.graphics, RasterPort::Local(_)) {
                        Err(CompositorBlockReason::SharedTopology)
                    } else {
                        Err(CompositorBlockReason::Disabled)
                    }
                });
                match eligible {
                    Ok(()) if has_compositor_work => {
                        compositor_epoch = Some(runtime.compositor_epoch);
                    }
                    Ok(()) => {}
                    Err(reason) => {
                        prefetch_wait =
                            matches!(reason, CompositorBlockReason::ListWindowNotSettled { .. });
                        if let Some(schedule) = schedule.as_mut() {
                            schedule.compositor_block = Some(reason);
                        }
                        tracing::event!(name: "compositor_deferred", target: "impasto::compositor",
                            tracing::Level::DEBUG, trace_event = true, queue = "ui",
                            status = reason.name(), node = reason.node(),
                            active_tracks = tree.tracks.len());
                    }
                }
            }
            prefetches = session.take_image_prefetches();
            prefetch_cancels = session.take_image_prefetch_cancels();
            cache_clears = session.take_image_cache_clears();
            if plan.arm_extra {
                arm(runtime);
            }
            placements_changed = apply_session_updates(runtime, &mut output);
            reloads = std::mem::take(&mut output.reloads);
            census = output.images.take();
            phases = output.phases.take();
            layout_report = output.layout_report.take();
            if let Some(hub) = runtime.hub.as_ref()
                && let Some(report) = layout_report.as_deref()
            {
                hub.set_layout_report(report);
            }
        }
        Err(_) => {
            tracing::error!(
                target: "impasto::script",
                "session call panicked"
            );
            again = false;
        }
    }
    if leave {
        runtime.services.request_exit();
    }
    Some(SessionFrame {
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
        phases,
        runtime_sample,
        layout_report,
        compositor_epoch,
        prefetch_wait,
    })
}

fn phase_name(phase: engine::input::Phase) -> &'static str {
    match phase {
        engine::input::Phase::Down => "down",
        engine::input::Phase::Move => "move",
        engine::input::Phase::Up => "up",
        engine::input::Phase::Cancel => "cancel",
        engine::input::Phase::Wheel => "wheel",
        engine::input::Phase::Zoom => "zoom",
    }
}

fn input_kind(event: &engine::session::InputEvent) -> &'static str {
    match event {
        engine::session::InputEvent::Key(_)
        | engine::session::InputEvent::KeyUp(_)
        | engine::session::InputEvent::Back => "key",
        engine::session::InputEvent::Text(_) | engine::session::InputEvent::Paste { .. } => "text",
        engine::session::InputEvent::Composing(_)
        | engine::session::InputEvent::DismissIme(_)
        | engine::session::InputEvent::ImeAction { .. } => "ime",
        engine::session::InputEvent::Copy
        | engine::session::InputEvent::Cut
        | engine::session::InputEvent::SelectAll
        | engine::session::InputEvent::Edit(_)
        | engine::session::InputEvent::Replace { .. }
        | engine::session::InputEvent::ReplaceIme { .. } => "edit",
    }
}

fn apply_session_updates(runtime: &mut UiHost, output: &mut FrameOutput) -> bool {
    if let Some(text) = output.clipboard.take()
        && let Err(message) = runtime.registry.call(
            "Clipboard",
            "setString",
            &[engine::session::PluginValue::Str(text.clone())],
        )
        && !runtime.services.set_clipboard(&text)
    {
        tracing::error!(target: "impasto::shell", "{message}");
    }
    if let Some(update) = output.ime.take() {
        runtime.services.apply_ime(&update);
    }
    if let Some(patch) = output.semantics.take() {
        let started = Instant::now();
        let _trace = tracing::debug_span!(target: "impasto::frame", "accessibility").entered();
        let services = &*runtime.services;
        let projection = runtime
            .semantics
            .get_or_insert_with(|| crate::semantics::Projection::new(patch.root));
        if let Some(nodes) = projection.apply(&patch, services.semantics_include_platform_views()) {
            services.semantics(nodes);
        }
        if let Some(phases) = &mut output.phases {
            phases.accessibility_ms += elapsed_ms(started);
        }
    }
    if let Some(placements) = output.platform_views.take() {
        runtime.platform_views = placements;
        return true;
    }
    false
}

fn handle_cache_clear(runtime: &mut UiHost, scope: engine::session::ImageCacheScope) {
    use engine::session::ImageCacheScope;
    let clear_mem = matches!(scope, ImageCacheScope::Memory | ImageCacheScope::All);
    let clear_disk = matches!(scope, ImageCacheScope::Disk | ImageCacheScope::All);
    runtime.next_cache_clear_id = runtime.next_cache_clear_id.wrapping_add(1);
    let id = runtime.next_cache_clear_id;
    runtime.pending_cache_clears.insert(
        id,
        super::PendingCacheClear {
            scope,
            memory_done: !clear_mem,
            disk_done: !clear_disk,
        },
    );
    if clear_mem {
        if let Some(service) = runtime.image_service.as_ref() {
            service.clear_inactive_animations(&runtime.image_requirements);
        }
        runtime.update_raster(
            |graphics| {
                let sources = graphics.images.clear_inactive_memory_sources();
                let mut raster = graphics.raster.borrow_mut();
                for source in sources {
                    raster.forget_texture(&source);
                }
            },
            move |runtime, ()| complete_cache_clear(runtime, id, true, false),
        );
    }
    if clear_disk {
        if let Some(service) = runtime.image_service.as_ref() {
            service.clear_disk_cache(id, scope);
        } else {
            complete_cache_clear(runtime, id, false, true);
        }
    }
}

pub(super) fn complete_cache_clear(runtime: &mut UiHost, id: u64, memory: bool, disk: bool) {
    let Some(pending) = runtime.pending_cache_clears.get_mut(&id) else {
        return;
    };
    pending.memory_done |= memory;
    pending.disk_done |= disk;
    let scope = pending.scope;
    // The session resolves same-scope callbacks in submission order.
    while let Some((&id, pending)) = runtime
        .pending_cache_clears
        .iter()
        .find(|(_, pending)| pending.scope == scope)
    {
        if !pending.memory_done || !pending.disk_done {
            break;
        }
        runtime.pending_cache_clears.remove(&id);
        if let Some(session) = runtime.session.as_mut() {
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
    runtime: &mut UiHost,
    tree: &engine::scene::LayerTree,
    timing: &FrameTiming,
    phases: &FramePhases,
    issues: &str,
) {
    if runtime.inspect_written {
        return;
    }
    let Some(dir) = runtime.inspect_dir.clone() else {
        return;
    };
    match crate::diagnostics::write_frame(&dir, tree, timing, Some(phases), issues) {
        Ok(()) => {
            runtime.inspect_written = true;
            runtime.services.inspect_finished();
        }
        Err(error) => {
            runtime.inspect_written = true;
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
    faults: &[engine::session::ScriptFault],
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
    use super::*;

    #[test]
    fn fps_listener_alone_enables_ui_schedule_timing() {
        let mut runtime = super::super::tests::runtime_with_pending_idle_gc();
        assert!(runtime.telemetry.is_none());
        assert!(runtime.listeners.is_empty());
        runtime.fps = Some(Arc::new(std::sync::Mutex::new(
            crate::timing::FpsReporter::new(),
        )));
        let schedule =
            frame_schedule(&runtime, FrameTime::at(16.0), Instant::now(), false, false).unwrap();
        assert_eq!(schedule.trigger, FrameTrigger::Wake);
    }
}

//! Frame execution pipeline: script turn, layout settle, driver ticks, recording, and assembly.

use super::*;

impl JsSession {
    pub(super) fn run_script_stage(
        &mut self,
        host: &Host,
        inner: &Inner,
        time: impasto::session::FrameTime,
    ) -> Result<ScriptStageTiming, FrameHold> {
        let script_started = std::time::Instant::now();
        let _script_trace = tracing::debug_span!(target: "impasto::script", "script").entered();
        if let Err(error) = host.commit_pending() {
            return Err(FrameHold::Frame(error.to_string()));
        }
        let input_sync_layout_ms = inner.marks.sync_layout_ms.get();
        let mut io_ms = 0.0;
        let mut job_checkpoints_ms = [0.; 4];
        let mut cleanup_ms = 0.0;
        let mut flush_before_callbacks_ms = 0.0;
        let mut flush_after_callbacks_ms = 0.0;

        let stamp = std::time::Instant::now();
        let motion_span = tracing::trace_span!(target: "impasto::script", "motion_tick").entered();
        let mut tree = inner.tree.borrow_mut();
        let trace_enabled = tracing::enabled!(target: "impasto::layout", tracing::Level::DEBUG)
            || inner.trace.get()
            || inner.counters.get();
        inner.marks.trace_enabled.set(trace_enabled);
        tree.trace_text_probes(trace_enabled);
        tree.prepare_sync_stats();
        inner.ime.borrow_mut().sync_editor(&mut tree);
        if inner.reduce_motion.get() {
            tree.finish_motions_with(impasto::ui::motion::MotionEndReason::ReducedMotion);
        } else {
            tree.tick_motions(time.target_ms);
        }
        tree.sync_scroll_offsets();
        let mut notices = tree.tick(time.vsync_ms);
        notices.extend(tree.take_scroll_notices());
        drop(tree);
        drop(motion_span);
        let motion_ms = elapsed_ms(stamp);

        let paused = inner.paused.get();
        // Flush any pre-frame microtasks queued by between-frame I/O events under the previous
        // frame clock before advancing the clock for this frame's gestures and timers.
        if let Err(message) =
            drain_job_checkpoint_if_pending(host, &inner.marks, &mut job_checkpoints_ms[0], 0)
        {
            return Err(FrameHold::Frame(message));
        }
        host.set_clock_f64(time.mono_ms);

        let mut dispatch_ms = 0.;
        if let Err(message) = measure_script(&inner.marks, &mut dispatch_ms, || {
            let _dispatch_span =
                tracing::trace_span!(target: "impasto::script", "dispatch_gestures").entered();
            dispatch_gestures(host, notices)
        }) {
            return Err(FrameHold::Frame(message));
        }
        if let Err(message) =
            drain_job_checkpoint(host, &inner.marks, &mut job_checkpoints_ms[0], 0)
        {
            return Err(FrameHold::Frame(message));
        }

        measure_script(&inner.marks, &mut io_ms, || {
            let _span = tracing::trace_span!(target: "impasto::script", "local_io").entered();
            if !paused {
                for message in deliver_errors(host) {
                    self.note_script_error(message);
                }
            }
            self.vm.drain_local_io();
        });
        if let Err(message) =
            drain_job_checkpoint_if_pending(host, &inner.marks, &mut job_checkpoints_ms[0], 0)
        {
            return Err(FrameHold::Frame(message));
        }

        let mut timer_ms = 0.;
        measure_script(&inner.marks, &mut timer_ms, || {
            let _timer_span = tracing::trace_span!(target: "impasto::script", "timers").entered();
            if let Err(message) = host.fire_timers() {
                self.note_script_error(message);
            }
        });
        if let Err(message) =
            drain_job_checkpoint(host, &inner.marks, &mut job_checkpoints_ms[1], 1)
        {
            return Err(FrameHold::Frame(message));
        }

        let mut raf_ms = 0.;
        measure_script(&inner.marks, &mut raf_ms, || {
            let _raf_span = tracing::trace_span!(target: "impasto::script", "raf").entered();
            if let Err(message) = host.fire_raf() {
                self.note_script_error(message);
            }
        });
        if let Err(message) =
            drain_job_checkpoint(host, &inner.marks, &mut job_checkpoints_ms[2], 2)
        {
            return Err(FrameHold::Frame(message));
        }

        // Settle completed/interrupted native timelines into JS Promises (zero JS cost if empty).
        if let Err(message) = host.settle_timelines() {
            self.note_script_error(message);
        }
        if let Err(message) =
            drain_job_checkpoint_if_pending(host, &inner.marks, &mut job_checkpoints_ms[2], 2)
        {
            return Err(FrameHold::Frame(message));
        }
        // Consume the tree's legacy completion queue even without JavaScript listeners.
        drop(inner.tree.borrow_mut().take_motion_end_events());
        // Frame listeners can read the graph updated by input, timers, and rAF.
        {
            let _trace = tracing::debug_span!(target: "impasto::script", "reactive").entered();
            if let Err(error) = measure_script(&inner.marks, &mut flush_before_callbacks_ms, || {
                self.run_reactive()
            }) {
                return Err(FrameHold::Frame(error));
            }
        }

        let frame_dt_ms = if paused {
            self.last_frame_mono_ms = None;
            time.interval_ms
        } else {
            let elapsed = self
                .last_frame_mono_ms
                .map(|previous| time.mono_ms - previous)
                .filter(|dt| dt.is_finite() && *dt > 0.0)
                .unwrap_or(time.interval_ms);
            self.last_frame_mono_ms = Some(time.mono_ms);
            elapsed
        };
        let mut callback_ms = 0.;
        if let Err(message) = measure_script(&inner.marks, &mut callback_ms, || {
            let _trace =
                tracing::debug_span!(target: "impasto::script", "frame_callbacks").entered();
            host.frame(time.target_ms, frame_dt_ms)
        }) {
            return Err(FrameHold::Frame(message));
        }
        if let Err(message) =
            drain_job_checkpoint(host, &inner.marks, &mut job_checkpoints_ms[3], 3)
        {
            return Err(FrameHold::Frame(message));
        }

        // Commit frame listeners' signal writes before layout reads the tree.
        {
            let _trace = tracing::debug_span!(target: "impasto::script", "reactive_post").entered();
            if let Err(error) = measure_script(&inner.marks, &mut flush_after_callbacks_ms, || {
                self.run_reactive()
            }) {
                return Err(FrameHold::Frame(error));
            }
        }
        measure_script(&inner.marks, &mut cleanup_ms, || {
            let _span = tracing::trace_span!(target: "impasto::script", "sweep_detached").entered();
            sweep_detached(host);
            if let Err(message) = host.settle_timelines() {
                self.note_script_error(message);
            }
        });
        if host.jobs_pending() {
            if let Err(message) =
                drain_job_checkpoint_if_pending(host, &inner.marks, &mut job_checkpoints_ms[3], 3)
            {
                return Err(FrameHold::Frame(message));
            }
            let _trace =
                tracing::debug_span!(target: "impasto::script", "reactive_post_settle").entered();
            if let Err(error) = measure_script(&inner.marks, &mut flush_after_callbacks_ms, || {
                self.run_reactive()
            }) {
                return Err(FrameHold::Frame(error));
            }
        }
        let script_ms = elapsed_ms(script_started);
        let script_sync_layout_ms = inner.marks.sync_layout_ms.get() - input_sync_layout_ms;
        Ok(ScriptStageTiming {
            paused,
            input_sync_layout_ms,
            motion_ms,
            dispatch_ms,
            io_ms,
            timer_ms,
            raf_ms,
            callback_ms,
            job_checkpoints_ms,
            flush_before_callbacks_ms,
            flush_after_callbacks_ms,
            cleanup_ms,
            script_ms,
            script_sync_layout_ms,
        })
    }

    pub(super) fn settle_frame_layout(
        &mut self,
        host: &Host,
        inner: &Inner,
        paused: bool,
    ) -> Result<LayoutSettleOutcome, FrameHold> {
        let mut style_flush_ms = 0.0;
        let mut layout_cb_sync_ms = 0.0;
        let before_layout = self.layout_notified_epoch;
        if let Err(message) = self.settle_styles_and_layout(&mut style_flush_ms, "layout") {
            return Err(FrameHold::Layout(message));
        }
        inner.tree.borrow_mut().sync_scroll_offsets();
        let (mut driver_ms, list_ops) =
            self.settle_drivers_and_lists(host, inner, &mut style_flush_ms)?;

        let layout_epoch = || {
            let tree = inner.tree.borrow();
            tree.has_layout().then(|| tree.layout_geometry_epoch())
        };
        let layout_due = || {
            host.observes_layout()
                && layout_epoch().is_some_and(|epoch| Some(epoch) != before_layout)
        };
        let mut sent_layout = false;
        let mut layout_cb_ms = 0.0;
        if layout_due() {
            sent_layout = true;
            let _trace =
                tracing::debug_span!(target: "impasto::script", "layout_callbacks").entered();
            let callback_started = std::time::Instant::now();
            let sync_before = inner.marks.sync_layout_ms.get();
            if let Err(message) = host.layout() {
                return Err(FrameHold::Frame(message));
            }
            // Layout listeners may schedule a further update for this frame.
            if let Err(error) = self.run_reactive() {
                return Err(FrameHold::Frame(error));
            }
            layout_cb_ms = elapsed_ms(callback_started);
            layout_cb_sync_ms += inner.marks.sync_layout_ms.get() - sync_before;
        }
        if let Err(message) =
            self.settle_styles_and_layout(&mut style_flush_ms, "layout_after_callbacks")
        {
            return Err(FrameHold::Layout(message));
        }

        let driver_started = std::time::Instant::now();
        let sync_before = inner.marks.sync_layout_ms.get();
        let thresholds = inner.tree.borrow_mut().update_scroll_thresholds();
        if thresholds.is_empty() {
            driver_ms += elapsed_ms(driver_started);
        } else {
            for (id, active) in thresholds {
                if let Err(message) = host.scroll_threshold(id, active) {
                    self.note_script_error(message);
                }
            }
            if let Err(error) = self.run_reactive() {
                return Err(FrameHold::Frame(error));
            }
            driver_ms +=
                elapsed_ms(driver_started) - (inner.marks.sync_layout_ms.get() - sync_before);
            match self.settle_styles_and_layout(&mut style_flush_ms, "layout_after_thresholds") {
                Err(message) => return Err(FrameHold::Layout(message)),
                Ok(true) if !sent_layout && layout_due() => {
                    let started = std::time::Instant::now();
                    let sync_before = inner.marks.sync_layout_ms.get();
                    if let Err(error) = host.layout().and_then(|()| self.run_reactive()) {
                        return Err(FrameHold::Frame(error));
                    }
                    layout_cb_ms += elapsed_ms(started);
                    layout_cb_sync_ms += inner.marks.sync_layout_ms.get() - sync_before;
                    if let Err(message) =
                        self.settle_styles_and_layout(&mut style_flush_ms, "layout_after_callbacks")
                    {
                        return Err(FrameHold::Layout(message));
                    }
                }
                _ => {}
            }
        }

        {
            let mut tree = inner.tree.borrow_mut();
            if let Err(error) = tree.solve_post_layout_constraints() {
                let message = error.to_string();
                drop(tree);
                return Err(FrameHold::Layout(message));
            }
        }
        let changes = inner.tree.borrow_mut().take_rect_changes();
        if !changes.is_empty() {
            if let Err(message) = host
                .rect_changes(&changes)
                .and_then(|()| self.run_reactive())
            {
                return Err(FrameHold::Frame(message));
            }
            match self.settle_styles_and_layout(&mut style_flush_ms, "layout_after_rect_changes") {
                Ok(true) => {}
                Ok(false) => {
                    let result = inner.tree.borrow_mut().solve_post_layout_constraints();
                    if let Err(error) = result {
                        return Err(FrameHold::Layout(error.to_string()));
                    }
                }
                Err(message) => return Err(FrameHold::Layout(message)),
            }
        }

        if layout_epoch() != before_layout || inner.tree.borrow().hover_needs_refresh() {
            let driver_started = std::time::Instant::now();
            let sync_before = inner.marks.sync_layout_ms.get();
            let hover_gestures = inner.tree.borrow_mut().refresh_hover();
            if hover_gestures.is_empty() {
                driver_ms += elapsed_ms(driver_started);
            } else {
                if let Err(message) = dispatch_gestures(host, hover_gestures) {
                    self.note_script_error(message);
                }
                if let Err(error) = self.run_reactive() {
                    return Err(FrameHold::Frame(error));
                }
                driver_ms +=
                    elapsed_ms(driver_started) - (inner.marks.sync_layout_ms.get() - sync_before);
                if let Err(message) =
                    self.settle_styles_and_layout(&mut style_flush_ms, "layout_after_hover")
                {
                    return Err(FrameHold::Layout(message));
                }
            }
        }

        self.layout_notified_epoch = layout_epoch();
        {
            let mut tree = inner.tree.borrow_mut();
            inner.driver_frame.set(tree.drivers.wants_frame(&tree));
            if tree.motion_active() || self.prefetching_list {
                tree.with_drivers(|drivers, tree| drivers.refresh_compositor_windows(tree));
            }
        }
        let canvas_stats = if paused {
            CanvasStats::default()
        } else {
            let _trace = tracing::debug_span!(target: "impasto::canvas", "canvas").entered();
            paint(host)
        };
        if let Some(message) = host.scene_fault() {
            return Err(FrameHold::Frame(message));
        }
        Ok(LayoutSettleOutcome {
            style_flush_ms,
            driver_ms,
            layout_cb_ms,
            layout_cb_sync_ms,
            list_ops,
            canvas_stats,
        })
    }

    pub(super) fn settle_drivers_and_lists(
        &mut self,
        host: &Host,
        inner: &Inner,
        style_flush_ms: &mut f64,
    ) -> Result<(f64, u32), FrameHold> {
        let _driver_trace =
            tracing::debug_span!(target: "impasto::layout", "list_driver").entered();
        let driver_started = std::time::Instant::now();
        let sync_before = inner.marks.sync_layout_ms.get();
        const MAX_LIST_ROUNDS: usize = 4;
        let mut list_ops = 0_u32;
        let driver_events = driver::collect_driver_tick(inner);
        if !driver_events.is_empty() {
            if let Err(message) = host.driver_batch(&driver_events) {
                self.note_script_error(message);
            }
            if let Err(message) = self.run_reactive() {
                return Err(FrameHold::Frame(message));
            }
            if let Err(message) =
                self.settle_styles_and_layout(style_flush_ms, "layout_after_drivers")
            {
                return Err(FrameHold::Layout(message));
            }
        }
        for _ in 0..MAX_LIST_ROUNDS {
            let batches = inner
                .tree
                .borrow_mut()
                .with_drivers(|drivers, tree| drivers.tick_lists(tree));
            if batches.is_empty() {
                break;
            }
            for batch in &batches {
                list_ops =
                    list_ops.saturating_add(impasto::ui::cast::u32_from_usize(batch.binds.len()));
            }
            if let Err(message) = host.bind_lists(&batches) {
                inner.tree.borrow_mut().with_drivers(|drivers, tree| {
                    drivers.hide_failed_list_binds(tree, &batches);
                });
                self.note_script_error(message);
                break;
            }
            if let Err(message) = self.run_reactive() {
                return Err(FrameHold::Frame(message));
            }
            if let Err(message) =
                self.settle_styles_and_layout(style_flush_ms, "layout_after_lists")
            {
                return Err(FrameHold::Layout(message));
            }
        }
        let driver_ms =
            elapsed_ms(driver_started) - (inner.marks.sync_layout_ms.get() - sync_before);
        Ok((driver_ms, list_ops))
    }

    pub(super) fn record_and_snapshot(&mut self, inner: &Inner) -> RecordSnapshot {
        let mut tree = inner.tree.borrow_mut();
        tree.advance_overlay();
        let record_started = std::time::Instant::now();
        if tree.needs_paint() {
            let _trace =
                tracing::debug_span!(target: "impasto::render::record", "record_layers").entered();
            match tree.record_layers() {
                Ok(()) => self.note_record_ok(),
                Err(error) => {
                    let message = error.to_string();
                    self.note_record_err(&message);
                }
            }
            tracing::debug!(
                target: "impasto::render::record",
                visits = tree.layer_record_visits(),
                ops = tree.picture_writes(),
                "record_work"
            );
            tree.clear_paint();
        }
        // Fresh overflow findings go to the log as warnings; the
        // devtools layout page reads the full report on demand.
        for issue in tree.take_layout_issues() {
            tracing::warn!(
                target: "impasto::layout",
                axis = issue.axis.name(),
                parent = issue.parent.to_raw(),
                parent_size = issue.parent_size,
                used = issue.used,
                excess = issue.excess,
                child = issue.worst_child.to_raw(),
                "overflow"
            );
        }
        let record_ms = elapsed_ms(record_started);
        let epoch = tree.layer_epoch();
        let layers = if epoch != self.layer_epoch {
            self.layer_epoch = epoch;
            let _trace =
                tracing::debug_span!(target: "impasto::render::record", "publish_layer_tree")
                    .entered();
            Some(Arc::new(tree.layer_tree()))
        } else {
            None
        };
        let scene_delta = tree.take_scene_delta();
        let repaints = tree.take_repaints();
        let generation = tree.image_generation();
        let images = if generation != self.image_generation {
            self.image_generation = generation;
            Some(Arc::new(tree.image_census()))
        } else {
            None
        };
        let layout_report = tree.debug_scan_enabled().then(|| tree.layout_issues_json());
        let semantics_started = std::time::Instant::now();
        let semantics_span = tracing::debug_span!(target: "impasto::layout", "semantics").entered();
        let semantics = tree.semantics_patch();
        drop(semantics_span);
        let semantics_ms = elapsed_ms(semantics_started);
        let platform_views_started = std::time::Instant::now();
        let placements = tree.platform_views();
        let platform_views = if self.platform_views.as_ref() == placements.as_slice() {
            None
        } else {
            self.platform_views = placements.into();
            Some(Arc::clone(&self.platform_views))
        };
        let platform_views_ms = elapsed_ms(platform_views_started);
        let window_drag_regions = if tree.window_drag_regions_enabled() {
            let regions = tree.window_drag_regions();
            if self.window_drag_regions.as_ref() == regions.as_slice() {
                None
            } else {
                self.window_drag_regions = regions.into();
                Some(Arc::clone(&self.window_drag_regions))
            }
        } else {
            None
        };
        let semantics_mode = tree.semantics_mode();
        let semantics_nodes = tree.semantics_count();
        let (layout_ms, sync_ms) = tree.layout_timing();
        let (sync_visited, sync_synced) = tree.sync_stats();
        let scroll_paint_updates = tree.take_scroll_paint_updates();
        let layout_trace = tree.take_layout_trace();
        let style_resolves = tree.take_style_resolves();
        let repaint_boundaries_dirtied = tree.take_repaint_boundaries_dirtied();
        if let Some(trigger) = layout_trace.root_trigger {
            let node = trigger.node.map_or(0, NodeId::to_raw);
            if let Some(rect) = trigger.node.and_then(|id| tree.rect(id).ok()) {
                tracing::debug!(
                    target: "impasto::layout",
                    cause = %trigger.cause,
                    node,
                    x = rect.x,
                    y = rect.y,
                    w = rect.w,
                    h = rect.h,
                    "root_layout_trigger"
                );
            } else {
                tracing::debug!(
                    target: "impasto::layout",
                    cause = %trigger.cause,
                    node,
                    "root_layout_trigger"
                );
            }
        }
        inner.ime.borrow_mut().sync_editor(&mut tree);
        drop(tree);
        self.vm.record_stack_samples();
        RecordSnapshot {
            layers,
            scene_delta,
            repaints,
            images,
            layout_report,
            semantics,
            platform_views,
            window_drag_regions,
            record_ms,
            semantics_ms,
            platform_views_ms,
            semantics_mode,
            semantics_nodes,
            layout_ms,
            sync_ms,
            sync_visited,
            sync_synced,
            scroll_paint_updates,
            layout_trace,
            style_resolves,
            repaint_boundaries_dirtied,
        }
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "JavaScript f64 trace metrics convert to integer microsecond trace fields"
    )]
    pub(super) fn assemble_frame_output(
        &mut self,
        host: &Host,
        inner: &Inner,
        script: ScriptStageTiming,
        settled: LayoutSettleOutcome,
        snapshot: RecordSnapshot,
    ) -> impasto::session::FrameOutput {
        let trace = impasto::session::FrameTrace {
            nodes_created: inner.marks.nodes_created.take(),
            ffi_batches: 0,
            ffi_calls: inner.marks.ffi_calls.take(),
            mutation_ms: inner.marks.mutation_time.get().as_secs_f64() * 1000.0,
            sync_layout_ms: inner.marks.sync_layout_ms.get(),
            sync_layout_work_ms: inner.marks.sync_layout_work_ms.get(),
            sync_layout_count: inner.marks.sync_layout_count.get(),
            style_resolves: snapshot.style_resolves,
            repaint_boundaries_dirtied: snapshot.repaint_boundaries_dirtied,
            laywork_ms: snapshot.layout_trace.laywork_ms,
            layout_passes: snapshot.layout_trace.passes,
            root_layouts: snapshot.layout_trace.root_layouts,
            local_layouts: snapshot.layout_trace.local_layouts,
            same_text_layouts: snapshot.layout_trace.same_text_layouts,
            list_ops: settled.list_ops,
            text_reused: snapshot.layout_trace.text_reused,
            text_shaped: snapshot.layout_trace.text_shaped,
            layout_cause: snapshot.layout_trace.cause.name(),
            pointers: inner.marks.pointers.take(),
            keys: inner.marks.keys.take(),
            edits: inner.marks.edits.take(),
            ime: inner.marks.ime.take(),
            scrolls: inner.marks.scrolls.take(),
            focus: inner.marks.focus.take(),
            blur: inner.marks.blur.take(),
            gestures: inner.marks.gestures.take(),
            updates: host.take_reactive_updates(),
            sets: inner.marks.sets.take(),
            canvas_record_ms: settled.canvas_stats.record_ms,
            canvas_prepare_ms: settled.canvas_stats.prepare_ms,
            canvas_ops: settled.canvas_stats.ops,
            canvas_segments: settled.canvas_stats.segments,
            canvas_redraws: settled.canvas_stats.redraws,
            canvas_callbacks: settled.canvas_stats.callbacks,
            canvas_preparations: settled.canvas_stats.preparations,
            canvas_reused: settled.canvas_stats.reused,
        };
        tracing::debug!(
            target: "impasto::layout",
            roots = trace.root_layouts,
            local = trace.local_layouts,
            same_text = trace.same_text_layouts,
            pointer = trace.pointers,
            updates = trace.updates,
            sets = trace.sets,
            list_ops = trace.list_ops,
            draw = trace.canvas_callbacks,
            prepare = trace.canvas_preparations,
            commit = trace.canvas_redraws,
            "frame_work"
        );
        if snapshot.layout_trace.passes != 0 || snapshot.sync_visited != 0 {
            tracing::debug!(
                target: "impasto::layout",
                taffy_us = snapshot.layout_ms * 1000.0,
                sync_us = snapshot.sync_ms * 1000.0,
                hits = snapshot.layout_trace.cache_hits,
                misses = snapshot.layout_trace.cache_misses,
                shaped = snapshot.layout_trace.text_shaped,
                checked = snapshot.sync_visited,
                synced = snapshot.sync_synced,
                "layout_work"
            );
        }
        if snapshot.scroll_paint_updates != 0 {
            tracing::debug!(
                target: "impasto::layout",
                changes = snapshot.scroll_paint_updates,
                "scroll_work"
            );
        }
        let probes = snapshot.layout_trace.text_probes;
        if !probes.check_time.is_zero() {
            tracing::debug!(
                target: "impasto::layout",
                check_us = probes.check_time.as_micros() as u64,
                measure_us = probes.measure_time.as_micros() as u64,
                queries = probes.queries,
                intrinsic = probes.intrinsic,
                repeat = probes.repeated,
                hit = probes.cache_hits,
                miss = probes.cache_misses,
                "text_probes"
            );
        }
        if inner.marks.mutation_calls.get() != 0 {
            tracing::debug!(
                target: "impasto::script",
                mutations = inner.marks.mutation_calls.get(),
                equal = inner.marks.mutation_equal.get(),
                mutation_us = inner.marks.mutation_time.get().as_micros() as u64,
                text = inner.marks.text_writes.get(),
                "script_work"
            );
        }
        if inner.trace.get() {
            tracing::info!(
                target: "impasto::script",
                script_us = ((script.script_ms + settled.layout_cb_ms) * 1000.0).round() as u64,
                updates = trace.updates,
                sets = trace.sets,
                text_writes = inner.marks.text_writes.get(),
                text_probe_us = probes.check_time.as_micros() as u64,
                text_measure_us = probes.measure_time.as_micros() as u64,
                text_queries = probes.queries,
                text_intrinsic = probes.intrinsic,
                text_queries_repeated = probes.repeated,
                measure_hits = probes.cache_hits,
                measure_misses = probes.cache_misses,
                "frame"
            );
        }
        inner.marks.reset_trace();
        let again = self.wants_frame();
        impasto::session::FrameOutput {
            layers: snapshot.layers,
            scene_delta: snapshot.scene_delta,
            again,
            ime: self.take_ime(),
            semantics: snapshot.semantics,
            platform_views: snapshot.platform_views,
            window_drag_regions: snapshot.window_drag_regions,
            reloads: self.take_reloads(),
            clipboard: self.take_clipboard(),
            exit: self.take_exit(),
            images: snapshot.images,
            phases: Some(impasto::session::FramePhases {
                script_ms: script.script_ms,
                layout_ms: snapshot.layout_ms,
                layout_cb_ms: settled.layout_cb_ms,
                layout_cb_sync_ms: settled.layout_cb_sync_ms,
                style_flush_ms: settled.style_flush_ms,
                driver_ms: settled.driver_ms,
                sync_ms: snapshot.sync_ms,
                record_ms: snapshot.record_ms,
                semantics_ms: snapshot.semantics_ms,
                platform_views_ms: snapshot.platform_views_ms,
                accessibility_ms: 0.0,
                semantics_mode: snapshot.semantics_mode,
                semantics_nodes: snapshot.semantics_nodes,
                script: impasto::session::ScriptPhases {
                    motion_ms: script.motion_ms,
                    dispatch_ms: script.dispatch_ms,
                    timer_ms: script.timer_ms,
                    raf_ms: script.raf_ms,
                    callback_ms: script.callback_ms,
                    flush_ms: script.flush_before_callbacks_ms + script.flush_after_callbacks_ms,
                    flush_before_callbacks_ms: script.flush_before_callbacks_ms,
                    io_ms: script.io_ms,
                    microtask_ms: script.job_checkpoints_ms.iter().sum(),
                    job_checkpoints_ms: script.job_checkpoints_ms,
                    cleanup_ms: script.cleanup_ms,
                    input_sync_layout_ms: script.input_sync_layout_ms,
                    script_sync_layout_ms: script.script_sync_layout_ms,
                },
                trace,
            }),
            layout_report: snapshot.layout_report,
            repaints: snapshot.repaints,
        }
    }
}

pub(super) struct ScriptStageTiming {
    pub(super) paused: bool,
    input_sync_layout_ms: f64,
    motion_ms: f64,
    dispatch_ms: f64,
    io_ms: f64,
    timer_ms: f64,
    raf_ms: f64,
    callback_ms: f64,
    job_checkpoints_ms: [f64; 4],
    flush_before_callbacks_ms: f64,
    flush_after_callbacks_ms: f64,
    cleanup_ms: f64,
    script_ms: f64,
    script_sync_layout_ms: f64,
}

pub(super) struct LayoutSettleOutcome {
    style_flush_ms: f64,
    driver_ms: f64,
    layout_cb_ms: f64,
    layout_cb_sync_ms: f64,
    list_ops: u32,
    canvas_stats: CanvasStats,
}

pub(super) struct RecordSnapshot {
    layers: Option<Arc<impasto::ui::scene::LayerTree>>,
    scene_delta: Option<impasto::ui::scene::SceneDelta>,
    repaints: Option<impasto::ui::tree::FrameRepaintBatch>,
    images: Option<Arc<impasto::ui::semantics::ImageCensus>>,
    layout_report: Option<String>,
    semantics: Option<impasto::ui::semantics::SemanticsPatch>,
    platform_views: Option<Arc<[impasto::ui::tree::PlatformViewPlacement]>>,
    window_drag_regions: Option<Arc<[impasto::ui::tree::WindowDragRegion]>>,
    record_ms: f64,
    semantics_ms: f64,
    platform_views_ms: f64,
    semantics_mode: impasto::ui::semantics::SemanticsMode,
    semantics_nodes: u32,
    layout_ms: f64,
    sync_ms: f64,
    sync_visited: u32,
    sync_synced: u32,
    scroll_paint_updates: u32,
    layout_trace: impasto::ui::tree::LayoutTrace,
    style_resolves: u32,
    repaint_boundaries_dirtied: u32,
}

pub(super) fn drain_job_checkpoint(
    host: &Host,
    marks: &FrameMarks,
    slot: &mut f64,
    checkpoint: u8,
) -> Result<(), String> {
    measure_script(marks, slot, || {
        let _span =
            tracing::trace_span!(target: "impasto::script", "drain_jobs", checkpoint).entered();
        host.drain_jobs()
    })
}

pub(super) fn drain_job_checkpoint_if_pending(
    host: &Host,
    marks: &FrameMarks,
    slot: &mut f64,
    checkpoint: u8,
) -> Result<(), String> {
    if !host.jobs_pending() {
        return Ok(());
    }
    drain_job_checkpoint(host, marks, slot, checkpoint)
}

pub(super) enum FrameHold {
    Frame(String),
    Layout(String),
}

impl FrameHold {
    pub(super) fn into_output(self, session: &mut JsSession) -> impasto::session::FrameOutput {
        match self {
            Self::Frame(message) => session.hold_frame(message),
            Self::Layout(message) => session.hold_layout(message),
        }
    }
}

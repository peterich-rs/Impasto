//! Per-frame durations. Recording them does not change the frame.

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTiming {
    pub number: u64,
    pub vsync_ms: f64,
    pub target_ms: f64,
    /// Wall time from UI start through present return.
    pub work_ms: f64,
    pub schedule: crate::diagnostics::telemetry::ScheduleTiming,
    pub raster: raster::SubmitStats,
    pub gpu: raster::GpuSample,
    pub runtime: Option<engine::session::RuntimeSample>,
    pub session_ms: f64,
    pub gesture_ms: f64,
    pub script_ms: f64,
    pub layout_ms: f64,
    pub layout_cb_ms: f64,
    pub sync_ms: f64,
    pub record_ms: f64,
    pub semantics_ms: f64,
    pub platform_views_ms: f64,
    pub accessibility_ms: f64,
    pub semantics_mode: engine::semantics::SemanticsMode,
    pub semantics_nodes: u32,
    pub submit_ms: f64,
    pub present_ms: f64,
    pub presented: bool,
    pub present_error: Option<raster::Status>,
    pub shapes_built: u32,
    pub shapes_measure_hit: u32,
    pub shapes_measure_miss: u32,
    pub shapes_paint_hit: u32,
    pub shapes_paint_miss: u32,
    pub atlas_hits: u32,
    pub picture_rebuilt: u32,
    pub picture_reused: u32,
    pub layer_count: u32,
    /// Vsync interval used for [`FrameTiming::over_budget`].
    pub interval_ms: f64,
    /// Live engine cache entries after the submit: atlas_entries, pictures,
    /// textures.
    pub atlas_entries: u32,
    pub pictures: u32,
    pub textures: u32,
}

impl FrameTiming {
    pub fn ui_over_budget(self) -> bool {
        let ui = self.schedule.ui_ms();
        self.interval_ms > 0.0
            && !self.schedule.compositor_only
            && if self.schedule.is_split_pipeline() {
                ui > self.interval_ms
            } else {
                self.work_ms > self.interval_ms && ui >= self.schedule.raster_ms()
            }
    }

    pub fn raster_over_budget(self) -> bool {
        let raster = self.schedule.raster_ms();
        self.interval_ms > 0.0
            && if self.schedule.is_split_pipeline() {
                raster > self.interval_ms
            } else {
                self.work_ms > self.interval_ms
                    && (self.schedule.compositor_only || raster > self.schedule.ui_ms())
            }
    }

    pub fn over_budget(self) -> bool {
        if self.schedule.is_split_pipeline() {
            self.ui_over_budget() || self.raster_over_budget()
        } else {
            self.interval_ms > 0.0 && self.work_ms.max(self.schedule.e2e_ms()) > self.interval_ms
        }
    }
}

/// Receives one finished frame. It does not start clocks.
pub trait FrameListener {
    fn on_frame(&mut self, timing: &FrameTiming, phases: &engine::session::FramePhases);
}

/// Rising and falling edge of a boolean that stays true across frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Streak {
    active: bool,
    frames: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreakStep {
    Idle,
    Enter,
    Stay,
    Leave { frames: u32 },
}

impl Streak {
    fn observe(&mut self, hot: bool) -> StreakStep {
        if hot {
            self.frames = self.frames.saturating_add(1);
            if self.active {
                StreakStep::Stay
            } else {
                self.active = true;
                StreakStep::Enter
            }
        } else if self.active {
            let frames = self.frames;
            self.active = false;
            self.frames = 0;
            StreakStep::Leave { frames }
        } else {
            StreakStep::Idle
        }
    }
}

/// Logs the edge when a frame crosses the vsync budget, and when it returns.
#[derive(Default)]
pub struct BudgetEdge {
    over: Streak,
}

impl FrameListener for BudgetEdge {
    fn on_frame(&mut self, timing: &FrameTiming, phases: &engine::session::FramePhases) {
        match self.over.observe(timing.over_budget()) {
            StreakStep::Enter => log_over_budget(timing, phases),
            StreakStep::Leave { frames } => {
                tracing::info!(
                    target: "impasto::render",
                    frames_over = frames,
                    "frame back under budget"
                );
            }
            StreakStep::Stay | StreakStep::Idle => {}
        }
    }
}

fn log_over_budget(timing: &FrameTiming, phases: &engine::session::FramePhases) {
    let cause = phases.trace.layout_cause;
    let passes = phases.trace.layout_passes;
    let shaped = phases.trace.text_shaped;
    let scrolls = phases.trace.scrolls;
    let rebuilt = timing.picture_rebuilt;
    if script_dominates(timing) {
        let script = &phases.script;
        tracing::warn!(
            target: "impasto::render",
            session_ms = timing.session_ms,
            gesture_ms = timing.gesture_ms,
            script_ms = timing.script_ms,
            layout_ms = timing.layout_ms,
            record_ms = timing.record_ms,
            submit_ms = timing.submit_ms,
            present_ms = timing.present_ms,
            work_ms = timing.work_ms,
            budget_ms = timing.interval_ms,
            layout_cause = cause,
            layout_passes = passes,
            text_shaped = shaped,
            picture_rebuilt = rebuilt,
            scrolls,
            shapes_built = timing.shapes_built,
            atlas_hits = timing.atlas_hits,
            measure_hit = timing.shapes_measure_hit,
            measure_miss = timing.shapes_measure_miss,
            paint_hit = timing.shapes_paint_hit,
            paint_miss = timing.shapes_paint_miss,
            motion_ms = script.motion_ms,
            dispatch_ms = script.dispatch_ms,
            timer_ms = script.timer_ms,
            raf_ms = script.raf_ms,
            callback_ms = script.callback_ms,
            flush_ms = script.flush_ms,
            "frame over budget"
        );
    } else {
        tracing::warn!(
            target: "impasto::render",
            session_ms = timing.session_ms,
            gesture_ms = timing.gesture_ms,
            script_ms = timing.script_ms,
            layout_ms = timing.layout_ms,
            record_ms = timing.record_ms,
            submit_ms = timing.submit_ms,
            present_ms = timing.present_ms,
            work_ms = timing.work_ms,
            budget_ms = timing.interval_ms,
            layout_cause = cause,
            layout_passes = passes,
            text_shaped = shaped,
            picture_rebuilt = rebuilt,
            scrolls,
            shapes_built = timing.shapes_built,
            atlas_hits = timing.atlas_hits,
            measure_hit = timing.shapes_measure_hit,
            measure_miss = timing.shapes_measure_miss,
            paint_hit = timing.shapes_paint_hit,
            paint_miss = timing.shapes_paint_miss,
            "frame over budget"
        );
    }
}

fn script_dominates(timing: &FrameTiming) -> bool {
    let script = timing.script_ms;
    script > timing.gesture_ms
        && script > timing.layout_ms
        && script > timing.record_ms
        && script > timing.submit_ms
        && script > timing.present_ms
}

/// Edges for work that can stay under the vsync budget and still be wasteful.
#[derive(Default)]
pub struct WorkEdge {
    shaping: Streak,
    pictures: Streak,
}

impl FrameListener for WorkEdge {
    fn on_frame(&mut self, timing: &FrameTiming, phases: &engine::session::FramePhases) {
        match self.shaping.observe(phases.trace.text_shaped > 0) {
            StreakStep::Enter => {
                tracing::info!(
                    target: "impasto::render::text",
                    text_shaped = phases.trace.text_shaped,
                    text_reused = phases.trace.text_reused,
                    layout_cause = phases.trace.layout_cause,
                    layout_passes = phases.trace.layout_passes,
                    "text shaping"
                );
            }
            StreakStep::Leave { frames } => {
                tracing::info!(target: "impasto::render::text", frames, "text shaping stopped");
            }
            StreakStep::Stay | StreakStep::Idle => {}
        }
        match self.pictures.observe(timing.picture_rebuilt > 0) {
            StreakStep::Enter => {
                tracing::info!(
                    target: "impasto::render::picture",
                    picture_rebuilt = timing.picture_rebuilt,
                    picture_reused = timing.picture_reused,
                    layer_count = timing.layer_count,
                    "picture rebuild"
                );
            }
            StreakStep::Leave { frames } => {
                tracing::info!(
                    target: "impasto::render::picture",
                    frames,
                    "picture rebuild stopped"
                );
            }
            StreakStep::Stay | StreakStep::Idle => {}
        }
    }
}

/// Copies a frame into the telemetry hub on the owning raster queue.
pub(crate) fn record_frame(
    hub: &crate::diagnostics::TelemetryHub,
    timing: &FrameTiming,
    phases: &engine::session::FramePhases,
) {
    hub.push_frame(crate::diagnostics::FrameSample {
        seq: 0,
        changed_at: 0,
        repainted_view_count: timing.schedule.repainted_view_count,
        schedule: timing.schedule,
        raster: timing.raster,
        gpu: timing.gpu,
        gpu_timing: None,
        updates: phases.trace.updates,
        sets: phases.trace.sets,
        runtime: timing.runtime,
        number: timing.number,
        at_ms: if timing.schedule.present_done_ns > 0 {
            timing.schedule.present_done_ns as f64 / 1_000_000.0
        } else {
            mono_ms()
        },
        work_ms: timing.work_ms,
        budget_ms: timing.interval_ms,
        session_ms: timing.session_ms,
        gesture_ms: timing.gesture_ms,
        script_ms: timing.script_ms,
        layout_ms: timing.layout_ms,
        record_ms: timing.record_ms,
        submit_ms: timing.submit_ms,
        present_ms: timing.present_ms,
        presented: timing.presented,
        present_error: timing.present_error,
        layers: timing.layer_count,
        atlas_entries: timing.atlas_entries,
        pictures: timing.pictures,
        textures: timing.textures,
        shapes_built: timing.shapes_built,
        shapes_measure_hit: timing.shapes_measure_hit,
        shapes_measure_miss: timing.shapes_measure_miss,
        shapes_paint_hit: timing.shapes_paint_hit,
        shapes_paint_miss: timing.shapes_paint_miss,
        atlas_hits: timing.atlas_hits,
        picture_rebuilt: timing.picture_rebuilt,
        picture_reused: timing.picture_reused,
        layout_cause: phases.trace.layout_cause,
        gestures: phases.trace.gestures,
        over_budget: timing.over_budget(),
        ui_over_budget: timing.ui_over_budget(),
        raster_over_budget: timing.raster_over_budget(),
        gpu_over_budget: false,
        phases: crate::diagnostics::PhaseSample {
            motion_ms: phases.script.motion_ms,
            dispatch_ms: phases.script.dispatch_ms,
            timer_ms: phases.script.timer_ms,
            raf_ms: phases.script.raf_ms,
            callback_ms: phases.script.callback_ms,
            flush_ms: phases.script.flush_ms,
            flush_before_callbacks_ms: phases.script.flush_before_callbacks_ms,
            io_ms: phases.script.io_ms,
            microtask_ms: phases.script.microtask_ms,
            job_checkpoints_ms: phases.script.job_checkpoints_ms,
            cleanup_ms: phases.script.cleanup_ms,
            input_sync_layout_ms: phases.script.input_sync_layout_ms,
            script_sync_layout_ms: phases.script.script_sync_layout_ms,
            layout_cb_sync_ms: phases.layout_cb_sync_ms,
            style_flush_ms: phases.style_flush_ms,
            driver_ms: phases.driver_ms,
            mutation_ms: phases.trace.mutation_ms,
            sync_layout_ms: phases.trace.sync_layout_ms,
            sync_layout_work_ms: phases.trace.sync_layout_work_ms,
            sync_layout_count: phases.trace.sync_layout_count,
            layout_cb_ms: phases.layout_cb_ms,
            sync_ms: phases.sync_ms,
            semantics_ms: phases.semantics_ms,
            platform_views_ms: phases.platform_views_ms,
            accessibility_ms: phases.accessibility_ms,
            semantics_mode: phases.semantics_mode,
            semantics_nodes: phases.semantics_nodes,
            laywork_ms: phases.trace.laywork_ms,
            layout_passes: phases.trace.layout_passes,
            nodes_created: phases.trace.nodes_created,
            ffi_batches: phases.trace.ffi_batches,
            ffi_calls: phases.trace.ffi_calls,
            style_resolves: phases.trace.style_resolves,
            repaint_boundaries_dirtied: phases.trace.repaint_boundaries_dirtied,
            text_reused: phases.trace.text_reused,
            text_shaped: phases.trace.text_shaped,
            pointers: phases.trace.pointers,
            keys: phases.trace.keys,
            edits: phases.trace.edits,
            ime: phases.trace.ime,
            scrolls: phases.trace.scrolls,
            focus: phases.trace.focus,
            blur: phases.trace.blur,
            canvas_record_ms: phases.trace.canvas_record_ms,
            canvas_prepare_ms: phases.trace.canvas_prepare_ms,
            canvas_ops: phases.trace.canvas_ops,
            canvas_segments: phases.trace.canvas_segments,
            canvas_redraws: phases.trace.canvas_redraws,
            canvas_reused: phases.trace.canvas_reused,
        },
    });
}

/// Writes `frame.json` for `IMPASTO_INSPECT`. Uses the timing already recorded
/// for the frame. Does not start another clock.
pub fn write_inspect(
    dir: &std::path::Path,
    timing: &FrameTiming,
    tree: Option<&engine::scene::LayerTree>,
) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut body = String::new();
    body.push_str("{\n");
    field(&mut body, "number", &timing.number.to_string(), true);
    field(&mut body, "vsync_ms", &num(timing.vsync_ms), true);
    field(&mut body, "target_ms", &num(timing.target_ms), true);
    field(&mut body, "work_ms", &num(timing.work_ms), true);
    field(&mut body, "ui_cpu_ms", &num(timing.schedule.ui_ms()), true);
    field(
        &mut body,
        "raster_cpu_ms",
        &num(timing.schedule.raster_ms()),
        true,
    );
    field(
        &mut body,
        "queue_wait_ms",
        &num(timing.schedule.queue_ms()),
        true,
    );
    field(&mut body, "e2e_ms", &num(timing.schedule.e2e_ms()), true);
    field(
        &mut body,
        "draws",
        &timing.raster.render.draws.to_string(),
        true,
    );
    field(
        &mut body,
        "passes",
        &timing.raster.render.passes.to_string(),
        true,
    );
    field(&mut body, "budget_ms", &num(timing.interval_ms), true);
    field(&mut body, "gesture_ms", &num(timing.gesture_ms), true);
    field(&mut body, "script_ms", &num(timing.script_ms), true);
    field(&mut body, "layout_ms", &num(timing.layout_ms), true);
    field(&mut body, "layout_cb_ms", &num(timing.layout_cb_ms), true);
    field(&mut body, "sync_ms", &num(timing.sync_ms), true);
    field(&mut body, "record_ms", &num(timing.record_ms), true);
    field(&mut body, "semantics_ms", &num(timing.semantics_ms), true);
    field(&mut body, "session_ms", &num(timing.session_ms), true);
    field(&mut body, "submit_ms", &num(timing.submit_ms), true);
    field(&mut body, "present_ms", &num(timing.present_ms), true);
    field(
        &mut body,
        "atlasEntries",
        &timing.atlas_entries.to_string(),
        true,
    );
    field(&mut body, "pictures", &timing.pictures.to_string(), true);
    field(&mut body, "textures", &timing.textures.to_string(), true);
    field(
        &mut body,
        "picture_rebuilt",
        &timing.picture_rebuilt.to_string(),
        true,
    );
    field(
        &mut body,
        "picture_reused",
        &timing.picture_reused.to_string(),
        true,
    );
    body.push_str("  \"layers\": [");
    if let Some(tree) = tree {
        for (index, layer) in tree.layers.iter().enumerate() {
            if index > 0 {
                body.push(',');
            }
            body.push_str("\n    {");
            body.push_str(&format!("\"index\":{index}"));
            body.push_str(&format!(",\"kind\":\"{}\"", layer_kind(&layer.kind)));
            if let engine::scene::LayerKind::Picture { picture } = layer.kind {
                let commands = tree
                    .picture(picture)
                    .map(|picture| picture.commands().len())
                    .unwrap_or(0);
                body.push_str(&format!(",\"picture\":{}", picture.0));
                body.push_str(&format!(",\"commands\":{commands}"));
            }
            body.push('}');
        }
        if !tree.layers.is_empty() {
            body.push('\n');
            body.push_str("  ");
        }
    }
    body.push_str("]\n}\n");
    std::fs::write(dir.join("frame.json"), body)
}

fn field(body: &mut String, name: &str, value: &str, comma: bool) {
    body.push_str("  \"");
    body.push_str(name);
    body.push_str("\": ");
    body.push_str(value);
    if comma {
        body.push(',');
    }
    body.push('\n');
}

fn num(value: f64) -> String {
    if value.is_finite() {
        format!("{value:.3}")
    } else {
        "0".to_owned()
    }
}

fn layer_kind(kind: &engine::scene::LayerKind) -> &'static str {
    match kind {
        engine::scene::LayerKind::Offset { .. } => "offset",
        engine::scene::LayerKind::Transform { .. } => "transform",
        engine::scene::LayerKind::Clip { .. } | engine::scene::LayerKind::CornerClip { .. } => {
            "clip"
        }
        engine::scene::LayerKind::Opacity { .. } => "opacity",
        engine::scene::LayerKind::Blur { .. } => "blur",
        engine::scene::LayerKind::ColorFilter { .. } => "colorFilter",
        engine::scene::LayerKind::BackdropBlur { .. } => "backdrop",
        engine::scene::LayerKind::BackdropMaterial { .. } => "backdropMaterial",
        engine::scene::LayerKind::Blend { .. } => "blend",
        engine::scene::LayerKind::Picture { .. } => "picture",
        engine::scene::LayerKind::PlatformView { .. } => "platformView",
        engine::scene::LayerKind::Fill { .. } => "fill",
        engine::scene::LayerKind::Paint(_) => "paint",
    }
}

pub(crate) fn ms_i64(ms: f64) -> i64 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "deadlines are millisecond timestamps and fit in i64"
    )]
    {
        ms as i64
    }
}

pub(crate) fn mono_ms() -> f64 {
    crate::diagnostics::telemetry::mono_ns() as f64 / 1_000_000.0
}

#[cfg(test)]
mod tests {
    use super::{FrameTiming, write_inspect};

    #[test]
    fn split_throughput_uses_stage_budgets_even_when_the_target_is_missed() {
        use crate::diagnostics::telemetry::ScheduleTiming;

        let mut schedule = ScheduleTiming {
            topology: Some("platform-ui"),
            vsync_ns: Some(1_000_000),
            ui_start_ns: 1_000_000,
            ui_done_ns: 11_000_000,
            raster_start_ns: 11_000_000,
            target_present_ns: Some(17_000_000),
            budget_ns: 16_666_667,
            ..ScheduleTiming::default()
        };
        schedule.finish_present(21_000_000);
        assert!(schedule.missed_vsync);
        assert_eq!(schedule.target_lead_ms(), Some(16.));
        assert_eq!(schedule.deadline_overrun_ms(), Some(4.));
        assert_eq!(schedule.e2e_ms(), 20.);
        let mut timing = FrameTiming {
            schedule,
            work_ms: 20.,
            interval_ms: 1000. / 60.,
            ..FrameTiming::default()
        };
        assert!(!timing.over_budget());
        timing.schedule.topology = Some("shared");
        assert!(timing.over_budget());
        assert!(timing.ui_over_budget());
        assert!(!timing.raster_over_budget());
        timing.schedule.topology = Some("platform-ui");
        timing.schedule.target_present_ns = Some(40_000_000);
        timing.schedule.finish_present(29_000_000);
        assert!(!timing.schedule.missed_vsync);
        assert_eq!(timing.schedule.deadline_overrun_ms(), Some(0.));
        assert!(timing.raster_over_budget());
        assert!(timing.over_budget());
    }

    #[test]
    fn inspect_writes_the_timing_fields_already_recorded() {
        let dir = std::env::temp_dir().join(format!("impasto-inspect-{}", std::process::id()));
        let timing = FrameTiming {
            number: 4,
            layout_ms: 1.5,
            submit_ms: 0.25,
            present_ms: 0.5,
            pictures: 2,
            textures: 1,
            atlas_entries: 3,
            ..FrameTiming::default()
        };
        write_inspect(&dir, &timing, None).expect("write");
        let text = std::fs::read_to_string(dir.join("frame.json")).expect("read");
        assert!(text.contains("\"number\": 4"));
        assert!(text.contains("\"layout_ms\": 1.500"));
        assert!(text.contains("\"submit_ms\": 0.250"));
        assert!(text.contains("\"present_ms\": 0.500"));
        assert!(text.contains("\"pictures\": 2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streak_fires_on_the_edges_only() {
        let mut streak = super::Streak::default();
        assert_eq!(streak.observe(false), super::StreakStep::Idle);
        assert_eq!(streak.observe(true), super::StreakStep::Enter);
        assert_eq!(streak.observe(true), super::StreakStep::Stay);
        assert_eq!(
            streak.observe(false),
            super::StreakStep::Leave { frames: 2 }
        );
        assert_eq!(streak.observe(false), super::StreakStep::Idle);
    }
}

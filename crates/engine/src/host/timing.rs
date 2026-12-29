//! Per-frame durations. Recording them does not change the frame.

use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTiming {
    pub number: u64,
    pub vsync_ms: f64,
    pub target_ms: f64,
    /// Wall time from UI start through present return.
    pub work_ms: f64,
    pub schedule: crate::host::diagnostics::telemetry::ScheduleTiming,
    pub raster: crate::raster::SubmitStats,
    pub gpu: crate::raster::GpuSample,
    pub runtime: Option<crate::session::RuntimeSample>,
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
    pub semantics_mode: crate::semantics::SemanticsMode,
    pub semantics_nodes: u32,
    pub submit_ms: f64,
    pub present_ms: f64,
    pub presented: bool,
    pub present_error: Option<crate::raster::Status>,
    pub shapes_built: u32,
    pub shapes_measure_hit: u32,
    pub shapes_measure_miss: u32,
    pub shapes_paint_hit: u32,
    pub shapes_paint_miss: u32,
    pub shapes_ascii_fast_hits: u32,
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
    fn on_frame(&mut self, timing: &FrameTiming, phases: &crate::session::FramePhases);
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
    fn on_frame(&mut self, timing: &FrameTiming, phases: &crate::session::FramePhases) {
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

fn log_over_budget(timing: &FrameTiming, phases: &crate::session::FramePhases) {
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

/// Emits startup first-frame timing, 1-second FPS summaries, and optional per-frame
/// JSONL series (`IMPASTO_FPS_OUT`) when `IMPASTO_FPS` or `IMPASTO_FPS_OUT` is enabled.
pub struct FpsReporter {
    started: Instant,
    first_frame_logged: bool,
    window_start: Instant,
    last_present_ns: Option<u64>,
    last_present_at: Option<Instant>,
    frames_ms: Vec<f64>,
    gaps_ms: Vec<f64>,
    ui_ms_sum: f64,
    raster_ms_sum: f64,
    encode_ms_sum: f64,
    flush_ms_sum: f64,
    present_ms_sum: f64,
    draws_sum: u64,
    direct_count: u32,
    partial_count: u32,
    dma_imports_sum: u64,
    cpu_readbacks_sum: u64,
    over_count: u32,
    interval_ms: f64,
    series_writer: Option<BufWriter<File>>,
    unflushed_rows: u8,
}

impl Default for FpsReporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FpsReporter {
    /// Creates a reporter starting its clock at construction time.
    pub fn new() -> Self {
        Self::with_output(None)
    }

    /// Creates a reporter that also writes one JSONL record per presented frame to `output_path`.
    pub fn with_output(output_path: Option<&Path>) -> Self {
        let series_writer = output_path.and_then(|path| {
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                let _ = std::fs::create_dir_all(parent);
            }
            match File::create(path) {
                Ok(file) => Some(BufWriter::new(file)),
                Err(error) => {
                    tracing::warn!(
                        target: "impasto::fps",
                        path = %path.display(),
                        %error,
                        "failed to open IMPASTO_FPS_OUT series file"
                    );
                    None
                }
            }
        });
        let now = Instant::now();
        Self {
            started: now,
            first_frame_logged: false,
            window_start: now,
            last_present_ns: None,
            last_present_at: None,
            frames_ms: Vec::new(),
            gaps_ms: Vec::new(),
            ui_ms_sum: 0.0,
            raster_ms_sum: 0.0,
            encode_ms_sum: 0.0,
            flush_ms_sum: 0.0,
            present_ms_sum: 0.0,
            draws_sum: 0,
            direct_count: 0,
            partial_count: 0,
            dma_imports_sum: 0,
            cpu_readbacks_sum: 0,
            over_count: 0,
            interval_ms: 0.0,
            series_writer,
            unflushed_rows: 0,
        }
    }

    fn write_frame_row(&mut self, timing: &FrameTiming, work_ms: f64, gap_ms: Option<f64>) {
        let Some(writer) = self.series_writer.as_mut() else {
            return;
        };
        let wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let mono_ns = crate::host::diagnostics::telemetry::mono_ns();
        let ui_ms = timing.schedule.ui_ms();
        let raster_ms = timing.schedule.raster_ms();
        let encode_ms = timing.raster.encode.as_secs_f64() * 1000.0;
        let flush_ms = timing.raster.flush.as_secs_f64() * 1000.0;
        let present_ms = timing.present_ms;
        let draws = timing.raster.render.draws;
        let passes = timing.raster.render.passes;
        let backdrop_passes = timing.raster.render.backdrop_passes;
        let shader_passes = timing.raster.render.shader_effect_passes;
        let partial = timing.raster.render.partial_redraw;
        let direct = timing.raster.render.direct_present;
        let dma_imports = timing.raster.image_upload.external_direct_import;
        let cpu_readbacks = timing.raster.image_upload.external_cpu_readback;
        let compositor_only = timing.schedule.compositor_only;
        let over = timing.over_budget();
        let motion_digest = timing.schedule.motion_digest;
        let vsync_field = timing
            .schedule
            .vsync_ns
            .map_or_else(|| "null".to_owned(), |v| v.to_string());
        let gap_field = gap_ms.map_or_else(|| "null".to_owned(), |gap| format!("{gap:.3}"));
        let block_field = timing
            .schedule
            .compositor_block
            .map_or_else(|| "null".to_owned(), |r| format!("\"{}\"", r.name()));
        let block_node_field = timing
            .schedule
            .compositor_block
            .and_then(|r| r.node())
            .map_or_else(|| "null".to_owned(), |n| n.to_string());
        let write_res = writeln!(
            writer,
            "{{\"frame\":{},\"wall_ms\":{wall_ms:.3},\"mono_ns\":{mono_ns},\"vsync_ns\":{vsync_field},\"present_ns\":{},\"work_ms\":{work_ms:.3},\"gap_ms\":{gap_field},\"ui_ms\":{ui_ms:.3},\"raster_ms\":{raster_ms:.3},\"encode_ms\":{encode_ms:.3},\"flush_ms\":{flush_ms:.3},\"present_ms\":{present_ms:.3},\"draws\":{draws},\"passes\":{passes},\"backdrop_passes\":{backdrop_passes},\"shader_passes\":{shader_passes},\"partial\":{partial},\"direct\":{direct},\"dma_imports\":{dma_imports},\"cpu_readbacks\":{cpu_readbacks},\"compositor_only\":{compositor_only},\"compositor_block\":{block_field},\"compositor_block_node\":{block_node_field},\"motion_digest\":{motion_digest},\"over\":{over},\"interval_ms\":{:.3}}}",
            timing.number, timing.schedule.present_done_ns, timing.interval_ms,
        );
        if write_res.is_ok() {
            self.unflushed_rows = self.unflushed_rows.saturating_add(1);
            if self.unflushed_rows >= 8 {
                let _ = writer.flush();
                self.unflushed_rows = 0;
            }
        }
    }

    fn observe_at(&mut self, timing: &FrameTiming, now: Instant) -> (Option<u64>, Option<String>) {
        if !timing.presented {
            return (None, None);
        }
        let mut first_frame_ms = None;
        if !self.first_frame_logged {
            let ns_ms = crate::host::diagnostics::telemetry::mono_ns() / 1_000_000;
            let startup_ms = if ns_ms > 0 {
                ns_ms
            } else {
                u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
            };
            self.first_frame_logged = true;
            self.window_start = now;
            first_frame_ms = Some(startup_ms);
        }

        let present_ns = timing.schedule.present_done_ns;
        let gap_ms = if present_ns > 0
            && let Some(prev) = self.last_present_ns
            && present_ns > prev
        {
            Some((present_ns - prev) as f64 / 1_000_000.0)
        } else {
            self.last_present_at
                .map(|prev_at| now.saturating_duration_since(prev_at).as_secs_f64() * 1_000.0)
        };
        if let Some(gap) = gap_ms {
            self.gaps_ms.push(gap);
        }
        if present_ns > 0 {
            self.last_present_ns = Some(present_ns);
        }
        self.last_present_at = Some(now);

        let work_ms = frame_work_ms(timing);
        self.frames_ms.push(work_ms);
        self.ui_ms_sum += timing.schedule.ui_ms();
        self.raster_ms_sum += timing.schedule.raster_ms();
        self.encode_ms_sum += timing.raster.encode.as_secs_f64() * 1000.0;
        self.flush_ms_sum += timing.raster.flush.as_secs_f64() * 1000.0;
        self.present_ms_sum += timing.present_ms;
        self.draws_sum += u64::from(timing.raster.render.draws);
        if timing.raster.render.direct_present {
            self.direct_count = self.direct_count.saturating_add(1);
        }
        if timing.raster.render.partial_redraw {
            self.partial_count = self.partial_count.saturating_add(1);
        }
        self.dma_imports_sum = self
            .dma_imports_sum
            .saturating_add(timing.raster.image_upload.external_direct_import);
        self.cpu_readbacks_sum = self
            .cpu_readbacks_sum
            .saturating_add(timing.raster.image_upload.external_cpu_readback);
        if timing.over_budget() {
            self.over_count = self.over_count.saturating_add(1);
        }
        if timing.interval_ms > 0.0 {
            self.interval_ms = timing.interval_ms;
        }
        self.write_frame_row(timing, work_ms, gap_ms);

        let elapsed = now.saturating_duration_since(self.window_start);
        if elapsed < Duration::from_secs(1) || self.frames_ms.is_empty() {
            return (first_frame_ms, None);
        }

        let summary = self.flush_summary(elapsed, now);
        (first_frame_ms, Some(summary))
    }

    fn flush_summary(&mut self, elapsed: Duration, now: Instant) -> String {
        self.frames_ms.sort_by(f64::total_cmp);
        self.gaps_ms.sort_by(f64::total_cmp);

        let count = u32::try_from(self.frames_ms.len())
            .unwrap_or(u32::MAX)
            .max(1);
        let count_f = f64::from(count);
        let elapsed_secs = elapsed.as_secs_f64().max(0.001);
        let fps = round_u32(self.gaps_ms.len() as f64 / elapsed_secs);
        let hz = if self.interval_ms > 0.0 {
            round_u32(1000.0 / self.interval_ms).max(1)
        } else {
            60
        };

        let fp50 = percentile(&self.frames_ms, 0.50);
        let fp95 = percentile(&self.frames_ms, 0.95);
        let fmax = self.frames_ms.last().copied().unwrap_or(0.0);
        let gp50 = percentile(&self.gaps_ms, 0.50);
        let gp95 = percentile(&self.gaps_ms, 0.95);
        let gmax = self.gaps_ms.last().copied().unwrap_or(0.0);
        let over_pct = round_u32((f64::from(self.over_count) * 100.0) / count_f);
        let ui_mean = self.ui_ms_sum / count_f;
        let raster_mean = self.raster_ms_sum / count_f;
        let encode_mean = self.encode_ms_sum / count_f;
        let flush_mean = self.flush_ms_sum / count_f;
        let present_mean = self.present_ms_sum / count_f;
        let draws_mean = (self.draws_sum as f64) / count_f;
        let direct_count = self.direct_count;
        let partial_count = self.partial_count;
        let dma_imports = self.dma_imports_sum;
        let cpu_readbacks = self.cpu_readbacks_sum;

        self.frames_ms.clear();
        self.gaps_ms.clear();
        self.ui_ms_sum = 0.0;
        self.raster_ms_sum = 0.0;
        self.encode_ms_sum = 0.0;
        self.flush_ms_sum = 0.0;
        self.present_ms_sum = 0.0;
        self.draws_sum = 0;
        self.direct_count = 0;
        self.partial_count = 0;
        self.dma_imports_sum = 0;
        self.cpu_readbacks_sum = 0;
        self.over_count = 0;
        self.window_start = now;
        if let Some(writer) = self.series_writer.as_mut() {
            let _ = writer.flush();
            self.unflushed_rows = 0;
        }

        format!(
            "fps {fps}/{hz} frame {fp50:.2}/{fp95:.2}/{fmax:.2} gap {gp50:.2}/{gp95:.2}/{gmax:.2} over {over_pct}% ui {ui_mean:.2} raster {raster_mean:.2} draws {draws_mean:.1} enc {encode_mean:.2} fl {flush_mean:.2} pres {present_mean:.2} direct {direct_count}/{count} partial {partial_count}/{count} dma {dma_imports} cpu_rb {cpu_readbacks}"
        )
    }
}

impl Drop for FpsReporter {
    fn drop(&mut self) {
        if !self.frames_ms.is_empty() {
            let now = Instant::now();
            let elapsed = now.saturating_duration_since(self.window_start);
            let line = self.flush_summary(elapsed, now);
            tracing::info!(target: "impasto::fps", "{line}");
            #[cfg(target_vendor = "apple")]
            eprintln!("INFO impasto::fps {line}");
        } else if let Some(writer) = self.series_writer.as_mut() {
            let _ = writer.flush();
        }
    }
}

impl FrameListener for FpsReporter {
    fn on_frame(&mut self, timing: &FrameTiming, _phases: &crate::session::FramePhases) {
        let (first_frame_ms, summary) = self.observe_at(timing, Instant::now());
        if let Some(startup_ms) = first_frame_ms {
            tracing::info!(target: "impasto::startup", "first_frame {startup_ms}");
            #[cfg(target_vendor = "apple")]
            eprintln!("INFO impasto::startup first_frame {startup_ms}");
        }
        if let Some(line) = summary {
            tracing::info!(target: "impasto::fps", "{line}");
            #[cfg(target_vendor = "apple")]
            eprintln!("INFO impasto::fps {line}");
        }
    }
}

fn frame_work_ms(timing: &FrameTiming) -> f64 {
    if timing.schedule.is_split_pipeline() {
        let split_ms = timing.schedule.ui_ms().max(timing.schedule.raster_ms());
        if split_ms > 0.0 {
            split_ms
        } else {
            timing.work_ms
        }
    } else {
        timing.work_ms
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let last = sorted.len() - 1;
    let max_idx = f64::from(u32::try_from(last).unwrap_or(u32::MAX));
    let scaled = (p.clamp(0.0, 1.0) * max_idx).round().clamp(0.0, max_idx);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "scaled is finite and clamped to 0..=last within u32::MAX"
    )]
    let index = (scaled as usize).min(last);
    sorted[index]
}

fn round_u32(value: f64) -> u32 {
    if !value.is_finite() {
        return 0;
    }
    let clamped = value.round().clamp(0.0, f64::from(u32::MAX));
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped to non-negative u32 range before cast"
    )]
    {
        clamped as u32
    }
}

/// Edges for work that can stay under the vsync budget and still be wasteful.
#[derive(Default)]
pub struct WorkEdge {
    shaping: Streak,
    pictures: Streak,
}

impl FrameListener for WorkEdge {
    fn on_frame(&mut self, timing: &FrameTiming, phases: &crate::session::FramePhases) {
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
    hub: &crate::host::diagnostics::DiagnosticsStore,
    timing: &FrameTiming,
    phases: &crate::session::FramePhases,
) {
    hub.push_frame(crate::host::diagnostics::FrameSample {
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
        shapes_ascii_fast_hits: timing.shapes_ascii_fast_hits,
        atlas_hits: timing.atlas_hits,
        picture_rebuilt: timing.picture_rebuilt,
        picture_reused: timing.picture_reused,
        layout_cause: phases.trace.layout_cause,
        gestures: phases.trace.gestures,
        over_budget: timing.over_budget(),
        ui_over_budget: timing.ui_over_budget(),
        raster_over_budget: timing.raster_over_budget(),
        gpu_over_budget: false,
        phases: crate::host::diagnostics::PhaseSample {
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
    dir: &Path,
    timing: &FrameTiming,
    tree: Option<&crate::scene::LayerTree>,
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
            if let crate::scene::LayerKind::Picture { picture } = layer.kind {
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

fn layer_kind(kind: &crate::scene::LayerKind) -> &'static str {
    match kind {
        crate::scene::LayerKind::Offset { .. } => "offset",
        crate::scene::LayerKind::Transform { .. }
        | crate::scene::LayerKind::TransformMatrix { .. } => "transform",
        crate::scene::LayerKind::Clip { .. }
        | crate::scene::LayerKind::CornerClip { .. }
        | crate::scene::LayerKind::ClipPath { .. }
        | crate::scene::LayerKind::PathClip { .. } => "clip",
        crate::scene::LayerKind::Opacity { .. } => "opacity",
        crate::scene::LayerKind::Blur { .. } => "blur",
        crate::scene::LayerKind::ColorFilter { .. } => "colorFilter",
        crate::scene::LayerKind::DropShadow { .. } => "dropShadow",
        crate::scene::LayerKind::BackdropBlur { .. } => "backdrop",
        crate::scene::LayerKind::BackdropMaterial { .. } => "backdropMaterial",
        crate::scene::LayerKind::Blend { .. } => "blend",
        crate::scene::LayerKind::Mask { .. } => "mask",
        crate::scene::LayerKind::Picture { .. } => "picture",
        crate::scene::LayerKind::PlatformView { .. } => "platformView",
        crate::scene::LayerKind::Fill { .. } => "fill",
        crate::scene::LayerKind::Paint(_) => "paint",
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
    crate::host::diagnostics::telemetry::mono_ns() as f64 / 1_000_000.0
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

#[inline]
fn fnv_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

#[inline]
fn fnv_f32(hash: u64, value: f32) -> u64 {
    let bits = if value == 0.0 { 0u32 } else { value.to_bits() };
    fnv_bytes(hash, &bits.to_le_bytes())
}

#[inline]
fn hash_layer_motion(mut hash: u64, layer: &crate::scene::Layer) -> u64 {
    match &layer.kind {
        crate::scene::LayerKind::Offset { x, y } => {
            hash = fnv_f32(hash, *x);
            hash = fnv_f32(hash, *y);
        }
        crate::scene::LayerKind::Transform {
            translate_x,
            translate_y,
            rotate_rad,
            scale_x,
            scale_y,
        } => {
            for v in [*translate_x, *translate_y, *rotate_rad, *scale_x, *scale_y] {
                hash = fnv_f32(hash, v);
            }
        }
        crate::scene::LayerKind::Opacity { alpha, .. } => {
            hash = fnv_bytes(hash, &[*alpha]);
        }
        crate::scene::LayerKind::Paint(slot) => {
            hash = fnv_bytes(hash, &slot.color);
            hash = fnv_bytes(hash, &slot.stroke_color);
            hash = fnv_f32(hash, slot.radius);
        }
        crate::scene::LayerKind::Clip { corner_radius, .. } => {
            hash = fnv_f32(hash, *corner_radius);
        }
        crate::scene::LayerKind::CornerClip { corners, .. } => {
            for r in corners.radii {
                hash = fnv_f32(hash, r);
            }
        }
        _ => {}
    }
    hash
}

/// Computes a lightweight 64-bit FNV-1a digest over compositor snapshot samples
/// (tracks + programs + scroll_programs). Returns `0` when no motion samples exist.
#[cfg(test)]
pub(crate) fn snapshot_motion_digest(snapshot: &crate::scene::CompositorSnapshot) -> u64 {
    if snapshot.samples.is_empty()
        && snapshot.program_samples.is_empty()
        && snapshot.scroll_program_samples.is_empty()
    {
        return 0;
    }
    let mut hash = FNV_OFFSET;
    hash = fnv_bytes(hash, &[1]);
    for sample in &snapshot.samples {
        hash = fnv_bytes(hash, &sample.id.0.to_le_bytes());
        hash = fnv_f32(hash, sample.value);
    }
    hash = fnv_bytes(hash, &[2]);
    for ps in &snapshot.program_samples {
        hash = fnv_bytes(hash, &ps.id.0.to_le_bytes());
        for &value in &ps.binding_values {
            hash = fnv_f32(hash, value);
        }
    }
    hash = fnv_bytes(hash, &[3]);
    for sps in &snapshot.scroll_program_samples {
        hash = fnv_bytes(hash, &sps.id.to_le_bytes());
        for &value in &sps.binding_values {
            hash = fnv_f32(hash, value);
        }
    }
    if hash == 0 { 1 } else { hash }
}

/// Computes a lightweight 64-bit FNV-1a digest over active motion layers in a UI `LayerTree`.
/// Returns `0` when the tree has no active tracks, programs, or scroll programs.
pub(crate) fn tree_motion_digest(tree: &crate::scene::LayerTree) -> u64 {
    if tree.tracks.is_empty() && tree.programs.is_empty() && tree.scroll_programs.is_empty() {
        return 0;
    }
    let mut hash = FNV_OFFSET;
    hash = fnv_bytes(hash, &[1]);
    for track in tree.tracks.iter() {
        hash = fnv_bytes(hash, &track.id.0.to_le_bytes());
        if let Some(layer) = tree.layers.get(track.layer.0 as usize) {
            hash = hash_layer_motion(hash, layer);
        }
    }
    hash = fnv_bytes(hash, &[2]);
    for program in tree.programs.iter() {
        hash = fnv_bytes(hash, &program.id.0.to_le_bytes());
        for binding in program.bindings.iter() {
            if let Some(layer) = tree.layers.get(binding.layer.0 as usize) {
                hash = hash_layer_motion(hash, layer);
            }
        }
    }
    hash = fnv_bytes(hash, &[3]);
    for program in tree.scroll_programs.iter() {
        hash = fnv_bytes(hash, &program.id.to_le_bytes());
        for binding in program.bindings.iter() {
            if let Some(layer) = tree.layers.get(binding.layer.0 as usize) {
                hash = hash_layer_motion(hash, layer);
            }
        }
    }
    if hash == 0 { 1 } else { hash }
}

#[cfg(test)]
mod tests {
    use super::{FrameTiming, write_inspect};

    #[test]
    fn split_throughput_uses_stage_budgets_even_when_the_target_is_missed() {
        use crate::host::diagnostics::telemetry::ScheduleTiming;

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
        schedule.finish_present(21_000_000, true);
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
        timing.schedule.finish_present(29_000_000, true);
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

    #[test]
    fn percentile_handles_empty_single_and_sorted_slices() {
        assert_eq!(super::percentile(&[], 0.95), 0.0);
        assert_eq!(super::percentile(&[4.2], 0.95), 4.2);
        let values: Vec<f64> = (1..=21).map(f64::from).collect();
        assert_eq!(super::percentile(&values, 0.0), 1.0);
        assert_eq!(super::percentile(&values, 0.50), 11.0);
        assert_eq!(super::percentile(&values, 0.95), 20.0);
        assert_eq!(super::percentile(&values, 1.0), 21.0);
    }

    #[test]
    fn fps_reporter_emits_first_frame_once_and_flushes_window_summary() {
        use std::time::Duration;

        let mut reporter = super::FpsReporter::new();
        let t0 = reporter.window_start;
        let timing = FrameTiming {
            presented: false,
            interval_ms: 1000.0 / 120.0,
            ..FrameTiming::default()
        };
        // Non-presented frames are ignored.
        assert_eq!(reporter.observe_at(&timing, t0), (None, None));

        for idx in 0..5u64 {
            let mut sample = FrameTiming {
                presented: true,
                interval_ms: 1000.0 / 120.0,
                ..FrameTiming::default()
            };
            let work_ns = if idx == 4 { 10_000_000 } else { 2_000_000 };
            sample.schedule.ui_start_ns = 1_000_000 + idx * 10_000_000;
            sample.schedule.ui_done_ns = sample.schedule.ui_start_ns + work_ns / 2;
            sample.schedule.raster_start_ns = sample.schedule.ui_done_ns;
            sample.schedule.present_done_ns = sample.schedule.raster_start_ns + work_ns;
            sample.work_ms = work_ns as f64 / 1_000_000.0;
            sample.raster.render.draws = 10;

            let now = if idx == 4 {
                t0 + Duration::from_millis(1_000)
            } else {
                t0 + Duration::from_millis(idx * 200)
            };
            let (first, summary) = reporter.observe_at(&sample, now);
            if idx == 0 {
                assert!(first.is_some());
            } else {
                assert_eq!(first, None);
            }
            if idx < 4 {
                assert_eq!(summary, None);
            } else {
                let line = summary.expect("summary at 1s");
                assert!(line.starts_with("fps 4/120 frame "), "{line}");
                assert!(line.contains("over 20% "), "{line}");
                assert!(line.contains("draws 10.0"), "{line}");
            }
        }
    }

    #[test]
    fn fps_reporter_writes_per_frame_jsonl_and_flushes_on_drop() {
        use std::time::Duration;

        let dir = std::env::temp_dir().join(format!("impasto-fps-jsonl-{}", std::process::id()));
        let path = dir.join("frames.jsonl");
        let _ = std::fs::remove_dir_all(&dir);
        {
            let mut reporter = super::FpsReporter::with_output(Some(&path));
            let t0 = reporter.window_start;
            for idx in 0..3u64 {
                let mut sample = FrameTiming {
                    number: idx + 1,
                    presented: true,
                    interval_ms: 1000.0 / 60.0,
                    work_ms: 2.5 + idx as f64,
                    present_ms: 0.4,
                    ..FrameTiming::default()
                };
                sample.schedule.vsync_ns = (idx > 0).then_some(idx * 16_666_667);
                sample.schedule.present_done_ns = (idx + 1) * 16_666_667;
                sample.schedule.compositor_block = (idx == 1)
                    .then_some(crate::scene::CompositorBlockReason::ScrollCallback { node: 42 });
                sample.schedule.motion_digest = if idx == 2 { 0x1234_5678 } else { 0 };
                sample.raster.render.draws = 7;
                sample.raster.render.passes = 3;
                sample.raster.render.backdrop_passes = 1;
                sample.raster.render.shader_effect_passes = 2;
                sample.raster.render.partial_redraw = idx > 0;
                let _ = reporter.observe_at(&sample, t0 + Duration::from_millis(idx * 16));
            }
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            panic!("frames.jsonl written");
        };
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("\"frame\":1"));
        assert!(lines[0].contains("\"mono_ns\":"));
        assert!(lines[0].contains("\"vsync_ns\":null"));
        assert!(lines[0].contains("\"gap_ms\":null"));
        assert!(lines[0].contains("\"passes\":3"));
        assert!(lines[0].contains("\"backdrop_passes\":1"));
        assert!(lines[0].contains("\"shader_passes\":2"));
        assert!(lines[0].contains("\"compositor_block\":null"));
        assert!(lines[0].contains("\"compositor_block_node\":null"));
        assert!(lines[0].contains("\"motion_digest\":0"));
        assert!(lines[1].contains("\"frame\":2"));
        assert!(lines[1].contains("\"vsync_ns\":16666667"));
        assert!(lines[1].contains("\"partial\":true"));
        assert!(lines[1].contains("\"compositor_block\":\"scroll_callback\""));
        assert!(lines[1].contains("\"compositor_block_node\":42"));
        assert!(lines[2].contains("\"draws\":7"));
        assert!(lines[2].contains("\"motion_digest\":305419896"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_motion_digest_distinguishes_empty_and_advancing_samples() {
        use crate::scene::{CompositorSample, CompositorSnapshot, CompositorTrackId};

        let empty = CompositorSnapshot {
            target_ms: 16.0,
            samples: Vec::new(),
            program_samples: Vec::new(),
            scroll_program_samples: Vec::new(),
        };
        assert_eq!(super::snapshot_motion_digest(&empty), 0);

        let snap_a = CompositorSnapshot {
            target_ms: 16.0,
            samples: vec![CompositorSample {
                id: CompositorTrackId(1),
                value: -42.5,
            }],
            program_samples: Vec::new(),
            scroll_program_samples: Vec::new(),
        };
        let snap_b = CompositorSnapshot {
            target_ms: 24.0,
            samples: vec![CompositorSample {
                id: CompositorTrackId(1),
                value: -38.0,
            }],
            program_samples: Vec::new(),
            scroll_program_samples: Vec::new(),
        };
        let da = super::snapshot_motion_digest(&snap_a);
        let db = super::snapshot_motion_digest(&snap_b);
        assert_ne!(da, 0);
        assert_ne!(db, 0);
        assert_ne!(da, db);
    }
}

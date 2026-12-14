//! Frame counters and timing records independent of renderer or VM types.

use serde::{Deserialize, Serialize};

/// A retained frame, including subsequent revisions from GPU backfill.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FrameRecord {
    pub id: u64,
    pub revision: u64,
    pub at_ms: f64,
    #[serde(flatten)]
    pub timing: FrameTimingRecord,
    #[serde(flatten)]
    pub script: ScriptBreakdownRecord,
    #[serde(flatten)]
    pub semantics: SemanticsRecord,
    #[serde(flatten)]
    pub layout: LayoutMetricsRecord,
    #[serde(flatten)]
    pub scene: SceneStatsRecord,
    pub gpu: GpuTiming,
    pub runtime_sample: Option<RuntimeSample>,
    #[serde(flatten)]
    pub raster: RasterBreakdownRecord,
}

/// Top-level frame pipeline stage durations, budget status, and presentation metadata.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FrameTimingRecord {
    pub ui_ms: f64,
    pub queue_ms: f64,
    pub raster_ms: f64,
    pub e2e_ms: f64,
    pub budget_ms: f64,
    pub work_ms: f64,
    pub session_ms: f64,
    pub gesture_ms: f64,
    pub script_ms: f64,
    pub layout_ms: f64,
    pub record_ms: f64,
    pub submit_ms: f64,
    pub present_ms: f64,
    /// Whether the agent's surface presentation call succeeded.
    pub presented: bool,
    pub present_error: Option<String>,
    pub surface_present_ms: f64,
    pub over_budget: bool,
    pub compositor_only: bool,
    pub missed_vsync: bool,
    pub trigger: String,
    pub target_lead_ms: Option<f64>,
    pub deadline_overrun_ms: Option<f64>,
    pub ui_over_budget: bool,
    pub raster_over_budget: bool,
    pub gpu_over_budget: bool,
    pub input_events: u32,
    pub topology: Option<String>,
    pub skip_reason: Option<String>,
    pub compositor_block: Option<CompositorBlock>,
    pub in_flight_depth: Option<u32>,
}

/// JavaScript turn, microtask, reactive flush, and synchronous layout breakdown timings.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScriptBreakdownRecord {
    pub motion_ms: f64,
    pub dispatch_ms: f64,
    pub timer_ms: f64,
    pub raf_ms: f64,
    pub callback_ms: f64,
    pub flush_ms: f64,
    #[serde(default)]
    pub flush_before_callbacks_ms: f64,
    #[serde(default)]
    pub io_ms: f64,
    #[serde(default)]
    pub microtask_ms: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_checkpoints_ms: Option<[f64; 4]>,
    #[serde(default)]
    pub cleanup_ms: f64,
    #[serde(default)]
    pub input_sync_layout_ms: f64,
    #[serde(default)]
    pub script_sync_layout_ms: f64,
    #[serde(default)]
    pub layout_cb_sync_ms: f64,
    #[serde(default)]
    pub style_flush_ms: f64,
    #[serde(default)]
    pub driver_ms: f64,
    #[serde(default)]
    pub mutation_ms: f64,
    #[serde(default)]
    pub sync_layout_ms: f64,
    #[serde(default)]
    pub sync_layout_work_ms: f64,
    #[serde(default)]
    pub sync_layout_count: u32,
    pub layout_cb_ms: f64,
    pub sync_ms: f64,
}

/// Semantics tree, accessibility, and platform-view sync counters.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SemanticsRecord {
    pub semantics_ms: f64,
    #[serde(default)]
    pub platform_views_ms: f64,
    #[serde(default)]
    pub accessibility_ms: f64,
    #[serde(default = "semantics_off")]
    pub semantics_mode: String,
    #[serde(default)]
    pub semantics_nodes: u32,
}

/// Layout, text shaping, canvas recording, and tree mutation metrics.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LayoutMetricsRecord {
    pub laywork_ms: f64,
    pub canvas_record_ms: f64,
    pub canvas_prepare_ms: f64,
    pub layout_passes: u32,
    pub nodes_created: u32,
    pub ffi_batches: u32,
    pub ffi_calls: u32,
    pub style_resolves: u32,
    pub repaint_boundaries_dirtied: u32,
    pub text_reused: u32,
    pub text_shaped: u32,
    #[serde(default)]
    pub text_ascii_fast_hits: u32,
    pub canvas_ops: u32,
    pub canvas_segments: u32,
    pub canvas_redraws: u32,
    pub canvas_reused: u32,
    pub layout_cause: String,
    pub updates: u32,
    pub sets: u32,
}

/// Retained scene layer, picture cache, texture atlas, and upload byte counts.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SceneStatsRecord {
    pub draws: u32,
    pub passes: u32,
    pub layers: u32,
    pub pictures: u32,
    pub picture_rebuilt: u32,
    pub picture_reused: u32,
    pub textures: u32,
    pub atlas_entries: u32,
    pub atlas_hits: u32,
    pub repainted_view_count: Option<u32>,
    pub vertex_bytes: u64,
    pub uniform_bytes: u64,
    pub stop_bytes: u64,
    pub extra_bytes: u64,
    pub mesh_upload_bytes: u64,
    pub atlas_upload_bytes: u64,
}

/// Rasterizer stage timings, GPU texture/atlas counters, and damage tracking.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RasterBreakdownRecord {
    pub picture_prepare_ms: f64,
    pub glyph_prepare_ms: f64,
    pub compose_ms: f64,
    pub encode_ms: f64,
    pub raster_flush_ms: f64,
    pub queue_submit_ms: f64,
    pub acquire_ms: f64,
    pub atlas_misses: u32,
    pub atlas_evictions: u32,
    pub atlas_bytes: u64,
    #[serde(default)]
    pub external_direct_import: u64,
    #[serde(default)]
    pub external_gpu_convert: u64,
    #[serde(default)]
    pub external_cpu_readback: u64,
    #[serde(default)]
    pub external_rejected: u64,
    pub image_resident_bytes: u64,
    pub offscreen_peak_bytes: u64,
    pub offscreen_passes: u32,
    #[serde(default)]
    pub backdrop_passes: u32,
    pub direct_present: bool,
    #[serde(default)]
    pub partial_redraw: bool,
    #[serde(default)]
    pub damage_area_pct: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_redraw_reason: Option<String>,
    #[serde(default)]
    pub picture_cache_hits: u32,
    #[serde(default)]
    pub picture_cache_misses: u32,
    #[serde(default)]
    pub picture_cache_promotions: u32,
    #[serde(default)]
    pub picture_cache_evictions: u32,
    #[serde(default)]
    pub picture_cache_bytes: u64,
    #[serde(default)]
    pub picture_cache_peak_bytes: u64,
    #[serde(default)]
    pub promotion_alloc_bytes: u64,
    #[serde(default)]
    pub shadow_cache_bytes: u64,
    #[serde(default)]
    pub backing_texture_bytes: u64,
    #[serde(default)]
    pub pictures_replayed: u32,
    #[serde(default)]
    pub commands_replayed: u32,
    #[serde(default)]
    pub layers_culled: u32,
    #[serde(default)]
    pub unbounded_glyph_runs: u32,
}

fn semantics_off() -> String {
    "Off".to_owned()
}

/// Cause and optional node that blocked a compositor-only frame.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CompositorBlock {
    pub reason: String,
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// GPU timing availability and completed pass samples.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GpuTiming {
    pub state: String,
    pub generation: u64,
    pub frame_span_us: Option<f64>,
    pub passes_sum_us: Option<f64>,
    pub passes: Option<Vec<GpuPass>>,
}

/// One GPU pass measured relative to the first pass in the frame.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GpuPass {
    pub kind: String,
    pub slice: Option<usize>,
    pub draws: u32,
    pub start_us: f64,
    pub duration_us: f64,
    pub shader_id: Option<u64>,
    pub view_id: Option<String>,
}

/// Low-frequency resource counts measured on the JavaScript queue.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RuntimeSample {
    pub promises: usize,
    pub timers: usize,
    pub requests: usize,
    pub queued_events: usize,
    pub queued_bytes: usize,
    pub heap_bytes: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_record_round_trips_presentation_and_stage_metrics() -> Result<(), serde_json::Error> {
        let frame = FrameRecord {
            id: 7,
            timing: FrameTimingRecord {
                presented: true,
                trigger: "vsync".to_owned(),
                target_lead_ms: Some(16.5),
                deadline_overrun_ms: Some(2.5),
                missed_vsync: true,
                ui_over_budget: true,
                raster_over_budget: false,
                gpu_over_budget: true,
                input_events: 4,
                surface_present_ms: 0.25,
                ..FrameTimingRecord::default()
            },
            raster: RasterBreakdownRecord {
                raster_flush_ms: 0.5,
                ..RasterBreakdownRecord::default()
            },
            ..FrameRecord::default()
        };
        let wire = serde_json::to_value(frame)?;
        assert_eq!(wire["trigger"], "vsync");
        assert_eq!(wire["presented"], true);
        assert_eq!(wire["raster_flush_ms"], 0.5);
        let decoded: FrameRecord = serde_json::from_value(wire.clone())?;
        assert_eq!(serde_json::to_value(decoded)?, wire);
        let mut wire_without_mode = wire;
        if let Some(obj) = wire_without_mode.as_object_mut() {
            obj.remove("semantics_mode");
        }
        let minimal: FrameRecord = serde_json::from_value(wire_without_mode)?;
        assert_eq!(minimal.semantics.semantics_mode, "Off");
        Ok(())
    }
}

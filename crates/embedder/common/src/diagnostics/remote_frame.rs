use devtools_protocol::{
    CompositorBlock, FrameRecord, FrameTimingRecord, GpuPass, GpuTiming, LayoutMetricsRecord,
    RasterBreakdownRecord, RuntimeSample, SceneStatsRecord, ScriptBreakdownRecord, SemanticsRecord,
};

use super::FrameSample;

pub(super) fn record(
    frame: &FrameSample,
    repaints: Option<&engine::tree::FrameRepaintBatch>,
) -> FrameRecord {
    let timing = frame.schedule;
    let raster = &frame.raster;
    let render = raster.render;
    let phase = frame.phases;
    FrameRecord {
        id: frame.number,
        revision: frame.changed_at,
        at_ms: frame.at_ms,
        timing: FrameTimingRecord {
            ui_ms: timing.ui_ms(),
            queue_ms: timing.queue_ms(),
            raster_ms: timing.raster_ms(),
            e2e_ms: timing.e2e_ms(),
            budget_ms: frame.budget_ms,
            work_ms: frame.work_ms,
            session_ms: frame.session_ms,
            gesture_ms: frame.gesture_ms,
            script_ms: frame.script_ms,
            layout_ms: frame.layout_ms,
            record_ms: frame.record_ms,
            submit_ms: frame.submit_ms,
            present_ms: frame.present_ms,
            presented: frame.presented,
            present_error: frame.present_error.map(|status| status.to_string()),
            surface_present_ms: raster.surface_present.as_secs_f64() * 1_000.0,
            over_budget: frame.over_budget,
            compositor_only: timing.compositor_only,
            missed_vsync: timing.missed_vsync,
            trigger: timing.trigger.name().to_owned(),
            target_lead_ms: timing.target_lead_ms(),
            deadline_overrun_ms: timing.deadline_overrun_ms(),
            ui_over_budget: frame.ui_over_budget,
            raster_over_budget: frame.raster_over_budget,
            gpu_over_budget: frame.gpu_over_budget,
            input_events: frame.input_events(),
            topology: timing.topology.map(str::to_owned),
            skip_reason: timing.skip_reason.map(str::to_owned),
            compositor_block: timing.compositor_block.map(|reason| {
                let source = reason.node().zip(repaints).and_then(|(node, batch)| {
                    batch
                        .entries
                        .iter()
                        .find(|entry| entry.node.to_raw() == node)?
                        .source
                        .as_ref()
                });
                CompositorBlock {
                    reason: reason.name().to_owned(),
                    node: reason.node().map(|id| id.to_string()),
                    secondary_node: reason.secondary_node().map(|id| id.to_string()),
                    component: source.map(|(component, _, _, _)| component.clone()),
                    source: source.map(|(_, path, line, column)| format!("{path}:{line}:{column}")),
                }
            }),
            in_flight_depth: timing.in_flight_depth,
        },
        script: ScriptBreakdownRecord {
            motion_ms: phase.motion_ms,
            dispatch_ms: phase.dispatch_ms,
            timer_ms: phase.timer_ms,
            raf_ms: phase.raf_ms,
            callback_ms: phase.callback_ms,
            flush_ms: phase.flush_ms,
            flush_before_callbacks_ms: phase.flush_before_callbacks_ms,
            io_ms: phase.io_ms,
            microtask_ms: phase.microtask_ms,
            job_checkpoints_ms: Some(phase.job_checkpoints_ms),
            cleanup_ms: phase.cleanup_ms,
            input_sync_layout_ms: phase.input_sync_layout_ms,
            script_sync_layout_ms: phase.script_sync_layout_ms,
            layout_cb_sync_ms: phase.layout_cb_sync_ms,
            style_flush_ms: phase.style_flush_ms,
            driver_ms: phase.driver_ms,
            mutation_ms: phase.mutation_ms,
            sync_layout_ms: phase.sync_layout_ms,
            sync_layout_work_ms: phase.sync_layout_work_ms,
            sync_layout_count: phase.sync_layout_count,
            layout_cb_ms: phase.layout_cb_ms,
            sync_ms: phase.sync_ms,
        },
        semantics: SemanticsRecord {
            semantics_ms: phase.semantics_ms,
            platform_views_ms: phase.platform_views_ms,
            accessibility_ms: phase.accessibility_ms,
            semantics_mode: phase.semantics_mode.name().to_owned(),
            semantics_nodes: phase.semantics_nodes,
        },
        layout: LayoutMetricsRecord {
            laywork_ms: phase.laywork_ms,
            canvas_record_ms: phase.canvas_record_ms,
            canvas_prepare_ms: phase.canvas_prepare_ms,
            layout_passes: phase.layout_passes,
            nodes_created: phase.nodes_created,
            ffi_batches: phase.ffi_batches,
            ffi_calls: phase.ffi_calls,
            style_resolves: phase.style_resolves,
            repaint_boundaries_dirtied: phase.repaint_boundaries_dirtied,
            text_reused: phase.text_reused,
            text_shaped: phase.text_shaped,
            text_ascii_fast_hits: frame.shapes_ascii_fast_hits,
            canvas_ops: phase.canvas_ops,
            canvas_segments: phase.canvas_segments,
            canvas_redraws: phase.canvas_redraws,
            canvas_reused: phase.canvas_reused,
            layout_cause: frame.layout_cause.to_owned(),
            updates: frame.updates,
            sets: frame.sets,
        },
        scene: SceneStatsRecord {
            draws: render.draws,
            passes: render.passes,
            layers: frame.layers,
            pictures: frame.pictures,
            picture_rebuilt: frame.picture_rebuilt,
            picture_reused: frame.picture_reused,
            textures: frame.textures,
            atlas_entries: frame.atlas_entries,
            atlas_hits: frame.atlas_hits,
            repainted_view_count: frame.repainted_view_count,
            vertex_bytes: render.vertex_bytes,
            uniform_bytes: render.uniform_bytes,
            stop_bytes: render.stop_bytes,
            extra_bytes: render.extra_bytes,
            mesh_upload_bytes: render.mesh_upload_bytes,
            atlas_upload_bytes: render.atlas_upload_bytes,
        },
        gpu: GpuTiming {
            state: frame.gpu.status.name().to_owned(),
            generation: frame.gpu.device_generation,
            frame_span_us: frame.gpu_timing.as_ref().map(|gpu| gpu.frame_span_us),
            passes_sum_us: frame.gpu_timing.as_ref().map(|gpu| gpu.passes_sum_us),
            passes: frame.gpu_timing.as_ref().map(|gpu| {
                gpu.passes
                    .iter()
                    .map(|pass| GpuPass {
                        kind: format!("{:?}", pass.kind),
                        slice: pass.slice_index,
                        draws: pass.draws,
                        start_us: pass.start_us,
                        duration_us: pass.duration_us,
                        shader_id: pass.shader_id().map(|id| id.0),
                        view_id: pass.view_id().map(str::to_owned),
                    })
                    .collect()
            }),
        },
        raster: RasterBreakdownRecord {
            picture_prepare_ms: raster.picture_prepare.as_secs_f64() * 1_000.0,
            glyph_prepare_ms: raster.glyph_prepare.as_secs_f64() * 1_000.0,
            compose_ms: raster.compose.as_secs_f64() * 1_000.0,
            encode_ms: raster.encode.as_secs_f64() * 1_000.0,
            raster_flush_ms: raster.flush.as_secs_f64() * 1_000.0,
            queue_submit_ms: raster.queue_submit.as_secs_f64() * 1_000.0,
            acquire_ms: raster.acquire.as_secs_f64() * 1_000.0,
            atlas_misses: raster.atlas.misses,
            atlas_evictions: raster.atlas.evictions,
            atlas_bytes: raster.atlas.bytes as u64,
            external_direct_import: raster.image_upload.external_direct_import,
            external_gpu_convert: raster.image_upload.external_gpu_convert,
            external_cpu_readback: raster.image_upload.external_cpu_readback,
            external_rejected: raster.image_upload.external_rejected,
            image_resident_bytes: raster.image_upload.resident_bytes,
            offscreen_peak_bytes: render.offscreen_peak_bytes,
            offscreen_passes: render.offscreen_passes,
            direct_present: render.direct_present,
            partial_redraw: render.partial_redraw,
            damage_area_pct: render.damage_area_pct,
            unbounded_glyph_runs: render.unbounded_glyph_runs,
        },
        runtime_sample: frame.runtime.map(|sample| RuntimeSample {
            promises: sample.promises,
            timers: sample.timers,
            requests: sample.requests,
            queued_events: sample.queued_events,
            queued_bytes: sample.queued_bytes,
            heap_bytes: sample.heap_bytes,
        }),
    }
}

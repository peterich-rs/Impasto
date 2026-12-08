use devtools_protocol::FrameRecord;
use impasto::ImpastoType;

use crate::analyzer::gantt;
use crate::store::frames;
use crate::types::DetailField;

pub(crate) const GROUP_COUNT: u32 = 6;

#[derive(ImpastoType)]
pub struct FrameSummary {
    pub id: String,
    pub ui_ms: f64,
    pub raster_ms: f64,
    pub gpu_ms: f64,
    pub e2e_ms: f64,
    pub budget_ms: f64,
    pub script_ms: f64,
    pub layout_ms: f64,
    pub record_ms: f64,
    pub other_ui_ms: f64,
    pub presented: bool,
    pub over_budget: bool,
    pub ui_over_budget: bool,
    pub raster_over_budget: bool,
    pub gpu_over_budget: bool,
    pub compositor_only: bool,
    pub missed_vsync: bool,
    pub dropped_vsyncs: u32,
    pub trigger: String,
    pub topology: String,
    pub nodes_created: u32,
    pub style_resolves: u32,
    pub text_shaped: u32,
    pub picture_rebuilt: u32,
    pub group_counts: Vec<u32>,
}

pub(crate) fn summarize(
    frame: &FrameRecord,
    fallback_budget: f64,
    hide_zero: bool,
) -> FrameSummary {
    let [script_ms, layout_ms, record_ms, other_ui_ms] = gantt::ui_totals(frame);
    let mut group_counts = Vec::with_capacity(GROUP_COUNT as usize);
    for group in 0..GROUP_COUNT {
        group_counts.push(visit_group(frame, group, hide_zero, "", None));
    }
    FrameSummary {
        id: frame.id.to_string(),
        ui_ms: frames::ui_duration(frame),
        raster_ms: frame.raster_ms,
        gpu_ms: frames::gpu_duration(frame),
        e2e_ms: frame.e2e_ms,
        budget_ms: frames::effective_budget(frame, fallback_budget),
        script_ms,
        layout_ms,
        record_ms,
        other_ui_ms,
        presented: frame.presented,
        over_budget: frame.over_budget,
        ui_over_budget: frame.ui_over_budget,
        raster_over_budget: frame.raster_over_budget,
        gpu_over_budget: frame.gpu_over_budget,
        compositor_only: frame.compositor_only,
        missed_vsync: frame.missed_vsync,
        dropped_vsyncs: frames::dropped_vsyncs(frame, fallback_budget),
        trigger: frame.trigger.clone(),
        topology: frame.topology.as_deref().unwrap_or("split").to_owned(),
        nodes_created: frame.nodes_created,
        style_resolves: frame.style_resolves,
        text_shaped: frame.text_shaped,
        picture_rebuilt: frame.picture_rebuilt,
        group_counts,
    }
}

pub(crate) fn group_fields(
    frame: &FrameRecord,
    group: u32,
    search: &str,
    hide_zero: bool,
) -> Vec<DetailField> {
    let needle = search.trim().to_ascii_lowercase();
    let mut out = Vec::new();
    visit_group(frame, group, hide_zero, &needle, Some(&mut out));
    out
}

pub(crate) fn js_fields(frame: &FrameRecord) -> Vec<DetailField> {
    let mut out = Vec::with_capacity(16);
    let mut emitter = Emitter::new(false, "", Some(&mut out));
    emitter.f64("script ms", frame.script_ms);
    emitter.f64("callback ms", frame.callback_ms);
    emitter.f64("microtask ms", frame.microtask_ms);
    emitter.f64("flush ms", frame.flush_ms);
    emitter.f64("flush before callbacks ms", frame.flush_before_callbacks_ms);
    emitter.f64("cleanup ms", frame.cleanup_ms);
    emitter.u32("updates", frame.updates);
    emitter.u32("sets", frame.sets);
    emitter.u32("nodes created", frame.nodes_created);
    emitter.u32("ffi batches", frame.ffi_batches);
    emitter.u32("ffi calls", frame.ffi_calls);
    emitter.u32("style resolves", frame.style_resolves);
    emitter.f64("canvas record ms", frame.canvas_record_ms);
    emitter.f64("canvas prepare ms", frame.canvas_prepare_ms);
    emitter.u32("canvas redraws", frame.canvas_redraws);
    emitter.u32("canvas reused", frame.canvas_reused);
    out
}

struct Emitter<'a> {
    hide_zero: bool,
    needle: &'a str,
    out: Option<&'a mut Vec<DetailField>>,
    count: u32,
}

impl<'a> Emitter<'a> {
    fn new(hide_zero: bool, needle: &'a str, out: Option<&'a mut Vec<DetailField>>) -> Self {
        Self {
            hide_zero,
            needle,
            out,
            count: 0,
        }
    }

    fn emit(&mut self, depth: u32, name: &str, format: impl FnOnce() -> String) {
        self.count += 1;
        let Some(out) = self.out.as_deref_mut() else {
            return;
        };
        let value = format();
        if !self.needle.is_empty()
            && !name.to_ascii_lowercase().contains(self.needle)
            && !value.to_ascii_lowercase().contains(self.needle)
        {
            return;
        }
        out.push(DetailField {
            name: name.to_owned(),
            value,
            depth,
        });
    }

    fn f64(&mut self, name: &str, value: f64) {
        if self.hide_zero && value == 0.0 {
            return;
        }
        self.emit(0, name, || format!("{value:.3}"));
    }

    fn opt_f64(&mut self, name: &str, value: Option<f64>) {
        match value {
            Some(v) => self.f64(name, v),
            None => self.emit(0, name, || "—".to_owned()),
        }
    }

    fn u32(&mut self, name: &str, value: u32) {
        if self.hide_zero && value == 0 {
            return;
        }
        self.emit(0, name, || value.to_string());
    }

    fn u64(&mut self, name: &str, value: u64) {
        if self.hide_zero && value == 0 {
            return;
        }
        self.emit(0, name, || value.to_string());
    }

    fn bool(&mut self, name: &str, value: bool) {
        self.emit(0, name, || value.to_string());
    }

    fn str(&mut self, name: &str, value: &str) {
        self.emit(0, name, || value.to_owned());
    }

    fn opt_str(&mut self, name: &str, value: Option<&str>) {
        self.emit(0, name, || value.unwrap_or("—").to_owned());
    }

    fn opt_u32(&mut self, name: &str, value: Option<u32>) {
        match value {
            Some(v) => self.u32(name, v),
            None => self.emit(0, name, || "—".to_owned()),
        }
    }
}

fn visit_group(
    frame: &FrameRecord,
    group: u32,
    hide_zero: bool,
    needle: &str,
    out: Option<&mut Vec<DetailField>>,
) -> u32 {
    let mut e = Emitter::new(hide_zero, needle, out);
    match group {
        0 => {
            e.u64("id", frame.id);
            e.u64("revision", frame.revision);
            e.f64("at ms", frame.at_ms);
            e.f64("budget ms", frame.budget_ms);
            e.f64("ui ms", frame.ui_ms);
            e.f64("raster ms", frame.raster_ms);
            e.f64("e2e ms", frame.e2e_ms);
            e.f64("work ms", frame.work_ms);
            e.f64("session ms", frame.session_ms);
            e.bool("presented", frame.presented);
            e.opt_str("present error", frame.present_error.as_deref());
            e.bool("over budget", frame.over_budget);
            e.bool("ui over budget", frame.ui_over_budget);
            e.bool("raster over budget", frame.raster_over_budget);
            e.bool("gpu over budget", frame.gpu_over_budget);
            e.bool("compositor only", frame.compositor_only);
            e.bool("missed vsync", frame.missed_vsync);
            e.str("trigger", &frame.trigger);
            e.opt_f64("target lead ms", frame.target_lead_ms);
            e.opt_f64("deadline overrun ms", frame.deadline_overrun_ms);
            e.opt_str("topology", frame.topology.as_deref());
            e.opt_str("skip reason", frame.skip_reason.as_deref());
            e.opt_u32("in flight depth", frame.in_flight_depth);
            e.u32("input events", frame.input_events);
            e.bool("direct present", frame.direct_present);
            e.bool("partial redraw", frame.partial_redraw);
            e.f64("damage area pct", f64::from(frame.damage_area_pct));
        }
        1 => {
            e.f64("script ms", frame.script_ms);
            e.f64("gesture ms", frame.gesture_ms);
            e.f64("motion ms", frame.motion_ms);
            e.f64("dispatch ms", frame.dispatch_ms);
            e.f64("timer ms", frame.timer_ms);
            e.f64("io ms", frame.io_ms);
            e.f64("raf ms", frame.raf_ms);
            e.f64("callback ms", frame.callback_ms);
            e.f64("microtask ms", frame.microtask_ms);
            e.f64("flush ms", frame.flush_ms);
            e.f64("flush before callbacks ms", frame.flush_before_callbacks_ms);
            e.f64("cleanup ms", frame.cleanup_ms);
            e.f64("driver ms", frame.driver_ms);
            e.f64("mutation ms", frame.mutation_ms);
            e.f64("sync ms", frame.sync_ms);
            e.u32("nodes created", frame.nodes_created);
            e.u32("ffi batches", frame.ffi_batches);
            e.u32("ffi calls", frame.ffi_calls);
            e.u32("updates", frame.updates);
            e.u32("sets", frame.sets);
            if let Some(cp) = frame.job_checkpoints_ms {
                for (idx, val) in cp.into_iter().enumerate() {
                    if !(hide_zero && val == 0.0) {
                        e.emit(1, &format!("job checkpoint {idx}"), || format!("{val:.3}"));
                    }
                }
            }
        }
        2 => {
            e.f64("layout ms", frame.layout_ms);
            e.f64("laywork ms", frame.laywork_ms);
            e.u32("layout passes", frame.layout_passes);
            e.str("layout cause", &frame.layout_cause);
            e.f64("layout cb ms", frame.layout_cb_ms);
            e.f64("layout cb sync ms", frame.layout_cb_sync_ms);
            e.f64("input sync layout ms", frame.input_sync_layout_ms);
            e.f64("script sync layout ms", frame.script_sync_layout_ms);
            e.f64("sync layout ms", frame.sync_layout_ms);
            e.f64("sync layout work ms", frame.sync_layout_work_ms);
            e.u32("sync layout count", frame.sync_layout_count);
            e.f64("style flush ms", frame.style_flush_ms);
            e.u32("style resolves", frame.style_resolves);
            e.u32("text shaped", frame.text_shaped);
            e.u32("text reused", frame.text_reused);
            e.u32("text ascii fast hits", frame.text_ascii_fast_hits);
        }
        3 => {
            e.f64("record ms", frame.record_ms);
            e.f64("canvas record ms", frame.canvas_record_ms);
            e.f64("canvas prepare ms", frame.canvas_prepare_ms);
            e.u32("canvas ops", frame.canvas_ops);
            e.u32("canvas segments", frame.canvas_segments);
            e.u32("canvas redraws", frame.canvas_redraws);
            e.u32("canvas reused", frame.canvas_reused);
            e.u32(
                "repaint boundaries dirtied",
                frame.repaint_boundaries_dirtied,
            );
            e.opt_u32("repainted view count", frame.repainted_view_count);
            e.f64("semantics ms", frame.semantics_ms);
            e.str("semantics mode", &frame.semantics_mode);
            e.u32("semantics nodes", frame.semantics_nodes);
            e.f64("platform views ms", frame.platform_views_ms);
            e.f64("accessibility ms", frame.accessibility_ms);
            e.u32("draws", frame.draws);
            e.u32("passes", frame.passes);
            e.u32("layers", frame.layers);
        }
        4 => {
            e.f64("queue ms", frame.queue_ms);
            e.f64("raster ms", frame.raster_ms);
            e.f64("submit ms", frame.submit_ms);
            e.f64("present ms", frame.present_ms);
            e.f64("surface present ms", frame.surface_present_ms);
            e.f64("picture prepare ms", frame.picture_prepare_ms);
            e.f64("glyph prepare ms", frame.glyph_prepare_ms);
            e.f64("compose ms", frame.compose_ms);
            e.f64("encode ms", frame.encode_ms);
            e.f64("raster flush ms", frame.raster_flush_ms);
            e.f64("queue submit ms", frame.queue_submit_ms);
            e.f64("acquire ms", frame.acquire_ms);
            e.u32("offscreen passes", frame.offscreen_passes);
            e.u32("unbounded glyph runs", frame.unbounded_glyph_runs);
            e.str("gpu state", &frame.gpu.state);
            e.u64("gpu generation", frame.gpu.generation);
            e.opt_f64("gpu frame span us", frame.gpu.frame_span_us);
            e.opt_f64("gpu passes sum us", frame.gpu.passes_sum_us);
            if let Some(passes) = &frame.gpu.passes {
                e.u32("gpu passes", passes.len() as u32);
            }
        }
        5 => {
            e.u32("pictures", frame.pictures);
            e.u32("picture rebuilt", frame.picture_rebuilt);
            e.u32("picture reused", frame.picture_reused);
            e.u32("textures", frame.textures);
            e.u32("atlas entries", frame.atlas_entries);
            e.u32("atlas hits", frame.atlas_hits);
            e.u32("atlas misses", frame.atlas_misses);
            e.u32("atlas evictions", frame.atlas_evictions);
            e.u64("atlas bytes", frame.atlas_bytes);
            e.u64("vertex bytes", frame.vertex_bytes);
            e.u64("uniform bytes", frame.uniform_bytes);
            e.u64("stop bytes", frame.stop_bytes);
            e.u64("extra bytes", frame.extra_bytes);
            e.u64("mesh upload bytes", frame.mesh_upload_bytes);
            e.u64("atlas upload bytes", frame.atlas_upload_bytes);
            e.u64("image resident bytes", frame.image_resident_bytes);
            e.u64("offscreen peak bytes", frame.offscreen_peak_bytes);
            e.u64("external direct import", frame.external_direct_import);
            e.u64("external gpu convert", frame.external_gpu_convert);
            e.u64("external cpu readback", frame.external_cpu_readback);
            e.u64("external rejected", frame.external_rejected);
            if let Some(sample) = &frame.runtime_sample {
                e.u64("runtime promises", sample.promises as u64);
                e.u64("runtime timers", sample.timers as u64);
                e.u64("runtime requests", sample.requests as u64);
                e.u64("runtime queued events", sample.queued_events as u64);
                e.u64("runtime queued bytes", sample.queued_bytes as u64);
                if let Some(heap) = sample.heap_bytes {
                    e.u64("runtime heap bytes", heap as u64);
                }
            }
        }
        _ => {}
    }
    e.count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_counts_match_emitted_group_fields() {
        let frame = FrameRecord {
            id: 42,
            presented: true,
            trigger: "vsync".to_owned(),
            ui_ms: 2.5,
            script_ms: 1.2,
            layout_ms: 0.6,
            record_ms: 0.4,
            raster_ms: 1.8,
            e2e_ms: 4.5,
            budget_ms: 8.33,
            nodes_created: 3,
            ..FrameRecord::default()
        };
        for hide_zero in [false, true] {
            let summary = summarize(&frame, 8.33, hide_zero);
            assert_eq!(summary.group_counts.len(), GROUP_COUNT as usize);
            for (group, &expected) in summary.group_counts.iter().enumerate() {
                let actual = group_fields(&frame, group as u32, "", hide_zero);
                assert_eq!(actual.len() as u32, expected, "group {group}");
            }
            let filtered = group_fields(&frame, 1, "nodes", hide_zero);
            assert_eq!(filtered.len(), 1);
            assert_eq!(filtered[0].name, "nodes created");
            assert_eq!(filtered[0].value, "3");
        }
    }
}

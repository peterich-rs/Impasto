//! Perfetto frame timeline, GPU measurement, and counter track serialization.

use std::collections::HashMap;

use super::builder::{Builder, SliceSpec};
use super::{
    COUNTER_TRACK_BASE_UUID, FALLBACK_RASTER_TRACK_UUID, FALLBACK_UI_TRACK_UUID,
    GPU_SUMMARY_TRACK_UUID, PLATFORM_TRACK_UUID, PROCESS_TRACK_UUID, QUEUE_TRACK_UUID,
};
use crate::host::diagnostics::pftrace::{COUNTER_UNIT_COUNT, COUNTER_UNIT_SIZE_BYTES};
use crate::host::diagnostics::store::TraceCapture;
use crate::host::diagnostics::timeline::{FieldValue, Queue};

impl Builder {
    pub(super) fn emit_frames(
        &mut self,
        capture: &TraceCapture,
        roots: &HashMap<(u64, Queue), u64>,
    ) {
        if capture.frames.is_empty() {
            return;
        }
        if capture.frames.iter().any(|frame| {
            !frame.schedule.compositor_only && !roots.contains_key(&(frame.number, Queue::Ui))
        }) {
            self.push_named_track(FALLBACK_UI_TRACK_UUID, PROCESS_TRACK_UUID, "UI summary", 3);
        }
        if capture
            .frames
            .iter()
            .any(|frame| !roots.contains_key(&(frame.number, Queue::Raster)))
        {
            self.push_named_track(
                FALLBACK_RASTER_TRACK_UUID,
                PROCESS_TRACK_UUID,
                "Raster summary",
                4,
            );
        }
        self.push_named_track(
            GPU_SUMMARY_TRACK_UUID,
            PROCESS_TRACK_UUID,
            "GPU measurements (frame-relative)",
            50,
        );

        let counter_specs: [(&str, i32); 18] = [
            ("Raster draws", COUNTER_UNIT_COUNT),
            ("Raster passes", COUNTER_UNIT_COUNT),
            ("Raster offscreen passes", COUNTER_UNIT_COUNT),
            ("Raster compute passes", COUNTER_UNIT_COUNT),
            ("Raster buffers created", COUNTER_UNIT_COUNT),
            ("Raster bind groups created", COUNTER_UNIT_COUNT),
            ("Upload vertex (bytes)", COUNTER_UNIT_SIZE_BYTES),
            ("Upload uniform (bytes)", COUNTER_UNIT_SIZE_BYTES),
            ("Upload stops (bytes)", COUNTER_UNIT_SIZE_BYTES),
            ("Upload extra (bytes)", COUNTER_UNIT_SIZE_BYTES),
            ("Upload mesh (bytes)", COUNTER_UNIT_SIZE_BYTES),
            ("Upload atlas (bytes)", COUNTER_UNIT_SIZE_BYTES),
            ("Offscreen allocated (bytes)", COUNTER_UNIT_SIZE_BYTES),
            ("Offscreen peak (bytes)", COUNTER_UNIT_SIZE_BYTES),
            ("Offscreen pooled (bytes)", COUNTER_UNIT_SIZE_BYTES),
            ("Offscreen transient (bytes)", COUNTER_UNIT_SIZE_BYTES),
            ("UI layout passes", COUNTER_UNIT_COUNT),
            ("UI text shaped", COUNTER_UNIT_COUNT),
        ];
        for (idx, (name, unit)) in counter_specs.iter().enumerate() {
            let uuid = COUNTER_TRACK_BASE_UUID + idx as u64;
            let rank = i32::try_from(100 + idx).unwrap_or(i32::MAX);
            self.push_counter_track(uuid, name, *unit, rank);
        }
        let ui_updates_uuid = COUNTER_TRACK_BASE_UUID + 18;
        let ui_sets_uuid = COUNTER_TRACK_BASE_UUID + 19;
        self.push_counter_track(ui_updates_uuid, "UI updates", COUNTER_UNIT_COUNT, 118);
        self.push_counter_track(ui_sets_uuid, "UI sets", COUNTER_UNIT_COUNT, 119);

        let has_runtime = capture.frames.iter().any(|f| f.runtime.is_some());
        let has_heap = capture
            .frames
            .iter()
            .any(|f| f.runtime.and_then(|r| r.heap_bytes).is_some());
        if has_heap {
            self.push_counter_track(
                COUNTER_TRACK_BASE_UUID + 20,
                "QuickJS heap (bytes)",
                COUNTER_UNIT_SIZE_BYTES,
                120,
            );
        }
        if has_runtime {
            self.push_counter_track(
                COUNTER_TRACK_BASE_UUID + 21,
                "JS promises",
                COUNTER_UNIT_COUNT,
                121,
            );
            self.push_counter_track(
                COUNTER_TRACK_BASE_UUID + 22,
                "JS timers",
                COUNTER_UNIT_COUNT,
                122,
            );
            self.push_counter_track(
                COUNTER_TRACK_BASE_UUID + 23,
                "JS requests",
                COUNTER_UNIT_COUNT,
                123,
            );
        }

        for frame in &capture.frames {
            let s = frame.schedule;
            let fields = [("frame_id", FieldValue::U64(frame.number))];
            let ui = roots.get(&(frame.number, Queue::Ui)).copied();
            let raster = roots.get(&(frame.number, Queue::Raster)).copied();
            let ui_track = ui.unwrap_or(FALLBACK_UI_TRACK_UUID);
            let raster_track = raster.unwrap_or(FALLBACK_RASTER_TRACK_UUID);
            if ui.is_none() && !s.compositor_only {
                let annotations = self.debug_annotations(&[
                    fields[0].clone(),
                    ("script_ms", FieldValue::F64(frame.script_ms)),
                    ("layout_ms", FieldValue::F64(frame.layout_ms)),
                    ("record_ms", FieldValue::F64(frame.record_ms)),
                ]);
                self.emit_slice(SliceSpec {
                    track_uuid: ui_track,
                    category: "impasto::frame",
                    name: "UI frame",
                    start: self.rel_ns(s.ui_start_ns),
                    end: self.rel_ns(s.ui_done_ns),
                    annotations,
                    flow_ids: Vec::new(),
                    terminating_flow_ids: Vec::new(),
                });
            }
            if raster.is_none() {
                let annotations = self.debug_annotations(&fields);
                self.emit_slice(SliceSpec {
                    track_uuid: raster_track,
                    category: "impasto::render",
                    name: "Raster frame",
                    start: self.rel_ns(s.raster_start_ns),
                    end: self.rel_ns(s.present_done_ns),
                    annotations,
                    flow_ids: Vec::new(),
                    terminating_flow_ids: Vec::new(),
                });
            }

            if let Some(vsync) = s.vsync_ns {
                let flow = self.flow();
                self.instant(
                    PLATFORM_TRACK_UUID,
                    vsync,
                    "Vsync received",
                    &fields,
                    (Some(flow), None),
                );
                let (track, timestamp, name) = if s.compositor_only {
                    (raster_track, s.raster_start_ns, "Raster started")
                } else {
                    (ui_track, s.ui_start_ns, "UI started")
                };
                self.instant(track, timestamp, name, &fields, (None, Some(flow)));
            }
            if !s.compositor_only {
                let enqueue = self.flow();
                let dequeue = self.flow();
                self.instant(
                    ui_track,
                    s.ui_done_ns,
                    "UI submitted",
                    &fields,
                    (Some(enqueue), None),
                );
                let queue_fields = [
                    fields[0].clone(),
                    (
                        "wait_ns",
                        FieldValue::U64(s.raster_start_ns.saturating_sub(s.ui_done_ns)),
                    ),
                ];
                self.instant(
                    QUEUE_TRACK_UUID,
                    s.ui_done_ns,
                    "Submission queued",
                    &queue_fields,
                    (Some(dequeue), Some(enqueue)),
                );
                self.instant(
                    raster_track,
                    s.raster_start_ns,
                    "Raster started",
                    &fields,
                    (None, Some(dequeue)),
                );
            }
            if s.present_start_ns.is_some() {
                self.instant(
                    raster_track,
                    s.present_done_ns,
                    "Present returned",
                    &fields,
                    (None, None),
                );
            }
            let status = [
                fields[0].clone(),
                (
                    "gpu_status",
                    FieldValue::Str(frame.gpu.status.name().to_owned()),
                ),
                ("gpu_over_budget", FieldValue::Bool(frame.gpu_over_budget)),
            ];
            self.instant(
                GPU_SUMMARY_TRACK_UUID,
                s.present_done_ns,
                "GPU timing status",
                &status,
                (None, None),
            );
            if let Some(timing) = &frame.gpu_timing {
                for pass in &timing.passes {
                    let mut fields = vec![
                        fields[0].clone(),
                        (
                            "device_generation",
                            FieldValue::U64(frame.gpu.device_generation),
                        ),
                        ("offset_us", FieldValue::F64(pass.start_us)),
                        ("duration_us", FieldValue::F64(pass.duration_us)),
                        ("draws", FieldValue::U64(u64::from(pass.draws))),
                    ];
                    if let Some(slice) = pass.slice_index {
                        fields.push(("slice_index", FieldValue::U64(slice as u64)));
                    }
                    if let Some(id) = pass.shader_id() {
                        fields.push(("shader_id", FieldValue::U64(id.0)));
                    }
                    if let Some(id) = pass.view_id() {
                        fields.push(("view_id", FieldValue::Str(id.to_owned())));
                    }
                    self.instant(
                        GPU_SUMMARY_TRACK_UUID,
                        s.present_done_ns,
                        &format!("{:?}", pass.kind),
                        &fields,
                        (None, None),
                    );
                }
            }

            let ui_ts = self.rel_ns(s.ui_done_ns);
            let raster_ts = self.rel_ns(s.present_done_ns);
            let r = frame.raster.render;
            let values: [i64; 18] = [
                i64::from(r.draws),
                i64::from(r.passes),
                i64::from(r.offscreen_passes),
                i64::from(r.compute_passes),
                i64::from(r.buffers_created),
                i64::from(r.bind_groups_created),
                i64::try_from(r.vertex_bytes).unwrap_or(i64::MAX),
                i64::try_from(r.uniform_bytes).unwrap_or(i64::MAX),
                i64::try_from(r.stop_bytes).unwrap_or(i64::MAX),
                i64::try_from(r.extra_bytes).unwrap_or(i64::MAX),
                i64::try_from(r.mesh_upload_bytes).unwrap_or(i64::MAX),
                i64::try_from(r.atlas_upload_bytes).unwrap_or(i64::MAX),
                i64::try_from(r.offscreen_alloc_bytes).unwrap_or(i64::MAX),
                i64::try_from(r.offscreen_peak_bytes).unwrap_or(i64::MAX),
                i64::try_from(r.pooled_texture_bytes).unwrap_or(i64::MAX),
                i64::try_from(r.transient_bytes).unwrap_or(i64::MAX),
                i64::from(frame.phases.layout_passes),
                i64::from(frame.phases.text_shaped),
            ];
            for (idx, value) in values.into_iter().enumerate() {
                let ts = if idx < 16 { raster_ts } else { ui_ts };
                self.emit_counter(COUNTER_TRACK_BASE_UUID + idx as u64, ts, value);
            }
            self.emit_counter(ui_updates_uuid, ui_ts, i64::from(frame.updates));
            self.emit_counter(ui_sets_uuid, ui_ts, i64::from(frame.sets));
            if let Some(runtime) = frame.runtime {
                if let Some(heap) = runtime.heap_bytes {
                    self.emit_counter(
                        COUNTER_TRACK_BASE_UUID + 20,
                        ui_ts,
                        i64::try_from(heap).unwrap_or(i64::MAX),
                    );
                }
                self.emit_counter(
                    COUNTER_TRACK_BASE_UUID + 21,
                    ui_ts,
                    i64::try_from(runtime.promises).unwrap_or(i64::MAX),
                );
                self.emit_counter(
                    COUNTER_TRACK_BASE_UUID + 22,
                    ui_ts,
                    i64::try_from(runtime.timers).unwrap_or(i64::MAX),
                );
                self.emit_counter(
                    COUNTER_TRACK_BASE_UUID + 23,
                    ui_ts,
                    i64::try_from(runtime.requests).unwrap_or(i64::MAX),
                );
            }
        }
    }
}

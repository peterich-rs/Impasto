use std::collections::HashMap;

use impasto::diagnostics::devtools_protocol::FrameRecord;
use serde_json::{Value, json};

use crate::store::frames;
use crate::types::{id, number, string};

pub(crate) const LANES: [&str; 5] = ["Platform", "UI", "Raster", "IO", "GPU · relative clock"];

pub(crate) struct Bar {
    pub id: String,
    pub label: String,
    pub lane: usize,
    pub depth: usize,
    pub start: f64,
    pub duration: f64,
    pub color: u16,
    pub fields: Value,
}

fn clamp_ui_stages(frame: &FrameRecord) -> [(&'static str, f64, u16); 29] {
    let scripted_sync = frame
        .script
        .script_sync_layout_ms
        .clamp(0., frame.timing.script_ms.max(0.));
    let script = (frame.timing.script_ms - scripted_sync).max(0.);
    let [dispatch_jobs, timer_jobs, raf_jobs, callback_jobs] = frame.script.job_checkpoints_ms;
    let mut scripted = [
        ("Motion", frame.script.motion_ms),
        ("Dispatch", frame.script.dispatch_ms),
        ("Jobs after dispatch", dispatch_jobs),
        ("Local I/O", frame.script.io_ms),
        ("Timers", frame.script.timer_ms),
        ("Jobs after timers", timer_jobs),
        ("Animation callbacks", frame.script.raf_ms),
        ("Jobs and motion completion", raf_jobs),
        ("Reactive flush", frame.script.flush_before_callbacks_ms),
        ("Frame callbacks", frame.script.callback_ms),
        ("Jobs after frame callbacks", callback_jobs),
        (
            "Post-callback flush",
            (frame.script.flush_ms - frame.script.flush_before_callbacks_ms).max(0.),
        ),
        ("Detached node cleanup", frame.script.cleanup_ms),
    ];
    let known = scripted.iter().map(|(_, ms)| ms.max(0.)).sum::<f64>();
    if known > script {
        for (_, duration) in &mut scripted {
            *duration *= script / known;
        }
    }
    let layout = frame.layout.laywork_ms.max(frame.timing.layout_ms);
    let post_sync =
        (frame.script.sync_layout_ms - frame.script.input_sync_layout_ms - scripted_sync).max(0.);
    let mut stages = [
        (
            "Gesture",
            (frame.timing.gesture_ms - frame.script.input_sync_layout_ms).max(0.),
            0,
        ),
        ("Input sync layout", frame.script.input_sync_layout_ms, 1),
        (scripted[0].0, scripted[0].1, 0),
        (scripted[1].0, scripted[1].1, 0),
        (scripted[2].0, scripted[2].1, 0),
        (scripted[3].0, scripted[3].1, 0),
        (scripted[4].0, scripted[4].1, 0),
        (scripted[5].0, scripted[5].1, 0),
        (scripted[6].0, scripted[6].1, 0),
        (scripted[7].0, scripted[7].1, 0),
        (scripted[8].0, scripted[8].1, 0),
        (scripted[9].0, scripted[9].1, 0),
        (scripted[10].0, scripted[10].1, 0),
        (scripted[11].0, scripted[11].1, 0),
        (scripted[12].0, scripted[12].1, 0),
        ("Script other", (script - known).max(0.), 0),
        ("Forced sync layout", scripted_sync, 1),
        ("Style flush", frame.script.style_flush_ms, 1),
        (
            "Layout",
            (layout - frame.script.sync_layout_work_ms).max(0.),
            1,
        ),
        (
            "List drivers and input follow-up",
            frame.script.driver_ms,
            0,
        ),
        (
            "Layout callbacks",
            (frame.script.layout_cb_ms - frame.script.layout_cb_sync_ms).max(0.),
            0,
        ),
        ("Post-script sync layout", post_sync, 1),
        ("Canvas record", frame.layout.canvas_record_ms, 2),
        ("Canvas prepare", frame.layout.canvas_prepare_ms, 2),
        ("Record", frame.timing.record_ms, 2),
        ("Semantics", frame.semantics.semantics_ms, 2),
        (
            "Platform view geometry",
            frame.semantics.platform_views_ms,
            2,
        ),
        (
            "Accessibility projection",
            frame.semantics.accessibility_ms,
            2,
        ),
        ("Other UI / host overhead", frame.timing.ui_ms, 3),
    ];
    let mut remaining = frame.timing.ui_ms.max(0.);
    for (_, duration, _) in &mut stages {
        *duration = duration.clamp(0., remaining);
        remaining = (remaining - *duration).max(0.);
    }
    stages
}

/// Mutually exclusive estimates used by both frame charts.
pub(crate) fn ui_stages(frame: &FrameRecord) -> impl Iterator<Item = (&'static str, f64, u16)> {
    clamp_ui_stages(frame).into_iter()
}

pub(crate) fn ui_totals(frame: &FrameRecord) -> [f64; 4] {
    let mut totals = [0.; 4];
    for (_, duration, color) in clamp_ui_stages(frame) {
        totals[usize::from(color)] += duration;
    }
    totals
}

pub(crate) fn matches_problem(frame: &FrameRecord, budget: f64, kind: &str) -> bool {
    let flags = frames::stage_flags(frame, budget);
    match kind {
        "script" | "layout" => {
            let totals = ui_totals(frame);
            let index = usize::from(kind == "layout");
            flags.ui && totals[index] > 0. && totals.iter().all(|value| *value <= totals[index])
        }
        "raster" => flags.raster,
        "gpu" => flags.gpu,
        "dropped" => frames::dropped_vsyncs(frame, budget) > 0 || frame.timing.missed_vsync,
        _ => flags.any() || frames::failed_or_skipped(frame) || frame.timing.missed_vsync,
    }
}

pub(crate) fn capture_has_spans(capture: Option<&Value>) -> bool {
    capture
        .and_then(|value| value["spans"].as_array())
        .is_some_and(|spans| !spans.is_empty())
}

fn span_color(span: &Value, lane: usize) -> u16 {
    if lane != 1 {
        return [3, 0, 4, 2, 5][lane];
    }
    let target = string(span, "target");
    if target.starts_with("impasto::script") {
        0
    } else if target.starts_with("impasto::layout") {
        1
    } else if target.starts_with("impasto::canvas") || target.starts_with("impasto::render::record")
    {
        2
    } else {
        3
    }
}

pub(crate) fn bars(frame: &FrameRecord, capture: Option<&Value>) -> Vec<Bar> {
    bars_with_options(frame, capture, true)
}

pub(crate) fn bars_with_options(
    frame: &FrameRecord,
    capture: Option<&Value>,
    include_fields: bool,
) -> Vec<Bar> {
    let mut bars = Vec::new();
    if let Some(spans) = capture
        .and_then(|value| value["spans"].as_array())
        .filter(|spans| !spans.is_empty())
    {
        let mut depth = HashMap::new();
        for span in spans {
            let lane = match string(span, "queue").to_ascii_lowercase().as_str() {
                "platform" => 0,
                "ui" => 1,
                "raster" => 2,
                "gpu" => 4,
                _ => 3,
            };
            let key = id(&span["id"]);
            let level = depth
                .get(&(lane, id(&span["parent_id"])))
                .map_or(0, |parent| parent + 1);
            depth.insert((lane, key.clone()), level);
            bars.push(Bar {
                id: key,
                label: string(span, "name").to_owned(),
                lane,
                depth: usize::min(level, 8),
                start: number(span, "offset_ns") / 1_000_000.,
                duration: (number(span, "duration_ns") / 1_000_000.).max(0.001),
                color: span_color(span, lane),
                fields: if include_fields {
                    span.clone()
                } else {
                    Value::Null
                },
            });
        }
    } else {
        let mut stage = |lane, start: f64, name: &str, duration, color| {
            if duration > 0.0 {
                bars.push(Bar {
                    id: name.to_owned(),
                    label: name.to_owned(),
                    lane,
                    depth: 0,
                    start,
                    duration,
                    color,
                    fields: if include_fields {
                        json!({"phase": name, "start_ms": start, "end_ms": start + duration, "duration_ms": duration})
                    } else {
                        Value::Null
                    },
                });
            }
            start + f64::max(duration, 0.0)
        };
        let mut cursor = 0.0;
        for (name, duration, color) in ui_stages(frame) {
            let label = if name == "Forced sync layout" && frame.script.sync_layout_count > 0 {
                format!("{name} (×{} in frame)", frame.script.sync_layout_count)
            } else {
                name.to_owned()
            };
            cursor = stage(1, cursor, &label, duration, color);
        }
        let mut raster = stage(
            0,
            frame.timing.ui_ms.max(0.),
            "Raster queue",
            frame.timing.queue_ms,
            3,
        );
        let raster_start = raster;
        let picture_prepare = frame.raster.picture_prepare_ms.max(0.);
        let glyph_prepare = frame.raster.glyph_prepare_ms.clamp(0., picture_prepare);
        raster = stage(
            2,
            raster,
            "Compile pictures",
            picture_prepare - glyph_prepare,
            4,
        );
        raster = stage(2, raster, "Prepare glyphs", glyph_prepare, 4);
        let mut remaining = frame.timing.present_ms.max(0.);
        for (name, duration) in [
            ("Encode", frame.raster.encode_ms),
            ("Acquire surface", frame.raster.acquire_ms),
            ("Raster flush", frame.raster.raster_flush_ms),
            ("Queue submit", frame.raster.queue_submit_ms),
            ("Surface present", frame.timing.surface_present_ms),
        ] {
            // Encode combines the work done on both sides of late acquire.
            let duration = duration.clamp(0., remaining);
            raster = stage(2, raster, name, duration, 4);
            remaining -= duration;
        }
        if let Some(error) = frame.timing.present_error.as_deref() {
            bars.push(Bar {
                id: "Present failed".to_owned(),
                label: "Present failed".to_owned(),
                lane: 2,
                depth: 0,
                start: raster,
                duration: remaining,
                color: 7,
                fields: if include_fields {
                    json!({"phase": "Present failed", "duration_ms": remaining, "reason": error})
                } else {
                    Value::Null
                },
            });
        } else {
            let label = if remaining == frame.timing.present_ms {
                "Present"
            } else {
                "Present overhead"
            };
            raster = stage(2, raster, label, remaining, 4);
            if raster <= raster_start && frame.timing.present_ms == 0.0 {
                stage(2, raster_start, "Raster work", frame.timing.raster_ms, 4);
            }
        }
    }
    if !bars.iter().any(|bar| bar.lane == 4) {
        for (index, pass) in frame.gpu.passes.iter().flatten().enumerate() {
            bars.push(Bar {
                id: format!("gpu-{index}"),
                label: pass.kind.clone(),
                lane: 4,
                depth: 0,
                start: pass.start_us / 1000.,
                duration: pass.duration_us / 1000.,
                color: 5,
                fields: if include_fields {
                    serde_json::to_value(pass).unwrap_or_default()
                } else {
                    Value::Null
                },
            });
        }
    }
    bars
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_breakdown_does_not_add_parent_spans_to_their_stages() {
        let mut frame = FrameRecord {
            timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                surface_present_ms: 0.25,
                present_ms: 5.,
                ..Default::default()
            },
            raster: impasto::diagnostics::devtools_protocol::RasterBreakdownRecord {
                picture_prepare_ms: 2.,
                glyph_prepare_ms: 0.5,
                compose_ms: 3.5,
                encode_ms: 2.,
                acquire_ms: 0.5,
                raster_flush_ms: 0.5,
                queue_submit_ms: 0.5,
                ..Default::default()
            },
            ..FrameRecord::default()
        };
        for error in [None, Some("acquire missed".to_owned())] {
            frame.timing.present_error = error;
            let stages = bars(&frame, None);
            let raster: Vec<_> = stages.iter().filter(|stage| stage.lane == 2).collect();
            assert_eq!(raster.iter().map(|stage| stage.duration).sum::<f64>(), 7.);
            assert_eq!(raster[0].duration, 1.5);
            assert_eq!(raster[1].duration, 0.5);
            assert!(
                raster
                    .windows(2)
                    .all(|pair| pair[0].start + pair[0].duration == pair[1].start)
            );
            assert_eq!(
                raster.iter().any(|stage| stage.label == "Present failed"),
                frame.timing.present_error.is_some(),
            );
        }
    }

    #[test]
    fn script_residual_keeps_layout_and_raster_queue_in_place() {
        let frame = FrameRecord {
            timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                ui_ms: 18.2,
                script_ms: 10.,
                layout_ms: 4.,
                record_ms: 1.,
                queue_ms: 0.3,
                ..Default::default()
            },
            script: impasto::diagnostics::devtools_protocol::ScriptBreakdownRecord {
                motion_ms: 0.4,
                layout_cb_ms: 1.1,
                ..Default::default()
            },
            layout: impasto::diagnostics::devtools_protocol::LayoutMetricsRecord {
                canvas_prepare_ms: 0.6,
                ..Default::default()
            },
            ..FrameRecord::default()
        };
        let bars = bars(&frame, None);
        let bar = |name| bars.iter().find(|bar| bar.label == name).expect("phase");
        assert!((bar("Script other").duration - 9.6).abs() < 0.001);
        assert!((bar("Layout").start - 10.).abs() < 0.001);
        assert!((bar("Layout callbacks").start - 14.).abs() < 0.001);
        assert!((bar("Other UI / host overhead").duration - 1.5).abs() < 0.001);
        assert!((bar("Raster queue").start - 18.2).abs() < 0.001);
    }

    #[test]
    fn forced_work_is_charged_once_and_both_charts_share_totals() {
        let frame = FrameRecord {
            timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                ui_ms: 18.,
                script_ms: 10.,
                layout_ms: 7.,
                record_ms: 2.,
                ..Default::default()
            },
            script: impasto::diagnostics::devtools_protocol::ScriptBreakdownRecord {
                callback_ms: 4.,
                script_sync_layout_ms: 6.,
                sync_layout_ms: 6.,
                sync_layout_work_ms: 5.,
                sync_layout_count: 2,
                ..Default::default()
            },
            layout: impasto::diagnostics::devtools_protocol::LayoutMetricsRecord {
                laywork_ms: 8.,
                ..Default::default()
            },
            ..FrameRecord::default()
        };
        assert_eq!(ui_totals(&frame), [4., 9., 2., 3.]);
        let chart = bars(&frame, None);
        assert_eq!(
            chart
                .iter()
                .filter(|bar| bar.lane == 1)
                .map(|bar| bar.duration)
                .sum::<f64>(),
            18.
        );
        assert!(
            chart
                .iter()
                .any(|bar| bar.label == "Forced sync layout (×2 in frame)" && bar.duration == 6.)
        );
    }

    #[test]
    fn ui_totals_matches_ui_stages_across_clamping_and_scaling_cases() {
        let cases = [
            FrameRecord::default(),
            FrameRecord {
                timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                    ui_ms: 0.4,
                    gesture_ms: 0.2,
                    script_ms: 0.8,
                    layout_ms: 0.5,
                    record_ms: 0.4,
                    ..Default::default()
                },
                script: impasto::diagnostics::devtools_protocol::ScriptBreakdownRecord {
                    input_sync_layout_ms: 0.1,
                    motion_ms: 0.5,
                    dispatch_ms: 0.6,
                    flush_ms: 0.3,
                    ..Default::default()
                },
                ..FrameRecord::default()
            },
            FrameRecord {
                timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                    ui_ms: 12.5,
                    script_ms: 4.0,
                    record_ms: 0.7,
                    ..Default::default()
                },
                script: impasto::diagnostics::devtools_protocol::ScriptBreakdownRecord {
                    script_sync_layout_ms: 1.5,
                    job_checkpoints_ms: [0.3, 0.2, 0.4, 0.5],
                    motion_ms: 1.2,
                    dispatch_ms: 0.9,
                    flush_before_callbacks_ms: 0.6,
                    flush_ms: 1.1,
                    sync_layout_ms: 2.7,
                    sync_layout_work_ms: 1.8,
                    layout_cb_ms: 0.8,
                    layout_cb_sync_ms: 0.2,
                    ..Default::default()
                },
                semantics: impasto::diagnostics::devtools_protocol::SemanticsRecord {
                    semantics_ms: 0.1,
                    platform_views_ms: 0.2,
                    accessibility_ms: 0.1,
                    ..Default::default()
                },
                layout: impasto::diagnostics::devtools_protocol::LayoutMetricsRecord {
                    laywork_ms: 3.1,
                    canvas_record_ms: 0.4,
                    canvas_prepare_ms: 0.3,
                    ..Default::default()
                },
                ..FrameRecord::default()
            },
        ];
        for frame in &cases {
            let mut expected = [0.; 4];
            for (_, duration, color) in ui_stages(frame) {
                expected[usize::from(color)] += duration;
            }
            let actual = ui_totals(frame);
            for i in 0..4 {
                assert!(
                    (actual[i] - expected[i]).abs() < 1e-12,
                    "channel {i}: actual={} expected={}",
                    actual[i],
                    expected[i]
                );
            }
        }
    }
}

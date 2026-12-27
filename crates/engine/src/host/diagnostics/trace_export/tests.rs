use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::sync::Arc;

use crate::raster::{GpuFrameTiming, GpuPassKind, GpuPassTiming, GpuSample, GpuTimingStatus};
use prost::Message;

use super::encode;
use crate::host::diagnostics::pftrace::{
    EVENT_TYPE_COUNTER, EVENT_TYPE_SLICE_BEGIN, EVENT_TYPE_SLICE_END, Trace,
};
use crate::host::diagnostics::store::{FrameSample, TraceCapture};
use crate::host::diagnostics::telemetry::ScheduleTiming;
use crate::host::diagnostics::timeline::{CapturedSpan, Queue};

fn sample_frame(number: u64, with_gpu: bool) -> FrameSample {
    let mut frame = FrameSample {
        number,
        schedule: ScheduleTiming {
            vsync_ns: Some(1_000_000),
            ui_start_ns: 1_050_000,
            ui_done_ns: 1_500_000,
            raster_start_ns: 1_550_000,
            submit_done_ns: Some(1_850_000),
            present_start_ns: Some(1_600_000),
            present_done_ns: 1_900_000,
            budget_ns: 8_333_333,
            missed_vsync: false,
            ..ScheduleTiming::default()
        },
        updates: 3,
        sets: 5,
        runtime: Some(crate::session::RuntimeSample {
            promises: 1,
            timers: 2,
            requests: 0,
            queued_events: 0,
            queued_bytes: 0,
            heap_bytes: Some(65536),
        }),
        ..FrameSample::default()
    };
    frame.raster.render.draws = 12;
    frame.raster.render.passes = 2;
    frame.phases.layout_passes = 2;
    frame.phases.text_shaped = 4;
    if with_gpu {
        frame.gpu = GpuSample {
            frame_id: number,
            device_generation: 7,
            status: GpuTimingStatus::Ready,
        };
        frame.gpu_timing = Some(Arc::new(GpuFrameTiming {
            clock_start_us: 100.0,
            frame_span_us: 400.0,
            passes_sum_us: 450.0,
            passes: vec![
                GpuPassTiming {
                    kind: GpuPassKind::BackdropBlur,
                    source: None,
                    slice_index: Some(0),
                    draws: 4,
                    start_us: 0.0,
                    duration_us: 250.0,
                },
                GpuPassTiming {
                    kind: GpuPassKind::Main,
                    source: None,
                    slice_index: Some(0),
                    draws: 8,
                    start_us: 100.0,
                    duration_us: 200.0,
                },
            ],
        }));
    }
    frame
}

fn fixture() -> TraceCapture {
    let span = |id, parent_id, name, start_ns, end_ns| CapturedSpan {
        id,
        parent_id,
        frame_id: Some(42),
        queue: Queue::Ui,
        thread_id: 1,
        thread_name: "main".into(),
        target: if name == "frame" {
            "impasto::frame"
        } else {
            "impasto::layout"
        },
        name: Cow::Borrowed(name),
        file: Some("layout.rs"),
        line: Some(1),
        start_ns,
        end_ns,
        ..CapturedSpan::default()
    };

    let mut queued_behind_42 = sample_frame(43, false);
    queued_behind_42.schedule = ScheduleTiming {
        ui_start_ns: 1_510_000,
        ui_done_ns: 1_530_000,
        raster_start_ns: 1_950_000,
        present_start_ns: Some(2_000_000),
        present_done_ns: 2_100_000,
        ..ScheduleTiming::default()
    };
    TraceCapture {
        id: 1,
        started_ns: 1_000_000,
        stopped_ns: 2_200_000,
        frames: VecDeque::from([sample_frame(42, true), queued_behind_42]),
        spans: VecDeque::from([
            span(3, Some(1), "layout", 1_200_000, 1_245_000),
            span(2, Some(1), "layout", 1_105_000, 1_150_000),
            span(5, Some(4), "taffy_compute", 1_300_000, 1_305_000),
            span(4, Some(1), "layout", 1_300_000, 1_345_000),
            span(1, None, "frame", 1_050_000, 1_500_000),
        ]),
        ..TraceCapture::default()
    }
}

#[test]
fn encodes_nested_spans_flows_counters_and_frame_relative_gpu() {
    let bytes = encode(&fixture());
    let decoded = Trace::decode(&bytes[..]).expect("valid protobuf");
    let mut depth: HashMap<u64, i32> = HashMap::new();
    let mut starts = 0;
    let mut ends = 0;
    let mut counters = 0;
    for ev in decoded
        .packet
        .iter()
        .filter_map(|packet| packet.track_event.as_ref())
    {
        let track = ev.track_uuid.unwrap();
        starts += ev.flow_ids.len();
        ends += ev.terminating_flow_ids.len();
        match ev.r#type {
            Some(EVENT_TYPE_SLICE_BEGIN) => *depth.entry(track).or_default() += 1,
            Some(EVENT_TYPE_SLICE_END) => {
                let entry = depth.entry(track).or_default();
                *entry -= 1;
                assert!(*entry >= 0, "unbalanced slice end on track {track}");
            }
            Some(EVENT_TYPE_COUNTER) => counters += 1,
            _ => {}
        }
    }
    assert!(depth.values().all(|depth| *depth == 0));
    assert_eq!((starts, ends, counters), (5, 5, 48));

    if let Some(path) = std::env::var_os("IMPASTO_TEST_TRACE") {
        fs::write(path, bytes).expect("write Perfetto integration fixture");
    }
}

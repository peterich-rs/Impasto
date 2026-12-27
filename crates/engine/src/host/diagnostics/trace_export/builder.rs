//! Perfetto protobuf trace packet builder.

use std::ops::Range;

use prost::encoding::message;

use super::intern::InternTable;
use super::{
    FIRST_SPAN_TRACK_UUID, GPU_SUMMARY_TRACK_UUID, PLATFORM_TRACK_UUID, PROCESS_TRACK_UUID,
    QUEUE_TRACK_UUID, SEQUENCE_ID,
};
use crate::host::diagnostics::pftrace::{
    CHILD_ORDERING_EXPLICIT, CounterDescriptor, DebugAnnotation, EVENT_TYPE_COUNTER,
    EVENT_TYPE_INSTANT, EVENT_TYPE_SLICE_BEGIN, EVENT_TYPE_SLICE_END, ProcessDescriptor,
    SEQ_INCREMENTAL_STATE_CLEARED, SEQ_NEEDS_INCREMENTAL_STATE, TracePacket, TrackDescriptor,
    TrackEvent,
};
use crate::host::diagnostics::timeline::FieldValue;

pub(super) struct Builder {
    start_ns: u64,
    pub(super) intern: InternTable,
    descriptors: Vec<u8>,
    event_bytes: Vec<u8>,
    events: Vec<EncodedEvent>,
    pub(super) next_track: u64,
    next_flow: u64,
}

struct EncodedEvent {
    timestamp: u64,
    bytes: Range<usize>,
}

pub(super) struct SliceSpec<'a> {
    pub(super) track_uuid: u64,
    pub(super) category: &'a str,
    pub(super) name: &'a str,
    pub(super) start: u64,
    pub(super) end: u64,
    pub(super) annotations: Vec<DebugAnnotation>,
    pub(super) flow_ids: Vec<u64>,
    pub(super) terminating_flow_ids: Vec<u64>,
}

impl Builder {
    pub(super) fn new(start_ns: u64) -> Self {
        let pid = i32::try_from(std::process::id()).unwrap_or(1);
        let mut builder = Self {
            start_ns,
            intern: InternTable::new(),
            descriptors: Vec::new(),
            event_bytes: Vec::new(),
            events: Vec::new(),
            next_track: FIRST_SPAN_TRACK_UUID,
            next_flow: 1,
        };
        builder.push_descriptor(TrackDescriptor {
            uuid: Some(PROCESS_TRACK_UUID),
            name: Some("Impasto".to_owned()),
            process: Some(ProcessDescriptor {
                pid: Some(pid),
                process_name: Some("Impasto".to_owned()),
            }),
            child_ordering: Some(CHILD_ORDERING_EXPLICIT),
            ..Default::default()
        });
        builder.push_named_track(PLATFORM_TRACK_UUID, PROCESS_TRACK_UUID, "Platform", 1);
        builder.push_named_track(
            QUEUE_TRACK_UUID,
            PROCESS_TRACK_UUID,
            "UI to Raster Queue",
            2,
        );
        builder
    }

    pub(super) fn rel_ns(&self, ns: u64) -> u64 {
        ns.saturating_sub(self.start_ns)
    }

    fn push_descriptor(&mut self, descriptor: TrackDescriptor) {
        let packet = TracePacket {
            track_descriptor: Some(descriptor),
            ..Default::default()
        };
        message::encode(1, &packet, &mut self.descriptors);
    }

    pub(super) fn push_named_track(&mut self, uuid: u64, parent_uuid: u64, name: &str, rank: i32) {
        self.push_descriptor(TrackDescriptor {
            uuid: Some(uuid),
            parent_uuid: Some(parent_uuid),
            name: Some(name.to_owned()),
            sibling_order_rank: Some(rank),
            child_ordering: Some(CHILD_ORDERING_EXPLICIT),
            ..Default::default()
        });
    }

    pub(super) fn push_counter_track(&mut self, uuid: u64, name: &str, unit: i32, rank: i32) {
        self.push_descriptor(TrackDescriptor {
            uuid: Some(uuid),
            parent_uuid: Some(PROCESS_TRACK_UUID),
            name: Some(name.to_owned()),
            sibling_order_rank: Some(rank),
            counter: Some(CounterDescriptor {
                unit: Some(unit),
                unit_name: None,
            }),
            ..Default::default()
        });
    }

    pub(super) fn push_event(&mut self, timestamp: u64, event: TrackEvent) {
        let packet = TracePacket {
            timestamp: Some(timestamp),
            track_event: Some(event),
            trusted_packet_sequence_id: Some(SEQUENCE_ID),
            sequence_flags: Some(SEQ_NEEDS_INCREMENTAL_STATE),
            ..Default::default()
        };
        let start = self.event_bytes.len();
        message::encode(1, &packet, &mut self.event_bytes);
        self.events.push(EncodedEvent {
            timestamp,
            bytes: start..self.event_bytes.len(),
        });
    }

    pub(super) fn debug_annotations(
        &mut self,
        fields: &[(&'static str, FieldValue)],
    ) -> Vec<DebugAnnotation> {
        fields
            .iter()
            .map(|(key, value)| {
                // Keep the JavaScript sample annotation self-describing so a
                // host tool can enrich it without rewriting interning state.
                if let ("js_stack", FieldValue::Str(stack)) = (*key, value) {
                    return DebugAnnotation {
                        name: Some((*key).to_owned()),
                        string_value: Some(stack.clone()),
                        ..Default::default()
                    };
                }
                let name_iid = Some(self.intern.annotation(key));
                match value {
                    FieldValue::I64(v) => DebugAnnotation {
                        name_iid,
                        int_value: Some(*v),
                        ..Default::default()
                    },
                    FieldValue::U64(v) => DebugAnnotation {
                        name_iid,
                        uint_value: Some(*v),
                        ..Default::default()
                    },
                    FieldValue::F64(v) => DebugAnnotation {
                        name_iid,
                        double_value: Some(*v),
                        ..Default::default()
                    },
                    FieldValue::Bool(v) => DebugAnnotation {
                        name_iid,
                        bool_value: Some(*v),
                        ..Default::default()
                    },
                    FieldValue::Str(v) => DebugAnnotation {
                        name_iid,
                        string_value: Some(v.clone()),
                        ..Default::default()
                    },
                }
            })
            .collect()
    }

    pub(super) fn emit_slice(&mut self, spec: SliceSpec<'_>) {
        let cat_iid = self.intern.category(spec.category);
        let name_iid = self.intern.name(spec.name);
        self.push_event(
            spec.start,
            TrackEvent {
                category_iids: vec![cat_iid],
                name_iid: Some(name_iid),
                r#type: Some(EVENT_TYPE_SLICE_BEGIN),
                track_uuid: Some(spec.track_uuid),
                debug_annotations: spec.annotations,
                flow_ids: spec.flow_ids,
                terminating_flow_ids: spec.terminating_flow_ids,
                ..Default::default()
            },
        );
        self.push_event(
            spec.end.max(spec.start),
            TrackEvent {
                r#type: Some(EVENT_TYPE_SLICE_END),
                track_uuid: Some(spec.track_uuid),
                ..Default::default()
            },
        );
    }

    pub(super) fn emit_counter(&mut self, track_uuid: u64, ts_ns: u64, value: i64) {
        self.push_event(
            ts_ns,
            TrackEvent {
                r#type: Some(EVENT_TYPE_COUNTER),
                track_uuid: Some(track_uuid),
                counter_value: Some(value),
                ..Default::default()
            },
        );
    }

    pub(super) fn end_slice(&mut self, track_uuid: u64, at: u64) {
        self.push_event(
            self.rel_ns(at),
            TrackEvent {
                r#type: Some(EVENT_TYPE_SLICE_END),
                track_uuid: Some(track_uuid),
                ..Default::default()
            },
        );
    }

    pub(super) fn instant(
        &mut self,
        track: u64,
        at: u64,
        name: &str,
        fields: &[(&'static str, FieldValue)],
        flows: (Option<u64>, Option<u64>),
    ) {
        let name_iid = self.intern.name(name);
        let category = if track == GPU_SUMMARY_TRACK_UUID {
            "impasto::gpu"
        } else {
            "impasto::schedule"
        };
        let category_iid = self.intern.category(category);
        let debug_annotations = self.debug_annotations(fields);
        self.push_event(
            self.rel_ns(at),
            TrackEvent {
                category_iids: vec![category_iid],
                name_iid: Some(name_iid),
                r#type: Some(EVENT_TYPE_INSTANT),
                track_uuid: Some(track),
                debug_annotations,
                flow_ids: flows.0.into_iter().collect(),
                terminating_flow_ids: flows.1.into_iter().collect(),
                ..TrackEvent::default()
            },
        );
    }

    pub(super) fn flow(&mut self) -> u64 {
        let flow = self.next_flow;
        self.next_flow += 1;
        flow
    }

    pub(super) fn finish(mut self) -> Vec<u8> {
        // TrackEvent field values and annotations can be freed as each packet
        // is built. Only encoded bytes and the timestamp sort index are kept.
        let interned = TracePacket {
            trusted_packet_sequence_id: Some(SEQUENCE_ID),
            sequence_flags: Some(SEQ_INCREMENTAL_STATE_CLEARED),
            interned_data: self.intern.take_pending(),
            ..Default::default()
        };
        let mut trace = Vec::with_capacity(
            message::encoded_len(1, &interned) + self.descriptors.len() + self.event_bytes.len(),
        );
        message::encode(1, &interned, &mut trace);
        trace.extend(self.descriptors);
        self.events
            .sort_unstable_by_key(|event| (event.timestamp, event.bytes.start));
        for event in self.events {
            trace.extend_from_slice(&self.event_bytes[event.bytes]);
        }
        trace
    }
}

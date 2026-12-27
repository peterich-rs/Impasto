//! Perfetto span lane assignment and handoff flow serialization.

use std::collections::{BTreeMap, HashMap, VecDeque};

use super::PROCESS_TRACK_UUID;
use super::builder::Builder;
use crate::host::diagnostics::pftrace::{EVENT_TYPE_INSTANT, EVENT_TYPE_SLICE_BEGIN, TrackEvent};
use crate::host::diagnostics::timeline::{CapturedSpan, FieldValue, Queue};

impl Builder {
    fn handoff_flows<'a>(
        &mut self,
        spans: impl IntoIterator<Item = &'a CapturedSpan>,
    ) -> HashMap<u64, (Vec<u64>, Vec<u64>)> {
        #[derive(Default)]
        struct Handoff<'a> {
            start: Option<&'a CapturedSpan>,
            end: Option<&'a CapturedSpan>,
        }
        let mut handoffs = BTreeMap::new();
        for span in spans {
            let field = |name| {
                span.fields.iter().find_map(|(key, value)| {
                    if *key == name
                        && let FieldValue::U64(id) = value
                    {
                        Some(*id)
                    } else {
                        None
                    }
                })
            };
            let (kind, start, id, owner) = match span.name.as_ref() {
                "image_requested" => (0, true, field("request_id"), 0),
                "image_job" => (0, false, field("request_id"), 0),
                "image_ready" => (1, true, field("request_id"), 0),
                "image_cache_apply" => (1, false, field("request_id"), 0),
                "uikit_publish" => (2, true, field("serial"), field("surface").unwrap_or(0)),
                "uikit_ack" => (2, false, field("serial"), field("surface").unwrap_or(0)),
                _ => continue,
            };
            let Some(id) = id else { continue };
            let handoff: &mut Handoff<'_> = handoffs.entry((kind, owner, id)).or_default();
            if start {
                handoff.start = Some(span);
            } else {
                handoff.end = Some(span);
            }
        }
        let mut flows: HashMap<u64, (Vec<u64>, Vec<u64>)> = HashMap::new();
        for handoff in handoffs.values() {
            if let (Some(start), Some(end)) = (handoff.start, handoff.end)
                && start.start_ns <= end.start_ns
            {
                let flow = self.flow();
                flows.entry(start.id).or_default().0.push(flow);
                flows.entry(end.id).or_default().1.push(flow);
            }
        }
        flows
    }

    pub(super) fn emit_spans(
        &mut self,
        spans: &VecDeque<CapturedSpan>,
    ) -> HashMap<(u64, Queue), u64> {
        #[derive(Default)]
        struct Lane {
            track: u64,
            open: Vec<(u64, u64)>,
        }

        let mut flows = self.handoff_flows(spans);
        let mut by_queue: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for span in spans {
            by_queue
                .entry((span.thread_id, span.queue))
                .or_default()
                .push(span);
        }
        let mut roots = HashMap::new();
        for ((_, queue), mut entries) in by_queue {
            entries.sort_by_key(|span| (span.start_ns, span.id));
            let mut lanes: Vec<Lane> = Vec::new();
            let name = format!("{} · {}", queue.name(), entries[0].thread_name);
            for span in entries {
                for lane in &mut lanes {
                    while let Some(&(id, end)) = lane.open.last() {
                        if end > span.start_ns || Some(id) == span.parent_id && end == span.start_ns
                        {
                            break;
                        }
                        lane.open.pop();
                        self.end_slice(lane.track, end);
                    }
                }
                // A historical interval or explicit sibling can overlap an open slice.
                // Perfetto stacks are LIFO, so place that interval on a separate track.
                let lane_index = lanes
                    .iter()
                    .position(|lane| {
                        lane.open.last().is_some_and(|&(id, end)| {
                            Some(id) == span.parent_id && end >= span.end_ns
                        })
                    })
                    .or_else(|| lanes.iter().position(|lane| lane.open.is_empty()));
                let index = lane_index.unwrap_or_else(|| {
                    let index = lanes.len();
                    let track = self.next_track;
                    self.next_track += 1;
                    let label = if index == 0 {
                        name.clone()
                    } else {
                        format!("{name} · {}", index + 1)
                    };
                    self.push_named_track(track, PROCESS_TRACK_UUID, &label, 10);
                    lanes.push(Lane {
                        track,
                        ..Lane::default()
                    });
                    index
                });
                let lane = &mut lanes[index];
                if let Some(frame) = span.frame_id
                    && !span.is_instant
                    && matches!(
                        (queue, span.target, span.name.as_ref()),
                        (Queue::Ui, "impasto::frame", "frame")
                            | (Queue::Raster, "impasto::render", "raster")
                    )
                {
                    roots.insert((frame, queue), lane.track);
                }

                let cat_iid = self.intern.category(span.target);
                let name_iid = self.intern.name(span.name.as_ref());
                let source_location_iid = span.file.map(|file| {
                    self.intern
                        .source_location(file, span.name.as_ref(), span.line.unwrap_or(0))
                });
                let mut debug_annotations = self.debug_annotations(&span.fields);
                debug_annotations
                    .extend(self.debug_annotations(&[("span_id", FieldValue::U64(span.id))]));
                if let Some(frame_id) = span.frame_id {
                    debug_annotations
                        .extend(self.debug_annotations(&[("frame_id", FieldValue::U64(frame_id))]));
                }
                if let Some(parent_id) = span.parent_id {
                    debug_annotations.extend(
                        self.debug_annotations(&[("parent_span_id", FieldValue::U64(parent_id))]),
                    );
                }
                let (flow_ids, terminating_flow_ids) = flows.remove(&span.id).unwrap_or_default();
                self.push_event(
                    self.rel_ns(span.start_ns),
                    TrackEvent {
                        category_iids: vec![cat_iid],
                        name_iid: Some(name_iid),
                        source_location_iid,
                        r#type: Some(if span.is_instant {
                            EVENT_TYPE_INSTANT
                        } else {
                            EVENT_TYPE_SLICE_BEGIN
                        }),
                        track_uuid: Some(lane.track),
                        debug_annotations,
                        flow_ids,
                        terminating_flow_ids,
                        ..Default::default()
                    },
                );
                if !span.is_instant {
                    if span.start_ns == span.end_ns {
                        self.end_slice(lane.track, span.end_ns);
                    } else {
                        lane.open.push((span.id, span.end_ns));
                    }
                }
            }
            for lane in lanes {
                for (_, end) in lane.open.into_iter().rev() {
                    self.end_slice(lane.track, end);
                }
            }
        }
        roots
    }
}

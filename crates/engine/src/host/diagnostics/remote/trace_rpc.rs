//! Trace capture, summary, span inspection, and `.pftrace` export RPC handlers.

use std::sync::Arc;

use crate::diagnostics::devtools_protocol::BinaryMsgType;
use serde_json::{Value, json};
use tokio::task::JoinSet;
use tokio_tungstenite::tungstenite::Message;

use super::{PENDING_RPC_LIMIT, RpcContext, binary, error, response, text};
use crate::host::diagnostics::store::{CaptureOptions, TraceCapture};
use crate::host::diagnostics::timeline::{FieldValue, TraceDetail};
use crate::host::diagnostics::{DiagnosticsStore, remote_frame, trace_export};

const FRAME_SPAN_LIMIT: usize = 512;

pub(super) struct Capture {
    hub: Arc<DiagnosticsStore>,
    id: u64,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.hub.cancel_capture(self.id);
    }
}

pub(super) fn handle(
    ctx: &RpcContext<'_>,
    recording: &mut Option<Capture>,
    pending: &mut JoinSet<Message>,
) -> Option<Message> {
    let hub = &ctx.agent.hub;
    let params = ctx.params;
    let id = ctx.id;
    Some(match ctx.method {
        "trace.start" => {
            let Some(options) = capture_options(params) else {
                return Some(ctx.fail(-32602, "invalid trace options"));
            };
            let Some(capture_id) = hub.begin_capture(None, options) else {
                return Some(ctx.fail(-32002, "trace capture busy"));
            };
            *recording = Some(Capture {
                hub: Arc::clone(hub),
                id: capture_id,
            });
            ctx.ok(json!({"id": capture_id}))
        }
        "trace.stop" => {
            if pending.len() >= PENDING_RPC_LIMIT {
                return Some(ctx.fail(-32002, "too many pending requests"));
            }
            let Some(capture) = recording.take() else {
                return Some(ctx.fail(-32003, "no active trace capture"));
            };
            pending.spawn_blocking(move || match capture.hub.take_capture(capture.id) {
                Some(archive) => text(response(Some(id), capture_summary(&archive))),
                None => text(error(Some(id), -32003, "trace capture unavailable")),
            });
            return None;
        }
        "trace.export_pftrace" => {
            let Some(archive) = hub.latest_capture().filter(|archive| {
                params["capture_id"].is_null() || params["capture_id"].as_u64() == Some(archive.id)
            }) else {
                return Some(ctx.fail(-32003, "trace capture unavailable"));
            };
            if pending.len() >= PENDING_RPC_LIMIT {
                return Some(ctx.fail(-32002, "too many pending requests"));
            }
            pending.spawn_blocking(move || {
                binary(
                    id,
                    BinaryMsgType::TraceExport,
                    &trace_export::encode(&archive),
                )
            });
            return None;
        }
        "trace.get_frame_spans" => match (
            hub.latest_capture()
                .filter(|archive| params["capture_id"].as_u64() == Some(archive.id)),
            params["frame_id"].as_u64(),
        ) {
            (Some(archive), Some(frame_id)) => frame_spans(&archive, frame_id).map_or_else(
                || ctx.fail(-32003, "frame is outside the retained capture"),
                |v| ctx.ok(v),
            ),
            _ => ctx.fail(-32003, "capture or frame unavailable"),
        },
        _ => ctx.fail(-32601, "unknown method"),
    })
}

fn capture_options(params: &Value) -> Option<CaptureOptions> {
    let detail = match params["detail"].as_str() {
        Some("detailed") => TraceDetail::Detailed,
        Some("stages") => TraceDetail::Stages,
        None if params["detail"].is_null() => TraceDetail::Stages,
        _ => return None,
    };
    let gpu = match params["gpu"] {
        Value::Bool(value) => value,
        Value::Null => true,
        _ => return None,
    };
    let js_sampling = params
        .get("js_sampling")
        .map_or(Some(detail == TraceDetail::Detailed), Value::as_bool)?;
    Some(CaptureOptions {
        detail,
        gpu,
        js_sampling,
    })
}

fn capture_summary(capture: &TraceCapture) -> Value {
    json!({
        "id": capture.id,
        "frame_ids": capture.frames.iter().map(|frame| frame.number).collect::<Vec<_>>(),
        "frames": capture.frames.iter().map(|frame| {
            remote_frame::record(frame, None)
        }).collect::<Vec<_>>(),
        "overwritten_frames": capture.overwritten_frames,
        "unfinished_frames": capture.unfinished_frames,
        "overwritten_spans": capture.span_loss.overwritten,
        "open_spans_at_stop": capture.span_loss.open_at_stop,
        "producer_limit": capture.span_loss.producer_limit,
        "pending_gpu": capture.pending_gpu(),
    })
}

fn frame_spans(capture: &TraceCapture, frame_id: u64) -> Option<Value> {
    let frame = capture
        .frames
        .iter()
        .find(|frame| frame.number == frame_id)?;
    let mut candidates: Vec<_> = capture
        .spans
        .iter()
        .filter(|span| span.frame_id == Some(frame_id))
        .collect();
    candidates.sort_by_key(|span| (span.start_ns, span.id));
    let omitted = candidates.len().saturating_sub(FRAME_SPAN_LIMIT);
    let spans: Vec<_> = candidates
        .into_iter()
        .take(FRAME_SPAN_LIMIT)
        .map(|span| {
            let fields: serde_json::Map<String, Value> = span
                .fields
                .iter()
                .map(|(key, value)| {
                    let value = match value {
                        FieldValue::I64(value) => json!(value),
                        FieldValue::U64(value) => json!(value),
                        FieldValue::F64(value) => json!(value),
                        FieldValue::Bool(value) => json!(value),
                        FieldValue::Str(value) => json!(value),
                    };
                    ((*key).to_owned(), value)
                })
                .collect();
            json!({
                "id": span.id, "parent_id": span.parent_id, "name": span.name,
                "queue": span.queue.name(), "thread": span.thread_name.as_ref(), "target": span.target,
                "offset_ns": span.start_ns.saturating_sub(frame.schedule.ui_start_ns),
                "duration_ns": span.end_ns.saturating_sub(span.start_ns),
                "instant": span.is_instant, "fields": fields,
            })
        })
        .collect();
    Some(json!({
        "capture_id": capture.id, "frame": remote_frame::record(frame, None),
        "spans": spans, "omitted_spans": omitted,
    }))
}

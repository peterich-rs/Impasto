//! Frame detail, repaint batch, and layer tree inspection RPC handlers.

use crate::diagnostics::devtools_protocol::BinaryMsgType;
use serde_json::json;
use tokio::task::JoinSet;
use tokio_tungstenite::tungstenite::Message;

use super::{PENDING_RPC_LIMIT, RpcContext, binary};
use crate::host::diagnostics::{remote_frame, remote_views};

pub(super) fn handle(ctx: &RpcContext<'_>, pending: &mut JoinSet<Message>) -> Option<Message> {
    let hub = &ctx.agent.hub;
    let id = ctx.id;
    Some(match ctx.method {
        "frame.detail" => match ctx.params["frame_id"].as_u64() {
            Some(frame_id) => hub.frame_detail(frame_id).map_or_else(
                || ctx.fail(-32003, "frame is outside the retained window"),
                |frame| {
                    ctx.ok(json!(remote_frame::record(
                        &frame,
                        hub.frame_repaints(frame_id).as_deref()
                    )))
                },
            ),
            None => ctx.fail(-32602, "expected frame_id"),
        },
        "frame.repaints" => {
            let Some(frame_id) = ctx.params["frame_id"].as_u64() else {
                return Some(ctx.fail(-32602, "expected frame_id"));
            };
            let Some(batch) = hub.frame_repaints(frame_id) else {
                return Some(ctx.fail(-32003, "no retained repaints for frame"));
            };
            let value = remote_views::repaints(&batch);
            if batch.entries.len() >= 64 {
                binary(
                    id,
                    BinaryMsgType::FrameRepaints,
                    value.to_string().as_bytes(),
                )
            } else {
                ctx.ok(value)
            }
        }
        "frame.layer_tree" => {
            let Some((frame, tree)) = hub.retained_layers(ctx.params["frame_id"].as_u64()) else {
                return Some(ctx.fail(-32003, "no retained layer tree"));
            };
            if pending.len() >= PENDING_RPC_LIMIT {
                return Some(ctx.fail(-32002, "too many pending requests"));
            }
            pending.spawn_blocking(move || {
                binary(
                    id,
                    BinaryMsgType::ViewSnapshot,
                    remote_views::layer_tree(frame, &tree)
                        .to_string()
                        .as_bytes(),
                )
            });
            return None;
        }
        _ => ctx.fail(-32601, "unknown method"),
    })
}

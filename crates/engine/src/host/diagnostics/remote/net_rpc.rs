//! Network body and WebSocket frame inspection RPC handlers.

use crate::diagnostics::devtools_protocol::BinaryMsgType;
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

use super::{RpcContext, binary};
use crate::host::diagnostics::net_bodies::BodySide;

pub(super) fn handle(ctx: &RpcContext<'_>) -> Message {
    let hub = &ctx.agent.hub;
    let params = ctx.params;
    match ctx.method {
        "net.get_body" => {
            let Some(token) = params["token"].as_u64() else {
                return ctx.fail(-32602, "expected network token");
            };
            let side = match (params["side"].as_str(), params["frame_seq"].as_u64()) {
                (_, Some(frame)) => BodySide::Socket(frame),
                (Some("request"), _) => BodySide::Request,
                (None | Some("response"), _) => BodySide::Response,
                _ => return ctx.fail(-32602, "invalid body side"),
            };
            match hub.net_body(token, side) {
                Some(body) => binary(ctx.id, BinaryMsgType::NetBody, &body),
                None => ctx.fail(-32003, "body unavailable"),
            }
        }
        "net.get_ws_frames" => {
            let Some(token) = params["token"].as_u64() else {
                return ctx.fail(-32602, "expected network token");
            };
            ctx.ok(json!(hub.ws_updates(token, params["since"].as_u64())))
        }
        _ => ctx.fail(-32601, "unknown method"),
    }
}

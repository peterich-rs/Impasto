//! Session, subscription, and telemetry profile RPC handlers.

use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

use super::RpcContext;
use crate::host::diagnostics::remote_stream::Subscription;
use crate::host::diagnostics::telemetry::TelemetryProfile;

pub(super) fn handle(ctx: &RpcContext<'_>, subscription: &mut Subscription) -> Message {
    let hub = &ctx.agent.hub;
    match ctx.method {
        "session.info" => ctx.ok(json!(ctx.agent.info())),
        "subscribe" => match serde_json::from_value(ctx.params.clone()) {
            Ok(request) => ctx.ok(subscription.subscribe(request, hub)),
            Err(_) => ctx.fail(-32602, "expected channels and optional cursors"),
        },
        "telemetry.set_profile" => {
            let profile = match ctx.params["profile"].as_str() {
                Some("off") => TelemetryProfile::Off,
                Some("counters") => TelemetryProfile::Counters,
                Some("gpu_timeline") => TelemetryProfile::GpuAndTimeline,
                Some("deep_inspect") => TelemetryProfile::DeepInspect,
                _ => return ctx.fail(-32602, "invalid telemetry profile"),
            };
            if let Some(tracking) = ctx.params.get("repaint_tracking") {
                let Some(enabled) = tracking.as_bool() else {
                    return ctx.fail(-32602, "repaint_tracking must be boolean");
                };
                subscription.set_repaint_tracking(enabled);
            }
            hub.set_profile(profile);
            ctx.ok(json!(true))
        }
        _ => ctx.fail(-32601, "unknown method"),
    }
}

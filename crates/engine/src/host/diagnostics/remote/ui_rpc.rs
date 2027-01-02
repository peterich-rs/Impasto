//! UI-thread-owned view tree, overlay, and JavaScript runtime RPC handlers.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::diagnostics::devtools_protocol::BinaryMsgType;
use serde_json::Value;
use tokio::task::JoinSet;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

use crate::host::command::{DevtoolsQuery, SurfaceId};

use super::{
    DevtoolsUiDispatcher, IO_TIMEOUT, PENDING_RPC_LIMIT, RpcContext, binary, error, response, text,
};

struct UiOwnerState {
    id: u64,
    ui: Arc<dyn DevtoolsUiDispatcher>,
    targets: Vec<Option<SurfaceId>>,
}

#[derive(Default)]
pub(super) struct UiOwner(Option<UiOwnerState>);

impl UiOwner {
    fn claim(
        &mut self,
        ui: &Arc<dyn DevtoolsUiDispatcher>,
        target_surface: Option<SurfaceId>,
    ) -> u64 {
        static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
        let entry = self.0.get_or_insert_with(|| UiOwnerState {
            id: NEXT_OWNER.fetch_add(1, Ordering::Relaxed),
            ui: Arc::clone(ui),
            targets: Vec::new(),
        });
        if !entry.targets.contains(&target_surface) {
            entry.targets.push(target_surface);
        }
        entry.id
    }
}

impl Drop for UiOwner {
    fn drop(&mut self) {
        if let Some(state) = &self.0 {
            for &target in &state.targets {
                for query in [
                    DevtoolsQuery::ClearOverlay { owner: state.id },
                    DevtoolsQuery::ClearSampler { owner: state.id },
                ] {
                    let (reply, abandoned) = tokio::sync::oneshot::channel();
                    drop(abandoned);
                    let _ = state.ui.dispatch(target, query, reply);
                }
            }
        }
    }
}

pub(super) fn handle(
    ctx: &RpcContext<'_>,
    ui_owner: &mut UiOwner,
    pending: &mut JoinSet<Message>,
) -> Option<Message> {
    let params = ctx.params;
    if ctx.method == "view.layout_issues" && params["inspect"].as_bool() != Some(true) {
        return Some(
            match serde_json::from_str::<Value>(&ctx.agent.hub.layout_report()) {
                Ok(report) if report["issues"].is_array() => ctx.ok(report),
                _ => ctx.fail(-32603, "invalid layout report"),
            },
        );
    }
    if pending.len() >= PENDING_RPC_LIMIT {
        return Some(ctx.fail(-32002, "too many pending requests"));
    }
    let Some(ui) = &ctx.agent.ui else {
        return Some(ctx.fail(-32004, "session closed"));
    };
    let target_surface = params
        .get("surface_id")
        .and_then(Value::as_u64)
        .map(SurfaceId);
    let query = match ctx.method {
        "view.snapshot" => DevtoolsQuery::ViewSnapshot {
            max_nodes: usize::try_from(params["max_nodes"].as_u64().unwrap_or(512).min(20_000))
                .unwrap_or(512),
        },
        "view.layout_issues" => DevtoolsQuery::ViewLayoutIssues,
        "view.probe" => {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "hit testing uses scene coordinates represented as f32"
            )]
            let coordinates = params["x"]
                .as_f64()
                .zip(params["y"].as_f64())
                .map(|(x, y)| (x as f32, y as f32));
            let Some((x, y)) = coordinates.filter(|(x, y)| x.is_finite() && y.is_finite()) else {
                return Some(ctx.fail(-32602, "expected finite scene coordinates"));
            };
            DevtoolsQuery::ViewProbe { x, y }
        }
        "view.repaint_leaderboard" => DevtoolsQuery::ViewRepaintLeaderboard {
            limit: usize::try_from(params["limit"].as_u64().unwrap_or(32).min(256)).unwrap_or(32),
        },
        "js.memory_detail" => DevtoolsQuery::JsMemoryDetail,
        "js.resources" => DevtoolsQuery::JsResources,
        "js.run_gc" => DevtoolsQuery::JsRunGc,
        "js.eval" => {
            if !ctx.agent.console_eval {
                return Some(ctx.fail(-32601, "Console evaluation is disabled"));
            }
            let Some(source) = params["source"]
                .as_str()
                .filter(|source| !source.trim().is_empty() && source.len() <= 16_384)
            else {
                return Some(ctx.fail(-32602, "Expected a nonempty expression up to 16 KiB"));
            };
            DevtoolsQuery::JsEval {
                source: source.to_owned(),
            }
        }
        "js.set_sampler_config" => {
            let Some(config) = sampler_config(params) else {
                return Some(ctx.fail(-32602, "invalid sampler configuration"));
            };
            DevtoolsQuery::SetSampler {
                owner: ui_owner.claim(ui, target_surface),
                config,
            }
        }
        _ => {
            let Ok(config) = serde_json::from_value(params.clone()) else {
                return Some(ctx.fail(-32602, "invalid overlay configuration"));
            };
            DevtoolsQuery::ViewSetOverlay {
                owner: ui_owner.claim(ui, target_surface),
                config,
            }
        }
    };
    let (reply, done) = tokio::sync::oneshot::channel();
    if !ui.dispatch(target_surface, query, reply) {
        return Some(ctx.fail(-32002, "UI queue is unavailable or busy"));
    }
    let binary_kind = (ctx.method == "view.snapshot").then_some(BinaryMsgType::ViewSnapshot);
    pending.spawn(ui_reply(ctx.id, binary_kind, done));
    None
}

fn sampler_config(params: &Value) -> Option<crate::session::SamplerConfig> {
    let enabled = params.get("enabled").map_or(Some(true), Value::as_bool)?;
    if !enabled {
        return Some(crate::session::SamplerConfig::default());
    }
    let get = |name, default| params.get(name).map_or(Some(default), Value::as_u64);
    let interval_us = get("interval_us", 500)?;
    let max_depth = usize::try_from(get("max_depth", 32)?).ok()?;
    let max_samples = usize::try_from(get("max_samples", 128)?).ok()?;
    if !(100..=1_000_000).contains(&interval_us)
        || !(1..=64).contains(&max_depth)
        || !(1..=512).contains(&max_samples)
    {
        return None;
    }
    Some(crate::session::SamplerConfig {
        enabled,
        interval_us,
        max_depth,
        max_samples,
    })
}

pub(super) async fn ui_reply(
    id: u64,
    kind: Option<BinaryMsgType>,
    done: tokio::sync::oneshot::Receiver<Result<Vec<u8>, String>>,
) -> Message {
    let value = match timeout(IO_TIMEOUT, done).await {
        Ok(Ok(Ok(payload))) => {
            if let Some(kind) = kind {
                return binary(id, kind, &payload);
            }
            serde_json::from_slice(&payload)
                .map(|value| response(Some(id), value))
                .unwrap_or_else(|_| error(Some(id), -32603, "invalid UI reply"))
        }
        Ok(Ok(Err(message))) => error(Some(id), -32004, &message),
        Ok(Err(_)) => error(Some(id), -32004, "session closed"),
        Err(_) => error(Some(id), -32005, "UI query timed out"),
    };
    text(value)
}

//! Loopback-only, authenticated DevTools transport. UI-owned queries use the host inbox.

mod frame_rpc;
mod net_rpc;
mod session_rpc;
#[cfg(test)]
mod tests;
mod trace_rpc;
mod ui_rpc;

use std::io;
#[cfg(test)]
use std::net::SocketAddr;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use crate::diagnostics::devtools_protocol::{
    BinaryEnvelopeHeader, BinaryMsgType, Capability, MAX_BINARY_PAYLOAD, PROTOCOL_VERSION,
    SessionInfo,
};
use futures_util::future::{self, Either};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{interval, timeout};
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async_with_config,
    tungstenite::{
        Error as SocketError, Message,
        handshake::server::{ErrorResponse, Request, Response},
        protocol::WebSocketConfig,
    },
};

use crate::host::command::{DevtoolsQuery, SurfaceId};
use crate::host::config::{DevtoolsConfig, DevtoolsMode};

use super::remote_stream::Subscription;
use super::{DiagnosticsStore, discovery};

/// Multi-window UI query router backed by [`crate::host::RuntimeCore`].
pub(crate) trait DevtoolsUiDispatcher: Send + Sync {
    fn dispatch(
        &self,
        target_surface: Option<SurfaceId>,
        query: DevtoolsQuery,
        reply: tokio::sync::oneshot::Sender<Result<Vec<u8>, String>>,
    ) -> bool;
}

const REQUEST_LIMIT: usize = 64 * 1024;
const CLIENT_LIMIT: usize = 4;
pub(super) const IO_TIMEOUT: Duration = Duration::from_secs(5);
const UPDATE_INTERVAL: Duration = Duration::from_millis(100);
pub(super) const PENDING_RPC_LIMIT: usize = 8;

pub(crate) struct Config {
    port: u16,
    token: Arc<str>,
}

impl Config {
    fn parse(port: &str, token: &str) -> Option<Self> {
        let port = port.parse().ok().filter(|port| *port != 0)?;
        if !(32..=128).contains(&token.len()) || !token.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        Some(Self {
            port,
            token: Arc::from(token),
        })
    }

    pub(crate) fn configured(devtools: &DevtoolsConfig, cache_dir: Option<&Path>) -> Option<Self> {
        if devtools.mode == DevtoolsMode::Disabled {
            return None;
        }
        #[cfg(not(target_os = "android"))]
        let _ = cache_dir;
        #[cfg(target_os = "android")]
        if let Some(path) = cache_dir.map(|cache| cache.join("impasto-devtools"))
            && let Ok(file) = std::fs::File::open(&path)
        {
            use std::io::Read;
            let mut config = String::new();
            let read = file.take(256).read_to_string(&mut config);
            let _ = std::fs::remove_file(path);
            read.ok()?;
            let (port, token) = config.trim_end().split_once('\n')?;
            return Self::parse(port, token);
        }
        match (devtools.port.as_deref(), devtools.token.as_deref()) {
            (Some(port), Some(token)) => Self::parse(port, token),
            (None, None) if cfg!(debug_assertions) || devtools.mode == DevtoolsMode::Enabled => {
                #[cfg(target_os = "android")]
                return None; // The CLI allocates the remotely forwarded port.
                #[cfg(not(target_os = "android"))]
                return discovery::token().ok().map(|token| Self {
                    port: 0,
                    token: token.into(),
                });
            }
            _ => None,
        }
    }
}

pub(crate) struct Server {
    #[cfg(test)]
    addr: SocketAddr,
    task: JoinHandle<()>,
    _registration: Option<discovery::Registration>,
}

impl Server {
    pub(crate) fn start(
        runtime: tokio::runtime::Handle,
        config: Config,
        devtools: &DevtoolsConfig,
        bundle_name: Option<&str>,
        hub: Arc<DiagnosticsStore>,
        ui: Arc<dyn DevtoolsUiDispatcher>,
    ) -> io::Result<Self> {
        let _enter = runtime.enter();
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, config.port);
        let socket = std::net::TcpListener::bind(address)?;
        socket.set_nonblocking(true)?;
        let listener = TcpListener::from_std(socket)?;
        let address = listener.local_addr()?;
        let name = discovery::app_name(bundle_name, devtools.app_name.as_deref());
        let register = cfg!(target_os = "macos") || devtools.discovery_dir.is_some();
        let registration = if register {
            match discovery::Registration::publish(address.port(), &config.token, &name, devtools) {
                Ok(registration) => Some(registration),
                Err(error) => {
                    tracing::warn!(target: "impasto::devtools", %error, "DevTools discovery unavailable");
                    None
                }
            }
        } else {
            None
        };
        tracing::info!(target: "impasto::devtools", %address, "DevTools listening");
        let state = Arc::new(Agent {
            token: config.token,
            hub,
            ui: Some(ui),
            name,
            os: crate::host::sys::host_os_version(),
            console_eval: cfg!(debug_assertions) && devtools.console_eval,
        });
        Ok(Self {
            #[cfg(test)]
            addr: address,
            task: runtime.spawn(listen(listener, state)),
            _registration: registration,
        })
    }

    #[cfg(test)]
    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) struct Agent {
    token: Arc<str>,
    pub(super) hub: Arc<DiagnosticsStore>,
    pub(super) ui: Option<Arc<dyn DevtoolsUiDispatcher>>,
    name: String,
    os: String,
    pub(super) console_eval: bool,
}

impl Agent {
    pub(super) fn info(&self) -> SessionInfo {
        let metrics = self.hub.metrics();
        let frame = self.hub.latest_frame();
        #[expect(
            clippy::cast_possible_truncation,
            reason = "window refresh rates use the existing f32 display contract"
        )]
        let inferred_refresh_rate = frame
            .as_ref()
            .filter(|frame| frame.budget_ms > 0.0)
            .map(|frame| (1000.0 / frame.budget_ms) as f32);
        SessionInfo {
            pid: std::process::id(),
            app_name: self.name.clone(),
            platform: std::env::consts::OS.to_owned(),
            os: self.os.clone(),
            framework_version: embedder::plugin::VERSION.to_owned(),
            width: metrics.width,
            height: metrics.height,
            dpr: metrics.device_pixel_ratio,
            refresh_rate: self.hub.refresh_rate().or(inferred_refresh_rate),
            topology: frame
                .and_then(|frame| frame.schedule.topology)
                .map(str::to_owned),
            telemetry_profile: Some(self.hub.profile().as_str().to_owned()),
        }
    }
}

pub(super) struct RpcContext<'a> {
    pub(super) id: u64,
    pub(super) method: &'a str,
    pub(super) params: &'a Value,
    pub(super) agent: &'a Agent,
}

impl RpcContext<'_> {
    pub(super) fn ok(&self, result: Value) -> Message {
        text(response(Some(self.id), result))
    }

    pub(super) fn fail(&self, code: i32, message: &str) -> Message {
        text(error(Some(self.id), code, message))
    }
}

async fn listen(listener: TcpListener, agent: Arc<Agent>) {
    let mut clients = JoinSet::new();
    while let Ok((stream, _)) = listener.accept().await {
        while clients.try_join_next().is_some() {}
        if clients.len() < CLIENT_LIMIT {
            clients.spawn(serve(stream, Arc::clone(&agent)));
        }
    }
}

#[expect(
    clippy::result_large_err,
    reason = "the WebSocket handshake callback fixes its response type"
)]
fn handshake(request: &Request, response: Response) -> Result<Response, ErrorResponse> {
    if request.uri().path() == "/devtools" && request.headers().get("origin").is_none() {
        Ok(response)
    } else {
        let mut denial = ErrorResponse::new(None);
        *denial.status_mut() = http::StatusCode::FORBIDDEN;
        Err(denial)
    }
}

type Socket = WebSocketStream<TcpStream>;

async fn send(socket: &mut Socket, message: Message) -> bool {
    timeout(IO_TIMEOUT, socket.send(message))
        .await
        .is_ok_and(|result| result.is_ok())
}

pub(super) fn text(value: Value) -> Message {
    Message::Text(value.to_string().into())
}

pub(super) fn binary(id: u64, kind: BinaryMsgType, payload: &[u8]) -> Message {
    let Ok(payload_len) = u32::try_from(payload.len()) else {
        return text(error(Some(id), -32006, "payload too large"));
    };
    if payload.len() > MAX_BINARY_PAYLOAD {
        return text(error(Some(id), -32006, "payload too large"));
    }
    let header = BinaryEnvelopeHeader {
        msg_type: kind,
        flags: 0,
        request_id: id,
        payload_len,
    };
    let mut bytes = Vec::with_capacity(header.encode().len() + payload.len());
    bytes.extend(header.encode());
    bytes.extend_from_slice(payload);
    Message::Binary(bytes.into())
}

pub(super) fn response(id: Option<u64>, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub(super) fn error(id: Option<u64>, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn matches_token(expected: &str, given: &str) -> bool {
    expected.len() == given.len() && bool::from(expected.as_bytes().ct_eq(given.as_bytes()))
}

async fn serve(stream: TcpStream, agent: Arc<Agent>) {
    let hub = &agent.hub;
    let limits = WebSocketConfig::default()
        .max_message_size(Some(REQUEST_LIMIT))
        .max_frame_size(Some(REQUEST_LIMIT));
    let Ok(Ok(mut socket)) = timeout(
        IO_TIMEOUT,
        accept_hdr_async_with_config(stream, handshake, Some(limits)),
    )
    .await
    else {
        return;
    };
    let Ok(Some(Ok(Message::Text(message)))) = timeout(IO_TIMEOUT, socket.next()).await else {
        return;
    };
    let auth: Value = serde_json::from_str(&message).unwrap_or(Value::Null);
    let id = auth["id"].as_u64();
    let version = auth["params"]["version"]
        .as_u64()
        .and_then(|value| u8::try_from(value).ok());
    if auth["jsonrpc"] != "2.0"
        || id.is_none()
        || auth["method"] != "authenticate"
        || version != Some(PROTOCOL_VERSION)
        || !auth["params"]["token"]
            .as_str()
            .is_some_and(|given| matches_token(&agent.token, given))
    {
        send(
            &mut socket,
            text(error(id, -32001, "authentication failed")),
        )
        .await;
        return;
    }
    let mut capabilities = Vec::new();
    if agent.console_eval {
        capabilities.push(Capability::JsEval);
    }
    let result = json!({
        "version": PROTOCOL_VERSION,
        "capabilities": capabilities,
        "session": agent.info(),
    });
    if !send(&mut socket, text(response(id, result))).await {
        return;
    }
    let mut subscription = Subscription::new(Arc::clone(hub));
    let mut ui_owner = ui_rpc::UiOwner::default();
    let mut recording = None;
    let mut captures = JoinSet::new();
    let mut updates = interval(UPDATE_INTERVAL);
    updates.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    enum Next {
        Incoming(Option<Result<Message, SocketError>>),
        Finished(Option<Message>),
        Update,
    }
    loop {
        let next = {
            let incoming = pin!(socket.next());
            let capture = pin!(async {
                if captures.is_empty() {
                    future::pending().await
                } else {
                    captures.join_next().await.and_then(Result::ok)
                }
            });
            let actions = pin!(future::select(incoming, capture));
            match future::select(pin!(updates.tick()), actions).await {
                Either::Left(_) => Next::Update,
                Either::Right((Either::Left((message, _)), _)) => Next::Incoming(message),
                Either::Right((Either::Right((result, _)), _)) => Next::Finished(result),
            }
        };
        let result = match next {
            Next::Incoming(Some(Ok(Message::Text(message)))) => handle_request(
                &agent,
                &message,
                &mut subscription,
                &mut recording,
                &mut ui_owner,
                &mut captures,
            ),
            Next::Incoming(Some(Ok(Message::Ping(data)))) => {
                if !timeout(IO_TIMEOUT, socket.send(Message::Pong(data)))
                    .await
                    .is_ok_and(|result| result.is_ok())
                {
                    break;
                }
                continue;
            }
            Next::Incoming(Some(Ok(Message::Pong(_)))) => continue,
            Next::Incoming(_) => break,
            Next::Finished(result) => result,
            Next::Update => subscription
                .update_text(hub)
                .map(|body| Message::Text(body.into())),
        };
        if let Some(result) = result
            && !send(&mut socket, result).await
        {
            break;
        }
    }
}

fn handle_request(
    agent: &Agent,
    message: &str,
    subscription: &mut Subscription,
    recording: &mut Option<trace_rpc::Capture>,
    ui_owner: &mut ui_rpc::UiOwner,
    pending: &mut JoinSet<Message>,
) -> Option<Message> {
    let Ok(rpc) = serde_json::from_str::<Value>(message) else {
        return Some(text(error(None, -32700, "invalid JSON")));
    };
    let (Some(id), Some(method), true) = (
        rpc["id"].as_u64(),
        rpc["method"].as_str(),
        rpc["jsonrpc"] == "2.0",
    ) else {
        return Some(text(error(rpc["id"].as_u64(), -32600, "invalid request")));
    };
    let ctx = RpcContext {
        id,
        method,
        params: &rpc["params"],
        agent,
    };
    match method {
        "session.info" | "subscribe" | "telemetry.set_profile" => {
            Some(session_rpc::handle(&ctx, subscription))
        }
        "frame.detail" | "frame.repaints" | "frame.layer_tree" => frame_rpc::handle(&ctx, pending),
        "view.snapshot"
        | "view.layout_issues"
        | "view.probe"
        | "view.set_overlay"
        | "view.repaint_leaderboard"
        | "js.memory_detail"
        | "js.resources"
        | "js.run_gc"
        | "js.eval"
        | "js.set_sampler_config" => ui_rpc::handle(&ctx, ui_owner, pending),
        "net.get_body" | "net.get_ws_frames" => Some(net_rpc::handle(&ctx)),
        "trace.start" | "trace.stop" | "trace.export_pftrace" | "trace.get_frame_spans" => {
            trace_rpc::handle(&ctx, recording, pending)
        }
        _ => Some(ctx.fail(-32601, "unknown method")),
    }
}

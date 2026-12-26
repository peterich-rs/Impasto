//! Native async WebSocket runner and platform transport contract.

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
#[cfg(test)]
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::trace;
use crate::{NativeWebSocketEvent, SocketData, SocketError};
use bytes::Bytes;
use futures_util::future::{Either, select};
use futures_util::{SinkExt as _, StreamExt as _};
use http::Uri;
use impasto::{
    Bytes as JsBytes, CancelToken, DiagnosticsSink, ImpastoError, ImpastoType, TypedSink,
};
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::Error as TungsteniteError;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Message, WebSocketConfig};

pub const MAX_SOCKETS: usize = 8;
pub const MAX_OUTBOUND_BUFFERED: usize = 256 << 10;

const CMD_CHANNEL_CAP: usize = 256;
const BLOCKING_SEND_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSE_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

pub const READY_CONNECTING: u8 = 0;
pub const READY_OPEN: u8 = 1;
pub const READY_CLOSING: u8 = 2;
pub const READY_CLOSED: u8 = 3;

#[derive(Debug, Clone)]
pub enum WebSocketCommand {
    Send { text: bool, data: Vec<u8> },
    Close { code: Option<u16>, reason: String },
}

#[derive(Debug, Clone)]
pub enum WebSocketEvent {
    Open {
        protocol: String,
    },
    Message {
        text: bool,
        data: Vec<u8>,
    },
    Close {
        code: u16,
        reason: String,
        clean: bool,
    },
    Error(SocketError),
}

#[derive(Default, ImpastoType)]
pub struct WebSocketSettings {
    pub headers: Option<Vec<(String, String)>>,
    pub heartbeat: Option<Heartbeat>,
}

#[derive(Clone, Copy, ImpastoType)]
pub struct Heartbeat {
    interval_ms: u32,
    timeout_ms: Option<u32>,
}

impl Heartbeat {
    pub fn interval(self) -> Duration {
        Duration::from_millis(u64::from(self.interval_ms))
    }
    pub fn timeout(self) -> Duration {
        Duration::from_millis(u64::from(self.timeout_ms.unwrap_or(self.interval_ms)))
    }
    fn valid(self) -> bool {
        !self.interval().is_zero() && !self.timeout().is_zero()
    }
}

fn handshake_headers(headers: &[(String, String)]) -> Result<http::HeaderMap, SocketError> {
    let mut output = http::HeaderMap::new();
    for (name, value) in headers {
        let name = http::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| SocketError::Handshake("invalid WebSocket handshake header".to_owned()))?;
        if name.as_str().starts_with("sec-websocket-")
            || matches!(
                name.as_str(),
                "upgrade" | "connection" | "host" | "content-length" | "transfer-encoding"
            )
        {
            return Err(SocketError::Handshake(
                "reserved WebSocket handshake header".to_owned(),
            ));
        }
        let value = http::HeaderValue::from_str(value).map_err(|_| {
            SocketError::Handshake("invalid WebSocket handshake header value".to_owned())
        })?;
        output.append(name, value);
    }
    Ok(output)
}

type SentObserver<'a> = dyn FnMut(bool, &[u8]) + 'a;

#[cfg_attr(
    not(target_os = "ios"),
    expect(
        dead_code,
        reason = "The native transport consuming these callbacks is iOS-only"
    )
)]
pub(crate) struct TransportEvents<'a> {
    pub emit: &'a mut dyn FnMut(WebSocketEvent) -> bool,
    pub sent: Option<&'a mut SentObserver<'a>>,
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) trait WebSocketTransport: Send + Sync {
    fn run(
        &self,
        url: &str,
        protocols: &[String],
        settings: &WebSocketSettings,
        commands: mpsc::Receiver<WebSocketCommand>,
        active: &dyn Fn() -> bool,
        events: TransportEvents<'_>,
    ) -> Result<(), SocketError>;
}

pub struct ConnectionLimiter(Arc<AtomicUsize>);

impl Default for ConnectionLimiter {
    fn default() -> Self {
        Self(Arc::new(AtomicUsize::new(0)))
    }
}

impl ConnectionLimiter {
    pub(crate) fn acquire(&self) -> Result<ConnectionPermit, SocketError> {
        let mut current = self.0.load(Ordering::Acquire);
        loop {
            if current >= MAX_SOCKETS {
                return Err(SocketError::TooManySockets(format!(
                    "too many open WebSockets (limit {MAX_SOCKETS})"
                )));
            }
            match self.0.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Ok(ConnectionPermit(Arc::clone(&self.0))),
                Err(actual) => current = actual,
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn active_count(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
}

pub(crate) struct ConnectionPermit(Arc<AtomicUsize>);

impl Drop for ConnectionPermit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct QueuedCommand {
    len: usize,
    command: WebSocketCommand,
}

struct PendingSocketRun {
    url: String,
    protocols: Vec<String>,
    settings: WebSocketSettings,
    rx: mpsc::Receiver<QueuedCommand>,
    transport: Option<Arc<dyn WebSocketTransport>>,
    devtools: Option<Arc<dyn DiagnosticsSink>>,
}

#[derive(Debug, Clone)]
struct CloseRequest {
    code: Option<u16>,
    reason: String,
    queued: bool,
}

type PendingClose = Arc<Mutex<Option<CloseRequest>>>;

pub struct SocketSession {
    id: u64,
    tx: mpsc::Sender<QueuedCommand>,
    buffered_bytes: Arc<AtomicUsize>,
    ready_state: Arc<AtomicU8>,
    protocol: Arc<Mutex<String>>,
    cancel: CancelToken,
    close_notify: Arc<Notify>,
    pending_close: PendingClose,
    pending_run: Mutex<Option<(ConnectionPermit, PendingSocketRun)>>,
}

impl SocketSession {
    pub fn open(
        url: String,
        protocols: Vec<String>,
        settings: WebSocketSettings,
        limiter: &ConnectionLimiter,
        transport: Option<Arc<dyn WebSocketTransport>>,
        devtools: Option<Arc<dyn DiagnosticsSink>>,
    ) -> Result<Arc<Self>, SocketError> {
        validate_ws_url(&url)?;
        validate_subprotocols(&protocols)?;
        handshake_headers(settings.headers.as_deref().unwrap_or_default())?;
        if settings
            .heartbeat
            .is_some_and(|heartbeat| !heartbeat.valid())
        {
            return Err(SocketError::Handshake(
                "invalid WebSocket heartbeat interval".to_owned(),
            ));
        }
        let permit = limiter.acquire()?;
        let (tx, rx) = mpsc::channel(CMD_CHANNEL_CAP);
        let id = impasto::network::next_token();

        Ok(Arc::new(Self {
            id,
            tx,
            buffered_bytes: Arc::new(AtomicUsize::new(0)),
            ready_state: Arc::new(AtomicU8::new(READY_CONNECTING)),
            protocol: Arc::new(Mutex::new(String::new())),
            cancel: CancelToken::new(),
            close_notify: Arc::new(Notify::new()),
            pending_close: Arc::new(Mutex::new(None)),
            pending_run: Mutex::new(Some((
                permit,
                PendingSocketRun {
                    url,
                    protocols,
                    settings,
                    rx,
                    transport,
                    devtools,
                },
            ))),
        }))
    }

    /// ID assigned to the session for its native event stream.
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn ready_state(&self) -> u8 {
        self.ready_state.load(Ordering::Acquire)
    }

    pub fn buffered_amount(&self) -> usize {
        self.buffered_bytes.load(Ordering::Acquire)
    }

    pub fn protocol(&self) -> String {
        self.protocol
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn send_text(&self, text: String) -> Result<usize, SocketError> {
        self.enqueue_data(true, text.into_bytes())
    }

    pub fn send_binary(&self, data: Vec<u8>) -> Result<usize, SocketError> {
        self.enqueue_data(false, data)
    }

    fn enqueue_data(&self, text: bool, data: Vec<u8>) -> Result<usize, SocketError> {
        let state = self.ready_state();
        if state == READY_CONNECTING {
            return Err(SocketError::Connecting(
                "WebSocket is still connecting".to_owned(),
            ));
        }
        if state != READY_OPEN {
            return Err(SocketError::Closed("WebSocket is not open".to_owned()));
        }

        let len = data.len();
        let mut current = self.buffered_bytes.load(Ordering::Acquire);
        let updated = loop {
            let next = current.saturating_add(len);
            if next > MAX_OUTBOUND_BUFFERED {
                return Err(SocketError::BufferFull(
                    "outbound WebSocket buffer is full".to_owned(),
                ));
            }
            match self.buffered_bytes.compare_exchange_weak(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break next,
                Err(actual) => current = actual,
            }
        };

        let queued = QueuedCommand {
            len,
            command: WebSocketCommand::Send { text, data },
        };
        if let Err(err) = self.tx.try_send(queued) {
            self.buffered_bytes.fetch_sub(len, Ordering::AcqRel);
            return Err(match err {
                mpsc::error::TrySendError::Full(_) => {
                    SocketError::BufferFull("outbound WebSocket buffer is full".to_owned())
                }
                mpsc::error::TrySendError::Closed(_) => {
                    SocketError::Closed("WebSocket is closed".to_owned())
                }
            });
        }
        Ok(updated)
    }

    pub fn close(&self, code: Option<u16>, reason: String) -> Result<(), SocketError> {
        validate_close_args(code, &reason)?;
        let prev = self
            .ready_state
            .try_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                (state == READY_CONNECTING || state == READY_OPEN).then_some(READY_CLOSING)
            });
        if prev.is_err() {
            return Ok(());
        }

        {
            let mut pending = self.pending_close.lock().unwrap_or_else(|p| p.into_inner());
            let queued = self
                .tx
                .try_send(QueuedCommand {
                    len: 0,
                    command: WebSocketCommand::Close {
                        code,
                        reason: reason.clone(),
                    },
                })
                .is_ok();
            *pending = Some(CloseRequest {
                code,
                reason,
                queued,
            });
        }
        self.close_notify.notify_waiters();
        Ok(())
    }

    pub fn shutdown(&self) {
        self.cancel.cancel();
        self.close_notify.notify_waiters();
        let _ = self
            .pending_run
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
    }

    pub async fn start_stream(
        &self,
        sink: TypedSink<NativeWebSocketEvent>,
        cancel: CancelToken,
    ) -> Result<(), SocketError> {
        self.start_stream_with_sink(sink, cancel).await
    }

    #[cfg(test)]
    pub(crate) async fn start_stream_for_test(
        &self,
        tx: std_mpsc::Sender<NativeWebSocketEvent>,
        cancel: CancelToken,
    ) -> Result<(), SocketError> {
        self.start_stream_with_sink(
            ChannelSink {
                tx,
                cancel: cancel.clone(),
            },
            cancel,
        )
        .await
    }

    async fn start_stream_with_sink<S: BlockingEventSink>(
        &self,
        sink: S,
        stream_cancel: CancelToken,
    ) -> Result<(), SocketError> {
        let (permit, run) = self
            .pending_run
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .ok_or_else(|| {
                SocketError::Closed("WebSocket event stream was already started or closed".into())
            })?;
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|error| SocketError::Network(error.to_string()))?;
        let shared = SocketShared {
            id: self.id,
            buffered_bytes: Arc::clone(&self.buffered_bytes),
            ready_state: Arc::clone(&self.ready_state),
            protocol: Arc::clone(&self.protocol),
            cancel: self.cancel.clone(),
            sink_cancel: sink.cancellation(),
            stream_cancel,
            close_notify: Arc::clone(&self.close_notify),
            pending_close: Arc::clone(&self.pending_close),
            permit: Mutex::new(Some(permit)),
        };
        run_socket(run, shared, sink, handle).await;
        Ok(())
    }
}

struct SocketShared {
    id: u64,
    buffered_bytes: Arc<AtomicUsize>,
    ready_state: Arc<AtomicU8>,
    protocol: Arc<Mutex<String>>,
    cancel: CancelToken,
    sink_cancel: CancelToken,
    stream_cancel: CancelToken,
    close_notify: Arc<Notify>,
    pending_close: PendingClose,
    permit: Mutex<Option<ConnectionPermit>>,
}

impl SocketShared {
    fn mark_closed(&self) {
        // JavaScript can open a replacement as soon as it sees the close
        // event. Release the slot before publishing that event.
        let permit = self.permit.lock().unwrap_or_else(|p| p.into_inner()).take();
        drop(permit);
        self.ready_state.store(READY_CLOSED, Ordering::Release);
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
            || self.sink_cancel.is_cancelled()
            || self.stream_cancel.is_cancelled()
    }

    async fn cancelled(&self) {
        let a = std::pin::pin!(self.cancel.cancelled());
        let b = std::pin::pin!(self.sink_cancel.cancelled());
        let c = std::pin::pin!(self.stream_cancel.cancelled());
        let _ = select(a, select(b, c)).await;
    }

    fn record_event(&self, sink: Option<&dyn DiagnosticsSink>, url: &str, event: &WebSocketEvent) {
        if let Some(sink) = sink {
            trace::record(sink, self.id, url, event);
        }
    }
}

impl Drop for SocketShared {
    fn drop(&mut self) {
        self.mark_closed();
    }
}

trait BlockingEventSink: Send + 'static {
    fn cancellation(&self) -> CancelToken;
    fn send_blocking_event(&mut self, event: NativeWebSocketEvent) -> bool;
    fn into_typed_sink(self) -> Option<TypedSink<NativeWebSocketEvent>>;
}

impl BlockingEventSink for TypedSink<NativeWebSocketEvent> {
    fn cancellation(&self) -> CancelToken {
        Self::cancellation(self)
    }

    fn send_blocking_event(&mut self, event: NativeWebSocketEvent) -> bool {
        self.send_blocking(event, BLOCKING_SEND_TIMEOUT).is_ok()
    }

    fn into_typed_sink(self) -> Option<TypedSink<NativeWebSocketEvent>> {
        Some(self)
    }
}

#[cfg(test)]
struct ChannelSink {
    tx: std_mpsc::Sender<NativeWebSocketEvent>,
    cancel: CancelToken,
}

#[cfg(test)]
impl BlockingEventSink for ChannelSink {
    fn cancellation(&self) -> CancelToken {
        self.cancel.clone()
    }

    fn send_blocking_event(&mut self, event: NativeWebSocketEvent) -> bool {
        self.tx.send(event).is_ok()
    }

    fn into_typed_sink(self) -> Option<TypedSink<NativeWebSocketEvent>> {
        None
    }
}

async fn run_socket<S: BlockingEventSink>(
    mut run: PendingSocketRun,
    shared: SocketShared,
    sink: S,
    handle: tokio::runtime::Handle,
) {
    let _trace = run.devtools.as_ref().map(|sink| {
        trace::SocketTrace::start(Arc::clone(sink), shared.id, &run.url, shared.cancel.clone())
    });
    if let Some(platform) = run.transport.take() {
        run_blocking_transport(platform, run, shared, sink, handle).await;
        return;
    }
    let Some(mut sink) = sink.into_typed_sink() else {
        shared.mark_closed();
        return;
    };
    let PendingSocketRun {
        url,
        protocols,
        settings,
        rx,
        devtools,
        ..
    } = run;
    run_native_async(url, protocols, settings, rx, &shared, &mut sink, devtools).await;
    shared.mark_closed();
}

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

async fn run_native_async(
    url: String,
    protocols: Vec<String>,
    settings: WebSocketSettings,
    rx: mpsc::Receiver<QueuedCommand>,
    shared: &SocketShared,
    sink: &mut TypedSink<NativeWebSocketEvent>,
    devtools: Option<Arc<dyn DiagnosticsSink>>,
) {
    run_native_async_with_timeout(
        url,
        protocols,
        settings,
        rx,
        shared,
        sink,
        devtools,
        CONNECT_TIMEOUT,
    )
    .await;
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper parameterized on connect timeout for deterministic tests"
)]
async fn run_native_async_with_timeout(
    url: String,
    protocols: Vec<String>,
    settings: WebSocketSettings,
    mut rx: mpsc::Receiver<QueuedCommand>,
    shared: &SocketShared,
    sink: &mut TypedSink<NativeWebSocketEvent>,
    devtools: Option<Arc<dyn DiagnosticsSink>>,
    connect_timeout: Duration,
) {
    let request = match build_ws_request(&url, &protocols).and_then(|mut request| {
        request.headers_mut().extend(handshake_headers(
            settings.headers.as_deref().unwrap_or_default(),
        )?);
        Ok(request)
    }) {
        Ok(req) => req,
        Err(error) => {
            emit_error_and_close(sink, shared, devtools.as_deref(), &url, error, 1006).await;
            return;
        }
    };

    let max_frame_bytes = sink.max_piece_bytes().saturating_sub(128);
    let mut config = WebSocketConfig::default();
    config.max_message_size = Some(max_frame_bytes);
    config.max_frame_size = Some(max_frame_bytes);
    let connect_fut = std::pin::pin!(tokio::time::timeout(
        connect_timeout,
        connect_async_with_config(request, Some(config), false),
    ));
    let abort_fut = std::pin::pin!(shared.cancelled());
    let close_fut = std::pin::pin!(shared.close_notify.notified());

    let (ws_stream, handshake_response) =
        match select(select(abort_fut, close_fut), connect_fut).await {
            Either::Left((Either::Left(((), _)), _)) => {
                return;
            }
            Either::Left((Either::Right(((), _)), _)) => {
                let CloseRequest { code, reason, .. } = shared
                    .pending_close
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .take()
                    .unwrap_or(CloseRequest {
                        code: Some(1000),
                        reason: String::new(),
                        queued: false,
                    });
                let ev = WebSocketEvent::Close {
                    code: code.unwrap_or(1000),
                    reason,
                    clean: false,
                };
                shared.mark_closed();
                shared.record_event(devtools.as_deref(), &url, &ev);
                let _ = send_event_async(sink, ev).await;
                return;
            }
            Either::Right((Ok(Ok(pair)), _)) => pair,
            Either::Right((Ok(Err(err)), _)) => {
                let error = match &err {
                    TungsteniteError::Http(_) | TungsteniteError::HttpFormat(_) => {
                        SocketError::Handshake(err.to_string())
                    }
                    TungsteniteError::Url(_) => SocketError::BadUrl(err.to_string()),
                    TungsteniteError::Capacity(_) => SocketError::MessageTooBig(err.to_string()),
                    _ => SocketError::Network(err.to_string()),
                };
                emit_error_and_close(sink, shared, devtools.as_deref(), &url, error, 1006).await;
                return;
            }
            Either::Right((Err(_elapsed), _)) => {
                emit_error_and_close(
                    sink,
                    shared,
                    devtools.as_deref(),
                    &url,
                    SocketError::Timeout("WebSocket connection timed out".into()),
                    1006,
                )
                .await;
                return;
            }
        };

    let negotiated = handshake_response
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .unwrap_or_default();
    *shared.protocol.lock().unwrap_or_else(|p| p.into_inner()) = negotiated.clone();

    let (mut ws_tx, mut ws_rx) = ws_stream.split();

    let pending_close = shared
        .pending_close
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();

    if pending_close.is_none() {
        shared.ready_state.store(READY_OPEN, Ordering::Release);
        let open_ev = WebSocketEvent::Open {
            protocol: negotiated,
        };
        shared.record_event(devtools.as_deref(), &url, &open_ev);
        if !send_event_async(sink, open_ev).await {
            let _ = ws_tx.close().await;
            return;
        }
    }

    let mut close_sent = false;
    if let Some(CloseRequest { code, reason, .. }) = pending_close {
        close_sent = true;
        shared.ready_state.store(READY_CLOSING, Ordering::Release);
        let _ = ws_tx.send(make_close_message(code, reason)).await;
    }

    let mut close_deadline: Option<tokio::time::Instant> =
        close_sent.then(|| tokio::time::Instant::now() + CLOSE_HANDSHAKE_TIMEOUT);

    let heartbeat = settings.heartbeat;
    let mut next_ping =
        heartbeat.map(|heartbeat| tokio::time::Instant::now() + heartbeat.interval());
    let mut pong_deadline = None;
    loop {
        if shared.is_cancelled() {
            let _ = ws_tx.close().await;
            break;
        }

        enum Step {
            Cancel,
            Incoming(Option<Result<Message, TungsteniteError>>),
            Command(Option<QueuedCommand>),
            CloseTimeout,
            Ping,
            PongTimeout,
        }

        let step = tokio::select! {
            () = shared.cancelled() => Step::Cancel,
            () = until(close_deadline) => Step::CloseTimeout,
            () = until(next_ping.filter(|_| !close_sent && pong_deadline.is_none())) => Step::Ping,
            () = until(pong_deadline.filter(|_| !close_sent)) => Step::PongTimeout,
            message = ws_rx.next() => Step::Incoming(message),
            command = rx.recv(), if !close_sent => Step::Command(command),
        };

        match step {
            Step::Ping => {
                if let Some(heartbeat) = heartbeat {
                    if ws_tx.send(Message::Ping(Bytes::new())).await.is_err() {
                        emit_error_and_close(
                            sink,
                            shared,
                            devtools.as_deref(),
                            &url,
                            SocketError::Network("WebSocket ping failed".into()),
                            1006,
                        )
                        .await;
                        break;
                    }
                    pong_deadline = Some(tokio::time::Instant::now() + heartbeat.timeout());
                }
            }
            Step::PongTimeout => {
                let _ = ws_tx
                    .send(make_close_message(Some(1000), String::new()))
                    .await;
                emit_error_and_close(
                    sink,
                    shared,
                    devtools.as_deref(),
                    &url,
                    SocketError::Timeout("WebSocket heartbeat timed out".into()),
                    1006,
                )
                .await;
                break;
            }
            Step::Cancel => {
                let _ = ws_tx.close().await;
                break;
            }
            Step::CloseTimeout => {
                let ev = WebSocketEvent::Close {
                    code: 1006,
                    reason: "close handshake timed out".to_owned(),
                    clean: false,
                };
                shared.mark_closed();
                shared.record_event(devtools.as_deref(), &url, &ev);
                let _ = send_event_async(sink, ev).await;
                break;
            }
            Step::Command(None) => {
                // Handle dropped: initiate clean close if still open.
                if !close_sent {
                    close_sent = true;
                    shared.ready_state.store(READY_CLOSING, Ordering::Release);
                    let _ = ws_tx
                        .send(make_close_message(Some(1000), String::new()))
                        .await;
                    close_deadline = Some(tokio::time::Instant::now() + CLOSE_HANDSHAKE_TIMEOUT);
                }
            }
            Step::Command(Some(QueuedCommand { len, command })) => {
                let send_res = match command {
                    WebSocketCommand::Send { text, data } => {
                        let msg = if text {
                            match String::from_utf8(data) {
                                Ok(text) => Ok(Message::Text(text.into())),
                                Err(err) => Err(SocketError::Network(err.to_string())),
                            }
                        } else {
                            Ok(Message::Binary(Bytes::from(data)))
                        };
                        match msg {
                            Ok(msg) => {
                                let observed = devtools.is_some().then(|| msg.clone());
                                let result = ws_tx
                                    .send(msg)
                                    .await
                                    .map_err(|error| SocketError::Network(error.to_string()));
                                if result.is_ok()
                                    && let (Some(sink), Some(message)) =
                                        (devtools.as_deref(), observed)
                                {
                                    trace::outbound(
                                        sink,
                                        shared.id,
                                        &url,
                                        text,
                                        &message.into_data(),
                                    );
                                }
                                result
                            }
                            Err(err) => Err(err),
                        }
                    }
                    WebSocketCommand::Close { code, reason } => {
                        close_sent = true;
                        shared.ready_state.store(READY_CLOSING, Ordering::Release);
                        close_deadline =
                            Some(tokio::time::Instant::now() + CLOSE_HANDSHAKE_TIMEOUT);
                        ws_tx
                            .send(make_close_message(code, reason))
                            .await
                            .map_err(|e| SocketError::Network(e.to_string()))
                    }
                };
                if len > 0 {
                    shared.buffered_bytes.fetch_sub(len, Ordering::AcqRel);
                }
                if let Err(err) = send_res {
                    emit_error_and_close(sink, shared, devtools.as_deref(), &url, err, 1006).await;
                    break;
                }
            }
            Step::Incoming(None) => {
                let ev = WebSocketEvent::Close {
                    code: 1006,
                    reason: String::new(),
                    clean: false,
                };
                shared.mark_closed();
                shared.record_event(devtools.as_deref(), &url, &ev);
                let _ = send_event_async(sink, ev).await;
                break;
            }
            Step::Incoming(Some(Err(err))) => {
                let error = match &err {
                    TungsteniteError::Capacity(_) => SocketError::MessageTooBig(err.to_string()),
                    TungsteniteError::AlreadyClosed | TungsteniteError::ConnectionClosed => {
                        SocketError::Closed(err.to_string())
                    }
                    _ => SocketError::Network(err.to_string()),
                };
                let close_code = if matches!(error, SocketError::MessageTooBig(_)) {
                    1009
                } else {
                    1006
                };
                emit_error_and_close(sink, shared, devtools.as_deref(), &url, error, close_code)
                    .await;
                break;
            }
            Step::Incoming(Some(Ok(message))) => match message {
                Message::Text(text) => {
                    let data = text.as_bytes().to_vec();
                    if data.len() > max_frame_bytes {
                        let _ = ws_tx
                            .send(make_close_message(Some(1009), "message too big".into()))
                            .await;
                        emit_error_and_close(
                            sink,
                            shared,
                            devtools.as_deref(),
                            &url,
                            SocketError::MessageTooBig(
                                "incoming WebSocket message exceeds frame limit".to_owned(),
                            ),
                            1009,
                        )
                        .await;
                        break;
                    }
                    let ev = WebSocketEvent::Message { text: true, data };
                    shared.record_event(devtools.as_deref(), &url, &ev);
                    if !send_event_async(sink, ev).await {
                        let _ = ws_tx.close().await;
                        break;
                    }
                }
                Message::Binary(data) => {
                    if data.len() > max_frame_bytes {
                        let _ = ws_tx
                            .send(make_close_message(Some(1009), "message too big".into()))
                            .await;
                        emit_error_and_close(
                            sink,
                            shared,
                            devtools.as_deref(),
                            &url,
                            SocketError::MessageTooBig(
                                "incoming WebSocket message exceeds frame limit".to_owned(),
                            ),
                            1009,
                        )
                        .await;
                        break;
                    }
                    let ev = WebSocketEvent::Message {
                        text: false,
                        data: data.to_vec(),
                    };
                    shared.record_event(devtools.as_deref(), &url, &ev);
                    if !send_event_async(sink, ev).await {
                        let _ = ws_tx.close().await;
                        break;
                    }
                }
                Message::Close(frame) => {
                    let (code, reason) = match frame {
                        Some(frame) => (u16::from(frame.code), frame.reason.to_string()),
                        None => (1005, String::new()),
                    };
                    if !close_sent {
                        let _ = ws_tx
                            .send(make_close_message(
                                (code != 1005).then_some(code),
                                reason.clone(),
                            ))
                            .await;
                    }
                    shared.mark_closed();
                    let ev = WebSocketEvent::Close {
                        code,
                        reason,
                        clean: true,
                    };
                    shared.record_event(devtools.as_deref(), &url, &ev);
                    let _ = send_event_async(sink, ev).await;
                    break;
                }
                Message::Pong(payload) if payload.is_empty() && pong_deadline.take().is_some() => {
                    next_ping = heartbeat
                        .map(|heartbeat| tokio::time::Instant::now() + heartbeat.interval());
                }
                Message::Ping(_) => {
                    let _ = ws_tx.flush().await;
                }
                Message::Pong(_) | Message::Frame(_) => {}
            },
        }
    }
}

async fn until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

async fn run_blocking_transport<S: BlockingEventSink>(
    transport: Arc<dyn WebSocketTransport>,
    run: PendingSocketRun,
    shared: SocketShared,
    mut sink: S,
    handle: tokio::runtime::Handle,
) {
    let PendingSocketRun {
        url,
        protocols,
        settings,
        mut rx,
        devtools,
        ..
    } = run;
    if let Some(CloseRequest { code, reason, .. }) = shared
        .pending_close
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take()
    {
        let ev = WebSocketEvent::Close {
            code: code.unwrap_or(1000),
            reason,
            clean: false,
        };
        shared.mark_closed();
        shared.record_event(devtools.as_deref(), &url, &ev);
        let _ = sink.send_blocking_event(encode_event(ev));
        return;
    }

    let (forward_tx, cmd_rx) = mpsc::channel::<WebSocketCommand>(CMD_CHANNEL_CAP);
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<()>();
    let forward_buffered = Arc::clone(&shared.buffered_bytes);
    let close_notify = Arc::clone(&shared.close_notify);
    let pending_close_for_forward = Arc::clone(&shared.pending_close);
    let _forward_guard = AbortOnDrop(handle.spawn(async move {
        loop {
            let mut notified = std::pin::pin!(close_notify.notified());
            notified.as_mut().enable();
            let unqueued_close = pending_close_for_forward
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_mut()
                .and_then(|req| {
                    (!req.queued).then(|| {
                        req.queued = true;
                        (req.code, req.reason.clone())
                    })
                });
            if let Some((code, reason)) = unqueued_close {
                while let Ok(QueuedCommand { len, command }) = rx.try_recv() {
                    let is_close = matches!(command, WebSocketCommand::Close { .. });
                    let send_ok = tokio::select! {
                        biased;
                        _ = &mut done_rx => false,
                        res = forward_tx.send(command) => res.is_ok(),
                    };
                    if len > 0 {
                        forward_buffered.fetch_sub(len, Ordering::AcqRel);
                    }
                    if !send_ok || is_close {
                        return;
                    }
                }
                tokio::select! {
                    biased;
                    _ = &mut done_rx => {}
                    _ = forward_tx.send(WebSocketCommand::Close { code, reason }) => {}
                }
                break;
            }
            enum ForwardStep {
                Done,
                Command(Option<QueuedCommand>),
                Close,
            }
            let step = tokio::select! {
                biased;
                _ = &mut done_rx => ForwardStep::Done,
                () = &mut notified => ForwardStep::Close,
                cmd = rx.recv() => ForwardStep::Command(cmd),
            };
            match step {
                ForwardStep::Done | ForwardStep::Command(None) => break,
                ForwardStep::Close => continue,
                ForwardStep::Command(Some(QueuedCommand { len, command })) => {
                    let is_close = matches!(command, WebSocketCommand::Close { .. });
                    let send_ok = tokio::select! {
                        biased;
                        _ = &mut done_rx => false,
                        res = forward_tx.send(command) => res.is_ok(),
                    };
                    if len > 0 {
                        forward_buffered.fetch_sub(len, Ordering::AcqRel);
                    }
                    if !send_ok || is_close {
                        break;
                    }
                }
            }
        }
    }));

    let active_cancel = shared.cancel.clone();
    let active_sink_cancel = shared.sink_cancel.clone();
    let active_stream_cancel = shared.stream_cancel.clone();
    let emit_cancel = shared.cancel.clone();
    let emit_sink_cancel = shared.sink_cancel.clone();
    let emit_stream_cancel = shared.stream_cancel.clone();

    let join = handle.spawn_blocking(move || {
        let mut emitted_close = false;
        let outcome = {
            let mut record_sent = |text, bytes: &[u8]| {
                if let Some(diagnostics) = devtools.as_deref() {
                    trace::outbound(diagnostics, shared.id, &url, text, bytes);
                }
            };
            let observe = devtools
                .is_some()
                .then_some(&mut record_sent as &mut SentObserver<'_>);
            transport.run(
                &url,
                &protocols,
                &settings,
                cmd_rx,
                &|| {
                    !active_cancel.is_cancelled()
                        && !active_sink_cancel.is_cancelled()
                        && !active_stream_cancel.is_cancelled()
                },
                TransportEvents {
                    emit: &mut |event| {
                        if emit_cancel.is_cancelled()
                            || emit_sink_cancel.is_cancelled()
                            || emit_stream_cancel.is_cancelled()
                        {
                            return false;
                        }
                        match &event {
                            WebSocketEvent::Open { protocol } => {
                                if shared
                                    .ready_state
                                    .compare_exchange(
                                        READY_CONNECTING,
                                        READY_OPEN,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    )
                                    .is_err()
                                {
                                    return true;
                                }
                                *shared.protocol.lock().unwrap_or_else(|p| p.into_inner()) =
                                    protocol.clone();
                            }
                            WebSocketEvent::Close { .. } => {
                                emitted_close = true;
                                shared.mark_closed();
                            }
                            WebSocketEvent::Message { .. } | WebSocketEvent::Error(_) => {}
                        }
                        shared.record_event(devtools.as_deref(), &url, &event);
                        sink.send_blocking_event(encode_event(event))
                    },
                    sent: observe,
                },
            )
        };
        shared.mark_closed();
        match outcome {
            Err(message) if !emit_cancel.is_cancelled() && !emit_sink_cancel.is_cancelled() => {
                let event = WebSocketEvent::Error(message);
                shared.record_event(devtools.as_deref(), &url, &event);
                let _ = sink.send_blocking_event(encode_event(event));
            }
            Ok(())
                if !emitted_close
                    && !emit_cancel.is_cancelled()
                    && !emit_sink_cancel.is_cancelled() =>
            {
                if let Some(CloseRequest { code, reason, .. }) = shared
                    .pending_close
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .take()
                {
                    let ev = WebSocketEvent::Close {
                        code: code.unwrap_or(1000),
                        reason,
                        clean: false,
                    };
                    shared.record_event(devtools.as_deref(), &url, &ev);
                    let _ = sink.send_blocking_event(encode_event(ev));
                }
            }
            _ => {}
        }
    });

    let _ = join.await;
    let _ = done_tx.send(());
}

async fn emit_error_and_close(
    sink: &mut TypedSink<NativeWebSocketEvent>,
    shared: &SocketShared,
    devtools: Option<&dyn DiagnosticsSink>,
    url: &str,
    error: SocketError,
    close_code: u16,
) {
    let err_ev = WebSocketEvent::Error(error);
    shared.mark_closed();
    shared.record_event(devtools, url, &err_ev);
    if send_event_async(sink, err_ev).await {
        let close_ev = WebSocketEvent::Close {
            code: close_code,
            reason: String::new(),
            clean: false,
        };
        shared.record_event(devtools, url, &close_ev);
        let _ = send_event_async(sink, close_ev).await;
    }
}

async fn send_event_async(
    sink: &mut TypedSink<NativeWebSocketEvent>,
    event: WebSocketEvent,
) -> bool {
    sink.send(encode_event(event)).await.is_ok()
}

fn encode_event(event: WebSocketEvent) -> NativeWebSocketEvent {
    match event {
        WebSocketEvent::Open { protocol } => NativeWebSocketEvent::Open { protocol },
        WebSocketEvent::Message { text, data } => {
            let data = if text {
                match String::from_utf8(data) {
                    Ok(text) => SocketData::Text(text),
                    Err(error) => SocketData::Bytes(JsBytes(error.into_bytes())),
                }
            } else {
                SocketData::Bytes(JsBytes(data))
            };
            NativeWebSocketEvent::Message { text, data }
        }
        WebSocketEvent::Close {
            code,
            reason,
            clean,
        } => NativeWebSocketEvent::Close {
            code,
            reason,
            clean,
        },
        WebSocketEvent::Error(error) => NativeWebSocketEvent::Error {
            code: Some(error.code().to_owned()),
            message: error.message(),
        },
    }
}

fn make_close_message(code: Option<u16>, reason: String) -> Message {
    if code.is_none() && reason.is_empty() {
        return Message::Close(None);
    }
    Message::Close(Some(CloseFrame {
        code: CloseCode::from(code.unwrap_or(1000)),
        reason: reason.into(),
    }))
}

pub(crate) fn validate_ws_url(url: &str) -> Result<Uri, SocketError> {
    let uri = url
        .parse::<Uri>()
        .map_err(|_| SocketError::BadUrl("unsupported WebSocket URL".to_owned()))?;
    let Some(scheme) = uri.scheme_str() else {
        return Err(SocketError::BadUrl("unsupported WebSocket URL".to_owned()));
    };
    if !scheme.eq_ignore_ascii_case("ws") && !scheme.eq_ignore_ascii_case("wss") {
        return Err(SocketError::BadUrl("unsupported WebSocket URL".to_owned()));
    }
    if uri.authority().is_none_or(|auth| auth.host().is_empty()) {
        return Err(SocketError::BadUrl("unsupported WebSocket URL".to_owned()));
    }
    Ok(uri)
}

pub(crate) fn validate_subprotocols(protocols: &[String]) -> Result<(), SocketError> {
    for protocol in protocols {
        if protocol.is_empty()
            || protocol
                .bytes()
                .any(|b| b <= 0x20 || b >= 0x7f || b == b',' || b == b';')
        {
            return Err(SocketError::Handshake(format!(
                "invalid WebSocket subprotocol: {protocol:?}"
            )));
        }
    }
    Ok(())
}

pub(crate) fn validate_close_args(code: Option<u16>, reason: &str) -> Result<(), SocketError> {
    if let Some(code) = code
        && code != 1000
        && !(3000..=4999).contains(&code)
    {
        return Err(SocketError::InvalidClose(format!(
            "invalid WebSocket close code: {code}"
        )));
    }
    if reason.len() > 123 {
        return Err(SocketError::InvalidClose(
            "WebSocket close reason must be <= 123 UTF-8 bytes".to_owned(),
        ));
    }
    Ok(())
}

fn build_ws_request(url: &str, protocols: &[String]) -> Result<http::Request<()>, SocketError> {
    validate_ws_url(url)?;
    validate_subprotocols(protocols)?;
    let mut request = url
        .into_client_request()
        .map_err(|err| SocketError::BadUrl(format!("invalid WebSocket request: {err}")))?;
    if !protocols.is_empty() {
        let value = http::HeaderValue::from_str(&protocols.join(", ")).map_err(|err| {
            SocketError::Handshake(format!("invalid WebSocket subprotocols: {err}"))
        })?;
        request
            .headers_mut()
            .insert("sec-websocket-protocol", value);
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn non_ws_schemes_and_invalid_close_codes_are_rejected() {
        assert!(validate_ws_url("http://example.test/ws").is_err());
        assert!(validate_ws_url("ftp://example.test/ws").is_err());
        assert!(validate_ws_url("ws://127.0.0.1:8080/chat").is_ok());
        assert!(validate_ws_url("wss://example.test/chat").is_ok());
        assert!(validate_close_args(Some(1000), "bye").is_ok());
        assert!(validate_close_args(Some(3001), "app").is_ok());
        assert!(validate_close_args(Some(1006), "").is_err());
        assert!(validate_close_args(None, &"x".repeat(124)).is_err());
    }

    #[test]
    fn socket_slot_tracker_enforces_max_sockets_and_releases_on_drop() {
        let limiter = ConnectionLimiter::default();
        let mut held = Vec::new();
        for _ in 0..MAX_SOCKETS {
            held.push(limiter.acquire().expect("slot available"));
        }
        assert_eq!(limiter.active_count(), MAX_SOCKETS);
        assert!(limiter.acquire().is_err());
        held.pop();
        assert_eq!(limiter.active_count(), MAX_SOCKETS - 1);
        assert!(limiter.acquire().is_ok());
    }

    #[test]
    fn native_async_websocket_echo_and_clean_close() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let handle = runtime.handle();
        let addr = handle.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind ws test server");
            let addr = listener.local_addr().expect("local addr");
            tokio::spawn(async move {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(msg)) = ws.next().await {
                    match msg {
                        Message::Text(txt) => {
                            let _ = ws.send(Message::Text(format!("echo:{txt}").into())).await;
                        }
                        Message::Binary(bin) => {
                            let _ = ws.send(Message::Binary(bin)).await;
                        }
                        Message::Close(frame) => {
                            let _ = ws.send(Message::Close(frame)).await;
                            let _ = ws.flush().await;
                            while ws.next().await.is_some() {}
                            break;
                        }
                        _ => {}
                    }
                }
            });
            addr
        });

        let request = build_ws_request(&format!("ws://{addr}/socket"), &[]).expect("ws request");
        handle.block_on(async move {
            let (mut ws, _) = connect_async_with_config(request, None, false)
                .await
                .expect("connect");
            ws.send(Message::Text("hi".into()))
                .await
                .expect("send text");
            let reply = ws.next().await.expect("frame").expect("ok");
            assert_eq!(reply, Message::Text("echo:hi".into()));
            ws.send(make_close_message(Some(1000), "done".into()))
                .await
                .expect("close");
            let closed = ws.next().await.expect("close frame").expect("ok");
            assert!(matches!(closed, Message::Close(_)));
        });
    }

    #[test]
    fn blocking_transport_pre_open_close_forwards_command_and_emits_close() {
        struct PreOpenCloseTransport;

        impl WebSocketTransport for PreOpenCloseTransport {
            fn run(
                &self,
                _url: &str,
                _protocols: &[String],
                _settings: &WebSocketSettings,
                mut commands: mpsc::Receiver<WebSocketCommand>,
                _active: &dyn Fn() -> bool,
                _events: TransportEvents<'_>,
            ) -> Result<(), SocketError> {
                match commands.blocking_recv() {
                    Some(WebSocketCommand::Close { code, reason }) => {
                        assert_eq!(code, Some(4002));
                        assert_eq!(reason, "abort handshake");
                        Ok(())
                    }
                    other => Err(SocketError::Network(format!(
                        "expected Close command, got {other:?}"
                    ))),
                }
            }
        }

        let limiter = ConnectionLimiter::default();
        let session = SocketSession::open(
            "ws://127.0.0.1:9/chat".to_owned(),
            Vec::new(),
            WebSocketSettings::default(),
            &limiter,
            Some(Arc::new(PreOpenCloseTransport)),
            None,
        )
        .expect("open session");
        let close_session = Arc::clone(&session);
        let (tx, rx) = std_mpsc::channel();
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        runtime.block_on(async {
            let closer = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                close_session
                    .close(Some(4002), "abort handshake".to_owned())
                    .expect("close pre-open session");
            });
            session
                .start_stream_for_test(tx, CancelToken::new())
                .await
                .expect("stream completes");
            closer.await.expect("closer task");
        });
        assert_eq!(session.ready_state(), READY_CLOSED);
        assert_eq!(limiter.active_count(), 0);
        let events: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(
                events.as_slice(),
                [NativeWebSocketEvent::Close {
                    code: 4002,
                    reason,
                    clean: false,
                }] if reason == "abort handshake"
            ),
            "unexpected events: {events:?}"
        );
    }

    #[test]
    fn blocking_transport_open_after_close_does_not_overwrite_closing_state() {
        struct RacingOpenTransport {
            entered: Arc<std::sync::atomic::AtomicBool>,
        }

        impl WebSocketTransport for RacingOpenTransport {
            fn run(
                &self,
                _url: &str,
                _protocols: &[String],
                _settings: &WebSocketSettings,
                mut commands: mpsc::Receiver<WebSocketCommand>,
                _active: &dyn Fn() -> bool,
                events: TransportEvents<'_>,
            ) -> Result<(), SocketError> {
                self.entered.store(true, Ordering::Release);
                match commands.blocking_recv() {
                    Some(WebSocketCommand::Close { .. }) => {
                        assert!((events.emit)(WebSocketEvent::Open {
                            protocol: "chat".to_owned(),
                        }));
                        Ok(())
                    }
                    other => Err(SocketError::Network(format!(
                        "expected Close command, got {other:?}"
                    ))),
                }
            }
        }

        let entered = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let limiter = ConnectionLimiter::default();
        let session = SocketSession::open(
            "ws://127.0.0.1:9/chat".to_owned(),
            Vec::new(),
            WebSocketSettings::default(),
            &limiter,
            Some(Arc::new(RacingOpenTransport {
                entered: Arc::clone(&entered),
            })),
            None,
        )
        .expect("open session");
        let close_session = Arc::clone(&session);
        let (tx, rx) = std_mpsc::channel();
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        runtime.block_on(async {
            let closer = tokio::spawn(async move {
                while !entered.load(Ordering::Acquire) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                close_session
                    .close(Some(4003), "raced".to_owned())
                    .expect("close session");
            });
            session
                .start_stream_for_test(tx, CancelToken::new())
                .await
                .expect("stream completes");
            closer.await.expect("closer task");
        });
        assert_eq!(session.ready_state(), READY_CLOSED);
        assert_eq!(session.protocol(), "");
        let events: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(
                events.as_slice(),
                [NativeWebSocketEvent::Close {
                    code: 4003,
                    reason,
                    clean: false,
                }] if reason == "raced"
            ),
            "unexpected events: {events:?}"
        );
    }

    #[test]
    fn blocking_transport_close_before_start_stream_skips_transport() {
        struct PanicTransport;

        impl WebSocketTransport for PanicTransport {
            fn run(
                &self,
                _url: &str,
                _protocols: &[String],
                _settings: &WebSocketSettings,
                _commands: mpsc::Receiver<WebSocketCommand>,
                _active: &dyn Fn() -> bool,
                _events: TransportEvents<'_>,
            ) -> Result<(), SocketError> {
                panic!("transport should not run after early close");
            }
        }

        let limiter = ConnectionLimiter::default();
        let session = SocketSession::open(
            "ws://127.0.0.1:9/chat".to_owned(),
            Vec::new(),
            WebSocketSettings::default(),
            &limiter,
            Some(Arc::new(PanicTransport)),
            None,
        )
        .expect("open session");
        session
            .close(Some(4004), "before stream".to_owned())
            .expect("close session");
        let (tx, rx) = std_mpsc::channel();
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        runtime.block_on(async {
            session
                .start_stream_for_test(tx, CancelToken::new())
                .await
                .expect("stream completes");
        });
        assert_eq!(session.ready_state(), READY_CLOSED);
        assert_eq!(limiter.active_count(), 0);
        let events: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(
                events.as_slice(),
                [NativeWebSocketEvent::Close {
                    code: 4004,
                    reason,
                    clean: false,
                }] if reason == "before stream"
            ),
            "unexpected events: {events:?}"
        );
    }

    #[test]
    fn blocking_transport_local_close_after_open_emits_close_without_false_clean() {
        struct LocalCloseTransport;

        impl WebSocketTransport for LocalCloseTransport {
            fn run(
                &self,
                _url: &str,
                _protocols: &[String],
                _settings: &WebSocketSettings,
                mut commands: mpsc::Receiver<WebSocketCommand>,
                _active: &dyn Fn() -> bool,
                events: TransportEvents<'_>,
            ) -> Result<(), SocketError> {
                assert!((events.emit)(WebSocketEvent::Open {
                    protocol: "chat".to_owned(),
                }));
                match commands.blocking_recv() {
                    Some(WebSocketCommand::Close { code, reason }) => {
                        assert_eq!(code, Some(4001));
                        assert_eq!(reason, "bye");
                        Ok(())
                    }
                    other => Err(SocketError::Network(format!(
                        "expected Close command, got {other:?}"
                    ))),
                }
            }
        }

        let limiter = ConnectionLimiter::default();
        let session = SocketSession::open(
            "ws://127.0.0.1:9/chat".to_owned(),
            Vec::new(),
            WebSocketSettings::default(),
            &limiter,
            Some(Arc::new(LocalCloseTransport)),
            None,
        )
        .expect("open session");
        let (tx, rx) = std_mpsc::channel();
        let client_session = Arc::clone(&session);
        let client = std::thread::spawn(move || {
            let mut events = Vec::new();
            while let Ok(event) = rx.recv() {
                let is_open = matches!(event, NativeWebSocketEvent::Open { .. });
                events.push(event);
                if is_open {
                    client_session
                        .close(Some(4001), "bye".to_owned())
                        .expect("close open session");
                }
            }
            events
        });
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        runtime.block_on(async {
            session
                .start_stream_for_test(tx, CancelToken::new())
                .await
                .expect("stream completes");
        });
        let events = client.join().expect("client thread");
        assert_eq!(session.protocol(), "chat");
        assert_eq!(session.ready_state(), READY_CLOSED);
        assert_eq!(limiter.active_count(), 0);
        assert!(
            matches!(
                events.as_slice(),
                [
                    NativeWebSocketEvent::Open { protocol },
                    NativeWebSocketEvent::Close {
                        code: 4001,
                        reason,
                        clean: false,
                    }
                ] if protocol == "chat" && reason == "bye"
            ),
            "unexpected events: {events:?}"
        );
    }

    #[test]
    fn blocking_transport_full_command_channel_does_not_stall_single_threaded_tokio() {
        struct StalledTransport {
            opened: Arc<std::sync::atomic::AtomicBool>,
            release: Arc<std::sync::atomic::AtomicBool>,
        }

        impl WebSocketTransport for StalledTransport {
            fn run(
                &self,
                _url: &str,
                _protocols: &[String],
                _settings: &WebSocketSettings,
                _commands: mpsc::Receiver<WebSocketCommand>,
                active: &dyn Fn() -> bool,
                events: TransportEvents<'_>,
            ) -> Result<(), SocketError> {
                let _ = (events.emit)(WebSocketEvent::Open {
                    protocol: String::new(),
                });
                self.opened.store(true, Ordering::Release);
                while active() && !self.release.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Ok(())
            }
        }

        let opened = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let release = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let limiter = ConnectionLimiter::default();
        let session = SocketSession::open(
            "ws://127.0.0.1:9/chat".to_owned(),
            Vec::new(),
            WebSocketSettings::default(),
            &limiter,
            Some(Arc::new(StalledTransport {
                opened: Arc::clone(&opened),
                release: Arc::clone(&release),
            })),
            None,
        )
        .expect("open session");

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("single-thread tokio runtime");
        let (tx, _rx) = std_mpsc::channel();
        let cancel = CancelToken::new();
        runtime.block_on(async {
            let stream_session = Arc::clone(&session);
            let stream_cancel = cancel.clone();
            let stream_task = tokio::spawn(async move {
                let _ = stream_session
                    .start_stream_for_test(tx, stream_cancel)
                    .await;
            });

            while !opened.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }

            // Fill both the forward channel (CMD_CHANNEL_CAP) and push 16 more commands + close.
            for _ in 0..(CMD_CHANNEL_CAP + 16) {
                let _ = session.send_text("x".to_owned());
                tokio::task::yield_now().await;
            }
            let _ = session.close(Some(1000), "done".to_owned());

            // A sibling timer on the same single-threaded runtime must complete promptly (< 20ms).
            let timer = tokio::time::timeout(
                Duration::from_millis(20),
                tokio::time::sleep(Duration::from_millis(2)),
            )
            .await;
            assert!(
                timer.is_ok(),
                "forward_task must not block the single-threaded Tokio worker"
            );

            release.store(true, Ordering::Release);
            cancel.cancel();
            tokio::time::timeout(Duration::from_secs(2), stream_task)
                .await
                .expect("stream task exits cleanly")
                .expect("stream task join");
        });
        assert_eq!(limiter.active_count(), 0);
    }

    #[test]
    fn start_stream_cancel_token_stops_blocked_stream_immediately() {
        struct SlowTransport {
            started: Arc<std::sync::atomic::AtomicBool>,
        }

        impl WebSocketTransport for SlowTransport {
            fn run(
                &self,
                _url: &str,
                _protocols: &[String],
                _settings: &WebSocketSettings,
                _commands: mpsc::Receiver<WebSocketCommand>,
                active: &dyn Fn() -> bool,
                _events: TransportEvents<'_>,
            ) -> Result<(), SocketError> {
                self.started.store(true, Ordering::Release);
                while active() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(())
            }
        }

        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let limiter = ConnectionLimiter::default();
        let session = SocketSession::open(
            "ws://127.0.0.1:9/chat".to_owned(),
            Vec::new(),
            WebSocketSettings::default(),
            &limiter,
            Some(Arc::new(SlowTransport {
                started: Arc::clone(&started),
            })),
            None,
        )
        .expect("open session");

        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let (tx, _rx) = std_mpsc::channel();
        let stream_cancel = CancelToken::new();
        runtime.block_on(async {
            let task = tokio::spawn({
                let session = Arc::clone(&session);
                let cancel = stream_cancel.clone();
                async move {
                    session
                        .start_stream_with_sink(
                            ChannelSink {
                                tx,
                                cancel: CancelToken::new(),
                            },
                            cancel,
                        )
                        .await
                }
            });
            while !started.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            stream_cancel.cancel();
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .expect("cancel token must stop stream immediately")
                .expect("task join")
                .expect("stream exits cleanly");
        });
        assert_eq!(limiter.active_count(), 0);
    }

    #[test]
    fn native_connect_timeout_and_oversized_frame_rejection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        runtime.block_on(async {
            // 1. Blackhole TCP listener that accepts without completing the WebSocket handshake.
            let blackhole = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let bh_addr = blackhole.local_addr().expect("addr");
            let bh_server = tokio::spawn(async move {
                if let Ok((_socket, _)) = blackhole.accept().await {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            });

            let request = build_ws_request(&format!("ws://{bh_addr}/hang"), &[]).expect("req");
            let mut config = WebSocketConfig::default();
            config.max_message_size = Some(4096);
            config.max_frame_size = Some(4096);
            let timed_out = tokio::time::timeout(
                Duration::from_millis(80),
                connect_async_with_config(request, Some(config), false),
            )
            .await;
            assert!(
                timed_out.is_err(),
                "blackhole server must time out within connect timeout"
            );
            bh_server.abort();

            // 2. Server sends a WebSocket frame header declaring payload > max_frame_size.
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.expect("accept");
                let mut req_buf = [0u8; 2048];
                let n = stream.read(&mut req_buf).await.expect("read handshake");
                let req_text = String::from_utf8_lossy(&req_buf[..n]);
                let key = req_text
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("sec-websocket-key")
                            .then(|| v.trim().to_owned())
                    })
                    .expect("ws key");
                let accept = tokio_tungstenite::tungstenite::handshake::derive_accept_key(
                    key.as_bytes(),
                );
                let resp = format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                );
                stream.write_all(resp.as_bytes()).await.expect("write 101");
                // Send unmasked binary frame header claiming 64 MiB payload (FIN=1, opcode=2, len=127 + 64-bit length).
                let mut header = [0u8; 10];
                header[0] = 0x82;
                header[1] = 127;
                header[2..10].copy_from_slice(&(64u64 * 1024 * 1024).to_be_bytes());
                let _ = stream.write_all(&header).await;
                let _ = stream.flush().await;
                tokio::time::sleep(Duration::from_millis(200)).await;
            });

            let request = build_ws_request(&format!("ws://{addr}/big"), &[]).expect("req");
            let mut config = WebSocketConfig::default();
            config.max_message_size = Some(4096);
            config.max_frame_size = Some(4096);
            let (mut ws, _) = connect_async_with_config(request, Some(config), false)
                .await
                .expect("handshake succeeds");
            let frame_res = ws.next().await.expect("frame result");
            assert!(
                matches!(
                    frame_res,
                    Err(TungsteniteError::Capacity(_))
                ),
                "oversized frame header must fail at framing layer without allocating 64 MiB: {frame_res:?}"
            );
            server.abort();
        });
    }
}

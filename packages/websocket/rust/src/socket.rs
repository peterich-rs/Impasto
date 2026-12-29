//! Native async WebSocket runner backed by `tokio-tungstenite` and shared `rustls`.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
#[cfg(test)]
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use crate::trace;
use crate::{NativeWebSocketEvent, SocketData, SocketError};
use bytes::Bytes;
use futures_util::future::{Either, select};
use futures_util::{Sink, SinkExt as _, StreamExt as _};
use http::Uri;
use impasto::network::{strip_ipv6_brackets, websocket_client_config};
use impasto::{
    Bytes as JsBytes, CancelToken, DiagnosticsSink, ImpastoError, ImpastoType, TypedSink,
};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc};
use tokio_rustls::TlsConnector as TokioRustlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::tungstenite::Error as TungsteniteError;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Response as HandshakeResponse;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Message, WebSocketConfig};
use tokio_tungstenite::{WebSocketStream, client_async_with_config};

pub const MAX_SOCKETS: usize = 8;
pub const MAX_OUTBOUND_BUFFERED: usize = 256 << 10;
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

const CMD_CHANNEL_CAP: usize = 256;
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
    devtools: Option<Arc<dyn DiagnosticsSink>>,
    tls_config: Option<Arc<ClientConfig>>,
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
        devtools: Option<Arc<dyn DiagnosticsSink>>,
    ) -> Result<Arc<Self>, SocketError> {
        Self::open_with_tls(url, protocols, settings, limiter, devtools, None)
    }

    fn open_with_tls(
        url: String,
        protocols: Vec<String>,
        settings: WebSocketSettings,
        limiter: &ConnectionLimiter,
        devtools: Option<Arc<dyn DiagnosticsSink>>,
        tls_config: Option<Arc<ClientConfig>>,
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
                    devtools,
                    tls_config,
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
        self.start_stream_with_sink(sink, cancel, CONNECT_TIMEOUT)
            .await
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
                max_piece_bytes: 256 * 1024,
            },
            cancel,
            CONNECT_TIMEOUT,
        )
        .await
    }

    async fn start_stream_with_sink<S: AsyncEventSink>(
        &self,
        mut sink: S,
        stream_cancel: CancelToken,
        connect_timeout: Duration,
    ) -> Result<(), SocketError> {
        let (permit, run) = self
            .pending_run
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .ok_or_else(|| {
                SocketError::Closed("WebSocket event stream was already started or closed".into())
            })?;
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
            close_emitted: AtomicBool::new(false),
            permit: Mutex::new(Some(permit)),
        };
        let _trace = run.devtools.as_ref().map(|sink| {
            trace::SocketTrace::start(Arc::clone(sink), shared.id, &run.url, shared.cancel.clone())
        });
        run_native_async_with_timeout(
            run.url,
            run.protocols,
            run.settings,
            run.rx,
            &shared,
            &mut sink,
            run.devtools,
            run.tls_config,
            connect_timeout,
        )
        .await;
        shared.mark_closed();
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
    close_emitted: AtomicBool,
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

    fn take_pending_close(&self) -> Option<CloseRequest> {
        self.pending_close
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }

    fn take_unqueued_close(&self) -> Option<(Option<u16>, String)> {
        self.pending_close
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_mut()
            .and_then(|req| {
                (!req.queued).then(|| {
                    req.queued = true;
                    (req.code, req.reason.clone())
                })
            })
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

trait AsyncEventSink: Send + 'static {
    fn cancellation(&self) -> CancelToken;
    fn max_piece_bytes(&self) -> usize;
    fn send_event(&mut self, event: NativeWebSocketEvent) -> impl Future<Output = bool> + Send;
}

impl AsyncEventSink for TypedSink<NativeWebSocketEvent> {
    fn cancellation(&self) -> CancelToken {
        Self::cancellation(self)
    }

    fn max_piece_bytes(&self) -> usize {
        Self::max_piece_bytes(self)
    }

    async fn send_event(&mut self, event: NativeWebSocketEvent) -> bool {
        self.send(event).await.is_ok()
    }
}

#[cfg(test)]
struct ChannelSink {
    tx: std_mpsc::Sender<NativeWebSocketEvent>,
    cancel: CancelToken,
    max_piece_bytes: usize,
}

#[cfg(test)]
impl AsyncEventSink for ChannelSink {
    fn cancellation(&self) -> CancelToken {
        self.cancel.clone()
    }

    fn max_piece_bytes(&self) -> usize {
        self.max_piece_bytes
    }

    async fn send_event(&mut self, event: NativeWebSocketEvent) -> bool {
        self.tx.send(event).is_ok()
    }
}

enum WsIo {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for WsIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for WsIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

async fn connect_ws_stream(
    request: http::Request<()>,
    config: WebSocketConfig,
    tls_override: Option<Arc<ClientConfig>>,
) -> Result<(WebSocketStream<WsIo>, HandshakeResponse), Box<TungsteniteError>> {
    let uri = request.uri();
    let is_tls = match uri.scheme_str() {
        Some(scheme) if scheme.eq_ignore_ascii_case("wss") => true,
        Some(scheme) if scheme.eq_ignore_ascii_case("ws") => false,
        _ => {
            return Err(Box::new(TungsteniteError::Url(
                tokio_tungstenite::tungstenite::error::UrlError::UnsupportedUrlScheme,
            )));
        }
    };
    let raw_host = uri.host().ok_or_else(|| {
        Box::new(TungsteniteError::Url(
            tokio_tungstenite::tungstenite::error::UrlError::NoHostName,
        ))
    })?;
    let host = strip_ipv6_brackets(raw_host);
    let port = uri.port_u16().unwrap_or(if is_tls { 443 } else { 80 });

    let tcp = TcpStream::connect((host, port))
        .await
        .map_err(|err| Box::new(TungsteniteError::Io(err)))?;

    let io = if is_tls {
        let tls_config = match tls_override {
            Some(config) => config,
            None => websocket_client_config().map_err(|error| {
                Box::new(TungsteniteError::Io(std::io::Error::other(
                    error.to_string(),
                )))
            })?,
        };
        let server_name = ServerName::try_from(host.to_owned()).map_err(|_| {
            Box::new(TungsteniteError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("invalid TLS server name: {raw_host}"),
            )))
        })?;
        let tls_stream = TokioRustlsConnector::from(tls_config)
            .connect(server_name, tcp)
            .await
            .map_err(|err| Box::new(TungsteniteError::Io(err)))?;
        WsIo::Tls(Box::new(tls_stream))
    } else {
        WsIo::Plain(tcp)
    };

    client_async_with_config(request, io, Some(config))
        .await
        .map_err(Box::new)
}

async fn send_ws_cancellable<S>(
    ws_tx: &mut S,
    msg: Message,
    shared: &SocketShared,
) -> Option<Result<(), TungsteniteError>>
where
    S: Sink<Message, Error = TungsteniteError> + Unpin,
{
    tokio::select! {
        biased;
        () = shared.cancelled() => None,
        result = ws_tx.send(msg) => Some(result),
    }
}

async fn flush_ws_cancellable<S>(
    ws_tx: &mut S,
    shared: &SocketShared,
) -> Option<Result<(), TungsteniteError>>
where
    S: Sink<Message, Error = TungsteniteError> + Unpin,
{
    tokio::select! {
        biased;
        () = shared.cancelled() => None,
        result = ws_tx.flush() => Some(result),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper parameterized on TLS config and connect timeout for deterministic tests"
)]
async fn run_native_async_with_timeout<S: AsyncEventSink>(
    url: String,
    protocols: Vec<String>,
    settings: WebSocketSettings,
    mut rx: mpsc::Receiver<QueuedCommand>,
    shared: &SocketShared,
    sink: &mut S,
    devtools: Option<Arc<dyn DiagnosticsSink>>,
    tls_override: Option<Arc<ClientConfig>>,
    connect_timeout: Duration,
) {
    if shared.is_cancelled() {
        shared.mark_closed();
        return;
    }

    // Register close_notify BEFORE checking pending_close so a concurrent close() cannot slip past.
    let mut close_fut = std::pin::pin!(shared.close_notify.notified());
    close_fut.as_mut().enable();
    if let Some(CloseRequest { code, reason, .. }) = shared.take_pending_close() {
        emit_close_once(
            sink,
            shared,
            devtools.as_deref(),
            &url,
            code.unwrap_or(1000),
            reason,
            false,
        )
        .await;
        return;
    }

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
        connect_ws_stream(request, config, tls_override),
    ));
    let abort_fut = std::pin::pin!(shared.cancelled());

    let (ws_stream, handshake_response) =
        match select(select(abort_fut, close_fut), connect_fut).await {
            Either::Left((Either::Left(((), _)), _)) => {
                shared.mark_closed();
                return;
            }
            Either::Left((Either::Right(((), _)), _)) => {
                let CloseRequest { code, reason, .. } =
                    shared.take_pending_close().unwrap_or(CloseRequest {
                        code: Some(1000),
                        reason: String::new(),
                        queued: false,
                    });
                emit_close_once(
                    sink,
                    shared,
                    devtools.as_deref(),
                    &url,
                    code.unwrap_or(1000),
                    reason,
                    false,
                )
                .await;
                return;
            }
            Either::Right((Ok(Ok(pair)), _)) => pair,
            Either::Right((Ok(Err(err)), _)) => {
                let error = match err.as_ref() {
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

    let (mut ws_tx, mut ws_rx) = ws_stream.split();

    // Atomically transition CONNECTING -> OPEN so a concurrent close() cannot be overwritten.
    let opened = shared
        .ready_state
        .compare_exchange(
            READY_CONNECTING,
            READY_OPEN,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok();

    let mut close_sent = false;
    if opened {
        let negotiated = handshake_response
            .headers()
            .get("sec-websocket-protocol")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
            .unwrap_or_default();
        *shared.protocol.lock().unwrap_or_else(|p| p.into_inner()) = negotiated.clone();
        let open_ev = WebSocketEvent::Open {
            protocol: negotiated,
        };
        shared.record_event(devtools.as_deref(), &url, &open_ev);
        if !send_event_async(sink, open_ev).await {
            shared.mark_closed();
            return;
        }
    } else {
        let CloseRequest { code, reason, .. } =
            shared.take_pending_close().unwrap_or(CloseRequest {
                code: Some(1000),
                reason: String::new(),
                queued: false,
            });
        let _ =
            send_ws_cancellable(&mut ws_tx, make_close_message(code, reason.clone()), shared).await;
        emit_close_once(
            sink,
            shared,
            devtools.as_deref(),
            &url,
            code.unwrap_or(1000),
            reason,
            false,
        )
        .await;
        return;
    }

    let mut close_deadline: Option<tokio::time::Instant> = None;
    let heartbeat = settings.heartbeat;
    let mut next_ping =
        heartbeat.map(|heartbeat| tokio::time::Instant::now() + heartbeat.interval());
    let mut pong_deadline = None;

    loop {
        if shared.is_cancelled() {
            shared.mark_closed();
            break;
        }

        // Register close_notify BEFORE checking an unqueued CloseRequest (full command queue).
        let mut close_notified = std::pin::pin!(shared.close_notify.notified());
        close_notified.as_mut().enable();
        if !close_sent && let Some((code, reason)) = shared.take_unqueued_close() {
            close_sent = true;
            shared.ready_state.store(READY_CLOSING, Ordering::Release);
            close_deadline = Some(tokio::time::Instant::now() + CLOSE_HANDSHAKE_TIMEOUT);
            match send_ws_cancellable(&mut ws_tx, make_close_message(code, reason), shared).await {
                None => {
                    shared.mark_closed();
                    break;
                }
                Some(Err(err)) => {
                    emit_error_and_close(
                        sink,
                        shared,
                        devtools.as_deref(),
                        &url,
                        SocketError::Network(err.to_string()),
                        1006,
                    )
                    .await;
                    break;
                }
                Some(Ok(())) => continue,
            }
        }

        enum Step {
            Cancel,
            CloseSignal,
            Incoming(Option<Result<Message, TungsteniteError>>),
            Command(Option<QueuedCommand>),
            CloseTimeout,
            Ping,
            PongTimeout,
        }

        let step = tokio::select! {
            biased;
            () = shared.cancelled() => Step::Cancel,
            () = &mut close_notified, if !close_sent => Step::CloseSignal,
            () = until(close_deadline) => Step::CloseTimeout,
            () = until(next_ping.filter(|_| !close_sent && pong_deadline.is_none())) => Step::Ping,
            () = until(pong_deadline.filter(|_| !close_sent)) => Step::PongTimeout,
            message = ws_rx.next() => Step::Incoming(message),
            command = rx.recv(), if !close_sent => Step::Command(command),
        };

        match step {
            Step::CloseSignal => continue,
            Step::Ping => {
                if let Some(heartbeat) = heartbeat {
                    match send_ws_cancellable(&mut ws_tx, Message::Ping(Bytes::new()), shared).await
                    {
                        None => {
                            shared.mark_closed();
                            break;
                        }
                        Some(Err(_)) => {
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
                        Some(Ok(())) => {
                            pong_deadline = Some(tokio::time::Instant::now() + heartbeat.timeout());
                        }
                    }
                }
            }
            Step::PongTimeout => {
                let _ = send_ws_cancellable(
                    &mut ws_tx,
                    make_close_message(Some(1000), String::new()),
                    shared,
                )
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
                shared.mark_closed();
                break;
            }
            Step::CloseTimeout => {
                emit_close_once(
                    sink,
                    shared,
                    devtools.as_deref(),
                    &url,
                    1006,
                    "close handshake timed out".to_owned(),
                    false,
                )
                .await;
                break;
            }
            Step::Command(None) => {
                // Handle dropped: initiate clean close if still open.
                if !close_sent {
                    close_sent = true;
                    shared.ready_state.store(READY_CLOSING, Ordering::Release);
                    let _ = send_ws_cancellable(
                        &mut ws_tx,
                        make_close_message(Some(1000), String::new()),
                        shared,
                    )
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
                                match send_ws_cancellable(&mut ws_tx, msg, shared).await {
                                    None => {
                                        if len > 0 {
                                            shared.buffered_bytes.fetch_sub(len, Ordering::AcqRel);
                                        }
                                        shared.mark_closed();
                                        break;
                                    }
                                    Some(result) => {
                                        let mapped = result.map_err(|error| {
                                            SocketError::Network(error.to_string())
                                        });
                                        if mapped.is_ok()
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
                                        mapped
                                    }
                                }
                            }
                            Err(err) => Err(err),
                        }
                    }
                    WebSocketCommand::Close { code, reason } => {
                        close_sent = true;
                        let _ = shared.take_pending_close();
                        shared.ready_state.store(READY_CLOSING, Ordering::Release);
                        close_deadline =
                            Some(tokio::time::Instant::now() + CLOSE_HANDSHAKE_TIMEOUT);
                        match send_ws_cancellable(
                            &mut ws_tx,
                            make_close_message(code, reason),
                            shared,
                        )
                        .await
                        {
                            None => {
                                shared.mark_closed();
                                break;
                            }
                            Some(result) => result.map_err(|e| SocketError::Network(e.to_string())),
                        }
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
                emit_close_once(
                    sink,
                    shared,
                    devtools.as_deref(),
                    &url,
                    1006,
                    String::new(),
                    false,
                )
                .await;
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
                        let _ = send_ws_cancellable(
                            &mut ws_tx,
                            make_close_message(Some(1009), "message too big".into()),
                            shared,
                        )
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
                        shared.mark_closed();
                        break;
                    }
                }
                Message::Binary(data) => {
                    if data.len() > max_frame_bytes {
                        let _ = send_ws_cancellable(
                            &mut ws_tx,
                            make_close_message(Some(1009), "message too big".into()),
                            shared,
                        )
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
                        shared.mark_closed();
                        break;
                    }
                }
                Message::Close(frame) => {
                    let (code, reason) = match frame {
                        Some(frame) => (u16::from(frame.code), frame.reason.to_string()),
                        None => (1005, String::new()),
                    };
                    if !close_sent {
                        let _ = send_ws_cancellable(
                            &mut ws_tx,
                            make_close_message((code != 1005).then_some(code), reason.clone()),
                            shared,
                        )
                        .await;
                    }
                    emit_close_once(sink, shared, devtools.as_deref(), &url, code, reason, true)
                        .await;
                    break;
                }
                Message::Pong(payload) if payload.is_empty() && pong_deadline.take().is_some() => {
                    next_ping = heartbeat
                        .map(|heartbeat| tokio::time::Instant::now() + heartbeat.interval());
                }
                Message::Ping(_) => {
                    if flush_ws_cancellable(&mut ws_tx, shared).await.is_none() {
                        shared.mark_closed();
                        break;
                    }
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

async fn emit_close_once<S: AsyncEventSink>(
    sink: &mut S,
    shared: &SocketShared,
    devtools: Option<&dyn DiagnosticsSink>,
    url: &str,
    code: u16,
    reason: String,
    clean: bool,
) {
    shared.mark_closed();
    if shared.close_emitted.swap(true, Ordering::AcqRel) {
        return;
    }
    let close_ev = WebSocketEvent::Close {
        code,
        reason,
        clean,
    };
    shared.record_event(devtools, url, &close_ev);
    let _ = send_event_async(sink, close_ev).await;
}

async fn emit_error_and_close<S: AsyncEventSink>(
    sink: &mut S,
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
        emit_close_once(
            sink,
            shared,
            devtools,
            url,
            close_code,
            String::new(),
            false,
        )
        .await;
    }
}

async fn send_event_async<S: AsyncEventSink>(sink: &mut S, event: WebSocketEvent) -> bool {
    sink.send_event(encode_event(event)).await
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
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn non_ws_schemes_and_invalid_close_codes_are_rejected() {
        assert!(validate_ws_url("http://example.test/ws").is_err());
        assert!(validate_ws_url("ftp://example.test/ws").is_err());
        assert!(validate_ws_url("ws://127.0.0.1:8080/chat").is_ok());
        assert!(validate_ws_url("wss://example.test/chat").is_ok());
        assert!(validate_ws_url("wss://[::1]:8443/chat").is_ok());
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
        runtime.block_on(async {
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

            let request =
                build_ws_request(&format!("ws://{addr}/socket"), &[]).expect("ws request");
            let (mut ws, _) = connect_ws_stream(request, WebSocketConfig::default(), None)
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
    fn close_before_start_stream_skips_network_connection_and_emits_single_close() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        runtime.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let accepted = Arc::new(AtomicBool::new(false));
            let accepted_flag = Arc::clone(&accepted);
            let server = tokio::spawn(async move {
                if listener.accept().await.is_ok() {
                    accepted_flag.store(true, Ordering::Release);
                }
            });

            let limiter = ConnectionLimiter::default();
            let session = SocketSession::open(
                format!("ws://{addr}/chat"),
                Vec::new(),
                WebSocketSettings::default(),
                &limiter,
                None,
            )
            .expect("open session");
            session
                .close(Some(4004), "before stream".to_owned())
                .expect("close before stream");
            let (tx, rx) = std_mpsc::channel();
            session
                .start_stream_for_test(tx, CancelToken::new())
                .await
                .expect("stream completes");

            tokio::time::sleep(Duration::from_millis(20)).await;
            server.abort();
            assert!(
                !accepted.load(Ordering::Acquire),
                "must not connect after early close"
            );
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
        });
    }

    #[test]
    fn close_during_handshake_aborts_connect_without_entering_open() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        runtime.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let accepted = Arc::new(Notify::new());
            let accepted_notify = Arc::clone(&accepted);
            let server = tokio::spawn(async move {
                if let Ok((_socket, _)) = listener.accept().await {
                    accepted_notify.notify_one();
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            });

            let limiter = ConnectionLimiter::default();
            let session = SocketSession::open(
                format!("ws://{addr}/chat"),
                Vec::new(),
                WebSocketSettings::default(),
                &limiter,
                None,
            )
            .expect("open session");
            let close_session = Arc::clone(&session);
            let (tx, rx) = std_mpsc::channel();
            let closer = tokio::spawn(async move {
                accepted.notified().await;
                close_session
                    .close(Some(4002), "abort handshake".to_owned())
                    .expect("close during handshake");
            });
            session
                .start_stream_for_test(tx, CancelToken::new())
                .await
                .expect("stream completes");
            closer.await.expect("closer task");
            server.abort();

            assert_eq!(session.ready_state(), READY_CLOSED);
            assert_eq!(session.protocol(), "");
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
        });
    }

    #[test]
    fn full_command_queue_still_delivers_close_and_releases_permit() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        runtime.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let server = tokio::spawn(async move {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(msg)) = ws.next().await {
                    if let Message::Close(frame) = msg {
                        let _ = ws.send(Message::Close(frame)).await;
                        let _ = ws.flush().await;
                        break;
                    }
                }
            });

            let limiter = ConnectionLimiter::default();
            let session = SocketSession::open(
                format!("ws://{addr}/chat"),
                Vec::new(),
                WebSocketSettings::default(),
                &limiter,
                None,
            )
            .expect("open session");
            let (tx, rx) = std_mpsc::channel();
            let stream_session = Arc::clone(&session);
            let stream_task = tokio::spawn(async move {
                stream_session
                    .start_stream_for_test(tx, CancelToken::new())
                    .await
            });

            // Wait for OPEN event.
            let opened = tokio::task::spawn_blocking(move || {
                let first = rx.recv_timeout(Duration::from_secs(2)).expect("open event");
                (first, rx)
            })
            .await
            .expect("recv open");
            assert!(matches!(opened.0, NativeWebSocketEvent::Open { .. }));
            let rx = opened.1;

            // Saturate the command queue then call close() (which may record queued = false).
            for _ in 0..(CMD_CHANNEL_CAP + 32) {
                let _ = session.send_text("x".to_owned());
            }
            session
                .close(Some(4001), "queue full".to_owned())
                .expect("close with full queue");

            tokio::time::timeout(Duration::from_secs(3), stream_task)
                .await
                .expect("stream exits promptly")
                .expect("join")
                .expect("stream ok");
            server.abort();

            assert_eq!(session.ready_state(), READY_CLOSED);
            assert_eq!(limiter.active_count(), 0);
            let remaining: Vec<_> = rx.try_iter().collect();
            let close_count = remaining
                .iter()
                .filter(|ev| matches!(ev, NativeWebSocketEvent::Close { .. }))
                .count();
            assert_eq!(
                close_count, 1,
                "expected exactly one Close event: {remaining:?}"
            );
        });
    }

    #[test]
    fn cancel_token_interrupts_stalled_session_and_releases_permit() {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        runtime.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            let accepted = Arc::new(Notify::new());
            let accepted_notify = Arc::clone(&accepted);
            let server = tokio::spawn(async move {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                // Hold the TCP socket open without reading so outbound writes back up.
                let Ok(_ws) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                accepted_notify.notify_one();
                tokio::time::sleep(Duration::from_secs(10)).await;
            });

            let limiter = ConnectionLimiter::default();
            let session = SocketSession::open(
                format!("ws://{addr}/stall"),
                Vec::new(),
                WebSocketSettings::default(),
                &limiter,
                None,
            )
            .expect("open session");
            let (tx, rx) = std_mpsc::channel();
            let cancel = CancelToken::new();
            let stream_session = Arc::clone(&session);
            let stream_cancel = cancel.clone();
            let task = tokio::spawn(async move {
                stream_session
                    .start_stream_for_test(tx, stream_cancel)
                    .await
            });

            accepted.notified().await;
            let _ = tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(2)))
                .await
                .expect("wait open");
            // Queue outbound traffic and immediately cancel.
            let _ = session.send_binary(vec![0u8; 64 * 1024]);
            cancel.cancel();

            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .expect("cancel must stop stream promptly")
                .expect("join")
                .expect("stream ok");
            server.abort();

            assert_eq!(session.ready_state(), READY_CLOSED);
            assert_eq!(limiter.active_count(), 0);
        });
    }

    #[test]
    fn native_connect_timeout_and_oversized_frame_rejection() {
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
                connect_ws_stream(request, config, None),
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
                // Send unmasked binary frame header claiming 64 MiB payload.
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
            let (mut ws, _) = connect_ws_stream(request, config, None)
                .await
                .expect("handshake succeeds");
            let frame_res = ws.next().await.expect("frame result");
            assert!(
                matches!(frame_res, Err(TungsteniteError::Capacity(_))),
                "oversized frame header must fail at framing layer without allocating 64 MiB: {frame_res:?}"
            );
            server.abort();
        });
    }

    mod wss_tls_tests {
        use super::*;
        use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair as _};
        use impasto::network::crypto_provider;
        use rustls::RootCertStore;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        use tokio_rustls::TlsAcceptor;

        const OID_ED25519: &[u8] = &[0x06, 0x03, 0x2b, 0x65, 0x70];
        const OID_CN: &[u8] = &[0x06, 0x03, 0x55, 0x04, 0x03];
        const OID_BC: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x13];
        const OID_KU: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x0f];
        const OID_EKU: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x25];
        const OID_SERVER_AUTH: &[u8] =
            &[0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
        const OID_SAN: &[u8] = &[0x06, 0x03, 0x55, 0x1d, 0x11];

        struct CertPair {
            cert: CertificateDer<'static>,
            pkcs8: Vec<u8>,
            cn: String,
            key: Ed25519KeyPair,
        }

        fn der_tlv(tag: u8, contents: &[u8]) -> Vec<u8> {
            let len = contents.len();
            let mut out = Vec::with_capacity(1 + 5 + len);
            out.push(tag);
            if let Ok(short) = u8::try_from(len)
                && short < 0x80
            {
                out.push(short);
            } else {
                let len_bytes = len.to_be_bytes();
                let start = len_bytes
                    .iter()
                    .position(|&b| b != 0)
                    .unwrap_or(len_bytes.len() - 1);
                let slice = &len_bytes[start..];
                out.push(0x80 | u8::try_from(slice.len()).unwrap_or(0));
                out.extend_from_slice(slice);
            }
            out.extend_from_slice(contents);
            out
        }

        fn der_seq(c: &[u8]) -> Vec<u8> {
            der_tlv(0x30, c)
        }

        fn cat(parts: &[&[u8]]) -> Vec<u8> {
            let mut out = Vec::new();
            for p in parts {
                out.extend_from_slice(p);
            }
            out
        }

        fn der_cn(cn: &str) -> Vec<u8> {
            der_seq(&der_tlv(
                0x31,
                &der_seq(&cat(&[OID_CN, &der_tlv(0x0c, cn.as_bytes())])),
            ))
        }

        fn der_ext(oid: &[u8], critical: bool, val: &[u8]) -> Vec<u8> {
            let oct = der_tlv(0x04, val);
            if critical {
                der_seq(&cat(&[oid, &[0x01, 0x01, 0xff], &oct]))
            } else {
                der_seq(&cat(&[oid, &oct]))
            }
        }

        fn der_bit_str(unused: u8, bytes: &[u8]) -> Vec<u8> {
            let mut buf = Vec::with_capacity(1 + bytes.len());
            buf.push(unused);
            buf.extend_from_slice(bytes);
            der_tlv(0x03, &buf)
        }

        fn make_cert(
            cn: &str,
            issuer: Option<&CertPair>,
            serial: u8,
            is_ca: bool,
            ips: &[IpAddr],
            not_before: &str,
            not_after: &str,
        ) -> CertPair {
            let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
                .expect("ed25519 key")
                .as_ref()
                .to_vec();
            let key = Ed25519KeyPair::from_pkcs8(&pkcs8).expect("parse key");
            let alg = der_seq(OID_ED25519);
            let spki = der_seq(&cat(&[&alg, &der_bit_str(0, key.public_key().as_ref())]));
            let subj = der_cn(cn);
            let iss = issuer.map_or_else(|| subj.clone(), |c| der_cn(&c.cn));
            let mut exts = Vec::new();
            let bc = if is_ca {
                der_seq(&[0x01, 0x01, 0xff])
            } else {
                der_seq(&[])
            };
            exts.push(der_ext(OID_BC, true, &bc));
            let ku = if is_ca {
                der_bit_str(1, &[0x06])
            } else {
                der_bit_str(7, &[0x80])
            };
            exts.push(der_ext(OID_KU, true, &ku));
            if !is_ca {
                exts.push(der_ext(OID_EKU, false, &der_seq(OID_SERVER_AUTH)));
                if !ips.is_empty() {
                    let mut san = Vec::new();
                    for ip in ips {
                        match ip {
                            IpAddr::V4(v4) => san.extend_from_slice(&der_tlv(0x87, &v4.octets())),
                            IpAddr::V6(v6) => san.extend_from_slice(&der_tlv(0x87, &v6.octets())),
                        }
                    }
                    exts.push(der_ext(OID_SAN, false, &der_seq(&san)));
                }
            }
            let mut ext_bytes = Vec::new();
            for e in &exts {
                ext_bytes.extend_from_slice(e);
            }
            let tbs = der_seq(&cat(&[
                &der_tlv(0xa0, &der_tlv(0x02, &[2])),
                &der_tlv(0x02, &[serial]),
                &alg,
                &iss,
                &der_seq(&cat(&[
                    &der_tlv(0x17, not_before.as_bytes()),
                    &der_tlv(0x17, not_after.as_bytes()),
                ])),
                &subj,
                &spki,
                &der_tlv(0xa3, &der_seq(&ext_bytes)),
            ]));
            let sig = issuer.map_or(&key, |c| &c.key).sign(&tbs);
            let cert_bytes = der_seq(&cat(&[&tbs, &alg, &der_bit_str(0, sig.as_ref())]));
            CertPair {
                cert: CertificateDer::from(cert_bytes),
                pkcs8,
                cn: cn.to_owned(),
                key,
            }
        }

        fn client_tls(root: &CertPair) -> Arc<ClientConfig> {
            let mut store = RootCertStore::empty();
            store.add(root.cert.clone()).expect("add root");
            let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(
                Arc::new(store),
                crypto_provider(),
            )
            .build()
            .expect("verifier");
            Arc::new(
                ClientConfig::builder_with_provider(crypto_provider())
                    .with_safe_default_protocol_versions()
                    .expect("versions")
                    .with_webpki_verifier(verifier)
                    .with_no_client_auth(),
            )
        }

        fn spawn_wss_echo(listener: TcpListener, leaf: &CertPair) -> tokio::task::JoinHandle<()> {
            let server_cfg = rustls::ServerConfig::builder_with_provider(crypto_provider())
                .with_safe_default_protocol_versions()
                .expect("versions")
                .with_no_client_auth()
                .with_single_cert(
                    vec![leaf.cert.clone()],
                    PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf.pkcs8.clone())),
                )
                .expect("single cert");
            let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
            tokio::spawn(async move {
                loop {
                    let Ok((tcp, _)) = listener.accept().await else {
                        break;
                    };
                    let acceptor = acceptor.clone();
                    tokio::spawn(async move {
                        let Ok(tls) = acceptor.accept(tcp).await else {
                            return;
                        };
                        let Ok(mut ws) = tokio_tungstenite::accept_async(tls).await else {
                            return;
                        };
                        while let Some(Ok(msg)) = ws.next().await {
                            match msg {
                                Message::Text(txt) => {
                                    let _ =
                                        ws.send(Message::Text(format!("tls:{txt}").into())).await;
                                }
                                Message::Close(frame) => {
                                    let _ = ws.send(Message::Close(frame)).await;
                                    let _ = ws.flush().await;
                                    break;
                                }
                                _ => {}
                            }
                        }
                    });
                }
            })
        }

        #[test]
        fn wss_trusted_ipv4_untrusted_default_and_expired_cert_handling() {
            let runtime = tokio::runtime::Runtime::new().expect("runtime");
            runtime.block_on(async {
                let root = make_cert(
                    "WS Root",
                    None,
                    1,
                    true,
                    &[],
                    "250101000000Z",
                    "350101000000Z",
                );
                let leaf = make_cert(
                    "127.0.0.1",
                    Some(&root),
                    2,
                    false,
                    &[IpAddr::V4(Ipv4Addr::LOCALHOST)],
                    "250101000000Z",
                    "350101000000Z",
                );
                let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
                let addr = listener.local_addr().expect("addr");
                let server = spawn_wss_echo(listener, &leaf);

                // 1. Trusted CA succeeds and echoes over TLS.
                let req = build_ws_request(&format!("wss://127.0.0.1:{}/ws", addr.port()), &[])
                    .expect("req");
                let (mut ws, _) =
                    connect_ws_stream(req, WebSocketConfig::default(), Some(client_tls(&root)))
                        .await
                        .expect("wss connect");
                ws.send(Message::Text("hello".into())).await.expect("send");
                let reply = ws.next().await.expect("msg").expect("ok");
                assert_eq!(reply, Message::Text("tls:hello".into()));
                let _ = ws.close(None).await;

                // 2. Default webpki-roots rejects untrusted test CA.
                let req = build_ws_request(&format!("wss://127.0.0.1:{}/ws", addr.port()), &[])
                    .expect("req");
                let untrusted = connect_ws_stream(req, WebSocketConfig::default(), None).await;
                assert!(
                    untrusted.is_err(),
                    "default webpki-roots must reject untrusted test CA"
                );
                server.abort();

                // 3. Expired certificate rejected even under trusted CA.
                let expired = make_cert(
                    "127.0.0.1",
                    Some(&root),
                    3,
                    false,
                    &[IpAddr::V4(Ipv4Addr::LOCALHOST)],
                    "200101000000Z",
                    "210101000000Z",
                );
                let exp_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
                let exp_addr = exp_listener.local_addr().expect("addr");
                let exp_server = spawn_wss_echo(exp_listener, &expired);
                let req =
                    build_ws_request(&format!("wss://127.0.0.1:{}/expired", exp_addr.port()), &[])
                        .expect("req");
                let expired_res =
                    connect_ws_stream(req, WebSocketConfig::default(), Some(client_tls(&root)))
                        .await;
                assert!(expired_res.is_err(), "expired certificate must be rejected");
                exp_server.abort();
            });
        }

        #[test]
        fn wss_ipv6_literal_connects_and_echoes_over_rustls() {
            let runtime = tokio::runtime::Runtime::new().expect("runtime");
            runtime.block_on(async {
                let Ok(listener) = TcpListener::bind("[::1]:0").await else {
                    return;
                };
                let addr = listener.local_addr().expect("addr");
                let root = make_cert(
                    "WS IPv6 Root",
                    None,
                    10,
                    true,
                    &[],
                    "250101000000Z",
                    "350101000000Z",
                );
                let leaf = make_cert(
                    "::1",
                    Some(&root),
                    11,
                    false,
                    &[IpAddr::V6(Ipv6Addr::LOCALHOST)],
                    "250101000000Z",
                    "350101000000Z",
                );
                let server = spawn_wss_echo(listener, &leaf);

                let req = build_ws_request(&format!("wss://[::1]:{}/ws", addr.port()), &[])
                    .expect("ipv6 req");
                let (mut ws, _) =
                    connect_ws_stream(req, WebSocketConfig::default(), Some(client_tls(&root)))
                        .await
                        .expect("wss ipv6 connect");
                ws.send(Message::Text("v6".into())).await.expect("send");
                let reply = ws.next().await.expect("msg").expect("ok");
                assert_eq!(reply, Message::Text("tls:v6".into()));
                let _ = ws.close(None).await;
                server.abort();
            });
        }
    }
}

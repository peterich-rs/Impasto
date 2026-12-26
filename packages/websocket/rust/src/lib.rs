//! Window-scoped WebSocket resources and their event streams.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use impasto::abi::PluginValue;
use impasto::{
    Bytes, CancelToken, DiagnosticsSink, FromPluginValue, ImpastoError, ImpastoType,
    IntoPluginValue, PluginContext, PluginInitError, PluginRegistrar, TsTypes, TypedSink,
};

#[cfg(target_os = "ios")]
#[expect(unsafe_code, reason = "Foundation WebSocket delegate callbacks")]
mod ios;
#[cfg(any(target_os = "ios", test))]
mod ios_channels;
mod socket;
mod trace;

use socket::{ConnectionLimiter, SocketSession, WebSocketSettings, WebSocketTransport};

#[derive(Clone, Debug, ImpastoError)]
#[impasto(scope = "websocket")]
pub enum SocketError {
    BadUrl(String),
    Handshake(String),
    TooManySockets(String),
    BufferFull(String),
    Connecting(String),
    Closed(String),
    InvalidClose(String),
    Timeout(String),
    MessageTooBig(String),
    Network(String),
}

impl std::fmt::Display for SocketError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadUrl(msg)
            | Self::Handshake(msg)
            | Self::TooManySockets(msg)
            | Self::BufferFull(msg)
            | Self::Connecting(msg)
            | Self::Closed(msg)
            | Self::InvalidClose(msg)
            | Self::Timeout(msg)
            | Self::MessageTooBig(msg)
            | Self::Network(msg) => out.write_str(msg),
        }
    }
}

impl std::error::Error for SocketError {}

#[derive(Debug)]
enum SocketData {
    Text(String),
    Bytes(Bytes),
}

impl FromPluginValue for SocketData {
    fn from_value(value: PluginValue) -> Result<Self, String> {
        match value {
            PluginValue::Str(text) => Ok(Self::Text(text)),
            value => Bytes::from_value(value).map(Self::Bytes),
        }
    }
}

impl IntoPluginValue for SocketData {
    fn into_value(self) -> Result<PluginValue, String> {
        match self {
            Self::Text(text) => text.into_value(),
            Self::Bytes(bytes) => bytes.into_value(),
        }
    }
}

impl ImpastoType for SocketData {
    fn typescript(_: &mut TsTypes) -> String {
        "string | Uint8Array | ArrayBuffer".into()
    }
}

#[derive(Debug, ImpastoType)]
#[impasto(tag = "type")]
enum NativeWebSocketEvent {
    Open {
        protocol: String,
    },
    Message {
        text: bool,
        data: SocketData,
    },
    Close {
        code: u16,
        reason: String,
        clean: bool,
    },
    Error {
        message: String,
        code: Option<String>,
    },
}

type Sessions = Arc<Mutex<HashMap<u64, Arc<SocketSession>>>>;

#[impasto::object]
struct NativeWebSocketHandle {
    session: Arc<SocketSession>,
    registry: Sessions,
}

impl Drop for NativeWebSocketHandle {
    fn drop(&mut self) {
        self.registry
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.session.id());
        self.session.shutdown();
    }
}

#[impasto::export]
impl NativeWebSocketHandle {
    pub fn id(&self) -> u64 {
        self.session.id()
    }
    pub fn ready_state(&self) -> u8 {
        self.session.ready_state()
    }
    pub fn buffered_amount(&self) -> u64 {
        u64::try_from(self.session.buffered_amount()).unwrap_or(u64::MAX)
    }
    pub fn protocol(&self) -> String {
        self.session.protocol()
    }
    pub fn send_text(&self, text: String) -> Result<u64, SocketError> {
        self.session
            .send_text(text)
            .map(|count| u64::try_from(count).unwrap_or(u64::MAX))
    }
    pub fn send_binary(&self, data: Bytes) -> Result<u64, SocketError> {
        self.session
            .send_binary(data.0)
            .map(|count| u64::try_from(count).unwrap_or(u64::MAX))
    }
    pub fn close_socket(
        &self,
        code: Option<u16>,
        reason: Option<String>,
    ) -> Result<(), SocketError> {
        self.session.close(code, reason.unwrap_or_default())
    }
}

#[impasto::module(name = "WebSocket", specifier = "@impasto/websocket/native", init = init, object = true)]
struct WebSocketPlugin {
    context: PluginContext,
    registry: Sessions,
    limiter: ConnectionLimiter,
    transport: Option<Arc<dyn WebSocketTransport>>,
    diagnostics: Option<Arc<dyn DiagnosticsSink>>,
    hosted: bool,
}

impl WebSocketPlugin {
    fn init(ctx: &PluginContext) -> Result<Self, PluginInitError> {
        #[cfg(not(target_os = "ios"))]
        let transport = None;
        #[cfg(target_os = "ios")]
        let transport = Some(Arc::new(ios::WebSocket) as Arc<dyn WebSocketTransport>);
        Ok(Self {
            context: ctx.clone(),
            registry: Arc::default(),
            limiter: ConnectionLimiter::default(),
            transport,
            diagnostics: ctx.diagnostics_sink(),
            hosted: ctx.is_hosted(),
        })
    }
}

#[derive(Clone, PartialEq, serde::Deserialize, ImpastoType)]
#[serde(rename_all = "camelCase")]
struct OnlineStatus {
    is_connected: bool,
}

#[impasto::export]
impl WebSocketPlugin {
    pub async fn watch_online(
        &self,
        mut sink: TypedSink<OnlineStatus>,
        cancel: CancelToken,
    ) -> Result<(), SocketError> {
        use futures_util::StreamExt as _;

        let stream = impasto_connectivity::watch_status(&self.context)
            .await
            .map_err(|error| SocketError::Network(error.message()))?;
        let mut stream = std::pin::pin!(stream);
        let mut last = None;
        while let Some(item) = impasto::runtime::until_cancelled(stream.next(), cancel.clone())
            .await
            .flatten()
        {
            let state = item.map_err(|error| SocketError::Network(error.message()))?;
            if last == Some(state.is_connected) {
                continue;
            }
            last = Some(state.is_connected);
            if sink
                .send(OnlineStatus {
                    is_connected: state.is_connected,
                })
                .await
                .is_err()
            {
                break;
            }
        }
        Ok(())
    }

    pub fn is_websocket_host_available(&self) -> bool {
        self.hosted
    }

    #[impasto::method(resource)]
    pub fn open(
        &self,
        url: String,
        protocols: Option<Vec<String>>,
        settings: Option<WebSocketSettings>,
    ) -> Result<NativeWebSocketHandle, SocketError> {
        let session = SocketSession::open(
            url,
            protocols.unwrap_or_default(),
            settings.unwrap_or_default(),
            &self.limiter,
            self.transport.clone(),
            self.diagnostics.clone(),
        )?;
        self.registry
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(session.id(), Arc::clone(&session));
        Ok(NativeWebSocketHandle {
            session,
            registry: Arc::clone(&self.registry),
        })
    }

    pub async fn events(
        &self,
        id: u64,
        sink: TypedSink<NativeWebSocketEvent>,
        cancel: CancelToken,
    ) -> Result<(), SocketError> {
        let session = self
            .registry
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&id)
            .cloned()
            .ok_or_else(|| SocketError::Closed("unknown or closed WebSocket handle".into()))?;
        session.start_stream(sink, cancel).await
    }
}

/// Registers the native WebSocket API for the current application.
pub fn register(registrar: &mut PluginRegistrar) {
    registrar.add(WebSocketPlugin::plugin());
}

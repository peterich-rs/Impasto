//! HTTP transport requests, responses and typed stream delivery.

use crate::{HttpError as PublicError, NativeHttpEvent};
use impasto::abi::StreamSendError;
use impasto::network::{HopLog, RequestTrace};
use impasto::{Bytes as JsBytes, CancelToken, ImpastoType, TypedSendError, TypedSink};

mod openwire_transport;
mod pinning;
#[cfg(test)]
mod test_pki;
pub(crate) use openwire_transport::OpenWireClient;

pub const HTTP_BODY_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ImpastoType)]
pub enum RedirectMode {
    #[default]
    Follow,
    Error,
    Manual,
}

#[derive(Clone)]
pub struct HttpRequest {
    pub hops: Option<HopLog>,
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub cancel: CancelToken,
    pub timeout_ms: Option<u64>,
    pub redirect: RedirectMode,
    pub max_body_bytes: Option<usize>,
    pub extra: RequestExtras,
}

#[derive(Clone, Default)]
pub struct RequestExtras {
    pub upload: Option<std::path::PathBuf>,
    pub upload_lease: Option<std::sync::Arc<impasto_file_system::FilePathLease>>,
    pub progress: bool,
    pub upload_reporter: Option<std::sync::Arc<dyn Fn(u64, u64) + Send + Sync>>,
    pub cookies: Option<std::sync::Arc<crate::options::CookieJar>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub url: String,
    pub redirected: bool,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpFailure {
    Network,
    Timeout,
    Canceled,
    TooLarge,
    BadUrl,
    TlsPinMismatch,
    Io,
}

impl HttpFailure {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Timeout => "timeout",
            Self::Canceled => "canceled",
            Self::TooLarge => "too-large",
            Self::BadUrl => "bad-url",
            Self::TlsPinMismatch => "tls-pin-mismatch",
            Self::Io => "io",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpError {
    pub kind: HttpFailure,
    pub message: String,
}

impl HttpError {
    pub fn new(kind: HttpFailure, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum HttpPiece<'a> {
    Head {
        status: u16,
        url: &'a str,
        redirected: bool,
        headers: &'a [(String, String)],
    },
    Chunk(&'a [u8]),
}

pub(crate) struct ResponseSink {
    stream: TypedSink<NativeHttpEvent>,
    trace: Option<RequestTrace>,
}

impl ResponseSink {
    pub(crate) fn new(stream: TypedSink<NativeHttpEvent>, trace: Option<RequestTrace>) -> Self {
        Self { stream, trace }
    }

    pub(crate) fn head(
        status: u16,
        url: &str,
        redirected: bool,
        headers: &[(String, String)],
    ) -> NativeHttpEvent {
        NativeHttpEvent::Head {
            status,
            url: url.to_owned(),
            redirected,
            headers: headers.to_vec(),
        }
    }

    fn max_chunk_bytes(&self) -> usize {
        self.stream
            .max_piece_bytes()
            .saturating_sub(128)
            .clamp(1, 64 * 1024)
    }

    fn map_send_error(err: TypedSendError) -> HttpError {
        match err {
            TypedSendError::Transport(StreamSendError::Closed) => {
                HttpError::new(HttpFailure::Canceled, "AbortError")
            }
            TypedSendError::Transport(StreamSendError::TooLarge) => {
                HttpError::new(HttpFailure::TooLarge, "response piece exceeds frame limit")
            }
            TypedSendError::Transport(StreamSendError::Backpressure) => HttpError::new(
                HttpFailure::Timeout,
                "response stream backpressure timed out",
            ),
            TypedSendError::Encode(message) => HttpError::new(HttpFailure::Network, message),
        }
    }

    async fn send_head_async(
        &mut self,
        status: u16,
        url: &str,
        redirected: bool,
        headers: &[(String, String)],
    ) -> Result<(), HttpError> {
        if let Some(trace) = &mut self.trace {
            trace.head(status, url, redirected, headers);
        }
        self.stream
            .send(Self::head(status, url, redirected, headers))
            .await
            .map_err(Self::map_send_error)?;
        Ok(())
    }

    async fn send_chunk_async(&mut self, bytes: &[u8]) -> Result<(), HttpError> {
        for bytes in bytes.chunks(self.max_chunk_bytes()) {
            self.stream
                .send(NativeHttpEvent::Chunk {
                    data: JsBytes(bytes.to_vec()),
                })
                .await
                .map_err(Self::map_send_error)?;
            if let Some(trace) = &mut self.trace {
                trace.chunk(bytes);
            }
        }
        Ok(())
    }

    fn complete(mut self, result: Result<(), HttpError>) -> Result<(), PublicError> {
        if let Some(trace) = self.trace.take() {
            trace.finish(
                result.as_ref().err().map(|error| error.message.as_str()),
                result
                    .as_ref()
                    .is_err_and(|error| error.kind == HttpFailure::Canceled),
            );
        }
        result.map_err(PublicError::from)
    }
}

//! Shared network observations submitted through an application diagnostics sink.

#[cfg(feature = "network-observation")]
mod openwire;
#[cfg(feature = "network-observation")]
pub use openwire::{OpenWireHop, OpenWireObserver};

#[cfg(feature = "network-tls")]
mod tls;
#[cfg(feature = "network-openwire-tls")]
pub use tls::{OpenWireDnsResolver, OpenWireTlsConnector};
#[cfg(feature = "network-tls")]
pub use tls::{
    TlsInitError, client_config_with_alpn, crypto_provider, default_webpki_verifier,
    root_cert_store, strip_ipv6_brackets, websocket_client_config,
};

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::Serialize;

use crate::abi::PluginValue;
use crate::plugin::value::decode_field;
use crate::plugin::{
    Bytes, DiagnosticsSink, FromPluginValue, ImpastoType, IntoPluginValue, TsTypes,
};

macro_rules! impl_plugin_struct {
    ($ty:ident { $($field:ident : $fty:ty => $js:literal),* $(,)? }) => {
        impl IntoPluginValue for $ty {
            fn into_value(self) -> Result<PluginValue, String> {
                Ok(PluginValue::Map(vec![
                    $(($js.to_owned(), IntoPluginValue::into_value(self.$field)?)),*
                ]))
            }
        }

        impl FromPluginValue for $ty {
            fn from_value(value: PluginValue) -> Result<Self, String> {
                let PluginValue::Map(entries) = value else {
                    return Err(format!("expected object for {}", stringify!($ty)));
                };
                let mut fields: std::collections::BTreeMap<String, PluginValue> =
                    entries.into_iter().collect();
                Ok(Self {
                    $($field: decode_field::<$fty>(&mut fields, $js)?),*
                })
            }
        }

        impl ImpastoType for $ty {
            fn typescript(types: &mut TsTypes) -> String {
                types.define::<Self>(stringify!($ty), |types| {
                    let fields = [
                        $(format!("{}: {}", $js, <$fty as ImpastoType>::typescript(types))),*
                    ];
                    format!("export interface {} {{ {} }}", stringify!($ty), fields.join("; "))
                });
                stringify!($ty).to_owned()
            }
        }
    };
}

/// Largest captured request or response. Previews remain available for larger bodies.
pub const BODY_LIMIT: usize = 1024 * 1024;
const PREVIEW_LIMIT: usize = 512;

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Allocates a process-local identity shared across native producers.
pub fn next_token() -> u64 {
    NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
}

/// Nine phases in milliseconds. Optional values represent unobserved phases.
#[derive(Clone, Debug, Default, Serialize)]
pub struct NetworkTiming {
    pub queue_ms: Option<f64>,
    pub proxy_ms: Option<f64>,
    pub dns_ms: Option<f64>,
    pub tcp_ms: Option<f64>,
    pub tls_ms: Option<f64>,
    pub request_sent_ms: Option<f64>,
    pub waiting_ttfb_ms: Option<f64>,
    pub download_ms: Option<f64>,
    pub total_ms: f64,
}

impl_plugin_struct!(NetworkTiming {
    queue_ms: Option<f64> => "queueMs",
    proxy_ms: Option<f64> => "proxyMs",
    dns_ms: Option<f64> => "dnsMs",
    tcp_ms: Option<f64> => "tcpMs",
    tls_ms: Option<f64> => "tlsMs",
    request_sent_ms: Option<f64> => "requestSentMs",
    waiting_ttfb_ms: Option<f64> => "waitingTtfbMs",
    download_ms: Option<f64> => "downloadMs",
    total_ms: f64 => "totalMs",
});

/// Connection information reported by the transport.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ConnectionMeta {
    pub reused: bool,
    pub protocol: Option<String>,
    pub remote_addr: Option<String>,
    pub resolved_ips: Vec<String>,
    pub tls_version: Option<String>,
    pub tls_cipher: Option<String>,
    pub alpn: Option<String>,
}

impl_plugin_struct!(ConnectionMeta {
    reused: bool => "reused",
    protocol: Option<String> => "protocol",
    remote_addr: Option<String> => "remoteAddr",
    resolved_ips: Vec<String> => "resolvedIps",
    tls_version: Option<String> => "tlsVersion",
    tls_cipher: Option<String> => "tlsCipher",
    alpn: Option<String> => "alpn",
});

/// One completed HTTP transaction in a redirect chain.
#[derive(Clone, Debug, Serialize)]
pub struct RedirectHop {
    pub index: u32,
    pub method: String,
    pub url: String,
    pub status: u16,
    pub location: Option<String>,
    pub timing: NetworkTiming,
    pub connection: ConnectionMeta,
}

impl_plugin_struct!(RedirectHop {
    index: u32 => "index",
    method: String => "method",
    url: String => "url",
    status: u16 => "status",
    location: Option<String> => "location",
    timing: NetworkTiming => "timing",
    connection: ConnectionMeta => "connection",
});

/// Per-request transport state shared with delegate callbacks and redirect calls.
#[derive(Clone, Debug, Default)]
pub struct HopLog(Arc<Mutex<Vec<RedirectHop>>>);

impl HopLog {
    /// Appends one transaction in request order.
    pub fn add(&self, mut hop: RedirectHop) {
        let mut hops = self.0.lock().unwrap_or_else(|error| error.into_inner());
        hop.index = u32::try_from(hops.len()).unwrap_or(u32::MAX);
        hops.push(hop);
    }

    fn take(&self) -> Vec<RedirectHop> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(|error| error.into_inner()))
    }
}

/// Typed envelope shared by the SDK producers and the host's diagnostics sink.
#[doc(hidden)]
#[derive(Clone, Default)]
pub struct NetworkEvent {
    pub token: String,
    pub initiator: Option<String>,
    pub method: Option<String>,
    pub url: Option<String>,
    pub final_url: Option<String>,
    pub redirected: Option<bool>,
    pub request_headers: Option<Vec<(String, String)>>,
    pub request_body: Option<Bytes>,
    pub request_body_full: Option<Bytes>,
    pub request_body_truncated: Option<bool>,
    pub status: Option<u16>,
    pub response_headers: Option<Vec<(String, String)>>,
    pub response_bytes: Option<u64>,
    pub response_preview: Option<Bytes>,
    pub response_body_full: Option<Bytes>,
    pub response_body_truncated: Option<bool>,
    pub error: Option<String>,
    pub canceled: Option<bool>,
    pub elapsed_ms: Option<f64>,
    pub head_elapsed_ms: Option<f64>,
    pub timing: Option<NetworkTiming>,
    pub connection: Option<ConnectionMeta>,
    pub redirects: Option<Vec<RedirectHop>>,
}

impl_plugin_struct!(NetworkEvent {
    token: String => "token",
    initiator: Option<String> => "initiator",
    method: Option<String> => "method",
    url: Option<String> => "url",
    final_url: Option<String> => "finalUrl",
    redirected: Option<bool> => "redirected",
    request_headers: Option<Vec<(String, String)>> => "requestHeaders",
    request_body: Option<Bytes> => "requestBody",
    request_body_full: Option<Bytes> => "requestBodyFull",
    request_body_truncated: Option<bool> => "requestBodyTruncated",
    status: Option<u16> => "status",
    response_headers: Option<Vec<(String, String)>> => "responseHeaders",
    response_bytes: Option<u64> => "responseBytes",
    response_preview: Option<Bytes> => "responsePreview",
    response_body_full: Option<Bytes> => "responseBodyFull",
    response_body_truncated: Option<bool> => "responseBodyTruncated",
    error: Option<String> => "error",
    canceled: Option<bool> => "canceled",
    elapsed_ms: Option<f64> => "elapsedMs",
    head_elapsed_ms: Option<f64> => "headElapsedMs",
    timing: Option<NetworkTiming> => "timing",
    connection: Option<ConnectionMeta> => "connection",
    redirects: Option<Vec<RedirectHop>> => "redirects",
});

impl NetworkEvent {
    pub fn emit(self, sink: &dyn DiagnosticsSink, source: &str, event: &str) {
        if let Ok(payload) = self.into_value() {
            sink.record(source, event, payload);
        }
    }
}

/// A borrowed request descriptor. The observation owns its bounded previews.
pub struct RequestInfo<'a> {
    pub initiator: &'static str,
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(String, String)],
    pub body: &'a [u8],
}

/// Emits each stage once, including cancellation when the owner drops a transfer.
pub struct RequestTrace {
    sink: Arc<dyn DiagnosticsSink>,
    active: bool,
    raw_headers: bool,
    start: Instant,
    token: String,
    hops: HopLog,
    body: Option<Vec<u8>>,
    preview: Vec<u8>,
    response_bytes: usize,
    finished: bool,
}

impl RequestTrace {
    /// Publishes a new pending network row.
    pub fn new(sink: Arc<dyn DiagnosticsSink>, request: RequestInfo<'_>) -> Self {
        let active = sink.is_network_capture_active();
        if !active {
            return Self {
                sink,
                active: false,
                raw_headers: false,
                start: Instant::now(),
                token: String::new(),
                hops: HopLog::default(),
                body: None,
                preview: Vec::new(),
                response_bytes: 0,
                finished: true,
            };
        }
        let raw_headers = sink.capture_raw_headers();
        let start = Instant::now();
        let token = next_token().to_string();
        let capture = request.initiator != "image";
        let bytes = request.body;
        NetworkEvent {
            token: token.clone(),
            initiator: Some(request.initiator.to_owned()),
            method: Some(request.method.to_owned()),
            url: Some(request.url.to_owned()),
            request_headers: Some(redact_headers_with_policy(request.headers, raw_headers)),
            request_body: (!bytes.is_empty())
                .then(|| Bytes(bytes[..bytes.len().min(PREVIEW_LIMIT)].to_vec())),
            request_body_full: (capture && !bytes.is_empty())
                .then(|| Bytes(bytes[..bytes.len().min(BODY_LIMIT)].to_vec())),
            request_body_truncated: Some(bytes.len() > BODY_LIMIT),
            ..Default::default()
        }
        .emit(sink.as_ref(), "http", "network.start");
        Self {
            sink,
            active: true,
            raw_headers,
            start,
            token,
            hops: HopLog::default(),
            body: capture.then(Vec::new),
            preview: Vec::new(),
            response_bytes: 0,
            finished: false,
        }
    }

    /// Provides the transport's request-local hop collector.
    pub fn hops(&self) -> HopLog {
        self.hops.clone()
    }

    /// Updates the row when the final response begins streaming.
    pub fn head(&mut self, status: u16, url: &str, redirected: bool, headers: &[(String, String)]) {
        if !self.active {
            return;
        }
        NetworkEvent {
            token: self.token.clone(),
            status: Some(status),
            final_url: Some(url.to_owned()),
            redirected: Some(redirected),
            response_headers: Some(redact_headers_with_policy(headers, self.raw_headers)),
            head_elapsed_ms: Some(self.elapsed_ms()),
            ..Default::default()
        }
        .emit(self.sink.as_ref(), "http", "network.head");
    }

    /// Records bounded samples as data is received.
    pub fn chunk(&mut self, bytes: &[u8]) {
        self.response_bytes = self.response_bytes.saturating_add(bytes.len());
        if !self.active {
            return;
        }
        let count = bytes
            .len()
            .min(PREVIEW_LIMIT.saturating_sub(self.preview.len()));
        self.preview.extend_from_slice(&bytes[..count]);
        if let Some(body) = &mut self.body {
            let count = bytes.len().min(BODY_LIMIT.saturating_sub(body.len()));
            body.extend_from_slice(&bytes[..count]);
        }
    }

    /// Completes the observation with the transfer's terminal result.
    pub fn finish(mut self, error: Option<&str>, canceled: bool) {
        if self.active {
            self.emit_finish(error, canceled);
        }
    }

    fn elapsed_ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    fn emit_finish(&mut self, error: Option<&str>, canceled: bool) {
        self.finished = true;
        let redirects = self.hops.take();
        let (mut timing, connection) = redirects.last().map_or_else(
            || (NetworkTiming::default(), None),
            |hop| (hop.timing.clone(), Some(hop.connection.clone())),
        );
        let elapsed = self.elapsed_ms();
        timing.total_ms = elapsed;
        NetworkEvent {
            token: self.token.clone(),
            error: error.map(str::to_owned),
            canceled: Some(canceled),
            elapsed_ms: Some(elapsed),
            timing: Some(timing),
            connection,
            redirects: Some(redirects),
            response_bytes: u64::try_from(self.response_bytes).ok(),
            response_preview: Some(Bytes(std::mem::take(&mut self.preview))),
            response_body_full: self.body.take().filter(|body| !body.is_empty()).map(Bytes),
            response_body_truncated: Some(self.response_bytes > BODY_LIMIT),
            ..Default::default()
        }
        .emit(self.sink.as_ref(), "http", "network.finish");
    }
}

impl Drop for RequestTrace {
    fn drop(&mut self) {
        if !self.finished {
            self.emit_finish(Some("transfer canceled"), true);
        }
    }
}

/// Copies headers with credentials masked.
pub fn redact_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    redact_headers_with_policy(headers, false)
}

/// Copies headers with credentials masked unless a debug build explicitly opts in.
///
/// Release builds always redact sensitive headers regardless of `allow_raw_in_debug`.
pub fn redact_headers_with_policy(
    headers: &[(String, String)],
    allow_raw_in_debug: bool,
) -> Vec<(String, String)> {
    redact_headers_for_build(headers, allow_raw_in_debug, cfg!(debug_assertions))
}

fn redact_headers_for_build(
    headers: &[(String, String)],
    allow_raw_in_debug: bool,
    is_debug_build: bool,
) -> Vec<(String, String)> {
    let raw = is_debug_build && allow_raw_in_debug;
    headers
        .iter()
        .map(|(name, value)| {
            let sensitive = [
                "authorization",
                "proxy-authorization",
                "cookie",
                "set-cookie",
            ]
            .iter()
            .any(|key| name.eq_ignore_ascii_case(key));
            (
                name.clone(),
                if !raw && sensitive {
                    "***".to_owned()
                } else {
                    value.clone()
                },
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::{
        DiagnosticsSink, RequestInfo, RequestTrace, redact_headers, redact_headers_for_build,
    };
    use crate::abi::PluginValue;

    struct RecordingSink {
        raw_headers: bool,
        events: Mutex<Vec<(String, PluginValue)>>,
    }

    impl RecordingSink {
        fn new(raw_headers: bool) -> Arc<Self> {
            Arc::new(Self {
                raw_headers,
                events: Mutex::new(Vec::new()),
            })
        }

        fn headers_for(&self, event_name: &str, field: &str) -> Vec<(String, String)> {
            let events = self.events.lock().unwrap_or_else(|e| e.into_inner());
            let payload = events
                .iter()
                .find_map(|(name, value)| (name == event_name).then_some(value))
                .expect("expected recorded network event");
            let PluginValue::Map(map) = payload else {
                panic!("expected map payload");
            };
            let PluginValue::List(items) = map
                .iter()
                .find_map(|(k, v)| (k == field).then_some(v))
                .expect("expected headers field")
            else {
                panic!("expected header list");
            };
            items
                .iter()
                .map(|pair| {
                    let PluginValue::List(kv) = pair else {
                        panic!("expected header pair");
                    };
                    let (PluginValue::Str(k), PluginValue::Str(v)) = (&kv[0], &kv[1]) else {
                        panic!("expected string header pair");
                    };
                    (k.clone(), v.clone())
                })
                .collect()
        }
    }

    impl DiagnosticsSink for RecordingSink {
        fn record(&self, _source: &str, event: &str, payload: PluginValue) {
            self.events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((event.to_owned(), payload));
        }

        fn capture_raw_headers(&self) -> bool {
            self.raw_headers
        }
    }

    #[test]
    fn redacts_mixed_case_credentials_by_default_and_always_in_release() {
        let headers = vec![
            ("AUTHORIZATION".to_owned(), "Bearer secret".to_owned()),
            ("Proxy-Authorization".to_owned(), "Basic abc".to_owned()),
            ("cOoKiE".to_owned(), "sid=123".to_owned()),
            ("Set-Cookie".to_owned(), "sid=456".to_owned()),
            ("X-Trace-Id".to_owned(), "ok".to_owned()),
        ];

        let default_redacted = redact_headers(&headers);
        assert_eq!(default_redacted[0].1, "***");
        assert_eq!(default_redacted[1].1, "***");
        assert_eq!(default_redacted[2].1, "***");
        assert_eq!(default_redacted[3].1, "***");
        assert_eq!(default_redacted[4].1, "ok");

        let debug_raw = redact_headers_for_build(&headers, true, true);
        assert_eq!(debug_raw, headers);

        let release_forced = redact_headers_for_build(&headers, true, false);
        assert_eq!(release_forced, default_redacted);
    }

    #[test]
    fn request_trace_applies_sink_redaction_to_request_and_response_headers() {
        let req_headers = vec![
            ("Authorization".to_owned(), "Bearer req".to_owned()),
            ("Accept".to_owned(), "application/json".to_owned()),
        ];
        let resp_headers = vec![
            ("SET-COOKIE".to_owned(), "session=xyz".to_owned()),
            ("Content-Type".to_owned(), "image/png".to_owned()),
        ];

        for initiator in ["http", "image"] {
            let redacted_sink = RecordingSink::new(false);
            let mut trace = RequestTrace::new(
                Arc::clone(&redacted_sink) as Arc<dyn DiagnosticsSink>,
                RequestInfo {
                    initiator,
                    method: "GET",
                    url: "https://example.test/resource",
                    headers: &req_headers,
                    body: &[],
                },
            );
            trace.head(200, "https://example.test/resource", false, &resp_headers);
            trace.finish(None, false);
            assert_eq!(
                redacted_sink.headers_for("network.start", "requestHeaders"),
                vec![
                    ("Authorization".to_owned(), "***".to_owned()),
                    ("Accept".to_owned(), "application/json".to_owned()),
                ]
            );
            assert_eq!(
                redacted_sink.headers_for("network.head", "responseHeaders"),
                vec![
                    ("SET-COOKIE".to_owned(), "***".to_owned()),
                    ("Content-Type".to_owned(), "image/png".to_owned()),
                ]
            );

            let raw_sink = RecordingSink::new(true);
            let mut raw_trace = RequestTrace::new(
                Arc::clone(&raw_sink) as Arc<dyn DiagnosticsSink>,
                RequestInfo {
                    initiator,
                    method: "GET",
                    url: "https://example.test/resource",
                    headers: &req_headers,
                    body: &[],
                },
            );
            raw_trace.head(200, "https://example.test/resource", false, &resp_headers);
            raw_trace.finish(None, false);
            let expected_req = if cfg!(debug_assertions) {
                "Bearer req"
            } else {
                "***"
            };
            let expected_resp = if cfg!(debug_assertions) {
                "session=xyz"
            } else {
                "***"
            };
            assert_eq!(
                raw_sink.headers_for("network.start", "requestHeaders")[0].1,
                expected_req
            );
            assert_eq!(
                raw_sink.headers_for("network.head", "responseHeaders")[0].1,
                expected_resp
            );
        }
    }
}

//! OpenWire transport, redirects and HTTP framing.

use crate::options::{Pins, ProxyOptions, error};
use futures_util::StreamExt as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::future::{Either, select};
use http::{HeaderName, HeaderValue, Method, Request, Response, StatusCode, Uri};
use http_body_util::BodyExt as _;
use openwire::{Client, RequestBody, ResponseBody, WireError, WireErrorKind};

use impasto::CancelToken;
use impasto::network::{
    OpenWireDnsResolver, OpenWireHop, OpenWireObserver, OpenWireTlsConnector, strip_ipv6_brackets,
};

use super::{
    HTTP_BODY_LIMIT, HttpError, HttpFailure, HttpPiece, HttpRequest, HttpResponse, PublicError,
    RedirectMode, ResponseSink,
};

const MAX_REDIRECTS: usize = 20;
type ResponseHead = (Response<ResponseBody>, String, bool, Option<OpenWireHop>);

pub(crate) struct OpenWireHead {
    pub(crate) status: u16,
    pub(crate) url: String,
    pub(crate) redirected: bool,
    pub(crate) headers: Vec<(String, String)>,
}

pub(crate) struct OpenWireStream {
    pub(crate) head: OpenWireHead,
    body: ResponseBody,
    cancel: CancelToken,
    deadline: Option<Instant>,
    limit: usize,
    received: usize,
}

impl OpenWireStream {
    pub(crate) async fn next_chunk(&mut self) -> Result<Option<Bytes>, HttpError> {
        loop {
            if self.cancel.is_cancelled() {
                return Err(HttpError::new(HttpFailure::Canceled, "AbortError"));
            }
            let next_frame = race_with_cancel_and_deadline(
                &self.cancel,
                self.deadline,
                || {},
                self.body.frame(),
            )
            .await?;
            let Some(frame_result) = next_frame else {
                return Ok(None);
            };
            let frame = frame_result.map_err(map_wire_error)?;
            let Some(data) = frame.into_data().ok() else {
                continue;
            };
            self.received = self.received.saturating_add(data.len());
            if self.received > self.limit {
                return Err(HttpError::new(
                    HttpFailure::TooLarge,
                    "response body exceeds limit",
                ));
            }
            return Ok(Some(data));
        }
    }
}

pub(crate) struct OpenWireClient {
    client: Client,
    pins: Option<Arc<Pins>>,
}

impl OpenWireClient {
    pub fn new() -> Result<Self, String> {
        Self::with_config(None, None).map_err(|error| error.message)
    }

    pub(crate) fn with_config(
        proxy: Option<&ProxyOptions>,
        pins: Option<Arc<Pins>>,
    ) -> Result<Self, crate::HttpError> {
        let tls = match &pins {
            Some(pins) => super::pinning::connector(Arc::clone(pins))?,
            None => OpenWireTlsConnector::default_http()
                .map_err(|_| error("network", "TLS configuration is unavailable"))?,
        };
        Self::with_tls_and_dns(proxy, pins, tls, OpenWireDnsResolver::system())
    }

    pub(crate) fn with_tls_and_dns<D: openwire::DnsResolver>(
        proxy: Option<&ProxyOptions>,
        pins: Option<Arc<Pins>>,
        tls: OpenWireTlsConnector,
        dns: D,
    ) -> Result<Self, crate::HttpError> {
        let mut builder = Client::builder()
            .follow_redirects(false)
            .dns_resolver(dns)
            .tls_connector(tls);
        if let Some(proxy) = proxy {
            use openwire::Proxy;
            let target = Proxy::all(&proxy.url)
                .map_err(|_| error("bad-url", "Unsupported HTTP proxy URL"))?;
            let bypass = proxy.bypass.clone().unwrap_or_default();
            let exclusions = bypass
                .into_iter()
                .map(|rule| {
                    if rule.contains('/') {
                        let cidr = rule
                            .parse::<ipnet::IpNet>()
                            .map_err(|_| error("bad-url", "Invalid proxy CIDR bypass"))?;
                        Ok(Bypass::Network(cidr))
                    } else {
                        Ok(Bypass::Domain(
                            rule.trim_start_matches('.').to_ascii_lowercase(),
                        ))
                    }
                })
                .collect::<Result<_, crate::HttpError>>()?;
            builder = builder.proxy_selector(ExplicitProxy { target, exclusions });
        }
        let client = builder
            .event_listener_factory(OpenWireObserver)
            .build()
            .map_err(|_| error("network", "HTTP transport is unavailable"))?;
        Ok(Self { client, pins })
    }

    async fn open_head(&self, request: &HttpRequest) -> Result<ResponseHead, HttpError> {
        if request.cancel.is_cancelled() {
            return Err(HttpError::new(HttpFailure::Canceled, "AbortError"));
        }

        let mut current_uri = validate_http_uri(&request.url)?;
        let mut method = Method::from_bytes(request.method.as_bytes())
            .map_err(|_| HttpError::new(HttpFailure::BadUrl, "invalid HTTP method"))?;
        let mut headers = filter_initial_headers(&request.headers);
        let mut body = if method == Method::GET || method == Method::HEAD {
            Vec::new()
        } else {
            request.body.clone()
        };

        let deadline = request
            .timeout_ms
            .map(|ms| Instant::now() + Duration::from_millis(ms));
        let mut redirects = 0usize;
        let mut upload = request.extra.upload.as_ref();

        loop {
            let target = current_uri.to_string();
            if current_uri.scheme_str() == Some("http")
                && self.pins.as_ref().is_some_and(|pins| {
                    current_uri
                        .host()
                        .is_some_and(|host| pins.required(strip_ipv6_brackets(host)))
                })
            {
                return Err(HttpError::new(
                    HttpFailure::TlsPinMismatch,
                    "Pinned host requires HTTPS",
                ));
            }
            let mut hop_headers = headers.clone();
            if let Some(jar) = &request.extra.cookies
                && !hop_headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("cookie"))
                && let Some(value) = jar.value(&target)
            {
                hop_headers.push(("cookie".into(), value));
            }
            let upload_body = if let Some(path) = upload {
                let file = tokio::fs::File::open(path)
                    .await
                    .map_err(|_| HttpError::new(HttpFailure::Io, "Upload file is unavailable"))?;
                let total = file
                    .metadata()
                    .await
                    .map_err(|_| HttpError::new(HttpFailure::Io, "Upload file is unavailable"))?
                    .len();
                let report = request.extra.upload_reporter.clone();
                let mut loaded = 0u64;
                let mut previous = 0u64;
                let mut prior = Instant::now();
                let stream = tokio_util::io::ReaderStream::with_capacity(file, 64 * 1024).map(
                    move |piece| {
                        let bytes = piece.map_err(|failure| {
                            WireError::body("Upload file read failed", failure)
                        })?;
                        loaded += bytes.len() as u64;
                        if let Some(report) = &report
                            && (loaded >= total
                                || loaded.saturating_sub(previous) >= 64 * 1024
                                || prior.elapsed() >= Duration::from_millis(50))
                        {
                            report(loaded, total);
                            prior = Instant::now();
                            previous = loaded;
                        }
                        Ok(http_body::Frame::data(bytes))
                    },
                );
                hop_headers.retain(|(name, _)| !name.eq_ignore_ascii_case("content-length"));
                hop_headers.push(("content-length".into(), total.to_string()));
                Some(RequestBody::from_body(http_body_util::StreamBody::new(
                    stream,
                )))
            } else {
                None
            };
            let mut wire_request =
                build_hop_request(&method, &current_uri, &hop_headers, &body, upload_body)?;
            let remaining = remaining_until(deadline)?;
            let hop = request
                .hops
                .clone()
                .map(|log| OpenWireHop::install(&mut wire_request, log));

            let mut call = self.client.new_call(wire_request).follow_redirects(false);
            if let Some(timeout) = remaining {
                call = call.call_timeout(timeout);
            }
            let call_handle = call.handle();

            let response = race_with_cancel_and_deadline(
                &request.cancel,
                deadline,
                || call_handle.cancel(),
                call.execute(),
            )
            .await?
            .map_err(map_wire_error)?;

            if let Some(jar) = &request.extra.cookies {
                jar.update(&target, &collect_headers(response.headers()));
            }
            let status = response.status();
            if let Some(hop) = &hop {
                hop.response(status.as_u16(), header_location(response.headers()));
            }
            if is_redirect_status(status)
                && let Some(location) = header_location(response.headers())
            {
                match request.redirect {
                    RedirectMode::Manual => {
                        let final_url = current_uri.to_string();
                        return Ok((response, final_url, redirects > 0, hop));
                    }
                    RedirectMode::Error => {
                        return Err(HttpError::new(
                            HttpFailure::Network,
                            "redirect disallowed by redirect mode",
                        ));
                    }
                    RedirectMode::Follow => {
                        redirects += 1;
                        if redirects > MAX_REDIRECTS {
                            return Err(HttpError::new(HttpFailure::Network, "too many redirects"));
                        }
                        let next_uri = resolve_redirect_uri(&current_uri, &location)?;
                        validate_redirect_target(&current_uri, &next_uri)?;
                        if !same_origin(&current_uri, &next_uri) {
                            strip_cross_origin_headers(&mut headers);
                        }
                        apply_redirect_method(&status, &mut method, &mut headers, &mut body);
                        if method == Method::GET || method == Method::HEAD {
                            upload = None;
                        }
                        current_uri = next_uri;
                        continue;
                    }
                }
            }

            let final_url = current_uri.to_string();
            return Ok((response, final_url, redirects > 0, hop));
        }
    }

    pub(crate) async fn execute_to_sink(
        &self,
        request: HttpRequest,
        mut sink: ResponseSink,
    ) -> Result<(), PublicError> {
        let outcome = self.stream_async(&request, &mut sink).await;
        sink.complete(outcome)
    }

    async fn stream_async(
        &self,
        request: &HttpRequest,
        sink: &mut ResponseSink,
    ) -> Result<(), HttpError> {
        let deadline = request
            .timeout_ms
            .map(|ms| Instant::now() + Duration::from_millis(ms));
        let limit = request.max_body_bytes.unwrap_or(HTTP_BODY_LIMIT);
        let (response, final_url, redirected, _hop) = self.open_head(request).await?;
        let headers = collect_headers(response.headers());
        sink.send_head_async(response.status().as_u16(), &final_url, redirected, &headers)
            .await?;
        let mut body = response.into_body();
        let mut received: usize = 0;
        while let Some(frame) =
            race_with_cancel_and_deadline(&request.cancel, deadline, || {}, body.frame()).await?
        {
            let frame = frame.map_err(map_wire_error)?;
            if let Some(data) = frame.data_ref() {
                received = received.saturating_add(data.len());
                if received > limit {
                    return Err(HttpError::new(
                        HttpFailure::TooLarge,
                        "response body exceeds limit",
                    ));
                }
                sink.send_chunk_async(data).await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn open_stream(
        &self,
        request: &HttpRequest,
    ) -> Result<OpenWireStream, HttpError> {
        let deadline = request
            .timeout_ms
            .map(|ms| Instant::now() + Duration::from_millis(ms));
        let limit = request.max_body_bytes.unwrap_or(HTTP_BODY_LIMIT);
        let (response, final_url, redirected, _hop) = self.open_head(request).await?;
        let status = response.status().as_u16();
        let headers = collect_headers(response.headers());
        Ok(OpenWireStream {
            head: OpenWireHead {
                status,
                url: final_url,
                redirected,
                headers,
            },
            body: response.into_body(),
            cancel: request.cancel.clone(),
            deadline,
            limit,
            received: 0,
        })
    }

    pub(crate) async fn perform_async(
        &self,
        request: &HttpRequest,
        trace: &mut Option<impasto::network::RequestTrace>,
    ) -> Result<HttpResponse, HttpError> {
        let mut stream = self.open_stream(request).await?;
        crate::trace::piece(
            trace,
            &HttpPiece::Head {
                status: stream.head.status,
                url: &stream.head.url,
                redirected: stream.head.redirected,
                headers: &stream.head.headers,
            },
        );
        let mut body = Vec::new();
        while let Some(chunk) = stream.next_chunk().await? {
            crate::trace::piece(trace, &HttpPiece::Chunk(&chunk));
            body.extend_from_slice(&chunk);
        }
        Ok(HttpResponse {
            status: stream.head.status,
            url: stream.head.url,
            redirected: stream.head.redirected,
            headers: stream.head.headers,
            body,
        })
    }
}

async fn race_with_cancel_and_deadline<F, T, C>(
    cancel: &CancelToken,
    deadline: Option<Instant>,
    on_abort: C,
    future: F,
) -> Result<T, HttpError>
where
    F: Future<Output = T>,
    C: FnOnce(),
{
    let future = std::pin::pin!(future);
    let cancelled = std::pin::pin!(cancel.cancelled());
    match deadline {
        Some(deadline) => {
            let sleep = std::pin::pin!(tokio::time::sleep_until(tokio::time::Instant::from_std(
                deadline
            )));
            match select(select(cancelled, sleep), future).await {
                Either::Left((Either::Left(((), _)), _)) => {
                    on_abort();
                    Err(HttpError::new(HttpFailure::Canceled, "AbortError"))
                }
                Either::Left((Either::Right(((), _)), _)) => {
                    on_abort();
                    Err(HttpError::new(HttpFailure::Timeout, "TimeoutError"))
                }
                Either::Right((output, _)) => Ok(output),
            }
        }
        None => match select(cancelled, future).await {
            Either::Left(((), _)) => {
                on_abort();
                Err(HttpError::new(HttpFailure::Canceled, "AbortError"))
            }
            Either::Right((output, _)) => Ok(output),
        },
    }
}

fn remaining_until(deadline: Option<Instant>) -> Result<Option<Duration>, HttpError> {
    let Some(deadline) = deadline else {
        return Ok(None);
    };
    let now = Instant::now();
    if now >= deadline {
        return Err(HttpError::new(HttpFailure::Timeout, "TimeoutError"));
    }
    Ok(Some(deadline.saturating_duration_since(now)))
}

fn validate_http_uri(raw: &str) -> Result<Uri, HttpError> {
    let without_fragment = raw.split('#').next().unwrap_or("");
    let uri = without_fragment
        .parse::<Uri>()
        .map_err(|_| HttpError::new(HttpFailure::BadUrl, "unsupported URL"))?;
    let scheme = uri
        .scheme_str()
        .ok_or_else(|| HttpError::new(HttpFailure::BadUrl, "unsupported URL"))?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(HttpError::new(HttpFailure::BadUrl, "unsupported URL"));
    }
    if uri.authority().is_none_or(|auth| auth.host().is_empty()) {
        return Err(HttpError::new(HttpFailure::BadUrl, "unsupported URL"));
    }
    Ok(uri)
}

fn validate_redirect_target(current: &Uri, next: &Uri) -> Result<(), HttpError> {
    let next_scheme = next
        .scheme_str()
        .ok_or_else(|| HttpError::new(HttpFailure::BadUrl, "unsupported redirect URL"))?;
    if !next_scheme.eq_ignore_ascii_case("http") && !next_scheme.eq_ignore_ascii_case("https") {
        return Err(HttpError::new(
            HttpFailure::BadUrl,
            "unsupported redirect URL",
        ));
    }
    if current
        .scheme_str()
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https"))
        && next_scheme.eq_ignore_ascii_case("http")
    {
        return Err(HttpError::new(
            HttpFailure::Network,
            "insecure HTTP redirect from HTTPS",
        ));
    }
    if next.authority().is_none_or(|auth| auth.host().is_empty()) {
        return Err(HttpError::new(
            HttpFailure::BadUrl,
            "unsupported redirect URL",
        ));
    }
    Ok(())
}

fn build_hop_request(
    method: &Method,
    uri: &Uri,
    headers: &[(String, String)],
    body: &[u8],
    supplied: Option<RequestBody>,
) -> Result<Request<RequestBody>, HttpError> {
    let mut builder = Request::builder().method(method.clone()).uri(uri.clone());
    for (name, value) in headers {
        let header_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|error| HttpError::new(HttpFailure::BadUrl, error.to_string()))?;
        let header_value = HeaderValue::from_str(value)
            .map_err(|error| HttpError::new(HttpFailure::BadUrl, error.to_string()))?;
        builder = builder.header(header_name, header_value);
    }
    let body = if let Some(supplied) = supplied {
        supplied
    } else if *method == Method::GET || *method == Method::HEAD || body.is_empty() {
        RequestBody::empty()
    } else {
        RequestBody::from_bytes(Bytes::copy_from_slice(body))
    };
    builder
        .body(body)
        .map_err(|error| HttpError::new(HttpFailure::BadUrl, error.to_string()))
}

fn filter_initial_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(name, _)| !hop_by_hop(name) && !name.eq_ignore_ascii_case("host"))
        .cloned()
        .collect()
}

fn collect_headers(headers: &http::HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect()
}

fn header_location(headers: &http::HeaderMap) -> Option<String> {
    headers
        .get(http::header::LOCATION)
        .and_then(|value| std::str::from_utf8(value.as_bytes()).ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn is_redirect_status(status: StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

fn resolve_redirect_uri(base: &Uri, location: &str) -> Result<Uri, HttpError> {
    let location = location.split('#').next().unwrap_or("");
    if has_scheme_prefix(location) {
        return validate_http_uri(location);
    }
    let scheme = base.scheme_str().unwrap_or("http");
    let authority = base
        .authority()
        .ok_or_else(|| HttpError::new(HttpFailure::BadUrl, "missing base authority"))?
        .as_str();

    if location.starts_with("//") {
        return validate_http_uri(&format!("{scheme}:{location}"));
    }

    let path_and_query = if location.is_empty() {
        base.path_and_query()
            .map_or_else(|| "/".to_owned(), |pq| pq.as_str().to_owned())
    } else if location.starts_with('/') {
        normalize_path_and_query(location)
    } else if location.starts_with('?') {
        format!("{}{}", base.path(), location)
    } else {
        let base_path = base.path();
        let prefix = match base_path.rfind('/') {
            Some(pos) => &base_path[..=pos],
            None => "/",
        };
        normalize_path_and_query(&format!("{prefix}{location}"))
    };

    validate_http_uri(&format!("{scheme}://{authority}{path_and_query}"))
}

fn has_scheme_prefix(value: &str) -> bool {
    let cutoff = value.find(['/', '?', '#']).unwrap_or(value.len());
    let Some(colon) = value[..cutoff].find(':') else {
        return false;
    };
    let mut chars = value[..colon].chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
}

fn normalize_path_and_query(raw: &str) -> String {
    let (path, query) = match raw.find('?') {
        Some(idx) => (&raw[..idx], Some(&raw[idx..])),
        None => (raw, None),
    };
    let mut stack: Vec<&str> = Vec::new();
    let trailing_slash = path.ends_with('/');
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            part => stack.push(part),
        }
    }
    let mut out = String::from("/");
    out.push_str(&stack.join("/"));
    if trailing_slash && !stack.is_empty() && !out.ends_with('/') {
        out.push('/');
    }
    if let Some(query) = query {
        out.push_str(query);
    }
    out
}

fn same_origin(a: &Uri, b: &Uri) -> bool {
    let scheme_eq = a
        .scheme_str()
        .zip(b.scheme_str())
        .is_some_and(|(x, y)| x.eq_ignore_ascii_case(y));
    let host_eq = a
        .host()
        .zip(b.host())
        .is_some_and(|(x, y)| x.eq_ignore_ascii_case(y));
    scheme_eq && host_eq && default_port(a) == default_port(b)
}

fn default_port(uri: &Uri) -> Option<u16> {
    uri.port_u16().or_else(|| match uri.scheme_str() {
        Some(s) if s.eq_ignore_ascii_case("http") => Some(80),
        Some(s) if s.eq_ignore_ascii_case("https") => Some(443),
        _ => None,
    })
}

fn strip_cross_origin_headers(headers: &mut Vec<(String, String)>) {
    headers.retain(|(name, _)| {
        !name.eq_ignore_ascii_case("authorization")
            && !name.eq_ignore_ascii_case("cookie")
            && !name.eq_ignore_ascii_case("proxy-authorization")
    });
}

fn apply_redirect_method(
    status: &StatusCode,
    method: &mut Method,
    headers: &mut Vec<(String, String)>,
    body: &mut Vec<u8>,
) {
    let drop_body = match status.as_u16() {
        303 => {
            if *method != Method::HEAD {
                *method = Method::GET;
            }
            true
        }
        301 | 302 if *method == Method::POST => {
            *method = Method::GET;
            true
        }
        _ => false,
    };
    if drop_body {
        body.clear();
        headers.retain(|(name, _)| {
            !name.eq_ignore_ascii_case("content-length")
                && !name.eq_ignore_ascii_case("content-type")
                && !name.eq_ignore_ascii_case("content-encoding")
                && !name.eq_ignore_ascii_case("content-language")
                && !name.eq_ignore_ascii_case("content-location")
        });
    }
}

fn hop_by_hop(name: &str) -> bool {
    name.eq_ignore_ascii_case("connection")
        || name.eq_ignore_ascii_case("keep-alive")
        || name.eq_ignore_ascii_case("proxy-connection")
        || name.eq_ignore_ascii_case("te")
        || name.eq_ignore_ascii_case("trailer")
        || name.eq_ignore_ascii_case("transfer-encoding")
        || name.eq_ignore_ascii_case("upgrade")
}

enum Bypass {
    Domain(String),
    Network(ipnet::IpNet),
}
struct ExplicitProxy {
    target: openwire::Proxy,
    exclusions: Vec<Bypass>,
}

impl openwire::ProxySelector for ExplicitProxy {
    fn select(&self, uri: &Uri) -> Result<openwire::ProxySelection, WireError> {
        use openwire::ProxySelection;
        let host = uri.host().unwrap_or_default();
        let skip = self.exclusions.iter().any(|rule| match rule {
            Bypass::Network(network) => host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| network.contains(&ip)),
            Bypass::Domain(domain) => {
                domain == "*"
                    || domain == host
                    || host
                        .strip_suffix(domain)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            }
        });
        if skip {
            Ok(ProxySelection::direct())
        } else {
            Ok(ProxySelection::new().push_proxy(self.target.clone()))
        }
    }
}

fn map_wire_error(error: WireError) -> HttpError {
    if super::pinning::is_pin_mismatch(&error) {
        return HttpError::new(HttpFailure::TlsPinMismatch, super::pinning::MISMATCH);
    }
    let (kind, message) = match error.kind() {
        WireErrorKind::Canceled => (HttpFailure::Canceled, "AbortError"),
        WireErrorKind::Timeout => (HttpFailure::Timeout, "HTTP deadline elapsed"),
        WireErrorKind::InvalidRequest => (HttpFailure::BadUrl, "Invalid HTTP request"),
        WireErrorKind::Tls => (HttpFailure::Network, "TLS validation failed"),
        _ => (HttpFailure::Network, "HTTP transport failed"),
    };
    HttpError::new(kind, message)
}

#[cfg(test)]
mod redirect_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    use impasto::abi::PluginValue;
    use impasto::{DiagnosticsSink, FromPluginValue as _, network::NetworkEvent};

    #[derive(Default)]
    struct RedirectTrace(Mutex<Vec<(u16, String)>>);

    impl DiagnosticsSink for RedirectTrace {
        fn record(&self, _: &str, event: &str, payload: PluginValue) {
            if event == "network.finish" {
                let hops = NetworkEvent::from_value(payload)
                    .unwrap()
                    .redirects
                    .unwrap();
                self.0
                    .lock()
                    .unwrap()
                    .extend(hops.into_iter().map(|hop| (hop.status, hop.url)));
            }
        }
    }

    fn get_request(url: String, redirect: RedirectMode) -> HttpRequest {
        HttpRequest {
            hops: None,
            method: "GET".to_owned(),
            url,
            headers: vec![("Authorization".to_owned(), "Bearer secret".to_owned())],
            body: Vec::new(),
            cancel: CancelToken::new(),
            timeout_ms: Some(5_000),
            redirect,
            max_body_bytes: None,
            extra: Default::default(),
        }
    }

    #[test]
    fn https_redirect_refuses_downgrade_to_http_or_non_http() {
        let current = Uri::from_static("https://example.test/start");
        assert!(matches!(
            validate_redirect_target(&current, &Uri::from_static("http://example.test/next")),
            Err(HttpError {
                kind: HttpFailure::Network,
                ..
            })
        ));
        assert!(matches!(
            validate_redirect_target(&current, &Uri::from_static("ftp://example.test/file")),
            Err(HttpError {
                kind: HttpFailure::BadUrl,
                ..
            })
        ));
        assert!(
            validate_redirect_target(&current, &Uri::from_static("https://example.test/next"))
                .is_ok()
        );
    }

    #[test]
    fn relative_location_and_redirect_modes_work_over_local_tcp() {
        let target_listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("{e}"));
        let target_port = target_listener.local_addr().map(|a| a.port()).unwrap_or(0);
        let target_server = std::thread::spawn(move || {
            let Ok((mut stream, _)) = target_listener.accept() else {
                return String::new();
            };
            let mut buf = [0u8; 2048];
            let read = stream.read(&mut buf).unwrap_or(0);
            let raw = String::from_utf8_lossy(&buf[..read]).into_owned();
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ndone");
            raw
        });

        let redirect_listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("{e}"));
        let redirect_port = redirect_listener
            .local_addr()
            .map(|a| a.port())
            .unwrap_or(0);
        let redirect_server = std::thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = redirect_listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target_port}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = OpenWireClient::new().unwrap_or_else(|e| panic!("{e}"));
        let url = format!("http://127.0.0.1:{redirect_port}/start");

        let manual = rt
            .block_on(
                client.perform_async(&get_request(url.clone(), RedirectMode::Manual), &mut None),
            )
            .unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(manual.status, 302);
        assert!(!manual.redirected);
        assert_eq!(manual.url, url);

        let err = rt
            .block_on(
                client.perform_async(&get_request(url.clone(), RedirectMode::Error), &mut None),
            )
            .expect_err("redirect error mode must fail");
        assert_eq!(err.kind, HttpFailure::Network);

        let trace_sink = Arc::new(RedirectTrace::default());
        let diagnostics: Arc<dyn DiagnosticsSink> = Arc::clone(&trace_sink) as _;
        let mut request = get_request(url.clone(), RedirectMode::Follow);
        let mut trace = crate::trace::start(Some(&diagnostics), &mut request, "fetch");
        let followed = rt.block_on(client.perform_async(&request, &mut trace));
        crate::trace::finish(trace, &followed);
        let followed = followed.unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(followed.status, 200);
        assert!(followed.redirected);
        assert_eq!(
            followed.url,
            format!("http://127.0.0.1:{target_port}/final")
        );
        assert_eq!(followed.body, b"done");
        assert_eq!(
            *trace_sink.0.lock().unwrap(),
            [(302, url), (200, followed.url)]
        );

        let seen_request = target_server
            .join()
            .unwrap_or_default()
            .to_ascii_lowercase();
        assert!(
            !seen_request.contains("authorization:"),
            "cross-origin redirect leaked authorization header: {seen_request}"
        );
        let _ = redirect_server.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn request(url: &str) -> HttpRequest {
        HttpRequest {
            hops: None,
            method: "GET".to_owned(),
            url: url.to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
            cancel: CancelToken::new(),
            timeout_ms: None,
            redirect: RedirectMode::Follow,
            max_body_bytes: None,
            extra: Default::default(),
        }
    }

    #[test]
    fn ftp_is_rejected_before_a_connection() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let client = OpenWireClient::new().unwrap_or_else(|error| panic!("{error}"));
        match rt.block_on(client.perform_async(&request("ftp://example.test"), &mut None)) {
            Err(error) => assert_eq!(error.kind, HttpFailure::BadUrl),
            Ok(_) => panic!("ftp should fail"),
        }
    }

    #[test]
    fn http_get_reads_a_local_response() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|error| panic!("{error}"));
        let port = listener.local_addr().map(|addr| addr.port()).unwrap_or(0);
        let server = std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let body = b"hello";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.write_all(body);
        });
        let client = OpenWireClient::new().unwrap_or_else(|error| panic!("{error}"));
        let response = rt
            .block_on(
                client.perform_async(&request(&format!("http://127.0.0.1:{port}/")), &mut None),
            )
            .unwrap_or_else(|error| panic!("{}", error.message));
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hello");
        assert!(!response.redirected);
        let _ = server.join();
    }

    #[test]
    fn streamed_pieces_join_into_the_full_body() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|error| panic!("{error}"));
        let port = listener.local_addr().map(|addr| addr.port()).unwrap_or(0);
        let server = std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let response = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Transfer-Encoding: chunked\r\n",
                "Connection: close\r\n\r\n",
                "5\r\nhello\r\n",
                "6\r\n world\r\n",
                "0\r\n\r\n",
            );
            let _ = stream.write_all(response.as_bytes());
        });
        let client = OpenWireClient::new().unwrap_or_else(|error| panic!("{error}"));
        let (head, body, closed) = rt.block_on(async {
            let mut stream = client
                .open_stream(&request(&format!("http://127.0.0.1:{port}/")))
                .await
                .unwrap_or_else(|error| panic!("{}", error.message));
            let head = stream.head.status;
            let mut body = Vec::new();
            while let Some(chunk) = stream
                .next_chunk()
                .await
                .unwrap_or_else(|error| panic!("{}", error.message))
            {
                body.extend_from_slice(&chunk);
            }
            (head, body, true)
        });
        let _ = server.join();
        assert_eq!(head, 200);
        assert_eq!(body, b"hello world");
        assert!(closed, "the final chunk must close the stream");
    }
}

#[cfg(test)]
mod tls_tests {
    use super::*;
    use crate::wire::test_pki;
    use http_body_util::Full;
    use hyper::server::conn::{http1, http2};
    use hyper::service::service_fn;
    use impasto::network::crypto_provider;
    use openwire::{BoxFuture, CallContext, DnsResolver};
    use openwire_tokio::TokioIo;
    use rustls::RootCertStore;
    use std::net::{IpAddr, Ipv6Addr, SocketAddr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    #[derive(Clone)]
    struct StaticDns(SocketAddr);

    impl DnsResolver for StaticDns {
        fn resolve(
            &self,
            _ctx: CallContext,
            _host: String,
            _port: u16,
        ) -> BoxFuture<Result<Vec<SocketAddr>, WireError>> {
            let addr = self.0;
            Box::pin(async move { Ok(vec![addr]) })
        }
    }

    fn tls_request(url: &str) -> HttpRequest {
        HttpRequest {
            hops: None,
            method: "GET".to_owned(),
            url: url.to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
            cancel: CancelToken::new(),
            timeout_ms: Some(5_000),
            redirect: RedirectMode::Follow,
            max_body_bytes: None,
            extra: Default::default(),
        }
    }

    fn server_acceptor(
        chain: Vec<rustls::pki_types::CertificateDer<'static>>,
        key: rustls::pki_types::PrivateKeyDer<'static>,
        alpn: &[&[u8]],
    ) -> TlsAcceptor {
        let mut config = rustls::ServerConfig::builder_with_provider(crypto_provider())
            .with_safe_default_protocol_versions()
            .unwrap_or_else(|e| panic!("server tls versions: {e}"))
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap_or_else(|e| panic!("server single cert: {e}"));
        config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
        TlsAcceptor::from(Arc::new(config))
    }

    #[derive(Clone, Copy)]
    struct TokioTestExec;

    impl<F> hyper::rt::Executor<F> for TokioTestExec
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        fn execute(&self, fut: F) {
            tokio::spawn(fut);
        }
    }

    fn spawn_tls_server(
        listener: TcpListener,
        acceptor: TlsAcceptor,
        accept_count: Arc<AtomicUsize>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    break;
                };
                accept_count.fetch_add(1, Ordering::SeqCst);
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let is_h2 = tls.get_ref().1.alpn_protocol() == Some(b"h2".as_slice());
                    let svc = service_fn(|req: Request<hyper::body::Incoming>| async move {
                        let proto = if req.version() == http::Version::HTTP_2 {
                            "h2"
                        } else {
                            "h1"
                        };
                        let body = format!("{proto}:{}", req.uri().path());
                        Ok::<_, std::convert::Infallible>(Response::new(Full::new(Bytes::from(
                            body,
                        ))))
                    });
                    if is_h2 {
                        let _ = http2::Builder::new(TokioTestExec)
                            .serve_connection(TokioIo::new(tls), svc)
                            .await;
                    } else {
                        let _ = http1::Builder::new()
                            .serve_connection(TokioIo::new(tls), svc)
                            .await;
                    }
                });
            }
        })
    }

    fn custom_root_connector(root: &test_pki::TestCert, alpn: &[&[u8]]) -> OpenWireTlsConnector {
        let mut store = RootCertStore::empty();
        store
            .add(root.cert_der.clone())
            .unwrap_or_else(|e| panic!("add root: {e}"));
        let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(
            Arc::new(store),
            crypto_provider(),
        )
        .build()
        .unwrap_or_else(|e| panic!("verifier: {e}"));
        let mut config = rustls::ClientConfig::builder_with_provider(crypto_provider())
            .with_safe_default_protocol_versions()
            .unwrap_or_else(|e| panic!("versions: {e}"))
            .with_webpki_verifier(verifier)
            .with_no_client_auth();
        config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
        OpenWireTlsConnector::from_config(config, true)
    }

    #[test]
    fn https_h2_alpn_and_default_untrusted_ca_rejection() {
        let rt = tokio::runtime::Runtime::new().unwrap_or_else(|e| panic!("{e}"));
        rt.block_on(async {
            let root = test_pki::generate_ca("Local H2 Root", 101);
            let leaf = test_pki::generate_leaf("h2.test", &root, 102, &["h2.test"], &[]);
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .unwrap_or_else(|e| panic!("{e}"));
            let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
            let accepts = Arc::new(AtomicUsize::new(0));
            let server = spawn_tls_server(
                listener,
                server_acceptor(
                    vec![leaf.cert_der.clone()],
                    leaf.private_key(),
                    &[b"h2", b"http/1.1"],
                ),
                Arc::clone(&accepts),
            );

            // 1. Trusted CA negotiates H2 via ALPN.
            let tls = custom_root_connector(&root, &[b"h2", b"http/1.1"]);
            let client = OpenWireClient::with_tls_and_dns(None, None, tls, StaticDns(addr))
                .unwrap_or_else(|e| panic!("{}", e.message));
            let res = client
                .perform_async(
                    &tls_request(&format!("https://h2.test:{}/ok", addr.port())),
                    &mut None,
                )
                .await
                .unwrap_or_else(|e| panic!("{}", e.message));
            assert_eq!(res.status, 200);
            assert_eq!(res.body, b"h2:/ok");

            // 2. Default webpki-roots client rejects untrusted self-signed test CA.
            let default_tls =
                OpenWireTlsConnector::default_http().unwrap_or_else(|e| panic!("default tls: {e}"));
            let untrusted_client =
                OpenWireClient::with_tls_and_dns(None, None, default_tls, StaticDns(addr))
                    .unwrap_or_else(|e| panic!("{}", e.message));
            let err = untrusted_client
                .perform_async(
                    &tls_request(&format!("https://h2.test:{}/ok", addr.port())),
                    &mut None,
                )
                .await
                .err()
                .unwrap_or_else(|| panic!("default webpki-roots must reject test CA"));
            assert_eq!(err.kind, HttpFailure::Network);

            server.abort();
        });
    }

    #[test]
    fn h2_cross_host_coalescing_cannot_bypass_pinning_while_same_host_reuses() {
        let rt = tokio::runtime::Runtime::new().unwrap_or_else(|e| panic!("{e}"));
        rt.block_on(async {
            let root = test_pki::generate_ca("Coalesce Root", 201);
            let other = test_pki::generate_ca("Other Pin Root", 202);
            let leaf = test_pki::generate_leaf("a.test", &root, 203, &["a.test", "b.test"], &[]);
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .unwrap_or_else(|e| panic!("{e}"));
            let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
            let accepts = Arc::new(AtomicUsize::new(0));
            let server = spawn_tls_server(
                listener,
                server_acceptor(
                    vec![leaf.cert_der.clone()],
                    leaf.private_key(),
                    &[b"h2", b"http/1.1"],
                ),
                Arc::clone(&accepts),
            );

            let mut store = RootCertStore::empty();
            store
                .add(root.cert_der.clone())
                .unwrap_or_else(|e| panic!("add root: {e}"));
            // Pin only `b.test` to an unrelated SPKI so `a.test` succeeds while `b.test` MUST fail.
            let pins = Arc::new(
                Pins::new(vec![("b.test".to_owned(), vec![other.spki_pin()])])
                    .unwrap_or_else(|e| panic!("{}", e.message)),
            );
            let tls =
                crate::wire::pinning::connector_with_roots(Arc::new(store), Arc::clone(&pins))
                    .unwrap_or_else(|e| panic!("{}", e.message));
            let client = OpenWireClient::with_tls_and_dns(None, Some(pins), tls, StaticDns(addr))
                .unwrap_or_else(|e| panic!("{}", e.message));

            // Request 1 & 2 to a.test: both succeed and reuse the single H2 connection.
            let r1 = client
                .perform_async(
                    &tls_request(&format!("https://a.test:{}/one", addr.port())),
                    &mut None,
                )
                .await
                .unwrap_or_else(|e| panic!("{}", e.message));
            assert_eq!(r1.body, b"h2:/one");
            let r2 = client
                .perform_async(
                    &tls_request(&format!("https://a.test:{}/two", addr.port())),
                    &mut None,
                )
                .await
                .unwrap_or_else(|e| panic!("{}", e.message));
            assert_eq!(r2.body, b"h2:/two");
            assert_eq!(
                accepts.load(Ordering::SeqCst),
                1,
                "same-host requests must still reuse the HTTP/2 connection"
            );

            // Request 3 to b.test (same IP + SAN covered by cert): MUST NOT coalesce onto a.test!
            let err = client
                .perform_async(
                    &tls_request(&format!("https://b.test:{}/three", addr.port())),
                    &mut None,
                )
                .await
                .err()
                .unwrap_or_else(|| panic!("b.test must not bypass pinning via H2 coalescing"));
            assert_eq!(err.kind, HttpFailure::TlsPinMismatch);
            assert_eq!(
                accepts.load(Ordering::SeqCst),
                2,
                "b.test must open a fresh TLS connection instead of coalescing onto a.test"
            );

            server.abort();
        });
    }

    #[test]
    fn https_ipv6_literal_connects_with_system_dns_and_tls_server_name() {
        let rt = tokio::runtime::Runtime::new().unwrap_or_else(|e| panic!("{e}"));
        rt.block_on(async {
            let Ok(listener) = TcpListener::bind("[::1]:0").await else {
                // Skip only on environments where the OS kernel lacks IPv6 loopback.
                return;
            };
            let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
            let root = test_pki::generate_ca("IPv6 Root", 301);
            let leaf =
                test_pki::generate_leaf("::1", &root, 302, &[], &[IpAddr::V6(Ipv6Addr::LOCALHOST)]);
            let accepts = Arc::new(AtomicUsize::new(0));
            let server = spawn_tls_server(
                listener,
                server_acceptor(
                    vec![leaf.cert_der.clone()],
                    leaf.private_key(),
                    &[b"h2", b"http/1.1"],
                ),
                Arc::clone(&accepts),
            );

            let tls = custom_root_connector(&root, &[b"h2", b"http/1.1"]);
            let client =
                OpenWireClient::with_tls_and_dns(None, None, tls, OpenWireDnsResolver::system())
                    .unwrap_or_else(|e| panic!("{}", e.message));
            let url = format!("https://[::1]:{}/ipv6", addr.port());
            let res = client
                .perform_async(&tls_request(&url), &mut None)
                .await
                .unwrap_or_else(|e| panic!("IPv6 literal HTTPS failed: {}", e.message));
            assert_eq!(res.status, 200);
            assert_eq!(res.body, b"h2:/ipv6");

            server.abort();
        });
    }
}

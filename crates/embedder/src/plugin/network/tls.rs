//! Unified `rustls` (aws-lc-rs + webpki-roots) TLS configuration and OpenWire transport adapters.

use std::fmt;
use std::sync::{Arc, OnceLock};

use rustls::client::WebPkiServerVerifier;
use rustls::crypto::CryptoProvider;
use rustls::{ClientConfig, RootCertStore};

/// Error returned when initializing Impasto's shared TLS configuration fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsInitError(String);

impl TlsInitError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for TlsInitError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(&self.0)
    }
}

impl std::error::Error for TlsInitError {}

/// Returns the process-wide `aws-lc-rs` crypto provider for `rustls`.
pub fn crypto_provider() -> Arc<CryptoProvider> {
    static PROVIDER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    Arc::clone(PROVIDER.get_or_init(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider())))
}

/// Returns the cached Mozilla CA root store (`webpki-roots`).
pub fn root_cert_store() -> Arc<RootCertStore> {
    static ROOTS: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    Arc::clone(ROOTS.get_or_init(|| {
        let mut store = RootCertStore::empty();
        store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Arc::new(store)
    }))
}

/// Returns the cached `rustls-webpki` server certificate verifier backed by `webpki-roots`.
pub fn default_webpki_verifier() -> Result<Arc<WebPkiServerVerifier>, TlsInitError> {
    static VERIFIER: OnceLock<Result<Arc<WebPkiServerVerifier>, TlsInitError>> = OnceLock::new();
    VERIFIER
        .get_or_init(|| {
            WebPkiServerVerifier::builder_with_provider(root_cert_store(), crypto_provider())
                .build()
                .map_err(|error| {
                    TlsInitError::new(format!("failed to build TLS verifier: {error}"))
                })
        })
        .clone()
}

/// Builds a fresh `rustls::ClientConfig` using the shared `aws-lc-rs` provider and `webpki-roots`.
pub fn client_config_with_alpn(alpn_protocols: &[&[u8]]) -> Result<ClientConfig, TlsInitError> {
    let verifier = default_webpki_verifier()?;
    let mut config = ClientConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .map_err(|error| TlsInitError::new(format!("TLS protocol setup failed: {error}")))?
        .with_webpki_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = alpn_protocols
        .iter()
        .map(|protocol| protocol.to_vec())
        .collect();
    Ok(config)
}

/// Returns the cached `rustls::ClientConfig` for WebSocket (`wss://`) connections (HTTP/1.1 upgrade).
pub fn websocket_client_config() -> Result<Arc<ClientConfig>, TlsInitError> {
    static CONFIG: OnceLock<Result<Arc<ClientConfig>, TlsInitError>> = OnceLock::new();
    CONFIG
        .get_or_init(|| client_config_with_alpn(&[]).map(Arc::new))
        .clone()
}

/// Strips RFC 3986 brackets from an IPv6 literal host (e.g. `"[::1]"` -> `"::1"`).
pub fn strip_ipv6_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host)
}

#[cfg(feature = "network-openwire-tls")]
mod openwire_tls {
    use std::net::{IpAddr, SocketAddr};
    use std::pin::Pin;
    use std::sync::{Arc, OnceLock};
    use std::task::{Context, Poll};

    use http::Uri;
    use openwire_core::{
        BoxConnection, BoxFuture, CallContext, CoalescingInfo, Connected, Connection,
        ConnectionInfo, DnsResolver, TlsAlpnPreference, TlsConnector, TlsHandshake, WireError,
        WireErrorKind,
    };
    use openwire_tokio::{CachingDnsResolver, TokioIo};
    use pin_project_lite::pin_project;
    use rustls::ClientConfig;
    use rustls::pki_types::ServerName;
    use tokio_rustls::client::TlsStream;
    use webpki::EndEntityCert;

    use super::{TlsInitError, client_config_with_alpn, strip_ipv6_brackets};

    /// OpenWire `TlsConnector` backed by `tokio-rustls` with IPv6 literal `ServerName` support
    /// and explicit control over HTTP/2 cross-host connection coalescing.
    #[derive(Clone)]
    pub struct OpenWireTlsConnector {
        config: Arc<ClientConfig>,
        allow_coalescing: bool,
    }

    impl OpenWireTlsConnector {
        /// Builds a connector from an explicit `rustls::ClientConfig`.
        ///
        /// If `alpn_protocols` is empty, defaults to `["h2", "http/1.1"]`.
        /// Set `allow_coalescing` to `false` when per-host certificate pinning is enabled so
        /// HTTP/2 connections are never coalesced across distinct hostnames.
        pub fn from_config(mut config: ClientConfig, allow_coalescing: bool) -> Self {
            if config.alpn_protocols.is_empty() {
                config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
            }
            Self {
                config: Arc::new(config),
                allow_coalescing,
            }
        }

        /// Returns the cached default HTTP connector (`webpki-roots`, `aws-lc-rs`, H2 + H1.1).
        pub fn default_http() -> Result<Self, TlsInitError> {
            static CONNECTOR: OnceLock<Result<OpenWireTlsConnector, TlsInitError>> =
                OnceLock::new();
            CONNECTOR
                .get_or_init(|| {
                    let config = client_config_with_alpn(&[b"h2", b"http/1.1"])?;
                    Ok(Self::from_config(config, true))
                })
                .clone()
        }
    }

    fn config_for_alpn_preference(
        config: &Arc<ClientConfig>,
        preference: TlsAlpnPreference,
    ) -> Arc<ClientConfig> {
        match preference {
            TlsAlpnPreference::Auto => Arc::clone(config),
            TlsAlpnPreference::Http1Only => {
                let mut adjusted = (**config).clone();
                adjusted.alpn_protocols = vec![b"http/1.1".to_vec()];
                Arc::new(adjusted)
            }
        }
    }

    impl TlsConnector for OpenWireTlsConnector {
        fn connect(
            &self,
            ctx: CallContext,
            uri: Uri,
            stream: BoxConnection,
        ) -> BoxFuture<Result<BoxConnection, WireError>> {
            let config = Arc::clone(&self.config);
            let allow_coalescing = self.allow_coalescing;
            Box::pin(async move {
                let raw_host = uri
                    .host()
                    .ok_or_else(|| WireError::invalid_request("HTTPS request is missing a host"))?;
                let server_host = strip_ipv6_brackets(raw_host).to_owned();

                ctx.listener().tls_start(&ctx, &server_host);

                let server_name = ServerName::try_from(server_host.clone()).map_err(|error| {
                    WireError::with_source(
                        WireErrorKind::InvalidRequest,
                        format!("invalid TLS server name: {raw_host}"),
                        error,
                    )
                    .with_authority_from_uri(&uri)
                })?;

                let connection_info = stream.connected().connection_info_or_default();
                let config = config_for_alpn_preference(&config, ctx.tls_alpn_preference());
                let connector = tokio_rustls::TlsConnector::from(config);

                let tls_stream = match connector.connect(server_name, TokioIo::new(stream)).await {
                    Ok(stream) => stream,
                    Err(error) => {
                        let error =
                            classify_tls_handshake_error(error).with_authority_from_uri(&uri);
                        ctx.listener().tls_failed(&ctx, &server_host, &error);
                        return Err(error);
                    }
                };

                let session = tls_stream.get_ref().1;
                let negotiated_h2 = session.alpn_protocol() == Some(b"h2".as_slice());
                let coalescing = if allow_coalescing {
                    coalescing_info_from_session(session)
                } else {
                    CoalescingInfo::default()
                };
                ctx.listener().tls_handshake(
                    &ctx,
                    &server_host,
                    &tls_handshake_from_session(session),
                );
                ctx.listener().tls_end(&ctx, &server_host);

                Ok(Box::new(RustlsConnection {
                    inner: TokioIo::new(tls_stream),
                    info: ConnectionInfo {
                        tls: true,
                        ..connection_info
                    },
                    coalescing,
                    negotiated_h2,
                }) as BoxConnection)
            })
        }
    }

    pin_project! {
        struct RustlsConnection {
            #[pin]
            inner: TokioIo<TlsStream<TokioIo<BoxConnection>>>,
            info: ConnectionInfo,
            coalescing: CoalescingInfo,
            negotiated_h2: bool,
        }
    }

    impl Connection for RustlsConnection {
        fn connected(&self) -> Connected {
            Connected::new()
                .info(self.info.clone())
                .coalescing(self.coalescing.clone())
                .proxy(
                    self.inner
                        .inner()
                        .get_ref()
                        .0
                        .inner()
                        .connected()
                        .is_proxied(),
                )
                .negotiated_h2(self.negotiated_h2)
        }
    }

    impl hyper::rt::Read for RustlsConnection {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: hyper::rt::ReadBufCursor<'_>,
        ) -> Poll<Result<(), std::io::Error>> {
            self.project().inner.poll_read(cx, buf)
        }
    }

    impl hyper::rt::Write for RustlsConnection {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<Result<usize, std::io::Error>> {
            self.project().inner.poll_write(cx, buf)
        }

        fn poll_flush(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Result<(), std::io::Error>> {
            self.project().inner.poll_flush(cx)
        }

        fn poll_shutdown(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Result<(), std::io::Error>> {
            self.project().inner.poll_shutdown(cx)
        }

        fn is_write_vectored(&self) -> bool {
            self.inner.is_write_vectored()
        }

        fn poll_write_vectored(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            bufs: &[std::io::IoSlice<'_>],
        ) -> Poll<Result<usize, std::io::Error>> {
            self.project().inner.poll_write_vectored(cx, bufs)
        }
    }

    fn classify_tls_handshake_error(error: std::io::Error) -> WireError {
        let non_retryable = error
            .get_ref()
            .and_then(|source| source.downcast_ref::<rustls::Error>())
            .is_some_and(|error| {
                matches!(
                    error,
                    rustls::Error::InvalidCertificate(_) | rustls::Error::PeerIncompatible(_)
                )
            });

        if non_retryable {
            WireError::tls_non_retryable("TLS handshake failed", error)
        } else {
            WireError::tls("TLS handshake failed", error)
        }
    }

    fn tls_handshake_from_session(session: &rustls::ClientConnection) -> TlsHandshake {
        TlsHandshake {
            alpn: session.alpn_protocol().map(ToOwned::to_owned),
            protocol_version: session
                .protocol_version()
                .map(|version| format!("{version:?}")),
            cipher_suite: session
                .negotiated_cipher_suite()
                .map(|suite| format!("{:?}", suite.suite())),
        }
    }

    fn coalescing_info_from_session(session: &rustls::ClientConnection) -> CoalescingInfo {
        let Some(end_entity) = session.peer_certificates().and_then(|certs| certs.first()) else {
            return CoalescingInfo::default();
        };

        let Ok(parsed) = EndEntityCert::try_from(end_entity) else {
            return CoalescingInfo::default();
        };

        CoalescingInfo::new(
            parsed
                .valid_dns_names()
                .map(|name| name.to_ascii_lowercase())
                .collect(),
        )
    }

    /// OpenWire `DnsResolver` that strips RFC 3986 brackets from IPv6 literal hosts (`[::1]`)
    /// and resolves IP literals directly before falling back to `CachingDnsResolver`.
    #[derive(Clone, Debug)]
    pub struct OpenWireDnsResolver {
        inner: CachingDnsResolver,
    }

    impl OpenWireDnsResolver {
        /// Returns a cached system DNS resolver with IPv6 literal normalization.
        pub fn system() -> Self {
            static RESOLVER: OnceLock<OpenWireDnsResolver> = OnceLock::new();
            RESOLVER
                .get_or_init(|| Self {
                    inner: CachingDnsResolver::system(),
                })
                .clone()
        }
    }

    impl DnsResolver for OpenWireDnsResolver {
        fn resolve(
            &self,
            ctx: CallContext,
            host: String,
            port: u16,
        ) -> BoxFuture<Result<Vec<SocketAddr>, WireError>> {
            let bare = strip_ipv6_brackets(&host).to_owned();
            if let Ok(ip) = bare.parse::<IpAddr>() {
                return Box::pin(async move {
                    ctx.listener().dns_start(&ctx, &bare, port);
                    let addrs = vec![SocketAddr::new(ip, port)];
                    ctx.listener().dns_end(&ctx, &bare, &addrs);
                    Ok(addrs)
                });
            }
            self.inner.resolve(ctx, bare, port)
        }
    }
}

#[cfg(feature = "network-openwire-tls")]
pub use openwire_tls::{OpenWireDnsResolver, OpenWireTlsConnector};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ipv6_brackets_normalizes_literals_only() {
        assert_eq!(strip_ipv6_brackets("[::1]"), "::1");
        assert_eq!(strip_ipv6_brackets("[2001:db8::1]"), "2001:db8::1");
        assert_eq!(strip_ipv6_brackets("::1"), "::1");
        assert_eq!(strip_ipv6_brackets("example.com"), "example.com");
    }

    #[test]
    fn shared_tls_config_loads_mozilla_roots_and_builds_verifier() {
        assert!(!root_cert_store().is_empty());
        assert!(default_webpki_verifier().is_ok());
        assert!(websocket_client_config().is_ok_and(|ws| ws.alpn_protocols.is_empty()));
    }
}

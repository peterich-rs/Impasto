# Impasto Unified Network & TLS Stack

## Overview

Impasto's owned Rust networking stack uses a single TLS implementation across all targets
(iOS, Android, OpenHarmony, macOS, Linux, and Windows):

| Layer | Transport | TLS & Verifier |
| :--- | :--- | :--- |
| `@impasto/http` | `openwire` `0.1.3` (`default-features = false`, `compression`) | `tokio-rustls` + `rustls` (`aws_lc_rs`) + `webpki-roots` (`WebPkiServerVerifier` / `VerifiedPath` Pinning) |
| `@impasto/websocket` | `tokio-tungstenite` `0.26` (`handshake`) | `tokio-rustls` + `rustls` (`aws_lc_rs`) + `webpki-roots` |
| `crates/engine` remote images | `openwire` `0.1.3` (`default-features = false`, `compression`) | Shared `OpenWireTlsConnector` + `OpenWireDnsResolver` |

Shared TLS and DNS primitives live in
[crates/embedder/src/plugin/network/tls.rs](../../crates/embedder/src/plugin/network/tls.rs)
behind optional features (`network-tls` / `network-openwire-tls`) so default `impasto-embedder`,
default/`raster` `impasto-engine`, and `impasto-javascript` stay free of networking crates.

## Security Properties & Trust Model

1. **Zero Apple BoringSSL / `NSURLSession` dependency in owned network plugins**:
   iOS no longer routes `@impasto/http` or `@impasto/websocket` through `NSURLSession`,
   eliminating exposure of Impasto's owned networking stack to Apple BoringSSL validation flaws
   (such as CVE-2026-114015) and ensuring SSL Pinning runs directly over `rustls-webpki`'s
   verified certificate path.
2. **Zero `rustls-platform-verifier` dependency (including Android)**:
   All platforms share the compiled Mozilla CA root store (`webpki-roots`), removing Android JNI/AAR
   verifier requirements and eliminating duplicate `rustls-platform-verifier` versions.
3. **`VerifiedPath` Pinning & HTTP/2 Coalescing isolation**:
   * Pinning evaluates SPKI SHA-256 hashes strictly against `rustls_webpki::VerifiedPath`
     (verified leaf, verified intermediates, and verified trust anchor), rejecting unverified decoy
     certificates appended to the wire chain while supporting cross-signed CA backtracking.
   * Clients with `certificatePins` set `allow_coalescing = false` on `OpenWireTlsConnector`,
     preventing HTTP/2 cross-host connection coalescing from bypassing target-host pinning while
     preserving same-host reuse and HTTP/2 multiplexing.
4. **IPv6 Literal Support**:
   Both `OpenWireDnsResolver`/`OpenWireTlsConnector` and `@impasto/websocket` strip RFC 3986
   brackets (`[::1]` -> `::1`) before DNS resolution and `rustls::pki_types::ServerName` creation
   while keeping valid bracketed HTTP authorities.

## Operational Boundaries

* **Mozilla Root CA Updates**: `webpki-roots` is compiled into the binary and does not update
  automatically with OS updates. Refresh `webpki-roots` regularly (`cargo update -p webpki-roots`)
  as part of release maintenance.
* **Certificate Revocation (CRL / OCSP)**: `WebPkiServerVerifier` without configured CRLs does not
  perform online OCSP/CRL revocation checks. Use short-lived leaf certificates and path-level
  Certificate Pinning for high-sensitivity endpoints.
* **iOS App Transport Security (ATS)**: Because `@impasto/http` and `@impasto/websocket` do not use
  `NSURLSession`, `Info.plist` `NSAppTransportSecurity` rules apply only to OS-backed components
  (`WKWebView`, `AVPlayer`). Impasto respects the caller's explicit scheme (`http`/`ws` vs
  `https`/`wss`) consistently across all platforms, while enforcing non-downgrade HTTPS redirects,
  HTTPS-only pinned hosts, and HTTPS-only engine remote image loads.
* **System Components Outside Rust TLS**: `@impasto/webview` (`WKWebView`) and
  `@impasto/video` / `@impasto/media-session` (`AVPlayer`) rely on platform media/web engines and
  remain governed by OS TLS updates.

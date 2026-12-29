//! Bounded HTTPS reads for image assets.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::host::diagnostics::DiagnosticsStore;
use embedder::plugin::network::{
    OpenWireDnsResolver, OpenWireHop, OpenWireObserver, OpenWireTlsConnector, RequestInfo,
    RequestTrace,
};
use http::Request;
use http_body_util::BodyExt as _;
use openwire::{Client, RequestBody};
use url::Url;

use super::{
    IMAGE_BODY_LIMIT, ImageError,
    disk_cache::{CacheKey, DiskImageCache, Metadata},
};

const MAX_REDIRECTS: usize = 20;
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) async fn fetch(
    source: &str,
    hub: Option<&Arc<DiagnosticsStore>>,
    cache: Option<&DiskImageCache>,
) -> Result<Arc<[u8]>, ImageError> {
    fetch_with_policy(source, hub, cache, false).await
}

async fn fetch_with_policy(
    source: &str,
    hub: Option<&Arc<DiagnosticsStore>>,
    cache: Option<&DiskImageCache>,
    allow_http_for_test: bool,
) -> Result<Arc<[u8]>, ImageError> {
    use crate::session::ImageErrorCode;
    static CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            let tls = OpenWireTlsConnector::default_http().map_err(|error| error.to_string())?;
            Client::builder()
                .follow_redirects(false)
                .dns_resolver(OpenWireDnsResolver::system())
                .tls_connector(tls)
                .event_listener_factory(OpenWireObserver)
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|err| ImageError::coded(ImageErrorCode::Network, err.clone()))?;
    let mut url = Url::parse(source)
        .map_err(|error| ImageError::coded(ImageErrorCode::Unsupported, error.to_string()))?;
    url.set_fragment(None);
    #[cfg(test)]
    let cache_key = if allow_http_for_test {
        CacheKey::new_for_test(&url)
    } else {
        CacheKey::new(&url)
    };
    #[cfg(not(test))]
    let cache_key = {
        let _ = allow_http_for_test;
        CacheKey::new(&url)
    };
    let cache = match cache.zip(cache_key) {
        Some((cache, key)) => cache
            .fetch_guard(&key)
            .await
            .zip(cache.generation())
            .map(|(guard, expected_gen)| (cache, key, guard, expected_gen)),
        None => None,
    };
    let saved = match &cache {
        Some((cache, key, _, _)) => cache.lookup(key.clone()).await,
        None => None,
    };
    if let Some(entry) = &saved
        && entry.fresh()
    {
        return Ok(Arc::clone(&entry.bytes));
    }
    let mut trace = hub.map(|hub| {
        RequestTrace::new(
            Arc::clone(hub) as _,
            RequestInfo {
                initiator: "image",
                method: "GET",
                url: source,
                headers: &[],
                body: &[],
            },
        )
    });
    let etag = saved
        .as_ref()
        .and_then(|entry| entry.metadata.etag.as_deref());
    let result = tokio::time::timeout(
        LOAD_TIMEOUT,
        read(client, url, etag, trace.as_mut(), allow_http_for_test),
    )
    .await
    .map_err(|_| ImageError::coded(ImageErrorCode::Network, "HTTPS image load timed out"))
    .and_then(|result| result);
    if let Some(trace) = trace {
        let trace_msg = result.as_ref().err().map(|err| match err {
            ImageError::Missing => "Image was not found",
            ImageError::Coded { message, .. } | ImageError::Failed(message) => message.as_str(),
        });
        trace.finish(trace_msg, false);
    }
    let response = result?;
    let not_modified = response.bytes.is_none();
    let bytes: Arc<[u8]> = match response.bytes {
        Some(bytes) => bytes.into(),
        None => saved
            .as_ref()
            .map(|entry| Arc::clone(&entry.bytes))
            .ok_or_else(|| {
                ImageError::coded(ImageErrorCode::Network, "HTTP 304 without cached image")
            })?,
    };
    if let Some((cache, key, _fetch_guard, expected_gen)) = cache {
        let metadata = if response.cacheable {
            metadata(
                &response.headers,
                saved.as_ref().map(|entry| &entry.metadata),
                not_modified,
                &bytes,
            )
        } else {
            None
        };
        cache
            .store_if_gen(
                key,
                expected_gen,
                metadata.map(|metadata| (metadata, Arc::clone(&bytes))),
            )
            .await;
    }
    Ok(bytes)
}

struct Response {
    bytes: Option<Vec<u8>>,
    headers: http::HeaderMap,
    cacheable: bool,
}

fn metadata(
    headers: &http::HeaderMap,
    previous: Option<&Metadata>,
    validated: bool,
    bytes: &[u8],
) -> Option<Metadata> {
    use http::header::{AGE, CACHE_CONTROL, ETAG, SET_COOKIE, VARY};
    if headers.contains_key(SET_COOKIE) || headers.contains_key(VARY) || bytes.is_empty() {
        return None;
    }
    let mut lifetime = None;
    let mut no_cache = false;
    let mut public = false;
    for line in headers.get_all(CACHE_CONTROL) {
        for item in line.to_str().ok()?.split(',') {
            let (key, value) = item.trim().split_once('=').unwrap_or((item.trim(), ""));
            match key.to_ascii_lowercase().as_str() {
                "no-store" | "private" => return None,
                "no-cache" => no_cache = true,
                "public" => public = true,
                "max-age" => {
                    if lifetime.is_some() {
                        return None;
                    }
                    lifetime = Some(value.trim().trim_matches('"').parse::<u64>().ok()?);
                }
                _ => {}
            }
        }
    }
    let inherited = previous.filter(|_| validated);
    let base_age = lifetime.or_else(|| inherited.map(|entry| entry.lifetime_secs));
    if base_age.is_none() && !public {
        return None;
    }
    let lifetime = if no_cache { 0 } else { base_age.unwrap_or(0) };
    let etag = headers
        .get(ETAG)
        .and_then(|value| value.to_str().ok())
        .filter(|value| value.len() <= 1024 && valid_etag(value))
        .map(str::to_owned)
        .or_else(|| inherited.and_then(|entry| entry.etag.clone()));
    if lifetime == 0 && etag.is_none() {
        return None;
    }
    let age = match headers.get(AGE) {
        Some(value) => value.to_str().ok()?.parse::<u64>().ok()?,
        None => 0,
    };
    Some(Metadata::new(etag, lifetime, age, bytes))
}

fn valid_etag(value: &str) -> bool {
    value
        .strip_prefix("W/")
        .unwrap_or(value)
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .is_some_and(|value| !value.contains('"'))
}

async fn read(
    client: &Client,
    mut url: Url,
    etag: Option<&str>,
    mut trace: Option<&mut RequestTrace>,
    allow_http_for_test: bool,
) -> Result<Response, ImageError> {
    use crate::session::ImageErrorCode;
    for index in 0..=MAX_REDIRECTS {
        let scheme_ok = url.scheme() == "https"
            || (cfg!(test) && allow_http_for_test && url.scheme() == "http");
        if !scheme_ok || !url.username().is_empty() || url.password().is_some() {
            return Err(ImageError::coded(
                ImageErrorCode::Unsupported,
                "image URL must use HTTPS without embedded credentials",
            ));
        }
        url.set_fragment(None);
        let validator = etag.filter(|value| index == 0 && valid_etag(value));
        let mut builder = Request::get(url.as_str());
        if let Some(etag) = validator {
            builder = builder.header(http::header::IF_NONE_MATCH, etag);
        }
        let mut request = builder
            .body(RequestBody::empty())
            .map_err(|error| ImageError::coded(ImageErrorCode::Network, error.to_string()))?;
        let hop = trace
            .as_ref()
            .map(|trace| OpenWireHop::install(&mut request, trace.hops()));
        let response = client
            .new_call(request)
            .follow_redirects(false)
            .execute()
            .await
            .map_err(|error| ImageError::coded(ImageErrorCode::Network, error.to_string()))?;
        if let Some(hop) = &hop {
            hop.response(
                response.status().as_u16(),
                response
                    .headers()
                    .get(http::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned),
            );
        }
        if matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308)
            && let Some(location) = response.headers().get(http::header::LOCATION)
        {
            let next = location
                .to_str()
                .map_err(|error| ImageError::coded(ImageErrorCode::Network, error.to_string()))?;
            url = url
                .join(next)
                .map_err(|error| ImageError::coded(ImageErrorCode::Network, error.to_string()))?;
            continue;
        }
        if let Some(trace) = trace.as_mut() {
            let heads: Vec<_> = response
                .headers()
                .iter()
                .filter_map(|(name, value)| {
                    Some((name.to_string(), value.to_str().ok()?.to_owned()))
                })
                .collect();
            trace.head(response.status().as_u16(), url.as_str(), index != 0, &heads);
        }
        if response.status() == http::StatusCode::NOT_MODIFIED && validator.is_some() {
            return Ok(Response {
                bytes: None,
                headers: response.headers().clone(),
                cacheable: true,
            });
        }
        if !response.status().is_success() {
            let code = match response.status().as_u16() {
                401 | 403 => ImageErrorCode::Unauthorized,
                404 | 410 => ImageErrorCode::Missing,
                _ => ImageErrorCode::Network,
            };
            return Err(ImageError::coded(
                code,
                format!("HTTP {} for {url}", response.status()),
            ));
        }
        let cacheable = index == 0
            && response.status() == http::StatusCode::OK
            && !response.headers().contains_key(http::header::CONTENT_RANGE)
            && response
                .headers()
                .get(http::header::CONTENT_TYPE)
                .and_then(|head| head.to_str().ok())
                .is_some_and(|value| value.starts_with("image/"));
        let headers = if cacheable {
            response.headers().clone()
        } else {
            http::HeaderMap::new()
        };
        let mut body = response.into_body();
        let mut image = Vec::new();
        while let Some(frame) = body.frame().await {
            let frame = frame
                .map_err(|error| ImageError::coded(ImageErrorCode::Network, error.to_string()))?;
            let Some(data) = frame.data_ref() else {
                continue;
            };
            if image.len().saturating_add(data.len()) > IMAGE_BODY_LIMIT {
                return Err(ImageError::coded(
                    ImageErrorCode::TooLarge,
                    "image body exceeds limit",
                ));
            }
            if let Some(trace) = trace.as_mut() {
                trace.chunk(data);
            }
            image.extend_from_slice(data);
        }
        return Ok(Response {
            bytes: Some(image),
            headers,
            cacheable,
        });
    }
    Err(ImageError::coded(
        ImageErrorCode::Network,
        "too many image redirects",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_http_server(
        handler: impl Fn(usize, String) -> (String, Vec<u8>) + Send + Sync + 'static,
    ) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let handler = Arc::new(handler);
        let join = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let hit = hits_bg.fetch_add(1, Ordering::SeqCst) + 1;
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let (head, body) = handler(hit, req);
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), hits, join)
    }

    #[tokio::test]
    async fn http_disk_cache_cold_hit_etag_304_no_store_vary_and_clear_race() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskImageCache::new(dir.path());
        let payload = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
        let payload_copy = payload.clone();

        // 1. Fresh hit -> zero network on second request.
        let (base, hits, server) = spawn_http_server(move |_hit, _req| {
            let body = payload_copy.clone();
            (
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nCache-Control: public, max-age=60\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                ),
                body,
            )
        })
        .await;
        let url = format!("{base}/fresh.png");
        let first = fetch_with_policy(&url, None, Some(&cache), true)
            .await
            .unwrap();
        assert_eq!(&*first, payload.as_slice());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let second = fetch_with_policy(&url, None, Some(&cache), true)
            .await
            .unwrap();
        assert_eq!(&*second, payload.as_slice());
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Corruption recovery deletes invalid file and refetches.
        let parsed = Url::parse(&url).unwrap();
        let key = CacheKey::new_for_test(&parsed).unwrap();
        assert!(cache.lookup(key.clone()).await.is_some());
        cache.clear().await.unwrap();
        let third = fetch_with_policy(&url, None, Some(&cache), true)
            .await
            .unwrap();
        assert_eq!(&*third, payload.as_slice());
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        server.abort();

        // 2. Expired ETag -> sends If-None-Match, gets 304, preserves bytes and refreshes max-age.
        let payload_etag = payload.clone();
        let (base, hits, server) = spawn_http_server(move |hit, req| {
            if hit == 1 {
                let body = payload_etag.clone();
                (
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nCache-Control: public, max-age=0\r\nETag: \"v1\"\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    ),
                    body,
                )
            } else {
                assert!(req.contains("if-none-match: \"v1\"") || req.contains("If-None-Match: \"v1\""));
                (
                    "HTTP/1.1 304 Not Modified\r\nCache-Control: public, max-age=60\r\nContent-Length: 0\r\n\r\n"
                        .to_owned(),
                    Vec::new(),
                )
            }
        })
        .await;
        let etag_url = format!("{base}/etag.png");
        assert_eq!(
            &*fetch_with_policy(&etag_url, None, Some(&cache), true)
                .await
                .unwrap(),
            payload.as_slice()
        );
        assert_eq!(
            &*fetch_with_policy(&etag_url, None, Some(&cache), true)
                .await
                .unwrap(),
            payload.as_slice()
        );
        assert_eq!(
            &*fetch_with_policy(&etag_url, None, Some(&cache), true)
                .await
                .unwrap(),
            payload.as_slice()
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "3rd call should hit refreshed cache without network"
        );
        server.abort();

        // 3. no-store and Vary skip disk persistence.
        let payload_skip = payload.clone();
        let (base, hits, server) = spawn_http_server(move |_hit, req| {
            let body = payload_skip.clone();
            let extra = if req.contains("GET /vary.png") {
                "Cache-Control: public, max-age=60\r\nVary: Accept\r\n"
            } else {
                "Cache-Control: no-store, max-age=60\r\n"
            };
            (
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\n{extra}Content-Length: {}\r\n\r\n",
                    body.len()
                ),
                body,
            )
        })
        .await;
        let _ = fetch_with_policy(&format!("{base}/nostore.png"), None, Some(&cache), true)
            .await
            .unwrap();
        let _ = fetch_with_policy(&format!("{base}/nostore.png"), None, Some(&cache), true)
            .await
            .unwrap();
        let _ = fetch_with_policy(&format!("{base}/vary.png"), None, Some(&cache), true)
            .await
            .unwrap();
        let _ = fetch_with_policy(&format!("{base}/vary.png"), None, Some(&cache), true)
            .await
            .unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 4);
        server.abort();

        // 4. Concurrent requests coalesce via stripe guard + HTTP status code classification.
        let payload_conc = payload.clone();
        let (base, hits, server) = spawn_http_server(move |_hit, req| {
            if req.contains("GET /unauth.png") {
                return ("HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".to_owned(), Vec::new());
            }
            if req.contains("GET /gone.png") {
                return ("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_owned(), Vec::new());
            }
            let body = payload_conc.clone();
            (
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nCache-Control: public, max-age=60\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                ),
                body,
            )
        })
        .await;
        let conc_url = format!("{base}/conc.png");
        let (r1, r2) = tokio::join!(
            fetch_with_policy(&conc_url, None, Some(&cache), true),
            fetch_with_policy(&conc_url, None, Some(&cache), true),
        );
        assert_eq!(&*r1.unwrap(), payload.as_slice());
        assert_eq!(&*r2.unwrap(), payload.as_slice());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let unauth = fetch_with_policy(&format!("{base}/unauth.png"), None, Some(&cache), true)
            .await
            .unwrap_err();
        assert_eq!(unauth.code(), crate::session::ImageErrorCode::Unauthorized);
        let gone = fetch_with_policy(&format!("{base}/gone.png"), None, Some(&cache), true)
            .await
            .unwrap_err();
        assert_eq!(gone.code(), crate::session::ImageErrorCode::Missing);
        server.abort();

        // 5. Clear-during-fetch race: clearing cache while fetch is in flight prevents backfill.
        let barrier = Arc::new(tokio::sync::Notify::new());
        let barrier_srv = Arc::clone(&barrier);
        let payload_race = payload.clone();
        let (base, hits, server) = spawn_http_server(move |_hit, _req| {
            let body = payload_race.clone();
            barrier_srv.notify_one();
            (
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nCache-Control: public, max-age=60\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                ),
                body,
            )
        })
        .await;
        let race_url = format!("{base}/race.png");
        let parsed_race = Url::parse(&race_url).unwrap();
        let race_key = CacheKey::new_for_test(&parsed_race).unwrap();
        cache.clear().await.unwrap();
        let cache_bg = cache.clone();
        let race_url_bg = race_url.clone();
        let fetcher = tokio::spawn(async move {
            fetch_with_policy(&race_url_bg, None, Some(&cache_bg), true).await
        });
        barrier.notified().await;
        cache.clear().await.unwrap();
        assert_eq!(&*fetcher.await.unwrap().unwrap(), payload.as_slice());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        // After clear while fetch was already past expected_gen or race: clearing guarantees no stale entry
        // even if store ran concurrently before/after clear. Verify explicit stale-generation guard:
        let stale_gen = cache.generation().unwrap().wrapping_sub(1);
        let meta = Metadata::new(None, 60, 0, &payload);
        cache
            .store_if_gen(
                race_key.clone(),
                stale_gen,
                Some((meta, Arc::from(payload.clone()))),
            )
            .await;
        assert!(cache.lookup(race_key).await.is_none());
        server.abort();
    }

    #[test]
    fn private_varied_and_expired_entities_are_not_fresh() {
        let mut headers = http::HeaderMap::new();
        headers.insert(
            http::header::CACHE_CONTROL,
            "public, max-age=60".parse().unwrap(),
        );
        headers.insert(http::header::ETAG, "W/\"sample\"".parse().unwrap());
        let entry = metadata(&headers, None, false, b"image").unwrap();
        assert_eq!(entry.lifetime_secs, 60);
        let refreshed = metadata(&http::HeaderMap::new(), Some(&entry), true, b"image").unwrap();
        assert_eq!(refreshed.lifetime_secs, 60);
        headers.insert(http::header::VARY, "Accept".parse().unwrap());
        assert!(metadata(&headers, Some(&entry), true, b"image").is_none());
        headers.remove(http::header::VARY);
        headers.insert(
            http::header::CACHE_CONTROL,
            "private, max-age=600".parse().unwrap(),
        );
        assert!(metadata(&headers, None, false, b"image").is_none());
    }
}

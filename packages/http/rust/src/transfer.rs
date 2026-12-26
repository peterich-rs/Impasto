use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "ios", test))]
use std::sync::Mutex;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use impasto::{
    Bytes, CancelToken, CanonicalPathRegistry, DiagnosticsSink, ImpastoType, PluginContext,
    TypedSink,
};
use impasto_file_system::{Scope, resolve_path};

#[cfg(target_os = "ios")]
use crate::wire::HttpClient;
#[cfg(not(target_os = "ios"))]
use crate::wire::OpenWireClient;
use crate::{
    HttpError, NativeHttpEvent,
    options::error,
    trace,
    wire::{HttpPiece, HttpRequest, ResponseSink},
};

#[derive(ImpastoType)]
pub(crate) struct DownloadOptions {
    destination_path: String,
    scope: Option<Scope>,
    resume: Option<bool>,
    overwrite: Option<bool>,
}
#[derive(ImpastoType)]
pub(crate) struct UploadOptions {
    path: String,
    scope: Option<Scope>,
    content_type: Option<String>,
}

#[cfg(target_os = "ios")]
const WAIT: Duration = Duration::from_secs(30);
const PROGRESS_BYTES: u64 = 64 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

pub(crate) fn upload(
    ctx: &PluginContext,
    request: &mut HttpRequest,
    options: UploadOptions,
) -> Result<(), HttpError> {
    if request.method.eq_ignore_ascii_case("GET")
        || request.method.eq_ignore_ascii_case("HEAD")
        || !request.body.is_empty()
    {
        return Err(error(
            "bad-url",
            "HTTP method or request body conflicts with a file upload",
        ));
    }
    let path = scoped(ctx, options.scope.unwrap_or_default(), &options.path)?;
    let metadata = path
        .metadata()
        .map_err(|_| error("io", "Upload file is unavailable"))?;
    if !metadata.is_file() {
        return Err(error("io", "Upload path must be a regular file"));
    }
    if let Some(content_type) = options.content_type {
        request
            .headers
            .retain(|(name, _)| !name.eq_ignore_ascii_case("content-type"));
        request.headers.push(("content-type".into(), content_type));
    }
    request.extra.upload = Some(path);
    request.extra.progress = true;
    Ok(())
}

fn scoped(ctx: &PluginContext, scope: Scope, path: &str) -> Result<PathBuf, HttpError> {
    resolve_path(ctx, scope, path)
        .map_err(|_| error("outside-scope", "HTTP file path is outside its scope"))
}

#[cfg(target_os = "ios")]
pub(crate) fn stream(
    transport: &dyn HttpClient,
    mut request: HttpRequest,
    mut sink: TypedSink<NativeHttpEvent>,
    diagnostics: Option<&Arc<dyn DiagnosticsSink>>,
) -> Result<(), HttpError> {
    let limit = sink
        .max_piece_bytes()
        .saturating_sub(128)
        .clamp(1, 64 * 1024);
    let upload_size = request
        .extra
        .upload
        .as_ref()
        .and_then(|file| file.metadata().ok())
        .map_or(request.body.len() as u64, |metadata| metadata.len());
    let upload_progress = request.extra.progress && upload_size > 0;
    let mut progress = Progress::new(0);
    if upload_progress {
        send(
            &mut sink,
            NativeHttpEvent::UploadProgress {
                loaded: 0,
                total: Some(upload_size),
            },
        )?;
    }
    let sink = Arc::new(Mutex::new(sink));
    let mut trace = trace::start(diagnostics, &mut request, "fetch");
    let mut delivery_error = None;
    let result = transport.stream(&request, &mut |piece| {
        trace::piece(&mut trace, &piece);
        let Ok(mut sink) = sink.lock() else {
            return false;
        };
        let delivered = match piece {
            HttpPiece::Head {
                status,
                url,
                redirected,
                headers,
            } => {
                progress.total =
                    header(headers, "content-length").and_then(|value| value.parse().ok());
                send(
                    &mut sink,
                    ResponseSink::head(status, url, redirected, headers),
                )
                .and_then(|_| {
                    if upload_progress && !progress.upload_received {
                        send(
                            &mut sink,
                            NativeHttpEvent::UploadProgress {
                                loaded: upload_size,
                                total: Some(upload_size),
                            },
                        )?;
                    }
                    if request.extra.progress {
                        progress.emit(&mut sink, true)?;
                    }
                    Ok(())
                })
            }
            #[cfg(target_os = "ios")]
            HttpPiece::Upload { loaded, total } => {
                progress.upload_received = true;
                if request.extra.progress {
                    send(&mut sink, NativeHttpEvent::UploadProgress { loaded, total })
                } else {
                    Ok(())
                }
            }
            HttpPiece::Chunk(bytes, end) => {
                progress.loaded += bytes.len() as u64;
                let chunks = bytes.chunks(limit).try_for_each(|piece| {
                    send(
                        &mut sink,
                        NativeHttpEvent::Chunk {
                            data: Bytes(piece.to_vec()),
                        },
                    )
                });
                chunks.and_then(|_| {
                    if request.extra.progress {
                        progress.emit(&mut sink, end)
                    } else {
                        Ok(())
                    }
                })
            }
        };
        if let Err(error) = delivered {
            delivery_error = Some(error);
            false
        } else {
            true
        }
    });
    let result = delivery_error.map_or_else(|| result.map_err(Into::into), Err);
    trace::finish_transfer(trace, &result);
    result
}

struct Progress {
    loaded: u64,
    total: Option<u64>,
    previous: u64,
    last: Instant,
    #[cfg(target_os = "ios")]
    upload_received: bool,
}
impl Progress {
    fn new(offset: u64) -> Self {
        Self {
            loaded: offset,
            total: None,
            previous: offset,
            last: Instant::now(),
            #[cfg(target_os = "ios")]
            upload_received: false,
        }
    }
    #[cfg(target_os = "ios")]
    fn emit(
        &mut self,
        sink: &mut TypedSink<NativeHttpEvent>,
        force: bool,
    ) -> Result<(), HttpError> {
        if force
            || self.loaded.saturating_sub(self.previous) >= PROGRESS_BYTES
            || self.last.elapsed() >= PROGRESS_INTERVAL
        {
            self.previous = self.loaded;
            self.last = Instant::now();
            send(
                sink,
                NativeHttpEvent::DownloadProgress {
                    loaded: self.loaded,
                    total: self.total,
                },
            )?;
        }
        Ok(())
    }

    #[cfg(not(target_os = "ios"))]
    async fn emit_async(
        &mut self,
        sink: &mut TypedSink<NativeHttpEvent>,
        force: bool,
    ) -> Result<(), HttpError> {
        if force
            || self.loaded.saturating_sub(self.previous) >= PROGRESS_BYTES
            || self.last.elapsed() >= PROGRESS_INTERVAL
        {
            self.previous = self.loaded;
            self.last = Instant::now();
            send_async(
                sink,
                NativeHttpEvent::DownloadProgress {
                    loaded: self.loaded,
                    total: self.total,
                },
            )
            .await?;
        }
        Ok(())
    }
}

#[cfg(target_os = "ios")]
fn send(sink: &mut TypedSink<NativeHttpEvent>, event: NativeHttpEvent) -> Result<(), HttpError> {
    sink.send_blocking(event, WAIT)
        .map_err(|_| error("canceled", "AbortError"))
}

#[cfg(not(target_os = "ios"))]
async fn send_async(
    sink: &mut TypedSink<NativeHttpEvent>,
    event: NativeHttpEvent,
) -> Result<(), HttpError> {
    sink.send(event)
        .await
        .map_err(|_| error("canceled", "AbortError"))
}
fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(field, _)| field.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

struct Destination {
    _lease: impasto::CanonicalPathLease<'static, ()>,
    path: PathBuf,
    partial_paths: Option<(PathBuf, PathBuf)>,
}
static DOWNLOADS: OnceLock<CanonicalPathRegistry<()>> = OnceLock::new();

impl Destination {
    fn reserve(
        ctx: &PluginContext,
        scope: Scope,
        destination_path: &str,
        resume: bool,
    ) -> Result<Self, HttpError> {
        let path = scoped(ctx, scope, destination_path)?;
        let partial = scoped(ctx, scope, &format!("{destination_path}.part"))?;
        let validator = scoped(ctx, scope, &format!("{destination_path}.part.validator"))?;
        let lease = DOWNLOADS
            .get_or_init(CanonicalPathRegistry::new)
            .reserve_group([path.as_path(), partial.as_path(), validator.as_path()])
            .map_err(|err| match err {
                impasto::PathReserveError::Io(io) => io_error(io),
                impasto::PathReserveError::Occupied(_) => {
                    error("io", "A download already owns this destination")
                }
                impasto::PathReserveError::Poisoned => {
                    error("io", "Download destination is unavailable")
                }
            })?;
        Ok(Self {
            _lease: lease,
            path,
            partial_paths: resume.then_some((partial, validator)),
        })
    }
}
struct Partial {
    file: File,
    path: PathBuf,
    validator: PathBuf,
    retain: bool,
    temporary: Option<tempfile::TempPath>,
}
impl Drop for Partial {
    fn drop(&mut self) {
        if !self.retain && self.temporary.is_none() {
            let _ = fs::remove_file(&self.path);
            let _ = fs::remove_file(&self.validator);
        }
    }
}

#[derive(Deserialize, Serialize)]
struct ResumeValidator {
    requested: String,
    received: String,
    value: String,
}

fn url_identity(url: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(url))
}

#[cfg(not(target_os = "ios"))]
fn map_task_error(err: impasto::TaskError) -> HttpError {
    match err {
        impasto::TaskError::Cancelled => error("canceled", "AbortError"),
        impasto::TaskError::Unavailable => error("network", "HTTP worker unavailable"),
    }
}

fn commit_partial(
    partial: &mut Partial,
    path: &Path,
    expected: Option<u64>,
    loaded: u64,
    overwrite: bool,
    keep: bool,
    cancel: &CancelToken,
) -> Result<(), HttpError> {
    check_cancel(cancel)?;
    if expected.is_some_and(|size| loaded != size) {
        return Err(error("io", "Server ended before the promised byte range"));
    }
    partial.file.flush().map_err(io_error)?;
    partial.file.sync_all().map_err(io_error)?;
    check_cancel(cancel)?;
    if overwrite {
        fs::rename(&partial.path, path).map_err(io_error)?;
    } else {
        fs::hard_link(&partial.path, path).map_err(io_error)?;
        let _ = fs::remove_file(&partial.path);
    }
    partial.retain = false;
    if keep {
        let _ = fs::remove_file(&partial.validator);
    }
    Ok(())
}

#[cfg(not(target_os = "ios"))]
pub(crate) async fn stream_async(
    transport: &OpenWireClient,
    mut request: HttpRequest,
    sink: TypedSink<NativeHttpEvent>,
    diagnostics: Option<&Arc<dyn DiagnosticsSink>>,
) -> Result<(), HttpError> {
    let limit = sink
        .max_piece_bytes()
        .saturating_sub(128)
        .clamp(1, 64 * 1024);
    let upload_size = request
        .extra
        .upload
        .as_ref()
        .and_then(|file| file.metadata().ok())
        .map_or(request.body.len() as u64, |metadata| metadata.len());
    let upload_progress = request.extra.progress && upload_size > 0;
    let mut progress = Progress::new(0);
    let sink = Arc::new(tokio::sync::Mutex::new(sink));
    if upload_progress {
        let mut guard = sink.lock().await;
        send_async(
            &mut guard,
            NativeHttpEvent::UploadProgress {
                loaded: 0,
                total: Some(upload_size),
            },
        )
        .await?;
    }
    if upload_progress && request.extra.upload.is_some() {
        let sink_clone = Arc::clone(&sink);
        request.extra.upload_reporter = Some(Arc::new(move |loaded, total| {
            if loaded < total
                && let Ok(mut guard) = sink_clone.try_lock()
            {
                let _ = guard.try_send(NativeHttpEvent::UploadProgress {
                    loaded,
                    total: Some(total),
                });
            }
        }));
    }
    let mut trace = trace::start(diagnostics, &mut request, "fetch");
    let outcome = async {
        let mut response = transport.open_stream(&request).await?;
        let head = &response.head;
        trace::piece(
            &mut trace,
            &HttpPiece::Head {
                status: head.status,
                url: &head.url,
                redirected: head.redirected,
                headers: &head.headers,
            },
        );
        progress.total =
            header(&head.headers, "content-length").and_then(|value| value.parse().ok());
        {
            let mut guard = sink.lock().await;
            send_async(
                &mut guard,
                ResponseSink::head(head.status, &head.url, head.redirected, &head.headers),
            )
            .await?;
            if upload_progress {
                send_async(
                    &mut guard,
                    NativeHttpEvent::UploadProgress {
                        loaded: upload_size,
                        total: Some(upload_size),
                    },
                )
                .await?;
            }
            if request.extra.progress {
                progress.emit_async(&mut guard, true).await?;
            }
        }
        while let Some(chunk) = response.next_chunk().await? {
            trace::piece(&mut trace, &HttpPiece::Chunk(&chunk, false));
            progress.loaded += chunk.len() as u64;
            let mut guard = sink.lock().await;
            for piece in chunk.chunks(limit) {
                send_async(
                    &mut guard,
                    NativeHttpEvent::Chunk {
                        data: Bytes(piece.to_vec()),
                    },
                )
                .await?;
            }
            if request.extra.progress {
                progress.emit_async(&mut guard, false).await?;
            }
        }
        if request.extra.progress {
            let mut guard = sink.lock().await;
            progress.emit_async(&mut guard, true).await?;
        }
        Ok::<(), HttpError>(())
    }
    .await;
    trace::finish_transfer(trace, &outcome);
    outcome
}

#[cfg(not(target_os = "ios"))]
struct PreparedDownload {
    // Field drop order matters: remove/flush partial before releasing the destination lock.
    partial: Partial,
    destination: Destination,
    root: PathBuf,
    offset: u64,
    overwrite: bool,
    keep: bool,
    requested: String,
    validator: Option<ResumeValidator>,
}

#[cfg(not(target_os = "ios"))]
fn prepare_download(
    ctx: &PluginContext,
    request_url: &str,
    options: &DownloadOptions,
    cancel: &CancelToken,
) -> Result<PreparedDownload, HttpError> {
    check_cancel(cancel)?;
    let scope = options.scope.unwrap_or(Scope::Cache);
    let keep = options.resume.unwrap_or(false);
    let destination = Destination::reserve(ctx, scope, &options.destination_path, keep)?;
    let path = &destination.path;
    let overwrite = options.overwrite.unwrap_or(true);
    if !overwrite && path.exists() {
        return Err(error("io", "Download destination already exists"));
    }
    let root = path
        .parent()
        .ok_or_else(|| error("io", "Download directory is unavailable"))?
        .to_path_buf();
    fs::create_dir_all(&root).map_err(io_error)?;
    let (file, partial, validator_path, temporary) =
        if let Some((partial, validator)) = destination.partial_paths.clone() {
            let file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(&partial)
                .map_err(io_error)?;
            (file, partial, validator, None)
        } else {
            let temp = tempfile::Builder::new()
                .suffix(".part")
                .tempfile_in(&root)
                .map_err(io_error)?;
            let (file, temporary) = temp.into_parts();
            (
                file,
                temporary.to_path_buf(),
                PathBuf::new(),
                Some(temporary),
            )
        };
    let partial = Partial {
        file,
        path: partial,
        validator: validator_path,
        retain: keep,
        temporary,
    };
    let offset = partial.file.metadata().map_err(io_error)?.len();
    let requested = url_identity(request_url);
    let validator = if keep && offset > 0 {
        File::open(&partial.validator)
            .ok()
            .and_then(|file| serde_json::from_reader::<_, ResumeValidator>(file.take(4096)).ok())
            .filter(|validator| {
                validator.requested == requested
                    && !validator.value.is_empty()
                    && validator.value.len() < 1024
            })
    } else {
        None
    };
    let offset = if validator.is_some() { offset } else { 0 };
    check_cancel(cancel)?;
    Ok(PreparedDownload {
        destination,
        partial,
        root,
        offset,
        overwrite,
        keep,
        requested,
        validator,
    })
}

#[cfg(not(target_os = "ios"))]
pub(crate) async fn download_async(
    ctx: &PluginContext,
    transport: &OpenWireClient,
    mut request: HttpRequest,
    options: DownloadOptions,
    mut sink: TypedSink<NativeHttpEvent>,
    diagnostics: Option<&Arc<dyn DiagnosticsSink>>,
) -> Result<(), HttpError> {
    use tokio::io::{AsyncSeekExt as _, AsyncWriteExt as _};

    let cancel = request.cancel.clone();
    let dest_path = options.destination_path.clone();
    let ctx_for_prep = ctx.clone();
    let req_url = request.url.clone();
    let prepared = ctx
        .runtime()
        .spawn_blocking_linked(cancel.clone(), move |cancel| {
            prepare_download(&ctx_for_prep, &req_url, &options, &cancel)
        })
        .await
        .map_err(map_task_error)??;
    let PreparedDownload {
        destination,
        mut partial,
        root,
        offset,
        overwrite,
        keep,
        requested,
        validator,
    } = prepared;

    request.headers.retain(|(name, _)| {
        !(name.eq_ignore_ascii_case("range") || name.eq_ignore_ascii_case("if-range"))
    });
    if let Some(validator) = &validator {
        request
            .headers
            .push(("range".into(), format!("bytes={offset}-")));
        request
            .headers
            .push(("if-range".into(), validator.value.clone()));
    }
    request.max_body_bytes = Some(usize::MAX);
    request
        .headers
        .retain(|(name, _)| !name.eq_ignore_ascii_case("accept-encoding"));
    request
        .headers
        .push(("accept-encoding".into(), "identity".into()));

    let mut progress = Progress::new(offset);
    let mut saved = false;
    let mut resumed = false;
    let mut expected = None;
    let mut trace = trace::start(diagnostics, &mut request, "fetch");

    let mut async_file = Some(tokio::fs::File::from_std(
        partial.file.try_clone().map_err(io_error)?,
    ));

    let transfer_outcome: Result<(), HttpError> = async {
        let mut response = transport.open_stream(&request).await?;
        let status = response.head.status;
        let url = response.head.url.clone();
        let redirected = response.head.redirected;
        let headers = response.head.headers.clone();
        trace::piece(
            &mut trace,
            &HttpPiece::Head {
                status,
                url: &url,
                redirected,
                headers: &headers,
            },
        );
        send_async(
            &mut sink,
            ResponseSink::head(status, &url, redirected, &headers),
        )
        .await?;
        if !(200..300).contains(&status) {
            return Ok(());
        }
        let file = async_file
            .as_mut()
            .ok_or_else(|| error("io", "Download file unavailable"))?;
        if status == 206 {
            expected =
                header(&headers, "content-range").and_then(|value| range_size(value, offset));
            if offset == 0
                || expected.is_none()
                || validator
                    .as_ref()
                    .is_none_or(|token| token.received != url_identity(&url))
            {
                partial.retain = false;
                return Err(error("io", "Server returned an unexpected byte range"));
            }
            resumed = true;
            file.seek(std::io::SeekFrom::Start(offset))
                .await
                .map_err(io_error)?;
        } else {
            progress.loaded = 0;
            file.set_len(0).await.map_err(io_error)?;
            if keep {
                let next = header(&headers, "etag")
                    .filter(|value| !value.starts_with("W/"))
                    .or_else(|| header(&headers, "last-modified"))
                    .filter(|value| value.len() < 1024)
                    .map(str::to_owned);
                let validator_path = partial.validator.clone();
                let root_dir = root.clone();
                let requested = requested.clone();
                let received = url_identity(&url);
                let retained = ctx
                    .runtime()
                    .spawn_blocking_linked(
                        cancel.clone(),
                        move |cancel| -> Result<bool, HttpError> {
                            check_cancel(&cancel)?;
                            if let Some(next) = next {
                                let mut metadata =
                                    tempfile::NamedTempFile::new_in(&root_dir).map_err(io_error)?;
                                let validator = ResumeValidator {
                                    requested,
                                    received,
                                    value: next,
                                };
                                serde_json::to_writer(metadata.as_file_mut(), &validator).map_err(
                                    |_| error("io", "Cannot store download resume metadata"),
                                )?;
                                metadata
                                    .persist(&validator_path)
                                    .map_err(|failure| io_error(failure.error))?;
                                Ok(true)
                            } else {
                                let _ = fs::remove_file(&validator_path);
                                Ok(false)
                            }
                        },
                    )
                    .await
                    .map_err(map_task_error)??;
                if !retained {
                    partial.retain = false;
                }
            }
        }
        progress.total = expected.or_else(|| {
            header(&headers, "content-length")
                .and_then(|value| value.parse::<u64>().ok())
                .map(|length| progress.loaded.saturating_add(length))
        });
        saved = true;
        progress.emit_async(&mut sink, true).await?;

        while let Some(chunk) = response.next_chunk().await? {
            trace::piece(&mut trace, &HttpPiece::Chunk(&chunk, false));
            progress.loaded = progress.loaded.saturating_add(chunk.len() as u64);
            if expected.is_some_and(|size| progress.loaded > size) {
                partial.retain = false;
                return Err(error("io", "Server exceeded the promised byte range"));
            }
            file.write_all(&chunk).await.map_err(io_error)?;
            progress.emit_async(&mut sink, false).await?;
        }
        file.flush().await.map_err(io_error)?;
        progress.emit_async(&mut sink, true).await?;
        Ok(())
    }
    .await;

    drop(async_file);
    trace::finish_transfer(trace, &transfer_outcome);
    transfer_outcome?;
    if !saved {
        return Ok(());
    }

    let loaded = progress.loaded;
    ctx.runtime()
        .spawn_blocking_linked(cancel, move |cancel| {
            let result = commit_partial(
                &mut partial,
                &destination.path,
                expected,
                loaded,
                overwrite,
                keep,
                &cancel,
            );
            drop(partial);
            drop(destination);
            result
        })
        .await
        .map_err(map_task_error)??;

    send_async(
        &mut sink,
        NativeHttpEvent::File {
            bytes_written: loaded,
            resumed,
            path: dest_path,
        },
    )
    .await
}

#[cfg(target_os = "ios")]
pub(crate) fn download(
    ctx: &PluginContext,
    transport: &dyn HttpClient,
    mut request: HttpRequest,
    options: DownloadOptions,
    mut sink: TypedSink<NativeHttpEvent>,
    diagnostics: Option<&Arc<dyn DiagnosticsSink>>,
) -> Result<(), HttpError> {
    let scope = options.scope.unwrap_or(Scope::Cache);
    let keep = options.resume.unwrap_or(false);
    let destination = Destination::reserve(ctx, scope, &options.destination_path, keep)?;
    let path = &destination.path;
    let overwrite = options.overwrite.unwrap_or(true);
    if !overwrite && path.exists() {
        return Err(error("io", "Download destination already exists"));
    }
    let root = path
        .parent()
        .ok_or_else(|| error("io", "Download directory is unavailable"))?;
    fs::create_dir_all(root).map_err(io_error)?;
    let (file, partial, validator, temporary) =
        if let Some((partial, validator)) = destination.partial_paths.clone() {
            let file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(&partial)
                .map_err(io_error)?;
            (file, partial, validator, None)
        } else {
            let temp = tempfile::Builder::new()
                .suffix(".part")
                .tempfile_in(root)
                .map_err(io_error)?;
            let (file, temporary) = temp.into_parts();
            (
                file,
                temporary.to_path_buf(),
                PathBuf::new(),
                Some(temporary),
            )
        };
    let mut partial = Partial {
        file,
        path: partial,
        validator,
        retain: keep,
        temporary,
    };
    let mut offset = partial.file.metadata().map_err(io_error)?.len();
    let requested = url_identity(&request.url);
    request.headers.retain(|(name, _)| {
        !(name.eq_ignore_ascii_case("range") || name.eq_ignore_ascii_case("if-range"))
    });
    let validator = if keep && offset > 0 {
        File::open(&partial.validator)
            .ok()
            .and_then(|file| serde_json::from_reader::<_, ResumeValidator>(file.take(4096)).ok())
            .filter(|validator| {
                validator.requested == requested
                    && !validator.value.is_empty()
                    && validator.value.len() < 1024
            })
    } else {
        None
    };
    if let Some(validator) = &validator {
        request
            .headers
            .push(("range".into(), format!("bytes={offset}-")));
        request
            .headers
            .push(("if-range".into(), validator.value.clone()));
    } else {
        offset = 0;
    }
    request.max_body_bytes = Some(usize::MAX);
    request
        .headers
        .retain(|(name, _)| !name.eq_ignore_ascii_case("accept-encoding"));
    request
        .headers
        .push(("accept-encoding".into(), "identity".into()));
    let mut progress = Progress::new(offset);
    let mut saved = false;
    let mut resumed = false;
    let mut expected = None;
    let mut trace = trace::start(diagnostics, &mut request, "fetch");
    let mut delivery_error = None;
    let transferred = transport.stream(&request, &mut |piece| {
        trace::piece(&mut trace, &piece);
        let deliver = (|| {
            match piece {
                HttpPiece::Head {
                    status,
                    url,
                    redirected,
                    headers,
                } => {
                    send(
                        &mut sink,
                        ResponseSink::head(status, url, redirected, headers),
                    )?;
                    if !(200..300).contains(&status) {
                        return Ok(());
                    }
                    if status == 206 {
                        expected = header(headers, "content-range")
                            .and_then(|value| range_size(value, offset));
                        if offset == 0
                            || expected.is_none()
                            || validator
                                .as_ref()
                                .is_none_or(|token| token.received != url_identity(url))
                        {
                            partial.retain = false;
                            return Err(error("io", "Server returned an unexpected byte range"));
                        }
                        resumed = true;
                        use std::io::{Seek as _, SeekFrom};
                        partial
                            .file
                            .seek(SeekFrom::Start(offset))
                            .map_err(io_error)?;
                    } else {
                        progress.loaded = 0;
                        partial.file.set_len(0).map_err(io_error)?;
                        if keep {
                            let next = header(headers, "etag")
                                .filter(|value| !value.starts_with("W/"))
                                .or_else(|| header(headers, "last-modified"))
                                .filter(|value| value.len() < 1024);
                            if let Some(next) = next {
                                let mut metadata =
                                    tempfile::NamedTempFile::new_in(root).map_err(io_error)?;
                                let validator = ResumeValidator {
                                    requested: requested.clone(),
                                    received: url_identity(url),
                                    value: next.to_owned(),
                                };
                                serde_json::to_writer(metadata.as_file_mut(), &validator).map_err(
                                    |_| error("io", "Cannot store download resume metadata"),
                                )?;
                                metadata
                                    .persist(&partial.validator)
                                    .map_err(|failure| io_error(failure.error))?;
                            } else {
                                partial.retain = false;
                                let _ = fs::remove_file(&partial.validator);
                            }
                        }
                    }
                    progress.total = expected.or_else(|| {
                        header(headers, "content-length")
                            .and_then(|value| value.parse::<u64>().ok())
                            .map(|length| progress.loaded.saturating_add(length))
                    });
                    saved = true;
                    progress.emit(&mut sink, true)?;
                }
                HttpPiece::Chunk(bytes, end) if saved => {
                    progress.loaded = progress.loaded.saturating_add(bytes.len() as u64);
                    if expected.is_some_and(|size| progress.loaded > size) {
                        partial.retain = false;
                        return Err(error("io", "Server exceeded the promised byte range"));
                    }
                    partial.file.write_all(bytes).map_err(io_error)?;
                    progress.emit(&mut sink, end)?;
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(error) = deliver {
            delivery_error = Some(error);
            false
        } else {
            true
        }
    });
    let outcome = delivery_error.map_or_else(|| transferred.map_err(HttpError::from), Err);
    trace::finish_transfer(trace, &outcome);
    outcome?;
    if !saved {
        return Ok(());
    }
    commit_partial(
        &mut partial,
        path,
        expected,
        progress.loaded,
        overwrite,
        keep,
        &request.cancel,
    )?;
    send(
        &mut sink,
        NativeHttpEvent::File {
            bytes_written: progress.loaded,
            resumed,
            path: options.destination_path,
        },
    )
}
fn range_size(value: &str, offset: u64) -> Option<u64> {
    value
        .strip_prefix("bytes ")
        .and_then(|value| value.split_once('/'))
        .and_then(|(range, size)| {
            let (start, end) = range.split_once('-')?;
            Some((
                start.parse::<u64>().ok()?,
                end.parse::<u64>().ok()?,
                size.parse::<u64>().ok()?,
            ))
        })
        .and_then(|(start, end, size)| {
            (start == offset && end >= offset && end.checked_add(1) == Some(size)).then_some(size)
        })
}
fn io_error(_: std::io::Error) -> HttpError {
    error("io", "HTTP file transfer could not access the filesystem")
}
fn check_cancel(cancel: &CancelToken) -> Result<(), HttpError> {
    if cancel.is_cancelled() {
        Err(error("canceled", "AbortError"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn pre_commit_session_close_aborts_before_atomic_rename_and_cleans_partial() {
        struct ThreadBackend;
        impl impasto::RuntimeBackend for ThreadBackend {
            fn spawn(&self, _: impasto::FutureTask) {}
            fn spawn_blocking(&self, task: impasto::BlockingTask) {
                std::thread::spawn(task);
            }
            fn spawn_main(&self, task: impasto::BlockingTask) {
                std::thread::spawn(task);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let runtime = impasto::Runtime::new(ThreadBackend);
        let ctx = PluginContext::new_unhosted(
            runtime.clone(),
            impasto::AppPaths::isolated(dir.path()).unwrap(),
            |_| false,
        );
        assert!(!ctx.is_hosted());

        let dest_path = scoped(&ctx, Scope::Cache, "download.bin").unwrap();
        let dest = Destination::reserve(&ctx, Scope::Cache, "download.bin", false).unwrap();
        let temp = tempfile::Builder::new()
            .suffix(".part")
            .tempfile_in(dest_path.parent().unwrap())
            .unwrap();
        let (mut file, temp_path) = temp.into_parts();
        file.write_all(b"payload").unwrap();
        let partial_path = temp_path.to_path_buf();
        let mut partial = Partial {
            file,
            path: partial_path.clone(),
            validator: PathBuf::new(),
            retain: false,
            temporary: Some(temp_path),
        };

        let at_commit = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let done = Arc::new(Barrier::new(2));
        let outcome = Arc::new(Mutex::new(None));

        let at_commit_t = Arc::clone(&at_commit);
        let release_t = Arc::clone(&release);
        let done_t = Arc::clone(&done);
        let outcome_t = Arc::clone(&outcome);
        let caller_cancel = CancelToken::new();

        let _task = ctx
            .runtime()
            .spawn_blocking_linked(caller_cancel.clone(), move |cancel| {
                let _dest = dest;
                at_commit_t.wait();
                release_t.wait();
                let res =
                    commit_partial(&mut partial, &_dest.path, Some(7), 7, true, false, &cancel);
                *outcome_t.lock().unwrap() = Some(res.map_err(|e| e.code));
                drop(partial);
                drop(_dest);
                done_t.wait();
            });

        // Wait until worker reaches the commit boundary, then close the session before commit runs.
        at_commit.wait();
        runtime.close();
        assert!(caller_cancel.is_cancelled());
        release.wait();
        done.wait();

        assert_eq!(*outcome.lock().unwrap(), Some(Err("canceled")));
        assert!(
            !dest_path.exists(),
            "destination file must not be created when cancelled pre-commit"
        );
        assert!(
            !partial_path.exists(),
            "temporary partial file must be cleaned up on pre-commit cancel"
        );
        // Destination lock was released, so a new reservation succeeds.
        assert!(Destination::reserve(&ctx, Scope::Cache, "download.bin", false).is_ok());
    }

    #[test]
    fn two_contexts_sharing_canonical_path_cannot_reserve_same_download_destination() {
        let dir = tempfile::tempdir().unwrap();
        let ctx_a = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(dir.path()).unwrap(),
            |_| false,
        );
        let ctx_b = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(dir.path()).unwrap(),
            |_| false,
        );
        let path_a = scoped(&ctx_a, Scope::Cache, "shared.bin").unwrap();
        let path_b = scoped(&ctx_b, Scope::Cache, "shared.bin").unwrap();
        assert_eq!(path_a, path_b);

        let first = Destination::reserve(&ctx_a, Scope::Cache, "shared.bin", false).unwrap();
        let second = Destination::reserve(&ctx_b, Scope::Cache, "shared.bin", false);
        assert!(
            second.is_err(),
            "second window targeting the same canonical path must be rejected while first is active"
        );
        drop(first);
        assert!(
            Destination::reserve(&ctx_b, Scope::Cache, "shared.bin", false).is_ok(),
            "destination must be reservable after the first transfer completes"
        );
    }

    #[test]
    fn resume_reservation_blocks_concurrent_part_and_validator_destinations() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(dir.path()).unwrap(),
            |_| false,
        );
        let first = Destination::reserve(&ctx, Scope::Cache, "a.bin", true).unwrap();
        assert!(Destination::reserve(&ctx, Scope::Cache, "a.bin.part", false).is_err());
        assert!(Destination::reserve(&ctx, Scope::Cache, "a.bin.part.validator", false).is_err());
        drop(first);
        assert!(Destination::reserve(&ctx, Scope::Cache, "a.bin.part", false).is_ok());
        assert!(Destination::reserve(&ctx, Scope::Cache, "a.bin.part.validator", false).is_ok());
    }

    #[test]
    fn resume_lease_keys_stay_stable_after_mixed_case_files_are_created() {
        let dir = tempfile::tempdir().unwrap();
        let ctx_a = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(dir.path()).unwrap(),
            |_| false,
        );
        let ctx_b = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(dir.path()).unwrap(),
            |_| false,
        );

        // Reserve mixed-case destination before any of the three files exist on disk.
        let active = Destination::reserve(&ctx_a, Scope::Cache, "Mixed/Resume.bin", true).unwrap();
        let (part_path, val_path) = active.partial_paths.clone().expect("resume partial paths");
        fs::create_dir_all(active.path.parent().unwrap()).unwrap();
        fs::write(&part_path, b"in-flight-bytes").unwrap();
        fs::write(&val_path, b"{}").unwrap();
        fs::write(&active.path, b"existing-target").unwrap();

        // After the mixed-case files exist on disk, a sibling window must still be blocked
        // on all three paths (destination, .part, and .part.validator).
        for target in [
            "Mixed/Resume.bin",
            "Mixed/Resume.bin.part",
            "Mixed/Resume.bin.part.validator",
        ] {
            assert!(
                Destination::reserve(&ctx_b, Scope::Cache, target, false).is_err(),
                "expected active mixed-case lease to block {target} after file creation"
            );
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        for folded in [
            "mixed/resume.bin",
            "mixed/resume.bin.part",
            "mixed/resume.bin.part.validator",
        ] {
            assert!(
                Destination::reserve(&ctx_b, Scope::Cache, folded, false).is_err(),
                "expected active Apple case-insensitive lease to block {folded}"
            );
        }

        drop(active);
        for target in [
            "Mixed/Resume.bin",
            "Mixed/Resume.bin.part",
            "Mixed/Resume.bin.part.validator",
        ] {
            let reacquired = Destination::reserve(&ctx_b, Scope::Cache, target, false);
            assert!(
                reacquired.is_ok(),
                "expected {target} to release cleanly on drop"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_alias_cannot_bypass_download_destination_exclusivity() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = PluginContext::new_unhosted(
            impasto::Runtime::default(),
            impasto::AppPaths::isolated(dir.path()).unwrap(),
            |_| false,
        );
        let cache = ctx.paths().cache_dir().unwrap();
        let real = cache.join("real");
        let link = cache.join("link");
        fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let first = Destination::reserve(&ctx, Scope::Cache, "real/asset.bin", true).unwrap();
        assert!(Destination::reserve(&ctx, Scope::Cache, "link/asset.bin", false).is_err());
        assert!(Destination::reserve(&ctx, Scope::Cache, "link/asset.bin.part", false).is_err());
        assert!(
            Destination::reserve(&ctx, Scope::Cache, "link/asset.bin.part.validator", false)
                .is_err()
        );
        drop(first);
        assert!(Destination::reserve(&ctx, Scope::Cache, "link/asset.bin", true).is_ok());

        // Intra-group symlink alias (alias.bin.part -> alias.bin) must also be rejected atomically.
        let alias_target = real.join("alias.bin");
        fs::write(&alias_target, b"x").unwrap();
        std::os::unix::fs::symlink(&alias_target, real.join("alias.bin.part")).unwrap();
        assert!(Destination::reserve(&ctx, Scope::Cache, "real/alias.bin", true).is_err());
    }
}

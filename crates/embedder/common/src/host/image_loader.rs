use base64::Engine as _;
use impasto::image::{ImageOutput, ImageRequest as ProviderRequest, MAX_ENCODED_IMAGE_BYTES};
use std::collections::HashMap;
use std::sync::Weak;
use std::time::Duration;
use tracing::Instrument as _;

use super::{
    Arc, BootError, Command, ImageDecoder, ImageError, ImageLoader, ImageReady, ImageRequest,
    Inbox, Mutex, TelemetryHub, images, lock,
};
use crate::images::animated::{AnimatedDecoder, AnimatedStream};

const MAX_CONCURRENT_PREFETCHES: usize = 2;

#[derive(Clone, Hash, PartialEq, Eq)]
struct JobKey {
    source: Arc<str>,
    bucket: u8,
}

type PendingAnimation = (
    Box<dyn AnimatedStream + Send>,
    Duration,
    impasto::FrameGeometry,
);

#[derive(Clone)]
enum JobOutcome {
    Decoded {
        size: [u32; 2],
        original_size: [u32; 2],
        animated: bool,
        pixels: Arc<[u8]>,
        geometry: impasto::FrameGeometry,
        gpu: Option<raster::GpuImage>,
        animation: Arc<Mutex<Option<PendingAnimation>>>,
    },
    Aliased {
        target: Arc<str>,
        keep_alive: Option<Arc<dyn std::any::Any + Send + Sync>>,
    },
    Missing,
    CodedError(engine::session::ImageErrorCode, String),
    Cancelled,
}

struct JobState {
    visible: usize,
    prefetch: usize,
    prefetch_gen: u64,
    promoted: bool,
    outcome: Option<JobOutcome>,
}

struct SharedJob {
    cancel: impasto::CancelToken,
    state: Mutex<JobState>,
    done: tokio::sync::Notify,
    promote: tokio::sync::Notify,
}

pub(super) struct ImageService {
    loader: Arc<Loader>,
    inbox: Weak<Inbox>,
    handle: tokio::runtime::Handle,
}

#[derive(Clone)]
struct AnimatedSpec {
    bytes: Arc<[u8]>,
    target: Option<images::DecodeTarget>,
    geometry: impasto::FrameGeometry,
}

struct Loader {
    registry: impasto::image::ImageRegistry,
    decoder: Arc<dyn ImageDecoder>,
    upload: Arc<Mutex<Option<raster::TextureFactory>>>,
    telemetry: Option<Arc<TelemetryHub>>,
    cache: Option<Arc<images::disk_cache::DiskImageCache>>,
    slots: Arc<tokio::sync::Semaphore>,
    prefetch_slots: Arc<tokio::sync::Semaphore>,
    jobs: Mutex<HashMap<JobKey, Arc<SharedJob>>>,
    inbox: Weak<Inbox>,
    handle: Option<tokio::runtime::Handle>,
    animations: Mutex<HashMap<JobKey, Arc<impasto::CancelToken>>>,
    animated_sources: Mutex<HashMap<JobKey, AnimatedSpec>>,
    paused_animations: Mutex<Vec<Arc<str>>>,
}

pub(super) fn new(
    registry: impasto::image::ImageRegistry,
    decoder: Arc<dyn ImageDecoder>,
    inbox: Weak<Inbox>,
    upload: Arc<Mutex<Option<raster::TextureFactory>>>,
    telemetry: Option<Arc<TelemetryHub>>,
    cache_directory: Option<&std::path::Path>,
) -> Result<(ImageLoader, Arc<ImageService>), BootError> {
    let rt = crate::rt::rt().map_err(BootError::Platform)?;
    let handle = rt.handle();
    let loader = Arc::new(Loader {
        registry,
        decoder,
        upload,
        telemetry,
        cache: cache_directory.map(|dir| Arc::new(images::disk_cache::DiskImageCache::new(dir))),
        slots: Arc::clone(&rt.decode_slots),
        prefetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PREFETCHES)),
        jobs: Mutex::new(HashMap::new()),
        inbox: Weak::clone(&inbox),
        handle: Some(handle.clone()),
        animations: Mutex::new(HashMap::new()),
        animated_sources: Mutex::new(HashMap::new()),
        paused_animations: Mutex::new(Vec::new()),
    });
    let service = Arc::new(ImageService {
        loader: Arc::clone(&loader),
        inbox: Weak::clone(&inbox),
        handle: handle.clone(),
    });
    let load_image: ImageLoader = Arc::new(move |request| {
        let inbox = Weak::clone(&inbox);
        let loader = Arc::clone(&loader);
        handle.spawn(async move {
            let request_id = request.generation;
            tracing::event!(
                name: "image_requested",
                target: "impasto::io",
                tracing::Level::DEBUG,
                trace_event = true,
                request_id
            );
            let ready = loader
                .load(request)
                .instrument(tracing::debug_span!(
                    target: "impasto::io",
                    "image_job",
                    request_id
                ))
                .await;
            if let Some(ready) = ready
                && let Some(inbox) = inbox.upgrade()
            {
                tracing::event!(
                    name: "image_ready",
                    target: "impasto::io",
                    tracing::Level::DEBUG,
                    trace_event = true,
                    request_id
                );
                inbox.post(Command::ImageReady(ready));
            }
        });
        true
    });
    Ok((load_image, service))
}

impl ImageService {
    pub(super) fn enqueue_prefetch(&self, source: String, bucket: u8, dpr: f32) {
        let loader = Arc::clone(&self.loader);
        let inbox = Weak::clone(&self.inbox);
        self.handle.spawn(async move {
            let source_arc: Arc<str> = Arc::from(source);
            if let Some(ready) = loader.prefetch(Arc::clone(&source_arc), bucket, dpr).await
                && let Some(inbox) = inbox.upgrade()
            {
                inbox.post(Command::PrefetchReady {
                    source: source_arc,
                    bucket,
                    ready,
                });
            }
        });
    }

    pub(super) fn cancel_prefetch(&self, source: &str) {
        self.loader.cancel_prefetch(source);
    }

    pub(super) fn clear_disk_cache(&self, id: u64, scope: engine::session::ImageCacheScope) {
        let cache = self.loader.cache.clone();
        let inbox = Weak::clone(&self.inbox);
        self.handle.spawn(async move {
            if let Some(cache) = cache
                && let Err(error) = cache.clear().await
            {
                tracing::warn!(target: "impasto::io", %error, "disk image cache clear failed");
            }
            if let Some(inbox) = inbox.upgrade() {
                inbox.post(Command::DiskCacheCleared(id, scope));
            }
        });
    }

    pub(super) fn sync_active_animations(&self, requirements: &[(Arc<str>, bool)], dpr: f32) {
        self.loader
            .sync_active_animations(requirements, images::scale_bucket(dpr));
    }

    pub(super) fn clear_inactive_animations(&self, requirements: &[(Arc<str>, bool)]) {
        self.loader.retain_active_animations(requirements, None);
        let mut sources = lock(&self.loader.animated_sources);
        sources.retain(|key, _| requirements.iter().any(|(source, _)| source == &key.source));
    }

    pub(super) fn stop_animation(&self, source: &str) {
        self.loader.stop_animation(source);
    }

    pub(super) fn forget_animation(&self, source: &str) {
        lock(&self.loader.animated_sources).retain(|key, _| key.source.as_ref() != source);
        self.stop_animation(source);
    }

    pub(super) fn stop_animation_scheme(&self, scheme: &str) {
        self.loader.stop_animation_scheme(scheme);
    }

    pub(super) fn stop_all_animations(&self) {
        self.loader.stop_all_animations();
    }

    pub(super) fn pause_animations(&self) {
        self.loader.pause_animations();
    }

    pub(super) fn take_paused_animations(&self) -> Vec<Arc<str>> {
        self.loader.take_paused_animations()
    }
}

impl Loader {
    async fn load(self: Arc<Self>, request: ImageRequest) -> Option<ImageReady> {
        if request.cancel.is_cancelled() {
            return None;
        }
        let key = JobKey {
            source: Arc::clone(&request.source),
            bucket: request.scale_bucket,
        };
        let job = {
            let mut jobs = lock(&self.jobs);
            let existing = jobs.get(&key).and_then(|job| {
                let mut state = lock(&job.state);
                if state.outcome.is_none() {
                    state.visible += 1;
                    if !state.promoted {
                        state.promoted = true;
                        job.promote.notify_waiters();
                    }
                    Some(Arc::clone(job))
                } else {
                    None
                }
            });
            if let Some(job) = existing {
                job
            } else {
                let job = Arc::new(SharedJob {
                    cancel: impasto::CancelToken::new(),
                    state: Mutex::new(JobState {
                        visible: 1,
                        prefetch: 0,
                        prefetch_gen: 0,
                        promoted: true,
                        outcome: None,
                    }),
                    done: tokio::sync::Notify::new(),
                    promote: tokio::sync::Notify::new(),
                });
                jobs.insert(key.clone(), Arc::clone(&job));
                let shared_request = ImageRequest {
                    dpr: request.dpr,
                    cancel: job.cancel.clone(),
                    source: Arc::clone(&request.source),
                    generation: request.generation,
                    scale_bucket: request.scale_bucket,
                    target: request.target,
                };
                tokio::spawn(Arc::clone(&self).drive_shared_job(
                    key.clone(),
                    Arc::clone(&job),
                    shared_request,
                    false,
                ));
                job
            }
        };
        let outcome = tokio::select! {
            biased;
            () = request.cancel.cancelled() => {
                self.release_visible(&key, &job);
                return None;
            }
            outcome = wait_job_outcome(&job) => outcome,
        };
        self.outcome_to_ready(
            &request.source,
            request.scale_bucket,
            request.generation,
            &outcome,
            true,
        )
    }

    async fn prefetch(
        self: Arc<Self>,
        source: Arc<str>,
        bucket: u8,
        dpr: f32,
    ) -> Option<ImageReady> {
        let key = JobKey {
            source: Arc::clone(&source),
            bucket,
        };
        let (job, my_gen) = {
            let mut jobs = lock(&self.jobs);
            let existing = jobs.get(&key).and_then(|job| {
                let mut state = lock(&job.state);
                if state.outcome.is_none() {
                    state.prefetch += 1;
                    state.prefetch_gen = state.prefetch_gen.wrapping_add(1);
                    Some((Arc::clone(job), state.prefetch_gen))
                } else {
                    None
                }
            });
            if let Some(found) = existing {
                found
            } else {
                let job = Arc::new(SharedJob {
                    cancel: impasto::CancelToken::new(),
                    state: Mutex::new(JobState {
                        visible: 0,
                        prefetch: 1,
                        prefetch_gen: 1,
                        promoted: false,
                        outcome: None,
                    }),
                    done: tokio::sync::Notify::new(),
                    promote: tokio::sync::Notify::new(),
                });
                jobs.insert(key.clone(), Arc::clone(&job));
                let shared_request = ImageRequest {
                    dpr,
                    cancel: job.cancel.clone(),
                    source: Arc::clone(&source),
                    generation: 0,
                    scale_bucket: bucket,
                    target: None,
                };
                tokio::spawn(Arc::clone(&self).drive_shared_job(
                    key.clone(),
                    Arc::clone(&job),
                    shared_request,
                    true,
                ));
                (job, 1)
            }
        };
        let outcome = wait_job_outcome(&job).await;
        if lock(&job.state).prefetch_gen != my_gen {
            return None;
        }
        self.outcome_to_ready(&source, bucket, 0, &outcome, false)
    }

    fn cancel_prefetch(&self, source: &str) {
        let matches: Vec<(JobKey, Arc<SharedJob>)> = {
            let jobs = lock(&self.jobs);
            jobs.iter()
                .filter(|(key, _)| key.source.as_ref() == source)
                .map(|(key, job)| (key.clone(), Arc::clone(job)))
                .collect()
        };
        for (key, job) in matches {
            let cancel = {
                let mut state = lock(&job.state);
                state.prefetch = 0;
                state.prefetch_gen = state.prefetch_gen.wrapping_add(1);
                state.visible == 0
            };
            if cancel {
                job.cancel.cancel();
                let mut jobs = lock(&self.jobs);
                if jobs.get(&key).is_some_and(|entry| Arc::ptr_eq(entry, &job)) {
                    jobs.remove(&key);
                }
            }
        }
    }

    fn release_visible(&self, key: &JobKey, job: &Arc<SharedJob>) {
        let cancel = {
            let mut state = lock(&job.state);
            state.visible = state.visible.saturating_sub(1);
            state.visible == 0 && state.prefetch == 0
        };
        if cancel {
            job.cancel.cancel();
            let mut jobs = lock(&self.jobs);
            if jobs.get(key).is_some_and(|entry| Arc::ptr_eq(entry, job)) {
                jobs.remove(key);
            }
        }
    }

    async fn drive_shared_job(
        self: Arc<Self>,
        key: JobKey,
        job: Arc<SharedJob>,
        request: ImageRequest,
        wait_prefetch_slot: bool,
    ) {
        let _prefetch_permit = if wait_prefetch_slot {
            let promoted = job.promote.notified();
            tokio::pin!(promoted);
            promoted.as_mut().enable();
            if lock(&job.state).promoted {
                None
            } else {
                tokio::select! {
                    biased;
                    () = job.cancel.cancelled() => {
                        self.finish_job(&key, &job, JobOutcome::Cancelled);
                        return;
                    }
                    () = &mut promoted => None,
                    permit = Arc::clone(&self.prefetch_slots).acquire_owned() => {
                        match permit {
                            Ok(permit) => Some(permit),
                            Err(_) => {
                                self.finish_job(&key, &job, JobOutcome::Cancelled);
                                return;
                            }
                        }
                    }
                }
            }
        } else {
            None
        };

        let cancel = job.cancel.clone();
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => JobOutcome::Cancelled,
            outcome = Arc::clone(&self).decode_to_outcome(request) => outcome,
        };
        self.finish_job(&key, &job, outcome);
    }

    fn finish_job(&self, key: &JobKey, job: &Arc<SharedJob>, outcome: JobOutcome) {
        {
            let mut jobs = lock(&self.jobs);
            if jobs.get(key).is_some_and(|entry| Arc::ptr_eq(entry, job)) {
                jobs.remove(key);
            }
        }
        lock(&job.state).outcome = Some(outcome);
        job.done.notify_waiters();
    }

    async fn decode_to_outcome(self: Arc<Self>, request: ImageRequest) -> JobOutcome {
        let cancel = request.cancel.clone();
        match self.decode(request).await {
            Ok(Some(outcome)) => outcome,
            Ok(None) => JobOutcome::Cancelled,
            Err(ImageError::Missing) => {
                if cancel.is_cancelled() {
                    JobOutcome::Cancelled
                } else {
                    JobOutcome::Missing
                }
            }
            Err(error) => {
                let (code, message) = error.into_parts();
                JobOutcome::CodedError(code, message)
            }
        }
    }

    fn outcome_to_ready(
        self: &Arc<Self>,
        source: &Arc<str>,
        bucket: u8,
        generation: u64,
        outcome: &JobOutcome,
        start_animation: bool,
    ) -> Option<ImageReady> {
        match outcome {
            JobOutcome::Cancelled => None,
            JobOutcome::Missing => Some(ImageReady::Missing {
                source: Arc::clone(source),
                generation,
            }),
            JobOutcome::CodedError(code, message) => Some(ImageReady::Failed {
                source: Arc::clone(source),
                generation,
                code: *code,
                message: message.clone(),
            }),
            JobOutcome::Aliased { target, keep_alive } => Some(ImageReady::Aliased {
                source: Arc::clone(source),
                generation,
                target: Arc::clone(target),
                keep_alive: keep_alive.clone(),
            }),
            JobOutcome::Decoded {
                size,
                original_size,
                animated,
                pixels,
                geometry,
                gpu,
                animation,
            } => {
                if start_animation
                    && let Some((stream, delay, anim_geometry)) = lock(animation).take()
                {
                    self.start_animation(Arc::clone(source), bucket, stream, delay, anim_geometry);
                }
                Some(ImageReady::Decoded(images::ImageHandle {
                    source: Arc::clone(source),
                    generation,
                    size: *size,
                    original_size: *original_size,
                    animated: *animated,
                    pixels: Arc::clone(pixels),
                    geometry: *geometry,
                    gpu: gpu.clone().map(Box::new),
                }))
            }
        }
    }

    fn start_animation(
        self: &Arc<Self>,
        source: Arc<str>,
        bucket: u8,
        stream: Box<dyn AnimatedStream + Send>,
        initial_delay: Duration,
        geometry: impasto::FrameGeometry,
    ) {
        let Some(rt) = &self.handle else {
            return;
        };
        let cancel = Arc::new(impasto::CancelToken::new());
        let key = JobKey {
            source: Arc::clone(&source),
            bucket,
        };
        if let Some(previous) = lock(&self.animations).insert(key.clone(), Arc::clone(&cancel)) {
            previous.cancel();
        }
        let loader = Arc::clone(self);
        rt.spawn(loader.drive_animation(key, cancel, stream, initial_delay, geometry));
    }

    async fn drive_animation(
        self: Arc<Self>,
        key: JobKey,
        cancel: Arc<impasto::CancelToken>,
        stream: Box<dyn AnimatedStream + Send>,
        initial_delay: Duration,
        geometry: impasto::FrameGeometry,
    ) {
        let mut stream = Some(stream);
        let mut deadline = tokio::time::Instant::now() + initial_delay;
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                () = tokio::time::sleep_until(deadline) => {}
            }
            if cancel.is_cancelled() {
                break;
            }
            let Some(mut active_stream) = stream.take() else {
                break;
            };
            let source = Arc::clone(&key.source);
            let cancel_blocking = Arc::clone(&cancel);
            let now_target = tokio::time::Instant::now();
            let upload = Arc::clone(&self.upload);
            let step = tokio::task::spawn_blocking(move || {
                let first = active_stream.next_frame();
                let mut current = match first {
                    Ok(Some(frame)) => frame,
                    Ok(None) => return (active_stream, Ok(None), Duration::ZERO),
                    Err(err) => return (active_stream, Err(err), Duration::ZERO),
                };
                let mut total_delay = current.delay;
                let mut simulated = deadline + current.delay;
                let mut skipped = 0u32;
                while simulated < now_target && skipped < 8 && !cancel_blocking.is_cancelled() {
                    match active_stream.next_frame() {
                        Ok(Some(next)) => {
                            simulated += next.delay;
                            total_delay += next.delay;
                            current = next;
                            skipped += 1;
                        }
                        Ok(None) | Err(_) => break,
                    }
                }
                let mut handle = images::ImageHandle {
                    source,
                    generation: 0,
                    size: current.size,
                    original_size: current.original_size,
                    animated: true,
                    pixels: current.pixels,
                    geometry,
                    gpu: None,
                };
                let factory = lock(&upload).clone();
                if !cancel_blocking.is_cancelled() {
                    images::attach_upload(&mut handle, factory.as_ref());
                }
                (active_stream, Ok(Some(handle)), total_delay)
            })
            .await;
            let Ok((returned_stream, result, advanced)) = step else {
                break;
            };
            stream = Some(returned_stream);
            if cancel.is_cancelled() {
                break;
            }
            match result {
                Ok(Some(handle)) => {
                    let Some(inbox) = self.inbox.upgrade() else {
                        break;
                    };
                    inbox.post(Command::AnimationFrame {
                        bucket: key.bucket,
                        handle,
                        playback: Arc::clone(&cancel),
                    });
                    let now = tokio::time::Instant::now();
                    deadline = (deadline + advanced).max(
                        now + Duration::from_millis(u64::from(
                            images::animated::MIN_FRAME_DELAY_MS,
                        )),
                    );
                }
                Ok(None) | Err(_) => break,
            }
        }
        // Keep the playback marker until unmount, even after a finite stream ends.
    }

    fn retain_active_animations(&self, requirements: &[(Arc<str>, bool)], bucket: Option<u8>) {
        lock(&self.animations).retain(|key, token| {
            let keep = bucket.is_none_or(|bucket| key.bucket == bucket)
                && requirements.iter().any(|(source, _)| source == &key.source);
            if !keep {
                token.cancel();
            }
            keep
        });
    }

    fn sync_active_animations(self: &Arc<Self>, requirements: &[(Arc<str>, bool)], bucket: u8) {
        self.retain_active_animations(requirements, Some(bucket));
        let Some(rt) = &self.handle else {
            return;
        };
        let sources = lock(&self.animated_sources);
        let mut animations = lock(&self.animations);
        for (source, _) in requirements {
            let key = JobKey {
                source: Arc::clone(source),
                bucket,
            };
            let Some(spec) = sources.get(&key) else {
                continue;
            };
            if animations.contains_key(&key) {
                continue;
            }
            let cancel = Arc::new(impasto::CancelToken::new());
            animations.insert(key.clone(), Arc::clone(&cancel));
            let spec = spec.clone();
            let loader = Arc::clone(self);
            rt.spawn(async move {
                let geometry = spec.geometry;
                let stream = tokio::task::spawn_blocking(move || {
                    let mut stream = AnimatedDecoder::open(spec.bytes, spec.target).ok()?;
                    let first = stream.next_frame().ok()??;
                    Some((stream, first.delay))
                })
                .await;
                if let Ok(Some((stream, delay))) = stream
                    && !cancel.is_cancelled()
                {
                    loader
                        .drive_animation(key, cancel, stream, delay, geometry)
                        .await;
                }
            });
        }
    }

    fn remember_animation(&self, request: &ImageRequest, spec: AnimatedSpec) {
        let mut sources = lock(&self.animated_sources);
        let key = JobKey {
            source: Arc::clone(&request.source),
            bucket: request.scale_bucket,
        };
        if sources.len() >= 64 && !sources.contains_key(&key) {
            let playing = lock(&self.animations);
            if let Some(old) = sources
                .keys()
                .find(|old| !playing.contains_key(*old))
                .cloned()
            {
                sources.remove(&old);
            }
        }
        sources.insert(key, spec);
    }

    fn stop_animation(&self, source: &str) {
        let mut animations = lock(&self.animations);
        animations.retain(|key, token| {
            let stop = key.source.as_ref() == source;
            if stop {
                token.cancel();
            }
            !stop
        });
    }

    fn stop_animation_scheme(&self, scheme: &str) {
        lock(&self.animated_sources).retain(|key, _| {
            !key.source
                .split_once(':')
                .is_some_and(|(s, _)| s.eq_ignore_ascii_case(scheme))
        });
        let mut animations = lock(&self.animations);
        animations.retain(|key, token| {
            let stop = key
                .source
                .split_once(':')
                .is_some_and(|(s, _)| s.eq_ignore_ascii_case(scheme));
            if stop {
                token.cancel();
            }
            !stop
        });
    }

    fn stop_all_animations(&self) {
        lock(&self.animated_sources).clear();
        let mut animations = lock(&self.animations);
        for (_, token) in animations.drain() {
            token.cancel();
        }
        lock(&self.paused_animations).clear();
    }

    fn pause_animations(&self) {
        let mut animations = lock(&self.animations);
        if animations.is_empty() {
            return;
        }
        let mut paused = lock(&self.paused_animations);
        for (key, token) in animations.drain() {
            token.cancel();
            if !paused.iter().any(|existing| existing == &key.source) {
                paused.push(key.source);
            }
        }
    }

    fn take_paused_animations(&self) -> Vec<Arc<str>> {
        std::mem::take(&mut *lock(&self.paused_animations))
    }

    async fn decode(
        self: Arc<Self>,
        request: ImageRequest,
    ) -> Result<Option<JobOutcome>, ImageError> {
        let input = if let Some(provider) = self.registry.provider(&request.source) {
            let output = provider
                .load(ProviderRequest {
                    uri: Arc::clone(&request.source),
                    target_pixels: request.target.map(images::DecodeTarget::pixels),
                    dpr: request.dpr,
                    cancel: request.cancel.clone(),
                })
                .await
                .map_err(|msg| ImageError::coded(engine::session::ImageErrorCode::Provider, msg))?;
            match output {
                ImageOutput::External { key, keep_alive } => {
                    if key.strip_prefix("external:").is_none_or(str::is_empty) {
                        return Err(ImageError::coded(
                            engine::session::ImageErrorCode::Provider,
                            "provider returned an invalid external texture key",
                        ));
                    }
                    return Ok(Some(JobOutcome::Aliased {
                        target: key,
                        keep_alive,
                    }));
                }
                ImageOutput::Encoded { bytes, geometry } => DecodeInput::Encoded(bytes, geometry),
                ImageOutput::Rgba {
                    width,
                    height,
                    pixels,
                    geometry,
                } => DecodeInput::Rgba([width, height], pixels, geometry),
            }
        } else if request.source.starts_with("https://") {
            let bytes = images::remote::fetch(
                &request.source,
                self.telemetry.as_ref(),
                self.cache.as_deref(),
            )
            .instrument(tracing::debug_span!(
                target: "impasto::io",
                "image_fetch",
                request_id = request.generation
            ))
            .await?;
            DecodeInput::Encoded(bytes, Default::default())
        } else if request.source.starts_with("http://") {
            return Err(ImageError::coded(
                engine::session::ImageErrorCode::Unsupported,
                "image URL must be https",
            ));
        } else if request.source.starts_with("data:") {
            DecodeInput::Encoded(decode_data_image(&request.source)?, Default::default())
        } else if request.source.starts_with("sandbox:") || request.source.starts_with("file:") {
            return Err(ImageError::coded(
                engine::session::ImageErrorCode::Unsupported,
                "scoped images require @impasto/file-system",
            ));
        } else {
            DecodeInput::Asset
        };
        let permit = Arc::clone(&self.slots)
            .acquire_owned()
            .await
            .map_err(|err| ImageError::Failed(err.to_string()))?;
        let factory = lock(&self.upload).clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            self.finish_decode(request, input, factory)
        })
        .await
        .map_err(|err| ImageError::Failed(err.to_string()))?
    }

    fn finish_decode(
        &self,
        request: ImageRequest,
        input: DecodeInput,
        factory: Option<raster::TextureFactory>,
    ) -> Result<Option<JobOutcome>, ImageError> {
        if request.cancel.is_cancelled() {
            return Ok(None);
        }
        let span = tracing::debug_span!(
            target: "impasto::io",
            "image_decode",
            request_id = request.generation
        )
        .entered();
        let mut animation = None;
        let mut animated_spec = None;
        let mut handle = match input {
            DecodeInput::Encoded(bytes, geometry) => {
                if bytes.len() > MAX_ENCODED_IMAGE_BYTES {
                    return Err(ImageError::coded(
                        engine::session::ImageErrorCode::TooLarge,
                        "image body exceeds limit",
                    ));
                }
                if AnimatedDecoder::is_animated(&bytes) {
                    let (handle, stream, delay) =
                        decode_animated_frame0(&request, Arc::clone(&bytes), geometry)?;
                    animated_spec = Some(AnimatedSpec {
                        bytes,
                        target: request.target,
                        geometry,
                    });
                    animation = Some((stream, delay, handle.geometry));
                    handle
                } else {
                    let mut handle =
                        self.decoder
                            .decode_bytes_sized(&request.source, &bytes, request.target)?;
                    handle.geometry = geometry;
                    handle
                }
            }
            DecodeInput::Rgba(size, pixels, geometry) => {
                let [width, height] = size;
                if !images::pixel_count_ok(size) {
                    return Err(ImageError::coded(
                        engine::session::ImageErrorCode::TooLarge,
                        "invalid RGBA geometry",
                    ));
                }
                if size.contains(&0)
                    || pixels.len() as u64 != u64::from(width) * u64::from(height) * 4
                {
                    return Err(ImageError::coded(
                        engine::session::ImageErrorCode::Decode,
                        "invalid RGBA geometry",
                    ));
                }
                images::ImageHandle {
                    source: Arc::clone(&request.source),
                    generation: request.generation,
                    size,
                    original_size: size,
                    animated: false,
                    pixels: pixels.into(),
                    geometry,
                    gpu: None,
                }
            }
            DecodeInput::Asset => {
                if let Some(res) = self
                    .decoder
                    .load_asset_bytes(&request.source, request.scale_bucket)
                {
                    let bytes = res?;
                    if bytes.len() > MAX_ENCODED_IMAGE_BYTES {
                        return Err(ImageError::coded(
                            engine::session::ImageErrorCode::TooLarge,
                            "image body exceeds limit",
                        ));
                    }
                    if AnimatedDecoder::is_animated(&bytes) {
                        let geometry = impasto::FrameGeometry::default();
                        let (handle, stream, delay) =
                            decode_animated_frame0(&request, Arc::clone(&bytes), geometry)?;
                        animated_spec = Some(AnimatedSpec {
                            bytes,
                            target: request.target,
                            geometry,
                        });
                        animation = Some((stream, delay, handle.geometry));
                        handle
                    } else {
                        self.decoder
                            .decode_bytes_sized(&request.source, &bytes, request.target)?
                    }
                } else {
                    self.decoder.decode_sized(
                        &request.source,
                        request.scale_bucket,
                        request.target,
                    )?
                }
            }
        };
        drop(span);
        if request.cancel.is_cancelled() {
            return Ok(None);
        }
        if !images::pixel_count_ok(handle.size) {
            return Err(ImageError::coded(
                engine::session::ImageErrorCode::TooLarge,
                "invalid image geometry",
            ));
        }
        if !handle.geometry.is_valid() || handle.size.contains(&0) {
            return Err(ImageError::coded(
                engine::session::ImageErrorCode::Decode,
                "invalid image geometry",
            ));
        }
        if let Some(spec) = animated_spec {
            self.remember_animation(&request, spec);
        }
        handle.source = request.source;
        handle.generation = request.generation;
        if let Some(factory) = factory {
            let current = lock(&self.upload)
                .as_ref()
                .map(raster::TextureFactory::device_generation);
            if current == Some(factory.device_generation()) && !request.cancel.is_cancelled() {
                let _span = tracing::debug_span!(
                    target: "impasto::io",
                    "image_upload",
                    request_id = handle.generation
                )
                .entered();
                images::attach_upload(&mut handle, Some(&factory));
            }
        }
        Ok(Some(JobOutcome::Decoded {
            size: handle.size,
            original_size: handle.original_size,
            animated: handle.animated,
            pixels: handle.pixels,
            geometry: handle.geometry,
            gpu: handle.gpu.map(|gpu| *gpu),
            animation: Arc::new(Mutex::new(animation)),
        }))
    }
}

fn decode_animated_frame0(
    request: &ImageRequest,
    bytes: Arc<[u8]>,
    geometry: impasto::FrameGeometry,
) -> Result<
    (
        images::ImageHandle,
        Box<dyn AnimatedStream + Send>,
        Duration,
    ),
    ImageError,
> {
    let mut stream = AnimatedDecoder::open(bytes, request.target)?;
    let frame0 = stream.next_frame()?.ok_or_else(|| {
        ImageError::coded(
            engine::session::ImageErrorCode::Decode,
            "animated image has no initial frame",
        )
    })?;
    let handle = images::ImageHandle {
        source: Arc::clone(&request.source),
        generation: request.generation,
        size: frame0.size,
        original_size: frame0.original_size,
        animated: true,
        pixels: frame0.pixels,
        geometry,
        gpu: None,
    };
    Ok((handle, stream, frame0.delay))
}

async fn wait_job_outcome(job: &SharedJob) -> JobOutcome {
    loop {
        let notified = job.done.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if let Some(outcome) = lock(&job.state).outcome.clone() {
            return outcome;
        }
        notified.await;
    }
}

fn decode_data_image(source: &str) -> Result<Arc<[u8]>, ImageError> {
    let invalid = || {
        ImageError::coded(
            engine::session::ImageErrorCode::Decode,
            "invalid data image",
        )
    };
    let unsupported = || {
        ImageError::coded(
            engine::session::ImageErrorCode::Unsupported,
            "invalid data image",
        )
    };
    let over_limit = || {
        ImageError::coded(
            engine::session::ImageErrorCode::TooLarge,
            "image body exceeds limit",
        )
    };
    let (media, data) = source.split_once(',').ok_or_else(invalid)?;
    if data.len() > images::IMAGE_BODY_LIMIT.div_ceil(3) * 4 {
        return Err(over_limit());
    }
    let valid_signature: fn(&[u8]) -> bool = match media {
        "data:image/png;base64" => |bytes| bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "data:image/jpeg;base64" => |bytes| bytes.starts_with(b"\xff\xd8\xff"),
        "data:image/webp;base64" => {
            |bytes| bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")
        }
        "data:image/gif;base64" => {
            |bytes| bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
        }
        _ => return Err(unsupported()),
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|_| invalid())?;
    if bytes.len() > images::IMAGE_BODY_LIMIT {
        return Err(over_limit());
    }
    if !valid_signature(&bytes) {
        return Err(invalid());
    }
    Ok(bytes.into())
}

enum DecodeInput {
    Asset,
    Encoded(Arc<[u8]>, impasto::FrameGeometry),
    Rgba([u32; 2], Vec<u8>, impasto::FrameGeometry),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Condvar;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[derive(Default)]
    struct SlowDecoder {
        started: AtomicUsize,
        release: (Mutex<bool>, Condvar),
    }

    impl ImageDecoder for SlowDecoder {
        fn decode(&self, _: &str) -> Result<images::ImageHandle, ImageError> {
            self.started.fetch_add(1, Ordering::SeqCst);
            let (open, signal) = &self.release;
            let (_guard, timeout) = signal
                .wait_timeout_while(lock(open), Duration::from_secs(10), |open| !*open)
                .unwrap();
            assert!(!timeout.timed_out(), "blocking worker starved");
            Err(ImageError::Missing)
        }
    }

    #[tokio::test]
    async fn shared_outcome_wakes_all_waiting_decodes() {
        use std::future::Future as _;
        let job = SharedJob {
            cancel: impasto::CancelToken::new(),
            state: Mutex::new(JobState {
                visible: 2,
                prefetch: 0,
                prefetch_gen: 0,
                promoted: true,
                outcome: None,
            }),
            done: tokio::sync::Notify::new(),
            promote: tokio::sync::Notify::new(),
        };
        let mut first = std::pin::pin!(wait_job_outcome(&job));
        let mut second = std::pin::pin!(wait_job_outcome(&job));
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(first.as_mut().poll(&mut context).is_pending());
        assert!(second.as_mut().poll(&mut context).is_pending());

        lock(&job.state).outcome = Some(JobOutcome::Missing);
        job.done.notify_waiters();
        let (first, second) = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(first, second)
        })
        .await
        .unwrap();
        assert!(matches!(first, JobOutcome::Missing));
        assert!(matches!(second, JobOutcome::Missing));
        assert!(matches!(wait_job_outcome(&job).await, JobOutcome::Missing));
    }

    #[tokio::test]
    async fn https_provider_gets_physical_target_and_density_before_network_fetch() {
        struct Provider;
        impl impasto::image::ImageProvider for Provider {
            fn load(
                &self,
                request: ProviderRequest,
            ) -> std::pin::Pin<Box<dyn Future<Output = Result<ImageOutput, String>> + Send>>
            {
                Box::pin(async move {
                    assert_eq!(&*request.uri, "https://fixture.invalid/avatar");
                    assert_eq!(request.target_pixels, Some([128, 64]));
                    assert_eq!(request.dpr, 1.75);
                    Ok(ImageOutput::External {
                        key: Arc::from("external:avatar"),
                        keep_alive: None,
                    })
                })
            }
        }

        let registry = impasto::image::ImageRegistry::default();
        let _registration = registry.register_scheme("https", Arc::new(Provider));
        let loader = Arc::new(Loader {
            registry,
            decoder: Arc::new(SlowDecoder::default()),
            upload: Default::default(),
            telemetry: None,
            cache: None,
            slots: Arc::new(tokio::sync::Semaphore::new(0)),
            prefetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PREFETCHES)),
            jobs: Mutex::new(HashMap::new()),
            inbox: Weak::new(),
            handle: None,
            animations: Mutex::new(HashMap::new()),
            animated_sources: Mutex::new(HashMap::new()),
            paused_animations: Mutex::new(Vec::new()),
        });
        let source = "https://fixture.invalid/avatar";
        let mut cache = images::ImageCache::new();
        cache.set_layout_targets([(Arc::from(source), [50., 20.])].into(), 1.75);
        let request = cache.request_at_scale(source, 2, 1.75).unwrap();
        let resolved = loader.load(request).await;
        assert!(
            matches!(resolved, Some(ImageReady::Aliased { target, .. }) if &*target == "external:avatar")
        );
    }

    #[test]
    fn queued_decodes_leave_blocking_capacity_and_cancel_promptly() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(3)
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let decoder = Arc::new(SlowDecoder::default());
            let loader = Arc::new(Loader {
                registry: Default::default(),
                decoder: Arc::clone(&decoder) as _,
                upload: Default::default(),
                telemetry: None,
                cache: None,
                slots: Arc::new(tokio::sync::Semaphore::new(2)),
                prefetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PREFETCHES)),
                jobs: Mutex::new(HashMap::new()),
                inbox: Weak::new(),
                handle: None,
                animations: Mutex::new(HashMap::new()),
                animated_sources: Mutex::new(HashMap::new()),
                paused_animations: Mutex::new(Vec::new()),
            });
            let mut cache = images::ImageCache::new();
            let mut tasks = Vec::new();
            for i in 0..32 {
                let request = cache.request(&format!("asset:{i}"), 1).unwrap();
                tasks.push(tokio::spawn(Arc::clone(&loader).load(request)));
            }
            tokio::time::timeout(Duration::from_secs(5), async {
                while decoder.started.load(Ordering::SeqCst) < 2 {
                    tokio::task::yield_now().await;
                }
                // Same blocking lane used by SQLite and other blocking plugins.
                tokio::task::spawn_blocking(|| ()).await.unwrap();
                cache.trim();
                for task in tasks {
                    assert!(task.await.unwrap().is_none());
                }
            })
            .await
            .unwrap();
            assert_eq!(decoder.started.load(Ordering::SeqCst), 2);
            *lock(&decoder.release.0) = true;
            decoder.release.1.notify_all();
        });
    }

    struct BlockingAssetDecoder {
        decodes: AtomicUsize,
        started: AtomicUsize,
        release: (Mutex<bool>, Condvar),
    }

    impl Default for BlockingAssetDecoder {
        fn default() -> Self {
            Self {
                decodes: AtomicUsize::new(0),
                started: AtomicUsize::new(0),
                release: (Mutex::new(false), Condvar::new()),
            }
        }
    }

    impl ImageDecoder for BlockingAssetDecoder {
        fn decode(&self, source: &str) -> Result<images::ImageHandle, ImageError> {
            self.decodes.fetch_add(1, Ordering::SeqCst);
            self.started.fetch_add(1, Ordering::SeqCst);
            let (open, signal) = &self.release;
            let (_guard, timeout) = signal
                .wait_timeout_while(lock(open), Duration::from_secs(10), |open| !*open)
                .unwrap();
            assert!(!timeout.timed_out(), "blocking worker starved");
            Ok(images::ImageHandle {
                source: Arc::from(source),
                generation: 0,
                size: [2, 2],
                original_size: [2, 2],
                animated: false,
                pixels: vec![255; 16].into(),
                geometry: Default::default(),
                gpu: None,
            })
        }
    }

    #[tokio::test]
    async fn prefetch_shares_job_with_visible_load_and_cancel_prefetch_keeps_visible_alive() {
        let decoder = Arc::new(BlockingAssetDecoder::default());
        let loader = Arc::new(Loader {
            registry: Default::default(),
            decoder: Arc::clone(&decoder) as _,
            upload: Default::default(),
            telemetry: None,
            cache: None,
            slots: Arc::new(tokio::sync::Semaphore::new(2)),
            prefetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PREFETCHES)),
            jobs: Mutex::new(HashMap::new()),
            inbox: Weak::new(),
            handle: None,
            animations: Mutex::new(HashMap::new()),
            animated_sources: Mutex::new(HashMap::new()),
            paused_animations: Mutex::new(Vec::new()),
        });
        let source = "asset:hero";
        let prefetch_task = tokio::spawn(Arc::clone(&loader).prefetch(Arc::from(source), 2, 2.0));
        while decoder.started.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        let mut cache = images::ImageCache::new();
        let visible_req = cache.request_at_scale(source, 2, 2.0).unwrap();
        let visible_task = tokio::spawn(Arc::clone(&loader).load(visible_req));
        tokio::task::yield_now().await;

        loader.cancel_prefetch(source);
        *lock(&decoder.release.0) = true;
        decoder.release.1.notify_all();

        let visible_res = visible_task.await.unwrap();
        let prefetch_res = prefetch_task.await.unwrap();
        assert_eq!(decoder.decodes.load(Ordering::SeqCst), 1);
        assert!(matches!(visible_res, Some(ImageReady::Decoded(_))));
        assert!(prefetch_res.is_none());
    }

    #[tokio::test]
    async fn standalone_prefetch_populates_image_cache_and_clear_memory_resets() {
        let decoder = Arc::new(BlockingAssetDecoder::default());
        *lock(&decoder.release.0) = true;
        let loader = Arc::new(Loader {
            registry: Default::default(),
            decoder: Arc::clone(&decoder) as _,
            upload: Default::default(),
            telemetry: None,
            cache: None,
            slots: Arc::new(tokio::sync::Semaphore::new(2)),
            prefetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PREFETCHES)),
            jobs: Mutex::new(HashMap::new()),
            inbox: Weak::new(),
            handle: None,
            animations: Mutex::new(HashMap::new()),
            animated_sources: Mutex::new(HashMap::new()),
            paused_animations: Mutex::new(Vec::new()),
        });
        let source = "asset:prefetched";
        let Some(ImageReady::Decoded(handle)) = loader.prefetch(Arc::from(source), 2, 2.0).await
        else {
            panic!("expected decoded prefetch");
        };
        let mut cache = images::ImageCache::new();
        cache.apply_prefetched(2, handle);
        assert!(cache.request_at_scale(source, 2, 2.0).is_none());
        cache.clear_inactive_memory_sources();
        assert!(cache.request_at_scale(source, 2, 2.0).is_some());
    }

    #[tokio::test]
    async fn animated_gif_emits_frames_and_stops_on_zero_subscribers() {
        struct GifBytesDecoder(Arc<[u8]>);
        impl ImageDecoder for GifBytesDecoder {
            fn decode(&self, _: &str) -> Result<images::ImageHandle, ImageError> {
                Err(ImageError::Missing)
            }
            fn load_asset_bytes(
                &self,
                source: &str,
                _: u8,
            ) -> Option<Result<Arc<[u8]>, ImageError>> {
                (source == "asset:spin.gif").then(|| Ok(Arc::clone(&self.0)))
            }
        }

        let mut gif_bytes = Vec::new();
        let palette = [255, 0, 0, 0, 255, 0];
        let mut enc = gif::Encoder::new(&mut gif_bytes, 2, 2, &palette).unwrap();
        enc.set_repeat(gif::Repeat::Infinite).unwrap();
        for color in [0u8, 1u8] {
            let mut frame = gif::Frame::from_palette_pixels(2, 2, vec![color; 4], Vec::new(), None);
            frame.delay = 2;
            enc.write_frame(&frame).unwrap();
        }
        drop(enc);

        let inbox = Arc::new(Inbox::new());
        let decoder = Arc::new(GifBytesDecoder(Arc::from(gif_bytes)));
        let (load_image, service) = new(
            Default::default(),
            decoder,
            Arc::downgrade(&inbox),
            Default::default(),
            None,
            None,
        )
        .unwrap();

        let mut cache = images::ImageCache::new();
        let source = "asset:spin.gif";
        let req = cache.request_at_scale(source, 1, 1.0).unwrap();
        assert!(load_image(req));

        let mut saw_ready = false;
        let mut saw_anim_frame = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline && !(saw_ready && saw_anim_frame) {
            while let Some(cmd) = inbox.pop() {
                match cmd {
                    Command::ImageReady(ImageReady::Decoded(_)) => saw_ready = true,
                    Command::AnimationFrame { handle, .. } if &*handle.source == source => {
                        saw_anim_frame = true;
                    }
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(saw_ready && saw_anim_frame);

        service.sync_active_animations(&[], 1.0);
        while inbox.pop().is_some() {}
        assert!(lock(&service.loader.animations).is_empty());
    }
}

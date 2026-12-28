use embedder::plugin::image::{
    ImageOutput, ImageRequest as ProviderRequest, MAX_ENCODED_IMAGE_BYTES,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::Instrument as _;

use super::jobs::{JobKey, JobOutcome, Loader};
use super::{AnimatedSpec, lock};
use crate::host::images::animated::{AnimatedDecoder, AnimatedStream, MIN_FRAME_DELAY_MS};
use crate::host::images::{
    DecodeTarget, ImageError, ImageHandle, ImageRequest, PackagedDecodeAttempt, attach_upload,
    decode_data_image, pixel_count_ok, remote,
};

impl Loader {
    pub(super) fn start_animation(
        self: &Arc<Self>,
        source: Arc<str>,
        bucket: u8,
        stream: Box<dyn AnimatedStream + Send>,
        initial_delay: Duration,
        geometry: embedder::plugin::FrameGeometry,
    ) {
        let Some(rt) = &self.handle else {
            return;
        };
        let cancel = Arc::new(embedder::plugin::CancelToken::new());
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
        cancel: Arc<embedder::plugin::CancelToken>,
        stream: Box<dyn AnimatedStream + Send>,
        initial_delay: Duration,
        geometry: embedder::plugin::FrameGeometry,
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
                let mut handle = ImageHandle {
                    source,
                    generation: 0,
                    size: current.size,
                    original_size: current.original_size,
                    animated: true,
                    pixels: current.pixels,
                    geometry,
                    gpu: None,
                    hardware: None,
                };
                let factory = lock(&upload).clone();
                if !cancel_blocking.is_cancelled() {
                    attach_upload(&mut handle, factory.as_ref());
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
                    if !self
                        .sink
                        .on_animation_frame(key.bucket, handle, Arc::clone(&cancel))
                    {
                        break;
                    }
                    let now = tokio::time::Instant::now();
                    deadline = (deadline + advanced)
                        .max(now + Duration::from_millis(u64::from(MIN_FRAME_DELAY_MS)));
                }
                Ok(None) | Err(_) => break,
            }
        }
        // Keep the playback marker until unmount, even after a finite stream ends.
    }

    pub(super) fn retain_active_animations(
        &self,
        requirements: &[(Arc<str>, bool)],
        bucket: Option<u8>,
    ) {
        lock(&self.animations).retain(|key, token| {
            let keep = bucket.is_none_or(|bucket| key.bucket == bucket)
                && requirements.iter().any(|(source, _)| source == &key.source);
            if !keep {
                token.cancel();
            }
            keep
        });
    }

    pub(super) fn sync_active_animations(
        self: &Arc<Self>,
        requirements: &[(Arc<str>, bool)],
        bucket: u8,
    ) {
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
            let cancel = Arc::new(embedder::plugin::CancelToken::new());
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

    pub(super) fn stop_animation(&self, source: &str) {
        let mut animations = lock(&self.animations);
        animations.retain(|key, token| {
            let stop = key.source.as_ref() == source;
            if stop {
                token.cancel();
            }
            !stop
        });
    }

    pub(super) fn stop_animation_scheme(&self, scheme: &str) {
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

    pub(super) fn stop_all_animations(&self) {
        lock(&self.animated_sources).clear();
        let mut animations = lock(&self.animations);
        for (_, token) in animations.drain() {
            token.cancel();
        }
        lock(&self.paused_animations).clear();
    }

    pub(super) fn pause_animations(&self) {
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

    pub(super) fn take_paused_animations(&self) -> Vec<Arc<str>> {
        std::mem::take(&mut *lock(&self.paused_animations))
    }

    pub(super) async fn decode(
        self: Arc<Self>,
        request: ImageRequest,
    ) -> Result<Option<JobOutcome>, ImageError> {
        let input = if let Some(provider) = self.registry.provider(&request.source) {
            let output = provider
                .load(ProviderRequest {
                    uri: Arc::clone(&request.source),
                    target_pixels: request.target.map(DecodeTarget::pixels),
                    dpr: request.dpr,
                    cancel: request.cancel.clone(),
                })
                .await
                .map_err(|msg| ImageError::coded(crate::session::ImageErrorCode::Provider, msg))?;
            match output {
                ImageOutput::External { key, keep_alive } => {
                    if key.strip_prefix("external:").is_none_or(str::is_empty) {
                        return Err(ImageError::coded(
                            crate::session::ImageErrorCode::Provider,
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
            let bytes = remote::fetch(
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
                crate::session::ImageErrorCode::Unsupported,
                "image URL must be https",
            ));
        } else if request.source.starts_with("data:") {
            DecodeInput::Encoded(decode_data_image(&request.source)?, Default::default())
        } else if request.source.starts_with("sandbox:") || request.source.starts_with("file:") {
            return Err(ImageError::coded(
                crate::session::ImageErrorCode::Unsupported,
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
        factory: Option<crate::raster::TextureFactory>,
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
                        crate::session::ImageErrorCode::TooLarge,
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
                if !pixel_count_ok(size) {
                    return Err(ImageError::coded(
                        crate::session::ImageErrorCode::TooLarge,
                        "invalid RGBA geometry",
                    ));
                }
                if size.contains(&0)
                    || pixels.len() as u64 != u64::from(width) * u64::from(height) * 4
                {
                    return Err(ImageError::coded(
                        crate::session::ImageErrorCode::Decode,
                        "invalid RGBA geometry",
                    ));
                }
                ImageHandle {
                    source: Arc::clone(&request.source),
                    generation: request.generation,
                    size,
                    original_size: size,
                    animated: false,
                    pixels: pixels.into(),
                    geometry,
                    gpu: None,
                    hardware: None,
                }
            }
            DecodeInput::Asset => {
                let direct_attempt = self.decoder.try_decode_packaged_sized(
                    &request.source,
                    request.scale_bucket,
                    request.target,
                    MAX_ENCODED_IMAGE_BYTES,
                );
                match direct_attempt {
                    Some(Ok(PackagedDecodeAttempt::Decoded(handle))) => handle,
                    Some(Err(err)) => return Err(err),
                    Some(Ok(PackagedDecodeAttempt::FallbackToBytes)) | None => {
                        if let Some(res) = self
                            .decoder
                            .load_asset_bytes(&request.source, request.scale_bucket)
                        {
                            let bytes = res?;
                            if bytes.len() > MAX_ENCODED_IMAGE_BYTES {
                                return Err(ImageError::coded(
                                    crate::session::ImageErrorCode::TooLarge,
                                    "image body exceeds limit",
                                ));
                            }
                            if AnimatedDecoder::is_animated(&bytes) {
                                let geometry = embedder::plugin::FrameGeometry::default();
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
                                self.decoder.decode_bytes_sized(
                                    &request.source,
                                    &bytes,
                                    request.target,
                                )?
                            }
                        } else {
                            self.decoder.decode_sized(
                                &request.source,
                                request.scale_bucket,
                                request.target,
                            )?
                        }
                    }
                }
            }
        };
        drop(span);
        if request.cancel.is_cancelled() {
            return Ok(None);
        }
        if !pixel_count_ok(handle.size) {
            return Err(ImageError::coded(
                crate::session::ImageErrorCode::TooLarge,
                "invalid image geometry",
            ));
        }
        if !handle.geometry.is_valid() || handle.size.contains(&0) {
            return Err(ImageError::coded(
                crate::session::ImageErrorCode::Decode,
                "invalid image geometry",
            ));
        }
        if let Some(spec) = animated_spec {
            self.remember_animation(&request, spec);
        }
        handle.source = request.source;
        handle.generation = request.generation;
        if handle.hardware.is_none()
            && let Some(factory) = factory
        {
            let current = lock(&self.upload)
                .as_ref()
                .map(crate::raster::TextureFactory::device_generation);
            if current == Some(factory.device_generation()) && !request.cancel.is_cancelled() {
                let _span = tracing::debug_span!(
                    target: "impasto::io",
                    "image_upload",
                    request_id = handle.generation
                )
                .entered();
                attach_upload(&mut handle, Some(&factory));
            }
        }
        Ok(Some(JobOutcome::Decoded {
            size: handle.size,
            original_size: handle.original_size,
            animated: handle.animated,
            pixels: handle.pixels,
            geometry: handle.geometry,
            gpu: handle
                .gpu
                .and_then(|gpu| gpu.downcast::<crate::raster::GpuImage>().ok())
                .map(|gpu| *gpu),
            hardware: handle.hardware,
            animation: Arc::new(Mutex::new(animation)),
        }))
    }
}

fn decode_animated_frame0(
    request: &ImageRequest,
    bytes: Arc<[u8]>,
    geometry: embedder::plugin::FrameGeometry,
) -> Result<(ImageHandle, Box<dyn AnimatedStream + Send>, Duration), ImageError> {
    let mut stream = AnimatedDecoder::open(bytes, request.target)?;
    let frame0 = stream.next_frame()?.ok_or_else(|| {
        ImageError::coded(
            crate::session::ImageErrorCode::Decode,
            "animated image has no initial frame",
        )
    })?;
    let handle = ImageHandle {
        source: Arc::clone(&request.source),
        generation: request.generation,
        size: frame0.size,
        original_size: frame0.original_size,
        animated: true,
        pixels: frame0.pixels,
        geometry,
        gpu: None,
        hardware: None,
    };
    Ok((handle, stream, frame0.delay))
}

enum DecodeInput {
    Asset,
    Encoded(Arc<[u8]>, embedder::plugin::FrameGeometry),
    Rgba([u32; 2], Vec<u8>, embedder::plugin::FrameGeometry),
}

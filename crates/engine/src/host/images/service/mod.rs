use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use super::{DecodeTarget, ImageDecoder, ImageHandle, ImageLoader, ImageReady, scale_bucket};
use crate::host::DiagnosticsStore;
use crate::host::error::BootError;
use crate::host::images::disk_cache::DiskImageCache;

mod jobs;
mod pipeline;
#[cfg(test)]
mod tests;

use jobs::{Loader, MAX_CONCURRENT_PREFETCHES};

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Host delivery sink for asynchronous image events without coupling `images` to `host`.
pub(crate) trait ImageSink: Send + Sync {
    fn on_image_ready(&self, ready: ImageReady);
    fn on_prefetch_ready(&self, source: Arc<str>, bucket: u8, ready: ImageReady);
    fn on_disk_cache_cleared(&self, id: u64, scope: crate::session::ImageCacheScope);
    fn on_animation_frame(
        &self,
        bucket: u8,
        handle: ImageHandle,
        playback: Arc<embedder::plugin::CancelToken>,
    ) -> bool;
}

pub(crate) struct ImageService {
    loader: Arc<Loader>,
    sink: Arc<dyn ImageSink>,
    handle: tokio::runtime::Handle,
}

#[derive(Clone)]
pub(super) struct AnimatedSpec {
    pub(super) bytes: Arc<[u8]>,
    pub(super) target: Option<DecodeTarget>,
    pub(super) geometry: embedder::plugin::FrameGeometry,
}

pub(crate) fn start(
    pool: &crate::host::WorkerPool,
    registry: embedder::plugin::image::ImageRegistry,
    decoder: Arc<dyn ImageDecoder>,
    sink: Arc<dyn ImageSink>,
    upload: Arc<Mutex<Option<crate::raster::TextureFactory>>>,
    telemetry: Option<Arc<DiagnosticsStore>>,
    cache_directory: Option<&std::path::Path>,
) -> Result<(ImageLoader, Arc<ImageService>), BootError> {
    use tracing::Instrument as _;

    let handle = pool.handle();
    let loader = Arc::new(Loader {
        registry,
        decoder,
        upload,
        telemetry,
        cache: cache_directory.map(|dir| Arc::new(DiskImageCache::new(dir))),
        slots: pool.decode_slots(),
        prefetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PREFETCHES)),
        jobs: Mutex::new(HashMap::new()),
        sink: Arc::clone(&sink),
        handle: Some(handle.clone()),
        animations: Mutex::new(HashMap::new()),
        animated_sources: Mutex::new(HashMap::new()),
        paused_animations: Mutex::new(Vec::new()),
    });
    let service = Arc::new(ImageService {
        loader: Arc::clone(&loader),
        sink: Arc::clone(&sink),
        handle: handle.clone(),
    });
    let load_image: ImageLoader = Arc::new(move |request| {
        let sink = Arc::clone(&sink);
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
            if let Some(ready) = ready {
                tracing::event!(
                    name: "image_ready",
                    target: "impasto::io",
                    tracing::Level::DEBUG,
                    trace_event = true,
                    request_id
                );
                sink.on_image_ready(ready);
            }
        });
        true
    });
    Ok((load_image, service))
}

impl ImageService {
    pub(crate) fn enqueue_prefetch(&self, source: String, bucket: u8, dpr: f32) {
        let loader = Arc::clone(&self.loader);
        let sink = Arc::clone(&self.sink);
        self.handle.spawn(async move {
            let source_arc: Arc<str> = Arc::from(source);
            if let Some(ready) = loader.prefetch(Arc::clone(&source_arc), bucket, dpr).await {
                sink.on_prefetch_ready(source_arc, bucket, ready);
            }
        });
    }

    pub(crate) fn cancel_prefetch(&self, source: &str) {
        self.loader.cancel_prefetch(source);
    }

    pub(crate) fn clear_disk_cache(&self, id: u64, scope: crate::session::ImageCacheScope) {
        let cache = self.loader.cache.clone();
        let sink = Arc::clone(&self.sink);
        self.handle.spawn(async move {
            if let Some(cache) = cache
                && let Err(error) = cache.clear().await
            {
                tracing::warn!(target: "impasto::io", %error, "disk image cache clear failed");
            }
            sink.on_disk_cache_cleared(id, scope);
        });
    }

    pub(crate) fn sync_active_animations(&self, requirements: &[(Arc<str>, bool)], dpr: f32) {
        self.loader
            .sync_active_animations(requirements, scale_bucket(dpr));
    }

    pub(crate) fn clear_inactive_animations(&self, requirements: &[(Arc<str>, bool)]) {
        self.loader.retain_active_animations(requirements, None);
        let mut sources = lock(&self.loader.animated_sources);
        sources.retain(|key, _| requirements.iter().any(|(source, _)| source == &key.source));
    }

    pub(crate) fn stop_animation(&self, source: &str) {
        self.loader.stop_animation(source);
    }

    pub(crate) fn forget_animation(&self, source: &str) {
        lock(&self.loader.animated_sources).retain(|key, _| key.source.as_ref() != source);
        self.stop_animation(source);
    }

    pub(crate) fn stop_animation_scheme(&self, scheme: &str) {
        self.loader.stop_animation_scheme(scheme);
    }

    pub(crate) fn stop_all_animations(&self) {
        self.loader.stop_all_animations();
    }

    pub(crate) fn pause_animations(&self) {
        self.loader.pause_animations();
    }

    pub(crate) fn take_paused_animations(&self) -> Vec<Arc<str>> {
        self.loader.take_paused_animations()
    }
}

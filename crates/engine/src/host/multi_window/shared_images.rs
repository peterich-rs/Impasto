//! Runtime-shared image decoding, disk caching, and multi-surface fan-out service.
//!
//! One [`SharedImageService`] belongs to each [`RuntimeCore`](super::RuntimeCore).
//! Decoded images, in-flight deduplication, disk cache coordination (via the
//! process-global `CanonicalPathRegistry` in `DiskImageCache`), and the GPU
//! [`TextureFactory`] upload slot are shared across every window and surface.

use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use embedder::plugin::CancelToken;
use embedder::plugin::image::ImageRegistry;
use embedder::{BootError, ImageDecoder, ImageError, ImageHandle, ImageReady, WorkerPool};

use super::shared_raster::SharedRasterEngine;
use super::surface_core::SurfaceCore;
use crate::host::images::ImageLoader;
use crate::host::images::service::{ImageService, ImageSink, start as start_image_service};
use crate::raster::TextureFactory;
use crate::session::ImageCacheScope;

struct DefaultMissingDecoder;

impl ImageDecoder for DefaultMissingDecoder {
    fn decode(&self, _source: &str) -> Result<ImageHandle, ImageError> {
        Err(ImageError::Missing)
    }

    fn decode_bytes(&self, _source: &str, _bytes: &[u8]) -> Result<ImageHandle, ImageError> {
        Err(ImageError::Missing)
    }
}

struct SharedSink {
    raster: Weak<SharedRasterEngine>,
    surfaces: Mutex<Vec<Weak<SurfaceCore>>>,
}

impl SharedSink {
    fn live_surfaces(&self) -> Vec<Arc<SurfaceCore>> {
        let mut guard = self
            .surfaces
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut out = Vec::with_capacity(guard.len());
        guard.retain(|weak| match weak.upgrade() {
            Some(surface) => {
                out.push(surface);
                true
            }
            None => false,
        });
        out
    }

    fn register_surface(&self, surface: &Arc<SurfaceCore>) {
        let mut guard = self
            .surfaces
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        guard.retain(|weak| weak.strong_count() > 0);
        guard.push(Arc::downgrade(surface));
    }
}

impl ImageSink for SharedSink {
    fn on_image_ready(&self, ready: ImageReady) {
        if let Some(raster) = self.raster.upgrade() {
            raster.apply_image_ready(ready);
        }
        for surface in self.live_surfaces() {
            surface.notify_image_updated();
        }
    }

    fn on_prefetch_ready(&self, source: Arc<str>, bucket: u8, ready: ImageReady) {
        let status = match &ready {
            ImageReady::Decoded(_) | ImageReady::Aliased { .. } => Ok(()),
            ImageReady::Missing { .. } => Err((
                crate::session::ImageErrorCode::Missing,
                "image missing".to_owned(),
            )),
            ImageReady::Failed { code, message, .. } => Err((*code, message.clone())),
        };
        if let Some(raster) = self.raster.upgrade() {
            raster.apply_prefetch_ready(Arc::clone(&source), bucket, ready);
        }
        for surface in self.live_surfaces() {
            surface.notify_prefetch_done(Arc::clone(&source), status.clone());
        }
    }

    fn on_disk_cache_cleared(&self, _id: u64, scope: ImageCacheScope) {
        for surface in self.live_surfaces() {
            surface.notify_image_cache_cleared(scope);
        }
    }

    fn on_animation_frame(
        &self,
        bucket: u8,
        handle: ImageHandle,
        playback: Arc<CancelToken>,
    ) -> bool {
        if playback.is_cancelled() {
            return false;
        }
        let Some(raster) = self.raster.upgrade() else {
            return false;
        };
        raster.apply_animation_frame(bucket, handle);
        for surface in self.live_surfaces() {
            surface.notify_image_updated();
        }
        true
    }
}

/// Runtime-wide shared image loading, caching, and GPU upload coordinator.
pub struct SharedImageService {
    registry: ImageRegistry,
    loader: ImageLoader,
    service: Arc<ImageService>,
    upload: Arc<Mutex<Option<TextureFactory>>>,
    sink: Arc<SharedSink>,
}

impl SharedImageService {
    pub(super) fn start(
        pool: &WorkerPool,
        raster: &Arc<SharedRasterEngine>,
        decoder: Option<Arc<dyn ImageDecoder>>,
        cache_dir: Option<&Path>,
    ) -> Result<Arc<Self>, BootError> {
        let raster_for_scheme = Arc::downgrade(raster);
        let registry = ImageRegistry::new(move |scheme| {
            if let Some(raster) = raster_for_scheme.upgrade() {
                raster.reload_image_scheme(scheme.to_owned());
            }
        });
        let upload = Arc::new(Mutex::new(None));
        let sink = Arc::new(SharedSink {
            raster: Arc::downgrade(raster),
            surfaces: Mutex::new(Vec::new()),
        });
        let decoder: Arc<dyn ImageDecoder> =
            decoder.unwrap_or_else(|| Arc::new(DefaultMissingDecoder));
        let (loader, service) = start_image_service(
            pool,
            registry.clone(),
            decoder,
            Arc::clone(&sink) as Arc<dyn ImageSink>,
            Arc::clone(&upload),
            None,
            cache_dir,
        )?;
        Ok(Arc::new(Self {
            registry,
            loader,
            service,
            upload,
            sink,
        }))
    }

    pub fn registry(&self) -> ImageRegistry {
        self.registry.clone()
    }

    pub fn loader(&self) -> ImageLoader {
        Arc::clone(&self.loader)
    }

    pub fn upload_slot(&self) -> Arc<Mutex<Option<TextureFactory>>> {
        Arc::clone(&self.upload)
    }

    pub(super) fn subscribe_surface(&self, surface: &Arc<SurfaceCore>) {
        self.sink.register_surface(surface);
    }

    pub fn enqueue_prefetch(&self, source: String, bucket: u8, dpr: f32) {
        self.service.enqueue_prefetch(source, bucket, dpr);
    }

    pub fn cancel_prefetch(&self, source: &str) {
        self.service.cancel_prefetch(source);
    }

    pub fn clear_disk_cache(&self, id: u64, scope: ImageCacheScope) {
        self.service.clear_disk_cache(id, scope);
    }

    pub fn sync_active_animations(&self, requirements: &[(Arc<str>, bool)], dpr: f32) {
        self.service.sync_active_animations(requirements, dpr);
    }

    pub fn close(&self) {
        self.service.stop_all_animations();
        *self
            .upload
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }
}

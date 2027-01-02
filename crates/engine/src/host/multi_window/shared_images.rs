//! Runtime-shared image decoding, disk caching, and multi-surface fan-out service.
//!
//! One [`SharedImageService`] belongs to each [`RuntimeCore`](super::RuntimeCore).
//! Decoded images, in-flight deduplication, disk cache coordination (via the
//! process-global `CanonicalPathRegistry` in `DiskImageCache`), and the GPU
//! [`TextureFactory`] upload slot are shared across every window and surface.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock, Weak};

use embedder::plugin::CancelToken;
use embedder::plugin::image::ImageRegistry;
use embedder::{
    BootError, DecodeTarget, ImageDecoder, ImageError, ImageHandle, ImageReady, ScriptContextId,
    SurfaceHandle, WorkerPool,
};

use super::shared_raster::SharedRasterEngine;
use super::surface_core::SurfaceCore;
use crate::host::images::ImageLoader;
use crate::host::images::service::{ImageService, ImageSink, start as start_image_service};
use crate::raster::TextureFactory;
use crate::session::ImageCacheScope;

const SCOPED_ASSET_PREFIX: &str = "\0impasto-script-asset:";

/// Returns true when `source` is a relative packaged asset path rather than an
/// external texture, built-in URI scheme, or registered plugin image provider.
pub(super) fn is_packaged_asset(source: &str, registry: &ImageRegistry) -> bool {
    !source.is_empty()
        && !source.starts_with(SCOPED_ASSET_PREFIX)
        && !source.starts_with("external:")
        && !source.starts_with("https://")
        && !source.starts_with("http://")
        && !source.starts_with("data:")
        && !source.starts_with("sandbox:")
        && !source.starts_with("file:")
        && registry.provider(source).is_none()
}

pub(super) fn scoped_asset_source(script_id: ScriptContextId, raw: &str) -> String {
    format!("{SCOPED_ASSET_PREFIX}{}/{raw}", script_id.0)
}

pub(super) fn parse_scoped_asset_source(source: &str) -> Option<(ScriptContextId, &str)> {
    let rest = source.strip_prefix(SCOPED_ASSET_PREFIX)?;
    let (id_str, raw) = rest.split_once('/')?;
    let id = id_str.parse::<u64>().ok()?;
    Some((ScriptContextId(id), raw))
}

struct DefaultMissingDecoder;

impl ImageDecoder for DefaultMissingDecoder {
    fn decode(&self, _source: &str) -> Result<ImageHandle, ImageError> {
        Err(ImageError::Missing)
    }

    fn decode_bytes(&self, _source: &str, _bytes: &[u8]) -> Result<ImageHandle, ImageError> {
        Err(ImageError::Missing)
    }
}

/// Routes per-script packaged asset requests to each script's own [`ImageDecoder`]
/// so scripts with distinct asset directories never collide on same-named files,
/// while falling back to the runtime-level decoder for shared/remote decodes.
struct RoutingDecoder {
    fallback: Arc<dyn ImageDecoder>,
    scripts: Arc<RwLock<HashMap<ScriptContextId, Arc<dyn ImageDecoder>>>>,
}

impl RoutingDecoder {
    fn script_decoder(&self, script_id: ScriptContextId) -> Option<Arc<dyn ImageDecoder>> {
        self.scripts
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .get(&script_id)
            .cloned()
    }

    fn any_script_decoder(&self) -> Option<Arc<dyn ImageDecoder>> {
        self.scripts
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .values()
            .next()
            .cloned()
    }
}

impl ImageDecoder for RoutingDecoder {
    fn read_packaged_asset(&self, relative: &str, limit: usize) -> Result<Arc<[u8]>, String> {
        if let Some((script_id, raw)) = parse_scoped_asset_source(relative)
            && let Some(decoder) = self.script_decoder(script_id)
        {
            return decoder.read_packaged_asset(raw, limit);
        }
        self.fallback.read_packaged_asset(relative, limit)
    }

    fn decode(&self, source: &str) -> Result<ImageHandle, ImageError> {
        self.decode_sized(source, 1, None)
    }

    fn decode_at(&self, source: &str, scale_bucket: u8) -> Result<ImageHandle, ImageError> {
        self.decode_sized(source, scale_bucket, None)
    }

    fn decode_sized(
        &self,
        source: &str,
        scale_bucket: u8,
        target: Option<DecodeTarget>,
    ) -> Result<ImageHandle, ImageError> {
        if let Some((script_id, raw)) = parse_scoped_asset_source(source) {
            let decoder = self
                .script_decoder(script_id)
                .unwrap_or_else(|| Arc::clone(&self.fallback));
            let mut handle = decoder.decode_sized(raw, scale_bucket, target)?;
            handle.source = Arc::from(source);
            return Ok(handle);
        }
        self.fallback.decode_sized(source, scale_bucket, target)
    }

    fn decode_bytes(&self, source: &str, bytes: &[u8]) -> Result<ImageHandle, ImageError> {
        self.decode_bytes_sized(source, bytes, None)
    }

    fn decode_bytes_sized(
        &self,
        source: &str,
        bytes: &[u8],
        target: Option<DecodeTarget>,
    ) -> Result<ImageHandle, ImageError> {
        match self.fallback.decode_bytes_sized(source, bytes, target) {
            Ok(handle) => Ok(handle),
            Err(ImageError::Missing) => {
                if let Some(decoder) = self.any_script_decoder() {
                    decoder.decode_bytes_sized(source, bytes, target)
                } else {
                    Err(ImageError::Missing)
                }
            }
            Err(err) => Err(err),
        }
    }

    fn load_asset_bytes(
        &self,
        source: &str,
        scale_bucket: u8,
    ) -> Option<Result<Arc<[u8]>, ImageError>> {
        if let Some((script_id, raw)) = parse_scoped_asset_source(source) {
            let decoder = self
                .script_decoder(script_id)
                .unwrap_or_else(|| Arc::clone(&self.fallback));
            return decoder.load_asset_bytes(raw, scale_bucket);
        }
        self.fallback.load_asset_bytes(source, scale_bucket)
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
        let (target_script, visible_source) = match parse_scoped_asset_source(source.as_ref()) {
            Some((script_id, raw)) => (Some(script_id), Arc::<str>::from(raw)),
            None => (None, Arc::clone(&source)),
        };
        for surface in self.live_surfaces() {
            if let Some(script_id) = target_script
                && surface.attached_script_id() != Some(script_id)
            {
                continue;
            }
            surface.notify_prefetch_done(Arc::clone(&visible_source), status.clone());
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
    script_decoders: Arc<RwLock<HashMap<ScriptContextId, Arc<dyn ImageDecoder>>>>,
}

impl SharedImageService {
    pub(super) fn start(
        pool: &WorkerPool,
        raster: &Arc<SharedRasterEngine>,
        decoder: Option<Arc<dyn ImageDecoder>>,
        diagnostics: Option<Arc<crate::host::DiagnosticsStore>>,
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
        let script_decoders: Arc<RwLock<HashMap<ScriptContextId, Arc<dyn ImageDecoder>>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let fallback: Arc<dyn ImageDecoder> =
            decoder.unwrap_or_else(|| Arc::new(DefaultMissingDecoder));
        let routing_decoder: Arc<dyn ImageDecoder> = Arc::new(RoutingDecoder {
            fallback,
            scripts: Arc::clone(&script_decoders),
        });
        let (loader, service) = start_image_service(
            pool,
            registry.clone(),
            routing_decoder,
            Arc::clone(&sink) as Arc<dyn ImageSink>,
            Arc::clone(&upload),
            diagnostics,
            cache_dir,
        )?;
        Ok(Arc::new(Self {
            registry,
            loader,
            service,
            upload,
            sink,
            script_decoders,
        }))
    }

    pub fn register_script_decoder(
        &self,
        script_id: ScriptContextId,
        decoder: Arc<dyn ImageDecoder>,
    ) {
        self.script_decoders
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .insert(script_id, decoder);
    }

    pub fn unregister_script_decoder(&self, script_id: ScriptContextId) {
        self.script_decoders
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&script_id);
    }

    pub fn resolve_source_for_script(
        &self,
        script_id: Option<ScriptContextId>,
        raw: &str,
    ) -> String {
        match script_id {
            Some(id) if is_packaged_asset(raw, &self.registry) => scoped_asset_source(id, raw),
            _ => raw.to_owned(),
        }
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
        self.script_decoders
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
        *self
            .upload
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }
}

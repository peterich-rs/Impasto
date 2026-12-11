//! Image textures keyed by source, and the `io`-thread upload factory.
//!
//! `GpuImage` is created on any thread from a clone of the device and
//! queue. The raster adopts it into its cache; a result from a previous
//! device generation is rejected.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{ImageUploadStats, gpu::Gpu};

static NEXT_UPLOAD: AtomicU64 = AtomicU64::new(1);
const GRACE_GENERATIONS: u64 = 180;
const DEFAULT_INACTIVE_MIB: u64 = 48;
const MIB: u64 = 1024 * 1024;

/// An uploaded texture. `Send + Sync` so the `io` thread hands it over.
#[derive(Clone)]
pub struct GpuImage {
    view: Arc<wgpu::TextureView>,
    nv12: Option<Arc<Nv12Planes>>,
    pub(crate) material: Arc<crate::pipelines::MaterialCache>,
    pub width: u32,
    pub height: u32,
    original_size: Option<[u32; 2]>,
    pub geometry: impasto::FrameGeometry,
    /// Device generation the texture belongs to.
    pub device: u64,
    /// Bumped when the producer publishes a new frame for the same source.
    pub revision: u64,
    /// Producer pixels are premultiplied in sRGB before upload.
    pub(crate) premultiplied_srgb: bool,
    pub upload: ImageUploadStats,
}

#[derive(Clone)]
pub(crate) struct Nv12Planes {
    pub chroma: wgpu::TextureView,
    pub conversion: wgpu::Buffer,
}

#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
impl Nv12Planes {
    pub(crate) fn conversion(
        gpu: &Gpu,
        luma_weights: (f32, f32),
        narrow: bool,
        chroma_offset: [f32; 2],
    ) -> Result<wgpu::Buffer, crate::Status> {
        let (kr, kb) = luma_weights;
        let kg = 1.0 - kr - kb;
        let (luma, black, chroma, neutral) = if narrow {
            (255.0 / 219.0, -16.0 / 219.0, 255.0 / 224.0, -128.0 / 224.0)
        } else {
            (1.0, 0.0, 1.0, -128.0 / 255.0)
        };
        let u = [0.0, -2.0 * kb * (1.0 - kb) / kg, 2.0 * (1.0 - kb)];
        let v = [2.0 * (1.0 - kr), -2.0 * kr * (1.0 - kr) / kg, 0.0];
        let offset: [f32; 3] = std::array::from_fn(|i| black + neutral * (u[i] + v[i]));
        let constants = [
            [luma, luma, luma, 0.0],
            [u[0] * chroma, u[1] * chroma, u[2] * chroma, 0.0],
            [v[0] * chroma, v[1] * chroma, v[2] * chroma, 0.0],
            [offset[0], offset[1], offset[2], 0.0],
            [chroma_offset[0], chroma_offset[1], 0.0, 0.0],
        ];
        crate::pipelines::buffer_from(
            gpu,
            "impasto NV12 conversion",
            bytemuck::bytes_of(&constants),
            wgpu::BufferUsages::UNIFORM,
        )
    }
}

impl std::fmt::Debug for GpuImage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GpuImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

impl GpuImage {
    pub(crate) fn from_rendered(texture: wgpu::Texture, device: u64) -> Self {
        Self {
            view: Arc::new(texture.create_view(&Default::default())),
            nv12: None,
            material: Arc::default(),
            geometry: Default::default(),
            width: texture.width(),
            height: texture.height(),
            original_size: None,
            device,
            revision: NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed),
            premultiplied_srgb: false,
            upload: ImageUploadStats::default(),
        }
    }

    /// Copies straight-alpha RGBA8 sRGB pixels into a new texture.
    fn prepare_into(
        gpu: &Gpu,
        device: u64,
        encoder: &mut Option<wgpu::CommandEncoder>,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Option<Self> {
        if gpu.is_lost() || width == 0 || height == 0 || width.max(height) > gpu.max_texture_size()
        {
            return None;
        }
        let bytes = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if rgba.len() < bytes {
            return None;
        }
        let size = [width, height];
        let rgba = &rgba[..bytes];
        let converted = if width.max(height) >= 128
            && let Some(upload) = gpu.image_upload()
        {
            match gpu.upload_validation(|| {
                let enc = encoder.get_or_insert_with(|| {
                    gpu.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("impasto image upload batch"),
                        })
                });
                Ok(upload.encode_into(gpu, enc, size, rgba))
            }) {
                Ok(prepared) => Some(prepared),
                Err(crate::Status::PresentFailed) => None,
                Err(_) => return None,
            }
        } else {
            None
        };
        let (view, upload) = converted.unwrap_or_else(|| {
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("impasto image"),
                size: crate::compositor::extent(size),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let pixels = crate::color::premultiply_rgba(rgba);
            crate::image_upload::upload_rgba(gpu, &texture, size, &pixels);
            (
                texture.create_view(&Default::default()),
                ImageUploadStats {
                    source_bytes: bytes as u64,
                    resident_bytes: bytes as u64,
                    ..Default::default()
                },
            )
        });
        if gpu.is_lost() {
            return None;
        }
        Some(Self {
            view: Arc::new(view),
            nv12: None,
            material: Arc::default(),
            geometry: Default::default(),
            width,
            height,
            original_size: None,
            device,
            revision: NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed),
            premultiplied_srgb: false,
            upload,
        })
    }

    #[cfg(any(target_os = "ios", target_os = "macos"))]
    pub(crate) fn from_metal(
        texture: wgpu::Texture,
        pixels: crate::PixelSize,
        device: u64,
        nv12: Option<Nv12Planes>,
    ) -> Self {
        let view = texture.create_view(&Default::default());
        Self {
            view: Arc::new(view),
            material: Arc::default(),
            geometry: Default::default(),
            width: pixels.width,
            height: pixels.height,
            original_size: None,
            device,
            revision: NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed),
            premultiplied_srgb: nv12.is_none(),
            nv12: nv12.map(Arc::new),
            upload: ImageUploadStats {
                external_direct_import: 1,
                ..Default::default()
            },
        }
    }

    #[cfg(target_os = "android")]
    pub(crate) fn from_android(
        gpu: &Gpu,
        texture: wgpu::Texture,
        size: crate::PixelSize,
        device: u64,
        luma_weights: (f32, f32),
        narrow: bool,
        chroma_offset: [f32; 2],
    ) -> Result<Self, crate::Status> {
        let (view, nv12) = if texture.format() == wgpu::TextureFormat::NV12 {
            let plane = |aspect| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    aspect,
                    ..Default::default()
                })
            };
            let conversion = Nv12Planes::conversion(gpu, luma_weights, narrow, chroma_offset)?;
            (
                plane(wgpu::TextureAspect::Plane0),
                Some(Nv12Planes {
                    chroma: plane(wgpu::TextureAspect::Plane1),
                    conversion,
                }),
            )
        } else {
            (texture.create_view(&Default::default()), None)
        };
        Ok(Self {
            view: Arc::new(view),
            premultiplied_srgb: nv12.is_none() && !texture.format().is_srgb(),
            nv12: nv12.map(Arc::new),
            material: Arc::default(),
            geometry: Default::default(),
            width: size.width,
            height: size.height,
            original_size: None,
            device,
            revision: NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed),
            upload: ImageUploadStats::default(),
        })
    }

    pub(crate) fn nv12(&self) -> Option<&Nv12Planes> {
        self.nv12.as_deref()
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    pub fn width(&self) -> f32 {
        self.width as f32
    }

    pub fn height(&self) -> f32 {
        self.height as f32
    }

    pub fn display_size(&self) -> (f32, f32) {
        self.geometry.display_size(self.width, self.height)
    }

    pub fn set_original_size(&mut self, size: [u32; 2]) {
        self.original_size = Some(size);
    }

    pub(crate) fn load(&self) -> Load {
        let (width, height) = self.display_size();
        let [source_width, source_height] = self.original_size.unwrap_or([self.width, self.height]);
        let (source_width, source_height) = self.geometry.display_size(source_width, source_height);
        Load::Ready {
            width,
            height,
            source_width,
            source_height,
        }
    }

    pub fn set_geometry(&mut self, geometry: impasto::FrameGeometry) -> bool {
        if !geometry.is_valid() || self.geometry == geometry {
            return false;
        }
        self.geometry = geometry;
        self.revision = NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed);
        self.upload = ImageUploadStats::default();
        true
    }
}

pub struct StagedUpload<T> {
    pub key: T,
    pub image: GpuImage,
}

/// Coalesces multiple background RGBA texture uploads into a single command buffer submission.
pub struct UploadBatch<'a, T> {
    factory: &'a TextureFactory,
    encoder: Option<wgpu::CommandEncoder>,
    staged: Vec<StagedUpload<T>>,
}

impl<T> UploadBatch<'_, T> {
    pub fn stage_rgba(&mut self, key: T, width: u32, height: u32, rgba: &[u8]) -> bool {
        let Some(image) = GpuImage::prepare_into(
            &self.factory.gpu,
            self.factory.device_generation,
            &mut self.encoder,
            width,
            height,
            rgba,
        ) else {
            return false;
        };
        self.staged.push(StagedUpload { key, image });
        true
    }

    pub fn submit(self) -> Result<Vec<StagedUpload<T>>, crate::Status> {
        if let Some(encoder) = self.encoder {
            let command = encoder.finish();
            self.factory.gpu.upload_validation(|| {
                self.factory.gpu.submit([command]);
                Ok(())
            })?;
        } else {
            self.factory.gpu.check_async_health()?;
        }
        Ok(self.staged)
    }
}

/// Device access for background uploads. `Send + Sync`.
#[derive(Clone)]
pub struct TextureFactory {
    gpu: Gpu,
    device_generation: u64,
}

impl TextureFactory {
    pub(crate) fn new(gpu: &Gpu, device_generation: u64) -> Self {
        Self {
            gpu: gpu.clone(),
            device_generation,
        }
    }

    pub fn begin_batch<T>(&self) -> UploadBatch<'_, T> {
        UploadBatch {
            factory: self,
            encoder: None,
            staged: Vec::new(),
        }
    }

    /// Copies straight-alpha RGBA8 sRGB pixels into a new texture.
    pub fn upload_rgba(&self, width: u32, height: u32, rgba: &[u8]) -> Option<GpuImage> {
        let mut batch = self.begin_batch::<()>();
        if !batch.stage_rgba((), width, height, rgba) {
            return None;
        }
        batch
            .submit()
            .ok()?
            .into_iter()
            .next()
            .map(|entry| entry.image)
    }

    pub fn device_generation(&self) -> u64 {
        self.device_generation
    }
}

/// Result of a cache lookup for the compiler.
#[derive(Clone, Copy, PartialEq)]
pub enum Load {
    Ready {
        width: f32,
        height: f32,
        source_width: f32,
        source_height: f32,
    },
    Missing,
    Empty,
    Failed,
}

struct Cached {
    image: GpuImage,
    used: u64,
    touched: u64,
    staged_at: u64,
    bytes: u64,
}

pub(crate) struct EvictedImage {
    pub view: wgpu::TextureView,
}

impl Cached {
    fn new(image: GpuImage, touched: u64, staged_at: u64) -> Self {
        let base_bytes = u64::from(image.width)
            .saturating_mul(u64::from(image.height))
            .saturating_mul(4);
        Self {
            bytes: image.upload.resident_bytes.max(base_bytes),
            image,
            used: 0,
            touched,
            staged_at,
        }
    }

    fn eviction(&self) -> EvictedImage {
        EvictedImage {
            view: self.image.view().clone(),
        }
    }
}

pub(crate) struct PendingTextureData {
    device_generation: u64,
    attempt: u64,
    added: HashMap<Arc<str>, Cached>,
}

pub(crate) struct PendingTextureCommit {
    pub command: wgpu::CommandBuffer,
    pub data: PendingTextureData,
}

/// Keeps textures for the installed scene and recently used images.
pub struct TextureStore {
    active: HashMap<Arc<str>, Cached>,
    gpu_views: HashMap<Arc<str>, GpuImage>,
    staged: HashMap<Arc<str>, Option<Cached>>,
    pending: Option<PendingTextureCommit>,
    generation: u64,
    attempt: u64,
    inactive_budget: u64,
    evicted: Vec<EvictedImage>,
    device: u64,
    invalidated: bool,
    uploads: ImageUploadStats,
}

impl TextureStore {
    pub fn new(device: u64) -> Self {
        Self {
            active: HashMap::new(),
            gpu_views: HashMap::new(),
            staged: HashMap::new(),
            pending: None,
            generation: 0,
            attempt: 0,
            inactive_budget: DEFAULT_INACTIVE_MIB * MIB,
            evicted: Vec::new(),
            device,
            invalidated: false,
            uploads: ImageUploadStats::default(),
        }
    }

    pub fn len(&self) -> usize {
        self.active.len()
    }

    pub fn get(&self, source: &str) -> Option<&GpuImage> {
        if source.starts_with(engine::scene::image::GPU_VIEW_TEXTURE_PREFIX) {
            self.gpu_views.get(source)
        } else if let Some(pending) = &self.pending
            && let Some(cached) = pending.data.added.get(source)
        {
            Some(&cached.image)
        } else {
            self.active.get(source).map(|cached| &cached.image)
        }
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn take_pending(&mut self, device_generation: u64) -> Option<PendingTextureCommit> {
        let pending = self.pending.take()?;
        (pending.data.device_generation == device_generation).then_some(pending)
    }

    pub(crate) fn discard_pending(&mut self) {
        self.pending = None;
    }

    pub(crate) fn publish_pending_data(&mut self, data: PendingTextureData) {
        if data.device_generation != self.device {
            return;
        }
        self.apply_committed_added(data.added, data.attempt, false);
    }

    pub(crate) fn set_gpu_views(&mut self, views: HashMap<Arc<str>, GpuImage>) {
        self.gpu_views = views;
    }

    pub(crate) fn has_gpu_views(&self) -> bool {
        !self.gpu_views.is_empty()
    }

    fn candidate(&self, source: &str) -> Option<&GpuImage> {
        match self.staged.get(source) {
            Some(entry) => entry.as_ref().map(|cached| &cached.image),
            None if !self.invalidated => self.get(source),
            None => None,
        }
    }

    /// Adopts a texture uploaded on another thread. Stale generations and
    /// older revisions are rejected.
    pub fn install(&mut self, source: &str, image: GpuImage) {
        if image.device != self.device
            || self
                .candidate(source)
                .is_some_and(|old| old.revision >= image.revision)
        {
            return;
        }
        self.uploads.add(image.upload);
        let entry = Some(Cached::new(image, 0, self.attempt));
        if let Some(slot) = self.staged.get_mut(source) {
            *slot = entry;
        } else {
            self.staged.insert(Arc::from(source), entry);
        }
    }

    pub fn update_geometry(&mut self, source: &str, geometry: impasto::FrameGeometry) -> bool {
        let Some(mut image) = self.candidate(source).cloned() else {
            return false;
        };
        if !image.set_geometry(geometry) {
            return false;
        }
        self.install(source, image);
        true
    }

    pub fn note_external_upload(&mut self, stats: ImageUploadStats) {
        self.uploads.add(stats);
    }

    pub fn note_external_rejection(&mut self) {
        self.uploads.external_rejected += 1;
    }

    pub fn forget(&mut self, source: &str) {
        if let Some(pending) = self.pending.as_mut() {
            pending.data.added.remove(source);
        }
        if self
            .active
            .get(source)
            .is_some_and(|cached| cached.used != self.generation)
            && let Some(cached) = self.active.remove(source)
        {
            self.evicted.push(cached.eviction());
        }
        if let Some(slot) = self.staged.get_mut(source) {
            *slot = None;
        } else if let Some((key, _)) = self.active.get_key_value(source) {
            self.staged.insert(Arc::clone(key), None);
        }
    }

    pub fn clear(&mut self) {
        self.active.retain(|_, cached| {
            let preserve = cached.used == self.generation;
            if !preserve {
                self.evicted.push(cached.eviction());
            }
            preserve
        });
        self.staged.clear();
        self.invalidated = true;
    }

    pub fn evictions(&mut self) -> impl Iterator<Item = EvictedImage> + '_ {
        self.evicted.drain(..)
    }

    pub fn begin_frame(&mut self) -> TextureTransaction<'_> {
        self.attempt = self.attempt.wrapping_add(1);
        if self.attempt == 0 {
            self.attempt = 1;
        }
        TextureTransaction {
            store: self,
            added: HashMap::new(),
            encoder: None,
        }
    }

    fn apply_committed_added(
        &mut self,
        added: HashMap<Arc<str>, Cached>,
        attempt: u64,
        record_added_stats: bool,
    ) -> ImageUploadStats {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        if self.invalidated {
            self.evicted
                .extend(self.active.drain().map(|(_, cached)| cached.eviction()));
        } else {
            for cached in self.active.values_mut() {
                if cached.touched == attempt {
                    cached.used = generation;
                }
            }
        }
        let mut remaining_staged = HashMap::new();
        for (source, entry) in self.staged.drain() {
            if let Some(cached) = &entry
                && cached.staged_at >= attempt
                && cached.touched != attempt
            {
                // Staged after `attempt` began; keep pending for the next transaction.
                remaining_staged.insert(source, entry);
                continue;
            }
            let previous = if let Some(mut cached) = entry
                && cached.touched == attempt
            {
                cached.used = generation;
                self.active.insert(source, cached)
            } else {
                self.active.remove(&source)
            };
            if let Some(previous) = previous {
                self.evicted.push(previous.eviction());
            }
        }
        self.staged = remaining_staged;
        for (source, mut cached) in added {
            cached.used = generation;
            if record_added_stats {
                self.uploads.add(cached.image.upload);
            }
            if let Some(previous) = self.active.insert(source, cached) {
                self.evicted.push(previous.eviction());
            }
        }
        self.invalidated = false;
        self.prune_inactive();
        std::mem::take(&mut self.uploads)
    }

    fn prune_inactive(&mut self) {
        let generation = self.generation;
        let mut inactive_bytes = 0_u64;
        self.active.retain(|_, cached| {
            let age = generation.wrapping_sub(cached.used);
            if age > GRACE_GENERATIONS {
                self.evicted.push(cached.eviction());
                return false;
            }
            if age != 0 {
                inactive_bytes = inactive_bytes.saturating_add(cached.bytes);
            }
            true
        });
        if inactive_bytes > self.inactive_budget {
            let mut oldest: Vec<_> = self
                .active
                .iter()
                .filter_map(|(source, cached)| {
                    let age = generation.wrapping_sub(cached.used);
                    (age != 0).then(|| (age, Arc::clone(source), cached.bytes))
                })
                .collect();
            oldest.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            for (_, source, bytes) in oldest {
                if let Some(cached) = self.active.remove(&source) {
                    self.evicted.push(cached.eviction());
                }
                inactive_bytes -= bytes;
                if inactive_bytes <= self.inactive_budget {
                    break;
                }
            }
        }
    }
}

pub struct TextureTransaction<'a> {
    store: &'a mut TextureStore,
    added: HashMap<Arc<str>, Cached>,
    encoder: Option<wgpu::CommandEncoder>,
}

impl TextureTransaction<'_> {
    pub fn get(&self, source: &str) -> Option<&GpuImage> {
        self.added
            .get(source)
            .map(|cached| &cached.image)
            .or_else(|| self.store.candidate(source))
    }

    pub fn same_geometry(&self, source: &str) -> bool {
        let size = |image: &GpuImage| (image.load(), image.geometry.transform.to_bits());
        self.get(source).map(size) == self.store.get(source).map(size)
    }

    pub fn same_revision(&self, source: &str) -> bool {
        let revision = |image: &GpuImage| image.revision;
        self.get(source).map(revision) == self.store.get(source).map(revision)
    }

    pub fn touch(&mut self, source: &str) {
        let cached = if let Some(entry) = self.store.staged.get_mut(source) {
            entry.as_mut()
        } else if !self.store.invalidated {
            self.store.active.get_mut(source)
        } else {
            None
        };
        if let Some(cached) = cached {
            cached.touched = self.store.attempt;
        }
    }

    /// Resolves a source during compilation. Only uploads made by a
    /// successful transaction become visible to the next frame.
    pub fn load<'pixels>(
        &mut self,
        gpu: &Gpu,
        source: &Arc<str>,
        resolve: &mut dyn FnMut(&str) -> Option<crate::ImagePixels<'pixels>>,
    ) -> Load {
        if let Some(image) = self.get(source) {
            let result = image.load();
            self.touch(source);
            return result;
        }
        let image = if engine::scene::image::is_inline_source(source) {
            let Some(image) =
                crate::inline_image::encode_into(gpu, &mut self.encoder, self.store.device, source)
            else {
                return Load::Empty;
            };
            image
        } else {
            let Some(image) = resolve(source) else {
                return if source.starts_with(engine::scene::image::EXTERNAL_TEXTURE_PREFIX) {
                    Load::Empty
                } else {
                    Load::Missing
                };
            };
            if image.width == 0 || image.height == 0 {
                return Load::Empty;
            }
            let Some(mut texture) = GpuImage::prepare_into(
                gpu,
                self.store.device,
                &mut self.encoder,
                image.width,
                image.height,
                image.rgba,
            ) else {
                return Load::Failed;
            };
            texture.geometry = image.geometry;
            texture.original_size = image.original_size;
            texture
        };
        let result = image.load();
        self.added.insert(
            Arc::clone(source),
            Cached::new(image, self.store.attempt, 0),
        );
        result
    }

    /// Defers GPU upload submission and `active` publication until frame submission succeeds.
    pub(crate) fn into_pending(self, gpu: &Gpu) -> Result<ImageUploadStats, crate::Status> {
        gpu.check_async_health()?;
        let attempt = self.store.attempt;
        let Some(encoder) = self.encoder else {
            return Ok(self.store.apply_committed_added(self.added, attempt, true));
        };
        for cached in self.added.values() {
            self.store.uploads.add(cached.image.upload);
        }
        let stats = std::mem::take(&mut self.store.uploads);
        self.store.pending = Some(PendingTextureCommit {
            command: encoder.finish(),
            data: PendingTextureData {
                device_generation: self.store.device,
                attempt,
                added: self.added,
            },
        });
        Ok(stats)
    }

    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "direct commit helper retained for isolated transaction tests"
        )
    )]
    pub fn commit(self, gpu: &Gpu) -> Result<ImageUploadStats, crate::Status> {
        if let Some(encoder) = self.encoder {
            let command = encoder.finish();
            gpu.hot_validation(|| {
                gpu.submit([command]);
                Ok(())
            })?;
        } else {
            gpu.check_async_health()?;
        }
        let attempt = self.store.attempt;
        Ok(self.store.apply_committed_added(self.added, attempt, true))
    }
}

#[cfg(test)]
mod tests {
    use crate::{FontLibrary, tests::headless};

    #[test]
    fn texture_budget_evicts_only_the_oldest_inactive_entries() {
        let Some(raster) = headless(FontLibrary::new()) else {
            return;
        };
        let device = raster.device.as_ref().unwrap();
        let factory = raster.texture_factory().unwrap();
        let mut store = super::TextureStore::new(device.generation);
        store.inactive_budget = 4;
        for source in ["first", "second", "presented"] {
            store.install(source, factory.upload_rgba(1, 1, &[255; 4]).unwrap());
            let mut frame = store.begin_frame();
            frame.touch(source);
            frame.commit(&device.gpu).unwrap();
        }
        assert!(store.get("first").is_none());
        assert!(store.get("second").is_some());
        assert!(store.get("presented").is_some());

        let mut discarded = store.begin_frame();
        discarded.touch("second");
        drop(discarded);
        store.clear();
        assert!(store.get("second").is_none());
        assert!(store.get("presented").is_some());
        store.begin_frame().commit(&device.gpu).unwrap();
        assert!(store.get("presented").is_none());
    }

    #[test]
    fn upload_batch_coalesces_into_single_submit_and_fails_cleanly_on_device_lost() {
        let Some(raster) = headless(FontLibrary::new()) else {
            return;
        };
        let device = raster.device.as_ref().unwrap();
        let factory = raster.texture_factory().unwrap();
        let pixels = vec![200u8; 128 * 128 * 4];
        let before = device.gpu.submit_count();

        let mut batch = factory.begin_batch::<usize>();
        for i in 0..5 {
            assert!(batch.stage_rgba(i, 128, 128, &pixels));
        }
        let uploaded = batch.submit().expect("coalesced batch upload");
        assert_eq!(uploaded.len(), 5);
        assert_eq!(
            device.gpu.submit_count() - before,
            1,
            "5 background >=128px uploads must coalesce into 1 queue.submit"
        );

        let mut failing = factory.begin_batch::<usize>();
        assert!(failing.stage_rgba(0, 128, 128, &pixels));
        device.gpu.force_device_lost();
        assert_eq!(failing.submit().err(), Some(crate::Status::DeviceLost));
    }
}

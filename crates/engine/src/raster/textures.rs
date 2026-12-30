//! Skia image backing, per-device texture cache, and background upload factory.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rustc_hash::FxHashMap;
use skia_safe::{AlphaType, ColorSpace, ColorType, Data, Image, ImageInfo, images};

use crate::raster::{ImagePixels, Status};

static NEXT_UPLOAD: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImageUploadStats {
    pub external_direct_import: u64,
    pub external_gpu_convert: u64,
    pub external_cpu_readback: u64,
    pub external_rejected: u64,
    pub source_bytes: u64,
    pub temporary_bytes: u64,
    pub resident_bytes: u64,
    pub render_passes: u32,
}

impl ImageUploadStats {
    pub(crate) fn accumulate(&mut self, other: Self) {
        self.external_direct_import = self
            .external_direct_import
            .saturating_add(other.external_direct_import);
        self.external_gpu_convert = self
            .external_gpu_convert
            .saturating_add(other.external_gpu_convert);
        self.external_cpu_readback = self
            .external_cpu_readback
            .saturating_add(other.external_cpu_readback);
        self.external_rejected = self
            .external_rejected
            .saturating_add(other.external_rejected);
        self.source_bytes = self.source_bytes.saturating_add(other.source_bytes);
        self.temporary_bytes = self.temporary_bytes.saturating_add(other.temporary_bytes);
        self.resident_bytes = self.resident_bytes.saturating_add(other.resident_bytes);
        self.render_passes = self.render_passes.saturating_add(other.render_passes);
    }
}

/// An immutable Skia image (`Send + Sync`) prepared on an I/O or producer thread.
#[derive(Clone)]
pub struct GpuImage {
    image: Image,
    lease: Option<Arc<dyn std::any::Any + Send + Sync>>,
    pub width: u32,
    pub height: u32,
    pub(crate) original_size: Option<[u32; 2]>,
    pub geometry: embedder::plugin::FrameGeometry,
    /// Device generation the image belongs to.
    pub device: u64,
    /// Bumped when the producer publishes a new frame for the same source.
    pub revision: u64,
    pub upload: ImageUploadStats,
    /// Monotonic frame sequence submitted before this image entered `TextureCache`.
    pub(crate) installed_after_seq: u64,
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
    /// Creates an immutable Skia raster-backed image from straight-alpha RGBA8 sRGB bytes.
    pub(crate) fn from_rgba(device: u64, width: u32, height: u32, rgba: &[u8]) -> Option<Self> {
        let w = i32::try_from(width).ok().filter(|&v| v > 0)?;
        let h = i32::try_from(height).ok().filter(|&v| v > 0)?;
        let row_bytes = usize::try_from(width).ok()?.checked_mul(4)?;
        let total_bytes = row_bytes.checked_mul(usize::try_from(height).ok()?)?;
        if rgba.len() < total_bytes {
            return None;
        }
        let info = ImageInfo::new(
            (w, h),
            ColorType::RGBA8888,
            AlphaType::Unpremul,
            Some(ColorSpace::new_srgb()),
        );
        let data = Data::new_copy(&rgba[..total_bytes]);
        let image = images::raster_from_data(&info, data, row_bytes)?;
        let bytes = total_bytes as u64;
        Some(Self {
            image,
            lease: None,
            width,
            height,
            original_size: None,
            geometry: embedder::plugin::FrameGeometry::default(),
            device,
            revision: NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed),
            upload: ImageUploadStats {
                source_bytes: bytes,
                resident_bytes: bytes,
                ..Default::default()
            },
            installed_after_seq: 0,
        })
    }

    pub(crate) fn from_skia_image(device: u64, image: Image, bytes: u64) -> Self {
        let width = u32::try_from(image.width().max(0)).unwrap_or(0);
        let height = u32::try_from(image.height().max(0)).unwrap_or(0);
        Self {
            image,
            lease: None,
            width,
            height,
            original_size: None,
            geometry: embedder::plugin::FrameGeometry::default(),
            device,
            revision: NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed),
            upload: ImageUploadStats {
                source_bytes: bytes,
                resident_bytes: bytes,
                ..Default::default()
            },
            installed_after_seq: 0,
        }
    }

    /// Creates an external GPU-backed Skia image that keeps `lease` alive while
    /// cached or in flight on the GPU.
    #[cfg_attr(
        not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos",
            test
        )),
        expect(
            dead_code,
            reason = "external GPU leases are only constructed on GPU backends and tests"
        )
    )]
    pub(crate) fn from_external(
        device: u64,
        image: Image,
        width: u32,
        height: u32,
        bytes: u64,
        lease: Arc<dyn std::any::Any + Send + Sync>,
    ) -> Self {
        Self {
            image,
            lease: Some(lease),
            width,
            height,
            original_size: None,
            geometry: embedder::plugin::FrameGeometry::default(),
            device,
            revision: NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed),
            upload: ImageUploadStats {
                external_direct_import: 1,
                source_bytes: bytes,
                resident_bytes: bytes,
                ..Default::default()
            },
            installed_after_seq: 0,
        }
    }

    pub fn image(&self) -> &Image {
        &self.image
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

    pub fn original_size(&self) -> Option<[u32; 2]> {
        self.original_size
    }

    pub fn set_geometry(&mut self, geometry: embedder::plugin::FrameGeometry) -> bool {
        if !geometry.is_valid() || self.geometry == geometry {
            return false;
        }
        self.geometry = geometry;
        self.revision = NEXT_UPLOAD.fetch_add(1, Ordering::Relaxed);
        self.upload = ImageUploadStats::default();
        true
    }
}

/// One staged texture upload produced by [`UploadBatch`].
pub struct StagedUpload<T> {
    pub key: T,
    pub image: GpuImage,
}

/// Coalesced background image upload batch.
pub struct UploadBatch<'a, T> {
    factory: &'a TextureFactory,
    staged: Vec<StagedUpload<T>>,
}

impl<T> UploadBatch<'_, T> {
    /// Stages straight-alpha RGBA8 sRGB pixels for inclusion in this upload batch.
    pub fn stage_rgba(&mut self, key: T, width: u32, height: u32, rgba: &[u8]) -> bool {
        let Some(image) = self.factory.upload_rgba(width, height, rgba) else {
            return false;
        };
        self.staged.push(StagedUpload { key, image });
        true
    }

    /// Completes the batch and returns the prepared images in stage order.
    pub fn submit(self) -> Result<Vec<StagedUpload<T>>, Status> {
        Ok(self.staged)
    }
}

/// Device access for background image preparation. `Send + Sync`.
#[derive(Clone, Debug)]
pub struct TextureFactory {
    device_generation: u64,
}

impl TextureFactory {
    pub(crate) fn new(device_generation: u64) -> Self {
        Self { device_generation }
    }

    /// Starts a coalesced background upload batch.
    pub fn begin_batch<T>(&self) -> UploadBatch<'_, T> {
        UploadBatch {
            factory: self,
            staged: Vec::new(),
        }
    }

    /// Copies straight-alpha RGBA8 sRGB pixels into an immutable Skia image.
    pub fn upload_rgba(&self, width: u32, height: u32, rgba: &[u8]) -> Option<GpuImage> {
        GpuImage::from_rgba(self.device_generation, width, height, rgba)
    }

    pub fn device_generation(&self) -> u64 {
        self.device_generation
    }
}

#[derive(Default)]
pub(crate) struct TextureCache {
    pub(crate) entries: FxHashMap<Arc<str>, GpuImage>,
    pub(crate) pending_upload: ImageUploadStats,
    external_lease_count: usize,
    retired: Vec<(u64, Arc<dyn std::any::Any + Send + Sync>)>,
}

impl TextureCache {
    pub(crate) fn has_external_leases(&self) -> bool {
        self.external_lease_count > 0
    }

    pub(crate) fn install(&mut self, source: &str, mut image: GpuImage, submitted_seq: u64) {
        image.installed_after_seq = submitted_seq;
        if image.lease.is_some() {
            self.external_lease_count = self.external_lease_count.saturating_add(1);
        }
        if let Some(old) = self.entries.insert(Arc::from(source), image)
            && let Some(lease) = old.lease
        {
            self.external_lease_count = self.external_lease_count.saturating_sub(1);
            self.retired.push((old.installed_after_seq, lease));
        }
    }

    pub(crate) fn update_geometry(
        &mut self,
        source: &str,
        geometry: embedder::plugin::FrameGeometry,
    ) -> bool {
        self.entries
            .get_mut(source)
            .is_some_and(|image| image.set_geometry(geometry))
    }

    pub(crate) fn forget(&mut self, source: &str) {
        if let Some(old) = self.entries.remove(source)
            && let Some(lease) = old.lease
        {
            self.external_lease_count = self.external_lease_count.saturating_sub(1);
            self.retired.push((old.installed_after_seq, lease));
        }
    }

    pub(crate) fn clear(&mut self) {
        for (_, old) in self.entries.drain() {
            if let Some(lease) = old.lease {
                self.retired.push((old.installed_after_seq, lease));
            }
        }
        self.external_lease_count = 0;
    }

    pub(crate) fn take_retired_leases(
        &mut self,
    ) -> Vec<(u64, Arc<dyn std::any::Any + Send + Sync>)> {
        std::mem::take(&mut self.retired)
    }

    pub(crate) fn note_external_upload(&mut self, stats: ImageUploadStats) {
        self.pending_upload.accumulate(stats);
    }

    pub(crate) fn note_external_rejection(&mut self) {
        self.pending_upload.external_rejected =
            self.pending_upload.external_rejected.saturating_add(1);
    }

    pub(crate) fn take_upload_stats(&mut self) -> ImageUploadStats {
        std::mem::take(&mut self.pending_upload)
    }

    pub(crate) fn upload_from_pixels(
        &mut self,
        device_generation: u64,
        source: &Arc<str>,
        pixels: ImagePixels<'_>,
    ) -> Result<(), Status> {
        let mut image =
            GpuImage::from_rgba(device_generation, pixels.width, pixels.height, pixels.rgba)
                .ok_or(Status::BadScene)?;
        if !pixels.geometry.is_valid() {
            return Err(Status::BadScene);
        }
        image.geometry = pixels.geometry;
        if let Some(orig) = pixels.original_size {
            image.set_original_size(orig);
        }
        self.pending_upload.accumulate(image.upload);
        image.upload = ImageUploadStats::default();
        self.entries.insert(Arc::clone(source), image);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::TextureFactory;

    #[test]
    fn upload_batch_stages_valid_rgba_and_skips_invalid_inputs() {
        let factory = TextureFactory::new(7);
        let mut batch = factory.begin_batch::<&str>();
        let valid = vec![255u8; 2 * 2 * 4];
        assert!(batch.stage_rgba("valid", 2, 2, &valid));
        assert!(!batch.stage_rgba("empty", 0, 2, &valid));
        assert!(!batch.stage_rgba("short", 2, 2, &[255; 4]));

        let uploaded = match batch.submit() {
            Ok(uploaded) => uploaded,
            Err(err) => panic!("upload batch should succeed: {err:?}"),
        };
        assert_eq!(uploaded.len(), 1);
        assert_eq!(uploaded[0].key, "valid");
        assert_eq!(uploaded[0].image.device, 7);
        assert_eq!(uploaded[0].image.display_size(), (2.0, 2.0));
    }
}

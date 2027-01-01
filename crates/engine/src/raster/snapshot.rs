//! Two-tier eviction/detach snapshot buffer with theme backdrop fallback.
//!
//! - **Tier 1 (`GpuImage`)**: GPU-backed (or full-res offscreen) `skia_safe::Image` latched
//!   from the surface's last rendered frame.
//! - **Tier 2 (`Bitmap05x`)**: Downscaled 0.5x CPU RGBA bitmap demoted under
//!   `MemoryPressureLevel::Background` to release GPU memory.
//! - **Tier 3 (`BackdropOnly`)**: Theme backdrop fill color retained under
//!   `MemoryPressureLevel::Critical` so foreground
//!   return never flashes unstyled white.

use std::sync::Arc;

use embedder::SnapshotTierKind;
use skia_safe::{
    AlphaType, BlendMode, Canvas, Color, ColorSpace, ColorType, CubicResampler, FilterMode, Image,
    ImageInfo, MipmapMode, Paint, Rect, SamplingOptions, surfaces,
};

use crate::raster::present::BackingPresentMode;
use crate::raster::submit::GpuBackend;
use crate::raster::{PixelSize, Rasterizer};

#[derive(Clone)]
enum SnapshotPayload {
    Tier1Gpu {
        image: Image,
        size: PixelSize,
    },
    Tier2Bitmap05x {
        width: u32,
        height: u32,
        rgba: Arc<[u8]>,
    },
    Tier3Backdrop,
}

/// Retained last-frame snapshot presented at 0ms while a detached/evicted script
/// is cold-restarting, atomically replaced on the first non-empty `LayerTree`.
#[derive(Clone)]
pub struct SnapshotBuffer {
    payload: SnapshotPayload,
    backdrop: Color,
}

impl SnapshotBuffer {
    /// Creates a backdrop-only snapshot when no rendered frame exists yet.
    pub fn backdrop_only(argb: u32) -> Self {
        Self {
            payload: SnapshotPayload::Tier3Backdrop,
            backdrop: Color::new(argb),
        }
    }

    /// Creates a Tier 1 snapshot from an already-latched Skia [`Image`].
    pub fn from_image(image: Image, size: PixelSize, argb: u32) -> Self {
        Self {
            payload: SnapshotPayload::Tier1Gpu { image, size },
            backdrop: Color::new(argb),
        }
    }

    pub fn tier_kind(&self) -> SnapshotTierKind {
        match self.payload {
            SnapshotPayload::Tier1Gpu { .. } => SnapshotTierKind::GpuImage,
            SnapshotPayload::Tier2Bitmap05x { .. } => SnapshotTierKind::Bitmap05x,
            SnapshotPayload::Tier3Backdrop => SnapshotTierKind::BackdropOnly,
        }
    }

    pub fn backdrop_argb(&self) -> u32 {
        let c = self.backdrop;
        ((u32::from(c.a())) << 24)
            | ((u32::from(c.r())) << 16)
            | ((u32::from(c.g())) << 8)
            | u32::from(c.b())
    }

    pub fn set_backdrop_argb(&mut self, argb: u32) {
        self.backdrop = Color::new(argb);
    }

    /// Demotes Tier 1 image -> Tier 2 downscaled 0.5x CPU RGBA bitmap, releasing GPU memory.
    ///
    /// Texture-backed GPU images cannot be drawn onto a CPU raster canvas without a live
    /// GPU context; callers with a [`Rasterizer`] should prefer
    /// [`Rasterizer::demote_snapshot_to_tier2`]. If GPU readback is unavailable or fails,
    /// degrades cleanly to Tier 3 (`BackdropOnly`) instead of faking a Tier 2 bitmap.
    pub fn demote_to_tier2(&mut self) {
        self.demote_to_tier2_with_gpu(None);
    }

    pub(crate) fn demote_to_tier2_with_gpu(&mut self, gpu: Option<&mut GpuBackend>) {
        let SnapshotPayload::Tier1Gpu { image, size } = &self.payload else {
            return;
        };
        let target_w = (size.width / 2).max(1);
        let target_h = (size.height / 2).max(1);
        let (Ok(w_i32), Ok(h_i32)) = (i32::try_from(target_w), i32::try_from(target_h)) else {
            self.payload = SnapshotPayload::Tier3Backdrop;
            return;
        };
        let info = ImageInfo::new(
            (w_i32, h_i32),
            ColorType::RGBA8888,
            AlphaType::Premul,
            Some(ColorSpace::new_srgb()),
        );
        let Some(row_bytes) = (target_w as usize).checked_mul(4) else {
            self.payload = SnapshotPayload::Tier3Backdrop;
            return;
        };
        let Some(total) = row_bytes.checked_mul(target_h as usize) else {
            self.payload = SnapshotPayload::Tier3Backdrop;
            return;
        };
        let mut rgba = vec![0u8; total];
        let ok = if image.is_texture_backed() {
            gpu.is_some_and(|backend| {
                backend.read_downscaled_image(image, &info, &mut rgba, row_bytes)
            })
        } else if let Some(mut surf) = surfaces::raster(&info, None, None) {
            let dest = Rect::from_wh(target_w as f32, target_h as f32);
            let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::None);
            let mut paint = Paint::default();
            paint.set_blend_mode(BlendMode::Src);
            surf.canvas()
                .draw_image_rect_with_sampling_options(image, None, dest, sampling, &paint);
            surf.read_pixels(&info, &mut rgba, row_bytes, (0, 0))
        } else {
            false
        };
        if ok {
            self.payload = SnapshotPayload::Tier2Bitmap05x {
                width: target_w,
                height: target_h,
                rgba: Arc::from(rgba),
            };
        } else {
            self.payload = SnapshotPayload::Tier3Backdrop;
        }
    }

    /// Demotes any image/bitmap tier to Tier 3 theme backdrop color only.
    pub fn demote_to_backdrop(&mut self) {
        self.payload = SnapshotPayload::Tier3Backdrop;
    }

    /// Draws the snapshot onto `canvas` covering `dest`.
    pub fn draw_onto(&self, canvas: &Canvas, dest: Rect) {
        canvas.clear(self.backdrop);
        match &self.payload {
            SnapshotPayload::Tier1Gpu { image, .. } => {
                let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::None);
                let paint = Paint::default();
                canvas.draw_image_rect_with_sampling_options(image, None, dest, sampling, &paint);
            }
            SnapshotPayload::Tier2Bitmap05x {
                width,
                height,
                rgba,
            } => {
                let (Ok(w), Ok(h)) = (i32::try_from(*width), i32::try_from(*height)) else {
                    return;
                };
                let info = ImageInfo::new(
                    (w, h),
                    ColorType::RGBA8888,
                    AlphaType::Premul,
                    Some(ColorSpace::new_srgb()),
                );
                let data = skia_safe::Data::new_copy(rgba);
                let row_bytes = (*width as usize).saturating_mul(4);
                if let Some(img) = skia_safe::images::raster_from_data(&info, data, row_bytes) {
                    let sampling = SamplingOptions::from(CubicResampler::mitchell());
                    let paint = Paint::default();
                    canvas
                        .draw_image_rect_with_sampling_options(&img, None, dest, sampling, &paint);
                }
            }
            SnapshotPayload::Tier3Backdrop => {}
        }
    }
}

impl Rasterizer {
    /// Captures a Tier 1 [`SnapshotBuffer`] from the currently installed frame
    /// (GPU offscreen render target when active, CPU raster surface in headless mode).
    pub fn capture_frame_snapshot(
        &mut self,
        pixels: PixelSize,
        backdrop_argb: u32,
    ) -> SnapshotBuffer {
        if self.frame.is_none() || !pixels.is_usable() {
            return SnapshotBuffer::backdrop_only(backdrop_argb);
        }
        let (Ok(w), Ok(h)) = (i32::try_from(pixels.width), i32::try_from(pixels.height)) else {
            return SnapshotBuffer::backdrop_only(backdrop_argb);
        };
        let info = ImageInfo::new(
            (w, h),
            ColorType::RGBA8888,
            AlphaType::Premul,
            Some(ColorSpace::new_srgb()),
        );
        self.prepare_frame_textures(pixels);
        let mut target_surface = self
            .device
            .as_ref()
            .and_then(|device| device.gpu.borrow_mut().as_mut()?.make_render_target(&info))
            .or_else(|| surfaces::raster(&info, None, None));
        let Some(surface) = target_surface.as_mut() else {
            return SnapshotBuffer::backdrop_only(backdrop_argb);
        };
        let plan = crate::raster::present::RetainedDamagePlan {
            damage: crate::raster::damage::DamageRect::Full,
            full_reason: crate::raster::FullRedrawReason::default(),
        };
        let _ = self.encode_retained_surface(surface, pixels, plan, BackingPresentMode::Retained);
        let image = surface.image_snapshot();
        SnapshotBuffer::from_image(image, pixels, backdrop_argb)
    }

    /// Sets or clears the fallback snapshot rendered when no active `Frame` is installed.
    pub fn set_active_snapshot(&mut self, snapshot: Option<SnapshotBuffer>) {
        self.active_snapshot = snapshot;
    }

    /// Demotes a Tier 1 snapshot using this rasterizer's live GPU context when available,
    /// falling back cleanly to Tier 3 (`BackdropOnly`) if GPU readback is unavailable or fails.
    pub fn demote_snapshot_to_tier2(&mut self, snapshot: &mut SnapshotBuffer) {
        let mut gpu_guard = self.device.as_ref().map(|device| device.gpu.borrow_mut());
        let gpu = gpu_guard.as_mut().and_then(|slot| slot.as_mut());
        snapshot.demote_to_tier2_with_gpu(gpu);
    }

    pub fn active_snapshot_tier(&self) -> SnapshotTierKind {
        self.active_snapshot
            .as_ref()
            .map_or(SnapshotTierKind::None, SnapshotBuffer::tier_kind)
    }

    /// Aggressive memory pressure reclamation (`Critical` / `Background`):
    /// runs [`Self::trim`] and additionally clears picture and texture caches.
    pub fn trim_aggressive(&mut self) {
        self.trim();
        if let Some(device) = self.device.as_mut() {
            device.picture_cache.borrow_mut().clear();
            device.clear_textures();
            self.bump_texture_epoch();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::{FontLibrary, RasterOptions};

    #[test]
    fn snapshot_buffer_transitions_through_all_three_tiers_and_renders_backdrop() {
        let mut raster =
            Rasterizer::headless(RasterOptions::default(), FontLibrary::new()).expect("headless");
        let pixels = PixelSize::new(64, 48);
        let info = ImageInfo::new(
            (64, 48),
            ColorType::RGBA8888,
            AlphaType::Premul,
            Some(ColorSpace::new_srgb()),
        );
        let mut src = surfaces::raster(&info, None, None).expect("src surface");
        src.canvas().clear(Color::from_argb(255, 20, 120, 220));
        let mut snap = SnapshotBuffer::from_image(src.image_snapshot(), pixels, 0xFF102030);
        assert_eq!(snap.tier_kind(), SnapshotTierKind::GpuImage);

        // Render Tier 1 through headless Rasterizer with no installed Frame.
        raster.set_active_snapshot(Some(snap.clone()));
        let rgba1 = raster.render_rgba(pixels).expect("render tier 1");
        assert_eq!(&rgba1[0..4], &[20, 120, 220, 255]);

        // Demote Tier 1 -> Tier 2 (0.5x bitmap: 32x24) and verify pixels remain non-white.
        snap.demote_to_tier2();
        assert_eq!(snap.tier_kind(), SnapshotTierKind::Bitmap05x);
        raster.set_active_snapshot(Some(snap.clone()));
        let rgba2 = raster.render_rgba(pixels).expect("render tier 2");
        assert_eq!(&rgba2[0..4], &[20, 120, 220, 255]);

        // Demote Tier 2 -> Tier 3 (Theme backdrop only).
        snap.demote_to_backdrop();
        assert_eq!(snap.tier_kind(), SnapshotTierKind::BackdropOnly);
        raster.set_active_snapshot(Some(snap));
        let rgba3 = raster.render_rgba(pixels).expect("render tier 3");
        assert_eq!(&rgba3[0..4], &[0x10, 0x20, 0x30, 255]);
    }

    #[cfg(target_os = "macos")]
    fn assert_metal_snapshot_gpu_readback_and_degrade(arch: crate::raster::SkiaArchitecture) {
        let mut raster = Rasterizer::headless(
            RasterOptions {
                backend: Some(crate::raster::RasterBackend::Metal),
                architecture: arch,
                ..RasterOptions::default()
            },
            FontLibrary::new(),
        )
        .expect("headless");
        let metal =
            crate::raster::metal::MetalContext::new(None, arch).expect("MetalContext on macOS");
        let _ = raster.ensure_device();
        {
            let device = raster.device.as_ref().expect("device");
            *device.gpu.borrow_mut() = Some(GpuBackend::Metal(metal));
        }

        let pixels = PixelSize::new(64, 48);
        let info = ImageInfo::new(
            (64, 48),
            ColorType::RGBA8888,
            AlphaType::Premul,
            Some(ColorSpace::new_srgb()),
        );
        let gpu_image = {
            let device = raster.device.as_ref().expect("device");
            let mut gpu = device.gpu.borrow_mut();
            let mut surf = gpu
                .as_mut()
                .expect("gpu")
                .make_render_target(&info)
                .expect("gpu render target");
            surf.canvas().clear(Color::from_argb(255, 20, 120, 220));
            surf.image_snapshot()
        };
        assert!(
            gpu_image.is_texture_backed(),
            "Metal offscreen snapshot must be GPU texture-backed"
        );

        // 1. Without a GPU context, demote_to_tier2() MUST NOT fake Tier 2 with backdrop pixels;
        //    it must degrade cleanly to Tier 3 (`BackdropOnly`).
        let mut snap_no_gpu = SnapshotBuffer::from_image(gpu_image.clone(), pixels, 0xFFAA5511);
        snap_no_gpu.demote_to_tier2();
        assert_eq!(
            snap_no_gpu.tier_kind(),
            SnapshotTierKind::BackdropOnly,
            "GPU texture-backed snapshot without GPU readback context must degrade to Tier 3"
        );

        // 2. With live Metal GPU context, demote_snapshot_to_tier2() reads back the REAL pixels!
        let mut snap_with_gpu = SnapshotBuffer::from_image(gpu_image, pixels, 0xFFAA5511);
        raster.demote_snapshot_to_tier2(&mut snap_with_gpu);
        assert_eq!(
            snap_with_gpu.tier_kind(),
            SnapshotTierKind::Bitmap05x,
            "live Metal GPU readback must succeed into Tier 2"
        );
        raster.set_active_snapshot(Some(snap_with_gpu));
        let rgba = raster.render_rgba(pixels).expect("render tier 2 bitmap");
        assert_eq!(
            &rgba[0..4],
            &[20, 120, 220, 255],
            "Tier 2 bitmap must contain real GPU pixels, not backdrop 0xAA/0x55/0x11"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn metal_graphite_snapshot_demote_reads_gpu_pixels_and_degrades_without_gpu() {
        assert_metal_snapshot_gpu_readback_and_degrade(crate::raster::SkiaArchitecture::Graphite);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn metal_ganesh_snapshot_demote_reads_gpu_pixels_and_degrades_without_gpu() {
        assert_metal_snapshot_gpu_readback_and_degrade(crate::raster::SkiaArchitecture::Ganesh);
    }
}

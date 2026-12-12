//! Ganesh Metal backend and Apple Core Animation / Core Video texture interop.

use std::any::Any;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CGSize;
use objc2_metal::{
    MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandQueue, MTLCreateSystemDefaultDevice,
    MTLDevice, MTLDrawable, MTLPixelFormat, MTLResource, MTLTexture, MTLTextureType,
    MTLTextureUsage,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use skia_safe::gpu::{self, DirectContext, Mipmapped, SurfaceOrigin, ganesh, mtl};
use skia_safe::yuva_info::{PlaneConfig, Subsampling};
use skia_safe::{AlphaType, Color, ColorSpace, ColorType, Surface, YUVAInfo, YUVColorSpace};

use crate::playback::{self, PlaybackOutput};
use crate::runtime_effect::EffectFailure;
use crate::{GpuImage, PixelSize, RasterBackend, Rasterizer, RenderStats, RenderSurface, Status};

type Texture = ProtocolObject<dyn MTLTexture>;
type Drawable = ProtocolObject<dyn CAMetalDrawable>;

/// Shared Skia Ganesh Metal context for macOS and iOS.
pub(crate) struct MetalContext {
    // Drop `direct_context` before `queue` and `device` so Skia releases Metal resources first.
    direct_context: DirectContext,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    max_texture_size: u32,
}

impl MetalContext {
    pub(crate) fn new() -> Result<Self, Status> {
        let device =
            MTLCreateSystemDefaultDevice().ok_or(Status::NoDevice(RasterBackend::Metal))?;
        let queue = device
            .newCommandQueue()
            .ok_or(Status::NoDevice(RasterBackend::Metal))?;
        #[expect(
            unsafe_code,
            reason = "Skia retains the non-null MTLDevice and MTLCommandQueue pointers"
        )]
        // SAFETY: `device` and `queue` are live retained Objective-C objects that outlive `backend`.
        let backend = unsafe {
            mtl::BackendContext::new(
                Retained::as_ptr(&device).cast_mut().cast(),
                Retained::as_ptr(&queue).cast_mut().cast(),
            )
        };
        let direct_context = ganesh::mtl::direct_contexts::make_metal(&backend, None)
            .ok_or(Status::NoDevice(RasterBackend::Metal))?;
        let max_texture_size = u32::try_from(direct_context.max_texture_size().max(1)).unwrap_or(1);
        Ok(Self {
            direct_context,
            queue,
            device,
            max_texture_size,
        })
    }

    pub(crate) fn sync_idle(&mut self) {
        let _ = self.direct_context.flush_submit_and_sync_cpu();
    }

    pub(crate) fn is_lost(&mut self) -> bool {
        self.direct_context.abandoned()
    }

    pub(crate) fn check_size(&self, size: PixelSize) -> Result<(), Status> {
        if !size.is_usable() {
            return Err(Status::NotReady);
        }
        if size.width > self.max_texture_size || size.height > self.max_texture_size {
            return Err(Status::BadScene);
        }
        Ok(())
    }

    fn matches_texture(&self, texture: &Texture, size: PixelSize) -> bool {
        let texture_device = texture.device();
        std::ptr::eq(&*texture_device, &*self.device)
            && texture.textureType() == MTLTextureType::Type2D
            && texture.width() == size.width as usize
            && texture.height() == size.height as usize
            && texture.depth() == 1
            && texture.sampleCount() == 1
            && texture.arrayLength() == 1
            && texture.mipmapLevelCount() == 1
    }

    fn wrap_render_target(
        &mut self,
        texture: &Texture,
        pixels: PixelSize,
        color_type: ColorType,
    ) -> Result<Surface, Status> {
        self.check_size(pixels)?;
        let width = i32::try_from(pixels.width).map_err(|_| Status::BadScene)?;
        let height = i32::try_from(pixels.height).map_err(|_| Status::BadScene)?;
        let raw_ptr = std::ptr::from_ref(texture).cast_mut().cast::<c_void>();
        #[expect(
            unsafe_code,
            reason = "Skia retains the live MTLTexture for the lifetime of TextureInfo"
        )]
        // SAFETY: `texture` comes from a live retained `CAMetalDrawable` or `Retained<MTLTexture>`.
        let tex_info = unsafe { mtl::TextureInfo::new(raw_ptr) };
        let rt = ganesh::mtl::backend_render_targets::make_mtl((width, height), &tex_info);
        gpu::surfaces::wrap_backend_render_target(
            &mut self.direct_context,
            &rt,
            SurfaceOrigin::TopLeft,
            color_type,
            Some(ColorSpace::new_srgb()),
            None,
        )
        .ok_or(Status::PresentFailed)
    }
}

/// Core Animation `CAMetalLayer` window target bound to a [`MetalContext`].
pub(crate) struct MetalWindowSurface {
    layer: Retained<CAMetalLayer>,
    configured_size: PixelSize,
}

impl MetalWindowSurface {
    /// Retains and configures `raw_layer` for Skia Ganesh Metal rendering.
    ///
    /// # Safety
    ///
    /// `raw_layer` must point to a live `CAMetalLayer` retained by the host.
    #[expect(
        unsafe_code,
        reason = "retaining a host-provided CAMetalLayer across Surface lifetime"
    )]
    pub(crate) unsafe fn new(
        metal: &MetalContext,
        raw_layer: NonNull<c_void>,
        pixels: PixelSize,
    ) -> Result<Self, Status> {
        metal.check_size(pixels)?;
        // SAFETY: the caller guarantees `raw_layer` points to a valid live `CAMetalLayer`.
        let layer = unsafe { Retained::retain(raw_layer.as_ptr().cast::<CAMetalLayer>()) }
            .ok_or(Status::SurfaceLost)?;
        let mut surface = Self {
            layer,
            configured_size: PixelSize::default(),
        };
        surface.configure(metal, pixels)?;
        Ok(surface)
    }

    pub(crate) fn configure(
        &mut self,
        metal: &MetalContext,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        metal.check_size(pixels)?;
        let needs_device = self
            .layer
            .device()
            .is_none_or(|d| !std::ptr::eq(&*d, &*metal.device));
        if needs_device {
            self.layer.setDevice(Some(&metal.device));
        }
        if self.layer.pixelFormat() != MTLPixelFormat::BGRA8Unorm {
            self.layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        }
        if self.layer.framebufferOnly() {
            self.layer.setFramebufferOnly(false);
        }
        self.layer.setAllowsNextDrawableTimeout(true);
        if self.configured_size != pixels {
            self.layer.setDrawableSize(CGSize::new(
                f64::from(pixels.width),
                f64::from(pixels.height),
            ));
            self.configured_size = pixels;
        }
        Ok(())
    }
}

struct MetalTextureLease {
    // Hold the retained Metal texture before invoking the producer release callback.
    _textures: Vec<Retained<Texture>>,
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
}

#[expect(
    unsafe_code,
    reason = "Retained MTLTexture handles may be dropped from any thread after GPU completion"
)]
// SAFETY: `Retained<ProtocolObject<dyn MTLTexture>>` refers to an immutable thread-safe Metal object
// after producer writes finish, and `release` is `Send + Sync`.
unsafe impl Send for MetalTextureLease {}

#[expect(
    unsafe_code,
    reason = "MetalTextureLease is immutable after construction and synchronizes drop cleanly"
)]
// SAFETY: `MetalTextureLease` exposes no interior mutability across shared references.
unsafe impl Sync for MetalTextureLease {}

impl Drop for MetalTextureLease {
    fn drop(&mut self) {
        self._textures.clear();
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

/// A set of drawable encodings owned by the raster queue until submission.
pub struct MetalSliceBatch {
    generation: u64,
    frame_revision: u64,
    started: Instant,
    encode: Duration,
    encoded_any: bool,
    render_stats: RenderStats,
    effect_failures: Vec<EffectFailure>,
}

fn drawable_color_type(format: MTLPixelFormat) -> Result<ColorType, Status> {
    if format == MTLPixelFormat::BGRA8Unorm || format == MTLPixelFormat::BGRA8Unorm_sRGB {
        Ok(ColorType::BGRA8888)
    } else if format == MTLPixelFormat::RGBA16Float {
        Ok(ColorType::RGBAF16)
    } else {
        Err(Status::PresentFailed)
    }
}

fn imported_bgra_color_space(format: MTLPixelFormat) -> Option<(MTLPixelFormat, ColorSpace)> {
    if format == MTLPixelFormat::BGRA8Unorm {
        Some((format, ColorSpace::new_srgb()))
    } else if format == MTLPixelFormat::BGRA8Unorm_sRGB {
        Some((format, ColorSpace::new_srgb_linear()))
    } else {
        None
    }
}

fn yuva_color_space(matrix: impasto::YuvMatrix, full_range: bool) -> YUVColorSpace {
    match (matrix, full_range) {
        (impasto::YuvMatrix::Bt601, true) => YUVColorSpace::JPEG_Full,
        (impasto::YuvMatrix::Bt601, false) => YUVColorSpace::Rec601_Limited,
        (impasto::YuvMatrix::Bt709, true) => YUVColorSpace::Rec709_Full,
        (impasto::YuvMatrix::Bt709, false) => YUVColorSpace::Rec709_Limited,
        (impasto::YuvMatrix::Bt2020, true) => YUVColorSpace::BT2020_8bit_Full,
        (impasto::YuvMatrix::Bt2020, false) => YUVColorSpace::BT2020_8bit_Limited,
    }
}

fn import_plane_texture(
    metal: &mut MetalContext,
    texture: &Texture,
    pixels: PixelSize,
    expected_format: MTLPixelFormat,
) -> Option<gpu::BackendTexture> {
    if !metal.matches_texture(texture, pixels)
        || texture.pixelFormat() != expected_format
        || !texture.usage().contains(MTLTextureUsage::ShaderRead)
        || texture.isFramebufferOnly()
    {
        return None;
    }
    let width = i32::try_from(pixels.width).ok()?;
    let height = i32::try_from(pixels.height).ok()?;
    let raw_ptr = std::ptr::from_ref(texture).cast_mut().cast::<c_void>();
    #[expect(
        unsafe_code,
        reason = "Skia retains the live MTLTexture pointer for TextureInfo"
    )]
    // SAFETY: `texture` is a validated live `MTLTexture` belonging to `metal.device`.
    let tex_info = unsafe { mtl::TextureInfo::new(raw_ptr) };
    #[expect(
        unsafe_code,
        reason = "BackendTexture wraps a validated Metal plane belonging to this device"
    )]
    // SAFETY: plane dimensions, format, and device membership were verified above.
    Some(unsafe {
        ganesh::mtl::backend_textures::make_mtl(
            (width, height),
            Mipmapped::No,
            &tex_info,
            "impasto metal plane",
        )
    })
}

impl Rasterizer {
    pub(crate) fn present_metal(
        &mut self,
        surface: &mut RenderSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let present_total_start = Instant::now();
        self.render_gpu_views_for_frame(pixels);

        let generation = {
            let device = self.device.as_mut().ok_or(Status::NotReady)?;
            device.generation
        };
        if surface.device_generation() != generation {
            return Err(Status::DeviceLost);
        }

        let drawable = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let metal = match gpu_ref.as_mut() {
                Some(crate::GpuBackend::Metal(metal)) => metal,
                None => return Err(Status::NotReady),
            };
            if metal.is_lost() {
                return Err(Status::DeviceLost);
            }
            let crate::surface::SurfaceBackend::Metal(metal_surface) = &mut surface.backend;
            metal_surface.configure(metal, pixels)?;
            let acquire_start = Instant::now();
            let drawable = metal_surface
                .layer
                .nextDrawable()
                .ok_or(Status::AcquireMiss)?;
            self.stats.acquire = acquire_start.elapsed();
            let texture = drawable.texture();
            if !metal.matches_texture(&texture, pixels) {
                return Err(Status::AcquireMiss);
            }
            drawable
        };

        let texture = drawable.texture();
        let (playback_out, flush_elapsed, queue_submit_elapsed, submit_done) = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let elapsed_secs = self.elapsed_shader_time_secs();
            let mut gpu_ref = device.gpu.borrow_mut();
            let metal = match gpu_ref.as_mut() {
                Some(crate::GpuBackend::Metal(metal)) => metal,
                None => return Err(Status::NotReady),
            };
            let mut skia_surface =
                metal.wrap_render_target(&texture, pixels, ColorType::BGRA8888)?;
            let encode_start = Instant::now();
            skia_surface.canvas().clear(Color::TRANSPARENT);
            let out = if let Some(frame) = self.frame.as_ref() {
                playback::render_tree_slice(
                    skia_surface.canvas(),
                    &frame.tree,
                    &self.fonts,
                    &device.textures.entries,
                    &mut self.effects,
                    &frame.compositor_overrides,
                    &frame.shader_uniform_overrides,
                    None,
                    frame.scale,
                    pixels,
                    elapsed_secs,
                )
            } else {
                PlaybackOutput::default()
            };
            let encode_elapsed = encode_start.elapsed();

            let flush_start = Instant::now();
            metal
                .direct_context
                .flush_and_submit()
                .map_err(|_| Status::PresentFailed)?;
            drop(skia_surface);
            let flush_elapsed = flush_start.elapsed();

            let submit_start = Instant::now();
            let command_buffer = metal.queue.commandBuffer().ok_or(Status::PresentFailed)?;
            let mtl_drawable: Retained<ProtocolObject<dyn MTLDrawable>> = (&drawable).into();
            command_buffer.presentDrawable(&mtl_drawable);
            command_buffer.commit();
            let done = Instant::now();
            let queue_submit_elapsed = done.duration_since(submit_start);

            self.stats.encode = encode_elapsed;
            (out, flush_elapsed, queue_submit_elapsed, done)
        };

        surface.pixels = pixels;
        if let Some(device) = self.device.as_mut() {
            device.advance_retired_frames();
        }
        self.stats.render = playback_out.stats;
        self.stats.flush = flush_elapsed;
        self.stats.queue_submit = queue_submit_elapsed;
        self.stats.submit_done = Some(submit_done);
        self.stats.surface_present = present_total_start.elapsed();
        self.effect_failures = playback_out.effect_failures;
        Ok(())
    }

    pub fn note_metal_acquire(&mut self, elapsed: Duration) {
        self.stats.acquire = elapsed;
    }

    pub fn begin_metal_slices(
        &mut self,
        surface: &RenderSurface,
    ) -> Result<MetalSliceBatch, Status> {
        let generation = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            let Some(crate::GpuBackend::Metal(metal)) = gpu_ref.as_mut() else {
                return Err(Status::NotReady);
            };
            if metal.is_lost() {
                return Err(Status::DeviceLost);
            }
            device.generation
        };
        if surface.device_generation() != generation {
            return Err(Status::DeviceLost);
        }
        let Some(frame_revision) = self.frame.as_ref().map(|f| f.revision) else {
            return Err(Status::NotReady);
        };
        self.render_gpu_views_for_frame(surface.pixels);
        Ok(MetalSliceBatch {
            generation,
            frame_revision,
            started: Instant::now(),
            encode: Duration::ZERO,
            encoded_any: false,
            render_stats: RenderStats {
                passes: 0,
                main_passes: 0,
                direct_present: true,
                ..Default::default()
            },
            effect_failures: Vec::new(),
        })
    }

    /// Records a single drawable without presenting it.
    ///
    /// # Safety
    ///
    /// `drawable` must point to a live CAMetalDrawable retained by the host
    /// through submission and the UIKit transaction.
    #[expect(
        unsafe_code,
        reason = "CAMetalDrawable crosses the retained native surface boundary"
    )]
    pub unsafe fn encode_metal_slice(
        &mut self,
        batch: &mut MetalSliceBatch,
        slice: Option<usize>,
        drawable: *mut c_void,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let device = self.device.as_ref().ok_or(Status::NotReady)?;
        let frame = self.frame.as_ref().ok_or(Status::NotReady)?;
        if batch.generation != device.generation || batch.frame_revision != frame.revision {
            return Err(Status::NotReady);
        }
        // SAFETY: the host guarantees `drawable` points to a retained live `CAMetalDrawable`.
        let drawable =
            unsafe { drawable.cast::<Drawable>().as_ref() }.ok_or(Status::AcquireMiss)?;
        let texture = drawable.texture();
        let color_type = drawable_color_type(texture.pixelFormat())?;
        if !texture.usage().contains(MTLTextureUsage::RenderTarget) {
            return Err(Status::AcquireMiss);
        }
        let subset = slice
            .map(|index| frame.slices.get(index).ok_or(Status::BadScene))
            .transpose()?;

        let elapsed_secs = self.elapsed_shader_time_secs();
        let mut gpu_ref = device.gpu.borrow_mut();
        let metal = match gpu_ref.as_mut() {
            Some(crate::GpuBackend::Metal(metal)) => metal,
            None => return Err(Status::NotReady),
        };
        if !metal.matches_texture(&texture, pixels) {
            return Err(Status::AcquireMiss);
        }

        let encode_start = Instant::now();
        let mut skia_surface = metal.wrap_render_target(&texture, pixels, color_type)?;
        skia_surface.canvas().clear(Color::TRANSPARENT);
        let out = playback::render_tree_slice(
            skia_surface.canvas(),
            &frame.tree,
            &self.fonts,
            &device.textures.entries,
            &mut self.effects,
            &frame.compositor_overrides,
            &frame.shader_uniform_overrides,
            subset,
            frame.scale,
            pixels,
            elapsed_secs,
        );
        metal
            .direct_context
            .flush_and_submit()
            .map_err(|_| Status::PresentFailed)?;
        drop(skia_surface);
        batch.encode += encode_start.elapsed();
        batch.encoded_any = true;
        batch.render_stats.draws = batch.render_stats.draws.saturating_add(out.stats.draws);
        batch.render_stats.passes = batch.render_stats.passes.saturating_add(1);
        batch.render_stats.main_passes = batch.render_stats.main_passes.saturating_add(1);
        batch.render_stats.clip_masks = batch
            .render_stats
            .clip_masks
            .saturating_add(out.stats.clip_masks);
        batch.render_stats.backdrop_passes = batch
            .render_stats
            .backdrop_passes
            .saturating_add(out.stats.backdrop_passes);
        batch.render_stats.shader_effect_passes = batch
            .render_stats
            .shader_effect_passes
            .saturating_add(out.stats.shader_effect_passes);
        batch.effect_failures.extend(out.effect_failures);
        Ok(())
    }

    /// Submits the whole batch and waits for Metal to schedule its tail.
    pub fn wait_for_metal_schedule(&mut self, batch: MetalSliceBatch) -> Result<(), Status> {
        let frame_revision = self.frame.as_ref().map_or(0, |f| f.revision);
        {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            if batch.generation != device.generation || batch.frame_revision != frame_revision {
                return Err(Status::NotReady);
            }
            if !batch.encoded_any {
                return Err(Status::NotReady);
            }
            let mut gpu_ref = device.gpu.borrow_mut();
            let metal = match gpu_ref.as_mut() {
                Some(crate::GpuBackend::Metal(metal)) => metal,
                None => return Err(Status::NotReady),
            };
            let flush_start = Instant::now();
            metal
                .direct_context
                .flush_and_submit()
                .map_err(|_| Status::PresentFailed)?;
            let flush_elapsed = flush_start.elapsed();

            let submit_start = Instant::now();
            let tail = metal.queue.commandBuffer().ok_or(Status::PresentFailed)?;
            tail.commit();
            let submit_done = Instant::now();
            let queue_submit_elapsed = submit_done.duration_since(submit_start);

            let wait_start = Instant::now();
            tail.waitUntilScheduled();
            if metal.is_lost() {
                return Err(Status::DeviceLost);
            }
            if !matches!(
                tail.status(),
                MTLCommandBufferStatus::Scheduled | MTLCommandBufferStatus::Completed
            ) {
                return Err(Status::PresentFailed);
            }
            self.stats.flush = flush_elapsed;
            self.stats.queue_submit = queue_submit_elapsed;
            self.stats.submit_done = Some(submit_done);
            self.stats.surface_present = wait_start.elapsed();
        }
        if let Some(device) = self.device.as_mut() {
            device.advance_retired_frames();
        }
        self.stats.encode = batch.encode;
        self.stats.render = batch.render_stats;
        self.stats.compose = batch.started.elapsed();
        self.effect_failures = batch.effect_failures;
        Ok(())
    }

    /// Imports a ready BGRA8 Core Video frame.
    ///
    /// # Safety
    ///
    /// `texture` must reference a live Metal texture. The producer must finish
    /// writing it before import and keep its backing storage stable until release.
    #[expect(
        unsafe_code,
        reason = "the Apple producer hands over a live Metal texture"
    )]
    pub unsafe fn import_metal_texture(
        &self,
        texture: *const c_void,
        size: [u32; 2],
        release: impl FnOnce() + Send + Sync + 'static,
    ) -> Option<GpuImage> {
        let device = self.device.as_ref()?;
        let mut gpu_ref = device.gpu.borrow_mut();
        let Some(crate::GpuBackend::Metal(metal)) = gpu_ref.as_mut() else {
            return None;
        };
        if metal.is_lost() {
            return None;
        }
        let pixels = PixelSize::new(size[0], size[1]);
        metal.check_size(pixels).ok()?;
        let width = i32::try_from(pixels.width).ok()?;
        let height = i32::try_from(pixels.height).ok()?;
        // SAFETY: the caller guarantees `texture` is a valid live `id<MTLTexture>`.
        let retained = unsafe { Retained::retain(texture.cast::<Texture>().cast_mut()) }?;
        let (_, color_space) = imported_bgra_color_space(retained.pixelFormat())?;
        if !metal.matches_texture(&retained, pixels)
            || !retained.usage().contains(MTLTextureUsage::ShaderRead)
            || retained.isFramebufferOnly()
        {
            return None;
        }
        let raw_ptr = Retained::as_ptr(&retained).cast_mut().cast::<c_void>();
        // SAFETY: `retained` is alive and will be kept alive by `MetalTextureLease`.
        let tex_info = unsafe { mtl::TextureInfo::new(raw_ptr) };
        // SAFETY: dimensions, format, and device membership were validated above.
        let backend_tex = unsafe {
            ganesh::mtl::backend_textures::make_mtl(
                (width, height),
                Mipmapped::No,
                &tex_info,
                "impasto metal external",
            )
        };
        let skia_image = ganesh::images::borrow_texture_from(
            &mut metal.direct_context,
            &backend_tex,
            SurfaceOrigin::TopLeft,
            ColorType::BGRA8888,
            AlphaType::Premul,
            Some(color_space),
        )?;
        let bytes = u64::from(pixels.width) * u64::from(pixels.height) * 4;
        let lease: Arc<dyn Any + Send + Sync> = Arc::new(MetalTextureLease {
            _textures: vec![retained],
            release: Some(Box::new(release)),
        });
        Some(GpuImage::from_external(
            device.generation,
            skia_image,
            pixels.width,
            pixels.height,
            bytes,
            lease,
        ))
    }

    /// Imports immutable Core Video luma and chroma planes.
    pub fn import_metal_planes(
        &self,
        luma: &impasto::MetalTexture,
        chroma: &impasto::MetalNv12Chroma,
        size: [u32; 2],
    ) -> Option<GpuImage> {
        let device = self.device.as_ref()?;
        let mut gpu_ref = device.gpu.borrow_mut();
        let Some(crate::GpuBackend::Metal(metal)) = gpu_ref.as_mut() else {
            return None;
        };
        if metal.is_lost() {
            return None;
        }
        let pixels = PixelSize::new(size[0], size[1]);
        metal.check_size(pixels).ok()?;
        let width = i32::try_from(pixels.width).ok()?;
        let height = i32::try_from(pixels.height).ok()?;

        #[expect(
            unsafe_code,
            reason = "impasto::MetalTexture holds a valid live Metal texture pointer"
        )]
        // SAFETY: `MetalTexture` owns a retain on the native texture.
        let y_tex = unsafe { Retained::retain(luma.as_ptr().cast::<Texture>().cast_mut()) }?;
        #[expect(
            unsafe_code,
            reason = "impasto::MetalTexture holds a valid live Metal texture pointer"
        )]
        // SAFETY: `MetalTexture` owns a retain on the native texture.
        let uv_tex =
            unsafe { Retained::retain(chroma.texture.as_ptr().cast::<Texture>().cast_mut()) }?;

        let y_bt = import_plane_texture(metal, &y_tex, pixels, MTLPixelFormat::R8Unorm)?;
        let uv_size = PixelSize::new(pixels.width.div_ceil(2), pixels.height.div_ceil(2));
        let uv_bt = import_plane_texture(metal, &uv_tex, uv_size, MTLPixelFormat::RG8Unorm)?;

        let yuva_info = YUVAInfo::new(
            (width, height),
            PlaneConfig::Y_UV,
            Subsampling::S420,
            yuva_color_space(chroma.matrix, chroma.full_range),
            None,
            None,
        )?;
        let yuva_textures =
            gpu::YUVABackendTextures::new(&yuva_info, &[y_bt, uv_bt], SurfaceOrigin::TopLeft)?;
        let skia_image = ganesh::images::texture_from_yuva_textures(
            &mut metal.direct_context,
            &yuva_textures,
            Some(ColorSpace::new_srgb()),
        )?;

        let y_lease = luma.clone();
        let uv_lease = chroma.texture.clone();
        let bytes = u64::from(pixels.width) * u64::from(pixels.height) * 3 / 2;
        let lease: Arc<dyn Any + Send + Sync> = Arc::new(MetalTextureLease {
            _textures: vec![y_tex, uv_tex],
            release: Some(Box::new(move || {
                drop(y_lease);
                drop(uv_lease);
            })),
        });
        Some(GpuImage::from_external(
            device.generation,
            skia_image,
            pixels.width,
            pixels.height,
            bytes,
            lease,
        ))
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use objc2_metal::{MTLOrigin, MTLRegion, MTLSize, MTLTextureDescriptor};
    use skia_safe::{Color4f, Paint, Rect};

    use super::*;
    use crate::FontLibrary;

    #[expect(
        clippy::expect_used,
        reason = "test helper allocates small Metal texture"
    )]
    fn make_metal_texture(
        device: &ProtocolObject<dyn MTLDevice>,
        format: MTLPixelFormat,
        width: usize,
        height: usize,
        usage: MTLTextureUsage,
    ) -> Retained<Texture> {
        #[expect(
            unsafe_code,
            reason = "MTLTextureDescriptor constructor validates positive descriptor fields in test"
        )]
        // SAFETY: positive width, height, and valid MTLPixelFormat in test helper.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, width, height, false,
            )
        };
        desc.setUsage(usage);
        device
            .newTextureWithDescriptor(&desc)
            .expect("create Metal test texture")
    }

    #[test]
    fn metal_ganesh_offscreen_and_external_import_roundtrip() {
        let mut raster = Rasterizer::headless(
            crate::RasterOptions {
                backend: Some(RasterBackend::Metal),
                ..Default::default()
            },
            FontLibrary::default(),
        )
        .expect("create headless rasterizer");

        let metal = MetalContext::new().expect("create MetalContext on macOS");
        let generation = raster.ensure_device();
        {
            let device = raster.device.as_ref().expect("device state initialized");
            *device.gpu.borrow_mut() = Some(crate::GpuBackend::Metal(metal));
        }

        let target_tex = {
            let device = raster.device.as_ref().unwrap();
            let gpu = device.gpu.borrow();
            let Some(crate::GpuBackend::Metal(m)) = gpu.as_ref() else {
                unreachable!();
            };
            let usage = MTLTextureUsage::RenderTarget.union(MTLTextureUsage::ShaderRead);
            let bgra_src = make_metal_texture(&m.device, MTLPixelFormat::BGRA8Unorm, 4, 4, usage);
            // Solid green BGRA8Unorm = [0, 255, 0, 255].
            let src_pixels = [0u8, 255, 0, 255].repeat(16);
            #[expect(unsafe_code, reason = "upload test pixels to Metal texture")]
            // SAFETY: `src_pixels` contains 4x4x4 bytes matching region and bytesPerRow=16.
            unsafe {
                bgra_src.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                    MTLRegion {
                        origin: MTLOrigin { x: 0, y: 0, z: 0 },
                        size: MTLSize {
                            width: 4,
                            height: 4,
                            depth: 1,
                        },
                    },
                    0,
                    NonNull::new(src_pixels.as_ptr().cast_mut().cast()).unwrap(),
                    16,
                );
            }
            (
                make_metal_texture(&m.device, MTLPixelFormat::BGRA8Unorm, 8, 8, usage),
                bgra_src,
                make_metal_texture(
                    &m.device,
                    MTLPixelFormat::R8Unorm,
                    4,
                    4,
                    MTLTextureUsage::ShaderRead,
                ),
                make_metal_texture(
                    &m.device,
                    MTLPixelFormat::RG8Unorm,
                    2,
                    2,
                    MTLTextureUsage::ShaderRead,
                ),
            )
        };
        let (out_tex, src_tex, y_tex, uv_tex) = target_tex;

        let y_bytes = [76u8; 16];
        let uv_bytes = [84u8, 255, 84, 255, 84, 255, 84, 255];
        #[expect(unsafe_code, reason = "upload test NV12 luma and chroma bytes")]
        // SAFETY: `y_bytes` (16 bytes) and `uv_bytes` (8 bytes) match region dimensions and row strides.
        unsafe {
            y_tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: 4,
                        height: 4,
                        depth: 1,
                    },
                },
                0,
                NonNull::new(y_bytes.as_ptr().cast_mut().cast()).unwrap(),
                4,
            );
            uv_tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: 2,
                        height: 2,
                        depth: 1,
                    },
                },
                0,
                NonNull::new(uv_bytes.as_ptr().cast_mut().cast()).unwrap(),
                4,
            );
        }

        let released = Arc::new(AtomicBool::new(false));
        let released_flag = Arc::clone(&released);
        #[expect(unsafe_code, reason = "borrow test MTLTexture into Rasterizer")]
        // SAFETY: `src_tex` stays retained in test until after `discard_device`.
        let external = unsafe {
            raster.import_metal_texture(Retained::as_ptr(&src_tex).cast(), [4, 4], move || {
                released_flag.store(true, Ordering::Release);
            })
        }
        .expect("import BGRA Metal texture");
        assert_eq!(external.device, generation);
        assert_eq!(external.upload.external_direct_import, 1);

        #[expect(
            unsafe_code,
            reason = "construct impasto::MetalTexture from retained plane"
        )]
        // SAFETY: `y_tex` stays retained in test for the handle lifetime.
        let y_handle = unsafe {
            impasto::MetalTexture::from_raw(
                NonNull::new(Retained::as_ptr(&y_tex).cast_mut().cast()).unwrap(),
                || {},
            )
        };
        #[expect(
            unsafe_code,
            reason = "construct impasto::MetalTexture from retained plane"
        )]
        // SAFETY: `uv_tex` stays retained in test for the handle lifetime.
        let uv_handle = unsafe {
            impasto::MetalTexture::from_raw(
                NonNull::new(Retained::as_ptr(&uv_tex).cast_mut().cast()).unwrap(),
                || {},
            )
        };
        let nv12 = raster
            .import_metal_planes(
                &y_handle,
                &impasto::MetalNv12Chroma {
                    texture: uv_handle,
                    matrix: impasto::YuvMatrix::Bt601,
                    full_range: false,
                },
                [4, 4],
            )
            .expect("import NV12 Metal planes");
        assert_eq!(nv12.upload.external_direct_import, 1);

        {
            let device = raster.device.as_ref().unwrap();
            let mut gpu = device.gpu.borrow_mut();
            let Some(crate::GpuBackend::Metal(m)) = gpu.as_mut() else {
                unreachable!();
            };
            let mut surface = m
                .wrap_render_target(&out_tex, PixelSize::new(8, 8), ColorType::BGRA8888)
                .expect("wrap output Metal surface");
            let canvas = surface.canvas();
            canvas.clear(Color4f::new(0.0, 0.0, 1.0, 1.0));
            canvas.draw_image(external.image(), (0.0, 0.0), None);
            canvas.draw_image(nv12.image(), (4.0, 4.0), None);
            canvas.draw_rect(
                Rect::from_xywh(4.0, 0.0, 4.0, 4.0),
                &Paint::new(Color4f::new(1.0, 0.0, 0.0, 1.0), None),
            );
            m.direct_context
                .flush_submit_and_sync_cpu()
                .expect("flush and sync Metal surface");
        }

        let mut readback = [0u8; 8 * 8 * 4];
        #[expect(unsafe_code, reason = "read rendered Metal pixels back to CPU")]
        // SAFETY: `readback` holds 8x8x4 bytes matching the 8x8 BGRA8Unorm texture region.
        unsafe {
            out_tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new(readback.as_mut_ptr().cast()).unwrap(),
                8 * 4,
                MTLRegion {
                    origin: MTLOrigin { x: 0, y: 0, z: 0 },
                    size: MTLSize {
                        width: 8,
                        height: 8,
                        depth: 1,
                    },
                },
                0,
            );
        }
        let px = |x: usize, y: usize| {
            let off = (y * 8 + x) * 4;
            // BGRA8Unorm -> RGB order.
            [
                readback[off + 2],
                readback[off + 1],
                readback[off],
                readback[off + 3],
            ]
        };
        // Top-left (1,1): imported green BGRA texture.
        assert_eq!(px(1, 1), [0, 255, 0, 255]);
        // Top-right (6,1): red rect.
        assert_eq!(px(6, 1), [255, 0, 0, 255]);
        // Bottom-left (1,6): blue clear.
        assert_eq!(px(1, 6), [0, 0, 255, 255]);
        // Bottom-right (6,6): NV12 reddish-orange BT.601 chroma check (R >> G, R >> B).
        let yuv_px = px(6, 6);
        assert!(
            yuv_px[0] > 200 && yuv_px[1] < 80 && yuv_px[2] < 80,
            "{yuv_px:?}"
        );

        assert!(!released.load(Ordering::Acquire));
        drop(external);
        drop(nv12);
        raster.discard_device();
        assert!(released.load(Ordering::Acquire));
    }
}

//! Window attachment, device recovery and RGBA capture for Skia surfaces.

use std::time::{Duration, Instant};

use skia_safe::{AlphaType, Color, ColorSpace, ColorType, ImageInfo, Surface, image, surfaces};

pub use embedder::types::raster::RawSurfaceHandle;

#[cfg(any(target_os = "android", target_env = "ohos"))]
use crate::raster::SkiaArchitecture;
use crate::raster::present::{BackingPresentMode, PresentOutcome, RetainedBackingState};
use crate::raster::{PixelSize, RasterBackend, Rasterizer, Status};

#[cfg(any(
    target_os = "ios",
    target_os = "macos",
    target_os = "android",
    target_env = "ohos"
))]
pub(crate) enum SurfaceBackend {
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    Metal(crate::raster::metal::MetalWindowSurface),
    #[cfg(any(target_os = "android", target_env = "ohos"))]
    Vulkan(Box<crate::raster::vulkan::VulkanWindowSurface>),
    #[cfg(any(target_os = "android", target_env = "ohos"))]
    Gles(crate::raster::egl::EglWindowSurface),
}

/// A window surface owned by the raster queue.
pub struct RenderSurface {
    handle: RawSurfaceHandle,
    pub(crate) pixels: PixelSize,
    device: u64,
    #[cfg(any(
        target_os = "ios",
        target_os = "macos",
        target_os = "android",
        target_env = "ohos"
    ))]
    pub(crate) backend: Option<SurfaceBackend>,
}

impl RenderSurface {
    pub(crate) fn device_id(&self) -> u64 {
        self.device
    }
}

impl std::fmt::Debug for RenderSurface {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RenderSurface")
            .field("pixels", &self.pixels)
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

/// Persistent offscreen RGBA8 sRGB target for headless frame rendering and benchmarks.
pub struct HeadlessTarget {
    surface: Surface,
    pixels: PixelSize,
    generation: u64,
    backing: RetainedBackingState,
}

impl HeadlessTarget {
    fn new(pixels: PixelSize, generation: u64) -> Result<Self, Status> {
        let info = rgba_srgb_premul_info(pixels)?;
        let surface = surfaces::raster(&info, None, None).ok_or(Status::OutOfMemory)?;
        Ok(Self {
            surface,
            pixels,
            generation,
            backing: RetainedBackingState::default(),
        })
    }
}

fn rgba_srgb_premul_info(pixels: PixelSize) -> Result<ImageInfo, Status> {
    if !pixels.is_usable() {
        return Err(Status::NotReady);
    }
    let width = i32::try_from(pixels.width).map_err(|_| Status::BadScene)?;
    let height = i32::try_from(pixels.height).map_err(|_| Status::BadScene)?;
    Ok(ImageInfo::new(
        (width, height),
        ColorType::RGBA8888,
        AlphaType::Premul,
        Some(ColorSpace::new_srgb()),
    ))
}

fn rgba_srgb_unpremul_info(pixels: PixelSize) -> Result<ImageInfo, Status> {
    if !pixels.is_usable() {
        return Err(Status::NotReady);
    }
    let width = i32::try_from(pixels.width).map_err(|_| Status::BadScene)?;
    let height = i32::try_from(pixels.height).map_err(|_| Status::BadScene)?;
    Ok(ImageInfo::new(
        (width, height),
        ColorType::RGBA8888,
        AlphaType::Unpremul,
        Some(ColorSpace::new_srgb()),
    ))
}

fn read_surface_rgba(surface: &mut Surface, pixels: PixelSize) -> Result<Vec<u8>, Status> {
    let info = rgba_srgb_unpremul_info(pixels)?;
    let row_bytes = usize::try_from(pixels.width)
        .ok()
        .and_then(|width| width.checked_mul(4))
        .ok_or(Status::BadScene)?;
    let total = row_bytes
        .checked_mul(usize::try_from(pixels.height).map_err(|_| Status::BadScene)?)
        .ok_or(Status::BadScene)?;
    let mut output = vec![0u8; total];
    let ok = surface.image_snapshot().read_pixels(
        &info,
        &mut output,
        row_bytes,
        (0, 0),
        image::CachingHint::Disallow,
    );
    if ok {
        Ok(output)
    } else {
        Err(Status::PresentFailed)
    }
}

impl Rasterizer {
    /// Eagerly initializes the surface-independent GPU device and Skia `DirectContext`
    /// on the owning raster thread so driver setup overlaps with JS/session boot.
    ///
    /// Keeps [`Rasterizer::create`] lazy for headless tests and callers that do not want
    /// GPU allocation until a surface attaches.
    pub fn init_gpu(&mut self) -> Result<(), Status> {
        let _ = self.ensure_device();
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        {
            let cache_dir = self.pipeline_cache_dir.as_deref();
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            if gpu_ref.is_none() {
                let metal =
                    crate::raster::metal::MetalContext::new(cache_dir, self.options.architecture)?;
                *gpu_ref = Some(crate::raster::GpuBackend::Metal(metal));
            }
            Ok(())
        }
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        {
            let cache_dir = self.pipeline_cache_dir.as_deref();
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();
            if gpu_ref.is_some() {
                return Ok(());
            }
            let single = self.options.backend.map(|b| [b]);
            let candidates: &[RasterBackend] = match single.as_ref() {
                Some(list) => list.as_slice(),
                None => RasterBackend::candidates(),
            };
            let mut last_error = Status::NoDevice(RasterBackend::Vulkan);
            for &candidate in candidates {
                match candidate {
                    RasterBackend::Vulkan => {
                        match crate::raster::vulkan::VulkanContext::new(
                            cache_dir,
                            self.options.architecture,
                        ) {
                            Ok(vk_ctx) => {
                                *gpu_ref = Some(crate::raster::GpuBackend::Vulkan(vk_ctx));
                                return Ok(());
                            }
                            Err(err) => {
                                tracing::info!(
                                    target: "impasto::gpu",
                                    %err,
                                    "eager Vulkan init unavailable, checking fallback"
                                );
                                last_error = err;
                            }
                        }
                    }
                    RasterBackend::Gles => {
                        if self.options.architecture == SkiaArchitecture::Graphite {
                            last_error = Status::NoDevice(RasterBackend::Gles);
                            continue;
                        }
                        match crate::raster::egl::EglContext::new(cache_dir) {
                            Ok(egl_ctx) => {
                                *gpu_ref = Some(crate::raster::GpuBackend::Gles(egl_ctx));
                                return Ok(());
                            }
                            Err(err) => {
                                tracing::info!(
                                    target: "impasto::gpu",
                                    %err,
                                    "eager EGL init unavailable; will retry on surface attach"
                                );
                                last_error = err;
                            }
                        }
                    }
                    RasterBackend::Metal | RasterBackend::Dx12 => {}
                }
            }
            Err(last_error)
        }
        #[cfg(not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos"
        )))]
        {
            Ok(())
        }
    }

    /// Opens a surface and selects its device on the first attachment.
    ///
    /// # Safety
    ///
    /// The target must be valid for its platform and retained until the returned
    /// surface is dropped. Configure and present it only on the owning raster queue.
    #[expect(unsafe_code, reason = "the host provides a leased native window")]
    pub unsafe fn create_surface(
        &mut self,
        handle: RawSurfaceHandle,
        pixels: PixelSize,
    ) -> Result<RenderSurface, Status> {
        if !pixels.is_usable() {
            return Err(Status::NotReady);
        }
        let generation = self.ensure_device();
        #[cfg(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos"
        ))]
        {
            let backend = self.open_surface_backend(handle, pixels)?;
            let device = self
                .device
                .as_ref()
                .map_or(generation, |state| state.generation);
            Ok(RenderSurface {
                handle,
                pixels,
                device,
                backend: Some(backend),
            })
        }
        #[cfg(not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos"
        )))]
        {
            let _ = (handle, pixels, generation);
            Err(Status::NoDevice(RasterBackend::Gles))
        }
    }

    #[cfg(any(target_os = "ios", target_os = "macos"))]
    fn open_surface_backend(
        &mut self,
        handle: RawSurfaceHandle,
        pixels: PixelSize,
    ) -> Result<SurfaceBackend, Status> {
        let RawSurfaceHandle::CoreAnimationLayer(layer) = handle else {
            return Err(Status::SurfaceLost);
        };
        let cache_dir = self.pipeline_cache_dir.as_deref();
        let device = self.device.as_ref().ok_or(Status::NotReady)?;
        let mut gpu_ref = device.gpu.borrow_mut();
        if gpu_ref.is_none() {
            let metal =
                crate::raster::metal::MetalContext::new(cache_dir, self.options.architecture)?;
            *gpu_ref = Some(crate::raster::GpuBackend::Metal(metal));
        }
        let Some(crate::raster::GpuBackend::Metal(metal)) = gpu_ref.as_ref() else {
            return Err(Status::NoDevice(RasterBackend::Metal));
        };
        #[expect(
            unsafe_code,
            reason = "host guarantees CoreAnimationLayer pointer stays valid through surface drop"
        )]
        // SAFETY: caller guarantees `layer` points to a retained live `CAMetalLayer`.
        let surface =
            unsafe { crate::raster::metal::MetalWindowSurface::new(metal, layer, pixels)? };
        Ok(SurfaceBackend::Metal(surface))
    }

    #[cfg(any(target_os = "android", target_env = "ohos"))]
    fn open_surface_backend(
        &mut self,
        handle: RawSurfaceHandle,
        pixels: PixelSize,
    ) -> Result<SurfaceBackend, Status> {
        let retry_fallback = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let mut gpu_ref = device.gpu.borrow_mut();

            if let Some(existing) = gpu_ref.as_mut() {
                match existing {
                    crate::raster::GpuBackend::Vulkan(vk_ctx) => {
                        #[expect(
                            unsafe_code,
                            reason = "host retains native window handle through surface drop"
                        )]
                        // SAFETY: `handle` holds a valid live native window retained by the caller.
                        match unsafe {
                            crate::raster::vulkan::VulkanWindowSurface::new(vk_ctx, handle, pixels)
                        } {
                            Ok(surface) => return Ok(SurfaceBackend::Vulkan(Box::new(surface))),
                            Err(err)
                                if !vk_ctx.surface_verified && self.options.backend.is_none() =>
                            {
                                tracing::warn!(
                                    target: "impasto::gpu",
                                    %err,
                                    "eager Vulkan context failed first surface attach; discarding device for fallback"
                                );
                                true
                            }
                            Err(err) => return Err(err),
                        }
                    }
                    crate::raster::GpuBackend::Gles(egl_ctx) => {
                        #[expect(
                            unsafe_code,
                            reason = "host retains native window handle through surface drop"
                        )]
                        // SAFETY: `handle` holds a valid live native window retained by the caller.
                        let surface =
                            unsafe { crate::raster::egl::EglWindowSurface::new(egl_ctx, handle)? };
                        return Ok(SurfaceBackend::Gles(surface));
                    }
                }
            } else {
                false
            }
        };
        if retry_fallback {
            // Bump device generation and wipe all GPU caches cleanly before falling back.
            self.discard_device();
            let _ = self.ensure_device();
        }
        let cache_dir = self.pipeline_cache_dir.as_deref();
        let device = self.device.as_ref().ok_or(Status::NotReady)?;
        let mut gpu_ref = device.gpu.borrow_mut();

        let single = self.options.backend.map(|b| [b]);
        let candidates: &[RasterBackend] = match single.as_ref() {
            Some(list) => list.as_slice(),
            None => RasterBackend::candidates(),
        };
        let mut last_error = Status::NoDevice(RasterBackend::Vulkan);
        for &candidate in candidates {
            match candidate {
                RasterBackend::Vulkan => {
                    #[expect(
                        unsafe_code,
                        reason = "host guarantees native window pointer stays valid through surface drop"
                    )]
                    // SAFETY: `handle` holds a retained live native window.
                    match unsafe {
                        crate::raster::vulkan::VulkanWindowSurface::open_with_context(
                            handle,
                            pixels,
                            cache_dir,
                            self.options.architecture,
                        )
                    } {
                        Ok((vk_ctx, surface)) => {
                            *gpu_ref = Some(crate::raster::GpuBackend::Vulkan(vk_ctx));
                            return Ok(SurfaceBackend::Vulkan(Box::new(surface)));
                        }
                        Err(err) => {
                            tracing::info!(
                                target: "impasto::gpu",
                                %err,
                                "Vulkan 1.1+ unavailable, checking fallback"
                            );
                            last_error = err;
                        }
                    }
                }
                RasterBackend::Gles => {
                    if self.options.architecture == SkiaArchitecture::Graphite {
                        last_error = Status::NoDevice(RasterBackend::Gles);
                        continue;
                    }
                    #[expect(
                        unsafe_code,
                        reason = "host guarantees native window pointer stays valid through surface drop"
                    )]
                    // SAFETY: `handle` holds a retained live native window.
                    match unsafe {
                        crate::raster::egl::EglWindowSurface::open_with_context(
                            handle, pixels, cache_dir,
                        )
                    } {
                        Ok((egl_ctx, surface)) => {
                            *gpu_ref = Some(crate::raster::GpuBackend::Gles(egl_ctx));
                            return Ok(SurfaceBackend::Gles(surface));
                        }
                        Err(err) => {
                            tracing::warn!(
                                target: "impasto::gpu",
                                %err,
                                "EGL/GLES initialization failed"
                            );
                            last_error = err;
                        }
                    }
                }
                RasterBackend::Metal | RasterBackend::Dx12 => {
                    last_error = Status::NoDevice(candidate);
                }
            }
        }
        Err(last_error)
    }

    /// Replaces a lost device and opens the most recent native target again.
    pub fn recover_surface(
        &mut self,
        surface: &mut RenderSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        #[cfg(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos"
        ))]
        drop(surface.backend.take());
        self.discard_device();
        #[expect(
            unsafe_code,
            reason = "the previous surface contract holds through replacement"
        )]
        // SAFETY: the owner keeps the native target present until after this surface is dropped.
        let replacement = unsafe { self.create_surface(surface.handle, pixels) }?;
        *surface = replacement;
        Ok(())
    }

    #[cfg(any(target_os = "ios", target_os = "macos"))]
    pub fn prepare_metal_surface(
        &self,
        surface: &mut RenderSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let device = self.device.as_ref().ok_or(Status::NotReady)?;
        if surface.device != device.generation {
            return Err(Status::DeviceLost);
        }
        let gpu_ref = device.gpu.borrow();
        let Some(crate::raster::GpuBackend::Metal(metal)) = gpu_ref.as_ref() else {
            return Err(Status::NotReady);
        };
        let Some(SurfaceBackend::Metal(metal_surface)) = &mut surface.backend else {
            return Err(Status::SurfaceLost);
        };
        metal_surface.configure(metal, pixels, !metal.is_graphite())?;
        surface.pixels = pixels;
        Ok(())
    }

    /// Encodes and presents the installed frame on the active GPU window surface.
    pub fn present(
        &mut self,
        surface: &mut RenderSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        if !pixels.is_usable() {
            return Err(Status::AcquireMiss);
        }
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        {
            self.present_metal(surface, pixels)
        }
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        {
            match surface.backend {
                Some(SurfaceBackend::Vulkan(_)) => self.present_vulkan(surface, pixels),
                Some(SurfaceBackend::Gles(_)) => self.present_egl(surface, pixels),
                None => Err(Status::SurfaceLost),
            }
        }
        #[cfg(not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos"
        )))]
        {
            let _ = (surface, pixels);
            Err(Status::NotReady)
        }
    }

    /// Renders the installed scene to tightly packed straight-alpha sRGB RGBA.
    pub fn render_rgba(&mut self, pixels: PixelSize) -> Result<Vec<u8>, Status> {
        let mut target = None;
        self.render_offscreen(&mut target, pixels, false)?;
        let Some(target) = target.as_ref() else {
            return Err(Status::NotReady);
        };
        self.read_offscreen_rgba(target)
    }

    /// Renders the installed scene into a persistent offscreen RGBA8 sRGB target.
    pub fn render_offscreen(
        &mut self,
        slot: &mut Option<HeadlessTarget>,
        pixels: PixelSize,
        _late_acquire: bool,
    ) -> Result<(), Status> {
        let generation = self
            .device
            .as_ref()
            .map(|device| device.generation)
            .ok_or(Status::NotReady)?;
        if !pixels.is_usable() {
            return Err(Status::NotReady);
        }
        let recreate = slot
            .as_ref()
            .is_none_or(|target| target.pixels != pixels || target.generation != generation);
        if recreate {
            *slot = Some(HeadlessTarget::new(pixels, generation)?);
        }
        let target = slot.as_mut().ok_or(Status::NotReady)?;
        self.prepare_frame_textures(pixels);

        if let Some(plan) = self.resolve_retained_damage(target.backing, recreate, pixels) {
            let (out, encode_elapsed) = self.encode_retained_surface(
                &mut target.surface,
                pixels,
                plan,
                BackingPresentMode::Retained,
            );
            self.mark_backing_valid(&mut target.backing);
            self.record_present_outcome(PresentOutcome {
                damage: Some(plan.damage),
                render: out.stats,
                encode: encode_elapsed,
                flush: Duration::ZERO,
                queue_submit: Duration::ZERO,
                submit_done: None,
                surface_present: Duration::ZERO,
                effect_failures: out.effect_failures,
            });
        } else {
            let started = Instant::now();
            if let Some(snapshot) = self.active_snapshot.as_ref() {
                snapshot.draw_onto(
                    target.surface.canvas(),
                    skia_safe::Rect::from_wh(pixels.width as f32, pixels.height as f32),
                );
            } else {
                target.surface.canvas().clear(Color::TRANSPARENT);
            }
            self.stats.render = crate::raster::RenderStats::default();
            self.stats.encode = started.elapsed();
        }
        Ok(())
    }

    /// Reads tightly packed straight-alpha sRGB RGBA pixels from a persistent offscreen target.
    pub fn read_offscreen_rgba(&self, target: &HeadlessTarget) -> Result<Vec<u8>, Status> {
        let device = self.device.as_ref().ok_or(Status::NotReady)?;
        if device.generation != target.generation {
            return Err(Status::DeviceLost);
        }
        let mut surface = target.surface.clone();
        read_surface_rgba(&mut surface, target.pixels)
    }
}

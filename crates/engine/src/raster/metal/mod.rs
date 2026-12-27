//! Ganesh Metal backend and Apple Core Animation / Core Video texture interop.

mod import;
mod present;
mod slices;
mod timing;

#[cfg(all(test, target_os = "macos"))]
mod tests;

use std::ffi::c_void;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CGSize;
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue,
    MTLCreateSystemDefaultDevice, MTLDevice, MTLOrigin, MTLPixelFormat, MTLResource, MTLSize,
    MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use skia_safe::gpu::{self, DirectContext, SurfaceOrigin, ganesh, mtl};
use skia_safe::{ColorSpace, ColorType, Surface};

use crate::raster::pipeline_cache::{PersistentCacheHandle, PipelineCacheStats};
use crate::raster::present::{DrawableDamageHistory, RetainedBackingState};
use crate::raster::{PixelSize, RasterBackend, Status};

pub use slices::MetalSliceBatch;

use timing::{CommandBufferTracker, observed_queue::ObservedCommandQueue};

type Texture = ProtocolObject<dyn MTLTexture>;
type Drawable = ProtocolObject<dyn CAMetalDrawable>;
type CommandBuffer = ProtocolObject<dyn MTLCommandBuffer>;

/// Shared Skia Ganesh Metal context for macOS and iOS.
pub(crate) struct MetalContext {
    // Drop `direct_context` before `_pipeline_cache`, `_observed_queue`, `queue`, and `device` so
    // Skia tears down while both Metal handles and the C++ PersistentCache bridge are still alive.
    pub(crate) direct_context: DirectContext,
    _pipeline_cache: Option<PersistentCacheHandle>,
    _observed_queue: Retained<ObservedCommandQueue>,
    command_tracker: Arc<CommandBufferTracker>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    max_texture_size: u32,
}

impl MetalContext {
    pub(crate) fn new(cache_dir: Option<&Path>) -> Result<Self, Status> {
        objc2::rc::autoreleasepool(|_| {
            let device =
                MTLCreateSystemDefaultDevice().ok_or(Status::NoDevice(RasterBackend::Metal))?;
            let queue = device
                .newCommandQueue()
                .ok_or(Status::NoDevice(RasterBackend::Metal))?;
            let command_tracker = Arc::new(CommandBufferTracker::default());
            let observed_queue =
                ObservedCommandQueue::new(Retained::clone(&queue), Arc::clone(&command_tracker));
            #[expect(
                unsafe_code,
                reason = "Skia retains the non-null MTLDevice and observed MTLCommandQueue pointers"
            )]
            // SAFETY: `device` and `observed_queue` are live retained Objective-C objects that
            // outlive `backend`.
            let backend = unsafe {
                mtl::BackendContext::new(
                    Retained::as_ptr(&device).cast_mut().cast(),
                    Retained::as_ptr(&observed_queue).cast_mut().cast(),
                )
            };
            let pipeline_cache = cache_dir.and_then(|dir| {
                let fp = format!(
                    "{}:{}:{:?}:{}",
                    std::env::consts::OS,
                    std::env::consts::ARCH,
                    device.name(),
                    device.registryID(),
                );
                PersistentCacheHandle::open(dir, "mtl", &fp)
            });
            let mut options = gpu::ContextOptions::new();
            crate::raster::configure_context_options(&mut options);
            if let Some(cache) = pipeline_cache.as_ref() {
                cache.attach_to(&mut options);
            }
            let mut direct_context =
                ganesh::mtl::direct_contexts::make_metal(&backend, Some(&options))
                    .ok_or(Status::NoDevice(RasterBackend::Metal))?;
            crate::raster::configure_direct_context(&mut direct_context);
            let max_texture_size =
                u32::try_from(direct_context.max_texture_size().max(1)).unwrap_or(1);
            Ok(Self {
                direct_context,
                _pipeline_cache: pipeline_cache,
                _observed_queue: observed_queue,
                command_tracker,
                queue,
                device,
                max_texture_size,
            })
        })
    }

    pub(crate) fn persist_pipeline_cache(&mut self) {}

    pub(crate) fn pipeline_cache_stats(&self) -> Option<PipelineCacheStats> {
        self._pipeline_cache
            .as_ref()
            .map(PersistentCacheHandle::stats)
    }

    pub(crate) fn flush_pipeline_cache_writes(&self) {
        if let Some(cache) = self._pipeline_cache.as_ref() {
            cache.flush_writes();
        }
    }

    pub(crate) fn sync_idle(&mut self) {
        let _ = self.direct_context.flush_submit_and_sync_cpu();
    }

    pub(crate) fn try_sync_idle(&mut self) -> bool {
        if self.is_lost() {
            return false;
        }
        self.direct_context.flush_submit_and_sync_cpu().is_ok()
    }

    pub(crate) fn is_lost(&mut self) -> bool {
        self.direct_context.abandoned()
    }

    fn check_size(&self, size: PixelSize) -> Result<(), Status> {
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

    fn create_backing_texture(&self, pixels: PixelSize) -> Result<Retained<Texture>, Status> {
        self.check_size(pixels)?;
        let width = usize::try_from(pixels.width).map_err(|_| Status::BadScene)?;
        let height = usize::try_from(pixels.height).map_err(|_| Status::BadScene)?;
        #[expect(
            unsafe_code,
            reason = "allocating a validated 2D BGRA8Unorm Metal backing texture descriptor"
        )]
        // SAFETY: `width` and `height` were checked against `1..=max_texture_size`.
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                MTLPixelFormat::BGRA8Unorm,
                width,
                height,
                false,
            )
        };
        desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        desc.setStorageMode(MTLStorageMode::Private);
        self.device
            .newTextureWithDescriptor(&desc)
            .ok_or(Status::OutOfMemory)
    }

    fn encode_region_blit(
        &self,
        src: &Texture,
        dst: &Texture,
        pixels: PixelSize,
        region: Option<[u32; 4]>,
    ) -> Result<Retained<CommandBuffer>, Status> {
        let (origin, size) = match region {
            Some([x, y, w, h])
                if w > 0
                    && h > 0
                    && x < pixels.width
                    && y < pixels.height
                    && x.saturating_add(w) <= pixels.width
                    && y.saturating_add(h) <= pixels.height =>
            {
                (
                    MTLOrigin {
                        x: x as usize,
                        y: y as usize,
                        z: 0,
                    },
                    MTLSize {
                        width: w as usize,
                        height: h as usize,
                        depth: 1,
                    },
                )
            }
            _ => (
                MTLOrigin { x: 0, y: 0, z: 0 },
                MTLSize {
                    width: pixels.width as usize,
                    height: pixels.height as usize,
                    depth: 1,
                },
            ),
        };
        let command_buffer = self.queue.commandBuffer().ok_or(Status::PresentFailed)?;
        let blit = command_buffer
            .blitCommandEncoder()
            .ok_or(Status::PresentFailed)?;
        #[expect(
            unsafe_code,
            reason = "copying matched-size BGRA8 backing texture region into destination texture"
        )]
        // SAFETY: `src` and `dst` are live 2D BGRA8Unorm textures of exact dimensions `pixels`
        // belonging to `self.device`, and `(origin, size)` is bounds-checked within `pixels`.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                src, 0, 0, origin, size, dst, 0, 0, origin,
            );
        }
        blit.endEncoding();
        Ok(command_buffer)
    }

    fn encode_full_blit(
        &self,
        src: &Texture,
        dst: &Texture,
        pixels: PixelSize,
    ) -> Result<Retained<CommandBuffer>, Status> {
        self.encode_region_blit(src, dst, pixels, None)
    }
}

/// Persistent private GPU backing texture enabling clipped partial redraws on Metal.
struct MetalBackingSurface {
    texture: Retained<Texture>,
    pixels: PixelSize,
    device_generation: u64,
    state: RetainedBackingState,
    /// True whenever the backing contains rendered content not yet blitted and presented.
    needs_present: bool,
}

/// Core Animation `CAMetalLayer` window target bound to a [`MetalContext`].
pub(crate) struct MetalWindowSurface {
    layer: Retained<CAMetalLayer>,
    configured_size: PixelSize,
    backing: Option<MetalBackingSurface>,
    blit_history: DrawableDamageHistory<usize>,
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
        objc2::rc::autoreleasepool(|_| {
            metal.check_size(pixels)?;
            // SAFETY: the caller guarantees `raw_layer` points to a valid live `CAMetalLayer`.
            let layer = unsafe { Retained::retain(raw_layer.as_ptr().cast::<CAMetalLayer>()) }
                .ok_or(Status::SurfaceLost)?;
            let mut surface = Self {
                layer,
                configured_size: PixelSize::default(),
                backing: None,
                blit_history: DrawableDamageHistory::new(),
            };
            surface.configure(metal, pixels, true)?;
            Ok(surface)
        })
    }

    pub(crate) fn configure(
        &mut self,
        metal: &MetalContext,
        pixels: PixelSize,
        framebuffer_only: bool,
    ) -> Result<(), Status> {
        metal.check_size(pixels)?;
        let needs_device = self
            .layer
            .device()
            .is_none_or(|d| !std::ptr::eq(&*d, &*metal.device));
        if needs_device {
            self.layer.setDevice(Some(&metal.device));
            self.backing = None;
            self.blit_history.reset();
        }
        if self.layer.pixelFormat() != MTLPixelFormat::BGRA8Unorm {
            self.layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        }
        if self.layer.framebufferOnly() != framebuffer_only {
            self.layer.setFramebufferOnly(framebuffer_only);
        }
        self.layer.setAllowsNextDrawableTimeout(true);
        if self.configured_size != pixels {
            self.layer.setDrawableSize(CGSize::new(
                f64::from(pixels.width),
                f64::from(pixels.height),
            ));
            self.configured_size = pixels;
            self.backing = None;
            self.blit_history.reset();
        }
        Ok(())
    }

    fn ensure_backing(
        &mut self,
        metal: &MetalContext,
        pixels: PixelSize,
        device_generation: u64,
    ) -> Result<(&mut MetalBackingSurface, bool), Status> {
        let needs_alloc = self
            .backing
            .as_ref()
            .is_none_or(|b| b.pixels != pixels || b.device_generation != device_generation);
        if needs_alloc {
            let texture = metal.create_backing_texture(pixels)?;
            self.backing = Some(MetalBackingSurface {
                texture,
                pixels,
                device_generation,
                state: RetainedBackingState::default(),
                needs_present: true,
            });
            self.blit_history.reset();
        }
        let backing = self.backing.as_mut().ok_or(Status::OutOfMemory)?;
        Ok((backing, needs_alloc))
    }

    fn backing_mut(&mut self) -> Option<&mut MetalBackingSurface> {
        self.backing.as_mut()
    }
}

/// Persistent private Metal offscreen target mirroring [`MetalWindowSurface`]
/// backing + blit semantics for headless GPU benchmarks and tests.
pub struct MetalOffscreenTarget {
    backing: MetalBackingSurface,
    dst: Retained<Texture>,
}

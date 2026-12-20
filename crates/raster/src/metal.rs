//! Ganesh Metal backend and Apple Core Animation / Core Video texture interop.

use std::any::Any;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CGSize;
use objc2_metal::{
    MTLBlitCommandEncoder, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLDrawable, MTLOrigin,
    MTLPixelFormat, MTLResource, MTLSize, MTLStorageMode, MTLTexture, MTLTextureDescriptor,
    MTLTextureType, MTLTextureUsage,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use skia_safe::gpu::{self, DirectContext, Mipmapped, SurfaceOrigin, ganesh, mtl};
use skia_safe::yuva_info::{PlaneConfig, Subsampling};
use skia_safe::{
    AlphaType, ClipOp, Color, ColorSpace, ColorType, Surface, YUVAInfo, YUVColorSpace,
};

use crate::pipeline_cache::{PersistentCacheHandle, PipelineCacheStats};
use crate::playback::{self, PlaybackOutput};
use crate::profiler::{
    GpuFrameTiming, GpuPassKind, GpuPassTiming, GpuSample, GpuTimingStatus, GpuTimingUpdate,
};
use crate::runtime_effect::EffectFailure;
use crate::{
    DamageRect, FullRedrawReason, GpuImage, PixelSize, RasterBackend, Rasterizer, RenderStats,
    RenderSurface, Status,
};

type Texture = ProtocolObject<dyn MTLTexture>;
type Drawable = ProtocolObject<dyn CAMetalDrawable>;
type CommandBuffer = ProtocolObject<dyn MTLCommandBuffer>;

/// Records Metal command buffers created by Skia during a GPU-timed frame.
///
/// While inactive, retains at most [`MAX_PREALLOCATED_BUFFERS`] uncommitted
/// buffers so a timed frame captures any command buffer Skia Ganesh eagerly
/// pre-allocated before `begin_frame` (for example `GrMtlGpu`'s initial
/// `fCurrentCmdBuffer` on cold-start Frame 1).
const MAX_PREALLOCATED_BUFFERS: usize = 4;

#[derive(Default)]
struct CommandBufferTrackerState {
    captured: Vec<SendCommandBuffer>,
    preallocated: Vec<SendCommandBuffer>,
}

impl CommandBufferTrackerState {
    fn push_preallocated(&mut self, buffer: SendCommandBuffer) {
        self.preallocated.retain(SendCommandBuffer::is_uncommitted);
        if !buffer.is_uncommitted() {
            return;
        }
        if self.preallocated.len() >= MAX_PREALLOCATED_BUFFERS {
            self.preallocated.remove(0);
        }
        self.preallocated.push(buffer);
    }
}

#[derive(Default)]
struct CommandBufferTracker {
    recording: AtomicBool,
    state: Mutex<CommandBufferTrackerState>,
}

impl CommandBufferTracker {
    fn begin_frame(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.captured.clear();
        let preallocated = std::mem::take(&mut state.preallocated);
        for buffer in preallocated {
            if buffer.is_uncommitted() {
                state.captured.push(buffer);
            }
        }
        self.recording.store(true, Ordering::Release);
    }

    fn record_if_active(&self, buffer: &Retained<CommandBuffer>) {
        let cb = SendCommandBuffer(Retained::clone(buffer));
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if self.recording.load(Ordering::Relaxed) {
            state.captured.push(cb);
        } else {
            state.push_preallocated(cb);
        }
    }

    fn finish_frame(&self) -> Vec<SendCommandBuffer> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.recording.store(false, Ordering::Release);
        let captured = std::mem::take(&mut state.captured);
        let mut committed = Vec::with_capacity(captured.len());
        for cb in captured {
            if cb.is_committed() {
                committed.push(cb);
            } else if cb.is_uncommitted() {
                state.push_preallocated(cb);
            }
        }
        committed
    }

    fn cancel_frame(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.recording.store(false, Ordering::Release);
        let captured = std::mem::take(&mut state.captured);
        for cb in captured {
            if cb.is_uncommitted() {
                state.push_preallocated(cb);
            }
        }
    }
}

struct TimingCaptureGuard {
    tracker: Option<Arc<CommandBufferTracker>>,
}

impl TimingCaptureGuard {
    fn start(tracker: &Arc<CommandBufferTracker>) -> Self {
        tracker.begin_frame();
        Self {
            tracker: Some(Arc::clone(tracker)),
        }
    }

    fn inactive() -> Self {
        Self { tracker: None }
    }

    fn finish(mut self) -> Vec<SendCommandBuffer> {
        self.tracker
            .take()
            .map_or_else(Vec::new, |tracker| tracker.finish_frame())
    }
}

impl Drop for TimingCaptureGuard {
    fn drop(&mut self) {
        if let Some(tracker) = self.tracker.take() {
            tracker.cancel_frame();
        }
    }
}

#[expect(
    unsafe_code,
    reason = "Objective-C MTLCommandQueue proxy subclass generated by objc2::define_class!"
)]
mod observed_queue {
    use std::sync::Arc;

    use objc2::rc::Retained;
    use objc2::runtime::{
        AnyObject, AnyProtocol, Bool, NSObject, NSObjectProtocol, ProtocolObject, Sel,
    };
    use objc2::{AnyThread, DefinedClass, define_class, msg_send};
    use objc2_metal::{MTLCommandBufferDescriptor, MTLCommandQueue, MTLDevice};

    use super::{CommandBuffer, CommandBufferTracker};

    pub(super) struct ObservedQueueIvars {
        inner: Retained<ProtocolObject<dyn MTLCommandQueue>>,
        tracker: Arc<CommandBufferTracker>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = AnyThread]
        #[ivars = ObservedQueueIvars]
        pub(super) struct ObservedCommandQueue;

        // SAFETY: NSObjectProtocol methods are inherited from NSObject; ivars are Send + Sync.
        unsafe impl NSObjectProtocol for ObservedCommandQueue {}

        impl ObservedCommandQueue {
            #[unsafe(method_id(commandBuffer))]
            fn command_buffer(&self) -> Option<Retained<CommandBuffer>> {
                let ivars = self.ivars();
                let buffer = ivars.inner.commandBuffer();
                if let Some(ref cb) = buffer {
                    ivars.tracker.record_if_active(cb);
                }
                buffer
            }

            #[unsafe(method_id(commandBufferWithDescriptor:))]
            fn command_buffer_with_descriptor(
                &self,
                descriptor: &MTLCommandBufferDescriptor,
            ) -> Option<Retained<CommandBuffer>> {
                let ivars = self.ivars();
                let buffer = ivars.inner.commandBufferWithDescriptor(descriptor);
                if let Some(ref cb) = buffer {
                    ivars.tracker.record_if_active(cb);
                }
                buffer
            }

            #[unsafe(method_id(commandBufferWithUnretainedReferences))]
            fn command_buffer_with_unretained_references(&self) -> Option<Retained<CommandBuffer>> {
                let ivars = self.ivars();
                let buffer = ivars.inner.commandBufferWithUnretainedReferences();
                if let Some(ref cb) = buffer {
                    ivars.tracker.record_if_active(cb);
                }
                buffer
            }

            #[unsafe(method_id(device))]
            fn device(&self) -> Retained<ProtocolObject<dyn MTLDevice>> {
                self.ivars().inner.device()
            }

            #[unsafe(method(respondsToSelector:))]
            fn responds_to_selector(&self, sel: Sel) -> Bool {
                Bool::new(self.ivars().inner.respondsToSelector(sel))
            }

            #[unsafe(method(conformsToProtocol:))]
            fn conforms_to_protocol(&self, protocol: &AnyProtocol) -> Bool {
                Bool::new(self.ivars().inner.conformsToProtocol(protocol))
            }

            #[unsafe(method(forwardingTargetForSelector:))]
            fn forwarding_target_for_selector(&self, _sel: Sel) -> *mut AnyObject {
                Retained::as_ptr(&self.ivars().inner).cast_mut().cast()
            }
        }
    );

    impl ObservedCommandQueue {
        pub(super) fn new(
            inner: Retained<ProtocolObject<dyn MTLCommandQueue>>,
            tracker: Arc<CommandBufferTracker>,
        ) -> Retained<Self> {
            let this = Self::alloc().set_ivars(ObservedQueueIvars { inner, tracker });
            // SAFETY: `ObservedCommandQueue` inherits from `NSObject` and its ivars are initialized.
            unsafe { msg_send![super(this), init] }
        }
    }
}

use observed_queue::ObservedCommandQueue;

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

struct SendCommandBuffer(Retained<CommandBuffer>);

#[expect(
    unsafe_code,
    reason = "MTLCommandBuffer::waitUntilCompleted, GPUStartTime/GPUEndTime, and Retained release are thread-safe once committed"
)]
// SAFETY: Apple documents `-[MTLCommandBuffer waitUntilCompleted]`, reading completed timestamps,
// and releasing a retained committed command buffer as thread-safe across threads.
unsafe impl Send for SendCommandBuffer {}

impl SendCommandBuffer {
    fn is_uncommitted(&self) -> bool {
        matches!(
            self.0.status(),
            MTLCommandBufferStatus::NotEnqueued | MTLCommandBufferStatus::Enqueued
        )
    }

    fn is_committed(&self) -> bool {
        matches!(
            self.0.status(),
            MTLCommandBufferStatus::Committed
                | MTLCommandBufferStatus::Scheduled
                | MTLCommandBufferStatus::Completed
        )
    }

    fn wait(self) {
        self.0.waitUntilCompleted();
    }

    fn wait_and_timestamps(&self) -> Option<(f64, f64)> {
        self.0.waitUntilCompleted();
        if self.0.status() != MTLCommandBufferStatus::Completed {
            return None;
        }
        let start = self.0.GPUStartTime();
        let end = self.0.GPUEndTime();
        if start.is_finite() && end.is_finite() && start > 0.0 && end >= start {
            Some((start, end))
        } else {
            None
        }
    }
}

struct TrackedPass {
    kind: GpuPassKind,
    draws: u32,
    cmd: SendCommandBuffer,
}

fn collect_gpu_timing(sample: GpuSample, passes: Vec<TrackedPass>) -> GpuTimingUpdate {
    let mut raw: Vec<(GpuPassKind, u32, f64, f64)> = Vec::with_capacity(passes.len());
    for pass in passes {
        if let Some((start_s, end_s)) = pass.cmd.wait_and_timestamps() {
            raw.push((pass.kind, pass.draws, start_s, end_s));
        }
    }
    let Some(min_start_s) = raw.iter().map(|entry| entry.2).reduce(f64::min) else {
        return GpuTimingUpdate {
            sample: GpuSample {
                status: GpuTimingStatus::ReadbackFailed,
                ..sample
            },
            timing: None,
        };
    };
    let max_end_s = raw
        .iter()
        .map(|entry| entry.3)
        .reduce(f64::max)
        .unwrap_or(min_start_s);
    let mut timed_passes = Vec::with_capacity(raw.len());
    let mut passes_sum_us = 0.0;
    for (kind, draws, start_s, end_s) in raw {
        let start_us = ((start_s - min_start_s).max(0.0)) * 1_000_000.0;
        let duration_us = ((end_s - start_s).max(0.0)) * 1_000_000.0;
        passes_sum_us += duration_us;
        timed_passes.push(GpuPassTiming {
            kind,
            source: None,
            slice_index: None,
            draws,
            start_us,
            duration_us,
        });
    }
    let frame_span_us = ((max_end_s - min_start_s).max(0.0)) * 1_000_000.0;
    GpuTimingUpdate {
        sample: GpuSample {
            status: GpuTimingStatus::Ready,
            ..sample
        },
        timing: Some(GpuFrameTiming {
            clock_start_us: min_start_s * 1_000_000.0,
            frame_span_us,
            passes_sum_us,
            passes: timed_passes,
        }),
    }
}

fn build_tracked_passes(
    skia_cmds: Vec<SendCommandBuffer>,
    tail: Option<(GpuPassKind, SendCommandBuffer)>,
    total_draws: u32,
) -> Vec<TrackedPass> {
    let mut passes = Vec::with_capacity(skia_cmds.len() + usize::from(tail.is_some()));
    let mut draws_remaining = total_draws;
    for cmd in skia_cmds {
        if cmd.is_committed() {
            passes.push(TrackedPass {
                kind: GpuPassKind::Main,
                draws: std::mem::take(&mut draws_remaining),
                cmd,
            });
        }
    }
    if let Some((kind, cmd)) = tail
        && cmd.is_committed()
    {
        passes.push(TrackedPass {
            kind,
            draws: 0,
            cmd,
        });
    }
    passes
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
            crate::configure_context_options(&mut options);
            if let Some(cache) = pipeline_cache.as_ref() {
                cache.attach_to(&mut options);
            }
            let mut direct_context =
                ganesh::mtl::direct_contexts::make_metal(&backend, Some(&options))
                    .ok_or(Status::NoDevice(RasterBackend::Metal))?;
            crate::configure_direct_context(&mut direct_context);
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

    fn blit_and_present(
        &self,
        src: &Texture,
        dst: &Texture,
        drawable: &Drawable,
        pixels: PixelSize,
    ) -> Result<(Duration, Instant, Retained<CommandBuffer>), Status> {
        let submit_start = Instant::now();
        let command_buffer = self.queue.commandBuffer().ok_or(Status::PresentFailed)?;
        let blit = command_buffer
            .blitCommandEncoder()
            .ok_or(Status::PresentFailed)?;
        let origin = MTLOrigin { x: 0, y: 0, z: 0 };
        let size = MTLSize {
            width: pixels.width as usize,
            height: pixels.height as usize,
            depth: 1,
        };
        #[expect(
            unsafe_code,
            reason = "copying full matched-size BGRA8 backing texture into CAMetalDrawable texture"
        )]
        // SAFETY: `src` and `dst` are live 2D BGRA8Unorm textures of exact dimensions `pixels`
        // belonging to `self.device`, with slice 0 and mip level 0.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                src, 0, 0, origin, size, dst, 0, 0, origin,
            );
        }
        blit.endEncoding();
        let mtl_drawable: Retained<ProtocolObject<dyn MTLDrawable>> = drawable.into();
        command_buffer.presentDrawable(&mtl_drawable);
        command_buffer.commit();
        let done = Instant::now();
        Ok((done.duration_since(submit_start), done, command_buffer))
    }
}

/// Persistent private GPU backing texture enabling clipped partial redraws on Metal.
struct MetalBackingSurface {
    texture: Retained<Texture>,
    pixels: PixelSize,
    device_generation: u64,
    valid_revision: Option<u64>,
    valid_texture_epoch: u64,
}

/// Core Animation `CAMetalLayer` window target bound to a [`MetalContext`].
pub(crate) struct MetalWindowSurface {
    layer: Retained<CAMetalLayer>,
    configured_size: PixelSize,
    backing: Option<MetalBackingSurface>,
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
            };
            surface.configure(metal, pixels)?;
            Ok(surface)
        })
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
            self.backing = None;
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
            self.backing = None;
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
                valid_revision: None,
                valid_texture_epoch: 0,
            });
        }
        let backing = self.backing.as_mut().ok_or(Status::OutOfMemory)?;
        Ok((backing, needs_alloc))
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

/// Persistent private Metal offscreen target mirroring [`MetalWindowSurface`]
/// backing + blit semantics for headless GPU benchmarks and tests.
pub struct MetalOffscreenTarget {
    backing: MetalBackingSurface,
    dst: Retained<Texture>,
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
    timing_guard: TimingCaptureGuard,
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
    fn start_metal_timing_guard(&self) -> TimingCaptureGuard {
        if !self.options.enable_gpu_timing || self.gpu_frame.is_none() {
            return TimingCaptureGuard::inactive();
        }
        let Some(device) = self.device.as_ref() else {
            return TimingCaptureGuard::inactive();
        };
        let gpu_ref = device.gpu.borrow();
        match gpu_ref.as_ref() {
            Some(crate::GpuBackend::Metal(metal)) => {
                TimingCaptureGuard::start(&metal.command_tracker)
            }
            None => TimingCaptureGuard::inactive(),
        }
    }

    fn schedule_metal_completion(
        &mut self,
        committed_tail: Retained<CommandBuffer>,
        tail_kind: Option<GpuPassKind>,
        skia_cmds: Vec<SendCommandBuffer>,
        total_draws: u32,
    ) {
        let timed_frame = self.gpu_frame.take();
        let emitter = timed_frame.map(|_| self.gpu_timing_emitter());
        let Some(device) = self.device.as_mut() else {
            return;
        };
        let needs_lease_wait = device.needs_async_frame_completion();
        if let (Some(frame_id), Some(emitter)) = (timed_frame, emitter) {
            let sample = GpuSample {
                frame_id,
                device_generation: device.generation,
                status: GpuTimingStatus::Pending,
            };
            let tail_for_timing =
                tail_kind.map(|kind| (kind, SendCommandBuffer(Retained::clone(&committed_tail))));
            let passes = build_tracked_passes(skia_cmds, tail_for_timing, total_draws);
            if passes.is_empty() {
                self.gpu_sample = GpuSample {
                    status: GpuTimingStatus::ReadbackFailed,
                    ..sample
                };
                if needs_lease_wait {
                    let cmd = SendCommandBuffer(committed_tail);
                    let done = device.retirements.schedule_wait(move || cmd.wait());
                    device.finish_frame(crate::retire::FrameCompletion::Async(done));
                } else {
                    device.finish_frame(crate::retire::FrameCompletion::Immediate);
                }
                return;
            }
            self.gpu_sample = sample;
            if needs_lease_wait {
                let tail_cmd = SendCommandBuffer(committed_tail);
                let done = device.retirements.schedule_wait(move || {
                    let update = collect_gpu_timing(sample, passes);
                    tail_cmd.wait();
                    emitter(update);
                });
                device.finish_frame(crate::retire::FrameCompletion::Async(done));
            } else {
                device.retirements.schedule_detached(move || {
                    let update = collect_gpu_timing(sample, passes);
                    emitter(update);
                });
                device.finish_frame(crate::retire::FrameCompletion::Immediate);
            }
        } else if needs_lease_wait {
            let cmd = SendCommandBuffer(committed_tail);
            let done = device.retirements.schedule_wait(move || cmd.wait());
            device.finish_frame(crate::retire::FrameCompletion::Async(done));
        } else {
            device.finish_frame(crate::retire::FrameCompletion::Immediate);
        }
    }

    pub(crate) fn present_metal(
        &mut self,
        surface: &mut RenderSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let present_total_start = Instant::now();
        let timing_guard = self.start_metal_timing_guard();
        self.render_gpu_views_for_frame(pixels);
        self.prepare_offscreen_canvases();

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
            let Some(crate::surface::SurfaceBackend::Metal(metal_surface)) = &mut surface.backend
            else {
                return Err(Status::SurfaceLost);
            };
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

        let drawable_texture = drawable.texture();
        let tex_epoch = self.texture_mutation_epoch;
        let (
            playback_out,
            resolved_damage,
            flush_elapsed,
            queue_submit_elapsed,
            submit_done,
            committed_cmd,
        ) = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let elapsed_secs = self.elapsed_shader_time_secs();
            let mut gpu_ref = device.gpu.borrow_mut();
            let metal = match gpu_ref.as_mut() {
                Some(crate::GpuBackend::Metal(metal)) => metal,
                None => return Err(Status::NotReady),
            };
            let Some(crate::surface::SurfaceBackend::Metal(metal_surface)) = &mut surface.backend
            else {
                return Err(Status::SurfaceLost);
            };

            if let Some(frame) = self.frame.as_ref() {
                let (backing, recreated) =
                    metal_surface.ensure_backing(metal, pixels, generation)?;
                let backing_usable = !recreated
                    && backing.valid_revision.is_some()
                    && backing.valid_texture_epoch == tex_epoch
                    && !frame.has_animated_shaders
                    && !frame.has_gpu_views;
                let same_revision =
                    backing_usable && backing.valid_revision == Some(frame.revision);
                let contiguous_revision =
                    backing_usable && backing.valid_revision == Some(frame.previous_revision);

                let (resolved_damage, full_reason) = if same_revision {
                    (DamageRect::Empty, FullRedrawReason::None)
                } else if contiguous_revision {
                    frame
                        .logical_damage
                        .to_physical(frame.scale, pixels, frame.full_redraw_reason)
                } else {
                    let reason = if recreated {
                        if frame.previous_revision == 0 {
                            FullRedrawReason::FirstFrame
                        } else {
                            FullRedrawReason::ResizeOrDeviceChange
                        }
                    } else if backing.valid_texture_epoch != tex_epoch
                        || frame.has_animated_shaders
                        || frame.has_gpu_views
                    {
                        FullRedrawReason::DynamicContent
                    } else {
                        FullRedrawReason::RevisionMismatch
                    };
                    (DamageRect::Full, reason)
                };

                let backing_bytes = u64::from(pixels.width) * u64::from(pixels.height) * 4;
                let encode_start = Instant::now();
                let (mut out, encode_elapsed, flush_elapsed) = match resolved_damage {
                    DamageRect::Empty => {
                        let pic_cache = device.picture_cache.borrow();
                        let mut stats = RenderStats {
                            partial_redraw: true,
                            damage_area_pct: 0.0,
                            full_redraw_reason: FullRedrawReason::None,
                            picture_cache_bytes: pic_cache.bytes() as u64,
                            picture_cache_peak_bytes: pic_cache.peak_bytes() as u64,
                            shadow_cache_bytes: device.shadow_cache.borrow().bytes() as u64,
                            backing_texture_bytes: backing_bytes,
                            ..Default::default()
                        };
                        stats.pooled_texture_bytes = stats.picture_cache_bytes;
                        (
                            PlaybackOutput {
                                stats,
                                effect_failures: Vec::new(),
                            },
                            encode_start.elapsed(),
                            Duration::ZERO,
                        )
                    }
                    DamageRect::Rect(_) => {
                        let mut skia_surface = metal.wrap_render_target(
                            &backing.texture,
                            pixels,
                            ColorType::BGRA8888,
                        )?;
                        let mut pic_cache = device.picture_cache.borrow_mut();
                        pic_cache.begin_frame();
                        let mut out = if let Some(sk_clip) = resolved_damage.to_physical_sk_rect() {
                            let saved = skia_surface.canvas().save();
                            skia_surface
                                .canvas()
                                .clip_rect(sk_clip, ClipOp::Intersect, false);
                            skia_surface.canvas().clear(Color::TRANSPARENT);
                            let res = playback::render_tree_slice(
                                &mut skia_surface,
                                &frame.tree,
                                Some(&frame.picture_index),
                                &self.fonts,
                                &device.textures.entries,
                                &mut self.effects,
                                &mut self.path_cache,
                                &mut self.text_cache,
                                &mut device.shadow_cache.borrow_mut(),
                                Some(&mut pic_cache),
                                &frame.compositor_overrides,
                                &frame.shader_uniform_overrides,
                                None,
                                resolved_damage.to_logical_rect(frame.scale),
                                Some(&frame.bounds),
                                frame.scale,
                                pixels,
                                elapsed_secs,
                            );
                            skia_surface.canvas().restore_to_count(saved);
                            res
                        } else {
                            skia_surface.canvas().clear(Color::TRANSPARENT);
                            playback::render_tree_slice(
                                &mut skia_surface,
                                &frame.tree,
                                Some(&frame.picture_index),
                                &self.fonts,
                                &device.textures.entries,
                                &mut self.effects,
                                &mut self.path_cache,
                                &mut self.text_cache,
                                &mut device.shadow_cache.borrow_mut(),
                                Some(&mut pic_cache),
                                &frame.compositor_overrides,
                                &frame.shader_uniform_overrides,
                                None,
                                None,
                                None,
                                frame.scale,
                                pixels,
                                elapsed_secs,
                            )
                        };
                        drop(pic_cache);
                        let encode_elapsed = encode_start.elapsed();
                        out.stats.partial_redraw = true;
                        #[expect(
                            clippy::cast_possible_truncation,
                            reason = "percentage in 0.0..=100.0 fits cleanly in f32"
                        )]
                        {
                            out.stats.damage_area_pct =
                                (resolved_damage.fraction(pixels) * 100.0) as f32;
                        }
                        out.stats.full_redraw_reason = FullRedrawReason::None;
                        out.stats.backing_texture_bytes = backing_bytes;
                        let flush_start = Instant::now();
                        metal
                            .direct_context
                            .flush_and_submit()
                            .map_err(|_| Status::PresentFailed)?;
                        drop(skia_surface);
                        (out, encode_elapsed, flush_start.elapsed())
                    }
                    DamageRect::Full => {
                        let mut skia_surface = metal.wrap_render_target(
                            &backing.texture,
                            pixels,
                            ColorType::BGRA8888,
                        )?;
                        let mut pic_cache = device.picture_cache.borrow_mut();
                        pic_cache.begin_frame();
                        skia_surface.canvas().clear(Color::TRANSPARENT);
                        let mut out = playback::render_tree_slice(
                            &mut skia_surface,
                            &frame.tree,
                            Some(&frame.picture_index),
                            &self.fonts,
                            &device.textures.entries,
                            &mut self.effects,
                            &mut self.path_cache,
                            &mut self.text_cache,
                            &mut device.shadow_cache.borrow_mut(),
                            Some(&mut pic_cache),
                            &frame.compositor_overrides,
                            &frame.shader_uniform_overrides,
                            None,
                            crate::damage::viewport_logical_rect(pixels, frame.scale),
                            Some(&frame.bounds),
                            frame.scale,
                            pixels,
                            elapsed_secs,
                        );
                        drop(pic_cache);
                        let encode_elapsed = encode_start.elapsed();
                        out.stats.partial_redraw = false;
                        out.stats.damage_area_pct = 100.0;
                        out.stats.full_redraw_reason = full_reason;
                        out.stats.backing_texture_bytes = backing_bytes;
                        let flush_start = Instant::now();
                        metal
                            .direct_context
                            .flush_and_submit()
                            .map_err(|_| Status::PresentFailed)?;
                        drop(skia_surface);
                        (out, encode_elapsed, flush_start.elapsed())
                    }
                };
                out.stats.direct_present = false;
                let (queue_submit_elapsed, done, command_buffer) = metal.blit_and_present(
                    &backing.texture,
                    &drawable_texture,
                    &drawable,
                    pixels,
                )?;
                backing.valid_revision = Some(frame.revision);
                backing.valid_texture_epoch = tex_epoch;
                self.stats.encode = encode_elapsed;
                (
                    out,
                    resolved_damage,
                    flush_elapsed,
                    queue_submit_elapsed,
                    done,
                    command_buffer,
                )
            } else {
                let mut skia_surface =
                    metal.wrap_render_target(&drawable_texture, pixels, ColorType::BGRA8888)?;
                let encode_start = Instant::now();
                skia_surface.canvas().clear(Color::TRANSPARENT);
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
                (
                    PlaybackOutput::default(),
                    DamageRect::Full,
                    flush_elapsed,
                    queue_submit_elapsed,
                    done,
                    command_buffer,
                )
            }
        };

        surface.pixels = pixels;
        let skia_cmds = timing_guard.finish();
        let tail_kind = self.frame.is_some().then_some(GpuPassKind::Copy);
        self.schedule_metal_completion(
            committed_cmd,
            tail_kind,
            skia_cmds,
            playback_out.stats.draws,
        );
        self.stats.damage = resolved_damage;
        self.stats.render = playback_out.stats;
        self.stats.flush = flush_elapsed;
        self.stats.queue_submit = queue_submit_elapsed;
        self.stats.submit_done = Some(submit_done);
        self.stats.surface_present = present_total_start.elapsed();
        self.effect_failures = playback_out.effect_failures;
        Ok(())
    }

    /// Renders the installed scene on Metal using a persistent private backing texture
    /// plus full-frame blit into an offscreen destination texture, then waits for GPU
    /// completion so callers (such as GPU benchmarks) observe accurate CPU and GPU timings.
    pub fn render_offscreen_metal(
        &mut self,
        slot: &mut Option<MetalOffscreenTarget>,
        pixels: PixelSize,
    ) -> Result<Option<GpuFrameTiming>, Status> {
        let total_start = Instant::now();
        let timing_guard = self.start_metal_timing_guard();
        self.render_gpu_views_for_frame(pixels);
        self.prepare_offscreen_canvases();

        let generation = self
            .device
            .as_ref()
            .map(|device| device.generation)
            .ok_or(Status::NotReady)?;
        let tex_epoch = self.texture_mutation_epoch;

        let (playback_out, resolved_damage, flush_elapsed, queue_submit_elapsed, blit_cmd) = {
            let device = self.device.as_ref().ok_or(Status::NotReady)?;
            let elapsed_secs = self.elapsed_shader_time_secs();
            let mut gpu_ref = device.gpu.borrow_mut();
            let metal = match gpu_ref.as_mut() {
                Some(crate::GpuBackend::Metal(metal)) => metal,
                None => return Err(Status::NotReady),
            };
            if metal.is_lost() {
                return Err(Status::DeviceLost);
            }
            let recreated = slot.as_ref().is_none_or(|target| {
                target.backing.pixels != pixels || target.backing.device_generation != generation
            });
            if recreated {
                let backing_tex = metal.create_backing_texture(pixels)?;
                let dst_tex = metal.create_backing_texture(pixels)?;
                *slot = Some(MetalOffscreenTarget {
                    backing: MetalBackingSurface {
                        texture: backing_tex,
                        pixels,
                        device_generation: generation,
                        valid_revision: None,
                        valid_texture_epoch: 0,
                    },
                    dst: dst_tex,
                });
            }
            let target = slot.as_mut().ok_or(Status::OutOfMemory)?;
            let backing = &mut target.backing;
            let backing_bytes = u64::from(pixels.width) * u64::from(pixels.height) * 4;

            let Some(frame) = self.frame.as_ref() else {
                return Err(Status::NotReady);
            };
            let backing_usable = !recreated
                && backing.valid_revision.is_some()
                && backing.valid_texture_epoch == tex_epoch
                && !frame.has_animated_shaders
                && !frame.has_gpu_views;
            let same_revision = backing_usable && backing.valid_revision == Some(frame.revision);
            let contiguous_revision =
                backing_usable && backing.valid_revision == Some(frame.previous_revision);

            let (resolved_damage, full_reason) = if same_revision {
                (DamageRect::Empty, FullRedrawReason::None)
            } else if contiguous_revision {
                frame
                    .logical_damage
                    .to_physical(frame.scale, pixels, frame.full_redraw_reason)
            } else {
                let reason = if recreated {
                    if frame.previous_revision == 0 {
                        FullRedrawReason::FirstFrame
                    } else {
                        FullRedrawReason::ResizeOrDeviceChange
                    }
                } else if backing.valid_texture_epoch != tex_epoch
                    || frame.has_animated_shaders
                    || frame.has_gpu_views
                {
                    FullRedrawReason::DynamicContent
                } else {
                    FullRedrawReason::RevisionMismatch
                };
                (DamageRect::Full, reason)
            };

            let encode_start = Instant::now();
            let (mut out, encode_elapsed, flush_elapsed) = match resolved_damage {
                DamageRect::Empty => {
                    let pic_cache = device.picture_cache.borrow();
                    let stats = RenderStats {
                        partial_redraw: true,
                        damage_area_pct: 0.0,
                        full_redraw_reason: FullRedrawReason::None,
                        picture_cache_bytes: pic_cache.bytes() as u64,
                        picture_cache_peak_bytes: pic_cache.peak_bytes() as u64,
                        pooled_texture_bytes: pic_cache.bytes() as u64,
                        shadow_cache_bytes: device.shadow_cache.borrow().bytes() as u64,
                        backing_texture_bytes: backing_bytes,
                        ..Default::default()
                    };
                    (
                        PlaybackOutput {
                            stats,
                            effect_failures: Vec::new(),
                        },
                        encode_start.elapsed(),
                        Duration::ZERO,
                    )
                }
                DamageRect::Rect(_) => {
                    let mut skia_surface =
                        metal.wrap_render_target(&backing.texture, pixels, ColorType::BGRA8888)?;
                    let mut pic_cache = device.picture_cache.borrow_mut();
                    pic_cache.begin_frame();
                    let mut out = if let Some(sk_clip) = resolved_damage.to_physical_sk_rect() {
                        let saved = skia_surface.canvas().save();
                        skia_surface
                            .canvas()
                            .clip_rect(sk_clip, ClipOp::Intersect, false);
                        skia_surface.canvas().clear(Color::TRANSPARENT);
                        let res = playback::render_tree_slice(
                            &mut skia_surface,
                            &frame.tree,
                            Some(&frame.picture_index),
                            &self.fonts,
                            &device.textures.entries,
                            &mut self.effects,
                            &mut self.path_cache,
                            &mut self.text_cache,
                            &mut device.shadow_cache.borrow_mut(),
                            Some(&mut pic_cache),
                            &frame.compositor_overrides,
                            &frame.shader_uniform_overrides,
                            None,
                            resolved_damage.to_logical_rect(frame.scale),
                            Some(&frame.bounds),
                            frame.scale,
                            pixels,
                            elapsed_secs,
                        );
                        skia_surface.canvas().restore_to_count(saved);
                        res
                    } else {
                        skia_surface.canvas().clear(Color::TRANSPARENT);
                        playback::render_tree_slice(
                            &mut skia_surface,
                            &frame.tree,
                            Some(&frame.picture_index),
                            &self.fonts,
                            &device.textures.entries,
                            &mut self.effects,
                            &mut self.path_cache,
                            &mut self.text_cache,
                            &mut device.shadow_cache.borrow_mut(),
                            Some(&mut pic_cache),
                            &frame.compositor_overrides,
                            &frame.shader_uniform_overrides,
                            None,
                            None,
                            None,
                            frame.scale,
                            pixels,
                            elapsed_secs,
                        )
                    };
                    drop(pic_cache);
                    let encode_elapsed = encode_start.elapsed();
                    out.stats.partial_redraw = true;
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "percentage in 0.0..=100.0 fits cleanly in f32"
                    )]
                    {
                        out.stats.damage_area_pct =
                            (resolved_damage.fraction(pixels) * 100.0) as f32;
                    }
                    out.stats.full_redraw_reason = FullRedrawReason::None;
                    out.stats.backing_texture_bytes = backing_bytes;
                    let flush_start = Instant::now();
                    metal
                        .direct_context
                        .flush_and_submit()
                        .map_err(|_| Status::PresentFailed)?;
                    drop(skia_surface);
                    (out, encode_elapsed, flush_start.elapsed())
                }
                DamageRect::Full => {
                    let mut skia_surface =
                        metal.wrap_render_target(&backing.texture, pixels, ColorType::BGRA8888)?;
                    let mut pic_cache = device.picture_cache.borrow_mut();
                    pic_cache.begin_frame();
                    skia_surface.canvas().clear(Color::TRANSPARENT);
                    let mut out = playback::render_tree_slice(
                        &mut skia_surface,
                        &frame.tree,
                        Some(&frame.picture_index),
                        &self.fonts,
                        &device.textures.entries,
                        &mut self.effects,
                        &mut self.path_cache,
                        &mut self.text_cache,
                        &mut device.shadow_cache.borrow_mut(),
                        Some(&mut pic_cache),
                        &frame.compositor_overrides,
                        &frame.shader_uniform_overrides,
                        None,
                        crate::damage::viewport_logical_rect(pixels, frame.scale),
                        Some(&frame.bounds),
                        frame.scale,
                        pixels,
                        elapsed_secs,
                    );
                    drop(pic_cache);
                    let encode_elapsed = encode_start.elapsed();
                    out.stats.partial_redraw = false;
                    out.stats.damage_area_pct = 100.0;
                    out.stats.full_redraw_reason = full_reason;
                    out.stats.backing_texture_bytes = backing_bytes;
                    let flush_start = Instant::now();
                    metal
                        .direct_context
                        .flush_and_submit()
                        .map_err(|_| Status::PresentFailed)?;
                    drop(skia_surface);
                    (out, encode_elapsed, flush_start.elapsed())
                }
            };
            out.stats.direct_present = false;

            let submit_start = Instant::now();
            let cmd = metal.queue.commandBuffer().ok_or(Status::PresentFailed)?;
            let blit = cmd.blitCommandEncoder().ok_or(Status::PresentFailed)?;
            let origin = MTLOrigin { x: 0, y: 0, z: 0 };
            let size = MTLSize {
                width: pixels.width as usize,
                height: pixels.height as usize,
                depth: 1,
            };
            #[expect(
                unsafe_code,
                reason = "offscreen blit between matched private BGRA8 Metal textures"
            )]
            // SAFETY: `backing.texture` and `target.dst` are live matched-size BGRA8Unorm
            // textures on `metal.device`, slice 0, mip 0.
            unsafe {
                blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                    &backing.texture,
                    0,
                    0,
                    origin,
                    size,
                    &target.dst,
                    0,
                    0,
                    origin,
                );
            }
            blit.endEncoding();
            cmd.commit();
            let queue_submit_elapsed = submit_start.elapsed();
            backing.valid_revision = Some(frame.revision);
            backing.valid_texture_epoch = tex_epoch;
            self.stats.encode = encode_elapsed;
            (
                out,
                resolved_damage,
                flush_elapsed,
                queue_submit_elapsed,
                cmd,
            )
        };

        let skia_cmds = timing_guard.finish();
        let gpu_timing = if let Some(frame_id) = self.gpu_frame.take() {
            let sample = GpuSample {
                frame_id,
                device_generation: generation,
                status: GpuTimingStatus::Pending,
            };
            let passes = build_tracked_passes(
                skia_cmds,
                Some((GpuPassKind::Copy, SendCommandBuffer(blit_cmd))),
                playback_out.stats.draws,
            );
            let update = collect_gpu_timing(sample, passes);
            self.gpu_sample = update.sample;
            update.timing
        } else {
            blit_cmd.waitUntilCompleted();
            None
        };
        if let Some(device) = self.device.as_mut() {
            device.finish_frame(crate::retire::FrameCompletion::Immediate);
        }
        self.stats.damage = resolved_damage;
        self.stats.render = playback_out.stats;
        self.stats.flush = flush_elapsed;
        self.stats.queue_submit = queue_submit_elapsed;
        self.stats.surface_present = total_start.elapsed();
        self.effect_failures = playback_out.effect_failures;
        Ok(gpu_timing)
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
        let timing_guard = self.start_metal_timing_guard();
        self.render_gpu_views_for_frame(surface.pixels);
        self.prepare_offscreen_canvases();
        if let Some(device) = self.device.as_ref() {
            device.picture_cache.borrow_mut().begin_frame();
        }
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
            timing_guard,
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
            &mut skia_surface,
            &frame.tree,
            Some(&frame.picture_index),
            &self.fonts,
            &device.textures.entries,
            &mut self.effects,
            &mut self.path_cache,
            &mut self.text_cache,
            &mut device.shadow_cache.borrow_mut(),
            Some(&mut device.picture_cache.borrow_mut()),
            &frame.compositor_overrides,
            &frame.shader_uniform_overrides,
            subset,
            crate::damage::viewport_logical_rect(pixels, frame.scale),
            Some(&frame.bounds),
            frame.scale,
            pixels,
            elapsed_secs,
        );
        // Flush this slice's ops into Ganesh's active command buffer without submitting;
        // `wait_for_metal_schedule` performs a single `flush_and_submit()` for all slices.
        metal
            .direct_context
            .flush_surface(&mut skia_surface)
            .map_err(|_| Status::PresentFailed)?;
        drop(skia_surface);
        batch.encode += encode_start.elapsed();
        batch.encoded_any = true;
        batch.render_stats.draws = batch.render_stats.draws.saturating_add(out.stats.draws);
        batch.render_stats.passes = batch.render_stats.passes.saturating_add(out.stats.passes);
        batch.render_stats.offscreen_passes = batch
            .render_stats
            .offscreen_passes
            .saturating_add(out.stats.offscreen_passes);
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
        let committed_tail = {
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
            tail
        };
        let skia_cmds = batch.timing_guard.finish();
        self.schedule_metal_completion(committed_tail, None, skia_cmds, batch.render_stats.draws);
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
        struct ReleaseOnDrop(Option<Box<dyn FnOnce() + Send + Sync>>);
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                if let Some(release) = self.0.take() {
                    release();
                }
            }
        }
        let mut release_guard = ReleaseOnDrop(Some(Box::new(release)));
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
            release: release_guard.0.take(),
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

        let metal = MetalContext::new(None).expect("create MetalContext on macOS");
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

    #[test]
    fn metal_backing_partial_redraw_and_blit_match_full() {
        let Ok(mut metal) = MetalContext::new(None) else {
            return;
        };
        let pixels = PixelSize::new(64, 64);
        let Ok(backing) = metal.create_backing_texture(pixels) else {
            panic!("failed to allocate private Metal backing texture");
        };

        let make_shared_tex = |metal: &MetalContext| {
            #[expect(unsafe_code, reason = "create shared BGRA readback texture in test")]
            // SAFETY: 64x64 is valid positive texture size.
            let desc = unsafe {
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::BGRA8Unorm,
                    64,
                    64,
                    false,
                )
            };
            desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
            desc.setStorageMode(MTLStorageMode::Shared);
            metal
                .device
                .newTextureWithDescriptor(&desc)
                .unwrap_or_else(|| panic!("failed to allocate shared readback texture"))
        };
        let blit_dst = make_shared_tex(&metal);

        // Frame 1: Full draw into private backing (blue background + green bottom bar + red top bar).
        {
            let Ok(mut surf) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888)
            else {
                panic!("wrap backing failed");
            };
            let c = surf.canvas();
            c.clear(Color::from_argb(255, 16, 24, 40));
            let mut red = Paint::default();
            red.set_color(Color::from_argb(255, 220, 60, 60));
            c.draw_rect(Rect::from_xywh(4.0, 4.0, 56.0, 12.0), &red);
            let mut green = Paint::default();
            green.set_color(Color::from_argb(255, 50, 210, 120));
            c.draw_rect(Rect::from_xywh(4.0, 44.0, 56.0, 14.0), &green);
            assert!(metal.direct_context.flush_and_submit().is_ok());
        }

        // Frame 2: Partial clipped redraw of ONLY the top bar [0..64, 0..20] into yellow!
        {
            let Ok(mut surf) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888)
            else {
                panic!("wrap backing frame 2 failed");
            };
            let c = surf.canvas();
            let saved = c.save();
            c.clip_rect(
                Rect::from_xywh(0.0, 0.0, 64.0, 20.0),
                ClipOp::Intersect,
                false,
            );
            c.clear(Color::from_argb(255, 16, 24, 40));
            let mut yellow = Paint::default();
            yellow.set_color(Color::from_argb(255, 240, 200, 40));
            c.draw_rect(Rect::from_xywh(4.0, 4.0, 56.0, 12.0), &yellow);
            c.restore_to_count(saved);
            assert!(metal.direct_context.flush_and_submit().is_ok());
        }

        // Blit private backing -> shared readback texture on the same Metal queue and wait.
        let Some(cmd) = metal.queue.commandBuffer() else {
            panic!("failed to allocate command buffer");
        };
        let Some(blit) = cmd.blitCommandEncoder() else {
            panic!("failed to allocate blit encoder");
        };
        let origin = MTLOrigin { x: 0, y: 0, z: 0 };
        let size = MTLSize {
            width: 64,
            height: 64,
            depth: 1,
        };
        #[expect(unsafe_code, reason = "test blit between matched 64x64 BGRA8 textures")]
        // SAFETY: both textures are live 64x64 BGRA8Unorm textures on `metal.device`.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                &backing, 0, 0, origin, size, &blit_dst, 0, 0, origin,
            );
        }
        blit.endEncoding();
        cmd.commit();
        cmd.waitUntilCompleted();
        assert_eq!(cmd.status(), MTLCommandBufferStatus::Completed);

        let mut readback = vec![0u8; 64 * 64 * 4];
        #[expect(unsafe_code, reason = "read back blitted shared Metal texture in test")]
        // SAFETY: `readback` holds 64x64x4 bytes for the 64x64 BGRA8Unorm region.
        unsafe {
            blit_dst.getBytes_bytesPerRow_fromRegion_mipmapLevel(
                NonNull::new(readback.as_mut_ptr().cast()).unwrap_or_else(|| panic!("null ptr")),
                64 * 4,
                MTLRegion { origin, size },
                0,
            );
        }
        let px = |x: usize, y: usize| {
            let off = (y * 64 + x) * 4;
            [
                readback[off + 2],
                readback[off + 1],
                readback[off],
                readback[off + 3],
            ]
        };
        // Top bar updated to yellow via partial redraw:
        assert_eq!(px(32, 10), [240, 200, 40, 255]);
        // Middle untouched background preserved:
        assert_eq!(px(32, 30), [16, 24, 40, 255]);
        // Bottom untouched green bar preserved across partial redraw + blit:
        assert_eq!(px(32, 50), [50, 210, 120, 255]);
    }

    #[test]
    fn metal_watchlist_direct_vs_backing_partial_blit_benchmark() {
        use engine::scene::{BackdropMaterial, LayerId, LayerKind, RectPaint};

        let Ok(mut metal) = MetalContext::new(None) else {
            return;
        };
        // 420x860 @ 2x Retina (840x1720) Watchlist with 12 rows + bottom BackdropMaterial(sigma=20).
        let pixels = PixelSize::new(840, 1720);
        let scale = 2.0_f32;
        let Ok(backing) = metal.create_backing_texture(pixels) else {
            panic!("backing alloc failed");
        };
        let Ok(drawable_sim) = metal.create_backing_texture(pixels) else {
            panic!("drawable sim alloc failed");
        };

        let build_scene = |epoch: u64, header_color: [u8; 4]| {
            let mut layers = vec![engine::scene::Layer {
                kind: LayerKind::Offset { x: 0.0, y: 0.0 },
                parent: None,
                first_child: None,
                next: None,
            }];
            let mut pictures = Vec::new();
            let mut last_child: Option<LayerId> = None;
            let mut push_child = |kind: LayerKind| {
                let id = LayerId(u32::try_from(layers.len()).unwrap_or(0));
                if let Some(prev) = last_child {
                    layers[prev.0 as usize].next = Some(id);
                } else {
                    layers[0].first_child = Some(id);
                }
                last_child = Some(id);
                layers.push(engine::scene::Layer {
                    kind,
                    parent: Some(LayerId(0)),
                    first_child: None,
                    next: None,
                });
            };
            push_child(LayerKind::Fill {
                bounds: [0.0, 0.0, 420.0, 860.0],
                radius: 0.0,
                corners: None,
                color: [0.05, 0.06, 0.09, 1.0],
            });
            let mut push_pic = |commands: Vec<engine::scene::Command>| {
                let pid = engine::scene::PictureId(pictures.len() as u64 + 1);
                pictures.push(Arc::new(engine::scene::Picture::new(
                    pid,
                    epoch,
                    (0.0, 0.0),
                    commands.into(),
                )));
                push_child(LayerKind::Picture { picture: pid });
            };
            // Top BoardHeader (y=0..56).
            push_pic(vec![
                RectPaint {
                    color: [18, 22, 30, 255],
                    ..Default::default()
                }
                .command([0.0, 0.0, 420.0, 56.0], 0.0, None),
                RectPaint {
                    color: header_color,
                    ..Default::default()
                }
                .command([16.0, 14.0, 160.0, 28.0], 6.0, None),
            ]);
            // 12 StockRows (y=64..784).
            for i in 0..12u16 {
                let y = 64.0 + f32::from(i) * 60.0;
                push_pic(vec![
                    RectPaint {
                        color: [22, 26, 36, 255],
                        stroke_width: 1.0,
                        stroke_color: [38, 46, 62, 255],
                        ..Default::default()
                    }
                    .command([12.0, y, 396.0, 52.0], 10.0, None),
                    RectPaint {
                        color: if i % 2 == 0 {
                            [28, 196, 130, 255]
                        } else {
                            [230, 72, 92, 255]
                        },
                        ..Default::default()
                    }
                    .command([310.0, y + 12.0, 84.0, 28.0], 6.0, None),
                    RectPaint {
                        color: [190, 200, 215, 255],
                        ..Default::default()
                    }
                    .command([24.0, y + 12.0, 96.0, 12.0], 3.0, None),
                    RectPaint {
                        color: [120, 132, 150, 255],
                        ..Default::default()
                    }
                    .command([24.0, y + 30.0, 68.0, 10.0], 3.0, None),
                ]);
            }
            // Bottom floating glass TabPill (y=792..844, BackdropMaterial sigma=20).
            push_child(LayerKind::BackdropMaterial {
                bounds: [60.0, 792.0, 300.0, 52.0],
                corners: None,
                material: Arc::new(BackdropMaterial {
                    sigma: 20.0,
                    saturation: 1.4,
                    brightness: 1.05,
                    tint: [1.0, 1.0, 1.0, 0.14],
                    taper: 0.0,
                }),
            });
            Arc::new(engine::scene::LayerTree {
                layers,
                pictures,
                root: LayerId(0),
                epoch,
                ..engine::scene::LayerTree::empty()
            })
        };

        let fonts = FontLibrary::new();
        let textures = rustc_hash::FxHashMap::default();
        let mut effects = crate::runtime_effect::RuntimeEffectCache::default();
        let mut path_cache = crate::canvas2d::SkPathCache::default();
        let mut text_cache = playback::TextPlaybackCache::default();
        let mut shadows = playback::ShadowCache::default();
        let mut pic_cache = crate::picture_cache::PictureCache::default();
        let empty_overrides = std::collections::HashMap::new();
        let empty_uniforms = std::collections::HashMap::new();

        let tree_a = build_scene(1, [40, 210, 130, 255]);
        let idx_a = crate::build_picture_index(&tree_a);
        let bounds_a = crate::damage::compute_layer_bounds(&tree_a, &idx_a, &empty_overrides);

        let blit_sync = |metal: &MetalContext, src: &Texture, dst: &Texture| {
            let Some(cmd) = metal.queue.commandBuffer() else {
                panic!("cmd buf failed");
            };
            let Some(blit) = cmd.blitCommandEncoder() else {
                panic!("blit encoder failed");
            };
            let origin = MTLOrigin { x: 0, y: 0, z: 0 };
            let size = MTLSize {
                width: pixels.width as usize,
                height: pixels.height as usize,
                depth: 1,
            };
            #[expect(unsafe_code, reason = "benchmark blit between matched BGRA8 textures")]
            // SAFETY: matched 840x1720 BGRA8Unorm private textures on `metal.device`.
            unsafe {
                blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                    src, 0, 0, origin, size, dst, 0, 0, origin,
                );
            }
            blit.endEncoding();
            cmd.commit();
            cmd.waitUntilCompleted();
        };

        let header_damage = DamageRect::Rect([0, 0, 840, 114]);
        let header_sk = header_damage
            .to_physical_sk_rect()
            .unwrap_or_else(|| panic!("bad damage rect"));
        let header_logical = header_damage.to_logical_rect(scale);

        // Warm up GPU shaders and PictureCache (5 frames).
        for _ in 0..5 {
            let Ok(mut surf) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888)
            else {
                panic!("wrap failed");
            };
            pic_cache.begin_frame();
            surf.canvas().clear(Color::TRANSPARENT);
            let _ = playback::render_tree_slice(
                &mut surf,
                &tree_a,
                Some(&idx_a),
                &fonts,
                &textures,
                &mut effects,
                &mut path_cache,
                &mut text_cache,
                &mut shadows,
                Some(&mut pic_cache),
                &empty_overrides,
                &empty_uniforms,
                None,
                None,
                None,
                scale,
                pixels,
                0.0,
            );
            assert!(metal.direct_context.flush_submit_and_sync_cpu().is_ok());
        }

        const N: usize = 20;
        // 1. Direct Full Render (no PictureCache, no partial redraw — baseline before optimization).
        let mut direct_ms = Vec::with_capacity(N);
        for _ in 0..N {
            let t0 = Instant::now();
            let Ok(mut surf) = metal.wrap_render_target(&drawable_sim, pixels, ColorType::BGRA8888)
            else {
                panic!("wrap failed");
            };
            surf.canvas().clear(Color::TRANSPARENT);
            let _ = playback::render_tree_slice(
                &mut surf,
                &tree_a,
                Some(&idx_a),
                &fonts,
                &textures,
                &mut effects,
                &mut path_cache,
                &mut text_cache,
                &mut shadows,
                None,
                &empty_overrides,
                &empty_uniforms,
                None,
                None,
                None,
                scale,
                pixels,
                0.0,
            );
            assert!(metal.direct_context.flush_submit_and_sync_cpu().is_ok());
            direct_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        // 2. Backing Full + PictureCache + Blit.
        let mut full_blit_ms = Vec::with_capacity(N);
        for _ in 0..N {
            let t0 = Instant::now();
            let Ok(mut surf) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888)
            else {
                panic!("wrap failed");
            };
            pic_cache.begin_frame();
            surf.canvas().clear(Color::TRANSPARENT);
            let _ = playback::render_tree_slice(
                &mut surf,
                &tree_a,
                Some(&idx_a),
                &fonts,
                &textures,
                &mut effects,
                &mut path_cache,
                &mut text_cache,
                &mut shadows,
                Some(&mut pic_cache),
                &empty_overrides,
                &empty_uniforms,
                None,
                None,
                None,
                scale,
                pixels,
                0.0,
            );
            assert!(metal.direct_context.flush_and_submit().is_ok());
            drop(surf);
            blit_sync(&metal, &backing, &drawable_sim);
            full_blit_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        // 3. Backing Partial (top BoardHeader only, culling 12 rows + bottom BackdropMaterial) + Blit.
        let mut partial_blit_ms = Vec::with_capacity(N);
        let mut last_partial_stats = RenderStats::default();
        for i in 0..N {
            let color = if i % 2 == 0 {
                [235, 80, 95, 255]
            } else {
                [40, 210, 130, 255]
            };
            let tree = build_scene(2 + i as u64, color);
            let idx = crate::build_picture_index(&tree);
            let t0 = Instant::now();
            let Ok(mut surf) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888)
            else {
                panic!("wrap failed");
            };
            pic_cache.begin_frame();
            let saved = surf.canvas().save();
            surf.canvas().clip_rect(header_sk, ClipOp::Intersect, false);
            surf.canvas().clear(Color::TRANSPARENT);
            let out = playback::render_tree_slice(
                &mut surf,
                &tree,
                Some(&idx),
                &fonts,
                &textures,
                &mut effects,
                &mut path_cache,
                &mut text_cache,
                &mut shadows,
                Some(&mut pic_cache),
                &empty_overrides,
                &empty_uniforms,
                None,
                header_logical,
                Some(&bounds_a),
                scale,
                pixels,
                0.0,
            );
            surf.canvas().restore_to_count(saved);
            last_partial_stats = out.stats;
            assert!(metal.direct_context.flush_and_submit().is_ok());
            drop(surf);
            blit_sync(&metal, &backing, &drawable_sim);
            partial_blit_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        let mut blit_only_ms = Vec::with_capacity(N);
        for _ in 0..N {
            let t0 = Instant::now();
            blit_sync(&metal, &backing, &drawable_sim);
            blit_only_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }

        let p50 = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        let p95 = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[(v.len() * 95) / 100]
        };

        assert_eq!(last_partial_stats.backdrop_passes, 0);
        assert!(last_partial_stats.layers_culled >= 13);
        let _ = (
            p50(&mut direct_ms),
            p95(&mut direct_ms),
            p50(&mut full_blit_ms),
            p95(&mut full_blit_ms),
            p50(&mut partial_blit_ms),
            p95(&mut partial_blit_ms),
            p50(&mut blit_only_ms),
            p95(&mut blit_only_ms),
        );
    }

    #[test]
    fn init_gpu_warms_metal_context_while_headless_stays_cpu_only() {
        let Ok(headless) =
            Rasterizer::headless(crate::RasterOptions::default(), FontLibrary::new())
        else {
            panic!("headless rasterizer failed");
        };
        assert!(
            headless
                .device
                .as_ref()
                .is_some_and(|dev| dev.gpu.borrow().is_none())
        );

        let Ok(mut raster) =
            Rasterizer::create(crate::RasterOptions::default(), FontLibrary::new())
        else {
            panic!("create rasterizer failed");
        };
        assert!(raster.device.is_none());
        if let Err(status) = raster.init_gpu() {
            panic!("init_gpu failed: {status:?}");
        }
        assert!(
            raster
                .device
                .as_ref()
                .is_some_and(|dev| dev.gpu.borrow().is_some())
        );
        // Calling init_gpu a second time is idempotent.
        assert!(raster.init_gpu().is_ok());
    }

    fn render_pipeline_cache_probe_scene(cache_dir: &Path) -> PipelineCacheStats {
        let Ok(mut metal) = MetalContext::new(Some(cache_dir)) else {
            panic!("failed to create MetalContext with persistent cache");
        };
        let pixels = PixelSize::new(128, 128);
        let Ok(backing) = metal.create_backing_texture(pixels) else {
            panic!("failed to allocate Metal backing texture");
        };
        let Ok(mut surface) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888)
        else {
            panic!("failed to wrap Ganesh Metal render target");
        };
        let canvas = surface.canvas();
        canvas.clear(Color::from_argb(255, 24, 28, 36));

        let mut rrect_paint = Paint::default();
        rrect_paint.set_anti_alias(true);
        rrect_paint.set_color(Color::from_argb(255, 59, 130, 246));
        let rrect =
            skia_safe::RRect::new_rect_xy(Rect::from_xywh(12.0, 12.0, 104.0, 104.0), 18.0, 18.0);
        canvas.draw_rrect(rrect, &rrect_paint);

        let mut blur_paint = Paint::default();
        blur_paint.set_anti_alias(true);
        blur_paint.set_color(Color::from_argb(180, 255, 255, 255));
        if let Some(filter) = skia_safe::image_filters::blur((4.0, 4.0), None, None, None) {
            blur_paint.set_image_filter(filter);
        }
        canvas.draw_circle((64.0, 64.0), 28.0, &blur_paint);

        let sksl = r#"
            half4 main(float2 p) {
                float2 uv = p / 128.0;
                return half4(uv.x, uv.y, 0.5, 1.0);
            }
        "#;
        if let Ok(effect) = skia_safe::RuntimeEffect::make_for_shader(sksl, None)
            && let Some(shader) = effect.make_shader(skia_safe::Data::new_empty(), &[], None)
        {
            let mut fx_paint = Paint::default();
            fx_paint.set_shader(shader);
            canvas.draw_rect(Rect::from_xywh(20.0, 72.0, 88.0, 36.0), &fx_paint);
        }

        let _ = metal.direct_context.flush_submit_and_sync_cpu();
        drop(surface);
        metal.flush_pipeline_cache_writes();
        let Some(stats) = metal.pipeline_cache_stats() else {
            panic!("expected MetalContext persistent cache stats");
        };
        drop(metal);
        stats
    }

    #[test]
    #[ignore = "child process helper invoked by metal_persistent_cache_survives_process_restart"]
    fn metal_persistent_cache_child_process_helper() {
        let Some(dir) = std::env::var_os("TEST_METAL_PCACHE_DIR") else {
            panic!("TEST_METAL_PCACHE_DIR must be set");
        };
        let stats = render_pipeline_cache_probe_scene(Path::new(&dir));
        assert!(
            stats.loads > 0 && stats.hits > 0 && stats.disk_hits > 0,
            "expected cross-process Metal PersistentCache disk hits, got {stats:?}"
        );
    }

    #[test]
    fn metal_persistent_cache_survives_process_restart() {
        let dir =
            std::env::temp_dir().join(format!("impasto-metal-pcache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = render_pipeline_cache_probe_scene(&dir);
        assert!(
            first.stores > 0,
            "expected first Ganesh Metal render to store shader entries, got {first:?}"
        );

        let Ok(exe) = std::env::current_exe() else {
            panic!("current_exe failed");
        };
        let Ok(output) = std::process::Command::new(exe)
            .arg("--exact")
            .arg("metal::tests::metal_persistent_cache_child_process_helper")
            .arg("--ignored")
            .arg("--nocapture")
            .env("TEST_METAL_PCACHE_DIR", &dir)
            .output()
        else {
            panic!("failed to spawn child process");
        };
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            output.status.success(),
            "child process failed: status={:?}\nstdout={}\nstderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }

    #[test]
    fn metal_gpu_timing_captures_skia_render_and_blit_passes() {
        let Ok(mut metal) = MetalContext::new(None) else {
            return;
        };
        let pixels = PixelSize::new(256, 256);
        let Ok(backing) = metal.create_backing_texture(pixels) else {
            panic!("backing alloc failed");
        };
        let Ok(dst) = metal.create_backing_texture(pixels) else {
            panic!("dst alloc failed");
        };

        let guard = TimingCaptureGuard::start(&metal.command_tracker);
        let Ok(mut surf) = metal.wrap_render_target(&backing, pixels, ColorType::BGRA8888) else {
            panic!("wrap failed");
        };
        surf.canvas().clear(Color::from_argb(255, 24, 32, 48));
        let mut paint = Paint::default();
        paint.set_color(Color::from_argb(255, 220, 80, 90));
        surf.canvas()
            .draw_rect(Rect::from_xywh(16.0, 16.0, 180.0, 140.0), &paint);
        assert!(metal.direct_context.flush_and_submit().is_ok());
        drop(surf);
        let skia_cmds = guard.finish();
        assert!(
            !skia_cmds.is_empty(),
            "ObservedCommandQueue must capture Skia Ganesh command buffer(s)"
        );

        let Some(blit_cmd) = metal.queue.commandBuffer() else {
            panic!("blit cmd alloc failed");
        };
        let Some(blit) = blit_cmd.blitCommandEncoder() else {
            panic!("blit encoder failed");
        };
        let origin = MTLOrigin { x: 0, y: 0, z: 0 };
        let size = MTLSize {
            width: pixels.width as usize,
            height: pixels.height as usize,
            depth: 1,
        };
        #[expect(
            unsafe_code,
            reason = "test blit between matched private BGRA8 textures"
        )]
        // SAFETY: matched 256x256 BGRA8Unorm private textures on `metal.device`.
        unsafe {
            blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                &backing, 0, 0, origin, size, &dst, 0, 0, origin,
            );
        }
        blit.endEncoding();
        blit_cmd.commit();

        let passes = build_tracked_passes(
            skia_cmds,
            Some((GpuPassKind::Copy, SendCommandBuffer(blit_cmd))),
            1,
        );
        let update = collect_gpu_timing(
            GpuSample {
                frame_id: 42,
                device_generation: 7,
                status: GpuTimingStatus::Pending,
            },
            passes,
        );
        assert_eq!(update.sample.frame_id, 42);
        assert_eq!(update.sample.device_generation, 7);
        assert_eq!(update.sample.status, GpuTimingStatus::Ready);
        let Some(timing) = update.timing else {
            panic!("expected Some(GpuFrameTiming)");
        };
        assert!(
            timing.frame_span_us > 0.0,
            "expected non-zero GPU frame span: {timing:?}"
        );
        assert!(
            timing.passes_sum_us > 0.0,
            "expected non-zero GPU pass sum: {timing:?}"
        );
        assert!(
            timing
                .passes
                .iter()
                .any(|p| p.kind == GpuPassKind::Main && p.duration_us > 0.0),
            "expected timed Main pass from Skia CB: {timing:?}"
        );
        assert!(
            timing
                .passes
                .iter()
                .any(|p| p.kind == GpuPassKind::Copy && p.duration_us > 0.0),
            "expected timed Copy pass from blit CB: {timing:?}"
        );
    }
}

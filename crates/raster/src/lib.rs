//! wgpu raster and Parley typography for [`engine::scene::LayerTree`].

#[cfg(target_os = "android")]
mod android_vulkan;
#[cfg(any(target_os = "android", test))]
#[path = "android_vulkan/retirement.rs"]
mod android_vulkan_retirement;
mod arena;
mod atlas;
mod batch;
mod cache;
mod color;
mod compiler;
mod compositor;
mod compositor_tracks;
mod compute_blur;
mod damage;
mod fonts;
mod fringe;
mod gpu;
mod gpu_view;
mod image_upload;
mod inline_image;
mod pipeline_disk_cache;
mod pipelines;
mod prepare;
mod profiler;
mod runtime_effect;
mod shaper;
mod status;
mod submission;
mod text_index;
mod textures;

pub use compositor::RenderStats;
pub use damage::{DamageRect, PARTIAL_REDRAW_MAX_FRACTION};
pub use fonts::{FontLibrary, ShapeStats};
pub use gpu_view::{GpuContext, GpuViewError, GpuViewFormat, GpuViewId, GpuViewProducer};
pub use image_upload::ImageUploadStats;
pub use profiler::{
    GpuFrameTiming, GpuPassKind, GpuPassSource, GpuPassTiming, GpuSample, GpuTimingStatus,
    GpuTimingUpdate,
};
pub use runtime_effect::EffectFailure;
pub use shaper::ParleyShaper;
pub use status::{RasterBackend, RasterOptions, Status, ValidationMode};
pub use wgpu;

/// Bundled Apache-2.0 Roboto Regular face registered under the `"Sans"` family.
pub const DEFAULT_SANS_FONT: &[u8] = include_bytes!("../assets/fonts/Sans.ttf");

/// Drawable size in physical pixels. A zero axis means the size is unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelSize {
    pub width: u32,
    pub height: u32,
}

impl PixelSize {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub fn is_usable(&self) -> bool {
        self.width > 0 && self.height > 0
    }
}

/// RGBA pixels borrowed until [`crate::Rasterizer::submit_layers`] returns.
pub struct ImagePixels<'a> {
    /// Oriented source dimensions before downsampling, when available.
    pub original_size: Option<[u32; 2]>,
    pub geometry: impasto::FrameGeometry,
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
}

#[cfg(any(target_os = "ios", target_os = "macos"))]
mod metal;
mod surface;

pub use atlas::AtlasStats;
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use metal::MetalSliceBatch;
pub use surface::{HeadlessTarget, RawSurfaceHandle, WgpuSurface};
pub use textures::{GpuImage, StagedUpload, TextureFactory, UploadBatch};

use rustc_hash::FxHashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use engine::scene::{LayerId, LayerTree, PictureId};

use compiler::CompiledPicture;
use compositor::{Compositor, Scene};
use gpu::Gpu;
use profiler::{Capture, GpuProfiler};
use textures::TextureStore;

static NEXT_DEVICE: AtomicU64 = AtomicU64::new(1);

/// Counts from scene submission and the most recent encoding.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SubmitStats {
    pub delta_applied: bool,
    pub picture_rebuilt: u32,
    pub picture_reused: u32,
    pub picture_workers: u32,
    pub damage: DamageRect,
    pub layer_count: u32,
    pub picture_prepare: Duration,
    pub glyph_prepare: Duration,
    pub compose: Duration,
    pub encode: Duration,
    pub flush: Duration,
    pub queue_submit: Duration,
    pub submit_done: Option<Instant>,
    pub acquire: Duration,
    pub surface_present: Duration,
    pub pictures: u32,
    pub textures: u32,
    pub atlas: AtlasStats,
    pub image_upload: ImageUploadStats,
    pub render: RenderStats,
}

#[derive(Clone, Debug)]
pub struct SubmitInfo {
    pub stats: SubmitStats,
    pub platform_views: Arc<[u64]>,
}

pub struct Rasterizer {
    options: RasterOptions,
    fonts: FontLibrary,
    gpu_views: gpu_view::GpuViews,
    render_time_ms: f64,
    first_render_ms: Option<f64>,
    device: Option<DeviceState>,
    frame: Option<Frame>,
    submission_scratch: submission::SubmissionScratch,
    stats: SubmitStats,
    reuse_pictures: bool,
    parallel_prepare: bool,
    resources_ready: Option<Arc<dyn Fn() + Send + Sync>>,
    resource_prepare_deadline: Option<Instant>,
    late_acquire: bool,
    pipeline_cache_dir: Option<std::path::PathBuf>,
    prepared_buffers: u32,
    prepared_mesh_bytes: u64,
    gpu_frame: Option<u64>,
    gpu_sample: GpuSample,
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    frame_number: u64,
}

struct DeviceState {
    gpu: Gpu,
    generation: u64,
    compositor: Compositor,
    profiler: Option<GpuProfiler>,
    textures: TextureStore,
}

#[derive(Default)]
struct FrameWork {
    capture: Option<Capture>,
    producers: Vec<wgpu::CommandBuffer>,
    encode_elapsed: Duration,
    prepare_elapsed: Duration,
}

struct PreparedSurfaceFrame {
    work: FrameWork,
    output: compositor::PreparedOutput,
    uploads: FrameUploads,
}

struct FrameUploads {
    atlas: AtlasStats,
    prelude: Option<wgpu::CommandBuffer>,
    elapsed: Duration,
}

impl FrameUploads {
    fn flush(compositor: &mut Compositor, gpu: &Gpu) -> Result<Self, Status> {
        let started = Instant::now();
        let _span = tracing::debug_span!(target: "impasto::render", "flush_arena").entered();
        let (atlas, prelude) = compositor.flush(gpu)?;
        Ok(Self {
            atlas,
            prelude,
            elapsed: started.elapsed(),
        })
    }
}

struct Frame {
    tree: Arc<LayerTree>,
    order: Vec<LayerId>,
    sibling_tails: Vec<LayerId>,
    sampled_layers: FxHashMap<LayerId, engine::scene::Layer>,
    scale: f32,
    pictures: FxHashMap<PictureId, Arc<CompiledPicture>>,
    views: Arc<[u64]>,
    gpu_view_requests: gpu_view::Requests,
    shader_uniforms: runtime_effect::ShaderUniformOverrides,
    damage: DamageRect,
    complex_damage: bool,
    // Layers that require a full replay disable partial redraw. Otherwise keep
    // the number of pictures that block it so a replacement can update it in place.
    partial_redraw_blockers: Option<usize>,
    has_images: bool,
    has_glyphs: bool,
    revision: u64,
    previous_revision: u64,
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    slices: Vec<HashSet<LayerId>>,
}

impl Rasterizer {
    /// Defers adapter selection until the first surface is attached.
    pub fn create(options: RasterOptions, fonts: FontLibrary) -> Result<Self, Status> {
        Ok(Self {
            options,
            fonts,
            gpu_views: gpu_view::GpuViews::default(),
            render_time_ms: 0.0,
            first_render_ms: None,
            device: None,
            frame: None,
            submission_scratch: submission::SubmissionScratch::default(),
            stats: SubmitStats::default(),
            reuse_pictures: false,
            parallel_prepare: std::env::var("IMPASTO_PARALLEL_PREPARE").as_deref() != Ok("0"),
            resources_ready: None,
            resource_prepare_deadline: None,
            late_acquire: std::env::var("IMPASTO_LATE_ACQUIRE").as_deref() != Ok("0"),
            pipeline_cache_dir: None,
            prepared_buffers: 0,
            prepared_mesh_bytes: 0,
            gpu_frame: None,
            gpu_sample: GpuSample::default(),
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            frame_number: 0,
        })
    }

    pub fn headless(options: RasterOptions, fonts: FontLibrary) -> Result<Self, Status> {
        let mut raster = Self::create(options, fonts)?;
        let mut last = Status::NotReady;
        for backend in raster.backends() {
            match Gpu::request(Gpu::instance(backend), backend, options, None, None).and_then(
                |gpu| {
                    let generation = NEXT_DEVICE.fetch_add(1, Ordering::Relaxed);
                    Self::new_device(gpu, generation, None)
                },
            ) {
                Ok(device) => {
                    raster.device = Some(device);
                    return Ok(raster);
                }
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    fn backends(&self) -> impl Iterator<Item = RasterBackend> + use<> {
        self.options
            .backend
            .into_iter()
            .chain(RasterBackend::candidates().iter().copied().filter({
                let automatic = self.options.backend.is_none();
                move |_| automatic
            }))
    }

    fn new_device(
        gpu: Gpu,
        generation: u64,
        surface: Option<wgpu::TextureFormat>,
    ) -> Result<DeviceState, Status> {
        let compositor = gpu.validation(|| Compositor::new(&gpu, surface))?;
        let textures = TextureStore::new(generation);
        Ok(DeviceState {
            gpu,
            generation,
            compositor,
            profiler: None,
            textures,
        })
    }

    /// Selects an app-private Vulkan pipeline cache directory before surface attachment.
    ///
    /// # Safety
    ///
    /// The directory must be writable solely by the host application and its
    /// files must come from this application. Android's Context.getCacheDir meets this contract.
    #[expect(
        unsafe_code,
        reason = "wgpu startup trusts opaque data produced by the application"
    )]
    pub unsafe fn set_pipeline_cache_directory(&mut self, directory: std::path::PathBuf) {
        self.pipeline_cache_dir = Some(directory);
    }

    /// Configures timestamp capability before the first device is created.
    pub fn enable_gpu_timing(&mut self) {
        self.options.enable_gpu_timing = true;
    }

    /// Registers a same-device view producer on the Raster queue.
    ///
    /// # Errors
    /// Fails if this producer ID is in use or producer capacity is exhausted.
    pub fn register_gpu_view(
        &mut self,
        id: GpuViewId,
        producer: impl GpuViewProducer,
    ) -> Result<(), GpuViewError> {
        self.gpu_views.register(id, producer)?;
        self.invalidate_pictures();
        Ok(())
    }

    /// Reports whether the submitted scene references a registered same-device producer.
    pub fn has_registered_gpu_views_in_scene(&self) -> bool {
        self.frame
            .as_ref()
            .is_some_and(|frame| !frame.gpu_view_requests.is_empty())
    }

    /// Updates the target timestamp used by runtime effects and native producers.
    pub fn set_render_time_ms(&mut self, target_ms: f64) {
        if target_ms.is_finite() && target_ms >= 0.0 {
            let first = *self.first_render_ms.get_or_insert(target_ms);
            self.render_time_ms = target_ms.max(first).max(self.render_time_ms);
        }
    }

    /// Reads new shader diagnostics from the current device once.
    pub fn take_effect_failures(&mut self) -> Vec<EffectFailure> {
        self.device
            .as_mut()
            .map_or_else(Vec::new, |device| device.compositor.take_effect_failures())
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "WGSL accepts a single-precision relative clock"
    )]
    fn render_gpu_views(
        &mut self,
        capture: Option<&mut Capture>,
    ) -> Result<Vec<wgpu::CommandBuffer>, Status> {
        let device = self.device.as_mut().ok_or(Status::NotReady)?;
        let frame = self.frame.as_ref().ok_or(Status::NotReady)?;
        let time = self.render_time_ms;
        device.compositor.effect_seconds = self.first_render_ms.map_or(0.0, |start| {
            ((time - start) / 1000.0).min(f64::from(f32::MAX)) as f32
        });
        let mut commands = Vec::new();
        if !frame.gpu_view_requests.is_empty() || device.textures.has_gpu_views() {
            device.gpu.check_async_health()?;
            let views = self.gpu_views.render(
                &device.gpu,
                device.generation,
                &frame.gpu_view_requests,
                time,
                capture,
                &mut commands,
            );
            device.textures.set_gpu_views(views);
        }
        Ok(commands)
    }

    fn discard_device(&mut self) {
        self.gpu_views.device_lost();
        self.device = None;
        self.frame = None;
        self.invalidate_pictures();
    }

    /// Arms one present attempt. With no ID the attempt skips GPU queries.
    pub fn begin_gpu_frame(&mut self, frame_id: Option<u64>) {
        self.gpu_frame = frame_id;
        self.gpu_sample = GpuSample::default();
        self.stats.acquire = Duration::ZERO;
        self.stats.surface_present = Duration::ZERO;
        self.stats.submit_done = None;
    }

    pub fn gpu_sample(&self) -> GpuSample {
        self.gpu_sample
    }

    pub fn gpu_timings_pending(&self) -> bool {
        self.device
            .as_ref()
            .and_then(|device| device.profiler.as_ref())
            .is_some_and(GpuProfiler::has_pending)
    }

    pub fn drain_gpu_timings(&mut self) -> Vec<GpuTimingUpdate> {
        let Some(device) = self.device.as_mut() else {
            return Vec::new();
        };
        device
            .profiler
            .as_mut()
            .map_or_else(Vec::new, |profiler| profiler.drain(&device.gpu))
    }

    /// Completes pending samples as stale before the host replaces the device.
    pub fn retire_gpu_timings(&mut self) -> Vec<GpuTimingUpdate> {
        self.device
            .as_mut()
            .and_then(|device| device.profiler.take())
            .map_or_else(Vec::new, |mut profiler| profiler.retire())
    }

    fn begin_gpu_capture(&mut self) -> Option<Capture> {
        let frame_id = self.gpu_frame.take()?;
        let device = self.device.as_mut()?;
        let sample = GpuSample {
            frame_id,
            device_generation: device.generation,
            status: GpuTimingStatus::Unsupported,
        };
        self.gpu_sample = sample;
        if device.gpu.caps.has_timestamp_query && device.profiler.is_none() {
            match device.gpu.validation(|| Ok(GpuProfiler::new(&device.gpu))) {
                Ok(profiler) => device.profiler = profiler,
                Err(_) => {
                    self.gpu_sample.status = GpuTimingStatus::ReadbackFailed;
                    return None;
                }
            }
        }
        let profiler = device.profiler.as_ref()?;
        self.gpu_sample.status = GpuTimingStatus::DroppedSlotFull;
        let capture = profiler.begin(sample)?;
        self.gpu_sample.status = GpuTimingStatus::ReadbackFailed;
        Some(capture)
    }

    fn finish_render_stats(&mut self, mut stats: RenderStats) {
        stats.buffers_created += std::mem::take(&mut self.prepared_buffers);
        stats.mesh_upload_bytes += std::mem::take(&mut self.prepared_mesh_bytes);
        self.stats.render = stats;
    }

    pub fn texture_factory(&self) -> Option<TextureFactory> {
        let device = self.device.as_ref()?;
        (!device.gpu.is_lost()).then(|| TextureFactory::new(&device.gpu, device.generation))
    }

    pub fn update_texture_geometry(
        &mut self,
        source: &str,
        geometry: impasto::FrameGeometry,
    ) -> bool {
        self.device
            .as_mut()
            .is_some_and(|d| d.textures.update_geometry(source, geometry))
    }

    /// Installs another scene key for an already accounted producer texture.
    pub fn install_texture_alias(&mut self, source: &str, image: &GpuImage) {
        if let Some(device) = self.device.as_mut() {
            let mut shared = image.clone();
            shared.upload = ImageUploadStats::default();
            device.textures.install(source, shared);
        }
    }

    pub fn note_external_upload(&mut self, stats: ImageUploadStats) {
        if let Some(device) = self.device.as_mut() {
            device.textures.note_external_upload(stats);
        }
    }

    pub fn note_external_rejection(&mut self) {
        if let Some(device) = self.device.as_mut() {
            device.textures.note_external_rejection();
        }
    }

    pub fn install_uploaded(&mut self, source: &str, image: &GpuImage) {
        if let Some(device) = self.device.as_mut() {
            device.textures.install(source, image.clone());
        }
    }

    pub fn forget_texture(&mut self, source: &str) {
        if let Some(device) = self.device.as_mut() {
            device.textures.forget(source);
            device.compositor.evict_images(device.textures.evictions());
        }
    }

    /// Clears the working image cache when the host changes decode scale.
    /// The installed frame keeps using its previous textures until resubmission.
    pub fn invalidate_textures(&mut self) {
        if let Some(device) = self.device.as_mut() {
            device.textures.clear();
            device.compositor.evict_images(device.textures.evictions());
        }
    }

    /// The next submit compiles a new scene stream. The installed frame remains presentable.
    pub fn invalidate_pictures(&mut self) {
        self.reuse_pictures = false;
    }

    /// Installs a thread-safe wake callback for completed CPU resource jobs.
    pub fn set_resource_wake(&mut self, notify: impl Fn() + Send + Sync + 'static) {
        self.resources_ready = Some(Arc::new(notify));
    }

    /// Limits synchronous resource preparation before encoding and submission.
    pub fn set_resource_prepare_deadline(&mut self, deadline: Option<Instant>) {
        self.resource_prepare_deadline = deadline;
    }

    /// Supplies the current target size. Clearing it cancels scene preparation.
    pub fn set_resource_viewport(&mut self, pixels: Option<PixelSize>) {
        if let Some(device) = self.device.as_mut() {
            device.compositor.note_viewport(
                pixels
                    .filter(PixelSize::is_usable)
                    .map(|size| [size.width, size.height]),
            );
        }
    }

    /// Takes completed work belonging to the current drawable and scene.
    pub fn collect_resources(&mut self) -> bool {
        let (Some(device), Some(frame)) = (self.device.as_mut(), self.frame.as_mut()) else {
            return false;
        };
        if device.gpu.is_lost() || !device.compositor.collect_resources() {
            return false;
        }
        frame.damage = DamageRect::Full;
        true
    }

    pub fn trim(&mut self) {
        self.invalidate_pictures();
        if let Some(device) = self.device.as_mut() {
            device.textures.discard_pending();
            device.textures.clear();
            drop(device.textures.evictions());
            device.compositor.trim();
        }
        self.fonts.sweep();
    }

    pub fn submit_stats(&self) -> SubmitStats {
        self.stats
    }

    pub fn platform_views(&self) -> &[u64] {
        self.frame.as_ref().map_or(&[], |frame| &frame.views)
    }

    fn encode_and_submit(
        &mut self,
        target: &wgpu::TextureView,
        format: impl Into<compositor::OutputFormat>,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        self.encode_retained(target, format, pixels, None)
    }

    fn encode_retained(
        &mut self,
        target: &wgpu::TextureView,
        format: impl Into<compositor::OutputFormat>,
        pixels: PixelSize,
        damage: Option<[u32; 4]>,
    ) -> Result<(), Status> {
        let mut capture = self.begin_gpu_capture();
        let producers = self.render_gpu_views(capture.as_mut())?;
        let work = FrameWork {
            capture,
            producers,
            ..FrameWork::default()
        };
        let wake = self
            .parallel_prepare
            .then(|| self.resources_ready.clone())
            .flatten();
        let deadline = self.resource_prepare_deadline;
        self.submit_frame(work, None, |compositor, gpu, scene, capture| {
            surface::check_size(gpu, pixels)?;
            compositor.begin_frame(gpu, wake.as_ref(), deadline)?;
            compositor.encode(
                gpu,
                scene,
                target,
                format,
                [pixels.width, pixels.height],
                damage,
                capture.map(|capture| (capture, None)),
            )
        })
    }

    fn prepare_surface_frame(
        &mut self,
        format: compositor::OutputFormat,
        pixels: PixelSize,
        damage: Option<[u32; 4]>,
    ) -> Result<PreparedSurfaceFrame, Status> {
        let mut capture = self.begin_gpu_capture();
        let producers = self.render_gpu_views(capture.as_mut())?;
        let started = Instant::now();
        let device = self.device.as_mut().ok_or(Status::NotReady)?;
        let frame = self.frame.as_ref().ok_or(Status::NotReady)?;
        surface::check_size(&device.gpu, pixels)?;
        device.compositor.begin_frame(
            &device.gpu,
            self.resources_ready
                .as_ref()
                .filter(|_| self.parallel_prepare),
            self.resource_prepare_deadline,
        )?;
        let encode_started = Instant::now();
        let _span = tracing::debug_span!(target: "impasto::render", "encode").entered();
        let output = device
            .gpu
            .hot_validation(|| {
                device.compositor.prepare_surface(
                    &device.gpu,
                    frame.scene(&self.fonts, &device.textures, None),
                    format,
                    [pixels.width, pixels.height],
                    damage,
                    capture.as_mut(),
                )
            })
            .inspect_err(|_| device.compositor.discard_frame())?;
        let encode_elapsed = encode_started.elapsed();
        self.stats.encode = encode_elapsed;
        let uploads = device
            .gpu
            .hot_validation(|| FrameUploads::flush(&mut device.compositor, &device.gpu))
            .inspect_err(|_| device.compositor.discard_frame())?;
        Ok(PreparedSurfaceFrame {
            output,
            uploads,
            work: FrameWork {
                capture,
                producers,
                encode_elapsed,
                prepare_elapsed: started.elapsed(),
            },
        })
    }

    fn submit_surface_frame(
        &mut self,
        target: &wgpu::TextureView,
        prepared: PreparedSurfaceFrame,
    ) -> Result<(), Status> {
        self.submit_frame(
            prepared.work,
            Some(prepared.uploads),
            |compositor, _, _, _| Ok(prepared.output.finish(target, compositor)),
        )
    }

    fn submit_frame(
        &mut self,
        work: FrameWork,
        uploads: Option<FrameUploads>,
        encode: impl FnOnce(
            &mut Compositor,
            &Gpu,
            Scene<'_>,
            Option<&mut Capture>,
        ) -> Result<wgpu::CommandEncoder, Status>,
    ) -> Result<(), Status> {
        let FrameWork {
            mut capture,
            producers,
            prepare_elapsed,
            encode_elapsed,
        } = work;
        let started = Instant::now();
        let _compose = tracing::debug_span!(target: "impasto::render", "compose").entered();
        let device = self.device.as_mut().ok_or(Status::NotReady)?;
        let gpu = &device.gpu;
        let generation = device.generation;
        let compositor = &mut device.compositor;
        let textures = &mut device.textures;
        let (atlas, encode, flush, submit_done, queue_submit, pending_data) = gpu
            .hot_validation(|| {
                let stage = Instant::now();
                let command = {
                    let _span = tracing::debug_span!(target: "impasto::render", "encode").entered();
                    let frame = self.frame.as_ref().ok_or(Status::NotReady)?;
                    let scene = frame.scene(&self.fonts, textures, None);
                    let mut tail = encode(compositor, gpu, scene, capture.as_mut())?;
                    if gpu.backend != RasterBackend::Metal
                        && let Some(capture) = &capture
                    {
                        capture.resolve(&mut tail);
                    }
                    tail.finish()
                };
                let encode = encode_elapsed + stage.elapsed();
                let FrameUploads {
                    atlas,
                    prelude,
                    elapsed: flush,
                } = match uploads {
                    Some(uploads) => uploads,
                    None => FrameUploads::flush(compositor, gpu)?,
                };
                let pending = textures.take_pending(generation);
                let (pending_cmd, pending_data) = match pending {
                    Some(pending) => (Some(pending.command), Some(pending.data)),
                    None => (None, None),
                };
                let stage = Instant::now();
                {
                    let _span =
                        tracing::debug_span!(target: "impasto::render", "queue_submit").entered();
                    let index = gpu.submit(
                        pending_cmd
                            .into_iter()
                            .chain(producers)
                            .chain(prelude)
                            .chain([command]),
                    );
                    compositor.submitted(gpu, index);
                }
                let done = Instant::now();
                Ok((
                    atlas,
                    encode,
                    flush,
                    done,
                    done.duration_since(stage),
                    pending_data,
                ))
            })
            .inspect_err(|_| {
                compositor.discard_frame();
                textures.discard_pending();
            })?;
        if let Some(data) = pending_data {
            textures.publish_pending_data(data);
        }
        if let (Some(profiler), Some(capture)) = (&mut device.profiler, capture) {
            self.gpu_sample = profiler.submitted(gpu, capture);
        }
        self.stats.atlas = atlas;
        self.stats.encode = encode;
        self.stats.flush = flush;
        self.stats.queue_submit = queue_submit;
        self.stats.submit_done = Some(submit_done);
        let render = compositor.render_stats();
        self.finish_render_stats(render);
        self.stats.compose = prepare_elapsed + started.elapsed();
        Ok(())
    }
}

impl Frame {
    fn scene<'a>(
        &'a self,
        fonts: &'a FontLibrary,
        textures: &'a TextureStore,
        slice: Option<&'a HashSet<LayerId>>,
    ) -> Scene<'a> {
        Scene {
            tree: &self.tree,
            sibling_tails: &self.sibling_tails,
            sampled_layers: &self.sampled_layers,
            pictures: &self.pictures,
            fonts,
            textures,
            shader_uniforms: &self.shader_uniforms,
            scale: self.scale,
            slice,
            may_read_root: self.complex_damage,
            allows_partial_redraw: self.partial_redraw_blockers == Some(0),
        }
    }
}

#[cfg(test)]
mod tests;

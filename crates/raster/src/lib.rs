//! Skia-backed 2D rasterizer and SkParagraph typography for [`engine::scene::LayerTree`].

#[cfg(target_os = "android")]
mod android_egl;
#[cfg(target_os = "android")]
mod android_vulkan;
mod canvas2d;
mod color;
mod damage;
mod fonts;
mod geometry;
mod gpu_view;
mod inline_image;
#[cfg(any(target_os = "ios", target_os = "macos"))]
mod metal;
mod picture_cache;
mod pipeline_cache;
mod playback;
mod profiler;
mod retire;
mod runtime_effect;
mod shaper;
mod status;
mod surface;
mod textures;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use engine::scene::{
    Command, CompositorProgramRunner, CompositorSnapshot, Layer, LayerId, LayerTree, PictureId,
    SceneChanges, SceneDelta, apply_compositor_programs, compositor_layer_samples,
    image::{GPU_VIEW_TEXTURE_PREFIX, OFFSCREEN_TEXTURE_PREFIX, is_inline_source},
};
use rustc_hash::FxHashMap;
#[cfg(any(target_os = "ios", target_os = "macos"))]
use rustc_hash::FxHashSet;

pub use damage::{DamageRect, PARTIAL_REDRAW_MAX_FRACTION};
pub use fonts::{FontLibrary, ShapeStats};
pub use gpu_view::{GpuContext, GpuViewError, GpuViewFormat, GpuViewId, GpuViewProducer};
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use metal::{MetalOffscreenTarget, MetalSliceBatch};
pub use pipeline_cache::PipelineCacheStats;
pub use profiler::{
    GpuFrameTiming, GpuPassKind, GpuPassSource, GpuPassTiming, GpuSample, GpuTimingStatus,
    GpuTimingUpdate,
};
pub use runtime_effect::EffectFailure;
pub use shaper::SkiaShaper;
pub use status::{RasterBackend, RasterOptions, Status, ValidationMode};
pub use surface::{HeadlessTarget, RawSurfaceHandle, RenderSurface};
pub use textures::{GpuImage, ImageUploadStats, StagedUpload, TextureFactory, UploadBatch};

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

/// RGBA pixels borrowed until [`Rasterizer::submit_layers`] returns.
pub struct ImagePixels<'a> {
    /// Oriented source dimensions before downsampling, when available.
    pub original_size: Option<[u32; 2]>,
    pub geometry: impasto::FrameGeometry,
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
}

/// Glyph cache statistics reported to the host diagnostics hub.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AtlasStats {
    pub hits: u32,
    pub misses: u32,
    pub uploads: u32,
    pub upload_calls: u32,
    pub upload_bytes: u64,
    pub copy_pixels: u64,
    pub evictions: u32,
    pub region_reclaims: u32,
    pub prerasterized: u32,
    pub mask_raster: Duration,
    pub entries: usize,
    pub bytes: usize,
}

/// Why a frame fell back to full-surface rasterization instead of partial redraw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FullRedrawReason {
    #[default]
    None,
    FirstFrame,
    TopologyChange,
    EpochMismatch,
    RevisionMismatch,
    ResizeOrDeviceChange,
    AreaAboveThreshold,
    DynamicContent,
    PlatformViewSlices,
    UnboundedDamage,
    ShadowMode,
}

impl FullRedrawReason {
    pub fn as_str(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::FirstFrame => Some("first_frame"),
            Self::TopologyChange => Some("topology_change"),
            Self::EpochMismatch => Some("epoch_mismatch"),
            Self::RevisionMismatch => Some("revision_mismatch"),
            Self::ResizeOrDeviceChange => Some("resize_or_device_change"),
            Self::AreaAboveThreshold => Some("area_above_threshold"),
            Self::DynamicContent => Some("dynamic_content"),
            Self::PlatformViewSlices => Some("platform_view_slices"),
            Self::UnboundedDamage => Some("unbounded_damage"),
            Self::ShadowMode => Some("shadow_mode"),
        }
    }
}

/// CPU-side encoding counters from the last rendered frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RenderStats {
    pub draws: u32,
    pub passes: u32,
    pub main_passes: u32,
    pub canvas_msaa_passes: u32,
    pub clip_mask_passes: u32,
    pub clip_masks: u32,
    pub backdrop_passes: u32,
    pub shader_effect_passes: u32,
    pub resident_draws: u32,
    pub streamed_draws: u32,
    pub picture_cache_hits: u32,
    pub picture_cache_misses: u32,
    pub picture_cache_promotions: u32,
    pub picture_cache_evictions: u32,
    pub picture_cache_bytes: u64,
    pub picture_cache_peak_bytes: u64,
    pub promotion_alloc_bytes: u64,
    pub shadow_cache_bytes: u64,
    pub backing_texture_bytes: u64,
    pub pictures_replayed: u32,
    pub commands_replayed: u32,
    pub layers_culled: u32,
    pub full_redraw_reason: FullRedrawReason,
    pub pooled_texture_bytes: u64,
    pub buffers_created: u32,
    pub bind_groups_created: u32,
    pub vertex_bytes: u64,
    pub uniform_bytes: u64,
    pub stop_bytes: u64,
    pub extra_bytes: u64,
    pub mesh_upload_bytes: u64,
    pub atlas_upload_bytes: u64,
    pub offscreen_alloc_bytes: u64,
    pub offscreen_peak_bytes: u64,
    pub copy_pixels: u64,
    pub blur_pixels: u64,
    pub compute_passes: u32,
    pub offscreen_passes: u32,
    pub direct_present: bool,
    pub partial_redraw: bool,
    pub damage_area_pct: f32,
    pub transient_bytes: u64,
    pub synchronous_pipeline_compiles: u32,
    pub occluded_siblings: u32,
    pub unbounded_glyph_runs: u32,
}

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

static NEXT_DEVICE: AtomicU64 = AtomicU64::new(1);

pub(crate) enum GpuBackend {
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    Metal(metal::MetalContext),
    #[cfg(target_os = "android")]
    Vulkan(android_vulkan::VulkanContext),
    #[cfg(target_os = "android")]
    Gles(android_egl::EglContext),
    #[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
    #[expect(
        dead_code,
        reason = "placeholder backend variant on unsupported targets"
    )]
    Unsupported,
}

#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
pub(crate) fn configure_context_options(options: &mut skia_safe::gpu::ContextOptions) {
    // Explicit glyph atlas and runtime shader cache budgets aligned with platform memory tiers.
    #[cfg(any(target_os = "ios", target_os = "android"))]
    const GLYPH_ATLAS_MAX_BYTES: usize = 8 * 1024 * 1024;
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    const GLYPH_ATLAS_MAX_BYTES: usize = 16 * 1024 * 1024;

    options.glyph_cache_texture_maximum_bytes = GLYPH_ATLAS_MAX_BYTES;
    options.runtime_program_cache_size = 512;
}

#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
pub(crate) fn configure_direct_context(ctx: &mut skia_safe::gpu::DirectContext) {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    const RESOURCE_CACHE_LIMIT_BYTES: usize = 48 * 1024 * 1024;
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    const RESOURCE_CACHE_LIMIT_BYTES: usize = 128 * 1024 * 1024;

    ctx.set_resource_cache_limit(RESOURCE_CACHE_LIMIT_BYTES);
}

impl GpuBackend {
    fn direct_context(&mut self) -> Option<&mut skia_safe::gpu::DirectContext> {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => Some(&mut metal.direct_context),
            #[cfg(target_os = "android")]
            Self::Vulkan(vk) => Some(&mut vk.direct_context),
            #[cfg(target_os = "android")]
            Self::Gles(egl) => Some(&mut egl.direct_context),
            #[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
            Self::Unsupported => None,
        }
    }

    fn trim_gpu(&mut self) {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => {
                metal.direct_context.free_gpu_resources();
            }
            #[cfg(target_os = "android")]
            Self::Vulkan(vk) => {
                vk.direct_context.free_gpu_resources();
            }
            #[cfg(target_os = "android")]
            Self::Gles(egl) => egl.trim_gpu(),
            #[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
            Self::Unsupported => {}
        }
    }

    fn sync_idle(&mut self) {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => metal.sync_idle(),
            #[cfg(target_os = "android")]
            Self::Vulkan(vk) => vk.sync_idle(),
            #[cfg(target_os = "android")]
            Self::Gles(egl) => egl.sync_idle(),
            #[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
            Self::Unsupported => {}
        }
    }

    fn persist_pipeline_cache(&mut self) {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => metal.persist_pipeline_cache(),
            #[cfg(target_os = "android")]
            Self::Vulkan(vk) => vk.persist_pipeline_cache(),
            #[cfg(target_os = "android")]
            Self::Gles(egl) => egl.persist_pipeline_cache(),
            #[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
            Self::Unsupported => {}
        }
    }

    fn pipeline_cache_stats(&self) -> Option<PipelineCacheStats> {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => metal.pipeline_cache_stats(),
            #[cfg(target_os = "android")]
            Self::Vulkan(vk) => vk.pipeline_cache_stats(),
            #[cfg(target_os = "android")]
            Self::Gles(egl) => egl.pipeline_cache_stats(),
            #[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
            Self::Unsupported => None,
        }
    }

    fn flush_pipeline_cache_writes(&self) {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => metal.flush_pipeline_cache_writes(),
            #[cfg(target_os = "android")]
            Self::Vulkan(vk) => vk.flush_pipeline_cache_writes(),
            #[cfg(target_os = "android")]
            Self::Gles(egl) => egl.flush_pipeline_cache_writes(),
            #[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
            Self::Unsupported => {}
        }
    }
}

struct DeviceState {
    generation: u64,
    textures: textures::TextureCache,
    shadow_cache: RefCell<playback::ShadowCache>,
    picture_cache: RefCell<picture_cache::PictureCache>,
    offscreen_generations: HashMap<Arc<str>, (u64, u32, u32)>,
    /// GPU completion-driven retirement queue for external texture leases.
    retirements: retire::RetirementQueue,
    gpu: RefCell<Option<GpuBackend>>,
}

impl DeviceState {
    fn install_texture(&mut self, source: &str, image: GpuImage) {
        let submitted_seq = self.retirements.current_submitted_seq();
        self.textures.install(source, image, submitted_seq);
        self.flush_evicted_leases();
    }

    fn forget_texture(&mut self, source: &str) {
        self.textures.forget(source);
        self.flush_evicted_leases();
    }

    fn clear_textures(&mut self) {
        self.textures.clear();
        self.flush_evicted_leases();
    }

    fn flush_evicted_leases(&mut self) {
        let mut ready = self.retirements.poll();
        for (installed_after_seq, lease) in self.textures.take_retired_leases() {
            ready.extend(self.retirements.retire_lease(installed_after_seq, lease));
        }
        drop(ready);
    }

    #[cfg_attr(
        not(any(target_os = "ios", target_os = "macos", target_os = "android")),
        expect(
            dead_code,
            reason = "async frame completion is queried by Apple and Android GPU present paths"
        )
    )]
    fn needs_async_frame_completion(&self) -> bool {
        self.textures.has_external_leases() || self.retirements.has_pending()
    }

    #[cfg_attr(
        not(any(target_os = "ios", target_os = "macos", target_os = "android")),
        expect(
            dead_code,
            reason = "frame completion is invoked by Apple and Android GPU present paths"
        )
    )]
    fn finish_frame(&mut self, completion: retire::FrameCompletion) {
        let mut ready = self.retirements.on_frame_submitted(completion);
        for (installed_after_seq, lease) in self.textures.take_retired_leases() {
            ready.extend(self.retirements.retire_lease(installed_after_seq, lease));
        }
        drop(ready);
    }

    fn poll_retired_leases(&mut self) -> bool {
        self.flush_evicted_leases();
        self.retirements.has_pending()
    }
}

impl Drop for DeviceState {
    fn drop(&mut self) {
        if let Some(gpu) = self.gpu.get_mut().as_mut() {
            gpu.persist_pipeline_cache();
            gpu.sync_idle();
        }
        self.textures.clear();
        self.picture_cache.get_mut().clear();
        self.shadow_cache.get_mut().clear();
        self.offscreen_generations.clear();
        let evicted = self.textures.take_retired_leases();
        let retired = self.retirements.mark_all_completed();
        drop(evicted);
        drop(retired);
        *self.gpu.get_mut() = None;
    }
}

fn build_picture_index(tree: &LayerTree) -> FxHashMap<PictureId, usize> {
    let mut index = FxHashMap::with_capacity_and_hasher(tree.pictures.len(), Default::default());
    for (idx, picture) in tree.pictures.iter().enumerate() {
        index.insert(picture.id, idx);
    }
    index
}

struct Frame {
    tree: Arc<LayerTree>,
    picture_index: FxHashMap<PictureId, usize>,
    bounds: damage::LayerBoundsCache,
    scale: f32,
    views: Arc<[u64]>,
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    slices: Vec<FxHashSet<LayerId>>,
    previous_revision: u64,
    revision: u64,
    has_gpu_views: bool,
    has_animated_shaders: bool,
    logical_damage: damage::LogicalDamage,
    damage: DamageRect,
    full_redraw_reason: FullRedrawReason,
    compositor_overrides: HashMap<LayerId, Layer>,
    shader_uniform_overrides: HashMap<LayerId, Vec<(u8, f32)>>,
    program_runners: Vec<CompositorProgramRunner>,
}

pub struct Rasterizer {
    options: RasterOptions,
    fonts: FontLibrary,
    gpu_views: gpu_view::GpuViews,
    effects: runtime_effect::RuntimeEffectCache,
    path_cache: canvas2d::SkPathCache,
    text_cache: playback::TextPlaybackCache,
    device: Option<DeviceState>,
    frame: Option<Frame>,
    stats: SubmitStats,
    effect_failures: Vec<EffectFailure>,
    revision_counter: u64,
    texture_mutation_epoch: u64,
    gpu_frame: Option<u64>,
    gpu_sample: GpuSample,
    gpu_timing_sink: Option<Arc<dyn Fn(GpuTimingUpdate) + Send + Sync>>,
    gpu_timing_updates: Arc<std::sync::Mutex<std::collections::VecDeque<GpuTimingUpdate>>>,
    render_time_ms: f64,
    first_render_ms: Option<f64>,
    retirement_wakeup: Option<retire::Wakeup>,
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    pipeline_cache_dir: Option<std::path::PathBuf>,
}

#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
impl RenderSurface {
    pub(crate) fn device_generation(&self) -> u64 {
        self.device_id()
    }
}

impl Rasterizer {
    /// Defers graphics context initialization until the first surface is attached.
    pub fn create(options: RasterOptions, fonts: FontLibrary) -> Result<Self, Status> {
        Ok(Self {
            options,
            fonts,
            gpu_views: gpu_view::GpuViews::default(),
            effects: runtime_effect::RuntimeEffectCache::default(),
            path_cache: canvas2d::SkPathCache::default(),
            text_cache: playback::TextPlaybackCache::default(),
            device: None,
            frame: None,
            stats: SubmitStats::default(),
            effect_failures: Vec::new(),
            revision_counter: 0,
            texture_mutation_epoch: 1,
            gpu_frame: None,
            gpu_sample: GpuSample::default(),
            gpu_timing_sink: None,
            gpu_timing_updates: Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new())),
            render_time_ms: 0.0,
            first_render_ms: None,
            retirement_wakeup: None,
            #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
            pipeline_cache_dir: None,
        })
    }

    /// Creates a headless Skia CPU rasterizer for offscreen rendering and tests.
    pub fn headless(options: RasterOptions, fonts: FontLibrary) -> Result<Self, Status> {
        let mut raster = Self::create(options, fonts)?;
        raster.ensure_device();
        Ok(raster)
    }

    fn ensure_device(&mut self) -> u64 {
        if let Some(device) = self.device.as_ref() {
            return device.generation;
        }
        let generation = NEXT_DEVICE.fetch_add(1, Ordering::Relaxed);
        self.device = Some(DeviceState {
            generation,
            textures: textures::TextureCache::default(),
            shadow_cache: RefCell::new(playback::ShadowCache::default()),
            picture_cache: RefCell::new(picture_cache::PictureCache::default()),
            offscreen_generations: HashMap::new(),
            retirements: retire::RetirementQueue::new(
                self.retirement_wakeup.as_ref().map(Arc::clone),
            ),
            gpu: RefCell::new(None),
        });
        generation
    }

    /// Registers a wakeup callback invoked when background GPU frame completion
    /// frees retired external texture leases, so the raster queue can drain
    /// them without waiting for a subsequent `present()`.
    pub fn set_retirement_wakeup(&mut self, wakeup: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.retirement_wakeup = wakeup;
        if let Some(device) = self.device.as_mut() {
            device
                .retirements
                .set_wakeup(self.retirement_wakeup.as_ref().map(Arc::clone));
        }
    }

    /// Drains any retired external texture leases whose GPU frames have
    /// completed. Returns `true` if more retirements remain in flight.
    pub fn poll_retired_leases(&mut self) -> bool {
        self.device
            .as_mut()
            .is_some_and(DeviceState::poll_retired_leases)
    }

    pub fn options(&self) -> RasterOptions {
        self.options
    }

    /// Selects an app-private cache directory before surface attachment.
    ///
    /// # Safety
    ///
    /// The directory must be writable solely by the host application.
    #[expect(
        unsafe_code,
        reason = "retains the public cache-directory contract for embedders"
    )]
    pub unsafe fn set_pipeline_cache_directory(&mut self, directory: std::path::PathBuf) {
        #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
        {
            self.pipeline_cache_dir = Some(directory);
        }
        #[cfg(not(any(target_os = "ios", target_os = "macos", target_os = "android")))]
        {
            let _ = directory;
        }
    }

    pub fn enable_gpu_timing(&mut self) {
        self.options.enable_gpu_timing = true;
    }

    /// Installs a sink notified asynchronously from the GPU retirement thread
    /// whenever a frame's GPU timestamp sample finishes.
    pub fn set_gpu_timing_sink(
        &mut self,
        sink: Option<Arc<dyn Fn(GpuTimingUpdate) + Send + Sync>>,
    ) {
        self.gpu_timing_sink = sink;
    }

    /// Drains completed GPU timing updates queued when no sink is installed.
    pub fn drain_gpu_timings(&mut self) -> Vec<GpuTimingUpdate> {
        let mut queue = self
            .gpu_timing_updates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queue.drain(..).collect()
    }

    #[cfg(any(target_os = "ios", target_os = "macos"))]
    pub(crate) fn gpu_timing_emitter(&self) -> impl Fn(GpuTimingUpdate) + Send + Sync + 'static {
        const MAX_BUFFERED_UPDATES: usize = 256;
        let sink = self.gpu_timing_sink.as_ref().map(Arc::clone);
        let queue = Arc::clone(&self.gpu_timing_updates);
        move |update| {
            if let Some(sink) = &sink {
                sink(update);
            } else {
                let mut guard = queue
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if guard.len() >= MAX_BUFFERED_UPDATES {
                    let _ = guard.pop_front();
                }
                guard.push_back(update);
            }
        }
    }

    pub fn register_gpu_view(
        &mut self,
        id: GpuViewId,
        producer: impl GpuViewProducer,
    ) -> Result<(), GpuViewError> {
        self.gpu_views.register(id, producer)
    }

    pub fn has_registered_gpu_views_in_scene(&self) -> bool {
        self.frame.as_ref().is_some_and(|frame| frame.has_gpu_views)
    }

    pub fn set_render_time_ms(&mut self, target_ms: f64) {
        if target_ms.is_finite() && target_ms >= 0.0 {
            let first = *self.first_render_ms.get_or_insert(target_ms);
            self.render_time_ms = target_ms.max(first).max(self.render_time_ms);
        }
    }

    pub fn take_effect_failures(&mut self) -> Vec<EffectFailure> {
        std::mem::take(&mut self.effect_failures)
    }

    pub(crate) fn elapsed_shader_time_secs(&self) -> f32 {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "elapsed seconds since first frame fit within f32 precision for shader animation"
        )]
        self.first_render_ms.map_or(0.0, |first| {
            ((self.render_time_ms - first).max(0.0) / 1000.0) as f32
        })
    }

    fn discard_device(&mut self) {
        self.gpu_views.device_lost();
        self.text_cache.clear_blobs();
        self.device = None;
        self.frame = None;
    }

    pub fn begin_gpu_frame(&mut self, frame_id: Option<u64>) {
        let active_frame = if self.options.enable_gpu_timing {
            frame_id
        } else {
            None
        };
        self.gpu_frame = active_frame;
        self.gpu_sample = GpuSample {
            frame_id: active_frame.unwrap_or(0),
            device_generation: self.device.as_ref().map_or(0, |d| d.generation),
            status: if active_frame.is_some() {
                GpuTimingStatus::Unsupported
            } else {
                GpuTimingStatus::Disabled
            },
        };
        self.stats.acquire = Duration::ZERO;
        self.stats.surface_present = Duration::ZERO;
        self.stats.submit_done = None;
    }

    pub fn gpu_sample(&self) -> GpuSample {
        self.gpu_sample
    }

    pub fn texture_factory(&self) -> Option<TextureFactory> {
        self.device
            .as_ref()
            .map(|device| TextureFactory::new(device.generation))
    }

    fn bump_texture_epoch(&mut self) {
        self.texture_mutation_epoch = self.texture_mutation_epoch.wrapping_add(1);
        if self.texture_mutation_epoch == 0 {
            self.texture_mutation_epoch = 1;
        }
    }

    pub fn update_texture_geometry(
        &mut self,
        source: &str,
        geometry: impasto::FrameGeometry,
    ) -> bool {
        let updated = self
            .device
            .as_mut()
            .is_some_and(|device| device.textures.update_geometry(source, geometry));
        if updated {
            self.bump_texture_epoch();
        }
        updated
    }

    pub fn install_texture_alias(&mut self, source: &str, image: &GpuImage) {
        if let Some(device) = self.device.as_mut() {
            if let Some(existing) = device.textures.entries.get(source)
                && existing.device == image.device
                && existing.revision == image.revision
                && existing.geometry == image.geometry
            {
                return;
            }
            let mut shared = image.clone();
            shared.upload = ImageUploadStats::default();
            device.install_texture(source, shared);
            self.bump_texture_epoch();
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
            if let Some(existing) = device.textures.entries.get(source)
                && existing.device == image.device
                && existing.revision == image.revision
                && existing.geometry == image.geometry
            {
                return;
            }
            device.install_texture(source, image.clone());
            self.bump_texture_epoch();
        }
    }

    pub fn forget_texture(&mut self, source: &str) {
        if let Some(device) = self.device.as_mut() {
            device.forget_texture(source);
            self.bump_texture_epoch();
        }
    }

    pub fn invalidate_textures(&mut self) {
        if let Some(device) = self.device.as_mut() {
            device.clear_textures();
            self.bump_texture_epoch();
        }
    }

    pub fn invalidate_pictures(&mut self) {
        if let Some(device) = self.device.as_ref() {
            device.picture_cache.borrow_mut().clear();
        }
    }

    pub fn trim(&mut self) {
        self.fonts.sweep();
        self.text_cache.clear_blobs();
        self.path_cache.clear();
        self.effects.trim();
        if let Some(device) = self.device.as_ref() {
            device.picture_cache.borrow_mut().trim(120);
            device.shadow_cache.borrow_mut().clear();
            if let Some(gpu) = device.gpu.borrow_mut().as_mut() {
                gpu.trim_gpu();
            }
        }
    }

    /// Persists dirty GPU pipeline cache blobs on healthy devices (normal backgrounding,
    /// idle window, or clean shutdown). Never called during OOM or memory-warning trim.
    pub fn persist_pipeline_cache(&mut self) {
        if let Some(device) = self.device.as_ref()
            && let Some(gpu) = device.gpu.borrow_mut().as_mut()
        {
            gpu.persist_pipeline_cache();
        }
    }

    /// Returns persistent GPU cache hit/store counters when a cache directory is active.
    pub fn pipeline_cache_stats(&self) -> Option<PipelineCacheStats> {
        self.device
            .as_ref()
            .and_then(|device| device.gpu.borrow().as_ref()?.pipeline_cache_stats())
    }

    /// Blocks until any queued asynchronous pipeline cache writes finish on disk.
    pub fn flush_pipeline_cache_writes(&self) {
        if let Some(device) = self.device.as_ref()
            && let Some(gpu) = device.gpu.borrow().as_ref()
        {
            gpu.flush_pipeline_cache_writes();
        }
    }

    pub fn submit_stats(&self) -> SubmitStats {
        self.stats
    }

    pub fn platform_views(&self) -> &[u64] {
        self.frame.as_ref().map_or(&[], |frame| &frame.views)
    }

    pub fn submit_layers<'pixels>(
        &mut self,
        tree: &LayerTree,
        point_scale: f32,
        resolve: impl FnMut(&str) -> Option<ImagePixels<'pixels>>,
    ) -> Result<SubmitInfo, Status> {
        self.submit_shared_layers(Arc::new(tree.clone()), point_scale, resolve)
    }

    pub fn submit_shared_layers<'pixels>(
        &mut self,
        tree: Arc<LayerTree>,
        point_scale: f32,
        resolve: impl FnMut(&str) -> Option<ImagePixels<'pixels>>,
    ) -> Result<SubmitInfo, Status> {
        self.submit_scene(tree, point_scale, None, resolve)
    }

    fn next_revision(&mut self) -> u64 {
        self.revision_counter = self.revision_counter.wrapping_add(1);
        if self.revision_counter == 0 {
            self.revision_counter = 1;
        }
        self.revision_counter
    }

    pub fn submit_scene<'pixels>(
        &mut self,
        tree: Arc<LayerTree>,
        point_scale: f32,
        delta: Option<&SceneDelta>,
        mut resolve: impl FnMut(&str) -> Option<ImagePixels<'pixels>>,
    ) -> Result<SubmitInfo, Status> {
        if !point_scale.is_finite() || point_scale <= 0.0 {
            return Err(Status::BadScene);
        }
        let started = Instant::now();
        let generation = self.ensure_device();
        let gpu_views = &self.gpu_views;
        let device = self.device.as_mut().ok_or(Status::NotReady)?;
        let mut uploaded_any_texture = false;

        for picture in &tree.pictures {
            for (source, required) in picture.images() {
                if source.starts_with(OFFSCREEN_TEXTURE_PREFIX) {
                    continue;
                }
                if source.starts_with(GPU_VIEW_TEXTURE_PREFIX) {
                    if *required && !gpu_views.contains(source) {
                        return Err(Status::NotReady);
                    }
                    continue;
                }
                if device.textures.entries.contains_key(source.as_ref()) {
                    continue;
                }
                if is_inline_source(source) {
                    if let Some(img) = inline_image::decode(generation, source) {
                        device.textures.pending_upload.accumulate(img.upload);
                        let mut cached = img;
                        cached.upload = ImageUploadStats::default();
                        device.textures.entries.insert(Arc::clone(source), cached);
                        uploaded_any_texture = true;
                    } else if *required {
                        return Err(Status::NotReady);
                    }
                    continue;
                }
                if let Some(pixels) = resolve(source) {
                    device
                        .textures
                        .upload_from_pixels(generation, source, pixels)?;
                    uploaded_any_texture = true;
                } else if source.starts_with(inline_image::DATA_IMAGE_PREFIX) {
                    if let Some(img) = inline_image::decode_data_uri(generation, source) {
                        device.textures.pending_upload.accumulate(img.upload);
                        let mut cached = img;
                        cached.upload = ImageUploadStats::default();
                        device.textures.entries.insert(Arc::clone(source), cached);
                        uploaded_any_texture = true;
                    } else if *required {
                        return Err(Status::NotReady);
                    }
                } else if *required {
                    return Err(Status::NotReady);
                }
            }
        }

        let image_upload = device.textures.take_upload_stats();
        let texture_count = u32::try_from(device.textures.entries.len()).unwrap_or(u32::MAX);
        if uploaded_any_texture {
            self.bump_texture_epoch();
        }

        let next_rev = self.next_revision();
        let views: Vec<u64> = tree
            .layers
            .iter()
            .filter_map(|layer| match layer.kind {
                engine::scene::LayerKind::PlatformView { node, .. } => Some(node),
                _ => None,
            })
            .collect();
        let has_gpu_views = tree.pictures.iter().any(|picture| {
            picture
                .images()
                .iter()
                .any(|(source, _)| self.gpu_views.contains(source))
        });
        let has_animated_shaders = tree
            .shader_programs
            .iter()
            .any(|shader| shader.animated || shader.source.contains("iTime"));
        let views: Arc<[u64]> = Arc::from(views);
        let picture_index = build_picture_index(&tree);
        let empty_overrides = HashMap::new();
        let new_bounds = damage::compute_layer_bounds(&tree, &picture_index, &empty_overrides);

        // Evict stale or removed pictures from PictureCache across full/topology submissions.
        if let (Some(prev), Some(device)) = (self.frame.as_ref(), self.device.as_ref()) {
            let mut cache = device.picture_cache.borrow_mut();
            for old_pic in &prev.tree.pictures {
                let unchanged = picture_index
                    .get(&old_pic.id)
                    .and_then(|&slot| tree.pictures.get(slot))
                    .is_some_and(|new_pic| new_pic.generation == old_pic.generation);
                if !unchanged {
                    cache.evict_picture(old_pic.id);
                }
            }
        }

        let (previous_revision, logical_damage, full_redraw_reason) =
            if let Some(prev) = self.frame.as_ref() {
                if has_animated_shaders || has_gpu_views || uploaded_any_texture {
                    (
                        prev.revision,
                        damage::LogicalDamage::Full,
                        FullRedrawReason::DynamicContent,
                    )
                } else if (prev.scale - point_scale).abs() > 1e-4 {
                    (
                        prev.revision,
                        damage::LogicalDamage::Full,
                        FullRedrawReason::ResizeOrDeviceChange,
                    )
                } else if let Some(delta) = delta {
                    let (ld, reason) = damage::compute_scene_damage(
                        &prev.tree,
                        &prev.bounds,
                        &prev.compositor_overrides,
                        &prev.shader_uniform_overrides,
                        &tree,
                        &new_bounds,
                        &empty_overrides,
                        delta,
                    );
                    (prev.revision, ld, reason)
                } else {
                    (
                        prev.revision,
                        damage::LogicalDamage::Full,
                        FullRedrawReason::TopologyChange,
                    )
                }
            } else {
                (0, damage::LogicalDamage::Full, FullRedrawReason::FirstFrame)
            };

        let damage_rect = logical_damage.to_unclamped_physical(point_scale);
        let stats = SubmitStats {
            damage: damage_rect,
            layer_count: u32::try_from(tree.layers.len()).unwrap_or(u32::MAX),
            pictures: u32::try_from(tree.pictures.len()).unwrap_or(u32::MAX),
            textures: texture_count,
            image_upload,
            picture_prepare: started.elapsed(),
            ..Default::default()
        };
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        let slices = playback::compute_platform_view_slices(&tree);
        let program_runners = tree
            .programs
            .iter()
            .map(CompositorProgramRunner::new)
            .collect();
        self.frame = Some(Frame {
            tree,
            picture_index,
            bounds: new_bounds,
            scale: point_scale,
            views: Arc::clone(&views),
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            slices,
            previous_revision,
            revision: next_rev,
            has_gpu_views,
            has_animated_shaders,
            logical_damage,
            damage: damage_rect,
            full_redraw_reason,
            compositor_overrides: empty_overrides,
            shader_uniform_overrides: HashMap::default(),
            program_runners,
        });
        self.stats = stats;
        Ok(SubmitInfo {
            stats,
            platform_views: views,
        })
    }

    pub fn submit_layer_delta(
        &mut self,
        tree: &Arc<LayerTree>,
        scale: f32,
        delta: &SceneDelta,
    ) -> Result<Option<SubmitInfo>, Status> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err(Status::BadScene);
        }
        let Some(frame) = self.frame.as_ref() else {
            return Ok(None);
        };
        if matches!(delta.changes, SceneChanges::Topology)
            || delta.base_epoch != frame.tree.epoch
            || (frame.scale - scale).abs() > 1e-4
        {
            return Ok(None);
        }
        let started = Instant::now();
        let picture_rebuilt = match &delta.changes {
            SceneChanges::LayerValues => 0,
            SceneChanges::Pictures(updates) => {
                if let Some(device) = self.device.as_ref() {
                    let mut cache = device.picture_cache.borrow_mut();
                    for update in updates.iter() {
                        cache.evict_picture(update.id);
                    }
                }
                u32::try_from(updates.len()).unwrap_or(u32::MAX)
            }
            SceneChanges::Topology => return Ok(None),
        };
        let picture_total = u32::try_from(tree.pictures.len()).unwrap_or(u32::MAX);
        let next_rev = self.next_revision();
        let picture_index = build_picture_index(tree);
        let empty_overrides = HashMap::new();
        let new_bounds = damage::compute_layer_bounds(tree, &picture_index, &empty_overrides);
        let has_animated_shaders = tree
            .shader_programs
            .iter()
            .any(|shader| shader.animated || shader.source.contains("iTime"));

        let frame = self.frame.as_mut().ok_or(Status::NotReady)?;
        let (logical_damage, full_redraw_reason) = if has_animated_shaders || frame.has_gpu_views {
            (
                damage::LogicalDamage::Full,
                FullRedrawReason::DynamicContent,
            )
        } else {
            damage::compute_scene_damage(
                &frame.tree,
                &frame.bounds,
                &frame.compositor_overrides,
                &frame.shader_uniform_overrides,
                tree,
                &new_bounds,
                &empty_overrides,
                delta,
            )
        };
        let damage_rect = logical_damage.to_unclamped_physical(scale);

        frame.previous_revision = frame.revision;
        frame.revision = next_rev;
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        {
            frame.slices = playback::compute_platform_view_slices(tree);
        }
        frame.tree = Arc::clone(tree);
        frame.picture_index = picture_index;
        frame.bounds = new_bounds;
        frame.scale = scale;
        frame.has_animated_shaders = has_animated_shaders;
        frame.compositor_overrides.clear();
        frame.shader_uniform_overrides.clear();
        frame.program_runners = tree
            .programs
            .iter()
            .map(CompositorProgramRunner::new)
            .collect();
        frame.logical_damage = logical_damage;
        frame.damage = damage_rect;
        frame.full_redraw_reason = full_redraw_reason;

        let stats = SubmitStats {
            delta_applied: true,
            picture_rebuilt,
            picture_reused: picture_total.saturating_sub(picture_rebuilt),
            damage: damage_rect,
            layer_count: u32::try_from(tree.layers.len()).unwrap_or(u32::MAX),
            pictures: picture_total,
            textures: self.device.as_ref().map_or(0, |d| {
                u32::try_from(d.textures.entries.len()).unwrap_or(u32::MAX)
            }),
            picture_prepare: started.elapsed(),
            ..Default::default()
        };
        self.stats = stats;
        Ok(Some(SubmitInfo {
            stats,
            platform_views: Arc::clone(&frame.views),
        }))
    }

    pub fn sample_compositor_window(
        &mut self,
        epoch: u64,
        target_ms: f64,
    ) -> Option<CompositorSnapshot> {
        let previous = self.frame.as_ref()?.previous_revision;
        let snapshot = self.sample_compositor_tracks(epoch, target_ms)?;
        if let Some(frame) = self.frame.as_mut() {
            frame.previous_revision = previous;
            frame.logical_damage = damage::LogicalDamage::Full;
            frame.damage = DamageRect::Full;
            frame.full_redraw_reason = FullRedrawReason::RevisionMismatch;
            self.stats.damage = frame.damage;
        }
        Some(snapshot)
    }

    pub fn sample_compositor_tracks(
        &mut self,
        epoch: u64,
        target_ms: f64,
    ) -> Option<CompositorSnapshot> {
        let frame = self
            .frame
            .as_mut()
            .filter(|frame| frame.tree.epoch == epoch)?;
        let mut samples = Vec::with_capacity(frame.tree.tracks.len());
        for track in frame.tree.tracks.iter() {
            samples.push(track.sample(target_ms)?);
        }
        let mut program_samples = Vec::with_capacity(frame.program_runners.len());
        for runner in &mut frame.program_runners {
            program_samples.push(runner.sample(target_ms)?);
        }
        if !samples.is_empty() || !program_samples.is_empty() {
            let next_rev = self.next_revision();
            let frame = self
                .frame
                .as_mut()
                .filter(|frame| frame.tree.epoch == epoch)?;
            let mut new_overrides = if samples.is_empty() {
                HashMap::default()
            } else {
                compositor_layer_samples(&frame.tree.layers, &frame.tree.tracks, &samples)
                    .unwrap_or_else(|| frame.compositor_overrides.clone())
            };
            let mut new_uniforms: HashMap<LayerId, Vec<(u8, f32)>> = HashMap::default();
            for (track, sample) in frame.tree.tracks.iter().zip(&samples) {
                if let engine::scene::CompositorProp::ShaderUniform(slot) = track.prop {
                    new_uniforms
                        .entry(track.layer)
                        .or_default()
                        .push((slot, sample.value));
                }
            }
            if !program_samples.is_empty()
                && !apply_compositor_programs(
                    &frame.tree.layers,
                    &frame.tree.programs,
                    &program_samples,
                    &mut new_overrides,
                    &mut new_uniforms,
                )
            {
                return None;
            }
            let new_bounds =
                damage::compute_layer_bounds(&frame.tree, &frame.picture_index, &new_overrides);
            let (logical_damage, full_redraw_reason) =
                if frame.has_animated_shaders || frame.has_gpu_views {
                    (
                        damage::LogicalDamage::Full,
                        FullRedrawReason::DynamicContent,
                    )
                } else {
                    damage::compute_compositor_override_damage(
                        &frame.tree,
                        &frame.bounds,
                        &frame.compositor_overrides,
                        &frame.shader_uniform_overrides,
                        &new_bounds,
                        &new_overrides,
                        &new_uniforms,
                    )
                };
            frame.bounds = new_bounds;
            frame.compositor_overrides = new_overrides;
            frame.shader_uniform_overrides = new_uniforms;
            frame.logical_damage = logical_damage;
            frame.damage = logical_damage.to_unclamped_physical(frame.scale);
            frame.full_redraw_reason = full_redraw_reason;
            frame.previous_revision = frame.revision;
            frame.revision = next_rev;
            self.stats.damage = frame.damage;
        }
        Some(CompositorSnapshot {
            target_ms,
            samples,
            program_samples,
        })
    }

    fn render_gpu_views_for_frame(&mut self, viewport: PixelSize) {
        let (Some(device), Some(frame)) = (self.device.as_mut(), self.frame.as_ref()) else {
            return;
        };
        if !frame.has_gpu_views {
            return;
        }
        let mut requests: Vec<(Arc<str>, PixelSize)> = Vec::new();
        for picture in &frame.tree.pictures {
            for command in picture.commands().iter() {
                if let Command::Image { w, h, source, .. } = command
                    && source.starts_with(GPU_VIEW_TEXTURE_PREFIX)
                    && self.gpu_views.contains(source)
                    && !requests.iter().any(|(existing, _)| existing == source)
                {
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "positive clamped GPU view dimensions fit in u32"
                    )]
                    let pw = (w * frame.scale).round().max(1.0) as u32;
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "positive clamped GPU view dimensions fit in u32"
                    )]
                    let ph = (h * frame.scale).round().max(1.0) as u32;
                    let size = if pw > 0 && ph > 0 {
                        PixelSize::new(pw, ph)
                    } else {
                        viewport
                    };
                    requests.push((Arc::clone(source), size));
                }
            }
        }
        let rendered =
            self.gpu_views
                .render_requested(device.generation, self.render_time_ms, &requests);
        let updated = !rendered.is_empty();
        for (source, img) in rendered {
            device.install_texture(&source, img);
        }
        if updated {
            self.bump_texture_epoch();
        }
    }

    pub(crate) fn prepare_offscreen_canvases(&mut self) {
        let (Some(device), Some(frame)) = (self.device.as_mut(), self.frame.as_ref()) else {
            return;
        };
        let mut mutated = false;
        let specs = &frame.tree.offscreen_canvases;
        let stale: Vec<Arc<str>> = device
            .offscreen_generations
            .keys()
            .filter(|id| !specs.iter().any(|spec| spec.id == **id))
            .cloned()
            .collect();
        for id in stale {
            device.offscreen_generations.remove(&id);
            device.forget_texture(&id);
            mutated = true;
        }
        if specs.is_empty() {
            if mutated {
                self.bump_texture_epoch();
            }
            return;
        }
        let mut gpu_ref = device.gpu.borrow_mut();
        let mut direct_ctx = gpu_ref.as_mut().and_then(GpuBackend::direct_context);
        let mut stats = RenderStats::default();
        for spec in specs.iter() {
            if spec.width == 0 || spec.height == 0 {
                continue;
            }
            if device.offscreen_generations.get(&spec.id).copied()
                == Some((spec.generation, spec.width, spec.height))
                && device.textures.entries.contains_key(&spec.id)
            {
                continue;
            }
            let (Ok(iw), Ok(ih)) = (i32::try_from(spec.width), i32::try_from(spec.height)) else {
                continue;
            };
            let info = skia_safe::ImageInfo::new(
                (iw, ih),
                skia_safe::ColorType::RGBA8888,
                skia_safe::AlphaType::Premul,
                Some(skia_safe::ColorSpace::new_srgb()),
            );
            let mut surface = direct_ctx
                .as_deref_mut()
                .and_then(|ctx| {
                    skia_safe::gpu::surfaces::render_target(
                        ctx,
                        skia_safe::gpu::Budgeted::Yes,
                        &info,
                        None,
                        skia_safe::gpu::SurfaceOrigin::TopLeft,
                        None,
                        false,
                        false,
                    )
                })
                .or_else(|| skia_safe::surfaces::raster(&info, None, None));
            let Some(surface) = surface.as_mut() else {
                continue;
            };
            surface.canvas().clear(skia_safe::Color::TRANSPARENT);
            #[expect(
                clippy::cast_precision_loss,
                reason = "offscreen canvas dimensions are bounded pixel dimensions"
            )]
            let (fw, fh) = (spec.width as f32, spec.height as f32);
            canvas2d::draw_canvas(
                surface.canvas(),
                0.0,
                0.0,
                fw,
                fh,
                &spec.body.ops,
                spec.body.isolation,
                &self.fonts,
                &device.textures.entries,
                &mut self.path_cache,
                &mut self.text_cache,
                &mut stats,
                1.0,
            );
            let snapshot = surface.image_snapshot();
            let bytes = u64::from(spec.width) * u64::from(spec.height) * 4;
            let gpu_img = GpuImage::from_skia_image(device.generation, snapshot, bytes);
            let submitted_seq = device.retirements.current_submitted_seq();
            device.textures.install(&spec.id, gpu_img, submitted_seq);
            device.offscreen_generations.insert(
                Arc::clone(&spec.id),
                (spec.generation, spec.width, spec.height),
            );
            mutated = true;
        }
        drop(gpu_ref);
        if mutated {
            if let Some(device) = self.device.as_mut() {
                device.flush_evicted_leases();
            }
            self.bump_texture_epoch();
        }
    }

    pub fn hardware_buffer_capabilities(&self) -> impasto::HardwareBufferCapabilities {
        #[cfg(target_os = "android")]
        {
            self.device.as_ref().map_or_else(
                impasto::HardwareBufferCapabilities::default,
                |device| match device.gpu.borrow_mut().as_mut() {
                    Some(GpuBackend::Vulkan(vk_ctx)) => {
                        vk_ctx.hardware_buffer_capabilities(device.generation)
                    }
                    Some(GpuBackend::Gles(_)) => impasto::HardwareBufferCapabilities {
                        generation: device.generation,
                        rgba8: false,
                        yuv: false,
                        native_fence: false,
                    },
                    None => impasto::HardwareBufferCapabilities::default(),
                },
            )
        }
        #[cfg(not(target_os = "android"))]
        {
            impasto::HardwareBufferCapabilities::default()
        }
    }

    pub fn supports_hardware_buffers(&self) -> bool {
        self.hardware_buffer_capabilities().rgba8
    }

    /// Imports an Android hardware buffer frame.
    ///
    /// # Safety
    ///
    /// The buffer must remain live, GPU-sampleable and exclusively leased
    /// from the producer until `release` runs.
    #[expect(
        unsafe_code,
        reason = "retains the Android hardware buffer import contract"
    )]
    pub unsafe fn import_android_texture(
        &self,
        buffer: NonNull<c_void>,
        size: PixelSize,
        release: impl FnOnce() + Send + Sync + 'static,
    ) -> Result<Option<GpuImage>, Status> {
        #[cfg(target_os = "android")]
        {
            // SAFETY: caller guarantees the buffer lifetime, GPU-sampleable usage, and lease.
            unsafe { self.import_android_vulkan_texture(buffer, size, Box::new(release)) }
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (buffer, size, release);
            Ok(None)
        }
    }
}

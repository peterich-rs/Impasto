//! Skia-backed 2D rasterizer and SkParagraph typography for [`crate::scene::LayerTree`].

mod canvas2d;
mod color;
mod damage;
mod damage_incremental;
#[cfg(any(target_os = "android", target_env = "ohos"))]
mod egl;
mod fonts;
mod geometry;
mod gpu_view;
#[cfg(any(
    target_os = "ios",
    target_os = "macos",
    target_os = "android",
    target_env = "ohos"
))]
mod graphite_provider;
mod inline_image;
mod lru;
#[cfg(any(target_os = "ios", target_os = "macos"))]
mod metal;
mod picture_cache;
mod pipeline_cache;
mod playback;
mod present;
mod profiler;
mod retire;
mod runtime_effect;
mod shaper;
mod snapshot;
mod status;
mod submit;
mod surface;
mod textures;
#[cfg(any(target_os = "android", target_env = "ohos"))]
mod vulkan;

#[cfg(test)]
mod tests;

use std::collections::VecDeque;
#[cfg(any(target_os = "ios", target_os = "macos"))]
use std::ffi::c_void;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::scene::{
    CompositorProgramRunner, CompositorSample, CompositorScrollProgramRunner, Layer, LayerId,
    LayerTree, PictureId, TransformAccumulator,
};
use rustc_hash::{FxHashMap, FxHashSet};

pub(crate) use submit::DeviceState;
#[cfg(all(test, target_os = "macos"))]
pub(crate) use submit::build_picture_index;
#[cfg(any(
    target_os = "ios",
    target_os = "macos",
    target_os = "android",
    target_env = "ohos"
))]
pub(crate) use submit::{GpuBackend, configure_context_options, configure_direct_context};

pub use damage::{DamageRect, PARTIAL_REDRAW_MAX_FRACTION};
pub use fonts::{FontLibrary, ShapeStats};
pub use gpu_view::{
    GpuContext, GpuViewError, GpuViewFormat, GpuViewFrame, GpuViewId, GpuViewProducer,
};
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use metal::{MetalOffscreenTarget, MetalSliceBatch};
pub use pipeline_cache::PipelineCacheStats;
pub use profiler::{
    GpuFrameTiming, GpuPassKind, GpuPassSource, GpuPassTiming, GpuSample, GpuTimingStatus,
    GpuTimingUpdate,
};
pub use runtime_effect::EffectFailure;
pub use shaper::SkiaShaper;
pub use snapshot::SnapshotBuffer;
pub use status::{
    ActiveSkiaArchitecture, RasterBackend, RasterOptions, SkiaArchitecture, Status, ValidationMode,
};
pub use surface::{HeadlessTarget, RawSurfaceHandle, RenderSurface};
pub use textures::{GpuImage, ImageUploadStats, StagedUpload, TextureFactory, UploadBatch};

/// Bundled Apache-2.0 Roboto Regular face registered under the `"Sans"` family.
pub const DEFAULT_SANS_FONT: &[u8] = include_bytes!("../../assets/fonts/Sans.ttf");

pub use embedder::types::raster::PixelSize;

/// RGBA pixels borrowed until [`Rasterizer::submit_layers`] returns.
pub struct ImagePixels<'a> {
    /// Oriented source dimensions before downsampling, when available.
    pub original_size: Option<[u32; 2]>,
    pub geometry: embedder::plugin::FrameGeometry,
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

const MAX_TEXTURE_LOG: usize = 128;

/// Tracks what changed in a texture mutation event for bounded per-backing invalidation.
#[derive(Clone, Debug)]
pub(crate) enum TextureMutation {
    Source(Arc<str>),
    Unknown,
}

/// Aggregated texture mutations observed since a retained backing's `valid_texture_epoch`.
#[derive(Clone, Debug)]
pub(crate) enum TextureDamage {
    None,
    Sources(FxHashSet<Arc<str>>),
    Unknown,
}

/// Reusable scratch buffers for zero-allocation 120Hz compositor track & program ticks.
#[derive(Default)]
pub(crate) struct CompositorScratch {
    pub(crate) last_target_ms: f64,
    pub(crate) samples: Vec<CompositorSample>,
    pub(crate) transforms: TransformAccumulator,
    pub(crate) prev_overrides: FxHashMap<LayerId, Layer>,
    pub(crate) prev_uniforms: FxHashMap<LayerId, Vec<(u8, f32)>>,
    pub(crate) dirty_roots: Vec<LayerId>,
    pub(crate) dirty_uniforms: Vec<LayerId>,
    pub(crate) backdrop_visited: Vec<bool>,
}

pub(crate) struct Frame {
    pub(crate) tree: Arc<LayerTree>,
    pub(crate) picture_index: FxHashMap<PictureId, usize>,
    pub(crate) static_meta: damage_incremental::StaticSceneMeta,
    pub(crate) bounds: damage::LayerBoundsCache,
    pub(crate) scale: f32,
    pub(crate) views: Arc<[u64]>,
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    pub(crate) slices: Vec<FxHashSet<LayerId>>,
    pub(crate) previous_revision: u64,
    pub(crate) revision: u64,
    pub(crate) has_gpu_views: bool,
    pub(crate) animated_shader_damage: damage::LogicalDamage,
    pub(crate) animated_shader_reason: FullRedrawReason,
    pub(crate) logical_damage: damage::LogicalDamage,
    pub(crate) damage: DamageRect,
    pub(crate) full_redraw_reason: FullRedrawReason,
    pub(crate) compositor_overrides: FxHashMap<LayerId, Layer>,
    pub(crate) shader_uniform_overrides: FxHashMap<LayerId, Vec<(u8, f32)>>,
    pub(crate) program_runners: Vec<CompositorProgramRunner>,
    pub(crate) scroll_program_runners: Vec<CompositorScrollProgramRunner>,
    pub(crate) compositor_scratch: CompositorScratch,
}

/// Opaque per-surface retained frame state swapped into a shared [`Rasterizer`]
/// so multiple surfaces can share one GPU context without overwriting each
/// other's incremental damage, bounds caches, snapshots, or compositor overrides.
pub struct RasterFrame {
    frame: Option<Frame>,
    snapshot: Option<SnapshotBuffer>,
}

impl RasterFrame {
    pub fn has_frame(&self) -> bool {
        self.frame.is_some()
    }

    pub fn snapshot(&self) -> Option<&SnapshotBuffer> {
        self.snapshot.as_ref()
    }

    pub fn snapshot_mut(&mut self) -> Option<&mut SnapshotBuffer> {
        self.snapshot.as_mut()
    }

    pub fn set_snapshot(&mut self, snapshot: Option<SnapshotBuffer>) {
        self.snapshot = snapshot;
    }

    pub fn clear_frame(&mut self) {
        self.frame = None;
    }
}

pub struct Rasterizer {
    options: RasterOptions,
    pub(crate) fonts: FontLibrary,
    pub(crate) gpu_views: gpu_view::GpuViews,
    pub(crate) effects: runtime_effect::RuntimeEffectCache,
    pub(crate) path_cache: canvas2d::SkPathCache,
    pub(crate) text_cache: playback::TextPlaybackCache,
    pub(crate) device: Option<DeviceState>,
    pub(crate) frame: Option<Frame>,
    pub(crate) active_snapshot: Option<SnapshotBuffer>,
    pub(crate) stats: SubmitStats,
    pub(crate) effect_failures: Vec<EffectFailure>,
    pub(crate) revision_counter: u64,
    pub(crate) texture_mutation_epoch: u64,
    pub(crate) texture_log: VecDeque<(u64, TextureMutation)>,
    gpu_frame: Option<u64>,
    gpu_sample: GpuSample,
    gpu_timing_sink: Option<Arc<dyn Fn(GpuTimingUpdate) + Send + Sync>>,
    gpu_timing_updates: Arc<std::sync::Mutex<VecDeque<GpuTimingUpdate>>>,
    pub(crate) render_time_ms: f64,
    first_render_ms: Option<f64>,
    pub(crate) retirement_wakeup: Option<retire::Wakeup>,
    #[cfg(any(
        target_os = "ios",
        target_os = "macos",
        target_os = "android",
        target_env = "ohos"
    ))]
    pipeline_cache_dir: Option<std::path::PathBuf>,
    next_handle_id: u64,
    hosted_surfaces: FxHashMap<embedder::RenderSurfaceId, RenderSurface>,
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    hosted_metal_batches: FxHashMap<embedder::MetalSliceBatchId, MetalSliceBatch>,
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
            active_snapshot: None,
            stats: SubmitStats::default(),
            effect_failures: Vec::new(),
            revision_counter: 0,
            texture_mutation_epoch: 1,
            texture_log: VecDeque::new(),
            gpu_frame: None,
            gpu_sample: GpuSample::default(),
            gpu_timing_sink: None,
            gpu_timing_updates: Arc::new(std::sync::Mutex::new(VecDeque::new())),
            render_time_ms: 0.0,
            first_render_ms: None,
            retirement_wakeup: None,
            #[cfg(any(
                target_os = "ios",
                target_os = "macos",
                target_os = "android",
                target_env = "ohos"
            ))]
            pipeline_cache_dir: None,
            next_handle_id: 1,
            hosted_surfaces: FxHashMap::default(),
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            hosted_metal_batches: FxHashMap::default(),
        })
    }

    fn alloc_handle_id(&mut self) -> u64 {
        let id = self.next_handle_id;
        self.next_handle_id = self.next_handle_id.wrapping_add(1).max(1);
        id
    }

    /// Creates a headless Skia CPU rasterizer for offscreen rendering and tests.
    pub fn headless(options: RasterOptions, fonts: FontLibrary) -> Result<Self, Status> {
        let mut raster = Self::create(options, fonts)?;
        raster.ensure_device();
        Ok(raster)
    }

    /// Swaps the active retained [`RasterFrame`] slot so multiple surfaces can share one
    /// [`Rasterizer`] while keeping per-surface incremental damage, snapshots, and compositor state isolated.
    pub fn swap_frame(&mut self, slot: &mut Option<RasterFrame>) {
        let (in_frame, in_snapshot) = match slot.take() {
            Some(existing) => (existing.frame, existing.snapshot),
            None => (None, None),
        };
        let out_frame = std::mem::replace(&mut self.frame, in_frame);
        let out_snapshot = std::mem::replace(&mut self.active_snapshot, in_snapshot);
        if out_frame.is_some() || out_snapshot.is_some() {
            *slot = Some(RasterFrame {
                frame: out_frame,
                snapshot: out_snapshot,
            });
        }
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

    /// Returns the concrete Skia GPU architecture (`Graphite` or `Ganesh`) active on the
    /// initialized graphics device, or `None` when no GPU device is attached.
    pub fn active_skia_architecture(&self) -> Option<ActiveSkiaArchitecture> {
        self.device
            .as_ref()
            .and_then(|device| device.gpu.borrow().as_ref()?.skia_architecture())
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
        #[cfg(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos"
        ))]
        {
            self.pipeline_cache_dir = Some(directory);
        }
        #[cfg(not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos"
        )))]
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
        self.bump_texture_epoch();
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

    pub(crate) fn bump_texture_epoch_for(&mut self, mutation: TextureMutation) {
        self.texture_mutation_epoch = self.texture_mutation_epoch.wrapping_add(1);
        if self.texture_mutation_epoch == 0 {
            self.texture_mutation_epoch = 1;
        }
        self.texture_log
            .push_back((self.texture_mutation_epoch, mutation));
        if self.texture_log.len() > MAX_TEXTURE_LOG {
            let _ = self.texture_log.pop_front();
        }
    }

    pub(crate) fn bump_texture_epoch(&mut self) {
        self.bump_texture_epoch_for(TextureMutation::Unknown);
    }

    pub(crate) fn texture_damage_since(&self, backing_epoch: u64) -> TextureDamage {
        if backing_epoch == self.texture_mutation_epoch {
            return TextureDamage::None;
        }
        let Some(&(oldest_epoch, _)) = self.texture_log.front() else {
            return TextureDamage::Unknown;
        };
        if backing_epoch > self.texture_mutation_epoch
            || backing_epoch.saturating_add(1) < oldest_epoch
        {
            return TextureDamage::Unknown;
        }
        let mut sources = FxHashSet::default();
        for (epoch, mutation) in &self.texture_log {
            if *epoch <= backing_epoch {
                continue;
            }
            match mutation {
                TextureMutation::Unknown => return TextureDamage::Unknown,
                TextureMutation::Source(src) => {
                    sources.insert(Arc::clone(src));
                }
            }
        }
        if sources.is_empty() {
            TextureDamage::None
        } else {
            TextureDamage::Sources(sources)
        }
    }

    pub fn update_texture_geometry(
        &mut self,
        source: &str,
        geometry: embedder::plugin::FrameGeometry,
    ) -> bool {
        let updated = self
            .device
            .as_mut()
            .is_some_and(|device| device.textures.update_geometry(source, geometry));
        if updated {
            self.bump_texture_epoch_for(TextureMutation::Source(Arc::from(source)));
        }
        updated
    }

    pub fn install_texture_alias(&mut self, source: &str, image: &GpuImage) {
        let installed = if let Some(device) = self.device.as_mut() {
            if let Some(existing) = device.textures.entries.get(source)
                && existing.device == image.device
                && existing.revision == image.revision
                && existing.geometry == image.geometry
            {
                false
            } else {
                let mut shared = image.clone();
                shared.upload = ImageUploadStats::default();
                device.install_texture(source, shared);
                true
            }
        } else {
            false
        };
        if installed {
            self.bump_texture_epoch_for(TextureMutation::Source(Arc::from(source)));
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
        let installed = if let Some(device) = self.device.as_mut() {
            if let Some(existing) = device.textures.entries.get(source)
                && existing.device == image.device
                && existing.revision == image.revision
                && existing.geometry == image.geometry
            {
                false
            } else {
                device.install_texture(source, image.clone());
                true
            }
        } else {
            false
        };
        if installed {
            self.bump_texture_epoch_for(TextureMutation::Source(Arc::from(source)));
        }
    }

    pub fn forget_texture(&mut self, source: &str) {
        let forgot = if let Some(device) = self.device.as_mut() {
            device.forget_texture(source);
            true
        } else {
            false
        };
        if forgot {
            self.bump_texture_epoch_for(TextureMutation::Source(Arc::from(source)));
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

    pub fn hardware_buffer_capabilities(&self) -> embedder::plugin::HardwareBufferCapabilities {
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        {
            self.device.as_ref().map_or_else(
                embedder::plugin::HardwareBufferCapabilities::default,
                |device| match device.gpu.borrow_mut().as_mut() {
                    Some(GpuBackend::Vulkan(vk_ctx)) => {
                        vk_ctx.hardware_buffer_capabilities(device.generation)
                    }
                    Some(GpuBackend::Gles(_)) => embedder::plugin::HardwareBufferCapabilities {
                        generation: device.generation,
                        rgba8: false,
                        yuv: false,
                        native_fence: false,
                    },
                    None => embedder::plugin::HardwareBufferCapabilities::default(),
                },
            )
        }
        #[cfg(not(any(target_os = "android", target_env = "ohos")))]
        {
            embedder::plugin::HardwareBufferCapabilities::default()
        }
    }

    pub fn supports_hardware_buffers(&self) -> bool {
        self.hardware_buffer_capabilities().rgba8
    }

    /// Imports a native hardware buffer frame (`AHardwareBuffer` / `OH_NativeBuffer`) with an
    /// optional producer sync fence fd waited asynchronously on the GPU via
    /// `VK_KHR_external_semaphore_fd`.
    ///
    /// # Safety
    ///
    /// The buffer must remain live, GPU-sampleable and exclusively leased
    /// from the producer until `release` runs.
    #[cfg(any(target_os = "android", target_env = "ohos"))]
    #[expect(
        unsafe_code,
        reason = "retains the native hardware buffer import contract with optional sync fence"
    )]
    pub unsafe fn import_hardware_buffer(
        &self,
        buffer: embedder::types::HardwareBufferHandle,
        acquire_fence: Option<std::os::fd::OwnedFd>,
        size: PixelSize,
        release: impl FnOnce() + Send + Sync + 'static,
    ) -> Result<Option<GpuImage>, Status> {
        // SAFETY: caller guarantees the buffer lifetime, GPU-sampleable usage, and lease.
        unsafe {
            #[cfg(target_env = "ohos")]
            if self
                .device
                .as_ref()
                .is_some_and(|d| matches!(*d.gpu.borrow(), Some(GpuBackend::Gles(_))))
            {
                return self.import_egl_hardware_buffer_with_alpha(
                    buffer,
                    acquire_fence,
                    size,
                    skia_safe::AlphaType::Premul,
                    Box::new(release),
                );
            }
            self.import_vulkan_hardware_buffer(buffer, acquire_fence, size, Box::new(release))
        }
    }

    /// Imports a native hardware buffer image with explicit [`embedder::HardwareAlphaType`]
    /// semantics (used by static image DMA zero-copy materialization).
    ///
    /// # Safety
    ///
    /// The buffer must remain live, GPU-sampleable and exclusively leased until `release` runs.
    #[cfg(any(target_os = "android", target_env = "ohos"))]
    #[expect(
        unsafe_code,
        reason = "retains the native hardware buffer import contract with explicit alpha type"
    )]
    pub unsafe fn import_hardware_buffer_with_alpha(
        &self,
        buffer: embedder::types::HardwareBufferHandle,
        acquire_fence: Option<std::os::fd::OwnedFd>,
        size: PixelSize,
        alpha_type: embedder::HardwareAlphaType,
        release: impl FnOnce() + Send + Sync + 'static,
    ) -> Result<Option<GpuImage>, Status> {
        let sk_alpha = match alpha_type {
            embedder::HardwareAlphaType::Opaque => skia_safe::AlphaType::Opaque,
            embedder::HardwareAlphaType::Premultiplied => skia_safe::AlphaType::Premul,
            embedder::HardwareAlphaType::Unpremultiplied => skia_safe::AlphaType::Unpremul,
        };
        // SAFETY: caller guarantees the buffer lifetime, GPU-sampleable usage, and lease.
        unsafe {
            #[cfg(target_env = "ohos")]
            if self
                .device
                .as_ref()
                .is_some_and(|d| matches!(*d.gpu.borrow(), Some(GpuBackend::Gles(_))))
            {
                return self.import_egl_hardware_buffer_with_alpha(
                    buffer,
                    acquire_fence,
                    size,
                    sk_alpha,
                    Box::new(release),
                );
            }
            self.import_vulkan_hardware_buffer_with_alpha(
                buffer,
                acquire_fence,
                size,
                sk_alpha,
                Box::new(release),
            )
        }
    }
}

impl embedder::RasterBackendHost for Rasterizer {
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    #[expect(
        unsafe_code,
        reason = "forwards raw OS surface creation contract to Rasterizer::create_surface"
    )]
    unsafe fn create_surface(
        &mut self,
        handle: RawSurfaceHandle,
        pixels: PixelSize,
    ) -> Result<embedder::RenderSurfaceId, Status> {
        // SAFETY: caller guarantees handle lifetime until `drop_surface`.
        let surface = unsafe { Rasterizer::create_surface(self, handle, pixels) }?;
        let id = embedder::RenderSurfaceId(self.alloc_handle_id());
        self.hosted_surfaces.insert(id, surface);
        Ok(id)
    }

    fn drop_surface(&mut self, surface: embedder::RenderSurfaceId) {
        self.hosted_surfaces.remove(&surface);
    }

    fn recover_surface(
        &mut self,
        surface: embedder::RenderSurfaceId,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let mut owned = self
            .hosted_surfaces
            .remove(&surface)
            .ok_or(Status::SurfaceLost)?;
        let result = Rasterizer::recover_surface(self, &mut owned, pixels);
        self.hosted_surfaces.insert(surface, owned);
        result
    }

    fn present(
        &mut self,
        surface: embedder::RenderSurfaceId,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let mut owned = self
            .hosted_surfaces
            .remove(&surface)
            .ok_or(Status::SurfaceLost)?;
        let result = Rasterizer::present(self, &mut owned, pixels);
        self.hosted_surfaces.insert(surface, owned);
        result
    }

    fn render_rgba(&mut self, pixels: PixelSize) -> Result<Vec<u8>, Status> {
        Rasterizer::render_rgba(self, pixels)
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn prepare_metal_surface(
        &mut self,
        surface: embedder::RenderSurfaceId,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let mut owned = self
            .hosted_surfaces
            .remove(&surface)
            .ok_or(Status::SurfaceLost)?;
        let result = Rasterizer::prepare_metal_surface(self, &mut owned, pixels);
        self.hosted_surfaces.insert(surface, owned);
        result
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn platform_views(&self) -> &[u64] {
        Rasterizer::platform_views(self)
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn note_metal_acquire(&mut self, duration: Duration) {
        Rasterizer::note_metal_acquire(self, duration);
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn begin_metal_slices(
        &mut self,
        surface: embedder::RenderSurfaceId,
    ) -> Result<embedder::MetalSliceBatchId, Status> {
        let owned = self
            .hosted_surfaces
            .remove(&surface)
            .ok_or(Status::SurfaceLost)?;
        let result = Rasterizer::begin_metal_slices(self, &owned);
        self.hosted_surfaces.insert(surface, owned);
        let batch = result?;
        let id = embedder::MetalSliceBatchId(self.alloc_handle_id());
        self.hosted_metal_batches.insert(id, batch);
        Ok(id)
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[expect(
        unsafe_code,
        reason = "forwards CAMetalDrawable slice encoding to Rasterizer::encode_metal_slice"
    )]
    unsafe fn encode_metal_slice(
        &mut self,
        batch: embedder::MetalSliceBatchId,
        slice: Option<usize>,
        drawable: *mut c_void,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let mut owned = self
            .hosted_metal_batches
            .remove(&batch)
            .ok_or(Status::NotReady)?;
        // SAFETY: caller guarantees drawable remains live through wait_for_metal_schedule.
        let result =
            unsafe { Rasterizer::encode_metal_slice(self, &mut owned, slice, drawable, pixels) };
        self.hosted_metal_batches.insert(batch, owned);
        result
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn wait_for_metal_schedule(
        &mut self,
        batch: embedder::MetalSliceBatchId,
    ) -> Result<(), Status> {
        let owned = self
            .hosted_metal_batches
            .remove(&batch)
            .ok_or(Status::NotReady)?;
        Rasterizer::wait_for_metal_schedule(self, owned)
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[expect(
        unsafe_code,
        reason = "forwards foreign Metal texture import to Rasterizer::import_metal_texture"
    )]
    unsafe fn import_metal_texture_raw(
        &self,
        texture: *const c_void,
        size: [u32; 2],
        release: Box<dyn FnOnce() + Send + Sync>,
    ) -> Option<embedder::GpuImageBox> {
        // SAFETY: caller guarantees texture remains live until `release` runs.
        unsafe { Rasterizer::import_metal_texture(self, texture, size, release) }
            .map(embedder::GpuImageBox::new)
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[expect(
        unsafe_code,
        reason = "MetalTexture holds a retained immutable MTLTexture pointer"
    )]
    fn import_metal_frame(
        &self,
        texture: &embedder::plugin::MetalTexture,
        chroma: Option<&embedder::plugin::MetalNv12Chroma>,
        size: [u32; 2],
        geometry: embedder::plugin::FrameGeometry,
        converted: bool,
    ) -> Option<embedder::GpuImageBox> {
        let mut image = if let Some(chroma) = chroma {
            self.import_metal_planes(texture, chroma, size)
        } else {
            let lease = texture.clone();
            // SAFETY: the SDK constructor requires an immutable, retained Metal texture.
            unsafe { self.import_metal_texture(texture.as_ptr(), size, move || drop(lease)) }
        }?;
        image.geometry = geometry;
        if converted {
            image.upload.external_direct_import = 0;
            image.upload.external_gpu_convert = 1;
        }
        Some(embedder::GpuImageBox::new(image))
    }

    #[cfg(any(target_os = "android", target_env = "ohos"))]
    fn supports_hardware_buffers(&self) -> bool {
        Rasterizer::supports_hardware_buffers(self)
    }

    #[cfg(any(target_os = "android", target_env = "ohos"))]
    #[expect(
        unsafe_code,
        reason = "forwards native hardware buffer import to Rasterizer::import_hardware_buffer"
    )]
    unsafe fn import_hardware_buffer(
        &self,
        buffer: embedder::types::HardwareBufferHandle,
        acquire_fence: Option<std::os::fd::OwnedFd>,
        size: PixelSize,
        release: Box<dyn FnOnce() + Send + Sync>,
    ) -> Result<Option<embedder::GpuImageBox>, Status> {
        // SAFETY: caller guarantees buffer lifetime until `release` runs.
        unsafe { Rasterizer::import_hardware_buffer(self, buffer, acquire_fence, size, release) }
            .map(|opt| opt.map(embedder::GpuImageBox::new))
    }

    fn upload_rgba(&self, width: u32, height: u32, rgba: &[u8]) -> Option<embedder::GpuImageBox> {
        let factory = self.texture_factory()?;
        let mut batch = factory.begin_batch::<()>();
        if !batch.stage_rgba((), width, height, rgba) {
            return None;
        }
        let mut uploaded = batch.submit().ok()?;
        uploaded
            .pop()
            .map(|item| embedder::GpuImageBox::new(item.image))
    }
}

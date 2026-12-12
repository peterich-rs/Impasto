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
mod playback;
mod profiler;
mod runtime_effect;
mod shaper;
mod status;
mod surface;
mod textures;

#[cfg(test)]
mod tests;

#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use engine::scene::{
    Command, CompositorSnapshot, Layer, LayerId, LayerTree, SceneChanges, SceneDelta,
    compositor_layer_samples,
    image::{GPU_VIEW_TEXTURE_PREFIX, is_inline_source},
};
#[cfg(any(target_os = "ios", target_os = "macos"))]
use rustc_hash::FxHashSet;

pub use damage::{DamageRect, PARTIAL_REDRAW_MAX_FRACTION};
pub use fonts::{FontLibrary, ShapeStats};
pub use gpu_view::{GpuContext, GpuViewError, GpuViewFormat, GpuViewId, GpuViewProducer};
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use metal::MetalSliceBatch;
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

impl GpuBackend {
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
}

struct DeviceState {
    generation: u64,
    textures: textures::TextureCache,
    /// GPU resource leases kept alive across the frames still in flight.
    /// Headless CPU targets drop textures immediately and do not retire frames.
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    retired_frames: VecDeque<Vec<Arc<dyn Any + Send + Sync>>>,
    gpu: RefCell<Option<GpuBackend>>,
}

impl DeviceState {
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    fn advance_retired_frames(&mut self) {
        let newly_retired = self.textures.take_retired_leases();
        self.retired_frames.push_back(newly_retired);
        while self.retired_frames.len() > 2 {
            self.retired_frames.pop_front();
        }
    }
}

impl Drop for DeviceState {
    fn drop(&mut self) {
        if let Some(gpu) = self.gpu.get_mut().as_mut() {
            gpu.sync_idle();
        }
        self.textures.clear();
        let _ = self.textures.take_retired_leases();
        #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
        self.retired_frames.clear();
        *self.gpu.get_mut() = None;
    }
}

struct Frame {
    tree: Arc<LayerTree>,
    scale: f32,
    views: Arc<[u64]>,
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    slices: Vec<FxHashSet<LayerId>>,
    previous_revision: u64,
    revision: u64,
    has_gpu_views: bool,
    damage: DamageRect,
    compositor_overrides: HashMap<LayerId, Layer>,
    shader_uniform_overrides: HashMap<LayerId, Vec<(u8, f32)>>,
}

pub struct Rasterizer {
    options: RasterOptions,
    fonts: FontLibrary,
    gpu_views: gpu_view::GpuViews,
    effects: runtime_effect::RuntimeEffectCache,
    device: Option<DeviceState>,
    frame: Option<Frame>,
    stats: SubmitStats,
    effect_failures: Vec<EffectFailure>,
    revision_counter: u64,
    gpu_frame: Option<u64>,
    gpu_sample: GpuSample,
    render_time_ms: f64,
    first_render_ms: Option<f64>,
    resources_ready: Option<Arc<dyn Fn() + Send + Sync>>,
    resource_prepare_deadline: Option<Instant>,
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
            device: None,
            frame: None,
            stats: SubmitStats::default(),
            effect_failures: Vec::new(),
            revision_counter: 0,
            gpu_frame: None,
            gpu_sample: GpuSample::default(),
            render_time_ms: 0.0,
            first_render_ms: None,
            resources_ready: None,
            resource_prepare_deadline: None,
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
            #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
            retired_frames: VecDeque::new(),
            gpu: RefCell::new(None),
        });
        generation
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
        self.pipeline_cache_dir = Some(directory);
    }

    pub fn enable_gpu_timing(&mut self) {
        self.options.enable_gpu_timing = true;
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
        self.device = None;
        self.frame = None;
    }

    pub fn begin_gpu_frame(&mut self, frame_id: Option<u64>) {
        self.gpu_frame = frame_id;
        self.gpu_sample = GpuSample {
            frame_id: frame_id.unwrap_or(0),
            device_generation: self.device.as_ref().map_or(0, |d| d.generation),
            status: GpuTimingStatus::Disabled,
        };
        self.stats.acquire = Duration::ZERO;
        self.stats.surface_present = Duration::ZERO;
        self.stats.submit_done = None;
    }

    pub fn gpu_sample(&self) -> GpuSample {
        self.gpu_sample
    }

    pub fn gpu_timings_pending(&self) -> bool {
        false
    }

    pub fn drain_gpu_timings(&mut self) -> Vec<GpuTimingUpdate> {
        Vec::new()
    }

    pub fn retire_gpu_timings(&mut self) -> Vec<GpuTimingUpdate> {
        Vec::new()
    }

    pub fn texture_factory(&self) -> Option<TextureFactory> {
        self.device
            .as_ref()
            .map(|device| TextureFactory::new(device.generation))
    }

    pub fn update_texture_geometry(
        &mut self,
        source: &str,
        geometry: impasto::FrameGeometry,
    ) -> bool {
        self.device
            .as_mut()
            .is_some_and(|device| device.textures.update_geometry(source, geometry))
    }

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
        }
    }

    pub fn invalidate_textures(&mut self) {
        if let Some(device) = self.device.as_mut() {
            device.textures.clear();
        }
    }

    pub fn invalidate_pictures(&mut self) {}

    pub fn set_resource_wake(&mut self, notify: impl Fn() + Send + Sync + 'static) {
        self.resources_ready = Some(Arc::new(notify));
    }

    pub fn set_resource_prepare_deadline(&mut self, deadline: Option<Instant>) {
        self.resource_prepare_deadline = deadline;
    }

    pub fn set_resource_viewport(&mut self, _pixels: Option<PixelSize>) {}

    pub fn collect_resources(&mut self) -> bool {
        false
    }

    pub fn trim(&mut self) {
        self.fonts.sweep();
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

    pub fn submit_scene<'pixels>(
        &mut self,
        tree: Arc<LayerTree>,
        point_scale: f32,
        _delta: Option<&SceneDelta>,
        mut resolve: impl FnMut(&str) -> Option<ImagePixels<'pixels>>,
    ) -> Result<SubmitInfo, Status> {
        if !point_scale.is_finite() || point_scale <= 0.0 {
            return Err(Status::BadScene);
        }
        let started = Instant::now();
        let generation = self.ensure_device();
        let gpu_views = &self.gpu_views;
        let device = self.device.as_mut().ok_or(Status::NotReady)?;

        for picture in &tree.pictures {
            for (source, required) in picture.images() {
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
                    } else if *required {
                        return Err(Status::NotReady);
                    }
                    continue;
                }
                if let Some(pixels) = resolve(source) {
                    device
                        .textures
                        .upload_from_pixels(generation, source, pixels)?;
                } else if *required {
                    return Err(Status::NotReady);
                }
            }
        }

        let image_upload = device.textures.take_upload_stats();
        let texture_count = u32::try_from(device.textures.entries.len()).unwrap_or(u32::MAX);

        self.revision_counter = self.revision_counter.wrapping_add(1);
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
        let views: Arc<[u64]> = Arc::from(views);
        let stats = SubmitStats {
            damage: DamageRect::Full,
            layer_count: u32::try_from(tree.layers.len()).unwrap_or(u32::MAX),
            pictures: u32::try_from(tree.pictures.len()).unwrap_or(u32::MAX),
            textures: texture_count,
            image_upload,
            picture_prepare: started.elapsed(),
            ..Default::default()
        };
        let previous_revision = self.frame.as_ref().map_or(0, |frame| frame.revision);
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        let slices = playback::compute_platform_view_slices(&tree);
        self.frame = Some(Frame {
            tree,
            scale: point_scale,
            views: Arc::clone(&views),
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            slices,
            previous_revision,
            revision: self.revision_counter,
            has_gpu_views,
            damage: DamageRect::Full,
            compositor_overrides: HashMap::new(),
            shader_uniform_overrides: HashMap::default(),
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
        let Some(frame) = self.frame.as_mut() else {
            return Ok(None);
        };
        if matches!(delta.changes, SceneChanges::Topology) || (frame.scale - scale).abs() > 1e-4 {
            return Ok(None);
        }
        let started = Instant::now();
        let picture_rebuilt = match &delta.changes {
            SceneChanges::LayerValues => 0,
            SceneChanges::Pictures(updates) => u32::try_from(updates.len()).unwrap_or(u32::MAX),
            SceneChanges::Topology => return Ok(None),
        };
        let picture_total = u32::try_from(tree.pictures.len()).unwrap_or(u32::MAX);
        self.revision_counter = self.revision_counter.wrapping_add(1);
        frame.previous_revision = frame.revision;
        frame.revision = self.revision_counter;
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        {
            frame.slices = playback::compute_platform_view_slices(tree);
        }
        frame.tree = Arc::clone(tree);
        frame.scale = scale;
        frame.compositor_overrides.clear();
        frame.shader_uniform_overrides.clear();
        frame.damage = DamageRect::Full;

        let stats = SubmitStats {
            delta_applied: true,
            picture_rebuilt,
            picture_reused: picture_total.saturating_sub(picture_rebuilt),
            damage: DamageRect::Full,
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
            frame.damage = DamageRect::Full;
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
        if !samples.is_empty() {
            if let Some(overrides) =
                compositor_layer_samples(&frame.tree.layers, &frame.tree.tracks, &samples)
            {
                frame.compositor_overrides = overrides;
            }
            frame.shader_uniform_overrides.clear();
            for (track, sample) in frame.tree.tracks.iter().zip(&samples) {
                if let engine::scene::CompositorProp::ShaderUniform(slot) = track.prop {
                    frame
                        .shader_uniform_overrides
                        .entry(track.layer)
                        .or_default()
                        .push((slot, sample.value));
                }
            }
            frame.damage = DamageRect::Full;
            frame.previous_revision = frame.revision;
            frame.revision = frame.revision.wrapping_add(1);
            self.stats.damage = frame.damage;
        }
        Some(CompositorSnapshot { target_ms, samples })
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
        for (source, img) in rendered {
            device.textures.install(&source, img);
        }
    }

    pub fn supports_hardware_buffers(&self) -> bool {
        #[cfg(target_os = "android")]
        {
            self.device
                .as_ref()
                .is_some_and(|device| match device.gpu.borrow_mut().as_mut() {
                    Some(GpuBackend::Vulkan(vk_ctx)) => vk_ctx.ahb_supported(),
                    _ => false,
                })
        }
        #[cfg(not(target_os = "android"))]
        {
            false
        }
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

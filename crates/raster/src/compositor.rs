//! Ordered scene replay, clipping, and offscreen composition.

mod canvas;
mod clip;
mod draw;
mod draw_list;
mod effects;
mod glyph_prepare;
mod instances;
mod layers;
mod output;
mod passes;
mod picture;
mod root_reads;
mod runtime_effect;

use crate::profiler::Capture;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::HashSet;
use std::sync::Arc;

use engine::scene::{LayerId, LayerTree, PictureId};

use bytemuck::Zeroable;

use crate::arena::{Address, DynamicGroup, Extra, FrameArena, PaintPage};
use crate::atlas::{Atlas, AtlasBinding, AtlasStats, SubpixelPosition};
use crate::batch::{self, GlyphVertex, PaintExtra, RectInstance};
use crate::compiler::{self, Affine, CompiledPicture, Group, PictureBounds};
use crate::gpu::Gpu;
use crate::pipelines::{
    self, BlendKey, ParamsUniform, PipelineCache, PipelineId, PipelineKind, Target, ViewUniform,
};
use crate::{FontLibrary, Status, textures::TextureStore};
use clip::{add_corner_clip, add_rect_clip, merge_clip};
use draw_list::DrawList;
use effects::FullPass;
pub(crate) use glyph_prepare::{GlyphChanges, GlyphScene};
pub(crate) use output::{OutputFormat, PreparedOutput};
use passes::{DeferredRootPass, DrawPass, PassInputs, frame_encoder, pass_timestamps};
type Attachment = wgpu::TextureView;

const POOL_LIMIT: usize = 96;
const MASK_LIMIT: usize = 192;
const MASK_BYTES: u64 = 8 * 1024 * 1024;
const MIN_POOL_BYTES: u64 = 64 * 1024 * 1024;
const MAX_POOL_BYTES: u64 = 512 * 1024 * 1024;
const POOL_VIEWPORT_MULTIPLIER: u64 = 6;

pub(crate) struct Compositor {
    atlas: Atlas,
    glyph_wake: Option<Arc<dyn Fn() + Send + Sync>>,
    glyph_prefetch_deadline: Option<std::time::Instant>,
    has_submitted: bool,
    pipelines: PipelineCache,
    warm_formats: Vec<wgpu::TextureFormat>,
    pool: AttachmentPool,
    white: wgpu::TextureView,
    white_mask_group: wgpu::BindGroup,
    linear: wgpu::Sampler,
    nearest: wgpu::Sampler,
    render_stats: RenderStats,
    arena: FrameArena,
    draw_lists: Vec<DrawList>,
    rect_scratch: Vec<batch::RectVertex>,
    paint_scratch: Vec<Option<(PaintPage, u32)>>,
    glyph_scratch: Vec<GlyphVertex>,
    image_scratch: Vec<batch::ImageVertex>,
    last_viewport: Option<[u32; 2]>,
    runtime_effects: crate::runtime_effect::RuntimeEffects,
    runtime_texture_groups: FxHashMap<
        [wgpu::TextureView; engine::scene::MAX_SHADER_TEXTURES],
        runtime_effect::TextureGroup,
    >,
    pub(super) effect_seconds: f32,
    image_groups: FxHashMap<(Vec<wgpu::TextureView>, bool), wgpu::BindGroup>,
    composites: FxHashMap<(wgpu::TextureView, wgpu::TextureView), wgpu::BindGroup>,
    masks: FxHashMap<MaskKey, CachedMask>,
    mask_views: FxHashSet<Attachment>,
    masks_pending_submission: bool,
    masks_full: bool,
    offscreen_live_bytes: u64,
    frame_active: bool,
    trim_pending: bool,
    blur_groups: FxHashMap<(wgpu::TextureView, wgpu::TextureView, wgpu::Buffer), wgpu::BindGroup>,
    transient: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct MaskKey {
    area: [u32; 4],
    scale: u32,
    shapes: smallvec::SmallVec<[MaskShapeKey; 4]>,
}

struct CachedMask {
    image: Image,
    offset: [u32; 2],
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct MaskShapeKey {
    rect: [u32; 4],
    radius: u32,
    corners: Option<[u32; 5]>,
    transform: [u32; 6],
    mesh: Option<compiler::ClipPathKey>,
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
    /// Backdrop snapshots, blur and composition operations.
    pub backdrop_passes: u32,
    /// Successfully recorded effect draws, including draws sharing a pass.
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
    /// Percentage of the target written by the frame.
    pub damage_area_pct: f32,
    pub transient_bytes: u64,
    pub synchronous_pipeline_compiles: u32,
    pub occluded_siblings: u32,
    pub unbounded_glyph_runs: u32,
}

pub(crate) struct Scene<'a> {
    pub tree: &'a LayerTree,
    pub sibling_tails: &'a [LayerId],
    pub sampled_layers: &'a FxHashMap<LayerId, engine::scene::Layer>,
    pub pictures: &'a FxHashMap<PictureId, Arc<CompiledPicture>>,
    pub fonts: &'a FontLibrary,
    pub textures: &'a TextureStore,
    pub shader_uniforms: &'a crate::runtime_effect::ShaderUniformOverrides,
    pub scale: f32,
    pub slice: Option<&'a HashSet<LayerId>>,
    pub may_read_root: bool,
    pub allows_partial_redraw: bool,
}

impl<'a> Scene<'a> {
    fn layer(&self, id: LayerId) -> Option<&'a engine::scene::Layer> {
        self.sampled_layers
            .get(&id)
            .or_else(|| self.tree.layers.get(id.0 as usize))
    }
}

#[derive(Clone)]
struct Image {
    view: Attachment,
    storage_view: Option<wgpu::TextureView>,
    size: [u32; 2],
    logical: [u32; 2],
    origin: [u32; 2],
    pixel_scale: [f32; 2],
    format: wgpu::TextureFormat,
    samples: u32,
    usage: wgpu::TextureUsages,
    material: Option<Arc<pipelines::MaterialCache>>,
}

impl Image {
    fn new(gpu: &Gpu, size: [u32; 2], format: wgpu::TextureFormat, samples: u32) -> Self {
        Self::with_usage(gpu, size, format, samples, Self::usage(samples))
    }

    fn usage(samples: u32) -> wgpu::TextureUsages {
        use wgpu::TextureUsages as U;
        if samples > 1 {
            U::RENDER_ATTACHMENT
        } else {
            U::RENDER_ATTACHMENT | U::TEXTURE_BINDING | U::COPY_SRC | U::COPY_DST
        }
    }

    fn with_usage(
        gpu: &Gpu,
        size: [u32; 2],
        format: wgpu::TextureFormat,
        samples: u32,
        usage: wgpu::TextureUsages,
    ) -> Self {
        let storage_srgb = format.is_srgb() && usage.contains(wgpu::TextureUsages::STORAGE_BINDING);
        let srgb_view = [format];
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("impasto offscreen"),
            size: extent(size),
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format: if storage_srgb {
                format.remove_srgb_suffix()
            } else {
                format
            },
            usage,
            view_formats: if storage_srgb { &srgb_view } else { &[] },
        });
        let (view, storage_view) = if storage_srgb {
            (
                texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(format),
                    usage: Some(wgpu::TextureUsages::TEXTURE_BINDING),
                    ..Default::default()
                }),
                Some(texture.create_view(&wgpu::TextureViewDescriptor {
                    usage: Some(wgpu::TextureUsages::STORAGE_BINDING),
                    ..Default::default()
                })),
            )
        } else {
            let view = texture.create_view(&Default::default());
            let storage = usage
                .contains(wgpu::TextureUsages::STORAGE_BINDING)
                .then(|| view.clone());
            (view, storage)
        };
        Self {
            view,
            storage_view,
            size,
            logical: size,
            origin: [0; 2],
            pixel_scale: [1.0; 2],
            format,
            samples,
            usage,
            material: Some(Arc::default()),
        }
    }

    fn output(view: &wgpu::TextureView, format: wgpu::TextureFormat, size: [u32; 2]) -> Self {
        Self {
            view: view.clone(),
            storage_view: None,
            size,
            logical: size,
            origin: [0; 2],
            pixel_scale: [1.0; 2],
            format,
            samples: 1,
            usage: view.texture().usage(),
            material: Some(Arc::default()),
        }
    }

    fn area(&self) -> [u32; 4] {
        [
            self.origin[0],
            self.origin[1],
            self.logical[0],
            self.logical[1],
        ]
    }

    fn local(&self, area: [u32; 4]) -> [u32; 4] {
        [
            area[0] - self.origin[0],
            area[1] - self.origin[1],
            area[2],
            area[3],
        ]
    }

    fn uv_bounds(&self) -> [f32; 4] {
        let [w, h] = self.size.map(|v| v as f32);
        [
            0.5 / w,
            0.5 / h,
            (self.logical[0] as f32 - 0.5) / w,
            (self.logical[1] as f32 - 0.5) / h,
        ]
    }

    fn bytes(&self) -> u64 {
        let channels = match self.format {
            wgpu::TextureFormat::R8Unorm => 1,
            wgpu::TextureFormat::Rgba16Float => 8,
            _ => 4,
        };
        u64::from(self.size[0]) * u64::from(self.size[1]) * u64::from(self.samples) * channels
    }
}

impl Compositor {
    pub fn new(gpu: &Gpu, surface_format: Option<wgpu::TextureFormat>) -> Result<Self, Status> {
        let white = Image::new(gpu, [1, 1], wgpu::TextureFormat::Rgba8Unorm, 1);
        let white_view = white.view;
        gpu.queue.write_texture(
            white_view.texture().as_image_copy(),
            &[255; 4],
            Default::default(),
            extent([1, 1]),
        );
        let mut pipelines = PipelineCache::new(gpu);
        let mut warm_formats = Vec::new();
        if std::env::var("IMPASTO_PREWARM").as_deref() != Ok("0") {
            let format = surface_format.unwrap_or(wgpu::TextureFormat::Rgba8UnormSrgb);
            pipelines.prewarm(gpu, format, surface_format.is_some())?;
            warm_formats.push(format);
        }
        let linear = pipelines::linear_sampler(gpu);
        let white_mask_group = pipelines::bind_group(
            gpu,
            &pipelines.layouts.material,
            &[
                wgpu::BindingResource::TextureView(&white_view),
                wgpu::BindingResource::Sampler(&linear),
            ],
        );
        Ok(Self {
            atlas: Atlas::new(gpu),
            glyph_wake: None,
            glyph_prefetch_deadline: None,
            has_submitted: false,
            pipelines,
            warm_formats,
            pool: AttachmentPool::default(),
            white: white_view,
            white_mask_group,
            linear,
            nearest: pipelines::nearest_sampler(gpu),
            render_stats: RenderStats::default(),
            arena: FrameArena::new(gpu),
            draw_lists: Vec::new(),
            rect_scratch: Vec::new(),
            paint_scratch: Vec::new(),
            glyph_scratch: Vec::new(),
            image_scratch: Vec::new(),
            last_viewport: None,
            runtime_effects: crate::runtime_effect::RuntimeEffects::default(),
            runtime_texture_groups: FxHashMap::default(),
            effect_seconds: 0.0,
            image_groups: FxHashMap::default(),
            composites: FxHashMap::default(),
            masks: FxHashMap::default(),
            mask_views: FxHashSet::default(),
            masks_pending_submission: false,
            masks_full: false,
            offscreen_live_bytes: 0,
            frame_active: false,
            trim_pending: false,
            blur_groups: FxHashMap::default(),
            transient: gpu.adapter.get_info().transient_saves_memory == Some(true),
        })
    }

    pub fn prewarm_surface(&mut self, gpu: &Gpu, format: wgpu::TextureFormat) {
        if std::env::var("IMPASTO_PREWARM").as_deref() == Ok("0") {
            return;
        }
        if let Err(error) = self.pipelines.prewarm(gpu, format, true) {
            tracing::debug!(target: "impasto::startup", ?error, "surface pipeline prewarm failed");
            return;
        }
        for format in [format, wgpu::TextureFormat::Rgba8UnormSrgb] {
            if !self.warm_formats.contains(&format) {
                self.warm_formats.push(format);
            }
        }
    }

    pub(crate) fn note_viewport(&mut self, pixels: Option<[u32; 2]>) {
        if self.last_viewport != pixels || pixels.is_none() {
            self.last_viewport = pixels;
            self.atlas.set_prepare_owner(None);
            self.glyph_prefetch_deadline = None;
            self.has_submitted = false;
        }
    }

    pub(crate) fn collect_resources(&mut self) -> bool {
        self.atlas.collect_prepared()
    }

    pub fn begin_frame(
        &mut self,
        gpu: &Gpu,
        wake: Option<&Arc<dyn Fn() + Send + Sync>>,
        deadline: Option<std::time::Instant>,
    ) -> Result<(), Status> {
        let wake = wake.filter(|_| crate::prepare::pool().is_some());
        self.glyph_wake = wake.cloned();
        let prefetched = self.glyph_prefetch_deadline.take();
        let budget = if self.has_submitted {
            glyph_prepare::PREPARE_BUDGET
        } else {
            glyph_prepare::COLD_MASK_BUDGET
        };
        let initial = std::time::Instant::now() + budget;
        self.atlas.set_deadline(wake.map(|_| {
            deadline
                .into_iter()
                .chain(prefetched)
                .fold(initial, std::cmp::min)
        }));
        // A new frame also closes a discarded encoding transaction.
        if self.trim_pending {
            self.trim_resources();
        }
        self.arena.reset(gpu)?;
        self.frame_active = true;
        self.atlas.begin_frame();
        if self.masks_pending_submission || self.masks_full {
            self.clear_masks();
        }
        self.offscreen_live_bytes = 0;
        self.render_stats = RenderStats::default();
        self.pipelines.reset_frame_compiles();
        Ok(())
    }

    pub fn flush(
        &mut self,
        gpu: &Gpu,
    ) -> Result<(AtlasStats, Option<wgpu::CommandBuffer>), Status> {
        let mut prelude = None;
        self.arena.flush(gpu, &mut prelude)?;
        self.atlas.flush(gpu, &mut prelude);
        let pool_changed = self.pool.finish_frame();
        let uniforms_replaced = self.arena.take_uniform_replacements();
        if pool_changed {
            let pooled = |view: &wgpu::TextureView| {
                *view == self.white
                    || self.pool.views.contains(view)
                    || self.mask_views.contains(view)
            };
            self.composites
                .retain(|(backdrop, mask), _| pooled(backdrop) && pooled(mask));
            self.runtime_texture_groups.retain(|views, group| {
                views
                    .iter()
                    .zip(group.backdrops)
                    .all(|(view, backdrop)| !backdrop || pooled(view))
            });
            self.blur_groups
                .retain(|(source, target, _), _| pooled(source) && pooled(target));
        }
        if uniforms_replaced {
            self.blur_groups
                .retain(|(_, _, buffer), _| self.arena.owns_uniform_buffer(buffer));
        }
        self.render_stats.pooled_texture_bytes = self.pool.bytes + self.pool.mask_bytes;
        self.render_stats.buffers_created += self.arena.buffers_created;
        self.render_stats.mesh_upload_bytes += self.arena.mesh_upload_bytes;
        self.render_stats.bind_groups_created += self.arena.bind_groups_created;
        let [vertex_bytes, uniform_bytes, stop_bytes, extra_bytes] = self.arena.bytes_uploaded();
        self.render_stats.vertex_bytes += vertex_bytes;
        self.render_stats.uniform_bytes += uniform_bytes;
        self.render_stats.stop_bytes += stop_bytes;
        self.render_stats.extra_bytes += extra_bytes;
        self.render_stats.synchronous_pipeline_compiles = self.pipelines.frame_compiles();
        let atlas_stats = self.atlas.take_stats();
        self.render_stats.atlas_upload_bytes = atlas_stats.upload_bytes;
        self.render_stats.copy_pixels += atlas_stats.copy_pixels;
        self.frame_active = false;
        if self.trim_pending {
            self.trim_resources();
        }
        Ok((atlas_stats, prelude.map(wgpu::CommandEncoder::finish)))
    }

    pub fn submitted(&mut self, gpu: &Gpu, index: wgpu::SubmissionIndex) {
        self.has_submitted = true;
        self.masks_pending_submission = false;
        self.arena.submitted(gpu, index);
        if !self.warm_formats.is_empty() {
            // On native drivers pipeline creation may serialize across threads.
            // Start background effects when the first frame is already queued.
            self.pipelines.prewarm_effects(gpu, &self.warm_formats);
            self.warm_formats.clear();
        }
    }

    pub fn evict_images(&mut self, evictions: impl Iterator<Item = crate::textures::EvictedImage>) {
        let views: Vec<_> = evictions.map(|image| image.view).collect();
        if views.is_empty() {
            return;
        }
        self.image_groups
            .retain(|(group, _), _| group.iter().all(|view| !views.contains(view)));
        self.runtime_texture_groups
            .retain(|group, _| group.iter().all(|view| !views.contains(view)));
    }

    fn finish_glyphs(&mut self, fonts: &FontLibrary) -> Result<(), Status> {
        if let Some(wake) = &self.glyph_wake
            && self.atlas.defer_remaining(fonts, wake)
        {
            return Err(Status::ResourcesPending);
        }
        Ok(())
    }

    pub fn render_stats(&self) -> RenderStats {
        self.render_stats
    }

    pub fn take_effect_failures(&mut self) -> Vec<crate::EffectFailure> {
        self.runtime_effects.take_failures()
    }

    pub fn trim(&mut self) {
        if self.frame_active {
            // Earlier UIKit slices can still reference data waiting for flush.
            self.trim_pending = true;
        } else {
            self.trim_resources();
        }
    }

    pub fn discard_frame(&mut self) {
        self.frame_active = false;
        if self.trim_pending {
            self.trim_resources();
        }
    }

    fn trim_resources(&mut self) {
        self.trim_pending = false;
        self.atlas.trim();
        self.pool.clear();
        self.image_groups.clear();
        self.composites.clear();
        self.runtime_texture_groups.clear();
        self.blur_groups.clear();
        self.arena.trim();
        self.rect_scratch = Vec::new();
        self.paint_scratch = Vec::new();
        self.glyph_scratch = Vec::new();
        self.image_scratch = Vec::new();
        self.clear_masks();
    }

    fn clear_masks(&mut self) {
        self.composites
            .retain(|(_, mask), _| !self.mask_views.contains(mask));
        self.masks.clear();
        self.mask_views.clear();
        self.pool.mask_bytes = 0;
        self.masks_pending_submission = false;
        self.masks_full = false;
    }

    fn cache_mask(&mut self, key: MaskKey, image: &Image, offset: [u32; 2]) -> bool {
        let new_view = !self.mask_views.contains(&image.view);
        let bytes = if new_view { image.bytes() } else { 0 };
        // Large, one-off masks still use the regular frame attachment pool.
        if bytes > MASK_BYTES {
            return false;
        }
        if self.masks.len() == MASK_LIMIT || self.pool.mask_bytes + bytes > MASK_BYTES {
            self.masks_full = true;
            return false;
        }
        if new_view {
            self.mask_views.insert(image.view.clone());
            self.pool.leased.remove(&image.view);
            self.pool.keep_mask(bytes);
        }
        self.masks.insert(
            key,
            CachedMask {
                image: image.clone(),
                offset,
            },
        );
        self.masks_pending_submission = true;
        true
    }
}

#[derive(Clone, Copy)]
enum ImageSource<'a> {
    External(&'a crate::GpuImage),
    Pooled(&'a Image),
}

impl<'a> ImageSource<'a> {
    fn material(self, frame: &mut Frame<'_>, nearest: bool) -> PassBinding {
        let image = match self {
            Self::External(image) => image,
            Self::Pooled(image) => return frame.sample_attachment(image, nearest),
        };
        let (view, cache) = (image.view(), image.material.as_ref());
        let compositor = &mut frame.compositor;
        let sampler = if nearest {
            &compositor.nearest
        } else {
            &compositor.linear
        };
        let (group, created) = match (self.nv12(), &compositor.pipelines.layouts.external_image) {
            (Some(planes), Some(layout)) => {
                cache.nv12(frame.gpu, layout, view, planes, sampler, nearest)
            }
            _ => cache.get(
                frame.gpu,
                &compositor.pipelines.layouts.material,
                view,
                sampler,
                nearest,
            ),
        };
        compositor.render_stats.bind_groups_created += u32::from(created);
        PassBinding::Ready(group)
    }

    fn nv12(self) -> Option<&'a crate::textures::Nv12Planes> {
        match self {
            Self::External(image) => image.nv12(),
            Self::Pooled(_) => None,
        }
    }

    fn transform_bits(self) -> u32 {
        match self {
            Self::External(image) => image.geometry.transform.to_bits(),
            Self::Pooled(_) => 0,
        }
    }

    fn premultiplied_srgb(self) -> bool {
        matches!(self, Self::External(image) if image.premultiplied_srgb)
    }
}

struct PictureReplay<'a> {
    layer: LayerId,
    picture: &'a CompiledPicture,
    origin: Affine,
    group_bounds: Option<Vec<PictureBounds>>,
}

impl PictureReplay<'_> {
    fn group(&self, id: usize) -> Result<Group, Status> {
        let mut group = *self.picture.groups.get(id).ok_or(Status::BadScene)?;
        group.content = self
            .group_bounds
            .as_ref()
            .map_or_else(|| group.content.transform(self.origin), |bounds| bounds[id]);
        Ok(group)
    }
}

struct Frame<'a> {
    output: &'a Image,
    root_reads: root_reads::RootReads,
    reader: root_reads::Reader,
    tail_source: Option<Attachment>,
    gpu: &'a Gpu,
    scene: Scene<'a>,
    compositor: &'a mut Compositor,
    command: wgpu::CommandEncoder,
    pending: Option<DrawPass>,
    // Keep the main target open logically while encoding its input textures.
    // A target read or an incompatible attachment ends the current segment.
    main_pass: Option<DrawPass>,
    track_main_damage: bool,
    root_damage: Option<[u32; 4]>,
    main_inputs: PassInputs,
    late_acquire: bool,
    deferred_root: Option<DeferredRootPass>,
    canvas_atlas: Option<canvas::CanvasAtlas>,
    mask_atlas: Option<clip::MaskAtlas>,
    frame_masks: Vec<Image>,
    clears: smallvec::SmallVec<[(Attachment, wgpu::Color); 4]>,
    root: Attachment,
    main: Attachment,
    capture: Option<(&'a mut Capture, Option<usize>)>,
    size: [u32; 2],
    working: wgpu::TextureFormat,
    straight_alpha: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum PassBinding {
    Ready(wgpu::BindGroup),
    Sample(ImageBinding),
}

#[derive(Clone)]
struct ImageBinding {
    view: Attachment,
    cache: Option<Arc<pipelines::MaterialCache>>,
    nearest: bool,
}

impl PartialEq for ImageBinding {
    fn eq(&self, other: &Self) -> bool {
        self.view == other.view && self.nearest == other.nearest
    }
}

impl Eq for ImageBinding {}

impl std::hash::Hash for ImageBinding {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.view.hash(state);
        self.nearest.hash(state);
    }
}

impl From<wgpu::BindGroup> for PassBinding {
    fn from(group: wgpu::BindGroup) -> Self {
        Self::Ready(group)
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum DrawPipeline {
    Standard(PipelineId),
    Runtime(wgpu::RenderPipeline),
}

impl DrawPipeline {
    fn get<'a>(&'a self, pipelines: &'a PipelineCache) -> &'a wgpu::RenderPipeline {
        match self {
            Self::Standard(id) => pipelines.pipeline(*id),
            Self::Runtime(pipeline) => pipeline,
        }
    }
}

#[derive(Clone)]
struct CompositeDraw {
    pipeline: PipelineId,
    globals: DynamicGroup,
    source: wgpu::BindGroup,
    composite: Option<wgpu::BindGroup>,
    effect_values: Option<(u32, DynamicGroup)>,
    immediates: Option<ParamsUniform>,
    viewport: [u32; 4],
}

impl CompositeDraw {
    fn encode(&self, pass: &mut wgpu::RenderPass<'_>, pipelines: &PipelineCache) {
        let [x, y, w, h] = self.viewport.map(|value| value as f32);
        pass.set_viewport(x, y, w, h, 0.0, 1.0);
        pass.set_pipeline(pipelines.pipeline(self.pipeline));
        pass.set_bind_group(0, &self.globals.group, self.globals.offsets());
        pass.set_bind_group(1, &self.source, &[]);
        if let Some(params) = &self.immediates {
            pass.set_immediates(0, bytemuck::bytes_of(params));
        }
        if let Some(composite) = &self.composite {
            pass.set_bind_group(2, composite, &[]);
        }
        if let Some((slot, values)) = &self.effect_values {
            pass.set_bind_group(*slot, &values.group, values.offsets());
        }
        pass.draw(0..6, 0..1);
    }
}

#[derive(Clone, Copy)]
struct GlyphTransform {
    unsnapped: Affine,
    matrix: Affine,
    scale: f32,
    pixels: f32,
    aligned: bool,
    phase_x: u32,
    buckets: u32,
}

impl GlyphTransform {
    fn new(mut matrix: Affine, scale: f32) -> Self {
        let unsnapped = matrix;
        let [a, b, c, d, x, y] = matrix;
        let aligned = b.abs() < 0.0001
            && c.abs() < 0.0001
            && (a - 1.0).abs() <= 0.001
            && (a - d).abs() < 0.0001;
        let buckets = if scale < 2.0 {
            4
        } else if scale < 2.75 {
            2
        } else {
            1
        };
        let mut phase_x = 0;
        if aligned {
            let steps = buckets as f32;
            let snapped_x = (x * scale * steps).round() / steps;
            phase_x = crate::atlas::horizontal_bucket(snapped_x, buckets);
            matrix[4] = snapped_x / scale;
            matrix[5] = (y * scale + 0.5).floor() / scale;
        }
        Self {
            unsnapped,
            matrix,
            scale,
            pixels: scale * a.hypot(b).max(c.hypot(d)).max(0.001),
            aligned,
            phase_x,
            buckets,
        }
    }

    fn translated(self, offset: [f32; 2]) -> (Self, [f32; 2]) {
        if offset == [0.0; 2] {
            return (self, offset);
        }
        let translated = Self::new(
            compiler::compose(self.unsnapped, translation(offset[0], offset[1])),
            self.scale,
        );
        if !self.aligned {
            return (translated, offset);
        }
        // Preserve the original scope's snapped origin and atlas phase while
        // expressing its glyph quad in the enclosing scope's coordinate space.
        let [a, b, c, d, x, y] = self.matrix;
        let dx = translated.matrix[4] - x;
        let dy = translated.matrix[5] - y;
        let det = a * d - b * c;
        (
            translated,
            [(d * dx - c * dy) / det, (a * dy - b * dx) / det],
        )
    }

    fn position(self, glyph: &compiler::GlyphDraw) -> Option<SubpixelPosition> {
        let [a, b, c, d, ..] = self.matrix;
        // Relative positions keep the same fractional bits across integer translations.
        self.aligned.then(|| SubpixelPosition {
            point: [
                (a * glyph.x + c * glyph.y) * self.scale
                    + self.phase_x as f32 / crate::atlas::SUBPIXEL_BUCKETS as f32,
                (b * glyph.x + d * glyph.y) * self.scale,
            ],
            buckets: self.buckets,
        })
    }

    fn local_rect(
        self,
        glyph: &compiler::GlyphDraw,
        position: Option<SubpixelPosition>,
        placement: crate::atlas::Placement,
    ) -> [f32; 4] {
        let [a, _, _, d, ..] = self.matrix;
        let [dx, dy] = position.map_or([0.0; 2], |position| {
            let [x, y] = position.point;
            [
                x.rem_euclid(1.0) / (self.scale * a),
                (y - (y + 0.5).floor()) / (self.scale * d),
            ]
        });
        [
            glyph.x - dx + placement.left as f32 / self.pixels,
            glyph.y - dy - placement.top as f32 / self.pixels,
            placement.rect.w as f32 / self.pixels,
            placement.rect.h as f32 / self.pixels,
        ]
    }
}

#[derive(Clone, Default)]
struct Coverage {
    scissor: Option<[u32; 4]>,
    mask: Option<Image>,
    mask_offset: [u32; 2],
    empty: bool,
    boxes: [[f32; 4]; 4],
    radii: [[f32; 4]; 4],
    curves: [f32; 4],
    count: usize,
}

impl Coverage {
    fn view(&self, target: &Image, scale: f32) -> ViewUniform {
        ViewUniform {
            meta: [
                scale,
                self.count as f32,
                f32::from(self.mask.is_some()),
                0.0,
            ],
            target_info: [target.origin[0] as f32, target.origin[1] as f32, 0.0, 0.0],
            mask_rect: self.mask.as_ref().map_or([0.0; 4], |mask| {
                [
                    mask.origin[0] as f32 - self.mask_offset[0] as f32,
                    mask.origin[1] as f32 - self.mask_offset[1] as f32,
                    1.0 / mask.size[0] as f32,
                    1.0 / mask.size[1] as f32,
                ]
            }),
            clip_boxes: self.boxes,
            clip_radii: self.radii,
            clip_curves: self.curves,
            ..ViewUniform::zeroed()
        }
    }
}

impl Frame<'_> {
    fn glyphs<'a>(
        &mut self,
        target: &Image,
        transform: Affine,
        clip: &Coverage,
        glyphs: impl IntoIterator<Item = &'a compiler::GlyphDraw>,
        opacity: f32,
    ) -> Result<(), Status> {
        let mut batch = std::mem::take(&mut self.compositor.glyph_scratch);
        let result = (|| {
            let mut key = AtlasBinding::default();
            let empty = self.stops(&[])?;
            let (mut active, _) = self.paint(empty, None)?;
            let atlas_scale = self.compositor.atlas.inverse_page_size();
            let geometry = GlyphTransform::new(transform, self.scene.scale);
            let view = self.geometry_view(target, geometry.matrix, clip, atlas_scale);
            let mut last_gradient: Option<(&batch::PackedGradient, [f32; 2], PaintPage, u32)> =
                None;
            let mut last_offset = [0.0; 2];
            let mut translated = (geometry, last_offset);
            for glyph in glyphs {
                if glyph.offset != last_offset {
                    last_offset = glyph.offset;
                    translated = geometry.translated(last_offset);
                }
                let (glyph_geometry, offset) = translated;
                if self
                    .area(
                        glyph
                            .local_bounds()
                            .transform(glyph_geometry.matrix)
                            .expand(1.0 / self.scene.scale),
                        target,
                    )
                    .is_none()
                {
                    continue;
                }
                let (mut vertex, binding, placement) = if let Some(rect) = glyph.decoration {
                    (
                        GlyphVertex {
                            rect,
                            uv: [0; 4],
                            color: glyph.color,
                            flags_and_layer: batch::GLYPH_DECORATION,
                            paint: u32::MAX,
                        },
                        key,
                        None,
                    )
                } else {
                    let Some((vertex, binding, placement)) =
                        self.glyph_quad(glyph, glyph_geometry)?
                    else {
                        continue;
                    };
                    (vertex, binding, Some(placement))
                };
                vertex.rect[0] += offset[0];
                vertex.rect[1] += offset[1];
                if opacity != 1.0 {
                    vertex.color = vertex.color.map(|bits| {
                        half::f16::from_f32(half::f16::from_bits(bits).to_f32() * opacity).to_bits()
                    });
                }
                let color = placement.is_some_and(|placement| placement.color);
                let (page, index) =
                    if let Some(gradient) = glyph.gradient.as_deref().filter(|_| !color) {
                        vertex.flags_and_layer |= batch::GLYPH_GRADIENT;
                        match last_gradient {
                            Some((last, last_offset, page, index))
                                if std::ptr::eq(last, gradient)
                                    && last_offset == offset
                                    && page.same_bindings(active) =>
                            {
                                (page, index)
                            }
                            _ => {
                                let inline = gradient.inline_pair();
                                let pairs = if inline.is_some() {
                                    &[][..]
                                } else {
                                    gradient.stops.as_slice()
                                };
                                let stops = self.stops(pairs)?;
                                let [start, end] = inline.unwrap_or([
                                    [0.0; 4],
                                    [gradient.radial_radii[0], gradient.radial_radii[1], 0.0, 0.0],
                                ]);
                                let (page, index) = self.paint(
                                    stops,
                                    Some(PaintExtra {
                                        geometry: gradient.geometry_at(offset),
                                        gradient: [
                                            inline.map_or(gradient.kind, |_| {
                                                batch::INLINE_LINEAR_GRADIENT
                                            }) as f32,
                                            FrameArena::stop_index(stops),
                                            (pairs.len() / 2) as f32,
                                            0.0,
                                        ],
                                        shadow: end,
                                        stroke: start,
                                        corners: [0.0; 4],
                                    }),
                                )?;
                                last_gradient = Some((gradient, offset, page, index));
                                (page, index)
                            }
                        }
                    } else {
                        // Solid glyphs can share any currently bound page.
                        (active, u32::MAX)
                    };
                if key != binding || !active.same_bindings(page) {
                    self.glyph_batch(target, clip, view, active, &batch, key, geometry.aligned)?;
                    batch.clear();
                }
                key = binding;
                active = page;
                vertex.paint = index;
                batch.push(vertex);
            }
            self.glyph_batch(target, clip, view, active, &batch, key, geometry.aligned)
        })();
        batch.clear();
        self.compositor.glyph_scratch = batch;
        result
    }

    fn glyph_quad(
        &mut self,
        glyph: &compiler::GlyphDraw,
        geometry: GlyphTransform,
    ) -> Result<Option<(GlyphVertex, AtlasBinding, crate::atlas::Placement)>, Status> {
        let position = geometry.position(glyph);
        let size = glyph.size * geometry.pixels;
        let Some(placement) =
            self.compositor
                .atlas
                .glyph(self.gpu, self.scene.fonts, glyph, size, position)
        else {
            return Ok(None);
        };
        if placement.rect.w == 0 || placement.rect.h == 0 {
            return Ok(None);
        }
        let (binding, layer) = self.compositor.atlas.binding(placement);
        let mut flags = if placement.color {
            batch::GLYPH_COLOR
        } else {
            0
        };
        if matches!(binding, AtlasBinding::Temporary { .. }) {
            flags |= batch::GLYPH_TEMPORARY_PAGE;
        }
        Ok(Some((
            GlyphVertex {
                rect: geometry.local_rect(glyph, position, placement),
                uv: self
                    .compositor
                    .atlas
                    .texels(placement)
                    .ok_or(Status::BadScene)?,
                color: glyph.color,
                flags_and_layer: flags | (layer << 8),
                paint: u32::MAX,
            },
            binding,
            placement,
        )))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one glyph batch needs target, clip, view, paint, atlas binding, and sampler mode"
    )]
    fn glyph_batch(
        &mut self,
        target: &Image,
        clip: &Coverage,
        view: ViewUniform,
        page: PaintPage,
        glyphs: &[GlyphVertex],
        key: AtlasBinding,
        nearest: bool,
    ) -> Result<(), Status> {
        if glyphs.is_empty() {
            return Ok(());
        }
        let sampler = if nearest {
            &self.compositor.nearest
        } else {
            &self.compositor.linear
        };
        let (material, created) = self.compositor.atlas.material(
            self.gpu,
            &self.compositor.pipelines.layouts.atlas,
            sampler,
            nearest,
            key,
        );
        self.compositor.render_stats.bind_groups_created += u32::from(created);
        self.read_mask(target, clip);
        let mask = self.mask_group(clip);
        let kind = if glyphs.iter().all(|glyph| glyph.flags_and_layer & 7 == 0) {
            PipelineKind::TextMask
        } else if clip.count == 0 && clip.mask.is_none() {
            PipelineKind::TextUnclipped
        } else {
            PipelineKind::Text
        };
        let extra = if matches!(kind, PipelineKind::TextMask) {
            Extra::None
        } else {
            Extra::Paint(page)
        };
        self.track_instance_rects(
            target,
            clip.scissor,
            view,
            glyphs.iter().map(|glyph| (glyph.rect, 0.0)),
        );
        if let Some(vertices) = self.compositor.arena.resident_glyphs(self.gpu, glyphs)? {
            return self.record_resident_instances(
                target,
                view,
                clip.scissor,
                kind,
                BlendKey::SrcOver,
                extra,
                material,
                Some(mask),
                vertices,
                glyphs.len(),
            );
        }
        self.record_instances(
            target,
            view,
            clip.scissor,
            kind,
            BlendKey::SrcOver,
            extra,
            material,
            Some(mask),
            glyphs,
            6,
        )
    }

    fn uniform<T: bytemuck::Pod>(&mut self, value: &T) -> Result<Address, Status> {
        self.compositor.arena.uniform(self.gpu, value)
    }

    fn effect_values(&mut self, values: &[[f32; 4]; 5]) -> Result<DynamicGroup, Status> {
        self.compositor
            .arena
            .effect_values(self.gpu, &self.compositor.pipelines.layouts, values)
    }

    fn transform(&mut self, target: &Image, t: Affine, clip: &Coverage) -> Result<Address, Status> {
        self.geometry_uniform(target, t, clip, 0.0)
    }

    fn geometry_uniform(
        &mut self,
        target: &Image,
        t: Affine,
        clip: &Coverage,
        value: f32,
    ) -> Result<Address, Status> {
        let view = self.geometry_view(target, t, clip, value);
        self.uniform(&view)
    }

    fn geometry_view(&self, target: &Image, t: Affine, clip: &Coverage, value: f32) -> ViewUniform {
        let [w, h] = target.size.map(|v| v as f32);
        let sx = 2.0 * self.scene.scale / w;
        let sy = -2.0 * self.scene.scale / h;
        let [x, y] = target.origin.map(|v| v as f32 / self.scene.scale);
        let scale = compiler::primitive_scale(t, self.scene.scale);
        let [a, b, c, d, ..] = t;
        let determinant = (a * d - b * c).abs();
        let aa = if a == d && b == -c {
            scale.recip()
        } else {
            (d.hypot(b) + c.hypot(a)) / (2.0 * determinant * self.scene.scale)
        };
        let mut view = ViewUniform {
            transform: [
                [t[0] * sx, t[1] * sy, 0.0, 0.0],
                [t[2] * sx, t[3] * sy, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [(t[4] - x) * sx - 1.0, (t[5] - y) * sy + 1.0, 0.0, 1.0],
            ],
            ..clip.view(target, scale)
        };
        view.meta[3] = value;
        if aa.is_finite() && determinant > 1e-6 {
            view.target_info[2] = aa.max(0.5e-6);
        }
        view
    }

    fn stops(&mut self, stops: &[[f32; 4]]) -> Result<Address, Status> {
        self.compositor.arena.stops(self.gpu, stops)
    }

    fn paint(
        &mut self,
        stops: Address,
        paint: Option<PaintExtra>,
    ) -> Result<(PaintPage, u32), Status> {
        self.compositor.arena.paint(self.gpu, stops, paint)
    }

    fn globals(&mut self, view: Address, extra: Extra) -> DynamicGroup {
        self.compositor
            .arena
            .group(self.gpu, &self.compositor.pipelines.layouts, view, extra)
    }

    fn mask_group(&self, coverage: &Coverage) -> PassBinding {
        match &coverage.mask {
            Some(mask) => self.sample_attachment(mask, false),
            None => PassBinding::Ready(self.compositor.white_mask_group.clone()),
        }
    }

    fn sample_attachment(&self, image: &Image, nearest: bool) -> PassBinding {
        PassBinding::Sample(ImageBinding {
            view: image.view.clone(),
            cache: image.material.clone(),
            nearest,
        })
    }

    fn composite_group(
        &mut self,
        backdrop: Option<wgpu::TextureView>,
        mask: Option<wgpu::TextureView>,
    ) -> wgpu::BindGroup {
        let compositor = &mut self.compositor;
        let key = (
            backdrop.unwrap_or_else(|| compositor.white.clone()),
            mask.unwrap_or_else(|| compositor.white.clone()),
        );
        if compositor.composites.len() >= 128 && !compositor.composites.contains_key(&key) {
            compositor.composites.clear();
        }
        compositor
            .composites
            .entry(key)
            .or_insert_with_key(|(backdrop, mask)| {
                compositor.render_stats.bind_groups_created += 1;
                pipelines::bind_group(
                    self.gpu,
                    &compositor.pipelines.layouts.composite,
                    &[
                        wgpu::BindingResource::TextureView(backdrop),
                        wgpu::BindingResource::Sampler(&compositor.linear),
                        wgpu::BindingResource::TextureView(mask),
                    ],
                )
            })
            .clone()
    }
}

struct AttachmentPool {
    images: Vec<Image>,
    views: FxHashSet<wgpu::TextureView>,
    leased: FxHashSet<wgpu::TextureView>,
    evicted: bool,
    bytes: u64,
    mask_bytes: u64,
    budget_bytes: u64,
}

impl Default for AttachmentPool {
    fn default() -> Self {
        Self {
            images: Vec::new(),
            views: FxHashSet::default(),
            leased: FxHashSet::default(),
            evicted: false,
            bytes: 0,
            mask_bytes: 0,
            budget_bytes: MIN_POOL_BYTES,
        }
    }
}

impl AttachmentPool {
    pub(super) fn configure_budget(&mut self, viewport: [u32; 2], working: wgpu::TextureFormat) {
        let channels = match working {
            wgpu::TextureFormat::R8Unorm => 1,
            wgpu::TextureFormat::Rgba16Float => 8,
            _ => 4,
        };
        let w = u64::from(passes::bucket_side(viewport[0].max(1)));
        let h = u64::from(passes::bucket_side(viewport[1].max(1)));
        let frame_bytes = w.saturating_mul(h).saturating_mul(channels);
        self.budget_bytes = frame_bytes
            .saturating_mul(POOL_VIEWPORT_MULTIPLIER)
            .clamp(MIN_POOL_BYTES, MAX_POOL_BYTES);
        while !self.images.is_empty()
            && self.bytes.saturating_add(self.mask_bytes) > self.budget_bytes
        {
            self.remove(0);
            self.evicted = true;
        }
    }

    fn take(
        &mut self,
        size: [u32; 2],
        format: wgpu::TextureFormat,
        samples: u32,
        usage: wgpu::TextureUsages,
    ) -> Option<Image> {
        let compatible = |image: &Image| {
            image.format == format && image.samples == samples && image.usage == usage
        };
        let requested = u64::from(size[0]) * u64::from(size[1]);
        let area = |image: &Image| u64::from(image.size[0]) * u64::from(image.size[1]);
        let fits = |image: &Image| {
            compatible(image)
                && (image.size == size
                    || samples == 1
                        && image.size[0] >= size[0]
                        && image.size[1] >= size[1]
                        && area(image) <= 2 * requested)
        };
        let index = self
            .images
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, image)| fits(image))
            .min_by_key(|(_, image)| area(image))
            .map(|(index, _)| index)?;
        let image = self.remove(index);
        self.leased.insert(image.view.clone());
        Some(image)
    }

    fn recycle(&mut self, image: Image) {
        let bytes = image.bytes();
        self.leased.remove(&image.view);
        let available = self.budget_bytes.saturating_sub(self.mask_bytes);
        if bytes > available {
            self.evicted = true;
            return;
        }
        while !self.images.is_empty()
            && (self.images.len() >= POOL_LIMIT
                || self
                    .bytes
                    .saturating_add(self.mask_bytes)
                    .saturating_add(bytes)
                    > self.budget_bytes)
        {
            self.remove(0);
            self.evicted = true;
        }
        self.views.insert(image.view.clone());
        if let Some(storage) = &image.storage_view {
            self.views.insert(storage.clone());
        }
        self.images.push(image);
        self.bytes += bytes;
    }

    fn keep_mask(&mut self, bytes: u64) {
        self.mask_bytes = self.mask_bytes.saturating_add(bytes);
        while !self.images.is_empty()
            && self.bytes.saturating_add(self.mask_bytes) > self.budget_bytes
        {
            self.remove(0);
            self.evicted = true;
        }
    }

    fn remove(&mut self, index: usize) -> Image {
        let image = self.images.remove(index);
        self.views.remove(&image.view);
        if let Some(storage) = &image.storage_view {
            self.views.remove(storage);
        }
        self.bytes -= image.bytes();
        image
    }

    fn finish_frame(&mut self) -> bool {
        let lost_lease = !self.leased.is_empty();
        self.leased.clear();
        std::mem::take(&mut self.evicted) || lost_lease
    }

    fn clear(&mut self) {
        self.images.clear();
        self.views.clear();
        self.leased.clear();
        self.evicted = false;
        self.bytes = 0;
        self.mask_bytes = 0;
    }
}

fn single(format: wgpu::TextureFormat) -> Target {
    Target { format, samples: 1 }
}

pub(crate) const fn extent(size: [u32; 2]) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: size[0],
        height: size[1],
        depth_or_array_layers: 1,
    }
}

fn set_rect_gradient(rect: &mut RectInstance, gradient: &batch::PackedGradient) {
    rect.flags |= batch::RECT_GRADIENT;
    rect.gradient_a = gradient.a;
    rect.shadow[..2].copy_from_slice(&gradient.radial_radii);
    rect.gradient_b = [
        gradient.kind as f32,
        0.0,
        (gradient.stops.len() / 2) as f32,
        1.0,
    ];
}

fn draw_count(len: usize) -> Result<u32, Status> {
    u32::try_from(len).map_err(|_| Status::BadScene)
}

const fn translation(x: f32, y: f32) -> Affine {
    [1.0, 0.0, 0.0, 1.0, x, y]
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the pixel halo saturates before clipping to the target"
)]
fn expand_aligned(area: [u32; 4], radius: f32, divisor: u32, limit: [u32; 4]) -> [u32; 4] {
    let halo = (3.0 * radius).ceil() as u32;
    let axis = |start: u32, length: u32, origin: u32, extent: u32| {
        let local = start - origin;
        let lo = local.saturating_sub(halo) / divisor * divisor;
        let end = local
            .saturating_add(length)
            .saturating_add(halo)
            .min(extent);
        let hi = end.div_ceil(divisor).saturating_mul(divisor).min(extent);
        (origin + lo, hi - lo)
    };
    let (x, w) = axis(area[0], area[2], limit[0], limit[2]);
    let (y, h) = axis(area[1], area[3], limit[1], limit[3]);
    [x, y, w, h]
}

fn intersect_pixels(a: [u32; 4], b: [u32; 4]) -> Option<[u32; 4]> {
    let x = a[0].max(b[0]);
    let y = a[1].max(b[1]);
    let right = (a[0] + a[2]).min(b[0] + b[2]);
    let bottom = (a[1] + a[3]).min(b[1] + b[3]);
    let w = right.checked_sub(x)?;
    let h = bottom.checked_sub(y)?;
    (w > 0 && h > 0).then_some([x, y, w, h])
}

fn intersect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let x = a[0].max(b[0]);
    let y = a[1].max(b[1]);
    [
        x,
        y,
        ((a[0] + a[2]).min(b[0] + b[2]) - x).max(0.0),
        ((a[1] + a[3]).min(b[1] + b[3]) - y).max(0.0),
    ]
}

fn set_scissor(pass: &mut wgpu::RenderPass<'_>, bounds: Option<[u32; 4]>) {
    if let Some([x, y, w, h]) = bounds {
        pass.set_scissor_rect(x, y, w, h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FontLibrary;

    fn test_compositor() -> Option<(Gpu, Compositor)> {
        let raster = crate::tests::headless(FontLibrary::default())?;
        let state = raster.device.as_ref()?;
        let gpu = state.gpu.clone();
        let compositor = Compositor::new(&gpu, None).expect("compositor");
        Some((gpu, compositor))
    }

    #[test]
    fn attachment_pool_reuses_4k_hdr_target_and_purges_bind_groups_on_shrink() {
        let Some((gpu, mut compositor)) = test_compositor() else {
            return;
        };

        // 1. keep_mask on empty pool must not panic.
        compositor.pool.keep_mask(1024);
        compositor.pool.mask_bytes = 0;

        // 2. 4K (3840x2160) aligned by bucket_side -> 3840x2304 Rgba16Float = 67.5 MiB;
        //    6x budget = 405 MiB, so pooling & reuse must succeed without eviction.
        let hdr_format = wgpu::TextureFormat::Rgba16Float;
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        compositor.pool.configure_budget([3840, 2160], hdr_format);
        assert_eq!(compositor.pool.budget_bytes, 405 * 1024 * 1024);

        let aligned_4k = [passes::bucket_side(3840), passes::bucket_side(2160)];
        assert_eq!(aligned_4k, [3840, 2304]);
        let img1 = Image::with_usage(&gpu, aligned_4k, hdr_format, 1, usage);
        assert_eq!(img1.bytes(), 3840 * 2304 * 8); // 70_778_880 B = 67.5 MiB
        let view1 = img1.view.clone();
        compositor.pool.recycle(img1);
        assert!(!compositor.pool.finish_frame());
        assert_eq!(compositor.pool.images.len(), 1);

        let reused = compositor
            .pool
            .take(aligned_4k, hdr_format, 1, usage)
            .expect("4K HDR target should stay pooled");
        assert_eq!(reused.view, view1);
        compositor.pool.recycle(reused);
        assert!(!compositor.pool.finish_frame());

        // Populate bind group caches referencing the 4K pooled view to verify shrink eviction.
        let dummy_group = pipelines::bind_group(
            &gpu,
            &compositor.pipelines.layouts.material,
            &[
                wgpu::BindingResource::TextureView(&view1),
                wgpu::BindingResource::Sampler(&compositor.linear),
            ],
        );
        let dummy_buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test blur uniform"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        compositor.composites.insert(
            (view1.clone(), compositor.white.clone()),
            dummy_group.clone(),
        );
        let mut rt_views = std::array::from_fn(|_| compositor.white.clone());
        rt_views[0] = view1.clone();
        compositor.runtime_texture_groups.insert(
            rt_views,
            runtime_effect::TextureGroup {
                group: dummy_group.clone(),
                backdrops: [true, false, false, false],
            },
        );
        compositor
            .blur_groups
            .insert((view1, compositor.white.clone(), dummy_buffer), dummy_group);

        // 3. Shrink viewport to 1080p SDR (budget clamps to 64 MiB < 67.5 MiB 4K HDR texture).
        compositor
            .pool
            .configure_budget([1920, 1080], wgpu::TextureFormat::Rgba8UnormSrgb);
        assert_eq!(compositor.pool.budget_bytes, MIN_POOL_BYTES);
        assert!(compositor.pool.images.is_empty());

        let _ = compositor.flush(&gpu).expect("flush");
        assert!(compositor.composites.is_empty());
        assert!(compositor.runtime_texture_groups.is_empty());
        assert!(compositor.blur_groups.is_empty());
    }
}

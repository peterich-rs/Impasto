//! Graphics device state, GPU backend dispatch, scene submission,
//! compositor track sampling, and dynamic texture preparation.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

#[cfg(any(target_os = "ios", target_os = "macos"))]
use crate::scene::LayerId;
use crate::scene::{
    Command, CompositorProgramRunner, CompositorSample, CompositorScrollProgramRunner,
    CompositorSnapshot, LayerTree, PaintBounds, PictureId, SceneChanges, SceneDelta,
    apply_program_bindings_into, compositor_layer_samples_into, flush_program_transforms_into,
    image::{GPU_VIEW_TEXTURE_PREFIX, OFFSCREEN_TEXTURE_PREFIX, is_inline_source},
};
use rustc_hash::FxHashMap;
#[cfg(any(target_os = "ios", target_os = "macos"))]
use rustc_hash::FxHashSet;

use crate::raster::pipeline_cache::PipelineCacheStats;
use crate::raster::{
    ActiveSkiaArchitecture, CompositorScratch, DamageRect, Frame, FullRedrawReason, GpuImage,
    ImagePixels, ImageUploadStats, PixelSize, Rasterizer, RenderStats, Status, SubmitInfo,
    SubmitStats, TextureMutation, canvas2d, damage, damage_incremental, inline_image,
    picture_cache, playback, retire, textures,
};

pub(crate) static NEXT_DEVICE: AtomicU64 = AtomicU64::new(1);

pub(crate) enum GpuBackend {
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    Metal(crate::raster::metal::MetalContext),
    #[cfg(any(target_os = "android", target_env = "ohos"))]
    Vulkan(crate::raster::vulkan::VulkanContext),
    #[cfg(any(target_os = "android", target_env = "ohos"))]
    Gles(crate::raster::egl::EglContext),
    #[cfg(not(any(
        target_os = "ios",
        target_os = "macos",
        target_os = "android",
        target_env = "ohos"
    )))]
    #[expect(
        dead_code,
        reason = "placeholder backend variant on unsupported targets"
    )]
    Unsupported,
}

#[cfg(any(
    target_os = "ios",
    target_os = "macos",
    target_os = "android",
    target_env = "ohos"
))]
pub(crate) fn configure_context_options(options: &mut skia_safe::gpu::ContextOptions) {
    // Explicit glyph atlas and runtime shader cache budgets aligned with platform memory tiers.
    #[cfg(any(target_os = "ios", target_os = "android", target_env = "ohos"))]
    const GLYPH_ATLAS_MAX_BYTES: usize = 8 * 1024 * 1024;
    #[cfg(not(any(target_os = "ios", target_os = "android", target_env = "ohos")))]
    const GLYPH_ATLAS_MAX_BYTES: usize = 16 * 1024 * 1024;

    options.glyph_cache_texture_maximum_bytes = GLYPH_ATLAS_MAX_BYTES;
    options.runtime_program_cache_size = 512;
}

#[cfg(any(
    target_os = "ios",
    target_os = "macos",
    target_os = "android",
    target_env = "ohos"
))]
pub(crate) fn configure_direct_context(ctx: &mut skia_safe::gpu::DirectContext) {
    #[cfg(any(target_os = "ios", target_os = "android", target_env = "ohos"))]
    const RESOURCE_CACHE_LIMIT_BYTES: usize = 48 * 1024 * 1024;
    #[cfg(not(any(target_os = "ios", target_os = "android", target_env = "ohos")))]
    const RESOURCE_CACHE_LIMIT_BYTES: usize = 128 * 1024 * 1024;

    ctx.set_resource_cache_limit(RESOURCE_CACHE_LIMIT_BYTES);
}

impl GpuBackend {
    pub(crate) fn skia_architecture(&self) -> Option<ActiveSkiaArchitecture> {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => Some(metal.architecture()),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Vulkan(vk) => Some(vk.architecture()),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Gles(_) => Some(ActiveSkiaArchitecture::Ganesh),
            #[cfg(not(any(
                target_os = "ios",
                target_os = "macos",
                target_os = "android",
                target_env = "ohos"
            )))]
            Self::Unsupported => None,
        }
    }

    pub(crate) fn make_render_target(
        &mut self,
        info: &skia_safe::ImageInfo,
    ) -> Option<skia_safe::Surface> {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => metal.make_render_target(info),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Vulkan(vk) => vk.make_render_target(info),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Gles(egl) => skia_safe::gpu::surfaces::render_target(
                &mut egl.direct_context,
                skia_safe::gpu::Budgeted::Yes,
                info,
                None,
                skia_safe::gpu::SurfaceOrigin::TopLeft,
                None,
                false,
                false,
            ),
            #[cfg(not(any(
                target_os = "ios",
                target_os = "macos",
                target_os = "android",
                target_env = "ohos"
            )))]
            Self::Unsupported => {
                let _ = info;
                None
            }
        }
    }

    pub(crate) fn read_downscaled_image(
        &mut self,
        image: &skia_safe::Image,
        info: &skia_safe::ImageInfo,
        rgba: &mut [u8],
        row_bytes: usize,
    ) -> bool {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => metal.read_downscaled_image(image, info, rgba, row_bytes),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Vulkan(vk) => vk.read_downscaled_image(image, info, rgba, row_bytes),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Gles(egl) => {
                if egl.is_lost() || egl.direct_context.abandoned() {
                    return false;
                }
                let Some(mut surf) = skia_safe::gpu::surfaces::render_target(
                    &mut egl.direct_context,
                    skia_safe::gpu::Budgeted::Yes,
                    info,
                    None,
                    skia_safe::gpu::SurfaceOrigin::TopLeft,
                    None,
                    false,
                    false,
                ) else {
                    return false;
                };
                let dest = skia_safe::Rect::from_wh(info.width() as f32, info.height() as f32);
                let sampling = skia_safe::SamplingOptions::new(
                    skia_safe::FilterMode::Linear,
                    skia_safe::MipmapMode::None,
                );
                let mut paint = skia_safe::Paint::default();
                paint.set_blend_mode(skia_safe::BlendMode::Src);
                surf.canvas()
                    .draw_image_rect_with_sampling_options(image, None, dest, sampling, &paint);
                let _ = egl.direct_context.flush_surface(&mut surf);
                surf.read_pixels(info, rgba, row_bytes, (0, 0))
            }
            #[cfg(not(any(
                target_os = "ios",
                target_os = "macos",
                target_os = "android",
                target_env = "ohos"
            )))]
            Self::Unsupported => {
                let _ = (image, info, rgba, row_bytes);
                false
            }
        }
    }

    pub(crate) fn trim_gpu(&mut self) {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => metal.trim_gpu(),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Vulkan(vk) => vk.trim_gpu(),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Gles(egl) => egl.trim_gpu(),
            #[cfg(not(any(
                target_os = "ios",
                target_os = "macos",
                target_os = "android",
                target_env = "ohos"
            )))]
            Self::Unsupported => {}
        }
    }

    pub(crate) fn sync_idle(&mut self) {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => metal.sync_idle(),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Vulkan(vk) => vk.sync_idle(),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Gles(egl) => egl.sync_idle(),
            #[cfg(not(any(
                target_os = "ios",
                target_os = "macos",
                target_os = "android",
                target_env = "ohos"
            )))]
            Self::Unsupported => {}
        }
    }

    #[cfg_attr(
        not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos",
            test
        )),
        expect(
            dead_code,
            reason = "checked synchronous GPU drain is used by CompletionPlan::RequiresGpuDrain"
        )
    )]
    pub(crate) fn try_sync_idle(&mut self) -> bool {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => metal.try_sync_idle(),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Vulkan(vk) => vk.try_sync_idle(),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Gles(egl) => egl.try_sync_idle(),
            #[cfg(not(any(
                target_os = "ios",
                target_os = "macos",
                target_os = "android",
                target_env = "ohos"
            )))]
            Self::Unsupported => false,
        }
    }

    pub(crate) fn persist_pipeline_cache(&mut self) {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => metal.persist_pipeline_cache(),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Vulkan(vk) => vk.persist_pipeline_cache(),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Gles(egl) => egl.persist_pipeline_cache(),
            #[cfg(not(any(
                target_os = "ios",
                target_os = "macos",
                target_os = "android",
                target_env = "ohos"
            )))]
            Self::Unsupported => {}
        }
    }

    pub(crate) fn pipeline_cache_stats(&self) -> Option<PipelineCacheStats> {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => metal.pipeline_cache_stats(),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Vulkan(vk) => vk.pipeline_cache_stats(),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Gles(egl) => egl.pipeline_cache_stats(),
            #[cfg(not(any(
                target_os = "ios",
                target_os = "macos",
                target_os = "android",
                target_env = "ohos"
            )))]
            Self::Unsupported => None,
        }
    }

    pub(crate) fn flush_pipeline_cache_writes(&self) {
        match self {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            Self::Metal(metal) => metal.flush_pipeline_cache_writes(),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Vulkan(vk) => vk.flush_pipeline_cache_writes(),
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            Self::Gles(egl) => egl.flush_pipeline_cache_writes(),
            #[cfg(not(any(
                target_os = "ios",
                target_os = "macos",
                target_os = "android",
                target_env = "ohos"
            )))]
            Self::Unsupported => {}
        }
    }
}

pub(crate) struct DeviceState {
    pub(crate) generation: u64,
    pub(crate) textures: textures::TextureCache,
    pub(crate) shadow_cache: RefCell<playback::ShadowCache>,
    pub(crate) picture_cache: RefCell<picture_cache::PictureCache>,
    pub(crate) offscreen_generations: HashMap<Arc<str>, (u64, u32, u32)>,
    /// GPU completion-driven retirement queue for external texture leases.
    pub(crate) retirements: retire::RetirementQueue,
    pub(crate) gpu: RefCell<Option<GpuBackend>>,
}

impl DeviceState {
    pub(crate) fn install_texture(&mut self, source: &str, image: GpuImage) {
        let submitted_seq = self.retirements.current_submitted_seq();
        self.textures.install(source, image, submitted_seq);
        self.flush_evicted_leases();
    }

    pub(crate) fn forget_texture(&mut self, source: &str) {
        self.textures.forget(source);
        self.flush_evicted_leases();
    }

    pub(crate) fn clear_textures(&mut self) {
        self.textures.clear();
        self.flush_evicted_leases();
    }

    pub(crate) fn flush_evicted_leases(&mut self) {
        let mut ready = self.retirements.poll();
        for (installed_after_seq, lease) in self.textures.take_retired_leases() {
            ready.extend(self.retirements.retire_lease(installed_after_seq, lease));
        }
        drop(ready);
    }

    #[cfg_attr(
        not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos",
            test
        )),
        expect(
            dead_code,
            reason = "async frame completion is queried by GPU backends and tests"
        )
    )]
    pub(crate) fn needs_async_frame_completion(&self) -> bool {
        self.textures.has_external_leases() || self.retirements.has_pending()
    }

    #[cfg_attr(
        not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos",
            test
        )),
        expect(
            dead_code,
            reason = "checked synchronous GPU drain is used by CompletionPlan::RequiresGpuDrain"
        )
    )]
    pub(crate) fn try_sync_idle(&mut self) -> bool {
        self.gpu
            .get_mut()
            .as_mut()
            .is_some_and(GpuBackend::try_sync_idle)
    }

    #[cfg_attr(
        not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos",
            test
        )),
        expect(
            dead_code,
            reason = "frame completion is invoked by GPU backends and tests"
        )
    )]
    pub(crate) fn finish_frame(&mut self, completion: retire::FrameCompletion) {
        let mut ready = self.retirements.on_frame_submitted(completion);
        for (installed_after_seq, lease) in self.textures.take_retired_leases() {
            ready.extend(self.retirements.retire_lease(installed_after_seq, lease));
        }
        drop(ready);
    }

    pub(crate) fn poll_retired_leases(&mut self) -> bool {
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

pub(crate) fn build_picture_index(tree: &LayerTree) -> FxHashMap<PictureId, usize> {
    let mut index = FxHashMap::with_capacity_and_hasher(tree.pictures.len(), Default::default());
    for (idx, picture) in tree.pictures.iter().enumerate() {
        index.insert(picture.id, idx);
    }
    index
}

impl Rasterizer {
    pub(crate) fn ensure_device(&mut self) -> u64 {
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
        let mut uploaded_sources: Vec<Arc<str>> = Vec::new();
        let upload_res: Result<(ImageUploadStats, u32), Status> = (|| {
            let device = self.device.as_mut().ok_or(Status::NotReady)?;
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
                            uploaded_sources.push(Arc::clone(source));
                        } else if *required {
                            return Err(Status::NotReady);
                        }
                        continue;
                    }
                    if let Some(pixels) = resolve(source) {
                        device
                            .textures
                            .upload_from_pixels(generation, source, pixels)?;
                        uploaded_sources.push(Arc::clone(source));
                    } else if source.starts_with(inline_image::DATA_IMAGE_PREFIX) {
                        if let Some(img) = inline_image::decode_data_uri(generation, source) {
                            device.textures.pending_upload.accumulate(img.upload);
                            let mut cached = img;
                            cached.upload = ImageUploadStats::default();
                            device.textures.entries.insert(Arc::clone(source), cached);
                            uploaded_sources.push(Arc::clone(source));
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
            Ok((image_upload, texture_count))
        })();
        for source in uploaded_sources {
            self.bump_texture_epoch_for(TextureMutation::Source(source));
        }
        let (image_upload, texture_count) = upload_res?;

        let next_rev = self.next_revision();
        let views: Vec<u64> = tree
            .layers
            .iter()
            .filter_map(|layer| match layer.kind {
                crate::scene::LayerKind::PlatformView { node, .. } => Some(node),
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
        let picture_index = build_picture_index(&tree);
        let empty_overrides = FxHashMap::default();
        let new_bounds = damage::compute_layer_bounds(&tree, &picture_index, &empty_overrides);
        let static_meta =
            damage_incremental::StaticSceneMeta::build(&tree, &picture_index, &new_bounds);
        let (animated_shader_damage, animated_shader_reason) =
            damage::compute_animated_shader_damage(&tree, &empty_overrides, &new_bounds);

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
                if (prev.scale - point_scale).abs() > 1e-4 {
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
        let slices: Vec<FxHashSet<LayerId>> = playback::compute_platform_view_slices(&tree);
        let program_runners = tree
            .programs
            .iter()
            .map(CompositorProgramRunner::new)
            .collect();
        let prev_scroll_runners = self
            .frame
            .as_ref()
            .map(|prev| prev.scroll_program_runners.as_slice())
            .unwrap_or(&[]);
        let scroll_program_runners = tree
            .scroll_programs
            .iter()
            .map(|program| {
                prev_scroll_runners
                    .iter()
                    .find(|old| {
                        old.id() == program.id && old.topology_version() == program.topology_version
                    })
                    .map_or_else(
                        || CompositorScrollProgramRunner::new(program),
                        |old| old.transfer_history_to(program),
                    )
            })
            .collect();
        self.frame = Some(Frame {
            tree,
            picture_index,
            static_meta,
            bounds: new_bounds,
            scale: point_scale,
            views: Arc::clone(&views),
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            slices,
            previous_revision,
            revision: next_rev,
            has_gpu_views,
            animated_shader_damage,
            animated_shader_reason,
            logical_damage,
            damage: damage_rect,
            full_redraw_reason,
            compositor_overrides: empty_overrides,
            shader_uniform_overrides: FxHashMap::default(),
            program_runners,
            scroll_program_runners,
            compositor_scratch: CompositorScratch::default(),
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
        let empty_overrides = FxHashMap::default();
        let new_bounds = damage::compute_layer_bounds(tree, &picture_index, &empty_overrides);
        let static_meta =
            damage_incremental::StaticSceneMeta::build(tree, &picture_index, &new_bounds);
        let (animated_shader_damage, animated_shader_reason) =
            damage::compute_animated_shader_damage(tree, &empty_overrides, &new_bounds);

        let frame = self.frame.as_mut().ok_or(Status::NotReady)?;
        let (logical_damage, full_redraw_reason) = damage::compute_scene_damage(
            &frame.tree,
            &frame.bounds,
            &frame.compositor_overrides,
            &frame.shader_uniform_overrides,
            tree,
            &new_bounds,
            &empty_overrides,
            delta,
        );
        let damage_rect = logical_damage.to_unclamped_physical(scale);

        frame.previous_revision = frame.revision;
        frame.revision = next_rev;
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        {
            frame.slices = playback::compute_platform_view_slices(tree);
        }
        frame.tree = Arc::clone(tree);
        frame.picture_index = picture_index;
        frame.static_meta = static_meta;
        frame.bounds = new_bounds;
        frame.scale = scale;
        frame.animated_shader_damage = animated_shader_damage;
        frame.animated_shader_reason = animated_shader_reason;
        frame.compositor_overrides.clear();
        frame.shader_uniform_overrides.clear();
        frame.compositor_scratch.prev_overrides.clear();
        frame.compositor_scratch.prev_uniforms.clear();
        frame.compositor_scratch.samples.clear();
        frame.program_runners = tree
            .programs
            .iter()
            .map(CompositorProgramRunner::new)
            .collect();
        let prev_scroll = std::mem::take(&mut frame.scroll_program_runners);
        frame.scroll_program_runners = tree
            .scroll_programs
            .iter()
            .map(|program| {
                prev_scroll
                    .iter()
                    .find(|old| {
                        old.id() == program.id && old.topology_version() == program.topology_version
                    })
                    .map_or_else(
                        || CompositorScrollProgramRunner::new(program),
                        |old| old.transfer_history_to(program),
                    )
            })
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

    /// Zero-allocation per-vsync compositor tick for a newly swapped list window.
    pub fn tick_compositor_window(&mut self, epoch: u64, target_ms: f64) -> Option<u64> {
        let previous = self.frame.as_ref()?.previous_revision;
        let digest = self.tick_compositor_tracks(epoch, target_ms)?;
        if let Some(frame) = self.frame.as_mut() {
            frame.previous_revision = previous;
            frame.logical_damage = damage::LogicalDamage::Full;
            frame.damage = DamageRect::Full;
            frame.full_redraw_reason = FullRedrawReason::RevisionMismatch;
            self.stats.damage = frame.damage;
        }
        Some(digest)
    }

    /// Zero-allocation per-vsync compositor tick: steps all tracks, timeline programs, and
    /// scroll programs in place, refreshes only dirty layer subtrees in `LayerBoundsCache`,
    /// and returns `Some(motion_digest)` while all tracks/programs remain within bounds.
    pub fn tick_compositor_tracks(&mut self, epoch: u64, target_ms: f64) -> Option<u64> {
        let next_rev = self.revision_counter.wrapping_add(1).max(1);
        let frame = self
            .frame
            .as_mut()
            .filter(|frame| frame.tree.epoch == epoch)?;

        let scratch = &mut frame.compositor_scratch;
        scratch.samples.clear();
        for track in frame.tree.tracks.iter() {
            scratch.samples.push(track.sample(target_ms)?);
        }
        for runner in &mut frame.program_runners {
            runner.step(target_ms)?;
        }
        for runner in &mut frame.scroll_program_runners {
            runner.step(&scratch.samples)?;
        }
        scratch.last_target_ms = target_ms;

        let digest = compute_compositor_motion_digest(
            &scratch.samples,
            &frame.program_runners,
            &frame.scroll_program_runners,
        );

        let has_work = !scratch.samples.is_empty()
            || !frame.program_runners.is_empty()
            || !frame.scroll_program_runners.is_empty();
        if has_work {
            std::mem::swap(&mut scratch.prev_overrides, &mut frame.compositor_overrides);
            frame.compositor_overrides.clear();
            if !scratch.samples.is_empty()
                && !compositor_layer_samples_into(
                    &frame.tree.layers,
                    &frame.tree.tracks,
                    &scratch.samples,
                    &mut frame.compositor_overrides,
                    &mut scratch.transforms,
                )
            {
                frame
                    .compositor_overrides
                    .clone_from(&scratch.prev_overrides);
            }

            std::mem::swap(
                &mut scratch.prev_uniforms,
                &mut frame.shader_uniform_overrides,
            );
            for values in frame.shader_uniform_overrides.values_mut() {
                values.clear();
            }
            for (track, sample) in frame.tree.tracks.iter().zip(&scratch.samples) {
                if let crate::scene::CompositorProp::ShaderUniform(slot) = track.prop {
                    frame
                        .shader_uniform_overrides
                        .entry(track.layer)
                        .or_default()
                        .push((slot, sample.value));
                }
            }

            if !frame.program_runners.is_empty() {
                scratch.transforms.clear();
                for runner in &frame.program_runners {
                    if !apply_program_bindings_into(
                        &frame.tree.layers,
                        runner.bindings(),
                        runner.binding_values(),
                        &mut frame.compositor_overrides,
                        &mut frame.shader_uniform_overrides,
                        &mut scratch.transforms,
                    ) {
                        std::mem::swap(
                            &mut scratch.prev_overrides,
                            &mut frame.compositor_overrides,
                        );
                        std::mem::swap(
                            &mut scratch.prev_uniforms,
                            &mut frame.shader_uniform_overrides,
                        );
                        return None;
                    }
                }
                if !flush_program_transforms_into(
                    &frame.tree.layers,
                    &mut frame.compositor_overrides,
                    &mut scratch.transforms,
                ) {
                    std::mem::swap(&mut scratch.prev_overrides, &mut frame.compositor_overrides);
                    std::mem::swap(
                        &mut scratch.prev_uniforms,
                        &mut frame.shader_uniform_overrides,
                    );
                    return None;
                }
            }

            if !frame.scroll_program_runners.is_empty() {
                scratch.transforms.clear();
                for runner in &frame.scroll_program_runners {
                    if !apply_program_bindings_into(
                        &frame.tree.layers,
                        runner.bindings(),
                        runner.binding_values(),
                        &mut frame.compositor_overrides,
                        &mut frame.shader_uniform_overrides,
                        &mut scratch.transforms,
                    ) {
                        std::mem::swap(
                            &mut scratch.prev_overrides,
                            &mut frame.compositor_overrides,
                        );
                        std::mem::swap(
                            &mut scratch.prev_uniforms,
                            &mut frame.shader_uniform_overrides,
                        );
                        return None;
                    }
                }
                if !flush_program_transforms_into(
                    &frame.tree.layers,
                    &mut frame.compositor_overrides,
                    &mut scratch.transforms,
                ) {
                    std::mem::swap(&mut scratch.prev_overrides, &mut frame.compositor_overrides);
                    std::mem::swap(
                        &mut scratch.prev_uniforms,
                        &mut frame.shader_uniform_overrides,
                    );
                    return None;
                }
            }

            // Collect changed override and shader-uniform roots without allocating.
            scratch.dirty_roots.clear();
            for (&id, old_layer) in &scratch.prev_overrides {
                if frame.compositor_overrides.get(&id) != Some(old_layer) {
                    scratch.dirty_roots.push(id);
                }
            }
            for &id in frame.compositor_overrides.keys() {
                if !scratch.prev_overrides.contains_key(&id) {
                    scratch.dirty_roots.push(id);
                }
            }
            scratch.dirty_uniforms.clear();
            for (&id, old_u) in &scratch.prev_uniforms {
                let new_u = frame
                    .shader_uniform_overrides
                    .get(&id)
                    .map_or(&[][..], Vec::as_slice);
                if old_u.as_slice() != new_u {
                    scratch.dirty_uniforms.push(id);
                }
            }
            for (&id, new_u) in &frame.shader_uniform_overrides {
                if !new_u.is_empty() && !scratch.prev_uniforms.contains_key(&id) {
                    scratch.dirty_uniforms.push(id);
                }
            }

            // Step 1: accumulate old bounds damage BEFORE updating `frame.bounds` in place.
            let mut dmg = PaintBounds::Empty;
            for &id in &scratch.dirty_roots {
                dmg = dmg.union(damage::propagate_through_ancestors(
                    &frame.tree,
                    &scratch.prev_overrides,
                    &frame.bounds,
                    id,
                    frame.bounds.layer_bounds(id),
                ));
            }
            for &id in &scratch.dirty_uniforms {
                if scratch
                    .prev_uniforms
                    .get(&id)
                    .is_some_and(|u| !u.is_empty())
                {
                    dmg = dmg.union(damage::propagate_through_ancestors(
                        &frame.tree,
                        &scratch.prev_overrides,
                        &frame.bounds,
                        id,
                        frame.bounds.layer_bounds(id),
                    ));
                }
            }

            // Step 2: update `frame.bounds` incrementally (falling back to in-place full pass
            // only if a dirty root contains dynamic/backdrop subtrees).
            let updated_incrementally = damage_incremental::update_layer_bounds_incremental(
                &frame.tree,
                &frame.picture_index,
                &frame.static_meta,
                &frame.compositor_overrides,
                &scratch.dirty_roots,
                &mut frame.bounds,
            );
            if !updated_incrementally {
                damage::compute_layer_bounds_into(
                    &frame.tree,
                    &frame.picture_index,
                    &frame.compositor_overrides,
                    &frame.static_meta.shader_reads_backdrop,
                    &frame.static_meta.animated_shader_ids,
                    &mut frame.bounds,
                );
                let (animated_shader_damage, animated_shader_reason) =
                    damage::compute_animated_shader_damage(
                        &frame.tree,
                        &frame.compositor_overrides,
                        &frame.bounds,
                    );
                frame.animated_shader_damage = animated_shader_damage;
                frame.animated_shader_reason = animated_shader_reason;
            }

            // Step 3: accumulate new bounds damage AFTER updating `frame.bounds`.
            for &id in &scratch.dirty_roots {
                dmg = dmg.union(damage::propagate_through_ancestors(
                    &frame.tree,
                    &frame.compositor_overrides,
                    &frame.bounds,
                    id,
                    frame.bounds.layer_bounds(id),
                ));
            }
            for &id in &scratch.dirty_uniforms {
                dmg = dmg.union(damage::propagate_through_ancestors(
                    &frame.tree,
                    &frame.compositor_overrides,
                    &frame.bounds,
                    id,
                    frame.bounds.layer_bounds(id),
                ));
            }

            let (logical_damage, full_redraw_reason) =
                damage::propagate_backdrops_fixed_point_scratch(
                    &frame.tree,
                    &frame.compositor_overrides,
                    &frame.bounds,
                    dmg,
                    &mut scratch.backdrop_visited,
                );
            frame.logical_damage = logical_damage;
            frame.damage = logical_damage.to_unclamped_physical(frame.scale);
            frame.full_redraw_reason = full_redraw_reason;
            frame.previous_revision = frame.revision;
            frame.revision = next_rev;
            let final_damage = frame.damage;
            self.revision_counter = next_rev;
            self.stats.damage = final_damage;
        }
        Some(digest)
    }

    /// Exports the most recently ticked compositor state into a reusable [`CompositorSnapshot`]
    /// buffer (zero heap allocations after frame 1 when track/program counts are unchanged).
    pub fn export_shown_compositor_state_into(&self, out: &mut CompositorSnapshot) {
        let Some(frame) = self.frame.as_ref() else {
            out.samples.clear();
            out.program_samples.clear();
            out.scroll_program_samples.clear();
            return;
        };
        out.target_ms = frame.compositor_scratch.last_target_ms;
        out.samples.clear();
        out.samples
            .extend_from_slice(&frame.compositor_scratch.samples);

        if out.program_samples.len() == frame.program_runners.len() {
            for (dst, runner) in out.program_samples.iter_mut().zip(&frame.program_runners) {
                runner.export_handoff_into(dst);
            }
        } else {
            out.program_samples.clear();
            out.program_samples.extend(
                frame
                    .program_runners
                    .iter()
                    .map(CompositorProgramRunner::export_handoff),
            );
        }

        if out.scroll_program_samples.len() == frame.scroll_program_runners.len() {
            for (dst, runner) in out
                .scroll_program_samples
                .iter_mut()
                .zip(&frame.scroll_program_runners)
            {
                runner.export_handoff_into(dst);
            }
        } else {
            out.scroll_program_samples.clear();
            out.scroll_program_samples.extend(
                frame
                    .scroll_program_runners
                    .iter()
                    .map(CompositorScrollProgramRunner::export_handoff),
            );
        }
    }

    pub fn sample_compositor_window(
        &mut self,
        epoch: u64,
        target_ms: f64,
    ) -> Option<CompositorSnapshot> {
        let _ = self.tick_compositor_window(epoch, target_ms)?;
        let mut out = CompositorSnapshot {
            target_ms,
            samples: Vec::new(),
            program_samples: Vec::new(),
            scroll_program_samples: Vec::new(),
        };
        self.export_shown_compositor_state_into(&mut out);
        Some(out)
    }

    pub fn sample_compositor_tracks(
        &mut self,
        epoch: u64,
        target_ms: f64,
    ) -> Option<CompositorSnapshot> {
        let _ = self.tick_compositor_tracks(epoch, target_ms)?;
        let mut out = CompositorSnapshot {
            target_ms,
            samples: Vec::new(),
            program_samples: Vec::new(),
            scroll_program_samples: Vec::new(),
        };
        self.export_shown_compositor_state_into(&mut out);
        Some(out)
    }

    pub(crate) fn render_gpu_views_for_frame(&mut self, viewport: PixelSize) {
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
        let rendered = {
            let mut gpu_ref = device.gpu.borrow_mut();
            self.gpu_views.render_requested(
                device.generation,
                |info| {
                    gpu_ref
                        .as_mut()
                        .and_then(|gpu| gpu.make_render_target(info))
                },
                self.render_time_ms,
                &requests,
            )
        };
        let mut updated_sources = Vec::with_capacity(rendered.len());
        for (source, img) in rendered {
            device.install_texture(&source, img);
            updated_sources.push(source);
        }
        for source in updated_sources {
            self.bump_texture_epoch_for(TextureMutation::Source(source));
        }
    }

    pub(crate) fn prepare_offscreen_canvases(&mut self) {
        let (Some(device), Some(frame)) = (self.device.as_mut(), self.frame.as_ref()) else {
            return;
        };
        let mut mutated_sources: Vec<Arc<str>> = Vec::new();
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
            mutated_sources.push(id);
        }
        if specs.is_empty() {
            for id in mutated_sources {
                self.bump_texture_epoch_for(TextureMutation::Source(id));
            }
            return;
        }
        let mut gpu_ref = device.gpu.borrow_mut();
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
            let mut surface = gpu_ref
                .as_mut()
                .and_then(|gpu| gpu.make_render_target(&info))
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
            mutated_sources.push(Arc::clone(&spec.id));
        }
        drop(gpu_ref);
        if !mutated_sources.is_empty() {
            if let Some(device) = self.device.as_mut() {
                device.flush_evicted_leases();
            }
            for id in mutated_sources {
                self.bump_texture_epoch_for(TextureMutation::Source(id));
            }
        }
    }
}

fn compute_compositor_motion_digest(
    samples: &[CompositorSample],
    programs: &[CompositorProgramRunner],
    scroll_programs: &[CompositorScrollProgramRunner],
) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    #[inline]
    fn fnv_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
        hash
    }
    #[inline]
    fn fnv_f32(hash: u64, value: f32) -> u64 {
        let bits = if value == 0.0 { 0u32 } else { value.to_bits() };
        fnv_bytes(hash, &bits.to_le_bytes())
    }

    if samples.is_empty() && programs.is_empty() && scroll_programs.is_empty() {
        return 0;
    }
    let mut hash = FNV_OFFSET;
    hash = fnv_bytes(hash, &[1]);
    for sample in samples {
        hash = fnv_bytes(hash, &sample.id.0.to_le_bytes());
        hash = fnv_f32(hash, sample.value);
    }
    hash = fnv_bytes(hash, &[2]);
    for runner in programs {
        hash = fnv_bytes(hash, &runner.id().0.to_le_bytes());
        for &value in runner.binding_values() {
            hash = fnv_f32(hash, value);
        }
    }
    hash = fnv_bytes(hash, &[3]);
    for runner in scroll_programs {
        hash = fnv_bytes(hash, &runner.id().to_le_bytes());
        for &value in runner.binding_values() {
            hash = fnv_f32(hash, value);
        }
    }
    if hash == 0 { 1 } else { hash }
}

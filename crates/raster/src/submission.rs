//! Scene preparation and atomic installation on the raster queue.

use rustc_hash::{FxHashMap, FxHashSet};
#[cfg(any(target_os = "ios", target_os = "macos"))]
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use engine::scene::{LayerId, LayerKind, LayerTree, Picture, PictureId};

use crate::compiler::{
    self, Affine, CompileContext, CompiledPicture, IDENTITY, compose, layer_transform,
};
use crate::compositor::{GlyphChanges, GlyphScene};
use crate::{
    DamageRect, Frame, ImagePixels, Rasterizer, Status, SubmitInfo, SubmitStats, batch, damage,
    prepare,
};

#[derive(Default)]
pub(crate) struct SubmissionScratch {
    order: Vec<LayerId>,
    sibling_tails: Vec<LayerId>,
    pending: Vec<(LayerId, Option<LayerId>, u16)>,
    seen: Vec<bool>,
    transforms: Vec<Affine>,
    scales: FxHashMap<PictureId, f32>,
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    slices: Vec<HashSet<LayerId>>,
}

impl Rasterizer {
    /// Validates and installs a complete scene. On failure the previous frame stays intact.
    pub fn submit_layers<'pixels>(
        &mut self,
        tree: &LayerTree,
        point_scale: f32,
        resolve: impl FnMut(&str) -> Option<ImagePixels<'pixels>>,
    ) -> Result<SubmitInfo, Status> {
        self.submit_shared_layers(Arc::new(tree.clone()), point_scale, resolve)
    }

    /// Installs a scene already shared by the UI and raster queues.
    pub fn submit_shared_layers<'pixels>(
        &mut self,
        tree: Arc<LayerTree>,
        point_scale: f32,
        resolve: impl FnMut(&str) -> Option<ImagePixels<'pixels>>,
    ) -> Result<SubmitInfo, Status> {
        self.submit_scene(tree, point_scale, None, resolve)
    }

    /// Installs a checkpoint with an optional incremental damage description.
    pub fn submit_scene<'pixels>(
        &mut self,
        tree: Arc<LayerTree>,
        point_scale: f32,
        delta: Option<&engine::scene::SceneDelta>,
        mut resolve: impl FnMut(&str) -> Option<ImagePixels<'pixels>>,
    ) -> Result<SubmitInfo, Status> {
        if !point_scale.is_finite() || point_scale <= 0.0 {
            return Err(Status::BadScene);
        }
        let started = Instant::now();
        let _prepare_span =
            tracing::debug_span!(target: "impasto::render", "prepare_pictures").entered();
        let scratch = &mut self.submission_scratch;
        scratch.paint_order(&tree)?;
        scratch.picture_scales(&tree, point_scale)?;
        let device = self.device.as_mut().ok_or(Status::NotReady)?;
        if device.gpu.is_lost() {
            return Err(Status::DeviceLost);
        }
        if let Some(prev) = device.textures.take_pending(device.generation) {
            let gpu = &device.gpu;
            gpu.hot_validation(|| {
                gpu.submit([prev.command]);
                Ok(())
            })?;
            device.textures.publish_pending_data(prev.data);
        }
        let mut textures = device.textures.begin_frame();
        let previous = self.frame.as_ref().filter(|_| self.reuse_pictures);
        let previous_revision = self.frame.as_ref().map_or(0, |frame| frame.revision);
        let mut context = CompileContext {
            gpu: &device.gpu,
            device_generation: device.generation,
            fonts: &self.fonts,
            textures: &mut textures,
            resolve: &mut resolve,
            point_scale,
            stream_mesh: false,
        };
        let PreparedPictures {
            pictures,
            mut stats,
            has_glyphs,
            mut has_images,
            has_gpu_views,
            rebuilt_atlas_pictures,
        } = prepare_pictures(
            &tree,
            &scratch.scales,
            previous,
            self.parallel_prepare,
            &mut context,
        )?;
        let mut views = Vec::new();
        let mut layers_block_partial = false;
        let mut layers_read_root = false;
        for &id in &scratch.order {
            let layer = &tree.layers[id.0 as usize];
            layers_block_partial |= layer_blocks_partial_redraw(&layer.kind);
            layers_read_root |= matches!(
                layer.kind,
                LayerKind::BackdropBlur { .. }
                    | LayerKind::BackdropMaterial { .. }
                    | LayerKind::Blend {
                        mode: engine::scene::BlendMode::Multiply,
                        ..
                    }
            );
            match layer.kind {
                LayerKind::PlatformView { node, .. } => {
                    let key = format!("external:platform-view-{node}");
                    if textures.get(&key).is_some() {
                        textures.touch(&key);
                        has_images = true;
                    }
                    views.push(node);
                }
                LayerKind::Picture { picture } if !pictures.contains_key(&picture) => {
                    return Err(Status::BadScene);
                }
                _ => {}
            }
        }
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        if views.is_empty() {
            scratch.slices.clear();
        } else {
            scratch.slices.resize_with(views.len() + 1, HashSet::new);
            for slice in &mut scratch.slices {
                slice.clear();
            }
            let mut slice = 0;
            for &id in &scratch.order {
                let current = &mut scratch.slices[slice];
                match tree.layers[id.0 as usize].kind {
                    LayerKind::PlatformView { node, .. } => {
                        if textures
                            .get(&format!("external:platform-view-{node}"))
                            .is_some()
                        {
                            let mut ancestor = Some(id);
                            while let Some(parent) = ancestor {
                                if !current.insert(parent) {
                                    break;
                                }
                                ancestor = tree.layers[parent.0 as usize].parent;
                            }
                        } else {
                            slice += 1;
                        }
                    }
                    LayerKind::Picture { .. } | LayerKind::Fill { .. } | LayerKind::Paint(_) => {
                        let mut ancestor = Some(id);
                        while let Some(parent) = ancestor {
                            if !current.insert(parent) {
                                break;
                            }
                            ancestor = tree.layers[parent.0 as usize].parent;
                        }
                    }
                    _ => {}
                }
            }
            scratch.slices.truncate(slice + 1);
        }
        if device.gpu.is_lost() {
            return Err(Status::DeviceLost);
        }
        let platform_views: Arc<[u64]> = views.into();
        let gpu_view_requests = if has_gpu_views {
            let scales = scratch
                .scales
                .iter()
                .map(|(&id, &scale)| (id, scale))
                .collect();
            self.gpu_views.requests(&tree, &scales, point_scale)
        } else {
            Vec::new()
        };
        let complex_damage = !platform_views.is_empty()
            || pictures
                .values()
                .any(|picture| picture.has_shader_effect || picture.reads_root)
            || layers_read_root;
        let partial_redraw_blockers = (!layers_block_partial).then(|| {
            pictures
                .values()
                .filter(|picture| picture_blocks_partial_redraw(picture))
                .count()
        });
        scratch.sibling_tails.resize(tree.layers.len(), LayerId(0));
        for &id in scratch.order.iter().rev() {
            let index = id.0 as usize;
            scratch.sibling_tails[index] = tree.layers[index]
                .next
                .map_or(id, |next| scratch.sibling_tails[next.0 as usize]);
        }
        let mut frame = Frame {
            shader_uniforms: tree.shader_uniforms.clone(),
            tree,
            order: std::mem::take(&mut scratch.order),
            sibling_tails: std::mem::take(&mut scratch.sibling_tails),
            sampled_layers: FxHashMap::default(),
            scale: point_scale,
            pictures,
            views: Arc::clone(&platform_views),
            gpu_view_requests,
            damage: DamageRect::Full,
            complex_damage,
            partial_redraw_blockers,
            has_images,
            has_glyphs,
            revision: previous_revision.wrapping_add(1),
            previous_revision,
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            slices: std::mem::take(&mut scratch.slices),
        };
        let gpu = &device.gpu;
        let (damage, upload) = {
            let damage = match (previous, delta) {
                (Some(old), Some(delta))
                    if old.tree.epoch == delta.base_epoch
                        && old.scale == point_scale
                        && !old.has_images
                        && !frame.has_images =>
                {
                    damage::changed_layers(
                        old,
                        &frame.tree,
                        |id| frame.pictures.get(&id).map(Arc::as_ref),
                        frame.complex_damage,
                        delta,
                    )
                }
                _ => damage::between(previous, &frame, &textures),
            };
            let upload = textures.into_pending(gpu)?;
            (damage, upload)
        };
        let glyph_changes = match (previous, delta) {
            (Some(old), Some(delta))
                if old.tree.epoch == delta.base_epoch && !delta.inserted_or_changed.is_empty() =>
            {
                Some(GlyphChanges::Layers(&delta.inserted_or_changed))
            }
            (Some(old), _) if old.tree.epoch != frame.tree.epoch => Some(GlyphChanges::All),
            _ if !rebuilt_atlas_pictures.is_empty() => {
                Some(GlyphChanges::Rebuilt(&rebuilt_atlas_pictures))
            }
            _ => None,
        };
        if self.parallel_prepare
            && frame.has_glyphs
            && let Some(changes) = glyph_changes
        {
            stats.glyph_prepare = device.compositor.prepare_glyphs(
                gpu,
                GlyphScene {
                    tree: &frame.tree,
                    sibling_tails: &frame.sibling_tails,
                    pictures: &frame.pictures,
                    fonts: &self.fonts,
                    scale: frame.scale,
                    notify: self.resources_ready.as_ref(),
                    prepare_deadline: self.resource_prepare_deadline,
                },
                changes,
            );
        }
        frame.damage = damage;
        stats.damage = damage;
        stats.image_upload = upload;
        device.compositor.evict_images(device.textures.evictions());
        stats.picture_prepare = started.elapsed();
        stats.layer_count = u32::try_from(frame.tree.layers.len()).unwrap_or(u32::MAX);
        stats.pictures = u32::try_from(frame.pictures.len()).unwrap_or(u32::MAX);
        stats.textures = u32::try_from(device.textures.len()).unwrap_or(u32::MAX);
        if let Some(old) = self.frame.replace(frame) {
            scratch.order = old.order;
            scratch.sibling_tails = old.sibling_tails;
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            {
                scratch.slices = old.slices;
            }
        }
        self.reuse_pictures = true;
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        {
            self.frame_number = self.frame_number.wrapping_add(1);
        }
        self.prepared_buffers = stats.render.buffers_created;
        self.prepared_mesh_bytes = stats.render.mesh_upload_bytes;
        self.stats = stats;
        self.fonts.sweep();
        Ok(SubmitInfo {
            stats,
            platform_views,
        })
    }

    /// Installs layer values and picture replacements over a matching checkpoint.
    ///
    /// Returns `None` when the base is stale or the changes require full picture
    /// preparation. The caller must then submit the full snapshot.
    pub fn submit_layer_delta(
        &mut self,
        tree: &Arc<LayerTree>,
        scale: f32,
        delta: &engine::scene::SceneDelta,
    ) -> Result<Option<SubmitInfo>, Status> {
        use engine::scene::SceneChanges;
        let started = Instant::now();
        let updates = match &delta.changes {
            SceneChanges::LayerValues => &[][..],
            SceneChanges::Pictures(updates) => updates,
            SceneChanges::Topology => return Ok(None),
        };
        let device = self.device.as_mut().ok_or(Status::NotReady)?;
        if device.gpu.is_lost() {
            return Err(Status::DeviceLost);
        }
        if device.textures.has_pending() {
            return Ok(None);
        }
        let Some(frame) = self.frame.as_mut().filter(|frame| {
            self.reuse_pictures
                && frame.tree.epoch == delta.base_epoch
                && frame.scale == scale
                && frame.tree.layers.len() == tree.layers.len()
                && frame.tree.root == tree.root
                && frame.tree.shader_programs == tree.shader_programs
                && (Arc::ptr_eq(&frame.tree.tracks, &tree.tracks)
                    || (frame.tree.tracks.len() == tree.tracks.len()
                        && frame.tree.tracks.iter().zip(tree.tracks.iter()).all(
                            |(before, after)| {
                                before.id == after.id
                                    && before.layer == after.layer
                                    && before.prop == after.prop
                            },
                        )))
                && frame.gpu_view_requests.is_empty()
                && delta.removed_or_changed == delta.inserted_or_changed
        }) else {
            return Ok(None);
        };
        let mut can_change_glyph_visibility = false;
        if delta.inserted_or_changed.iter().any(|id| {
            let index = id.0 as usize;
            match (frame.tree.layers.get(index), tree.layers.get(index)) {
                (Some(before), Some(after)) => {
                    can_change_glyph_visibility |= !matches!(after.kind, LayerKind::Paint(_));
                    before.parent != after.parent
                        || before.next != after.next
                        || before.first_child != after.first_child
                        || !patch_preserves_picture_scale(&before.kind, &after.kind)
                }
                _ => true,
            }
        }) {
            return Ok(None);
        }
        let mut stats = SubmitStats::default();
        let mut prepared = FxHashMap::with_capacity_and_hasher(updates.len(), Default::default());
        let pool = self.parallel_prepare.then(prepare::pool).flatten();
        for update in updates {
            let Some(picture) = tree.pictures.get(update.index) else {
                return Ok(None);
            };
            let Some(before) = frame.pictures.get(&update.id) else {
                return Ok(None);
            };
            if picture.id != update.id
                || picture.images().iter().any(|(source, _)| {
                    source.starts_with(engine::scene::image::GPU_VIEW_TEXTURE_PREFIX)
                        || device.textures.get(source).is_none()
                })
            {
                return Ok(None);
            }
            let compiled =
                compiler::prepare(picture, &self.fonts, before.scale, pool, &mut |source| {
                    device
                        .textures
                        .get(source)
                        .map_or(crate::textures::Load::Failed, crate::GpuImage::load)
                })?
                .install(&device.gpu, device.generation, true)?;
            if let Some(mesh) = compiled
                .mesh_buffer
                .get()
                .and_then(batch::MeshBuffer::resident)
            {
                stats.render.buffers_created += 2;
                stats.render.mesh_upload_bytes += mesh.vertices.size() + mesh.indices.size();
            }
            prepared.insert(picture.id, Arc::new(compiled));
        }
        let complex_damage = frame.complex_damage
            || prepared
                .values()
                .any(|picture| picture.has_shader_effect || picture.reads_root);
        let damage = damage::changed_layers(
            frame,
            tree,
            |id| {
                prepared
                    .get(&id)
                    .or_else(|| frame.pictures.get(&id))
                    .map(Arc::as_ref)
            },
            complex_damage,
            delta,
        );
        frame.complex_damage = complex_damage;
        if let Some(blockers) = &mut frame.partial_redraw_blockers {
            for (id, picture) in &prepared {
                *blockers -= usize::from(picture_blocks_partial_redraw(&frame.pictures[id]));
                *blockers += usize::from(picture_blocks_partial_redraw(picture));
            }
        }
        frame.has_images |= prepared.values().any(|picture| !picture.images.is_empty());
        frame.has_glyphs |= prepared.values().any(|picture| picture.has_glyphs);
        frame.pictures.extend(prepared);
        frame.shader_uniforms.clone_from(&tree.shader_uniforms);
        frame.tree = Arc::clone(tree);
        frame.sampled_layers.clear();
        frame.damage = damage;
        frame.previous_revision = frame.revision;
        frame.revision = frame.revision.wrapping_add(1);
        if self.parallel_prepare && frame.has_glyphs && can_change_glyph_visibility {
            stats.glyph_prepare = device.compositor.prepare_glyphs(
                &device.gpu,
                GlyphScene {
                    tree: &frame.tree,
                    sibling_tails: &frame.sibling_tails,
                    pictures: &frame.pictures,
                    fonts: &self.fonts,
                    scale: frame.scale,
                    notify: self.resources_ready.as_ref(),
                    prepare_deadline: self.resource_prepare_deadline,
                },
                GlyphChanges::Layers(&delta.inserted_or_changed),
            );
        }
        let pictures = u32::try_from(frame.pictures.len()).unwrap_or(u32::MAX);
        stats.damage = damage;
        stats.delta_applied = true;
        stats.pictures = pictures;
        stats.picture_rebuilt = u32::try_from(updates.len()).unwrap_or(u32::MAX);
        stats.picture_reused = pictures.saturating_sub(stats.picture_rebuilt);
        stats.layer_count = u32::try_from(tree.layers.len()).unwrap_or(u32::MAX);
        stats.textures = u32::try_from(device.textures.len()).unwrap_or(u32::MAX);
        stats.picture_prepare = started.elapsed();
        self.stats = stats;
        self.prepared_buffers = stats.render.buffers_created;
        self.prepared_mesh_bytes = stats.render.mesh_upload_bytes;
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        {
            self.frame_number = self.frame_number.wrapping_add(1);
        }
        Ok(Some(SubmitInfo {
            stats: self.stats,
            platform_views: Arc::clone(&frame.views),
        }))
    }
}

fn layer_blocks_partial_redraw(kind: &LayerKind) -> bool {
    matches!(
        kind,
        LayerKind::Blur { .. }
            | LayerKind::BackdropBlur { .. }
            | LayerKind::BackdropMaterial { .. }
            | LayerKind::PlatformView { .. }
            | LayerKind::Blend { .. }
            | LayerKind::ColorFilter { .. }
            | LayerKind::Opacity { .. }
    )
}

fn picture_blocks_partial_redraw(picture: &CompiledPicture) -> bool {
    !picture.groups.is_empty() || picture.has_shader_effect
}

struct PreparedPictures {
    pictures: FxHashMap<PictureId, Arc<CompiledPicture>>,
    stats: SubmitStats,
    has_glyphs: bool,
    has_images: bool,
    has_gpu_views: bool,
    rebuilt_atlas_pictures: FxHashSet<PictureId>,
}

fn prepare_pictures(
    tree: &LayerTree,
    scales: &FxHashMap<PictureId, f32>,
    previous: Option<&Frame>,
    parallel_prepare: bool,
    context: &mut CompileContext<'_, '_, '_>,
) -> Result<PreparedPictures, Status> {
    let point_scale = context.point_scale;
    let compile_scale = |picture| scales.get(&picture).copied().unwrap_or(point_scale);
    let (pool, mut prepared) = if parallel_prepare {
        prepare::pictures(
            tree.pictures.iter().filter_map(|picture| {
                let scale = compile_scale(picture.id);
                let cached = previous
                    .and_then(|frame| frame.pictures.get(&picture.id))
                    .is_some_and(|old| {
                        same_picture(old, picture, scale, context) && old.waiting.is_empty()
                    });
                (!cached).then_some((picture.as_ref(), scale))
            }),
            context.fonts,
            |source| context.textures.get(source).map(crate::GpuImage::load),
        )
    } else {
        (None, FxHashMap::default())
    };
    let mut stats = SubmitStats {
        picture_workers: pool.map_or(0, |pool| {
            u32::try_from(pool.current_num_threads()).unwrap_or(u32::MAX)
        }),
        ..SubmitStats::default()
    };
    let mut pictures = FxHashMap::with_capacity_and_hasher(tree.pictures.len(), Default::default());
    let mut has_glyphs = false;
    let mut has_images = false;
    let mut has_gpu_views = false;
    let mut rebuilt_atlas_pictures = FxHashSet::default();
    for picture in &tree.pictures {
        has_gpu_views |= picture
            .images()
            .iter()
            .any(|(source, _)| source.starts_with(engine::scene::image::GPU_VIEW_TEXTURE_PREFIX));
        let compile_scale = compile_scale(picture.id);
        let cached = previous
            .and_then(|frame| frame.pictures.get(&picture.id))
            .filter(|cached| {
                same_picture(cached, picture, compile_scale, context)
                    && cached.waiting.iter().all(|source| {
                        context.textures.get(source).is_none()
                            && (context.resolve)(source).is_none()
                    })
            });
        let compiled = if let Some(cached) = cached {
            for (source, _) in &cached.images {
                context.textures.touch(source);
            }
            stats.picture_reused = stats.picture_reused.saturating_add(1);
            Arc::clone(cached)
        } else {
            let _compile_span = tracing::trace_span!(
                target: "impasto::render",
                "compile_picture",
                id = picture.id.0
            )
            .entered();
            let stream_mesh = previous
                .and_then(|frame| frame.pictures.get(&picture.id))
                .is_some_and(|old| old.generation != picture.generation);
            context.point_scale = compile_scale;
            context.stream_mesh = stream_mesh;
            let result = if let Some(prepared) = prepared.remove(&picture.id) {
                let compiled = prepared?.install(
                    context.gpu,
                    context.device_generation,
                    context.stream_mesh,
                )?;
                for (source, _) in picture.images() {
                    context.textures.touch(source);
                }
                compiled
            } else {
                compiler::compile(picture, context, pool)?
            };
            stats.picture_rebuilt = stats.picture_rebuilt.saturating_add(1);
            if parallel_prepare {
                rebuilt_atlas_pictures.insert(picture.id);
            }
            if let Some(mesh) = result
                .mesh_buffer
                .get()
                .and_then(batch::MeshBuffer::resident)
            {
                stats.render.buffers_created += 2;
                stats.render.mesh_upload_bytes += mesh.vertices.size() + mesh.indices.size();
            }
            Arc::new(result)
        };
        has_glyphs |= compiled.has_glyphs;
        has_images |= !picture.images().is_empty();
        if pictures.insert(picture.id, compiled).is_some() {
            return Err(Status::BadScene);
        }
    }
    Ok(PreparedPictures {
        pictures,
        stats,
        has_glyphs,
        has_images,
        has_gpu_views,
        rebuilt_atlas_pictures,
    })
}

fn same_picture(
    cached: &CompiledPicture,
    picture: &Picture,
    scale: f32,
    context: &CompileContext<'_, '_, '_>,
) -> bool {
    cached.device == context.device_generation
        && cached.generation == picture.generation
        // A one-bucket hysteresis keeps scale animations from rebuilding
        // paths at a bucket boundary while bounding the scale drift.
        // Direct fringes still require an exact axes match at replay.
        && cached.scale.min(scale) * std::f32::consts::SQRT_2 >= cached.scale.max(scale)
        && cached.origin == picture.origin
        && cached
            .images
            .iter()
            .all(|(source, _)| context.textures.same_geometry(source))
}

fn patch_preserves_picture_scale(before: &LayerKind, after: &LayerKind) -> bool {
    match (before, after) {
        (LayerKind::Transform { .. }, LayerKind::Transform { .. }) => {
            let [a, b, c, d, ..] = layer_transform(before);
            let [x, y, z, w, ..] = layer_transform(after);
            [a, b, c, d] == [x, y, z, w]
        }
        (LayerKind::Picture { picture: a }, LayerKind::Picture { picture: b }) => a == b,
        (LayerKind::Paint(_), LayerKind::Paint(_))
        | (LayerKind::Opacity { .. }, LayerKind::Opacity { .. })
        | (
            LayerKind::Clip { .. } | LayerKind::CornerClip { .. },
            LayerKind::Clip { .. } | LayerKind::CornerClip { .. },
        )
        | (LayerKind::Offset { .. }, LayerKind::Offset { .. }) => true,
        _ => false,
    }
}

impl SubmissionScratch {
    fn picture_scales(&mut self, tree: &LayerTree, scale: f32) -> Result<(), Status> {
        self.transforms.resize(tree.layers.len(), IDENTITY);
        self.scales.clear();
        // Half-octave buckets keep scrolling and small transform updates from
        // rebuilding tessellation while bounding pixel error.
        let scale_bucket =
            |scale: f32| ((scale.clamp(0.25, 128.0).log2() * 2.0).ceil() * 0.5).exp2();
        let untransformed = scale_bucket(scale);
        for id in &self.order {
            let index = id.0 as usize;
            let layer = &tree.layers[index];
            let parent = layer
                .parent
                .map_or(IDENTITY, |parent| self.transforms[parent.0 as usize]);
            let transform = if matches!(
                layer.kind,
                LayerKind::Offset { .. } | LayerKind::Transform { .. }
            ) {
                let transform = compose(parent, layer_transform(&layer.kind));
                if !transform.iter().all(|value| value.is_finite()) {
                    return Err(Status::BadScene);
                }
                transform
            } else {
                parent
            };
            self.transforms[index] = transform;
            if let LayerKind::Picture { picture } = layer.kind {
                let [a, b, c, d, ..] = transform;
                let scale = if [a, b, c, d] == IDENTITY[..4] {
                    untransformed
                } else {
                    scale_bucket(scale * a.hypot(b).max(c.hypot(d)))
                };
                self.scales
                    .entry(picture)
                    .and_modify(|previous| *previous = previous.max(scale))
                    .or_insert(scale);
            }
        }
        Ok(())
    }

    fn paint_order(&mut self, tree: &LayerTree) -> Result<(), Status> {
        self.order.clear();
        if tree.layers.is_empty() {
            return Ok(());
        }
        self.pending.clear();
        self.pending.push((tree.root, None, 0));
        self.seen.clear();
        self.seen.resize(tree.layers.len(), false);
        self.order.reserve(tree.layers.len());
        while let Some((id, parent, depth)) = self.pending.pop() {
            let index = id.0 as usize;
            let layer = tree.layers.get(index).ok_or(Status::BadScene)?;
            if self.seen[index] || layer.parent != parent || depth > 256 {
                return Err(Status::BadScene);
            }
            self.seen[index] = true;
            self.order.push(id);
            if let Some(next) = layer.next {
                self.pending.push((next, parent, depth));
            }
            if let Some(child) = layer.first_child {
                if matches!(
                    layer.kind,
                    LayerKind::Picture { .. }
                        | LayerKind::PlatformView { .. }
                        | LayerKind::Fill { .. }
                        | LayerKind::Paint(_)
                ) {
                    return Err(Status::BadScene);
                }
                self.pending.push((child, Some(id), depth + 1));
            }
        }
        if self.order.len() != tree.layers.len() {
            return Err(Status::BadScene);
        }
        Ok(())
    }
}

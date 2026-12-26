//! Precomputed static scene metadata and zero-allocation incremental layer bounds updates
//! for 120Hz compositor animation ticks.

use engine::scene::{
    Layer, LayerId, LayerKind, LayerTree, PaintBounds, PictureFlags, PictureId, ShaderProgramId,
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::damage::{
    Affine2D, FILTER_AA_PAD, LayerBoundsCache, clip_rect_is_empty, expand_world_bounds_by_blur,
    expand_world_bounds_by_drop_shadows, layer_ref, occluded_clips_in_subtree, picture_ref,
};

/// Static scene tables computed once per scene submission (`submit_scene` / `submit_layer_delta`)
/// and reused across all subsequent compositor ticks without re-scanning static siblings.
#[derive(Default)]
pub(crate) struct StaticSceneMeta {
    pub(crate) shader_reads_backdrop: FxHashMap<ShaderProgramId, bool>,
    pub(crate) animated_shader_ids: FxHashSet<ShaderProgramId>,
    pub(crate) incoming_ctm: Vec<Affine2D>,
    pub(crate) incoming_clip: Vec<PaintBounds>,
    pub(crate) subtree_has_dynamic: Vec<bool>,
    pub(crate) animated_set: Vec<bool>,
    pub(crate) static_children_bounds: FxHashMap<LayerId, PaintBounds>,
    pub(crate) static_occluded_clips: FxHashMap<LayerId, u32>,
    pub(crate) animated_children: FxHashMap<LayerId, Vec<LayerId>>,
}

impl StaticSceneMeta {
    pub(crate) fn build(
        tree: &LayerTree,
        picture_index: &FxHashMap<PictureId, usize>,
        base_bounds: &LayerBoundsCache,
    ) -> Self {
        let shader_reads_backdrop: FxHashMap<ShaderProgramId, bool> = tree
            .shader_programs
            .iter()
            .map(|s| (s.id, s.source.contains("iBackdrop")))
            .collect();
        let animated_shader_ids: FxHashSet<ShaderProgramId> = tree
            .shader_programs
            .iter()
            .filter(|s| s.animated || s.source.contains("iTime"))
            .map(|s| s.id)
            .collect();

        let has_compositor_work = !tree.tracks.is_empty()
            || !tree.programs.is_empty()
            || !tree.scroll_programs.is_empty();
        if !has_compositor_work || tree.layers.is_empty() {
            return Self {
                shader_reads_backdrop,
                animated_shader_ids,
                ..Self::default()
            };
        }

        let len = tree.layers.len();
        let mut animated_set = vec![false; len];
        let mut mark_with_ancestors = |start: LayerId| {
            let mut cur = Some(start);
            let mut hops = 0usize;
            while let Some(id) = cur {
                let idx = id.0 as usize;
                if idx >= len || animated_set[idx] || hops >= len {
                    break;
                }
                animated_set[idx] = true;
                hops += 1;
                cur = tree.layers[idx].parent;
            }
        };
        for track in tree.tracks.iter() {
            mark_with_ancestors(track.layer);
            for binding in track.scroll_bindings.iter() {
                mark_with_ancestors(binding.layer);
            }
        }
        for program in tree.programs.iter() {
            for binding in program.bindings.iter() {
                mark_with_ancestors(binding.layer);
            }
        }
        for program in tree.scroll_programs.iter() {
            for binding in program.bindings.iter() {
                mark_with_ancestors(binding.layer);
            }
        }

        let mut meta = Self {
            shader_reads_backdrop,
            animated_shader_ids,
            incoming_ctm: vec![Affine2D::IDENTITY; len],
            incoming_clip: vec![PaintBounds::Unbounded; len],
            subtree_has_dynamic: vec![false; len],
            animated_set,
            static_children_bounds: FxHashMap::default(),
            static_occluded_clips: FxHashMap::default(),
            animated_children: FxHashMap::default(),
        };

        let mut current = Some(tree.root);
        let mut visited = 0usize;
        while let Some(id) = current {
            if visited >= len {
                break;
            }
            visited += 1;
            populate_static_meta_walk(
                tree,
                picture_index,
                base_bounds,
                &mut meta,
                id,
                Affine2D::IDENTITY,
                PaintBounds::Unbounded,
                0,
            );
            current = tree.layers.get(id.0 as usize).and_then(|l| l.next);
        }
        meta
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "initial O(N) static metadata walk threads scene tree, base bounds, transform/clip state, and output meta"
)]
fn populate_static_meta_walk(
    tree: &LayerTree,
    picture_index: &FxHashMap<PictureId, usize>,
    base_bounds: &LayerBoundsCache,
    meta: &mut StaticSceneMeta,
    id: LayerId,
    ctm: Affine2D,
    active_clip_world: PaintBounds,
    depth: usize,
) -> bool {
    let idx = id.0 as usize;
    if depth > tree.layers.len() || idx >= tree.layers.len() {
        return true;
    }
    meta.incoming_ctm[idx] = ctm;
    meta.incoming_clip[idx] = active_clip_world;

    let layer = &tree.layers[idx];
    let (child_ctm, child_clip) = child_transform_and_clip(layer, ctm, active_clip_world);

    let mut has_dynamic = match &layer.kind {
        LayerKind::PlatformView { .. }
        | LayerKind::BackdropBlur { .. }
        | LayerKind::BackdropMaterial { .. } => true,
        LayerKind::Picture { picture } => {
            picture_ref(tree, picture_index, *picture).is_some_and(|pic| {
                let pm = pic.cache_meta();
                pm.flags.contains(PictureFlags::READS_BACKDROP)
                    || pm.flags.contains(PictureFlags::HAS_SHADER)
                    || pm.flags.contains(PictureFlags::HAS_IMAGES)
                    || !pic.images().is_empty()
            })
        }
        _ => false,
    };

    let is_animated_ancestor = meta.animated_set[idx];
    let mut static_bounds = PaintBounds::Empty;
    let mut static_occluded = 0u32;
    let mut anim_kids = Vec::new();

    let mut child = layer.first_child;
    let mut count = 0usize;
    while let Some(child_id) = child {
        if count >= tree.layers.len() {
            break;
        }
        count += 1;
        let child_dyn = populate_static_meta_walk(
            tree,
            picture_index,
            base_bounds,
            meta,
            child_id,
            child_ctm,
            child_clip,
            depth + 1,
        );
        has_dynamic |= child_dyn;
        if is_animated_ancestor {
            let c_idx = child_id.0 as usize;
            if meta.animated_set.get(c_idx).copied().unwrap_or(false) {
                anim_kids.push(child_id);
            } else {
                static_bounds = static_bounds.union(base_bounds.layer_bounds(child_id));
                static_occluded = static_occluded
                    .saturating_add(base_bounds.occluded_clips.get(c_idx).copied().unwrap_or(0));
            }
        }
        child = tree.layers.get(child_id.0 as usize).and_then(|l| l.next);
    }

    meta.subtree_has_dynamic[idx] = has_dynamic;
    if is_animated_ancestor {
        meta.static_children_bounds.insert(id, static_bounds);
        meta.static_occluded_clips.insert(id, static_occluded);
        meta.animated_children.insert(id, anim_kids);
    }
    has_dynamic
}

#[inline]
fn child_transform_and_clip(
    layer: &Layer,
    ctm: Affine2D,
    active_clip_world: PaintBounds,
) -> (Affine2D, PaintBounds) {
    match &layer.kind {
        LayerKind::Offset { x, y } => (ctm.translate(*x, *y), active_clip_world),
        LayerKind::Transform {
            translate_x,
            translate_y,
            rotate_rad,
            scale_x,
            scale_y,
        } => (
            ctm.concat(Affine2D::from_transform(
                *translate_x,
                *translate_y,
                *rotate_rad,
                *scale_x,
                *scale_y,
            )),
            active_clip_world,
        ),
        LayerKind::TransformMatrix { matrix, .. } => {
            (ctm.concat(Affine2D::from_m44(matrix)), active_clip_world)
        }
        LayerKind::Clip { x, y, w, h, .. } => {
            let local = PaintBounds::from_rect([*x, *y, *w, *h]);
            let world = ctm.map_bounds(local).expand(FILTER_AA_PAD);
            (ctm, active_clip_world.intersect(world))
        }
        LayerKind::CornerClip { bounds, .. }
        | LayerKind::ClipPath { bounds, .. }
        | LayerKind::Mask { bounds, .. } => {
            let local = PaintBounds::from_rect(*bounds);
            let world = ctm.map_bounds(local).expand(FILTER_AA_PAD);
            (ctm, active_clip_world.intersect(world))
        }
        LayerKind::BackdropBlur { x, y, w, h, .. } => {
            let local = PaintBounds::from_rect([*x, *y, *w, *h]);
            let world = ctm.map_bounds(local).expand(FILTER_AA_PAD);
            (ctm, active_clip_world.intersect(world))
        }
        LayerKind::BackdropMaterial { bounds, .. } => {
            let local = PaintBounds::from_rect(*bounds);
            let world = ctm.map_bounds(local).expand(FILTER_AA_PAD);
            (ctm, active_clip_world.intersect(world))
        }
        LayerKind::Blur { sigma, .. }
            if sigma.is_finite()
                && *sigma > 0.0
                && !matches!(active_clip_world, PaintBounds::Empty) =>
        {
            (ctm, PaintBounds::Unbounded)
        }
        LayerKind::DropShadow { shadows, .. }
            if !shadows.is_empty() && !matches!(active_clip_world, PaintBounds::Empty) =>
        {
            (ctm, PaintBounds::Unbounded)
        }
        LayerKind::ColorFilter { matrix, .. }
            if matrix[3][4].abs() > 1e-6 && !matches!(active_clip_world, PaintBounds::Empty) =>
        {
            (ctm, PaintBounds::Unbounded)
        }
        _ => (ctm, active_clip_world),
    }
}

#[inline]
fn own_static_bounds(
    tree: &LayerTree,
    picture_index: &FxHashMap<PictureId, usize>,
    layer: &Layer,
    ctm: Affine2D,
) -> PaintBounds {
    match &layer.kind {
        LayerKind::Paint(slot) => {
            let stroke_pad = if slot.stroke_width.is_finite() {
                slot.stroke_width.max(0.0) * 0.5 + 1.0
            } else {
                1.0
            };
            ctm.map_bounds(PaintBounds::from_rect(slot.bounds).expand(stroke_pad))
        }
        LayerKind::Fill { bounds, .. } => {
            ctm.map_bounds(PaintBounds::from_rect(*bounds).expand(1.0))
        }
        LayerKind::Picture { picture } => {
            if let Some(pic) = picture_ref(tree, picture_index, *picture) {
                let pic_ctm = ctm.translate(pic.origin.0, pic.origin.1);
                pic_ctm.map_bounds(pic.cache_meta().bounds)
            } else {
                PaintBounds::Empty
            }
        }
        _ => PaintBounds::Empty,
    }
}

#[inline]
fn combine_layer_world_bounds(
    layer: &Layer,
    own: PaintBounds,
    children_bounds: PaintBounds,
    ctm: Affine2D,
    active_clip_world: PaintBounds,
    child_clip: PaintBounds,
) -> PaintBounds {
    let combined = match &layer.kind {
        LayerKind::Blur { sigma, .. } => {
            if sigma.is_finite() && *sigma > 0.0 {
                expand_world_bounds_by_blur(children_bounds, *sigma, ctm)
            } else {
                children_bounds
            }
        }
        LayerKind::DropShadow { shadows, .. } => {
            expand_world_bounds_by_drop_shadows(children_bounds, shadows, ctm)
        }
        LayerKind::ColorFilter { matrix, .. } => {
            if matrix[3][4].abs() > 1e-6 {
                PaintBounds::Unbounded
            } else {
                children_bounds
            }
        }
        LayerKind::Clip { .. }
        | LayerKind::CornerClip { .. }
        | LayerKind::ClipPath { .. }
        | LayerKind::Mask { .. } => children_bounds.intersect(child_clip),
        LayerKind::BackdropBlur { .. } | LayerKind::BackdropMaterial { .. } => {
            own.union(children_bounds).intersect(child_clip)
        }
        _ => own.union(children_bounds),
    };
    combined.intersect(active_clip_world)
}

#[expect(
    clippy::too_many_arguments,
    reason = "zero-alloc recursive static subtree bounds refresh"
)]
fn recompute_static_subtree(
    tree: &LayerTree,
    picture_index: &FxHashMap<PictureId, usize>,
    overrides: &FxHashMap<LayerId, Layer>,
    id: LayerId,
    ctm: Affine2D,
    active_clip_world: PaintBounds,
    cache: &mut LayerBoundsCache,
    depth: usize,
) -> PaintBounds {
    if depth > tree.layers.len() {
        return PaintBounds::Unbounded;
    }
    let Some(layer) = layer_ref(tree, overrides, id) else {
        return PaintBounds::Empty;
    };
    if matches!(layer.kind, LayerKind::Opacity { alpha: 0, .. }) {
        if let Some(slot) = cache.world_bounds.get_mut(id.0 as usize) {
            *slot = PaintBounds::Empty;
        }
        if let Some(slot) = cache.occluded_clips.get_mut(id.0 as usize) {
            *slot = 0;
        }
        return PaintBounds::Empty;
    }
    let (child_ctm, child_clip) = child_transform_and_clip(layer, ctm, active_clip_world);
    let own = own_static_bounds(tree, picture_index, layer, ctm);

    let mut children_bounds = PaintBounds::Empty;
    let mut child = layer.first_child;
    let mut count = 0usize;
    while let Some(child_id) = child {
        if count >= tree.layers.len() {
            break;
        }
        count += 1;
        let b = recompute_static_subtree(
            tree,
            picture_index,
            overrides,
            child_id,
            child_ctm,
            child_clip,
            cache,
            depth + 1,
        );
        children_bounds = children_bounds.union(b);
        child = layer_ref(tree, overrides, child_id).and_then(|l| l.next);
    }

    let final_world = combine_layer_world_bounds(
        layer,
        own,
        children_bounds,
        ctm,
        active_clip_world,
        child_clip,
    );
    if let Some(slot) = cache.world_bounds.get_mut(id.0 as usize) {
        *slot = final_world;
    }
    let occluded = occluded_clips_in_subtree(tree, overrides, layer, cache);
    if let Some(slot) = cache.occluded_clips.get_mut(id.0 as usize) {
        *slot = occluded;
    }
    final_world
}

/// Incrementally updates `cache.world_bounds` and `cache.occluded_clips` in place for only
/// `dirty_roots` and their ancestors using `StaticSceneMeta` (zero heap allocations).
///
/// Returns `false` if any dirty root is outside `meta.animated_set` or contains dynamic/backdrop
/// subtrees, signaling the caller to fall back to a full in-place bounds pass.
pub(crate) fn update_layer_bounds_incremental(
    tree: &LayerTree,
    picture_index: &FxHashMap<PictureId, usize>,
    meta: &StaticSceneMeta,
    overrides: &FxHashMap<LayerId, Layer>,
    dirty_roots: &[LayerId],
    cache: &mut LayerBoundsCache,
) -> bool {
    let len = tree.layers.len();
    if meta.animated_set.len() != len
        || cache.world_bounds.len() != len
        || cache.occluded_clips.len() != len
    {
        return false;
    }

    // Verify every dirty root (and any overridden ancestor) is eligible for the zero-alloc static path.
    for &root_id in dirty_roots {
        let idx = root_id.0 as usize;
        if idx >= len || !meta.animated_set[idx] || meta.subtree_has_dynamic[idx] {
            return false;
        }
        // Check overridden ancestors too.
        let mut cur = tree.layers[idx].parent;
        let mut hops = 0usize;
        while let Some(anc) = cur {
            let a_idx = anc.0 as usize;
            if a_idx >= len || hops >= len {
                return false;
            }
            if overrides.contains_key(&anc) && meta.subtree_has_dynamic[a_idx] {
                return false;
            }
            hops += 1;
            cur = tree.layers[a_idx].parent;
        }
    }

    for &root_id in dirty_roots {
        // Skip if an ancestor is already in `dirty_roots` (it will update this subtree).
        let mut covered_by_dirty = false;
        let mut highest_overridden = root_id;
        let mut cur = tree.layers[root_id.0 as usize].parent;
        let mut hops = 0usize;
        while let Some(anc) = cur {
            if hops >= len {
                break;
            }
            if dirty_roots.contains(&anc) {
                covered_by_dirty = true;
                break;
            }
            if overrides.contains_key(&anc) {
                highest_overridden = anc;
            }
            hops += 1;
            cur = tree.layers.get(anc.0 as usize).and_then(|l| l.parent);
        }
        if covered_by_dirty {
            continue;
        }

        // Recompute the subtree rooted at `highest_overridden` using its invariant incoming CTM/clip.
        let top_idx = highest_overridden.0 as usize;
        let _ = recompute_static_subtree(
            tree,
            picture_index,
            overrides,
            highest_overridden,
            meta.incoming_ctm[top_idx],
            meta.incoming_clip[top_idx],
            cache,
            0,
        );

        // Propagate updated bounds & occluded clip counts up through non-overridden ancestors in O(depth).
        let mut anc = tree.layers[top_idx].parent;
        let mut up_hops = 0usize;
        while let Some(anc_id) = anc {
            let a_idx = anc_id.0 as usize;
            if a_idx >= len || up_hops >= len {
                break;
            }
            up_hops += 1;
            let Some(layer) = layer_ref(tree, overrides, anc_id) else {
                break;
            };
            if matches!(layer.kind, LayerKind::Opacity { alpha: 0, .. }) {
                cache.world_bounds[a_idx] = PaintBounds::Empty;
                cache.occluded_clips[a_idx] = 0;
                anc = layer.parent;
                continue;
            }
            let ctm = meta.incoming_ctm[a_idx];
            let active_clip_world = meta.incoming_clip[a_idx];
            let (_, child_clip) = child_transform_and_clip(layer, ctm, active_clip_world);
            let own = own_static_bounds(tree, picture_index, layer, ctm);

            let mut children_bounds = meta
                .static_children_bounds
                .get(&anc_id)
                .copied()
                .unwrap_or(PaintBounds::Empty);
            let mut occluded = if clip_rect_is_empty(&layer.kind) {
                1
            } else {
                meta.static_occluded_clips
                    .get(&anc_id)
                    .copied()
                    .unwrap_or(0)
            };
            if let Some(anim_kids) = meta.animated_children.get(&anc_id) {
                for &kid in anim_kids {
                    let k_idx = kid.0 as usize;
                    children_bounds = children_bounds.union(cache.layer_bounds(kid));
                    if !clip_rect_is_empty(&layer.kind) {
                        occluded = occluded
                            .saturating_add(cache.occluded_clips.get(k_idx).copied().unwrap_or(0));
                    }
                }
            }
            cache.world_bounds[a_idx] = combine_layer_world_bounds(
                layer,
                own,
                children_bounds,
                ctm,
                active_clip_world,
                child_clip,
            );
            cache.occluded_clips[a_idx] = occluded;
            anc = layer.parent;
        }
    }
    true
}

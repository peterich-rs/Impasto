//! Full [`LayerTree`] and [`Command`] playback onto a [`skia_safe::Canvas`].

mod commands;
mod filters;
mod primitives;
mod shadow_cache;
#[cfg(test)]
mod tests;
mod text;

use std::sync::Arc;

use crate::scene::{
    BlendMode, Gradient, Layer, LayerId, LayerKind, LayerTree, PaintBounds, Picture, PictureFlags,
    PictureId,
};
use rustc_hash::{FxHashMap, FxHashSet};
use skia_safe::canvas::SaveLayerRec;
use skia_safe::{
    AlphaType, Canvas, ClipOp, Color, FilterMode, Image, Matrix, MipmapMode, Paint, PaintStyle,
    QuickReject, Rect, SamplingOptions, Surface, TileMode, image_filters,
};

use crate::raster::color::premul_linear_to_color4f;
use crate::raster::damage::LayerBoundsCache;
use crate::raster::fonts::FontLibrary;
use crate::raster::geometry::{RectShape, rect_from_array};
use crate::raster::picture_cache::{CachedPicture, PictureCache, PictureCacheKey, PromotionSpec};
use crate::raster::runtime_effect::{EffectFailure, RuntimeEffectCache};
use crate::raster::{GpuImage, PixelSize, RenderStats};

use self::filters::{
    apply_backdrop_blur, apply_backdrop_material, apply_gradient_masks, blend_mode_to_sk,
    build_drop_shadow_filter, drop_shadow_layer_bounds, expand_damage_for_blur_input,
    expand_damage_for_drop_shadow_input, linear_color_matrix_filter, matrix_max_scale,
};
pub(crate) use self::shadow_cache::ShadowCache;
pub(crate) use self::text::{TextPlaybackCache, draw_shaped_paragraph_with_paint};

const LAYER_FLAG_MASK: u32 = 0;

struct Playback<'a> {
    surface: &'a mut Surface,
    layer_depth: usize,
    tree: &'a LayerTree,
    picture_index: Option<&'a FxHashMap<PictureId, usize>>,
    fonts: &'a FontLibrary,
    textures: &'a FxHashMap<Arc<str>, GpuImage>,
    effects: &'a mut RuntimeEffectCache,
    path_cache: &'a mut crate::raster::canvas2d::SkPathCache,
    text_cache: &'a mut TextPlaybackCache,
    shadows: &'a mut ShadowCache,
    picture_cache: Option<&'a mut PictureCache>,
    overrides: &'a FxHashMap<LayerId, Layer>,
    shader_uniform_overrides: &'a FxHashMap<LayerId, Vec<(u8, f32)>>,
    subset: Option<&'a FxHashSet<LayerId>>,
    damage_logical: Option<Rect>,
    layer_bounds: Option<&'a LayerBoundsCache>,
    point_scale: f32,
    pixels: PixelSize,
    elapsed_secs: f32,
    stats: RenderStats,
    effect_failures: Vec<EffectFailure>,
}

enum PushEntry {
    Restored {
        saved: usize,
        offscreen: bool,
    },
    Mask {
        saved: usize,
        rect: Rect,
        gradients: Arc<[Gradient]>,
    },
    Skipped,
}

#[derive(Default)]
pub(crate) struct PlaybackOutput {
    pub(crate) stats: RenderStats,
    pub(crate) effect_failures: Vec<EffectFailure>,
}

/// Partitions `tree` into N+1 layer-ID slices separated by `LayerKind::PlatformView` nodes.
///
/// Returns an empty vector when the scene contains no `PlatformView` nodes.
#[cfg(any(test, target_os = "ios", target_os = "macos"))]
pub(crate) fn compute_platform_view_slices(tree: &LayerTree) -> Vec<FxHashSet<LayerId>> {
    if tree.layers.is_empty()
        || !tree
            .layers
            .iter()
            .any(|layer| matches!(layer.kind, LayerKind::PlatformView { .. }))
    {
        return Vec::new();
    }

    struct Walk<'a> {
        tree: &'a LayerTree,
        slices: Vec<FxHashSet<LayerId>>,
        ancestors: Vec<LayerId>,
        visited: usize,
    }

    impl Walk<'_> {
        fn visit_siblings(&mut self, start: Option<LayerId>) {
            let mut current = start;
            while let Some(id) = current {
                if self.visited >= self.tree.layers.len() {
                    break;
                }
                self.visited += 1;
                let Some(layer) = self.tree.layers.get(id.0 as usize) else {
                    break;
                };
                match layer.kind {
                    LayerKind::PlatformView { .. } => {
                        self.slices.push(FxHashSet::default());
                        self.visit_siblings(layer.first_child);
                    }
                    _ => {
                        self.ancestors.push(id);
                        let draws_self = matches!(
                            layer.kind,
                            LayerKind::Paint(_)
                                | LayerKind::Fill { .. }
                                | LayerKind::Picture { .. }
                        );
                        if (layer.first_child.is_none() || draws_self)
                            && let Some(slice) = self.slices.last_mut()
                        {
                            slice.extend(self.ancestors.iter().copied());
                        }
                        self.visit_siblings(layer.first_child);
                        self.ancestors.pop();
                    }
                }
                current = layer.next;
            }
        }
    }

    let mut walk = Walk {
        tree,
        slices: vec![FxHashSet::default()],
        ancestors: Vec::new(),
        visited: 0,
    };
    walk.visit_siblings(Some(tree.root));
    walk.slices
}

/// Renders `tree` into `canvas` at logical pixel dimensions `pixels` and `point_scale`.
#[cfg(test)]
#[expect(
    clippy::too_many_arguments,
    reason = "internal playback entry carries pre-resolved font, texture, effect cache, and timing state"
)]
pub(crate) fn render_tree(
    surface: &mut Surface,
    tree: &LayerTree,
    picture_index: Option<&FxHashMap<PictureId, usize>>,
    fonts: &FontLibrary,
    textures: &FxHashMap<Arc<str>, GpuImage>,
    effects: &mut RuntimeEffectCache,
    path_cache: &mut crate::raster::canvas2d::SkPathCache,
    text_cache: &mut TextPlaybackCache,
    shadows: &mut ShadowCache,
    picture_cache: Option<&mut PictureCache>,
    overrides: &FxHashMap<LayerId, Layer>,
    shader_uniform_overrides: &FxHashMap<LayerId, Vec<(u8, f32)>>,
    damage_logical: Option<Rect>,
    layer_bounds: Option<&LayerBoundsCache>,
    point_scale: f32,
    pixels: PixelSize,
    elapsed_secs: f32,
) -> PlaybackOutput {
    render_tree_slice(
        surface,
        tree,
        picture_index,
        fonts,
        textures,
        effects,
        path_cache,
        text_cache,
        shadows,
        picture_cache,
        overrides,
        shader_uniform_overrides,
        None,
        damage_logical,
        layer_bounds,
        point_scale,
        pixels,
        elapsed_secs,
    )
}

/// Renders an optional `subset` of `tree` into `surface` at logical pixel dimensions `pixels`.
#[expect(
    clippy::too_many_arguments,
    reason = "internal playback entry carries pre-resolved font, texture, effect cache, and timing state"
)]
pub(crate) fn render_tree_slice(
    surface: &mut Surface,
    tree: &LayerTree,
    picture_index: Option<&FxHashMap<PictureId, usize>>,
    fonts: &FontLibrary,
    textures: &FxHashMap<Arc<str>, GpuImage>,
    effects: &mut RuntimeEffectCache,
    path_cache: &mut crate::raster::canvas2d::SkPathCache,
    text_cache: &mut TextPlaybackCache,
    shadows: &mut ShadowCache,
    picture_cache: Option<&mut PictureCache>,
    overrides: &FxHashMap<LayerId, Layer>,
    shader_uniform_overrides: &FxHashMap<LayerId, Vec<(u8, f32)>>,
    subset: Option<&FxHashSet<LayerId>>,
    damage_logical: Option<Rect>,
    layer_bounds: Option<&LayerBoundsCache>,
    point_scale: f32,
    pixels: PixelSize,
    elapsed_secs: f32,
) -> PlaybackOutput {
    let root_save = surface.canvas().save();
    surface.canvas().scale((point_scale, point_scale));

    let mut ctx = Playback {
        surface,
        layer_depth: 0,
        tree,
        picture_index,
        fonts,
        textures,
        effects,
        path_cache,
        text_cache,
        shadows,
        picture_cache,
        overrides,
        shader_uniform_overrides,
        subset,
        damage_logical,
        layer_bounds,
        point_scale,
        pixels,
        elapsed_secs,
        stats: RenderStats {
            passes: 1,
            main_passes: 1,
            direct_present: true,
            ..Default::default()
        },
        effect_failures: Vec::new(),
    };

    if !tree.layers.is_empty() {
        let mut current = Some(tree.root);
        let mut visited = 0usize;
        while let Some(id) = current {
            if visited >= tree.layers.len() {
                break;
            }
            visited += 1;
            ctx.render_layer(id);
            current = ctx.layer(id).and_then(|layer| layer.next);
        }
    }

    ctx.surface.canvas().restore_to_count(root_save);
    ctx.stats.shadow_cache_bytes = ctx.shadows.bytes() as u64;
    if let Some(cache) = ctx.picture_cache.as_ref() {
        ctx.stats.picture_cache_bytes = cache.bytes() as u64;
        ctx.stats.picture_cache_peak_bytes = cache.peak_bytes() as u64;
        ctx.stats.promotion_alloc_bytes = cache.promotion_alloc_bytes() as u64;
        ctx.stats.picture_cache_evictions = cache.evictions_this_frame();
        ctx.stats.pooled_texture_bytes = cache.bytes() as u64;
        ctx.stats.offscreen_peak_bytes = ctx
            .stats
            .offscreen_peak_bytes
            .max((cache.peak_bytes().saturating_add(ctx.shadows.bytes())) as u64);
    }
    PlaybackOutput {
        stats: ctx.stats,
        effect_failures: ctx.effect_failures,
    }
}

impl<'a> Playback<'a> {
    #[inline]
    pub(super) fn rejects_local_rect(&mut self, rect: Rect, pad: f32) -> bool {
        if !rect.left.is_finite()
            || !rect.top.is_finite()
            || !rect.right.is_finite()
            || !rect.bottom.is_finite()
            || !pad.is_finite()
        {
            return false;
        }
        let padded = if pad > 0.0 {
            rect.with_outset((pad, pad))
        } else {
            rect
        };
        if !padded.left.is_finite()
            || !padded.top.is_finite()
            || !padded.right.is_finite()
            || !padded.bottom.is_finite()
        {
            return false;
        }
        self.surface.canvas().quick_reject(&padded)
    }

    /// Returns the current canvas CTM in logical/scene world coordinates (excluding `point_scale`).
    fn logical_ctm(&mut self) -> Matrix {
        let mut m = self.surface.canvas().local_to_device_as_3x3();
        if self.point_scale.is_finite() && self.point_scale > 0.0 && self.point_scale != 1.0 {
            let inv = 1.0 / self.point_scale;
            m.post_scale((inv, inv), None);
        }
        m
    }

    /// Maps the precomputed world bounds of `id` back to the current local coordinate space,
    /// uniting with `fallback` when available so overflowing children are never clipped.
    fn local_content_bounds_for_layer(
        &mut self,
        id: LayerId,
        fallback: Option<Rect>,
    ) -> Option<Rect> {
        let Some(cache) = self.layer_bounds else {
            return fallback;
        };
        match cache.layer_bounds(id) {
            PaintBounds::Unbounded => None,
            PaintBounds::Empty => fallback,
            PaintBounds::Finite([wx, wy, ww, wh]) => {
                let inv = self.logical_ctm().invert()?;
                let mapped = inv.map_rect(Rect::from_xywh(wx, wy, ww, wh)).0;
                if !mapped.left.is_finite()
                    || !mapped.top.is_finite()
                    || !mapped.right.is_finite()
                    || !mapped.bottom.is_finite()
                {
                    return None;
                }
                let mut united = mapped;
                if let Some(fb) = fallback {
                    united.join(fb);
                }
                Some(united)
            }
        }
    }

    fn picture(&self, id: PictureId) -> Option<&'a Picture> {
        if let Some(index) = self.picture_index {
            index
                .get(&id)
                .and_then(|&slot| self.tree.pictures.get(slot))
                .map(Arc::as_ref)
        } else {
            self.tree.picture(id)
        }
    }

    fn layer(&self, id: LayerId) -> Option<&'a Layer> {
        self.overrides
            .get(&id)
            .or_else(|| self.tree.layers.get(id.0 as usize))
    }

    fn render_children(&mut self, parent: &Layer) {
        let mut child = parent.first_child;
        let mut count = 0usize;
        while let Some(child_id) = child {
            if count >= self.tree.layers.len() {
                break;
            }
            count += 1;
            self.render_layer(child_id);
            child = self.layer(child_id).and_then(|node| node.next);
        }
    }

    fn render_layer(&mut self, id: LayerId) {
        if self.subset.is_some_and(|set| !set.contains(&id)) {
            return;
        }
        if let (Some(dmg), Some(cache)) = (self.damage_logical, self.layer_bounds)
            && let Some(wb) = cache.world_bounds.get(id.0 as usize).copied()
        {
            match wb {
                PaintBounds::Empty => {
                    self.stats.layers_culled = self.stats.layers_culled.saturating_add(1);
                    let occluded = cache
                        .occluded_clips
                        .get(id.0 as usize)
                        .copied()
                        .unwrap_or(0);
                    self.stats.occluded_siblings =
                        self.stats.occluded_siblings.saturating_add(occluded);
                    return;
                }
                PaintBounds::Finite([x, y, w, h]) => {
                    if x + w <= dmg.left || x >= dmg.right || y + h <= dmg.top || y >= dmg.bottom {
                        self.stats.layers_culled = self.stats.layers_culled.saturating_add(1);
                        return;
                    }
                }
                PaintBounds::Unbounded => {}
            }
        }
        let Some(layer) = self.layer(id) else {
            return;
        };
        let _ = LAYER_FLAG_MASK;

        match &layer.kind {
            LayerKind::Paint(slot) => {
                self.draw_retained_rect(slot);
                self.render_children(layer);
            }
            LayerKind::Fill {
                bounds,
                radius,
                corners,
                color,
            } => {
                if let Some(rect) = rect_from_array(*bounds) {
                    let (c4f, cs) = premul_linear_to_color4f(*color);
                    let mut paint = Paint::new(c4f, &cs);
                    paint.set_anti_alias(true);
                    paint.set_style(PaintStyle::Fill);
                    let shape = RectShape::from_corner_shape(rect, *radius, *corners);
                    shape.draw(self.surface.canvas(), &paint);
                    self.stats.draws = self.stats.draws.saturating_add(1);
                }
                self.render_children(layer);
            }
            LayerKind::Offset { x, y } => {
                let saved = self.surface.canvas().save();
                self.surface.canvas().translate((*x, *y));
                self.render_children(layer);
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::Transform {
                translate_x,
                translate_y,
                rotate_rad,
                scale_x,
                scale_y,
            } => {
                let saved = self.surface.canvas().save();
                self.surface
                    .canvas()
                    .translate((*translate_x, *translate_y));
                if *rotate_rad != 0.0 {
                    self.surface.canvas().rotate(rotate_rad.to_degrees(), None);
                }
                if *scale_x != 1.0 || *scale_y != 1.0 {
                    self.surface.canvas().scale((*scale_x, *scale_y));
                }
                self.render_children(layer);
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::Clip {
                x,
                y,
                w,
                h,
                corner_radius,
            } => {
                let Some(rect) = rect_from_array([*x, *y, *w, *h]) else {
                    self.stats.occluded_siblings = self.stats.occluded_siblings.saturating_add(1);
                    return;
                };
                let saved = self.surface.canvas().save();
                let shape = RectShape::from_corner_shape(rect, *corner_radius, None);
                shape.clip(self.surface.canvas(), ClipOp::Intersect, true);
                self.render_children(layer);
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::CornerClip { bounds, corners } => {
                let Some(rect) = rect_from_array(*bounds) else {
                    self.stats.occluded_siblings = self.stats.occluded_siblings.saturating_add(1);
                    return;
                };
                let saved = self.surface.canvas().save();
                let shape = RectShape::from_corner_shape(rect, 0.0, Some(*corners));
                shape.clip(self.surface.canvas(), ClipOp::Intersect, true);
                self.render_children(layer);
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::Opacity { x, y, w, h, alpha } => {
                if *alpha == 0 {
                    return;
                }
                if *alpha == 255 {
                    self.render_children(layer);
                    return;
                }
                let bounds = rect_from_array([*x, *y, *w, *h]);
                if let Some(rect) = bounds
                    && self.rejects_local_rect(rect, 0.0)
                {
                    return;
                }
                let saved = self
                    .surface
                    .canvas()
                    .save_layer_alpha(bounds, u32::from(*alpha));
                self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
                self.stats.passes = self.stats.passes.saturating_add(1);
                self.layer_depth += 1;
                self.render_children(layer);
                self.layer_depth -= 1;
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::Blur { x, y, w, h, sigma } => {
                if !sigma.is_finite() || *sigma <= 0.0 {
                    self.render_children(layer);
                    return;
                }
                let margin = *sigma * 3.0;
                let bounds = rect_from_array([
                    *x - margin,
                    *y - margin,
                    *w + margin * 2.0,
                    *h + margin * 2.0,
                ]);
                let mut paint = Paint::default();
                if let Some(filter) =
                    image_filters::blur((*sigma, *sigma), TileMode::Decal, None, None)
                {
                    paint.set_image_filter(filter);
                }
                let rec = match bounds.as_ref() {
                    Some(bounds) => SaveLayerRec::default().bounds(bounds).paint(&paint),
                    None => SaveLayerRec::default().paint(&paint),
                };
                let saved = self.surface.canvas().save_layer(&rec);
                self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
                self.stats.passes = self.stats.passes.saturating_add(1);
                // Expand logical damage by the reverse 3*sigma Gaussian halo so neighbor
                // geometry contributing to damaged pixels is kept while distant subtrees still cull.
                let prev_damage = self.damage_logical;
                let logical_ctm = self.logical_ctm();
                self.damage_logical = prev_damage.and_then(|dmg| {
                    let max_scale = matrix_max_scale(&logical_ctm)?;
                    Some(expand_damage_for_blur_input(dmg, *sigma, max_scale))
                });
                self.layer_depth += 1;
                self.render_children(layer);
                self.layer_depth -= 1;
                self.damage_logical = prev_damage;
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::ColorFilter { bounds, matrix } => {
                let mut paint = Paint::default();
                let cf = linear_color_matrix_filter(matrix);
                paint.set_color_filter(cf);
                let layer_bounds = if matrix[3][4].abs() <= 1e-6 {
                    self.local_content_bounds_for_layer(id, bounds.and_then(rect_from_array))
                } else {
                    None
                };
                let rec = match layer_bounds.as_ref() {
                    Some(bounds) => SaveLayerRec::default().bounds(bounds).paint(&paint),
                    None => SaveLayerRec::default().paint(&paint),
                };
                let saved = self.surface.canvas().save_layer(&rec);
                self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
                self.stats.passes = self.stats.passes.saturating_add(1);
                self.layer_depth += 1;
                self.render_children(layer);
                self.layer_depth -= 1;
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::DropShadow {
                x,
                y,
                w,
                h,
                shadows,
            } => {
                if shadows.is_empty() {
                    self.render_children(layer);
                    return;
                }
                let mut paint = Paint::default();
                if let Some(filter) = build_drop_shadow_filter(shadows) {
                    paint.set_image_filter(filter);
                }
                let local_content =
                    self.local_content_bounds_for_layer(id, rect_from_array([*x, *y, *w, *h]));
                let layer_bounds =
                    local_content.and_then(|rect| drop_shadow_layer_bounds(rect, shadows));
                let rec = match layer_bounds.as_ref() {
                    Some(bounds) => SaveLayerRec::default().bounds(bounds).paint(&paint),
                    None => SaveLayerRec::default().paint(&paint),
                };
                let saved = self.surface.canvas().save_layer(&rec);
                self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
                self.stats.passes = self.stats.passes.saturating_add(1);
                // Expand logical damage by reverse shadow offsets and blur halos so source
                // geometry casting shadows into the damaged area stays unculled.
                let prev_damage = self.damage_logical;
                let logical_ctm = self.logical_ctm();
                self.damage_logical = prev_damage.and_then(|dmg| {
                    expand_damage_for_drop_shadow_input(dmg, shadows, &logical_ctm)
                });
                self.layer_depth += 1;
                self.render_children(layer);
                self.layer_depth -= 1;
                self.damage_logical = prev_damage;
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::BackdropBlur { x, y, w, h, sigma } => {
                let Some(rect) = rect_from_array([*x, *y, *w, *h]) else {
                    return;
                };
                let pad = if sigma.is_finite() && *sigma > 0.0 {
                    *sigma * 3.0
                } else {
                    0.0
                };
                if self.rejects_local_rect(rect, pad) {
                    return;
                }
                let saved = self.surface.canvas().save();
                self.surface
                    .canvas()
                    .clip_rect(rect, ClipOp::Intersect, true);
                if sigma.is_finite() && *sigma > 0.0 {
                    apply_backdrop_blur(self.surface.canvas(), rect, None, *sigma);
                    self.stats.backdrop_passes = self.stats.backdrop_passes.saturating_add(1);
                    self.stats.passes = self.stats.passes.saturating_add(1);
                }
                self.render_children(layer);
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::BackdropMaterial {
                bounds,
                corners,
                material,
            } => {
                let Some(rect) = rect_from_array(*bounds) else {
                    return;
                };
                if self.rejects_local_rect(rect, 0.0) {
                    return;
                }
                let saved = self.surface.canvas().save();
                let shape = RectShape::from_corner_shape(rect, 0.0, *corners);
                shape.clip(self.surface.canvas(), ClipOp::Intersect, true);
                if material.is_valid() {
                    apply_backdrop_material(self.surface.canvas(), rect, material);
                    self.stats.backdrop_passes = self.stats.backdrop_passes.saturating_add(1);
                    self.stats.passes = self.stats.passes.saturating_add(1);
                }
                self.render_children(layer);
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::Blend { x, y, w, h, mode } => {
                if *mode == BlendMode::SrcOver {
                    self.render_children(layer);
                    return;
                }
                let mut paint = Paint::default();
                paint.set_blend_mode(blend_mode_to_sk(*mode));
                let bounds = rect_from_array([*x, *y, *w, *h]);
                let rec = match bounds.as_ref() {
                    Some(bounds) => SaveLayerRec::default().bounds(bounds).paint(&paint),
                    None => SaveLayerRec::default().paint(&paint),
                };
                let saved = self.surface.canvas().save_layer(&rec);
                self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
                self.stats.passes = self.stats.passes.saturating_add(1);
                self.layer_depth += 1;
                self.render_children(layer);
                self.layer_depth -= 1;
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::TransformMatrix {
                matrix,
                backface_hidden,
            } => {
                let saved = self.surface.canvas().save();
                self.surface
                    .canvas()
                    .concat_44(&skia_safe::M44::col_major(matrix));
                if !(*backface_hidden && is_backface_culled(self.surface.canvas())) {
                    self.render_children(layer);
                }
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::ClipPath { bounds, corners } => {
                let Some(rect) = rect_from_array(*bounds) else {
                    self.stats.occluded_siblings = self.stats.occluded_siblings.saturating_add(1);
                    return;
                };
                let saved = self.surface.canvas().save();
                let shape = RectShape::from_corner_shape(rect, 0.0, Some(*corners));
                shape.clip(self.surface.canvas(), ClipOp::Intersect, true);
                self.render_children(layer);
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::PathClip { origin, path } => {
                let saved = self.surface.canvas().save();
                let sk_path = self.path_cache.get_or_build(path);
                self.surface.canvas().translate((origin[0], origin[1]));
                self.surface
                    .canvas()
                    .clip_path(&sk_path, ClipOp::Intersect, true);
                self.surface.canvas().translate((-origin[0], -origin[1]));
                self.render_children(layer);
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::Mask { bounds, gradients } => {
                if gradients.is_empty() {
                    self.render_children(layer);
                    return;
                }
                let Some(rect) = rect_from_array(*bounds) else {
                    return;
                };
                let rec = SaveLayerRec::default().bounds(&rect);
                let saved = self.surface.canvas().save_layer(&rec);
                self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
                self.stats.passes = self.stats.passes.saturating_add(1);
                self.layer_depth += 1;
                self.render_children(layer);
                self.layer_depth -= 1;
                apply_gradient_masks(self.surface.canvas(), rect, gradients, &mut self.stats);
                self.surface.canvas().restore_to_count(saved);
            }
            LayerKind::Picture { picture } => {
                if let Some(pic) = self.picture(*picture) {
                    self.render_picture_layer(id, pic);
                }
                self.render_children(layer);
            }
            LayerKind::PlatformView { node, bounds } => {
                let key = format!(
                    "{}platform-view-{node}",
                    crate::scene::image::EXTERNAL_TEXTURE_PREFIX
                );
                if let Some(img) = self.textures.get(key.as_str())
                    && let Some(dst) = rect_from_array(*bounds)
                {
                    let paint = Paint::default();
                    let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::None);
                    self.surface.canvas().draw_image_rect_with_sampling_options(
                        img.image(),
                        None,
                        dst,
                        sampling,
                        &paint,
                    );
                    self.stats.draws = self.stats.draws.saturating_add(1);
                }
                self.render_children(layer);
            }
        }
    }

    fn render_picture_layer(&mut self, id: LayerId, pic: &'a Picture) {
        let saved = self.surface.canvas().save();
        self.surface.canvas().translate(pic.origin);
        let layer_uniforms = self.shader_uniform_overrides.get(&id).map(Vec::as_slice);
        let meta = pic.cache_meta();

        if self.picture_cache.is_some() && layer_uniforms.is_none() && meta.is_phase1_cacheable() {
            let ctm = self.surface.canvas().local_to_device_as_3x3();
            if let Some((eff_scale, is_int_tx)) =
                extract_exact_cache_transform(&ctm, meta.flags.contains(PictureFlags::HAS_TEXT))
                && let Some(key) = PictureCacheKey::new(pic.id, pic.generation, eff_scale)
            {
                if let Some(cache) = self.picture_cache.as_deref_mut()
                    && let Some(cached) = cache.get(key)
                {
                    draw_cached_picture(self.surface.canvas(), cached, &ctm, is_int_tx);
                    self.stats.picture_cache_hits = self.stats.picture_cache_hits.saturating_add(1);
                    self.stats.resident_draws = self.stats.resident_draws.saturating_add(1);
                    self.stats.draws = self.stats.draws.saturating_add(1);
                    self.surface.canvas().restore_to_count(saved);
                    return;
                }

                self.stats.picture_cache_misses = self.stats.picture_cache_misses.saturating_add(1);

                let promoted = self
                    .picture_cache
                    .as_deref_mut()
                    .and_then(|cache| cache.try_admit(pic, eff_scale));
                if let Some(spec) = promoted {
                    if let Some(image) = self.rasterize_picture_offscreen(pic, &spec) {
                        if let Some(cache) = self.picture_cache.as_deref_mut() {
                            cache.insert(spec, image);
                            self.stats.picture_cache_promotions =
                                self.stats.picture_cache_promotions.saturating_add(1);
                            if let Some(cached) = cache.get(spec.key) {
                                draw_cached_picture(self.surface.canvas(), cached, &ctm, is_int_tx);
                                self.stats.resident_draws =
                                    self.stats.resident_draws.saturating_add(1);
                                self.stats.draws = self.stats.draws.saturating_add(1);
                                self.surface.canvas().restore_to_count(saved);
                                return;
                            }
                        }
                    } else if let Some(cache) = self.picture_cache.as_deref_mut() {
                        cache.rollback_promotion(spec.bytes);
                    }
                }
            }
        }

        self.stats.pictures_replayed = self.stats.pictures_replayed.saturating_add(1);
        self.stats.commands_replayed = self
            .stats
            .commands_replayed
            .saturating_add(u32::try_from(pic.commands().len()).unwrap_or(u32::MAX));
        self.replay_commands(pic.commands(), layer_uniforms);
        self.surface.canvas().restore_to_count(saved);
    }

    fn rasterize_picture_offscreen(
        &mut self,
        pic: &'a Picture,
        spec: &PromotionSpec,
    ) -> Option<Image> {
        let info = self
            .surface
            .canvas()
            .image_info()
            .with_dimensions((spec.size_px[0], spec.size_px[1]))
            .with_alpha_type(AlphaType::Premul);
        let mut surface = self.surface.canvas().new_surface(&info, None)?;
        {
            let off_canvas = surface.canvas();
            off_canvas.clear(Color::TRANSPARENT);
            off_canvas.translate((-spec.origin_px[0] as f32, -spec.origin_px[1] as f32));
            off_canvas.scale((spec.scale, spec.scale));
            let mut sub = Playback {
                surface: &mut surface,
                layer_depth: 0,
                tree: self.tree,
                picture_index: self.picture_index,
                fonts: self.fonts,
                textures: self.textures,
                effects: self.effects,
                path_cache: self.path_cache,
                text_cache: self.text_cache,
                shadows: self.shadows,
                picture_cache: None,
                overrides: self.overrides,
                shader_uniform_overrides: self.shader_uniform_overrides,
                subset: None,
                damage_logical: None,
                layer_bounds: None,
                point_scale: spec.scale,
                pixels: PixelSize::new(
                    u32::try_from(spec.size_px[0]).unwrap_or(1),
                    u32::try_from(spec.size_px[1]).unwrap_or(1),
                ),
                elapsed_secs: self.elapsed_secs,
                stats: RenderStats::default(),
                effect_failures: Vec::new(),
            };
            sub.replay_commands(pic.commands(), None);
            self.stats.offscreen_passes = self
                .stats
                .offscreen_passes
                .saturating_add(1)
                .saturating_add(sub.stats.offscreen_passes);
            self.stats.passes = self
                .stats
                .passes
                .saturating_add(1)
                .saturating_add(sub.stats.offscreen_passes);
            self.stats.pictures_replayed = self.stats.pictures_replayed.saturating_add(1);
            self.stats.commands_replayed = self
                .stats
                .commands_replayed
                .saturating_add(u32::try_from(pic.commands().len()).unwrap_or(u32::MAX));
            self.effect_failures.extend(sub.effect_failures);
        }
        Some(surface.image_snapshot())
    }
}

/// Validates that `ctm` is a pure 2D translation + uniform positive scale.
/// Text-bearing pictures additionally require integer device-pixel translation so
/// `snap_device_glyph` phase matches uncached vector playback bit-for-bit.
fn extract_exact_cache_transform(ctm: &Matrix, has_text: bool) -> Option<(f32, bool)> {
    if ctm.has_perspective() || ctm.skew_x().abs() > 1e-6 || ctm.skew_y().abs() > 1e-6 {
        return None;
    }
    let sx = ctm.scale_x();
    let sy = ctm.scale_y();
    if !sx.is_finite() || !sy.is_finite() || sx <= 0.0 || (sx - sy).abs() > 1e-5 {
        return None;
    }
    let tx = ctm.translate_x();
    let ty = ctm.translate_y();
    if !tx.is_finite() || !ty.is_finite() {
        return None;
    }
    let is_int_tx = (tx - tx.round()).abs() < 1e-3 && (ty - ty.round()).abs() < 1e-3;
    if has_text && !is_int_tx {
        return None;
    }
    Some((sx, is_int_tx))
}

/// Draws a cached physical-pixel snapshot directly in device space so the active CTM
/// does not double-scale the image while preserving all active clip stacks.
fn draw_cached_picture(canvas: &Canvas, cached: &CachedPicture, ctm: &Matrix, is_int_tx: bool) {
    let saved = canvas.save();
    let dst_x = ctm.translate_x() + cached.origin_px[0] as f32;
    let dst_y = ctm.translate_y() + cached.origin_px[1] as f32;
    canvas.reset_matrix();
    let sampling = if is_int_tx {
        SamplingOptions::new(FilterMode::Nearest, MipmapMode::None)
    } else {
        SamplingOptions::new(FilterMode::Linear, MipmapMode::None)
    };
    canvas.draw_image_with_sampling_options(&cached.image, (dst_x, dst_y), sampling, None);
    canvas.restore_to_count(saved);
}

fn is_backface_culled(canvas: &Canvas) -> bool {
    let m = canvas.local_to_device_as_3x3();
    let (a, b, c) = (f64::from(m[0]), f64::from(m[1]), f64::from(m[2]));
    let (d, e, f) = (f64::from(m[3]), f64::from(m[4]), f64::from(m[5]));
    let (g, h, i) = (f64::from(m[6]), f64::from(m[7]), f64::from(m[8]));
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    !det.is_finite() || det <= 0.0
}

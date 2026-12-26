//! Conservative frame-to-frame damage in logical points and physical pixels.

use std::sync::Arc;

use engine::scene::{
    Command, DropShadow, Layer, LayerId, LayerKind, LayerTree, PaintBounds, Picture, PictureFlags,
    PictureId, SceneChanges, SceneDelta, ShaderProgramId,
};
use rustc_hash::{FxHashMap, FxHashSet};
use skia_safe::Rect;

use crate::{FullRedrawReason, PixelSize};

/// Pixels potentially modified by an installed scene.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DamageRect {
    Empty,
    /// The minimum inclusive X/Y and maximum exclusive X/Y.
    Rect([i32; 4]),
    #[default]
    Full,
}

/// Conservative damage in logical scene points before clamping to a specific viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum LogicalDamage {
    Empty,
    /// `[x, y, width, height]` in scene points.
    Rect([f32; 4]),
    #[default]
    Full,
}

/// Maximum repaired fraction of a retained target before upgrading to a full redraw.
pub const PARTIAL_REDRAW_MAX_FRACTION: f64 = 0.55;

/// Extra safety margin (scene points) added to filter kernels and clips for AA coverage.
pub(crate) const FILTER_AA_PAD: f32 = 2.0;

/// Conservative refraction sampling margin (scene points) for `iBackdrop` runtime shaders.
pub(crate) const SHADER_BACKDROP_MARGIN: f32 = 32.0;

/// Returns the conservative viewport bounds in logical scene points for frustum culling.
pub(crate) fn viewport_logical_rect(pixels: PixelSize, scale: f32) -> Option<Rect> {
    if !pixels.is_usable() || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let inv = 1.0 / scale;
    Some(Rect::from_ltrb(
        -FILTER_AA_PAD,
        -FILTER_AA_PAD,
        pixels.width as f32 * inv + FILTER_AA_PAD,
        pixels.height as f32 * inv + FILTER_AA_PAD,
    ))
}

impl DamageRect {
    /// Clips to the target and returns a physical-pixel scissor `[x, y, w, h]`.
    pub fn to_u32_clamped(self, pixels: PixelSize) -> Option<[u32; 4]> {
        match self {
            Self::Empty => None,
            Self::Full => pixels
                .is_usable()
                .then_some([0, 0, pixels.width, pixels.height]),
            Self::Rect([x0, y0, x1, y1]) => {
                let x0 = u32::try_from(x0).unwrap_or(0).min(pixels.width);
                let y0 = u32::try_from(y0).unwrap_or(0).min(pixels.height);
                let x1 = u32::try_from(x1).unwrap_or(0).min(pixels.width);
                let y1 = u32::try_from(y1).unwrap_or(0).min(pixels.height);
                (x0 < x1 && y0 < y1).then_some([x0, y0, x1 - x0, y1 - y0])
            }
        }
    }

    /// Computes the fraction of the target touched by the damage.
    pub fn fraction(self, pixels: PixelSize) -> f64 {
        match self {
            Self::Empty => 0.0,
            Self::Full => 1.0,
            Self::Rect([x0, y0, x1, y1]) if pixels.is_usable() => {
                let [w, h] = [i64::from(pixels.width), i64::from(pixels.height)];
                let width = (i64::from(x1).min(w) - i64::from(x0).max(0)).max(0);
                let height = (i64::from(y1).min(h) - i64::from(y0).max(0)).max(0);
                (width as f64 * height as f64) / (w as f64 * h as f64)
            }
            Self::Rect(_) => 0.0,
        }
    }

    /// Converts a physical damage rect back into a conservative logical rect for layer culling.
    pub(crate) fn to_logical_rect(self, scale: f32) -> Option<Rect> {
        let Self::Rect([x0, y0, x1, y1]) = self else {
            return None;
        };
        if !scale.is_finite() || scale <= 0.0 || x0 >= x1 || y0 >= y1 {
            return None;
        }
        let inv = 1.0 / scale;
        Some(Rect::from_ltrb(
            x0 as f32 * inv,
            y0 as f32 * inv,
            x1 as f32 * inv,
            y1 as f32 * inv,
        ))
    }

    /// Converts a physical damage rect into a Skia `Rect` for `Canvas::clip_rect`.
    pub(crate) fn to_physical_sk_rect(self) -> Option<Rect> {
        let Self::Rect([x0, y0, x1, y1]) = self else {
            return None;
        };
        (x0 < x1 && y0 < y1).then(|| Rect::from_ltrb(x0 as f32, y0 as f32, x1 as f32, y1 as f32))
    }
}

impl LogicalDamage {
    /// Converts unclamped logical damage to physical pixels (for `SubmitStats::damage`).
    pub(crate) fn to_unclamped_physical(self, scale: f32) -> DamageRect {
        if !scale.is_finite() || scale <= 0.0 {
            return DamageRect::Full;
        }
        match self {
            Self::Empty => DamageRect::Empty,
            Self::Full => DamageRect::Full,
            Self::Rect([x, y, w, h]) => {
                if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
                    return DamageRect::Full;
                }
                if w <= 0.0 || h <= 0.0 {
                    return DamageRect::Empty;
                }
                let x0 = (x * scale).floor() - 1.0;
                let y0 = (y * scale).floor() - 1.0;
                let x1 = ((x + w) * scale).ceil() + 1.0;
                let y1 = ((y + h) * scale).ceil() + 1.0;
                if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
                    return DamageRect::Full;
                }
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "clamped to i32::MIN..=i32::MAX before conversion"
                )]
                let rect = [
                    x0.clamp(i32::MIN as f32, i32::MAX as f32) as i32,
                    y0.clamp(i32::MIN as f32, i32::MAX as f32) as i32,
                    x1.clamp(i32::MIN as f32, i32::MAX as f32) as i32,
                    y1.clamp(i32::MIN as f32, i32::MAX as f32) as i32,
                ];
                if rect[0] >= rect[2] || rect[1] >= rect[3] {
                    DamageRect::Empty
                } else {
                    DamageRect::Rect(rect)
                }
            }
        }
    }

    /// Converts logical damage to viewport-clamped physical pixels and applies the area threshold.
    pub(crate) fn to_physical(
        self,
        scale: f32,
        pixels: PixelSize,
        base_reason: FullRedrawReason,
    ) -> (DamageRect, FullRedrawReason) {
        if !pixels.is_usable() || !scale.is_finite() || scale <= 0.0 {
            return (DamageRect::Full, FullRedrawReason::ResizeOrDeviceChange);
        }
        match self {
            Self::Empty => (DamageRect::Empty, FullRedrawReason::None),
            Self::Full => (
                DamageRect::Full,
                if base_reason == FullRedrawReason::None {
                    FullRedrawReason::UnboundedDamage
                } else {
                    base_reason
                },
            ),
            Self::Rect([x, y, w, h]) => {
                if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
                    return (DamageRect::Full, FullRedrawReason::UnboundedDamage);
                }
                if w <= 0.0 || h <= 0.0 {
                    return (DamageRect::Empty, FullRedrawReason::None);
                }
                let Ok(max_w) = i32::try_from(pixels.width) else {
                    return (DamageRect::Full, FullRedrawReason::ResizeOrDeviceChange);
                };
                let Ok(max_h) = i32::try_from(pixels.height) else {
                    return (DamageRect::Full, FullRedrawReason::ResizeOrDeviceChange);
                };
                let x0 = ((x * scale).floor() - 1.0).clamp(0.0, max_w as f32);
                let y0 = ((y * scale).floor() - 1.0).clamp(0.0, max_h as f32);
                let x1 = (((x + w) * scale).ceil() + 1.0).clamp(0.0, max_w as f32);
                let y1 = (((y + h) * scale).ceil() + 1.0).clamp(0.0, max_h as f32);
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "clamped to 0..=max_w/max_h which fit in i32"
                )]
                let rect = [x0 as i32, y0 as i32, x1 as i32, y1 as i32];
                if rect[0] >= rect[2] || rect[1] >= rect[3] {
                    return (DamageRect::Empty, FullRedrawReason::None);
                }
                let damage = DamageRect::Rect(rect);
                if damage.fraction(pixels) > PARTIAL_REDRAW_MAX_FRACTION {
                    (DamageRect::Full, FullRedrawReason::AreaAboveThreshold)
                } else {
                    (damage, FullRedrawReason::None)
                }
            }
        }
    }
}

/// Precomputed world-space output and input sampling bounds for one backdrop-reading node.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BackdropRegion {
    pub(crate) layer: LayerId,
    /// Pixels written by this backdrop effect in logical world space.
    pub(crate) output_bounds: PaintBounds,
    /// Underlying pixels read by this backdrop effect in logical world space.
    pub(crate) input_sample_bounds: PaintBounds,
}

/// Precomputed world-space output bounds for a dynamic shader or texture consumer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DynamicRegion {
    pub(crate) layer: LayerId,
    pub(crate) bounds: PaintBounds,
}

/// Cached world-space bounds and filter/backdrop metadata for an installed [`LayerTree`].
#[derive(Clone, Debug, Default)]
pub(crate) struct LayerBoundsCache {
    /// Conservative world-space subtree output bounds per `LayerId` (in scene points).
    pub(crate) world_bounds: Vec<PaintBounds>,
    /// Rejecting clips in this subtree that playback would count in `occluded_siblings`.
    ///
    /// A rejecting clip hides its children, so nested clips are not included.
    pub(crate) occluded_clips: Vec<u32>,
    /// Backdrop-reading layers/commands in paint order with fixed output & input sample rects.
    pub(crate) backdrops: Vec<BackdropRegion>,
    /// True if any backdrop-reading effect cannot be bounded reliably.
    pub(crate) has_unbounded_backdrop: bool,
    /// Animated / `iTime`-dependent shader regions in logical world space.
    pub(crate) animated_shaders: Vec<DynamicRegion>,
    /// Texture consumers indexed by source URI/id (`Image`, `Canvas`, `ShaderEffect`, `PlatformView`).
    pub(crate) texture_consumers: FxHashMap<Arc<str>, Vec<DynamicRegion>>,
    /// True if any dynamic/texture region cannot be bounded reliably.
    pub(crate) has_unbounded_dynamic: bool,
}

impl LayerBoundsCache {
    pub(crate) fn layer_bounds(&self, id: LayerId) -> PaintBounds {
        self.world_bounds
            .get(id.0 as usize)
            .copied()
            .unwrap_or(PaintBounds::Unbounded)
    }
}

/// 2D affine matrix `[a, b, c, d, tx, ty]` mapping `(x, y) -> (a*x + c*y + tx, b*x + d*y + ty)`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Affine2D {
    Finite([f32; 6]),
    Complex,
}

impl Affine2D {
    pub(crate) const IDENTITY: Self = Self::Finite([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub(crate) fn translate(self, dx: f32, dy: f32) -> Self {
        if !dx.is_finite() || !dy.is_finite() {
            return Self::Complex;
        }
        match self {
            Self::Complex => Self::Complex,
            Self::Finite([a, b, c, d, tx, ty]) => {
                Self::Finite([a, b, c, d, tx + a * dx + c * dy, ty + b * dx + d * dy])
            }
        }
    }

    pub(crate) fn concat(self, other: Self) -> Self {
        match (self, other) {
            (
                Self::Finite([a1, b1, c1, d1, tx1, ty1]),
                Self::Finite([a2, b2, c2, d2, tx2, ty2]),
            ) => {
                let m = [
                    a1 * a2 + c1 * b2,
                    b1 * a2 + d1 * b2,
                    a1 * c2 + c1 * d2,
                    b1 * c2 + d1 * d2,
                    a1 * tx2 + c1 * ty2 + tx1,
                    b1 * tx2 + d1 * ty2 + ty1,
                ];
                if m.iter().all(|v| v.is_finite()) {
                    Self::Finite(m)
                } else {
                    Self::Complex
                }
            }
            _ => Self::Complex,
        }
    }

    pub(crate) fn from_transform(tx: f32, ty: f32, rotate_rad: f32, sx: f32, sy: f32) -> Self {
        if ![tx, ty, rotate_rad, sx, sy].iter().all(|v| v.is_finite()) {
            return Self::Complex;
        }
        let (sin, cos) = rotate_rad.sin_cos();
        // Matches playback.rs: translate -> rotate -> scale.
        Self::Finite([cos * sx, sin * sx, -sin * sy, cos * sy, tx, ty])
    }

    pub(crate) fn from_m44(m: &[f32; 16]) -> Self {
        if !m.iter().all(|v| v.is_finite()) {
            return Self::Complex;
        }
        // Column-major 4x4: reject perspective or non-trivial Z projection.
        if m[3].abs() > 1e-6
            || m[7].abs() > 1e-6
            || m[11].abs() > 1e-6
            || (m[15] - 1.0).abs() > 1e-6
        {
            return Self::Complex;
        }
        Self::Finite([m[0], m[1], m[4], m[5], m[12], m[13]])
    }

    pub(crate) fn map_bounds(self, bounds: PaintBounds) -> PaintBounds {
        match (self, bounds) {
            (_, PaintBounds::Empty) => PaintBounds::Empty,
            (_, PaintBounds::Unbounded) | (Self::Complex, _) => PaintBounds::Unbounded,
            (Self::Finite([a, b, c, d, tx, ty]), PaintBounds::Finite([x, y, w, h])) => {
                if w <= 0.0 || h <= 0.0 {
                    return PaintBounds::Empty;
                }
                let corners = [(x, y), (x + w, y), (x, y + h), (x + w, y + h)];
                let mut min_x = f32::INFINITY;
                let mut min_y = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for (px, py) in corners {
                    let wx = a * px + c * py + tx;
                    let wy = b * px + d * py + ty;
                    if !wx.is_finite() || !wy.is_finite() {
                        return PaintBounds::Unbounded;
                    }
                    min_x = min_x.min(wx);
                    min_y = min_y.min(wy);
                    max_x = max_x.max(wx);
                    max_y = max_y.max(wy);
                }
                PaintBounds::from_minmax(min_x, min_y, max_x, max_y)
            }
        }
    }

    /// Maximum linear scale factor for conservatively expanding isotropic filter radii in world space.
    fn max_scale(self) -> Option<f32> {
        let Self::Finite([a, b, c, d, _, _]) = self else {
            return None;
        };
        let sx = a.hypot(b);
        let sy = c.hypot(d);
        let s = sx.max(sy);
        (s.is_finite() && s >= 0.0).then_some(s)
    }
}

pub(crate) fn layer_ref<'a>(
    tree: &'a LayerTree,
    overrides: &'a FxHashMap<LayerId, Layer>,
    id: LayerId,
) -> Option<&'a Layer> {
    overrides
        .get(&id)
        .or_else(|| tree.layers.get(id.0 as usize))
}

pub(crate) fn picture_ref<'a>(
    tree: &'a LayerTree,
    picture_index: &FxHashMap<PictureId, usize>,
    id: PictureId,
) -> Option<&'a Picture> {
    picture_index
        .get(&id)
        .and_then(|&slot| tree.pictures.get(slot))
        .map(Arc::as_ref)
}

/// Computes conservative world-space subtree bounds and backdrop/dynamic regions for every layer.
pub(crate) fn compute_layer_bounds(
    tree: &LayerTree,
    picture_index: &FxHashMap<PictureId, usize>,
    overrides: &FxHashMap<LayerId, Layer>,
) -> LayerBoundsCache {
    let mut cache = LayerBoundsCache::default();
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
    compute_layer_bounds_into(
        tree,
        picture_index,
        overrides,
        &shader_reads_backdrop,
        &animated_shader_ids,
        &mut cache,
    );
    cache
}

/// Recomputes world-space subtree bounds in place into `cache`, reusing existing vector capacities.
pub(crate) fn compute_layer_bounds_into(
    tree: &LayerTree,
    picture_index: &FxHashMap<PictureId, usize>,
    overrides: &FxHashMap<LayerId, Layer>,
    shader_reads_backdrop: &FxHashMap<ShaderProgramId, bool>,
    animated_shader_ids: &FxHashSet<ShaderProgramId>,
    cache: &mut LayerBoundsCache,
) {
    cache.world_bounds.clear();
    cache
        .world_bounds
        .resize(tree.layers.len(), PaintBounds::Empty);
    cache.occluded_clips.clear();
    cache.occluded_clips.resize(tree.layers.len(), 0);
    cache.backdrops.clear();
    cache.has_unbounded_backdrop = false;
    cache.animated_shaders.clear();
    cache.texture_consumers.clear();
    cache.has_unbounded_dynamic = false;
    if tree.layers.is_empty() {
        return;
    }

    let mut current = Some(tree.root);
    let mut visited = 0usize;
    while let Some(id) = current {
        if visited >= tree.layers.len() {
            break;
        }
        visited += 1;
        let _ = compute_subtree_bounds(
            tree,
            picture_index,
            overrides,
            shader_reads_backdrop,
            animated_shader_ids,
            id,
            Affine2D::IDENTITY,
            PaintBounds::Unbounded,
            cache,
            0,
        );
        current = layer_ref(tree, overrides, id).and_then(|l| l.next);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "recursive bounds traversal threads read-only scene tables, transform/clip state, and output cache"
)]
fn compute_subtree_bounds(
    tree: &LayerTree,
    picture_index: &FxHashMap<PictureId, usize>,
    overrides: &FxHashMap<LayerId, Layer>,
    shader_reads_backdrop: &FxHashMap<ShaderProgramId, bool>,
    animated_shader_ids: &FxHashSet<ShaderProgramId>,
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

    let (child_ctm, child_clip) = match &layer.kind {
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
        LayerKind::Opacity { alpha: 0, .. } => {
            // Completely invisible subtree (matches playback.rs:463).
            if let Some(slot) = cache.world_bounds.get_mut(id.0 as usize) {
                *slot = PaintBounds::Empty;
            }
            return PaintBounds::Empty;
        }
        _ => (ctm, active_clip_world),
    };

    // Own content contribution (before children).
    let mut own = match &layer.kind {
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
        LayerKind::PlatformView { node, bounds } => {
            let world = ctm.map_bounds(PaintBounds::from_rect(*bounds));
            let key: Arc<str> = Arc::from(format!(
                "{}platform-view-{node}",
                engine::scene::image::EXTERNAL_TEXTURE_PREFIX
            ));
            let consumer_bounds = world.expand(FILTER_AA_PAD).intersect(active_clip_world);
            register_texture_consumer(cache, key, id, consumer_bounds);
            world
        }
        LayerKind::BackdropBlur { x, y, w, h, sigma } => {
            let local = PaintBounds::from_rect([*x, *y, *w, *h]);
            let output = ctm.map_bounds(local).expand(FILTER_AA_PAD);
            let output_clipped = output.intersect(active_clip_world);
            if sigma.is_finite() && *sigma > 0.0 && !matches!(output_clipped, PaintBounds::Empty) {
                let margin = (*sigma * 3.0).ceil() + FILTER_AA_PAD;
                let input = ctm.map_bounds(local.expand(margin));
                if matches!(output_clipped, PaintBounds::Unbounded)
                    || matches!(input, PaintBounds::Unbounded)
                {
                    cache.has_unbounded_backdrop = true;
                } else {
                    cache.backdrops.push(BackdropRegion {
                        layer: id,
                        output_bounds: output_clipped,
                        input_sample_bounds: input,
                    });
                }
            }
            output
        }
        LayerKind::BackdropMaterial {
            bounds, material, ..
        } => {
            let local = PaintBounds::from_rect(*bounds);
            let output = ctm.map_bounds(local).expand(FILTER_AA_PAD);
            let output_clipped = output.intersect(active_clip_world);
            if material.is_valid() && !matches!(output_clipped, PaintBounds::Empty) {
                let margin = if material.sigma > 0.0 {
                    (material.sigma * 3.0).ceil() + FILTER_AA_PAD
                } else {
                    FILTER_AA_PAD
                };
                let input = ctm.map_bounds(local.expand(margin));
                if matches!(output_clipped, PaintBounds::Unbounded)
                    || matches!(input, PaintBounds::Unbounded)
                {
                    cache.has_unbounded_backdrop = true;
                } else {
                    cache.backdrops.push(BackdropRegion {
                        layer: id,
                        output_bounds: output_clipped,
                        input_sample_bounds: input,
                    });
                }
            }
            output
        }
        LayerKind::Picture { picture } => {
            if let Some(pic) = picture_ref(tree, picture_index, *picture) {
                let pic_ctm = ctm.translate(pic.origin.0, pic.origin.1);
                let meta = pic.cache_meta();
                if meta.flags.contains(PictureFlags::READS_BACKDROP)
                    || meta.flags.contains(PictureFlags::HAS_SHADER)
                    || meta.flags.contains(PictureFlags::HAS_IMAGES)
                    || !pic.images().is_empty()
                {
                    collect_picture_effects_and_dynamic(
                        pic,
                        id,
                        pic_ctm,
                        active_clip_world,
                        shader_reads_backdrop,
                        animated_shader_ids,
                        cache,
                    );
                }
                pic_ctm.map_bounds(meta.bounds)
            } else {
                PaintBounds::Empty
            }
        }
        _ => PaintBounds::Empty,
    };

    // Accumulate children bounds.
    let mut children_bounds = PaintBounds::Empty;
    let mut child = layer.first_child;
    let mut count = 0usize;
    while let Some(child_id) = child {
        if count >= tree.layers.len() {
            break;
        }
        count += 1;
        let b = compute_subtree_bounds(
            tree,
            picture_index,
            overrides,
            shader_reads_backdrop,
            animated_shader_ids,
            child_id,
            child_ctm,
            child_clip,
            cache,
            depth + 1,
        );
        children_bounds = children_bounds.union(b);
        child = layer_ref(tree, overrides, child_id).and_then(|l| l.next);
    }

    // Apply layer-level post-effects (Blur, DropShadow, ColorFilter, Clips, Masks).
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
            // Non-zero alpha translation in a 4x5 color matrix tints transparent pixels everywhere.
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
        _ => {
            own = own.union(children_bounds);
            own
        }
    };

    let final_world = combined.intersect(active_clip_world);
    if let Some(slot) = cache.world_bounds.get_mut(id.0 as usize) {
        *slot = final_world;
    }
    let occluded = occluded_clips_in_subtree(tree, overrides, layer, cache);
    if let Some(slot) = cache.occluded_clips.get_mut(id.0 as usize) {
        *slot = occluded;
    }
    final_world
}

/// Clips whose rectangle is empty. Playback counts each one as an occluded sibling
/// and does not visit its children. Non-finite clips stay unbounded and are counted
/// when the clip layer itself is visited.
pub(crate) fn clip_rect_is_empty(kind: &LayerKind) -> bool {
    match kind {
        LayerKind::Clip { x, y, w, h, .. } => {
            matches!(PaintBounds::from_rect([*x, *y, *w, *h]), PaintBounds::Empty)
        }
        LayerKind::CornerClip { bounds, .. } | LayerKind::ClipPath { bounds, .. } => {
            matches!(PaintBounds::from_rect(*bounds), PaintBounds::Empty)
        }
        _ => false,
    }
}

pub(crate) fn occluded_clips_in_subtree(
    tree: &LayerTree,
    overrides: &FxHashMap<LayerId, Layer>,
    layer: &Layer,
    cache: &LayerBoundsCache,
) -> u32 {
    if clip_rect_is_empty(&layer.kind) {
        return 1;
    }
    let mut sum = 0u32;
    let mut child = layer.first_child;
    let mut count = 0usize;
    while let Some(child_id) = child {
        if count >= tree.layers.len() {
            break;
        }
        count += 1;
        sum = sum.saturating_add(
            cache
                .occluded_clips
                .get(child_id.0 as usize)
                .copied()
                .unwrap_or(0),
        );
        child = layer_ref(tree, overrides, child_id).and_then(|node| node.next);
    }
    sum
}

pub(crate) fn expand_world_bounds_by_blur(
    bounds: PaintBounds,
    sigma: f32,
    ctm: Affine2D,
) -> PaintBounds {
    if matches!(bounds, PaintBounds::Empty) {
        return PaintBounds::Empty;
    }
    if !sigma.is_finite() || sigma <= 0.0 {
        return bounds;
    }
    let Some(scale) = ctm.max_scale() else {
        return PaintBounds::Unbounded;
    };
    let margin = (sigma * 3.0 * scale).ceil() + FILTER_AA_PAD;
    bounds.expand(margin)
}

pub(crate) fn expand_world_bounds_by_drop_shadows(
    bounds: PaintBounds,
    shadows: &[DropShadow],
    ctm: Affine2D,
) -> PaintBounds {
    if matches!(bounds, PaintBounds::Empty) || shadows.is_empty() {
        return bounds;
    }
    let Some(scale) = ctm.max_scale() else {
        return PaintBounds::Unbounded;
    };
    let mut out = bounds;
    for sh in shadows {
        if !sh.offset[0].is_finite() || !sh.offset[1].is_finite() || !sh.blur_sigma.is_finite() {
            return PaintBounds::Unbounded;
        }
        let max_off = sh.offset[0].hypot(sh.offset[1]) * scale;
        let blur = (sh.blur_sigma.max(0.0) * 3.0 * scale).ceil() + FILTER_AA_PAD;
        out = out.union(bounds.expand(max_off + blur));
    }
    out
}

fn register_animated_shader(cache: &mut LayerBoundsCache, layer: LayerId, bounds: PaintBounds) {
    if matches!(bounds, PaintBounds::Empty) {
        return;
    }
    if matches!(bounds, PaintBounds::Unbounded) {
        cache.has_unbounded_dynamic = true;
    }
    cache.animated_shaders.push(DynamicRegion { layer, bounds });
}

fn register_texture_consumer(
    cache: &mut LayerBoundsCache,
    source: Arc<str>,
    layer: LayerId,
    bounds: PaintBounds,
) {
    if matches!(bounds, PaintBounds::Empty) {
        return;
    }
    if matches!(bounds, PaintBounds::Unbounded) {
        cache.has_unbounded_dynamic = true;
    }
    cache
        .texture_consumers
        .entry(source)
        .or_default()
        .push(DynamicRegion { layer, bounds });
}

fn command_dynamic_bounds(
    local_rect: [f32; 4],
    cur: Affine2D,
    active_clip_world: PaintBounds,
    filter_depth: u32,
    pic_world_bounds: PaintBounds,
) -> PaintBounds {
    if filter_depth > 0 {
        pic_world_bounds
    } else {
        cur.map_bounds(PaintBounds::from_rect(local_rect))
            .expand(FILTER_AA_PAD)
            .intersect(active_clip_world)
    }
}

fn collect_picture_effects_and_dynamic(
    pic: &Picture,
    layer_id: LayerId,
    pic_ctm: Affine2D,
    active_clip_world: PaintBounds,
    shader_reads_backdrop: &FxHashMap<ShaderProgramId, bool>,
    animated_shader_ids: &FxHashSet<ShaderProgramId>,
    cache: &mut LayerBoundsCache,
) {
    let pic_world_bounds = pic_ctm
        .map_bounds(pic.cache_meta().bounds)
        .expand(FILTER_AA_PAD)
        .intersect(active_clip_world);
    let mut ctm_stack = vec![pic_ctm];
    let mut filter_stack = vec![false];
    let mut filter_depth: u32 = 0;

    for cmd in pic.commands().iter() {
        let cur = *ctm_stack.last().unwrap_or(&pic_ctm);
        match cmd.classify_scope() {
            engine::scene::CommandAction::NoopPush => {}
            engine::scene::CommandAction::Push(scope) => match scope {
                engine::scene::CommandScope::Transform {
                    translate_x,
                    translate_y,
                    rotate_rad,
                    scale_x,
                    scale_y,
                } => {
                    ctm_stack.push(cur.concat(Affine2D::from_transform(
                        translate_x,
                        translate_y,
                        rotate_rad,
                        scale_x,
                        scale_y,
                    )));
                    filter_stack.push(false);
                }
                engine::scene::CommandScope::TransformMatrix { matrix, .. } => {
                    ctm_stack.push(cur.concat(Affine2D::from_m44(matrix)));
                    filter_stack.push(false);
                }
                engine::scene::CommandScope::Clip { .. }
                | engine::scene::CommandScope::ClipPath { .. }
                | engine::scene::CommandScope::PathClip { .. }
                | engine::scene::CommandScope::Opacity { .. }
                | engine::scene::CommandScope::Mask { .. }
                | engine::scene::CommandScope::Blend { .. } => {
                    ctm_stack.push(cur);
                    filter_stack.push(false);
                }
                engine::scene::CommandScope::ColorFilter { matrix, .. } => {
                    let is_filter = matrix[3][4].abs() > 1e-6;
                    ctm_stack.push(cur);
                    filter_stack.push(is_filter);
                    if is_filter {
                        filter_depth = filter_depth.saturating_add(1);
                    }
                }
                engine::scene::CommandScope::DropShadow { shadows, .. } => {
                    let is_filter = !shadows.is_empty();
                    ctm_stack.push(cur);
                    filter_stack.push(is_filter);
                    if is_filter {
                        filter_depth = filter_depth.saturating_add(1);
                    }
                }
                engine::scene::CommandScope::Blur { .. } => {
                    ctm_stack.push(cur);
                    filter_stack.push(true);
                    filter_depth = filter_depth.saturating_add(1);
                }
                engine::scene::CommandScope::BackdropBlur { bounds, sigma } => {
                    let local = PaintBounds::from_rect(bounds);
                    let output = if filter_depth > 0 {
                        pic_world_bounds
                    } else {
                        cur.map_bounds(local)
                            .expand(FILTER_AA_PAD)
                            .intersect(active_clip_world)
                    };
                    if sigma.is_finite() && sigma > 0.0 && !matches!(output, PaintBounds::Empty) {
                        let margin = (sigma * 3.0).ceil() + FILTER_AA_PAD;
                        let input = cur.map_bounds(local.expand(margin));
                        if matches!(output, PaintBounds::Unbounded)
                            || matches!(input, PaintBounds::Unbounded)
                        {
                            cache.has_unbounded_backdrop = true;
                        } else {
                            cache.backdrops.push(BackdropRegion {
                                layer: layer_id,
                                output_bounds: output,
                                input_sample_bounds: input,
                            });
                        }
                    }
                    ctm_stack.push(cur);
                    filter_stack.push(false);
                }
                engine::scene::CommandScope::BackdropMaterial {
                    bounds, material, ..
                } => {
                    let local = PaintBounds::from_rect(bounds);
                    let output = if filter_depth > 0 {
                        pic_world_bounds
                    } else {
                        cur.map_bounds(local)
                            .expand(FILTER_AA_PAD)
                            .intersect(active_clip_world)
                    };
                    if material.is_valid() && !matches!(output, PaintBounds::Empty) {
                        let margin = if material.sigma > 0.0 {
                            (material.sigma * 3.0).ceil() + FILTER_AA_PAD
                        } else {
                            FILTER_AA_PAD
                        };
                        let input = cur.map_bounds(local.expand(margin));
                        if matches!(output, PaintBounds::Unbounded)
                            || matches!(input, PaintBounds::Unbounded)
                        {
                            cache.has_unbounded_backdrop = true;
                        } else {
                            cache.backdrops.push(BackdropRegion {
                                layer: layer_id,
                                output_bounds: output,
                                input_sample_bounds: input,
                            });
                        }
                    }
                    ctm_stack.push(cur);
                    filter_stack.push(false);
                }
            },
            engine::scene::CommandAction::Pop => {
                if ctm_stack.len() > 1 {
                    let _ = ctm_stack.pop();
                    if filter_stack.pop().unwrap_or(false) {
                        filter_depth = filter_depth.saturating_sub(1);
                    }
                }
            }
            engine::scene::CommandAction::Draw(draw) => match draw {
                Command::Image {
                    x, y, w, h, source, ..
                } => {
                    let region_bounds = command_dynamic_bounds(
                        [*x, *y, *w, *h],
                        cur,
                        active_clip_world,
                        filter_depth,
                        pic_world_bounds,
                    );
                    register_texture_consumer(cache, Arc::clone(source), layer_id, region_bounds);
                }
                Command::Canvas { list, .. } => {
                    for image_ref in list.images() {
                        register_texture_consumer(
                            cache,
                            Arc::clone(&image_ref.source),
                            layer_id,
                            pic_world_bounds,
                        );
                    }
                }
                Command::ShaderEffect {
                    bounds,
                    shader,
                    textures,
                    ..
                } => {
                    let region_bounds = command_dynamic_bounds(
                        *bounds,
                        cur,
                        active_clip_world,
                        filter_depth,
                        pic_world_bounds,
                    );
                    let mut reads_backdrop =
                        shader_reads_backdrop.get(shader).copied().unwrap_or(false);
                    for tex in textures.iter() {
                        if tex.as_ref() == engine::scene::BACKDROP_TEXTURE {
                            reads_backdrop = true;
                        } else {
                            register_texture_consumer(
                                cache,
                                Arc::clone(tex),
                                layer_id,
                                region_bounds,
                            );
                        }
                    }
                    if animated_shader_ids.contains(shader) {
                        register_animated_shader(cache, layer_id, region_bounds);
                    }
                    if reads_backdrop {
                        let local = PaintBounds::from_rect(*bounds);
                        let output = if filter_depth > 0 {
                            pic_world_bounds
                        } else {
                            cur.map_bounds(local)
                                .expand(FILTER_AA_PAD)
                                .intersect(active_clip_world)
                        };
                        let input =
                            cur.map_bounds(local.expand(SHADER_BACKDROP_MARGIN + FILTER_AA_PAD));
                        if matches!(output, PaintBounds::Unbounded)
                            || matches!(input, PaintBounds::Unbounded)
                        {
                            cache.has_unbounded_backdrop = true;
                        } else if !matches!(output, PaintBounds::Empty) {
                            cache.backdrops.push(BackdropRegion {
                                layer: layer_id,
                                output_bounds: output,
                                input_sample_bounds: input.union(output),
                            });
                        }
                    }
                }
                _ => {}
            },
        }
    }
}

fn ancestor_incoming_ctm(
    tree: &LayerTree,
    overrides: &FxHashMap<LayerId, Layer>,
    target: LayerId,
) -> Affine2D {
    let mut chain = [LayerId(0); 64];
    let mut len = 0usize;
    let mut cur = layer_ref(tree, overrides, target).and_then(|l| l.parent);
    while let Some(id) = cur {
        if len >= chain.len() {
            return Affine2D::Complex;
        }
        chain[len] = id;
        len += 1;
        cur = layer_ref(tree, overrides, id).and_then(|l| l.parent);
    }
    let mut ctm = Affine2D::IDENTITY;
    for &id in chain[..len].iter().rev() {
        let Some(layer) = layer_ref(tree, overrides, id) else {
            return Affine2D::Complex;
        };
        ctm = match &layer.kind {
            LayerKind::Offset { x, y } => ctm.translate(*x, *y),
            LayerKind::Transform {
                translate_x,
                translate_y,
                rotate_rad,
                scale_x,
                scale_y,
            } => ctm.concat(Affine2D::from_transform(
                *translate_x,
                *translate_y,
                *rotate_rad,
                *scale_x,
                *scale_y,
            )),
            LayerKind::TransformMatrix { matrix, .. } => ctm.concat(Affine2D::from_m44(matrix)),
            _ => ctm,
        };
    }
    ctm
}

/// Propagates a layer's world-space damage upward through any ancestor `Blur`, `DropShadow`,
/// `ColorFilter`, or clip layers so filter halos and clipped bounds are respected.
pub(crate) fn propagate_through_ancestors(
    tree: &LayerTree,
    overrides: &FxHashMap<LayerId, Layer>,
    bounds_cache: &LayerBoundsCache,
    start: LayerId,
    mut damage: PaintBounds,
) -> PaintBounds {
    if matches!(damage, PaintBounds::Empty | PaintBounds::Unbounded) {
        return damage;
    }
    let mut cur = layer_ref(tree, overrides, start).and_then(|l| l.parent);
    let mut hops = 0usize;
    while let Some(ancestor_id) = cur {
        if hops >= tree.layers.len() {
            return PaintBounds::Unbounded;
        }
        hops += 1;
        let Some(ancestor) = layer_ref(tree, overrides, ancestor_id) else {
            break;
        };
        match &ancestor.kind {
            LayerKind::Opacity { alpha: 0, .. } => return PaintBounds::Empty,
            LayerKind::Blur { sigma, .. } => {
                if sigma.is_finite() && *sigma > 0.0 {
                    let ctm = ancestor_incoming_ctm(tree, overrides, ancestor_id);
                    damage = expand_world_bounds_by_blur(damage, *sigma, ctm)
                        .intersect(bounds_cache.layer_bounds(ancestor_id));
                }
            }
            LayerKind::DropShadow { shadows, .. } => {
                if !shadows.is_empty() {
                    let ctm = ancestor_incoming_ctm(tree, overrides, ancestor_id);
                    damage = expand_world_bounds_by_drop_shadows(damage, shadows, ctm)
                        .intersect(bounds_cache.layer_bounds(ancestor_id));
                }
            }
            LayerKind::ColorFilter { matrix, .. } => {
                if matrix[3][4].abs() > 1e-6 {
                    return PaintBounds::Unbounded;
                }
            }
            LayerKind::Clip { .. }
            | LayerKind::CornerClip { .. }
            | LayerKind::ClipPath { .. }
            | LayerKind::Mask { .. }
            | LayerKind::BackdropBlur { .. }
            | LayerKind::BackdropMaterial { .. } => {
                damage = damage.intersect(bounds_cache.layer_bounds(ancestor_id));
            }
            _ => {}
        }
        cur = ancestor.parent;
    }
    damage
}

fn bounds_intersect(a: PaintBounds, b: PaintBounds) -> bool {
    !matches!(a.intersect(b), PaintBounds::Empty)
}

/// Propagates damage across all backdrop-reading layers in `new_bounds` until a fixed point,
/// ensuring any backdrop whose `input_sample_bounds` intersects damage is fully rebuilt along
/// with its underlying input region (and any ancestor filters above that backdrop).
pub(crate) fn propagate_backdrops_fixed_point_scratch(
    new_tree: &LayerTree,
    new_overrides: &FxHashMap<LayerId, Layer>,
    new_bounds: &LayerBoundsCache,
    mut damage: PaintBounds,
    visited: &mut Vec<bool>,
) -> (LogicalDamage, FullRedrawReason) {
    if matches!(damage, PaintBounds::Empty) {
        return (LogicalDamage::Empty, FullRedrawReason::None);
    }
    if matches!(damage, PaintBounds::Unbounded) {
        return (LogicalDamage::Full, FullRedrawReason::UnboundedDamage);
    }
    if new_bounds.has_unbounded_backdrop {
        return (LogicalDamage::Full, FullRedrawReason::UnboundedDamage);
    }

    if !new_bounds.backdrops.is_empty() {
        visited.clear();
        visited.resize(new_bounds.backdrops.len(), false);
        loop {
            let mut grew = false;
            for (idx, bd) in new_bounds.backdrops.iter().enumerate() {
                if visited[idx] {
                    continue;
                }
                let bd_out_prop = propagate_through_ancestors(
                    new_tree,
                    new_overrides,
                    new_bounds,
                    bd.layer,
                    bd.output_bounds,
                );
                if matches!(bd_out_prop, PaintBounds::Empty) {
                    visited[idx] = true;
                    continue;
                }
                if bounds_intersect(damage, bd.input_sample_bounds)
                    || bounds_intersect(damage, bd_out_prop)
                {
                    visited[idx] = true;
                    let bd_total = bd_out_prop.union(bd.input_sample_bounds);
                    let merged = damage.union(bd_total);
                    if merged != damage {
                        damage = merged;
                        grew = true;
                    }
                    if matches!(damage, PaintBounds::Unbounded) {
                        return (LogicalDamage::Full, FullRedrawReason::UnboundedDamage);
                    }
                }
            }
            if !grew {
                break;
            }
        }
    }

    match damage {
        PaintBounds::Empty => (LogicalDamage::Empty, FullRedrawReason::None),
        PaintBounds::Finite(r) => (LogicalDamage::Rect(r), FullRedrawReason::None),
        PaintBounds::Unbounded => (LogicalDamage::Full, FullRedrawReason::UnboundedDamage),
    }
}

fn propagate_backdrops_fixed_point(
    new_tree: &LayerTree,
    new_overrides: &FxHashMap<LayerId, Layer>,
    new_bounds: &LayerBoundsCache,
    damage: PaintBounds,
) -> (LogicalDamage, FullRedrawReason) {
    let mut visited = Vec::new();
    propagate_backdrops_fixed_point_scratch(
        new_tree,
        new_overrides,
        new_bounds,
        damage,
        &mut visited,
    )
}

/// Computes conservative logical-space damage for all animated shaders in `bounds`.
pub(crate) fn compute_animated_shader_damage(
    tree: &LayerTree,
    overrides: &FxHashMap<LayerId, Layer>,
    bounds: &LayerBoundsCache,
) -> (LogicalDamage, FullRedrawReason) {
    if bounds.animated_shaders.is_empty() {
        return (LogicalDamage::Empty, FullRedrawReason::None);
    }
    let mut damage = PaintBounds::Empty;
    for region in &bounds.animated_shaders {
        let propagated =
            propagate_through_ancestors(tree, overrides, bounds, region.layer, region.bounds);
        if matches!(propagated, PaintBounds::Unbounded) {
            return (LogicalDamage::Full, FullRedrawReason::DynamicContent);
        }
        damage = damage.union(propagated);
    }
    propagate_backdrops_fixed_point(tree, overrides, bounds, damage)
}

/// Computes conservative logical-space damage for all consumers of `sources`.
pub(crate) fn compute_texture_damage_bounds(
    tree: &LayerTree,
    overrides: &FxHashMap<LayerId, Layer>,
    bounds: &LayerBoundsCache,
    sources: &FxHashSet<Arc<str>>,
) -> PaintBounds {
    let mut damage = PaintBounds::Empty;
    for source in sources {
        let Some(regions) = bounds.texture_consumers.get(source) else {
            continue;
        };
        for region in regions {
            let propagated =
                propagate_through_ancestors(tree, overrides, bounds, region.layer, region.bounds);
            if matches!(propagated, PaintBounds::Unbounded) {
                return PaintBounds::Unbounded;
            }
            damage = damage.union(propagated);
        }
    }
    damage
}

/// Merges two logical damage regions plus an extra bounds rect and runs fixed-point backdrop propagation.
#[expect(
    clippy::too_many_arguments,
    reason = "merges scene, animated-shader, and texture damage with explicit fallback reasons"
)]
pub(crate) fn merge_and_propagate_logical_damage(
    tree: &LayerTree,
    overrides: &FxHashMap<LayerId, Layer>,
    bounds: &LayerBoundsCache,
    a: LogicalDamage,
    a_reason: FullRedrawReason,
    b: LogicalDamage,
    b_reason: FullRedrawReason,
    extra: PaintBounds,
    extra_reason: FullRedrawReason,
) -> (LogicalDamage, FullRedrawReason) {
    if matches!(a, LogicalDamage::Full) {
        return (LogicalDamage::Full, a_reason);
    }
    if matches!(b, LogicalDamage::Full) {
        return (LogicalDamage::Full, b_reason);
    }
    if matches!(extra, PaintBounds::Unbounded) {
        return (LogicalDamage::Full, extra_reason);
    }
    let mut merged = extra;
    if let LogicalDamage::Rect(r) = a {
        merged = merged.union(PaintBounds::Finite(r));
    }
    if let LogicalDamage::Rect(r) = b {
        merged = merged.union(PaintBounds::Finite(r));
    }
    propagate_backdrops_fixed_point(tree, overrides, bounds, merged)
}

/// Computes conservative logical-space damage for a [`SceneDelta`] transition from `old` to `new`.
///
/// Always processes ALL three steps:
/// 1. Seed damage from EVERY layer in `delta.removed_or_changed` (old bounds) and
///    `delta.inserted_or_changed` (new bounds), PLUS all layers referencing updated `PictureId`s
///    when `delta.changes` is `SceneChanges::Pictures`, PLUS any previously active compositor
///    overrides that are being cleared.
/// 2. Propagate each seed layer's damage upward through ancestor `Blur` / `DropShadow` / clips.
/// 3. Fixed-point expand through all `BackdropBlur` / `BackdropMaterial` / backdrop `ShaderEffect`
///    regions whose `input_sample_bounds` intersect the accumulated damage.
#[expect(
    clippy::too_many_arguments,
    reason = "damage computation requires old and new scene trees, bounds caches, overrides, and delta"
)]
pub(crate) fn compute_scene_damage(
    old_tree: &LayerTree,
    old_bounds: &LayerBoundsCache,
    old_overrides: &FxHashMap<LayerId, Layer>,
    old_uniform_overrides: &FxHashMap<LayerId, Vec<(u8, f32)>>,
    new_tree: &LayerTree,
    new_bounds: &LayerBoundsCache,
    new_overrides: &FxHashMap<LayerId, Layer>,
    delta: &SceneDelta,
) -> (LogicalDamage, FullRedrawReason) {
    if delta.base_epoch != old_tree.epoch {
        return (LogicalDamage::Full, FullRedrawReason::EpochMismatch);
    }
    if old_tree.shader_programs != new_tree.shader_programs {
        return (LogicalDamage::Full, FullRedrawReason::DynamicContent);
    }

    let mut damage = PaintBounds::Empty;

    // Step 1 + 2: Always union old removed_or_changed and new inserted_or_changed
    // (critical: SceneChanges::Pictures can coexist with Offset/Opacity layer updates!).
    for &id in delta.removed_or_changed.iter() {
        let b = propagate_through_ancestors(
            old_tree,
            old_overrides,
            old_bounds,
            id,
            old_bounds.layer_bounds(id),
        );
        damage = damage.union(b);
    }
    for &id in delta.inserted_or_changed.iter() {
        let b = propagate_through_ancestors(
            new_tree,
            new_overrides,
            new_bounds,
            id,
            new_bounds.layer_bounds(id),
        );
        damage = damage.union(b);
    }

    // Supplement with all layers referencing any updated PictureId.
    if let SceneChanges::Pictures(updates) = &delta.changes
        && !updates.is_empty()
    {
        let updated_set = (updates.len() > 8).then(|| {
            updates
                .iter()
                .map(|u| u.id)
                .collect::<FxHashSet<PictureId>>()
        });
        let is_updated = |picture: PictureId| match &updated_set {
            Some(set) => set.contains(&picture),
            None => updates.iter().any(|u| u.id == picture),
        };
        for (idx, layer) in old_tree.layers.iter().enumerate() {
            if let LayerKind::Picture { picture } = layer.kind
                && is_updated(picture)
                && let Ok(raw) = u32::try_from(idx)
            {
                let id = LayerId(raw);
                let b = propagate_through_ancestors(
                    old_tree,
                    old_overrides,
                    old_bounds,
                    id,
                    old_bounds.layer_bounds(id),
                );
                damage = damage.union(b);
            }
        }
        for (idx, layer) in new_tree.layers.iter().enumerate() {
            if let LayerKind::Picture { picture } = layer.kind
                && is_updated(picture)
                && let Ok(raw) = u32::try_from(idx)
            {
                let id = LayerId(raw);
                let b = propagate_through_ancestors(
                    new_tree,
                    new_overrides,
                    new_bounds,
                    id,
                    new_bounds.layer_bounds(id),
                );
                damage = damage.union(b);
            }
        }
    }

    // Supplement with any compositor overrides / shader uniform overrides that were active on the
    // previous frame so clearing them leaves zero ghosting (T10).
    for &id in old_overrides.keys().chain(old_uniform_overrides.keys()) {
        let b_old = propagate_through_ancestors(
            old_tree,
            old_overrides,
            old_bounds,
            id,
            old_bounds.layer_bounds(id),
        );
        damage = damage.union(b_old);
        if (id.0 as usize) < new_tree.layers.len() {
            let b_new = propagate_through_ancestors(
                new_tree,
                new_overrides,
                new_bounds,
                id,
                new_bounds.layer_bounds(id),
            );
            damage = damage.union(b_new);
        }
    }

    // Step 3: Fixed-point backdrop propagation.
    propagate_backdrops_fixed_point(new_tree, new_overrides, new_bounds, damage)
}

/// Computes conservative logical-space damage when compositor track overrides change on the same tree.
#[cfg(test)]
pub(crate) fn compute_compositor_override_damage(
    tree: &LayerTree,
    old_bounds: &LayerBoundsCache,
    old_overrides: &FxHashMap<LayerId, Layer>,
    old_uniforms: &FxHashMap<LayerId, Vec<(u8, f32)>>,
    new_bounds: &LayerBoundsCache,
    new_overrides: &FxHashMap<LayerId, Layer>,
    new_uniforms: &FxHashMap<LayerId, Vec<(u8, f32)>>,
) -> (LogicalDamage, FullRedrawReason) {
    let mut damage = PaintBounds::Empty;

    for (&id, old_layer) in old_overrides {
        if new_overrides.get(&id) != Some(old_layer) {
            damage = damage.union(propagate_through_ancestors(
                tree,
                old_overrides,
                old_bounds,
                id,
                old_bounds.layer_bounds(id),
            ));
            damage = damage.union(propagate_through_ancestors(
                tree,
                new_overrides,
                new_bounds,
                id,
                new_bounds.layer_bounds(id),
            ));
        }
    }
    for &id in new_overrides.keys() {
        if !old_overrides.contains_key(&id) {
            damage = damage.union(propagate_through_ancestors(
                tree,
                old_overrides,
                old_bounds,
                id,
                old_bounds.layer_bounds(id),
            ));
            damage = damage.union(propagate_through_ancestors(
                tree,
                new_overrides,
                new_bounds,
                id,
                new_bounds.layer_bounds(id),
            ));
        }
    }
    for (&id, old_u) in old_uniforms {
        if new_uniforms.get(&id) != Some(old_u) {
            damage = damage.union(propagate_through_ancestors(
                tree,
                old_overrides,
                old_bounds,
                id,
                old_bounds.layer_bounds(id),
            ));
            damage = damage.union(propagate_through_ancestors(
                tree,
                new_overrides,
                new_bounds,
                id,
                new_bounds.layer_bounds(id),
            ));
        }
    }
    for &id in new_uniforms.keys() {
        if !old_uniforms.contains_key(&id) {
            damage = damage.union(propagate_through_ancestors(
                tree,
                new_overrides,
                new_bounds,
                id,
                new_bounds.layer_bounds(id),
            ));
        }
    }

    propagate_backdrops_fixed_point(tree, new_overrides, new_bounds, damage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine::scene::{CornerShape, RetainedRect, StrokeLineStyle};

    fn make_layer(kind: LayerKind, parent: Option<LayerId>, first_child: Option<LayerId>) -> Layer {
        Layer {
            kind,
            parent,
            first_child,
            next: None,
        }
    }

    #[test]
    fn compositor_override_damage_dirties_paint_clip_and_corner_clip_radius_changes() {
        let mut tree = LayerTree::empty();
        // Layer 0: Clip wrapping Layer 1: Paint(RetainedRect)
        // Layer 2: CornerClip wrapping Layer 3: Paint(RetainedRect)
        let paint_slot = RetainedRect {
            bounds: [10.0, 20.0, 100.0, 50.0],
            radius: 4.0,
            corners: None,
            color: [255, 0, 0, 255],
            stroke_width: 0.0,
            stroke_color: [0; 4],
            stroke_style: StrokeLineStyle::Solid,
        };
        let squircle_slot = RetainedRect {
            bounds: [150.0, 20.0, 80.0, 40.0],
            radius: 6.0,
            corners: Some(CornerShape {
                radii: [6.0; 4],
                curve: 5.0,
            }),
            color: [0, 0, 255, 255],
            stroke_width: 0.0,
            stroke_color: [0; 4],
            stroke_style: StrokeLineStyle::Solid,
        };
        tree.layers = vec![
            Layer {
                kind: LayerKind::Clip {
                    x: 10.0,
                    y: 20.0,
                    w: 100.0,
                    h: 50.0,
                    corner_radius: 4.0,
                },
                parent: None,
                first_child: Some(LayerId(1)),
                next: Some(LayerId(2)),
            },
            make_layer(LayerKind::Paint(paint_slot), Some(LayerId(0)), None),
            make_layer(
                LayerKind::CornerClip {
                    bounds: [150.0, 20.0, 80.0, 40.0],
                    corners: CornerShape {
                        radii: [6.0; 4],
                        curve: 5.0,
                    },
                },
                None,
                Some(LayerId(3)),
            ),
            make_layer(LayerKind::Paint(squircle_slot), Some(LayerId(2)), None),
        ];

        let pic_index = FxHashMap::default();
        let empty = FxHashMap::default();
        let empty_u = FxHashMap::default();
        let base_bounds = compute_layer_bounds(&tree, &pic_index, &empty);

        // 1. Paint radius override dirties paint bounds.
        let mut paint_ov = FxHashMap::default();
        let mut updated_paint = tree.layers[1].clone();
        if let LayerKind::Paint(ref mut slot) = updated_paint.kind {
            slot.radius = 20.0;
        }
        paint_ov.insert(LayerId(1), updated_paint);
        let paint_bounds = compute_layer_bounds(&tree, &pic_index, &paint_ov);
        let (dmg, _) = compute_compositor_override_damage(
            &tree,
            &base_bounds,
            &empty,
            &empty_u,
            &paint_bounds,
            &paint_ov,
            &empty_u,
        );
        assert!(
            matches!(dmg, LogicalDamage::Rect([x, y, w, h]) if x <= 10.0 && y <= 20.0 && x + w >= 110.0 && y + h >= 70.0)
        );

        // 2. Clip corner_radius override dirties clipped child bounds.
        let mut clip_ov = FxHashMap::default();
        let mut updated_clip = tree.layers[0].clone();
        if let LayerKind::Clip {
            ref mut corner_radius,
            ..
        } = updated_clip.kind
        {
            *corner_radius = 16.0;
        }
        clip_ov.insert(LayerId(0), updated_clip);
        let clip_bounds = compute_layer_bounds(&tree, &pic_index, &clip_ov);
        let (dmg, _) = compute_compositor_override_damage(
            &tree,
            &base_bounds,
            &empty,
            &empty_u,
            &clip_bounds,
            &clip_ov,
            &empty_u,
        );
        assert!(
            matches!(dmg, LogicalDamage::Rect([x, y, w, h]) if x <= 10.0 && y <= 20.0 && x + w >= 110.0 && y + h >= 70.0)
        );

        // 3. CornerClip radii override dirties squircle bounds.
        let mut cc_ov = FxHashMap::default();
        let mut updated_cc = tree.layers[2].clone();
        if let LayerKind::CornerClip {
            ref mut corners, ..
        } = updated_cc.kind
        {
            corners.radii = [18.0; 4];
        }
        cc_ov.insert(LayerId(2), updated_cc);
        let cc_bounds = compute_layer_bounds(&tree, &pic_index, &cc_ov);
        let (dmg, _) = compute_compositor_override_damage(
            &tree,
            &base_bounds,
            &empty,
            &empty_u,
            &cc_bounds,
            &cc_ov,
            &empty_u,
        );
        assert!(
            matches!(dmg, LogicalDamage::Rect([x, y, w, h]) if x <= 150.0 && y <= 20.0 && x + w >= 230.0 && y + h >= 60.0)
        );
    }
}

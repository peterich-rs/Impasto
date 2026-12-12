//! Full [`LayerTree`] and [`Command`] playback onto a [`skia_safe::Canvas`].

use std::collections::HashMap;
use std::sync::Arc;

use engine::scene::{
    BackdropMaterial, BlendMode, BoxShadow, ColorMatrix, Command, ContentMode, CornerShape,
    EdgeBorders, Gradient, Layer, LayerId, LayerKind, LayerTree, PaintSlot, ShaderProgramId,
    Shadow, ShapedParagraph, SpanPaint,
};
use impasto::Rotation;
use rustc_hash::{FxHashMap, FxHashSet};
use skia_safe::canvas::SaveLayerRec;
use skia_safe::gradient::{Colors, Gradient as SkGradient, Interpolation, shaders};
use skia_safe::runtime_effect::RuntimeShaderBuilder;
use skia_safe::{
    BlendMode as SkBlendMode, Canvas, ClipOp, Color, Color4f, ColorSpace, FilterMode, Font,
    FontHinting, Matrix, MipmapMode, Paint, PaintStyle, PathBuilder, Point, Rect, SamplingOptions,
    TileMode, color_filters, font, image_filters, shaders as sk_shaders,
};

use crate::color::{build_gradient_shader, premul_linear_to_color4f, srgb_u8_to_color};
use crate::fonts::FontLibrary;
use crate::geometry::{RectShape, clamped_radius, rect_from_array};
use crate::runtime_effect::{EffectFailure, RuntimeEffectCache};
use crate::{GpuImage, PixelSize, RenderStats};

const LAYER_FLAG_MASK: u32 = 0;

struct Playback<'a> {
    canvas: &'a Canvas,
    tree: &'a LayerTree,
    fonts: &'a FontLibrary,
    textures: &'a FxHashMap<Arc<str>, GpuImage>,
    effects: &'a mut RuntimeEffectCache,
    overrides: &'a HashMap<LayerId, Layer>,
    shader_uniform_overrides: &'a HashMap<LayerId, Vec<(u8, f32)>>,
    subset: Option<&'a FxHashSet<LayerId>>,
    point_scale: f32,
    pixels: PixelSize,
    elapsed_secs: f32,
    stats: RenderStats,
    effect_failures: Vec<EffectFailure>,
}

enum PushEntry {
    Restored(usize),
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
#[expect(
    clippy::too_many_arguments,
    reason = "internal playback entry carries pre-resolved font, texture, effect cache, and timing state"
)]
pub(crate) fn render_tree(
    canvas: &Canvas,
    tree: &LayerTree,
    fonts: &FontLibrary,
    textures: &FxHashMap<Arc<str>, GpuImage>,
    effects: &mut RuntimeEffectCache,
    overrides: &HashMap<LayerId, Layer>,
    shader_uniform_overrides: &HashMap<LayerId, Vec<(u8, f32)>>,
    point_scale: f32,
    pixels: PixelSize,
    elapsed_secs: f32,
) -> PlaybackOutput {
    render_tree_slice(
        canvas,
        tree,
        fonts,
        textures,
        effects,
        overrides,
        shader_uniform_overrides,
        None,
        point_scale,
        pixels,
        elapsed_secs,
    )
}

/// Renders an optional `subset` of `tree` into `canvas` at logical pixel dimensions `pixels`.
#[expect(
    clippy::too_many_arguments,
    reason = "internal playback entry carries pre-resolved font, texture, effect cache, and timing state"
)]
pub(crate) fn render_tree_slice(
    canvas: &Canvas,
    tree: &LayerTree,
    fonts: &FontLibrary,
    textures: &FxHashMap<Arc<str>, GpuImage>,
    effects: &mut RuntimeEffectCache,
    overrides: &HashMap<LayerId, Layer>,
    shader_uniform_overrides: &HashMap<LayerId, Vec<(u8, f32)>>,
    subset: Option<&FxHashSet<LayerId>>,
    point_scale: f32,
    pixels: PixelSize,
    elapsed_secs: f32,
) -> PlaybackOutput {
    let root_save = canvas.save();
    canvas.scale((point_scale, point_scale));

    let mut ctx = Playback {
        canvas,
        tree,
        fonts,
        textures,
        effects,
        overrides,
        shader_uniform_overrides,
        subset,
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

    canvas.restore_to_count(root_save);
    PlaybackOutput {
        stats: ctx.stats,
        effect_failures: ctx.effect_failures,
    }
}

impl<'a> Playback<'a> {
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
        let Some(layer) = self.layer(id) else {
            return;
        };
        let _ = LAYER_FLAG_MASK;

        match &layer.kind {
            LayerKind::Paint(slot) => {
                self.draw_paint_slot(slot);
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
                    shape.draw(self.canvas, &paint);
                    self.stats.draws = self.stats.draws.saturating_add(1);
                }
                self.render_children(layer);
            }
            LayerKind::Offset { x, y } => {
                let saved = self.canvas.save();
                self.canvas.translate((*x, *y));
                self.render_children(layer);
                self.canvas.restore_to_count(saved);
            }
            LayerKind::Transform {
                translate_x,
                translate_y,
                rotate_rad,
                scale_x,
                scale_y,
            } => {
                let saved = self.canvas.save();
                self.canvas.translate((*translate_x, *translate_y));
                if *rotate_rad != 0.0 {
                    self.canvas.rotate(rotate_rad.to_degrees(), None);
                }
                if *scale_x != 1.0 || *scale_y != 1.0 {
                    self.canvas.scale((*scale_x, *scale_y));
                }
                self.render_children(layer);
                self.canvas.restore_to_count(saved);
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
                let saved = self.canvas.save();
                let shape = RectShape::from_corner_shape(rect, *corner_radius, None);
                shape.clip(self.canvas, ClipOp::Intersect, true);
                self.render_children(layer);
                self.canvas.restore_to_count(saved);
            }
            LayerKind::CornerClip { bounds, corners } => {
                let Some(rect) = rect_from_array(*bounds) else {
                    self.stats.occluded_siblings = self.stats.occluded_siblings.saturating_add(1);
                    return;
                };
                let saved = self.canvas.save();
                let shape = RectShape::from_corner_shape(rect, 0.0, Some(*corners));
                shape.clip(self.canvas, ClipOp::Intersect, true);
                self.render_children(layer);
                self.canvas.restore_to_count(saved);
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
                let saved = self.canvas.save_layer_alpha(bounds, u32::from(*alpha));
                self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
                self.stats.passes = self.stats.passes.saturating_add(1);
                self.render_children(layer);
                self.canvas.restore_to_count(saved);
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
                let saved = self.canvas.save_layer(&rec);
                self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
                self.stats.passes = self.stats.passes.saturating_add(1);
                self.render_children(layer);
                self.canvas.restore_to_count(saved);
            }
            LayerKind::ColorFilter { matrix } => {
                let mut paint = Paint::default();
                let cf = linear_color_matrix_filter(matrix);
                paint.set_color_filter(cf);
                let rec = SaveLayerRec::default().paint(&paint);
                let saved = self.canvas.save_layer(&rec);
                self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
                self.stats.passes = self.stats.passes.saturating_add(1);
                self.render_children(layer);
                self.canvas.restore_to_count(saved);
            }
            LayerKind::BackdropBlur { x, y, w, h, sigma } => {
                let Some(rect) = rect_from_array([*x, *y, *w, *h]) else {
                    return;
                };
                let saved = self.canvas.save();
                self.canvas.clip_rect(rect, ClipOp::Intersect, true);
                if sigma.is_finite() && *sigma > 0.0 {
                    apply_backdrop_blur(self.canvas, rect, None, *sigma);
                    self.stats.backdrop_passes = self.stats.backdrop_passes.saturating_add(1);
                    self.stats.passes = self.stats.passes.saturating_add(1);
                }
                self.render_children(layer);
                self.canvas.restore_to_count(saved);
            }
            LayerKind::BackdropMaterial {
                bounds,
                corners,
                material,
            } => {
                let Some(rect) = rect_from_array(*bounds) else {
                    return;
                };
                let saved = self.canvas.save();
                let shape = RectShape::from_corner_shape(rect, 0.0, *corners);
                shape.clip(self.canvas, ClipOp::Intersect, true);
                if material.is_valid() {
                    apply_backdrop_material(self.canvas, rect, material);
                    self.stats.backdrop_passes = self.stats.backdrop_passes.saturating_add(1);
                    self.stats.passes = self.stats.passes.saturating_add(1);
                }
                self.render_children(layer);
                self.canvas.restore_to_count(saved);
            }
            LayerKind::Blend { x, y, w, h, mode } => {
                if *mode == BlendMode::SrcOver {
                    self.render_children(layer);
                    return;
                }
                let mut paint = Paint::default();
                paint.set_blend_mode(match mode {
                    BlendMode::SrcOver => SkBlendMode::SrcOver,
                    BlendMode::Multiply => SkBlendMode::Multiply,
                    BlendMode::Screen => SkBlendMode::Screen,
                });
                let bounds = rect_from_array([*x, *y, *w, *h]);
                let rec = match bounds.as_ref() {
                    Some(bounds) => SaveLayerRec::default().bounds(bounds).paint(&paint),
                    None => SaveLayerRec::default().paint(&paint),
                };
                let saved = self.canvas.save_layer(&rec);
                self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
                self.stats.passes = self.stats.passes.saturating_add(1);
                self.render_children(layer);
                self.canvas.restore_to_count(saved);
            }
            LayerKind::Picture { picture } => {
                if let Some(pic) = self.tree.picture(*picture) {
                    let saved = self.canvas.save();
                    self.canvas.translate(pic.origin);
                    let layer_uniforms = self.shader_uniform_overrides.get(&id).map(Vec::as_slice);
                    self.replay_commands(pic.commands(), layer_uniforms);
                    self.canvas.restore_to_count(saved);
                }
                self.render_children(layer);
            }
            LayerKind::PlatformView { node, bounds } => {
                let key = format!(
                    "{}platform-view-{node}",
                    engine::scene::image::EXTERNAL_TEXTURE_PREFIX
                );
                if let Some(img) = self.textures.get(key.as_str())
                    && let Some(dst) = rect_from_array(*bounds)
                {
                    let paint = Paint::default();
                    let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::None);
                    self.canvas.draw_image_rect_with_sampling_options(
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

    fn draw_paint_slot(&mut self, slot: &PaintSlot) {
        self.draw_rect_full(
            slot.bounds,
            slot.radius,
            slot.corners,
            slot.color,
            slot.stroke_width,
            slot.stroke_color,
            None,
            None,
            &[],
        );
    }

    fn replay_commands(&mut self, commands: &[Command], layer_uniforms: Option<&[(u8, f32)]>) {
        let mut stack: Vec<PushEntry> = Vec::new();
        let mut skip_depth = 0usize;

        for command in commands {
            if skip_depth > 0 {
                self.skip_command(&mut stack, &mut skip_depth, command);
                continue;
            }
            self.replay_command(&mut stack, &mut skip_depth, command, layer_uniforms);
        }

        while let Some(entry) = stack.pop() {
            if let PushEntry::Restored(saved) = entry {
                self.canvas.restore_to_count(saved);
            }
        }
    }

    /// Drop shadow using the same Gaussian image filter as layer blurs.
    /// `MaskFilter` uses a different kernel than that sigma.
    fn draw_gaussian_shape(&mut self, shape: &RectShape, color: [u8; 4], sigma: f32) {
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(srgb_u8_to_color(color));
        if !(sigma.is_finite() && sigma > 0.0) {
            shape.draw(self.canvas, &paint);
            return;
        }
        let margin = sigma * 3.0;
        let bounds = shape.bounds();
        let layer_bounds = Rect::from_ltrb(
            bounds.left - margin,
            bounds.top - margin,
            bounds.right + margin,
            bounds.bottom + margin,
        );
        let mut layer_paint = Paint::default();
        if let Some(filter) = image_filters::blur((sigma, sigma), TileMode::Decal, None, None) {
            layer_paint.set_image_filter(filter);
        }
        let rec = SaveLayerRec::default()
            .bounds(&layer_bounds)
            .paint(&layer_paint);
        let saved = self.canvas.save_layer(&rec);
        self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
        shape.draw(self.canvas, &paint);
        self.canvas.restore_to_count(saved);
    }

    fn skip_command(&self, stack: &mut Vec<PushEntry>, skip_depth: &mut usize, command: &Command) {
        match command {
            Command::PushClip { .. }
            | Command::PushCornerClip { .. }
            | Command::PushOpacity { .. }
            | Command::PushTransform { .. }
            | Command::PushBlur { .. }
            | Command::PushColorFilter { .. }
            | Command::PushBackdropBlur { .. }
            | Command::PushBackdropMaterial { .. }
            | Command::PushBlend { .. } => {
                *skip_depth += 1;
                stack.push(PushEntry::Skipped);
            }
            Command::Pop => {
                if let Some(entry) = stack.pop() {
                    if matches!(entry, PushEntry::Skipped) {
                        *skip_depth -= 1;
                    } else if let PushEntry::Restored(saved) = entry {
                        *skip_depth = 0;
                        self.canvas.restore_to_count(saved);
                    }
                }
            }
            _ => {}
        }
    }

    fn push_offscreen_layer(
        &mut self,
        stack: &mut Vec<PushEntry>,
        bounds: Option<Rect>,
        paint: &Paint,
    ) {
        let rec = match bounds.as_ref() {
            Some(bounds) => SaveLayerRec::default().bounds(bounds).paint(paint),
            None => SaveLayerRec::default().paint(paint),
        };
        let saved = self.canvas.save_layer(&rec);
        self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
        self.stats.passes = self.stats.passes.saturating_add(1);
        stack.push(PushEntry::Restored(saved));
    }

    fn replay_command(
        &mut self,
        stack: &mut Vec<PushEntry>,
        skip_depth: &mut usize,
        command: &Command,
        layer_uniforms: Option<&[(u8, f32)]>,
    ) {
        match command {
            Command::Fill { color } => {
                if color[3] > 0
                    && let Some(rect) = rect_from_array([
                        0.0,
                        0.0,
                        self.pixels.width as f32 / self.point_scale,
                        self.pixels.height as f32 / self.point_scale,
                    ])
                {
                    let mut paint = Paint::default();
                    paint.set_color(srgb_u8_to_color(*color));
                    self.canvas.draw_rect(rect, &paint);
                    self.stats.draws = self.stats.draws.saturating_add(1);
                }
            }
            Command::Rect {
                x,
                y,
                w,
                h,
                corner_radius,
                color,
                stroke_width,
                stroke_color,
                gradient,
                shadow,
                box_shadows,
            } => {
                self.draw_rect_full(
                    [*x, *y, *w, *h],
                    *corner_radius,
                    None,
                    *color,
                    *stroke_width,
                    *stroke_color,
                    gradient.as_ref(),
                    shadow.as_ref(),
                    box_shadows,
                );
            }
            Command::ShapedRect {
                bounds,
                corners,
                paint,
            } => {
                self.draw_rect_full(
                    *bounds,
                    0.0,
                    Some(*corners),
                    paint.color,
                    paint.stroke_width,
                    paint.stroke_color,
                    paint.gradient.as_ref(),
                    paint.shadow.as_ref(),
                    &paint.box_shadows,
                );
            }
            Command::BorderRect {
                bounds,
                radius,
                corners,
                borders,
            } => {
                self.draw_border_rect(*bounds, *radius, *corners, *borders);
            }
            Command::Text {
                x,
                y,
                shaped,
                color,
                span_paints,
            } => {
                if let Some(shaped) = shaped.as_deref() {
                    draw_shaped_paragraph(
                        self.canvas,
                        *x,
                        *y,
                        shaped,
                        self.fonts,
                        *color,
                        span_paints,
                        &mut self.stats,
                        self.point_scale,
                    );
                }
            }
            Command::Image {
                x,
                y,
                w,
                h,
                source,
                mode,
                natural_size,
                tint,
                required: _,
            } => {
                self.draw_image([*x, *y, *w, *h], source, *mode, *natural_size, *tint);
            }
            Command::PushClip {
                x,
                y,
                w,
                h,
                corner_radius,
            } => {
                if let Some(rect) = rect_from_array([*x, *y, *w, *h]) {
                    let saved = self.canvas.save();
                    let shape = RectShape::from_corner_shape(rect, *corner_radius, None);
                    shape.clip(self.canvas, ClipOp::Intersect, true);
                    stack.push(PushEntry::Restored(saved));
                } else {
                    *skip_depth = 1;
                    stack.push(PushEntry::Skipped);
                }
            }
            Command::PushCornerClip { bounds, corners } => {
                if let Some(rect) = rect_from_array(*bounds) {
                    let saved = self.canvas.save();
                    let shape = RectShape::from_corner_shape(rect, 0.0, Some(*corners));
                    shape.clip(self.canvas, ClipOp::Intersect, true);
                    stack.push(PushEntry::Restored(saved));
                } else {
                    *skip_depth = 1;
                    stack.push(PushEntry::Skipped);
                }
            }
            Command::PushOpacity { x, y, w, h, alpha } => {
                if *alpha == 0 {
                    *skip_depth = 1;
                    stack.push(PushEntry::Skipped);
                } else if *alpha == 255 {
                    let saved = self.canvas.save();
                    stack.push(PushEntry::Restored(saved));
                } else {
                    let bounds = rect_from_array([*x, *y, *w, *h]);
                    let saved = self.canvas.save_layer_alpha(bounds, u32::from(*alpha));
                    self.stats.offscreen_passes = self.stats.offscreen_passes.saturating_add(1);
                    self.stats.passes = self.stats.passes.saturating_add(1);
                    stack.push(PushEntry::Restored(saved));
                }
            }
            Command::PushTransform {
                translate_x,
                translate_y,
                rotate_rad,
                scale_x,
                scale_y,
            } => {
                let saved = self.canvas.save();
                self.canvas.translate((*translate_x, *translate_y));
                if *rotate_rad != 0.0 {
                    self.canvas.rotate(rotate_rad.to_degrees(), None);
                }
                if *scale_x != 1.0 || *scale_y != 1.0 {
                    self.canvas.scale((*scale_x, *scale_y));
                }
                stack.push(PushEntry::Restored(saved));
            }
            Command::PushBlur { x, y, w, h, sigma } => {
                if !sigma.is_finite() || *sigma <= 0.0 {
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
                self.push_offscreen_layer(stack, bounds, &paint);
            }
            Command::PushColorFilter { matrix } => {
                let mut paint = Paint::default();
                paint.set_color_filter(linear_color_matrix_filter(matrix));
                self.push_offscreen_layer(stack, None, &paint);
            }
            Command::PushBackdropBlur { x, y, w, h, sigma } => {
                if let Some(rect) = rect_from_array([*x, *y, *w, *h]) {
                    let saved = self.canvas.save();
                    self.canvas.clip_rect(rect, ClipOp::Intersect, true);
                    if sigma.is_finite() && *sigma > 0.0 {
                        apply_backdrop_blur(self.canvas, rect, None, *sigma);
                        self.stats.backdrop_passes = self.stats.backdrop_passes.saturating_add(1);
                        self.stats.passes = self.stats.passes.saturating_add(1);
                    }
                    stack.push(PushEntry::Restored(saved));
                } else {
                    *skip_depth = 1;
                    stack.push(PushEntry::Skipped);
                }
            }
            Command::PushBackdropMaterial {
                bounds,
                corners,
                material,
            } => {
                if let Some(rect) = rect_from_array(*bounds) {
                    let saved = self.canvas.save();
                    let shape = RectShape::from_corner_shape(rect, 0.0, *corners);
                    shape.clip(self.canvas, ClipOp::Intersect, true);
                    if material.is_valid() {
                        apply_backdrop_material(self.canvas, rect, material);
                        self.stats.backdrop_passes = self.stats.backdrop_passes.saturating_add(1);
                        self.stats.passes = self.stats.passes.saturating_add(1);
                    }
                    stack.push(PushEntry::Restored(saved));
                } else {
                    *skip_depth = 1;
                    stack.push(PushEntry::Skipped);
                }
            }
            Command::PushBlend { x, y, w, h, mode } => {
                if *mode == BlendMode::SrcOver {
                    return;
                }
                let mut paint = Paint::default();
                paint.set_blend_mode(match mode {
                    BlendMode::SrcOver => SkBlendMode::SrcOver,
                    BlendMode::Multiply => SkBlendMode::Multiply,
                    BlendMode::Screen => SkBlendMode::Screen,
                });
                let bounds = rect_from_array([*x, *y, *w, *h]);
                self.push_offscreen_layer(stack, bounds, &paint);
            }
            Command::Pop => {
                if let Some(PushEntry::Restored(saved)) = stack.pop() {
                    self.canvas.restore_to_count(saved);
                }
            }
            Command::Canvas {
                x,
                y,
                width,
                height,
                list,
            } => {
                crate::canvas2d::draw_canvas(
                    self.canvas,
                    *x,
                    *y,
                    *width,
                    *height,
                    list.ops(),
                    list.isolation(),
                    self.fonts,
                    self.textures,
                    &mut self.stats,
                    self.point_scale,
                );
            }
            Command::ShaderEffect {
                bounds,
                shader,
                uniforms,
                textures,
            } => {
                self.draw_shader_effect(*bounds, *shader, uniforms, textures, layer_uniforms);
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared helper handles Command::Rect, Command::ShapedRect, and LayerKind::Paint"
    )]
    fn draw_rect_full(
        &mut self,
        bounds: [f32; 4],
        corner_radius: f32,
        corners: Option<CornerShape>,
        color: [u8; 4],
        stroke_width: f32,
        stroke_color: [u8; 4],
        gradient: Option<&Gradient>,
        shadow: Option<&Shadow>,
        box_shadows: &[BoxShadow],
    ) {
        let Some(rect) = rect_from_array(bounds) else {
            return;
        };
        let shape = RectShape::from_corner_shape(rect, corner_radius, corners);

        // 1. Box shadows
        for bs in box_shadows {
            if bs.color[3] == 0 {
                continue;
            }
            let sx = bounds[0] + bs.offset[0] - bs.spread;
            let sy = bounds[1] + bs.offset[1] - bs.spread;
            let sw = bounds[2] + 2.0 * bs.spread;
            let sh = bounds[3] + 2.0 * bs.spread;
            let Some(shadow_rect) = rect_from_array([sx, sy, sw, sh]) else {
                continue;
            };
            let shadow_corners = corners.map(|mut shape_c| {
                shape_c.radii = shape_c.radii.map(|r| (r + bs.spread).max(0.0));
                shape_c
            });
            let shadow_radius = if corners.is_none() {
                (clamped_radius(corner_radius, bounds[2], bounds[3]) + bs.spread).max(0.0)
            } else {
                0.0
            };
            let shadow_shape =
                RectShape::from_corner_shape(shadow_rect, shadow_radius, shadow_corners);
            self.draw_gaussian_shape(&shadow_shape, bs.color, bs.blur_sigma);
            self.stats.draws = self.stats.draws.saturating_add(1);
        }

        // 2. Material elevation shadow
        if let Some(sh) = shadow
            && sh.color[3] > 0
            && sh.elevation.is_finite()
            && sh.elevation > 0.0
        {
            let sigma = sh.elevation * 0.5;
            let dy = sh.elevation * 0.25;
            let srect = Rect::from_xywh(bounds[0], bounds[1] + dy, bounds[2], bounds[3]);
            let sshape = RectShape::from_corner_shape(srect, corner_radius, corners);
            self.draw_gaussian_shape(&sshape, sh.color, sigma);
            self.stats.draws = self.stats.draws.saturating_add(1);
        }

        // 3. Base fill and/or gradient
        let grad_shader = gradient.and_then(|g| build_gradient_shader(g, rect, 255));
        if color[3] > 0 || grad_shader.is_some() {
            if color[3] > 0 {
                let mut base_paint = Paint::default();
                base_paint.set_anti_alias(true);
                base_paint.set_style(PaintStyle::Fill);
                base_paint.set_color(srgb_u8_to_color(color));
                shape.draw(self.canvas, &base_paint);
                self.stats.draws = self.stats.draws.saturating_add(1);
            }
            if let Some(shader) = grad_shader {
                let mut grad_paint = Paint::default();
                grad_paint.set_anti_alias(true);
                grad_paint.set_style(PaintStyle::Fill);
                grad_paint.set_shader(shader);
                shape.draw(self.canvas, &grad_paint);
                self.stats.draws = self.stats.draws.saturating_add(1);
            }
        }

        // 4. Inset stroke inside `bounds` matching Impasto UI SDF stroke convention.
        if stroke_width.is_finite() && stroke_width > 0.0 && stroke_color[3] > 0 {
            let mut stroke_paint = Paint::default();
            stroke_paint.set_anti_alias(true);
            stroke_paint.set_color(srgb_u8_to_color(stroke_color));
            let saved = self.canvas.save();
            shape.clip(self.canvas, ClipOp::Intersect, true);
            stroke_paint.set_style(PaintStyle::Stroke);
            stroke_paint.set_stroke_width(stroke_width * 2.0);
            shape.draw(self.canvas, &stroke_paint);
            self.canvas.restore_to_count(saved);
            self.stats.draws = self.stats.draws.saturating_add(1);
        }
    }

    fn draw_border_rect(
        &mut self,
        bounds: [f32; 4],
        corner_radius: f32,
        corners: Option<CornerShape>,
        borders: EdgeBorders,
    ) {
        let Some(outer_rect) = rect_from_array(bounds) else {
            return;
        };
        if borders.is_empty() {
            return;
        }
        let widths = borders
            .widths
            .map(|w| if w.is_finite() && w > 0.0 { w } else { 0.0 });
        if let Some((uniform_w, uniform_c)) = borders.uniform() {
            self.draw_rect_full(
                bounds,
                corner_radius,
                corners,
                [0; 4],
                uniform_w,
                uniform_c,
                None,
                None,
                &[],
            );
            return;
        }

        let outer = RectShape::from_corner_shape(outer_rect, corner_radius, corners);
        let saved = self.canvas.save();
        outer.clip(self.canvas, ClipOp::Intersect, true);
        if let Some(inner) = outer.inset(widths, corner_radius, corners) {
            inner.clip(self.canvas, ClipOp::Difference, true);
        }

        // Partition the border ring into 4 mitered trapezoids for [top, right, bottom, left].
        let (l, t, r, b) = (
            outer_rect.left,
            outer_rect.top,
            outer_rect.right,
            outer_rect.bottom,
        );
        let [wt, wr, wb, wl] = widths;
        let ix0 = (l + wl).min(r);
        let iy0 = (t + wt).min(b);
        let ix1 = (r - wr).max(l);
        let iy1 = (b - wb).max(t);
        let quads = [
            [(l, t), (r, t), (ix1, iy0), (ix0, iy0)],
            [(r, t), (r, b), (ix1, iy1), (ix1, iy0)],
            [(l, b), (r, b), (ix1, iy1), (ix0, iy1)],
            [(l, t), (l, b), (ix0, iy1), (ix0, iy0)],
        ];
        for (idx, pts) in quads.into_iter().enumerate() {
            if widths[idx] <= 0.0 || borders.colors[idx][3] == 0 {
                continue;
            }
            let mut pb = PathBuilder::new();
            pb.move_to(pts[0]);
            pb.line_to(pts[1]);
            pb.line_to(pts[2]);
            pb.line_to(pts[3]);
            pb.close();
            let path = pb.detach();
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_color(srgb_u8_to_color(borders.colors[idx]));
            self.canvas.draw_path(&path, &paint);
            self.stats.draws = self.stats.draws.saturating_add(1);
        }

        self.canvas.restore_to_count(saved);
    }

    fn draw_image(
        &mut self,
        bounds: [f32; 4],
        source: &Arc<str>,
        mode: ContentMode,
        natural_size: Option<[f32; 2]>,
        tint: Option<[u8; 4]>,
    ) {
        let Some(dst_box) = rect_from_array(bounds) else {
            return;
        };
        let Some(gpu_img) = self.textures.get(source.as_ref()) else {
            return;
        };
        let (disp_w, disp_h) = gpu_img.display_size();
        if disp_w <= 0.0 || disp_h <= 0.0 {
            return;
        }
        let slices = image_slices(
            mode,
            bounds,
            [disp_w, disp_h],
            [gpu_img.width(), gpu_img.height()],
            natural_size,
        );
        if slices.is_empty() {
            return;
        }

        let mut paint = Paint::default();
        if let Some(tint) = tint
            && let Some(cf) = color_filters::blend(srgb_u8_to_color(tint), SkBlendMode::SrcIn)
        {
            paint.set_color_filter(cf);
        }
        let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::Linear);
        let saved = self.canvas.save();
        self.canvas.clip_rect(dst_box, ClipOp::Intersect, true);

        let canonical = gpu_img.geometry.transform.canonical();
        let identity_transform =
            canonical.rotation == Rotation::Deg0 && !canonical.flip_x && !canonical.flip_y;

        for (slice_dst, slice_uv) in slices {
            let Some(dst_rect) = rect_from_array(slice_dst) else {
                continue;
            };
            if identity_transform {
                let raw_w = gpu_img.width();
                let raw_h = gpu_img.height();
                let src = Rect::from_ltrb(
                    slice_uv[0] * raw_w,
                    slice_uv[1] * raw_h,
                    slice_uv[2] * raw_w,
                    slice_uv[3] * raw_h,
                );
                self.canvas.draw_image_rect_with_sampling_options(
                    gpu_img.image(),
                    Some((&src, skia_safe::canvas::SrcRectConstraint::Fast)),
                    dst_rect,
                    sampling,
                    &paint,
                );
            } else {
                let u_span = (slice_uv[2] - slice_uv[0]).max(1e-6);
                let v_span = (slice_uv[3] - slice_uv[1]).max(1e-6);
                let sx = dst_rect.width() / (u_span * disp_w);
                let sy = dst_rect.height() / (v_span * disp_h);

                let slice_save = self.canvas.save();
                self.canvas.clip_rect(dst_rect, ClipOp::Intersect, true);
                self.canvas.translate((
                    dst_rect.left - slice_uv[0] * disp_w * sx,
                    dst_rect.top - slice_uv[1] * disp_h * sy,
                ));
                self.canvas.scale((sx, sy));
                if canonical.flip_x {
                    self.canvas.translate((disp_w, 0.0));
                    self.canvas.scale((-1.0, 1.0));
                }
                let raw_dst = match canonical.rotation {
                    Rotation::Deg0 => Rect::from_xywh(0.0, 0.0, disp_w, disp_h),
                    Rotation::Deg90 => {
                        self.canvas.translate((disp_w, 0.0));
                        self.canvas.rotate(90.0, None);
                        Rect::from_xywh(0.0, 0.0, disp_h, disp_w)
                    }
                    Rotation::Deg180 => {
                        self.canvas.translate((disp_w, disp_h));
                        self.canvas.rotate(180.0, None);
                        Rect::from_xywh(0.0, 0.0, disp_w, disp_h)
                    }
                    Rotation::Deg270 => {
                        self.canvas.translate((0.0, disp_h));
                        self.canvas.rotate(270.0, None);
                        Rect::from_xywh(0.0, 0.0, disp_h, disp_w)
                    }
                };
                self.canvas.draw_image_rect_with_sampling_options(
                    gpu_img.image(),
                    None,
                    raw_dst,
                    sampling,
                    &paint,
                );
                self.canvas.restore_to_count(slice_save);
            }
            self.stats.draws = self.stats.draws.saturating_add(1);
        }

        self.canvas.restore_to_count(saved);
    }

    fn draw_shader_effect(
        &mut self,
        bounds: [f32; 4],
        shader_id: ShaderProgramId,
        uniforms: &[u8],
        textures: &[Arc<str>],
        layer_uniforms: Option<&[(u8, f32)]>,
    ) {
        let Some(program) = self.tree.shader_program(shader_id).cloned() else {
            self.effect_failures.push(EffectFailure {
                shader: shader_id,
                reason: "unknown shader program".to_owned(),
            });
            return;
        };
        let Some(rect) = rect_from_array(bounds) else {
            return;
        };
        let compiled = match self.effects.get_or_compile(&program) {
            Ok(compiled) => compiled.clone(),
            Err(reason) => {
                self.effect_failures.push(EffectFailure {
                    shader: shader_id,
                    reason: reason.to_owned(),
                });
                return;
            }
        };

        const MAX_SLOTS: usize = engine::scene::MAX_SHADER_UNIFORM_BYTES / size_of::<f32>();
        let mut packed = [0.0_f32; MAX_SLOTS];
        for (slot, chunk) in uniforms
            .as_chunks::<{ size_of::<f32>() }>()
            .0
            .iter()
            .take(MAX_SLOTS)
            .enumerate()
        {
            let value = f32::from_le_bytes(*chunk);
            if value.is_finite() {
                packed[slot] = value;
            }
        }
        if let Some(overrides) = layer_uniforms {
            for &(slot, value) in overrides {
                if let Some(dst) = packed.get_mut(usize::from(slot))
                    && value.is_finite()
                {
                    *dst = value;
                }
            }
        }

        let mut builder = RuntimeShaderBuilder::new(compiled.effect.clone());
        if compiled.has_resolution
            && let Err(err) = builder.set_uniform_float(
                crate::runtime_effect::BUILTIN_RESOLUTION,
                &[rect.width(), rect.height()],
            )
        {
            self.effect_failures.push(EffectFailure {
                shader: shader_id,
                reason: err.to_string(),
            });
            return;
        }
        if compiled.has_time
            && let Err(err) =
                builder.set_uniform_float(crate::runtime_effect::BUILTIN_TIME, &[self.elapsed_secs])
        {
            self.effect_failures.push(EffectFailure {
                shader: shader_id,
                reason: err.to_string(),
            });
            return;
        }
        for u in &compiled.user_uniforms {
            if let Some(slice) = packed.get(u.slot..u.slot + u.components)
                && let Err(err) = builder.set_uniform_float(&u.name, slice)
            {
                self.effect_failures.push(EffectFailure {
                    shader: shader_id,
                    reason: err.to_string(),
                });
                return;
            }
        }

        let image_sources: Vec<&Arc<str>> = textures
            .iter()
            .filter(|source| source.as_ref() != engine::scene::BACKDROP_TEXTURE)
            .collect();
        let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::None);
        for (idx, child_name) in compiled.texture_children.iter().enumerate() {
            let child_shader = image_sources
                .get(idx)
                .and_then(|source| self.textures.get(source.as_ref()))
                .filter(|img| img.width > 0 && img.height > 0)
                .and_then(|img| {
                    let sx = rect.width() / img.width as f32;
                    let sy = rect.height() / img.height as f32;
                    let local_matrix = Matrix::scale((sx, sy));
                    img.image().to_shader(
                        (TileMode::Clamp, TileMode::Clamp),
                        sampling,
                        &local_matrix,
                    )
                })
                .unwrap_or_else(|| sk_shaders::color(Color::TRANSPARENT));
            if let Err(err) = builder.set_child(child_name, child_shader) {
                self.effect_failures.push(EffectFailure {
                    shader: shader_id,
                    reason: err.to_string(),
                });
                return;
            }
        }

        if let Some(backdrop_name) = &compiled.backdrop_child {
            let saved = self.canvas.save();
            self.canvas.translate((rect.left, rect.top));
            let local_rect = Rect::from_wh(rect.width(), rect.height());
            self.canvas.clip_rect(local_rect, ClipOp::Intersect, true);
            if let Some(filter) = image_filters::runtime_shader(&builder, backdrop_name, None) {
                let rec = SaveLayerRec::default()
                    .bounds(&local_rect)
                    .backdrop(&filter);
                let layer_saved = self.canvas.save_layer(&rec);
                self.canvas.restore_to_count(layer_saved);
                self.stats.backdrop_passes = self.stats.backdrop_passes.saturating_add(1);
                self.stats.shader_effect_passes = self.stats.shader_effect_passes.saturating_add(1);
                self.stats.passes = self.stats.passes.saturating_add(1);
                self.stats.draws = self.stats.draws.saturating_add(1);
            } else {
                self.effect_failures.push(EffectFailure {
                    shader: shader_id,
                    reason: "failed to construct Skia backdrop runtime shader filter".to_owned(),
                });
            }
            self.canvas.restore_to_count(saved);
            return;
        }

        let local_matrix = Matrix::translate((rect.left, rect.top));
        if let Some(shader) = builder.make_shader(&local_matrix) {
            let mut paint = Paint::default();
            paint.set_shader(shader);
            self.canvas.draw_rect(rect, &paint);
            self.stats.shader_effect_passes = self.stats.shader_effect_passes.saturating_add(1);
            self.stats.draws = self.stats.draws.saturating_add(1);
        } else {
            self.effect_failures.push(EffectFailure {
                shader: shader_id,
                reason: "failed to instantiate Skia runtime shader".to_owned(),
            });
        }
    }
}

/// Draws a shaped paragraph with scene coordinates `(x, y)` and optional per-span paints.
#[expect(
    clippy::too_many_arguments,
    reason = "renders frozen paragraph runs and decorations with SpanPaint resolution"
)]
pub(crate) fn draw_shaped_paragraph(
    canvas: &Canvas,
    x: f32,
    y: f32,
    shaped: &ShapedParagraph,
    fonts: &FontLibrary,
    color: [u8; 4],
    span_paints: &[SpanPaint],
    stats: &mut RenderStats,
    point_scale: f32,
) {
    if shaped.is_empty() {
        return;
    }
    let saved = canvas.save();
    canvas.translate((x, y));
    paint_shaped(
        canvas,
        shaped,
        fonts,
        ParagraphInk::Spans { color, span_paints },
        stats,
        point_scale,
    );
    canvas.restore_to_count(saved);
}

/// Draws a shaped paragraph using a single prebuilt Skia `Paint` (for `CanvasOp::Text`).
pub(crate) fn draw_shaped_paragraph_with_paint(
    canvas: &Canvas,
    shaped: &ShapedParagraph,
    fonts: &FontLibrary,
    paint: &Paint,
    stats: &mut RenderStats,
    point_scale: f32,
) {
    if shaped.is_empty() {
        return;
    }
    paint_shaped(
        canvas,
        shaped,
        fonts,
        ParagraphInk::Paint(paint),
        stats,
        point_scale,
    );
}

enum ParagraphInk<'a> {
    Paint(&'a Paint),
    Spans {
        color: [u8; 4],
        span_paints: &'a [SpanPaint],
    },
}

/// How glyph masks are placed relative to the previous atlas.
#[derive(Clone, Copy)]
enum GlyphGrid {
    /// Axis-aligned scene text: 1/4 device-px horizontal buckets and integer device Y.
    Device,
    /// Rotated or non-uniform text, rasterized before the CTM is applied.
    Local,
}

fn paint_shaped(
    canvas: &Canvas,
    shaped: &ShapedParagraph,
    fonts: &FontLibrary,
    ink: ParagraphInk<'_>,
    stats: &mut RenderStats,
    point_scale: f32,
) {
    let matrix = canvas.local_to_device_as_3x3();
    let grid = if glyphs_follow_device_grid(&matrix, point_scale) {
        GlyphGrid::Device
    } else {
        GlyphGrid::Local
    };
    emit_shaped(canvas, shaped, fonts, &ink, stats, grid);
}

fn glyphs_follow_device_grid(matrix: &Matrix, point_scale: f32) -> bool {
    let tolerance = 0.001 * point_scale.abs().max(1.0);
    matrix.skew_x().abs() <= 1e-3
        && matrix.skew_y().abs() <= 1e-3
        && (matrix.scale_x() - point_scale).abs() <= tolerance
        && (matrix.scale_y() - point_scale).abs() <= tolerance
}

fn emit_shaped(
    canvas: &Canvas,
    shaped: &ShapedParagraph,
    fonts: &FontLibrary,
    ink: &ParagraphInk<'_>,
    stats: &mut RenderStats,
    grid: GlyphGrid,
) {
    for run in &shaped.runs {
        let Some(typeface) = fonts.typeface(&run.face) else {
            continue;
        };
        match ink {
            ParagraphInk::Paint(paint) => {
                draw_glyph_run(canvas, typeface, run, paint, grid);
                stats.draws = stats.draws.saturating_add(1);
            }
            ParagraphInk::Spans { color, span_paints } => {
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                apply_span_paint(
                    &mut paint,
                    run.span_index,
                    run.span_bounds,
                    *color,
                    span_paints,
                );
                if paint.alpha() == 0 && paint.shader().is_none() {
                    continue;
                }
                draw_glyph_run(canvas, typeface, run, &paint, grid);
                stats.draws = stats.draws.saturating_add(1);
            }
        }
    }
    for line in &shaped.decorations {
        let Some(rect) = rect_from_array(line.rect) else {
            continue;
        };
        match ink {
            ParagraphInk::Paint(paint) => {
                canvas.draw_rect(rect, paint);
            }
            ParagraphInk::Spans { color, span_paints } => {
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                apply_span_paint(
                    &mut paint,
                    line.span_index,
                    line.span_bounds,
                    *color,
                    span_paints,
                );
                canvas.draw_rect(rect, &paint);
            }
        }
        stats.draws = stats.draws.saturating_add(1);
    }
}

fn draw_glyph_run(
    canvas: &Canvas,
    typeface: skia_safe::Typeface,
    run: &engine::scene::ShapedRun,
    paint: &Paint,
    grid: GlyphGrid,
) {
    let mut sk_font = Font::from_typeface(typeface, run.font_size);
    sk_font.set_embolden(run.embolden);
    sk_font.set_subpixel(true);
    sk_font.set_edging(font::Edging::AntiAlias);
    // FreeType hinting does not match the previous swash masks.
    sk_font.set_hinting(FontHinting::None);
    if let Some(deg) = run.skew_degrees {
        sk_font.set_skew_x(-deg.to_radians().tan());
    }
    let glyph_ids: Vec<u16> = run.glyphs.iter().map(|glyph| glyph.id).collect();
    let positions: Vec<Point> = match grid {
        GlyphGrid::Local => run
            .glyphs
            .iter()
            .map(|glyph| Point::new(glyph.x, glyph.y))
            .collect(),
        GlyphGrid::Device => {
            let matrix = canvas.local_to_device_as_3x3();
            run.glyphs
                .iter()
                .map(|glyph| snap_device_glyph(&matrix, glyph.x, glyph.y))
                .collect()
        }
    };
    canvas.draw_glyphs_at(
        &glyph_ids,
        positions.as_slice(),
        (0.0, 0.0),
        &sk_font,
        paint,
    );
}

/// Horizontal buckets and integer device Y, matching the previous atlas phase.
fn snap_device_glyph(matrix: &Matrix, x: f32, y: f32) -> Point {
    let scale = matrix.scale_x().abs().max(0.001);
    let buckets = if scale < 2.0 {
        4.0
    } else if scale < 2.75 {
        2.0
    } else {
        1.0
    };
    let dx = matrix.scale_x() * x + matrix.translate_x();
    let dy = matrix.scale_y() * y + matrix.translate_y();
    let frac = dx.rem_euclid(1.0);
    let bucket = (frac * buckets).floor().min(buckets - 1.0);
    let snapped_x = dx - frac + bucket / buckets;
    let snapped_y = (dy + 0.5).floor();
    let local_x = (snapped_x - matrix.translate_x()) / matrix.scale_x();
    let local_y = (snapped_y - matrix.translate_y()) / matrix.scale_y();
    Point::new(local_x, local_y)
}

fn apply_span_paint(
    paint: &mut Paint,
    span_index: Option<u32>,
    span_bounds: [f32; 4],
    default_color: [u8; 4],
    span_paints: &[SpanPaint],
) {
    let resolved = span_index.and_then(|idx| span_paints.get(idx as usize));
    match resolved {
        Some(SpanPaint::Color(c)) => {
            paint.set_color(srgb_u8_to_color(*c));
        }
        Some(SpanPaint::Gradient(gradient)) => {
            if let Some(rect) = rect_from_array(span_bounds)
                && let Some(shader) = build_gradient_shader(gradient, rect, 255)
            {
                paint.set_shader(shader);
            } else {
                paint.set_color(srgb_u8_to_color(default_color));
            }
        }
        None => {
            paint.set_color(srgb_u8_to_color(default_color));
        }
    }
}

fn linear_color_matrix_filter(matrix: &ColorMatrix) -> skia_safe::ColorFilter {
    let row_major: [f32; 20] = [
        matrix[0][0],
        matrix[0][1],
        matrix[0][2],
        matrix[0][3],
        matrix[0][4],
        matrix[1][0],
        matrix[1][1],
        matrix[1][2],
        matrix[1][3],
        matrix[1][4],
        matrix[2][0],
        matrix[2][1],
        matrix[2][2],
        matrix[2][3],
        matrix[2][4],
        matrix[3][0],
        matrix[3][1],
        matrix[3][2],
        matrix[3][3],
        matrix[3][4],
    ];
    color_filters::matrix_row_major(&row_major, None)
        .with_working_color_space(ColorSpace::new_srgb_linear())
        .unwrap_or_else(|| color_filters::matrix_row_major(&row_major, None))
}

fn apply_backdrop_blur(canvas: &Canvas, rect: Rect, taper: Option<f32>, sigma: f32) {
    let Some(blur) = image_filters::blur((sigma, sigma), TileMode::Clamp, None, None) else {
        return;
    };
    if let Some(taper) = taper
        && taper > 1e-4
    {
        // Composite blurred backdrop with vertical alpha taper toward the bottom sharp backdrop.
        let mut mask_paint = Paint::default();
        mask_paint.set_blend_mode(SkBlendMode::DstIn);
        let top_a = 1.0_f32;
        let bot_a = (1.0 - taper.clamp(0.0, 1.0)).max(0.0);
        let cols = [
            Color4f::new(1.0, 1.0, 1.0, top_a),
            Color4f::new(1.0, 1.0, 1.0, bot_a),
        ];
        let pos = [0.0, 1.0];
        let grad_colors = Colors::new(&cols, Some(&pos), TileMode::Clamp, None);
        let sk_grad = SkGradient::new(grad_colors, Interpolation::default());
        if let Some(shader) = shaders::linear_gradient(
            ((rect.left, rect.top), (rect.left, rect.bottom)),
            &sk_grad,
            None,
        ) {
            mask_paint.set_shader(shader);
            let outer_rec = SaveLayerRec::default().bounds(&rect);
            let outer = canvas.save_layer(&outer_rec);
            let bd_rec = SaveLayerRec::default().bounds(&rect).backdrop(&blur);
            let bd = canvas.save_layer(&bd_rec);
            canvas.restore_to_count(bd);
            canvas.draw_rect(rect, &mask_paint);
            canvas.restore_to_count(outer);
            return;
        }
    }
    let rec = SaveLayerRec::default().bounds(&rect).backdrop(&blur);
    let saved = canvas.save_layer(&rec);
    canvas.restore_to_count(saved);
}

fn apply_backdrop_material(canvas: &Canvas, rect: Rect, material: &BackdropMaterial) {
    let s = material.saturation;
    let b = material.brightness;
    let (lr, lg, lb) = (0.2126_f32, 0.7152_f32, 0.0722_f32);
    let inv_s = 1.0 - s;
    let sat_bright: [f32; 20] = [
        (lr * inv_s + s) * b,
        (lg * inv_s) * b,
        (lb * inv_s) * b,
        0.0,
        0.0,
        (lr * inv_s) * b,
        (lg * inv_s + s) * b,
        (lb * inv_s) * b,
        0.0,
        0.0,
        (lr * inv_s) * b,
        (lg * inv_s) * b,
        (lb * inv_s + s) * b,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
    ];
    let cf = color_filters::matrix_row_major(&sat_bright, None)
        .with_working_color_space(ColorSpace::new_srgb_linear());
    let blur = (material.sigma > 0.0)
        .then(|| {
            image_filters::blur(
                (material.sigma, material.sigma),
                TileMode::Clamp,
                None,
                None,
            )
        })
        .flatten();
    let backdrop_filter = match (cf, blur.as_ref()) {
        (Some(cf), Some(blur_filter)) => {
            image_filters::color_filter(cf, Some(blur_filter.clone()), None)
                .or(Some(blur_filter.clone()))
        }
        (Some(cf), None) => image_filters::color_filter(cf, None, None),
        (None, Some(blur_filter)) => Some(blur_filter.clone()),
        (None, None) => None,
    };

    if material.taper > 1e-4 {
        // First keep sharp filtered backdrop at bottom by applying color filter over the whole box.
        if let Some(cf) = color_filters::matrix_row_major(&sat_bright, None)
            .with_working_color_space(ColorSpace::new_srgb_linear())
            && let Some(sharp_cf) = image_filters::color_filter(cf, None, None)
        {
            let sharp_rec = SaveLayerRec::default().bounds(&rect).backdrop(&sharp_cf);
            let s_id = canvas.save_layer(&sharp_rec);
            canvas.restore_to_count(s_id);
        }
        if let Some(filter) = backdrop_filter {
            let mut mask_paint = Paint::default();
            mask_paint.set_blend_mode(SkBlendMode::DstIn);
            let bot_a = (1.0 - material.taper.clamp(0.0, 1.0)).max(0.0);
            let cols = [
                Color4f::new(1.0, 1.0, 1.0, 1.0),
                Color4f::new(1.0, 1.0, 1.0, bot_a),
            ];
            let pos = [0.0, 1.0];
            let grad_colors = Colors::new(&cols, Some(&pos), TileMode::Clamp, None);
            let sk_grad = SkGradient::new(grad_colors, Interpolation::default());
            if let Some(shader) = shaders::linear_gradient(
                ((rect.left, rect.top), (rect.left, rect.bottom)),
                &sk_grad,
                None,
            ) {
                mask_paint.set_shader(shader);
                let outer_rec = SaveLayerRec::default().bounds(&rect);
                let outer = canvas.save_layer(&outer_rec);
                let bd_rec = SaveLayerRec::default().bounds(&rect).backdrop(&filter);
                let bd = canvas.save_layer(&bd_rec);
                canvas.restore_to_count(bd);
                canvas.draw_rect(rect, &mask_paint);
                canvas.restore_to_count(outer);
            }
        }
    } else if let Some(filter) = backdrop_filter {
        let rec = SaveLayerRec::default().bounds(&rect).backdrop(&filter);
        let saved = canvas.save_layer(&rec);
        canvas.restore_to_count(saved);
    }

    // Apply tint overlay in linear space.
    if material.tint[3] > 0.0 {
        let c4f = Color4f::new(
            material.tint[0].max(0.0),
            material.tint[1].max(0.0),
            material.tint[2].max(0.0),
            material.tint[3].clamp(0.0, 1.0),
        );
        let mut tint_paint = Paint::new(c4f, &ColorSpace::new_srgb_linear());
        tint_paint.set_blend_mode(SkBlendMode::SrcATop);
        canvas.draw_rect(rect, &tint_paint);
    }

    // Top 1.5pt edge highlight.
    let highlight_h = 1.5_f32.min(rect.height());
    let highlight_cols = [
        Color4f::new(1.0, 1.0, 1.0, 0.045),
        Color4f::new(1.0, 1.0, 1.0, 0.0),
    ];
    let pos = [0.0, 1.0];
    let grad_colors = Colors::new(&highlight_cols, Some(&pos), TileMode::Clamp, None);
    let sk_grad = SkGradient::new(grad_colors, Interpolation::default());
    if let Some(shader) = shaders::linear_gradient(
        ((rect.left, rect.top), (rect.left, rect.top + highlight_h)),
        &sk_grad,
        None,
    ) {
        let mut hi_paint = Paint::default();
        hi_paint.set_shader(shader);
        hi_paint.set_blend_mode(SkBlendMode::Plus);
        canvas.draw_rect(
            Rect::from_xywh(rect.left, rect.top, rect.width(), highlight_h),
            &hi_paint,
        );
    }
}

fn image_slices(
    mode: ContentMode,
    [x, y, w, h]: [f32; 4],
    [disp_w, disp_h]: [f32; 2],
    [source_w, source_h]: [f32; 2],
    natural_size: Option<[f32; 2]>,
) -> Vec<([f32; 4], [f32; 4])> {
    let fill = ([x, y, w, h], [0.0, 0.0, 1.0, 1.0]);
    match mode {
        ContentMode::Fill => vec![fill],
        ContentMode::Fit | ContentMode::Crop | ContentMode::None | ContentMode::ScaleDown => {
            if !(disp_w > 0.0 && disp_h > 0.0 && w > 0.0 && h > 0.0) {
                return Vec::new();
            }
            let natural =
                natural_size.filter(|size| size.iter().all(|v| v.is_finite() && *v > 0.0));
            let [target_w, target_h] = if mode.needs_natural_size() {
                natural.unwrap_or([disp_w, disp_h])
            } else {
                [disp_w, disp_h]
            };
            let scale_w = w / target_w;
            let scale_h = h / target_h;
            let scale = match mode {
                ContentMode::Fit => scale_w.min(scale_h),
                ContentMode::Crop => scale_w.max(scale_h),
                ContentMode::None => 1.0,
                _ => scale_w.min(scale_h).min(1.0),
            };
            let (dw, dh) = (target_w * scale, target_h * scale);
            let (dx, dy) = ((w - dw) * 0.5, (h - dh) * 0.5);
            if dw <= w && dh <= h {
                return vec![([x + dx, y + dy, dw, dh], [0.0, 0.0, 1.0, 1.0])];
            }
            let left = (-dx / dw).max(0.0);
            let top = (-dy / dh).max(0.0);
            let right = ((w - dx) / dw).min(1.0);
            let bottom = ((h - dy) / dh).min(1.0);
            vec![(
                [x + dx.max(0.0), y + dy.max(0.0), w.min(dw), h.min(dh)],
                [left, top, right, bottom],
            )]
        }
        ContentMode::NineSlice {
            left,
            top,
            right,
            bottom,
        } => {
            if ![left, top, right, bottom, source_w, source_h]
                .into_iter()
                .all(|value| value.is_finite() && value >= 0.0)
                || !w.is_finite()
                || !h.is_finite()
                || source_w <= 0.0
                || source_h <= 0.0
                || w <= 0.0
                || h <= 0.0
                || left + right > source_w
                || top + bottom > source_h
            {
                return Vec::new();
            }
            let sl = left / source_w;
            let st = top / source_h;
            let sr = (source_w - right) / source_w;
            let sb = (source_h - bottom) / source_h;
            let [natural_w, natural_h] = natural_size
                .filter(|size| size.iter().all(|v| v.is_finite() && *v > 0.0))
                .unwrap_or([source_w, source_h]);
            let (scale_x, scale_y) = (natural_w / source_w, natural_h / source_h);
            let (mut l, mut t, mut r, mut b) = (
                left * scale_x,
                top * scale_y,
                right * scale_x,
                bottom * scale_y,
            );
            if l + r > w {
                let s = w / (l + r);
                l *= s;
                r = w - l;
            }
            if t + b > h {
                let s = h / (t + b);
                t *= s;
                b = h - t;
            }
            let xs = [x, x + l, x + w - r, x + w];
            let ys = [y, y + t, y + h - b, y + h];
            let us = [0.0, sl, sr, 1.0];
            let vs = [0.0, st, sb, 1.0];
            let mut out = Vec::with_capacity(9);
            for row in 0..3 {
                let dh = ys[row + 1] - ys[row];
                let dv = vs[row + 1] - vs[row];
                if dh <= 0.0 || dv <= 0.0 {
                    continue;
                }
                for col in 0..3 {
                    let dw = xs[col + 1] - xs[col];
                    let du = us[col + 1] - us[col];
                    if dw <= 0.0 || du <= 0.0 {
                        continue;
                    }
                    out.push((
                        [xs[col], ys[row], dw, dh],
                        [us[col], vs[row], us[col + 1], vs[row + 1]],
                    ));
                }
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_layer(
        tree: &mut LayerTree,
        tails: &mut Vec<Option<LayerId>>,
        parent: Option<LayerId>,
        kind: LayerKind,
    ) -> LayerId {
        let id = LayerId(u32::try_from(tree.layers.len()).unwrap());
        if let Some(parent) = parent {
            let index = parent.0 as usize;
            if let Some(tail) = tails[index].replace(id) {
                tree.layers[tail.0 as usize].next = Some(id);
            } else {
                tree.layers[index].first_child = Some(id);
            }
        }
        tails.push(None);
        tree.layers.push(Layer {
            kind,
            parent,
            first_child: None,
            next: None,
        });
        id
    }

    #[test]
    fn compute_platform_view_slices_splits_around_nested_views() {
        let fill = |x: f32| LayerKind::Fill {
            bounds: [x, 0.0, 10.0, 10.0],
            radius: 0.0,
            corners: None,
            color: [1.0, 1.0, 1.0, 1.0],
        };

        // No platform views -> empty slice list.
        let mut tree = LayerTree::empty();
        let mut tails = Vec::new();
        let root = push_layer(
            &mut tree,
            &mut tails,
            None,
            LayerKind::Offset { x: 0.0, y: 0.0 },
        );
        push_layer(&mut tree, &mut tails, Some(root), fill(0.0));
        assert!(compute_platform_view_slices(&tree).is_empty());

        // Two platform views nested under a container yield 3 slices, with ancestors in every used slice.
        let mut tree = LayerTree::empty();
        let mut tails = Vec::new();
        let root = push_layer(
            &mut tree,
            &mut tails,
            None,
            LayerKind::Offset { x: 0.0, y: 0.0 },
        );
        let back = push_layer(&mut tree, &mut tails, Some(root), fill(0.0));
        let group = push_layer(
            &mut tree,
            &mut tails,
            Some(root),
            LayerKind::Opacity {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
                alpha: 200,
            },
        );
        let view1_mid = push_layer(&mut tree, &mut tails, Some(group), fill(10.0));
        let _view1 = push_layer(
            &mut tree,
            &mut tails,
            Some(group),
            LayerKind::PlatformView {
                node: 101,
                bounds: [0.0, 0.0, 100.0, 100.0],
            },
        );
        let between = push_layer(&mut tree, &mut tails, Some(group), fill(20.0));
        let _view2 = push_layer(
            &mut tree,
            &mut tails,
            Some(root),
            LayerKind::PlatformView {
                node: 102,
                bounds: [0.0, 0.0, 50.0, 50.0],
            },
        );
        let front = push_layer(&mut tree, &mut tails, Some(root), fill(30.0));

        let slices = compute_platform_view_slices(&tree);
        assert_eq!(slices.len(), 3);
        assert!(slices[0].contains(&root));
        assert!(slices[0].contains(&back));
        assert!(slices[0].contains(&group));
        assert!(slices[0].contains(&view1_mid));
        assert!(!slices[0].contains(&between));
        assert!(!slices[0].contains(&front));

        assert!(slices[1].contains(&root));
        assert!(slices[1].contains(&group));
        assert!(slices[1].contains(&between));
        assert!(!slices[1].contains(&back));
        assert!(!slices[1].contains(&front));

        assert!(slices[2].contains(&root));
        assert!(slices[2].contains(&front));
        assert!(!slices[2].contains(&group));
    }
}

//! Rectangles, inset shadows, borders, images, nine-slice rects, and SkSL shader effects.

use std::sync::Arc;

use engine::scene::{
    BoxShadow, ContentMode, CornerShape, EdgeBorders, Gradient, ShaderProgramId, Shadow,
    StrokeLineStyle,
};
use impasto::Rotation;
use skia_safe::canvas::SaveLayerRec;
use skia_safe::runtime_effect::RuntimeShaderBuilder;
use skia_safe::{
    BlendMode as SkBlendMode, BlurStyle, ClipOp, Color, FilterMode, MaskFilter, Matrix, MipmapMode,
    Paint, PaintStyle, PathBuilder, PathFillType, Rect, SamplingOptions, TileMode, color_filters,
    image_filters, shaders as sk_shaders,
};

use crate::color::{build_gradient_shader, srgb_u8_to_color};
use crate::geometry::{RectShape, clamped_radius, rect_from_array};
use crate::runtime_effect::EffectFailure;

use super::Playback;
use super::filters::apply_stroke_line_style;

impl<'a> Playback<'a> {
    #[expect(
        clippy::too_many_arguments,
        reason = "shared helper handles Command::Rect, Command::ShapedRect, and LayerKind::Paint"
    )]
    pub(super) fn draw_rect_full(
        &mut self,
        bounds: [f32; 4],
        corner_radius: f32,
        corners: Option<CornerShape>,
        color: [u8; 4],
        stroke_width: f32,
        stroke_color: [u8; 4],
        stroke_style: StrokeLineStyle,
        gradient: Option<&Gradient>,
        shadow: Option<&Shadow>,
        box_shadows: &[BoxShadow],
    ) {
        let Some(rect) = rect_from_array(bounds) else {
            return;
        };
        let shape = RectShape::from_corner_shape(rect, corner_radius, corners);

        // 1. Outer box shadows
        for bs in box_shadows.iter().filter(|bs| !bs.inset) {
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
            self.draw_gaussian_shape(
                shadow_rect,
                shadow_radius,
                shadow_corners,
                bs.color,
                bs.blur_sigma,
            );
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
            self.draw_gaussian_shape(srect, corner_radius, corners, sh.color, sigma);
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

        // 3b. Inset box shadows (over background fill, under borders)
        for bs in box_shadows.iter().filter(|bs| bs.inset) {
            if bs.color[3] == 0 {
                continue;
            }
            self.draw_inset_box_shadow(&shape, bounds, corner_radius, corners, bs);
            self.stats.draws = self.stats.draws.saturating_add(1);
        }

        // 4. Inset stroke inside `bounds` matching Impasto UI SDF stroke convention.
        if stroke_width.is_finite() && stroke_width > 0.0 && stroke_color[3] > 0 {
            let mut stroke_paint = Paint::default();
            stroke_paint.set_anti_alias(true);
            stroke_paint.set_color(srgb_u8_to_color(stroke_color));
            stroke_paint.set_style(PaintStyle::Stroke);
            let saved = self.canvas.save();
            shape.clip(self.canvas, ClipOp::Intersect, true);
            if stroke_style == StrokeLineStyle::Solid {
                stroke_paint.set_stroke_width(stroke_width * 2.0);
                shape.draw(self.canvas, &stroke_paint);
            } else {
                let half = stroke_width * 0.5;
                if let Some(inset_shape) = shape.inset([half; 4], corner_radius, corners) {
                    stroke_paint.set_stroke_width(stroke_width);
                    apply_stroke_line_style(&mut stroke_paint, stroke_style, stroke_width);
                    inset_shape.draw(self.canvas, &stroke_paint);
                }
            }
            self.canvas.restore_to_count(saved);
            self.stats.draws = self.stats.draws.saturating_add(1);
        }
    }

    pub(super) fn draw_inset_box_shadow(
        &mut self,
        outer_shape: &RectShape,
        bounds: [f32; 4],
        corner_radius: f32,
        corners: Option<CornerShape>,
        bs: &BoxShadow,
    ) {
        let sigma = if bs.blur_sigma.is_finite() && bs.blur_sigma > 0.0 {
            bs.blur_sigma
        } else {
            0.0
        };
        let pad = sigma * 4.0 + bs.offset[0].abs() + bs.offset[1].abs() + bs.spread.abs() + 64.0;
        let outer_ring = Rect::from_xywh(
            bounds[0] - pad,
            bounds[1] - pad,
            bounds[2] + pad * 2.0,
            bounds[3] + pad * 2.0,
        );
        let mut pb = PathBuilder::new();
        pb.set_fill_type(PathFillType::EvenOdd);
        pb.add_rect(outer_ring, None, None);

        let ix = bounds[0] + bs.offset[0] + bs.spread;
        let iy = bounds[1] + bs.offset[1] + bs.spread;
        let iw = bounds[2] - 2.0 * bs.spread;
        let ih = bounds[3] - 2.0 * bs.spread;
        if let Some(inner_rect) = rect_from_array([ix, iy, iw, ih]) {
            let inner_corners = corners.map(|mut shape_c| {
                shape_c.radii = shape_c.radii.map(|r| (r - bs.spread).max(0.0));
                shape_c
            });
            let inner_radius = if corners.is_none() {
                (clamped_radius(corner_radius, bounds[2], bounds[3]) - bs.spread).max(0.0)
            } else {
                0.0
            };
            let inner_shape = RectShape::from_corner_shape(inner_rect, inner_radius, inner_corners);
            inner_shape.add_to_path_builder(&mut pb);
        }
        let ring_path = pb.detach();

        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_style(PaintStyle::Fill);
        paint.set_color(srgb_u8_to_color(bs.color));
        if sigma > 0.0
            && let Some(filter) = MaskFilter::blur(BlurStyle::Normal, sigma, false)
        {
            paint.set_mask_filter(filter);
        }
        let saved = self.canvas.save();
        outer_shape.clip(self.canvas, ClipOp::Intersect, true);
        self.canvas.draw_path(&ring_path, &paint);
        self.canvas.restore_to_count(saved);
    }

    pub(super) fn draw_border_rect(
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
                borders.style,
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

        let (l, t, r, b) = (
            outer_rect.left,
            outer_rect.top,
            outer_rect.right,
            outer_rect.bottom,
        );
        let [wt, wr, wb, wl] = widths;
        if borders.style == StrokeLineStyle::Solid {
            // Partition the border ring into 4 mitered trapezoids for [top, right, bottom, left].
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
        } else {
            let sides = [
                ((l, t + wt * 0.5), (r, t + wt * 0.5)),
                ((r - wr * 0.5, t), (r - wr * 0.5, b)),
                ((l, b - wb * 0.5), (r, b - wb * 0.5)),
                ((l + wl * 0.5, t), (l + wl * 0.5, b)),
            ];
            for (idx, (p0, p1)) in sides.into_iter().enumerate() {
                let w = widths[idx];
                if w <= 0.0 || borders.colors[idx][3] == 0 {
                    continue;
                }
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                paint.set_style(PaintStyle::Stroke);
                paint.set_stroke_width(w);
                paint.set_color(srgb_u8_to_color(borders.colors[idx]));
                apply_stroke_line_style(&mut paint, borders.style, w);
                self.canvas.draw_line(p0, p1, &paint);
                self.stats.draws = self.stats.draws.saturating_add(1);
            }
        }

        self.canvas.restore_to_count(saved);
    }

    pub(super) fn draw_image(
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

    pub(super) fn draw_shader_effect(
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

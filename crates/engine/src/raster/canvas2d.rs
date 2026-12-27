//! Immediate 2D [`Command::Canvas`] playback onto a [`skia_safe::Canvas`].

use crate::scene::{
    CanvasBrush, CanvasComposite, CanvasImageOp, CanvasIsolation, CanvasOp, CanvasPaint,
    CanvasPath, CanvasTextOp, ColorStop, LineCap, LineJoin, PathVerb, PatternRepeat,
};
use rustc_hash::FxHashMap;
use skia_safe::canvas::SaveLayerRec;
use skia_safe::gradient::{Colors, Gradient as SkGradient, Interpolation, interpolation, shaders};
use skia_safe::{
    BlendMode, Canvas, ClipOp, Color4f, ColorSpace, FilterMode, MipmapMode, Paint, PaintCap,
    PaintJoin, PaintStyle, Path, PathBuilder, PathEffect, PathFillType, Point, Rect,
    SamplingOptions, Shader, TileMode, dash_path_effect,
};

use crate::raster::color::{build_gradient_stops, srgb_u8_with_alpha};
use crate::raster::fonts::FontLibrary;
use crate::raster::geometry::{RectShape, matrix_from_affine, rect_from_array};
use crate::raster::lru::IndexedLru;
use crate::raster::playback::{TextPlaybackCache, draw_shaped_paragraph_with_paint};
use crate::raster::{GpuImage, RenderStats};

pub(crate) fn canvas_composite_to_blend(mode: CanvasComposite) -> BlendMode {
    match mode {
        CanvasComposite::SourceOver => BlendMode::SrcOver,
        CanvasComposite::DestinationOver => BlendMode::DstOver,
        CanvasComposite::DestinationOut => BlendMode::DstOut,
        CanvasComposite::Multiply => BlendMode::Multiply,
        CanvasComposite::Screen => BlendMode::Screen,
        CanvasComposite::Lighter => BlendMode::Plus,
        CanvasComposite::Xor => BlendMode::Xor,
    }
}

pub(crate) fn build_canvas_path(path: &CanvasPath) -> Path {
    let mut pb = PathBuilder::new();
    let fill_type = match path.fill {
        crate::scene::FillRule::NonZero => PathFillType::Winding,
        crate::scene::FillRule::EvenOdd => PathFillType::EvenOdd,
    };
    pb.set_fill_type(fill_type);
    for verb in path.verbs.iter() {
        match *verb {
            PathVerb::Move(x, y) => {
                pb.move_to((x, y));
            }
            PathVerb::Line(x, y) => {
                pb.line_to((x, y));
            }
            PathVerb::Quad(cx, cy, x, y) => {
                pb.quad_to((cx, cy), (x, y));
            }
            PathVerb::Cubic(c1x, c1y, c2x, c2y, x, y) => {
                pb.cubic_to((c1x, c1y), (c2x, c2y), (x, y));
            }
            PathVerb::Close => {
                pb.close();
            }
        }
    }
    pb.detach()
}

const MAX_CACHED_PATHS: usize = 512;

/// O(1) LRU cache mapping `CanvasPath::cache_key` to immutable Skia [`Path`] instances.
pub(crate) struct SkPathCache {
    entries: IndexedLru<u64, Path>,
    #[cfg(test)]
    hits: u64,
    #[cfg(test)]
    misses: u64,
}

impl Default for SkPathCache {
    fn default() -> Self {
        Self {
            entries: IndexedLru::new(MAX_CACHED_PATHS, usize::MAX),
            #[cfg(test)]
            hits: 0,
            #[cfg(test)]
            misses: 0,
        }
    }
}

impl SkPathCache {
    pub(crate) fn get_or_build(&mut self, path: &CanvasPath) -> Path {
        if path.cache_key == 0 {
            #[cfg(test)]
            {
                self.misses = self.misses.saturating_add(1);
            }
            return build_canvas_path(path);
        }
        if let Some(cached) = self.entries.get(&path.cache_key) {
            #[cfg(test)]
            {
                self.hits = self.hits.saturating_add(1);
            }
            return cached.clone();
        }
        #[cfg(test)]
        {
            self.misses = self.misses.saturating_add(1);
        }
        let built = build_canvas_path(path);
        let _ = self
            .entries
            .insert(path.cache_key, built.clone(), 1, |_, _| {});
        built
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    #[cfg(test)]
    pub(crate) fn stats(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }
}

fn gradient_from_stops(
    stops: &[ColorStop],
    alpha: u8,
) -> Option<(Vec<Color4f>, Vec<f32>, ColorSpace)> {
    build_gradient_stops(stops, alpha)
}

fn build_canvas_brush_shader(
    brush: &CanvasBrush,
    alpha: u8,
    textures: &FxHashMap<std::sync::Arc<str>, GpuImage>,
) -> Option<Shader> {
    match brush {
        CanvasBrush::Color(_) => None,
        CanvasBrush::Linear { start, end, stops } => {
            let (colors, positions, cs) = gradient_from_stops(stops, alpha)?;
            let grad_colors = Colors::new(&colors, Some(&positions), TileMode::Clamp, Some(cs));
            let sk_grad = SkGradient::new(
                grad_colors,
                Interpolation {
                    in_premul: interpolation::InPremul::Yes,
                    ..Interpolation::default()
                },
            );
            shaders::linear_gradient(
                (Point::new(start[0], start[1]), Point::new(end[0], end[1])),
                &sk_grad,
                None,
            )
        }
        CanvasBrush::Radial {
            start,
            start_radius,
            end,
            end_radius,
            stops,
        } => {
            let (colors, positions, cs) = gradient_from_stops(stops, alpha)?;
            let grad_colors = Colors::new(&colors, Some(&positions), TileMode::Clamp, Some(cs));
            let sk_grad = SkGradient::new(
                grad_colors,
                Interpolation {
                    in_premul: interpolation::InPremul::Yes,
                    ..Interpolation::default()
                },
            );
            shaders::two_point_conical_gradient(
                (Point::new(start[0], start[1]), start_radius.max(0.0)),
                (Point::new(end[0], end[1]), end_radius.max(0.0)),
                &sk_grad,
                None,
            )
        }
        CanvasBrush::Conic {
            center,
            angle,
            stops,
        } => {
            let (colors, positions, cs) = gradient_from_stops(stops, alpha)?;
            let grad_colors = Colors::new(&colors, Some(&positions), TileMode::Clamp, Some(cs));
            let sk_grad = SkGradient::new(
                grad_colors,
                Interpolation {
                    in_premul: interpolation::InPremul::Yes,
                    ..Interpolation::default()
                },
            );
            let local =
                skia_safe::Matrix::rotate_deg_pivot(angle.to_degrees(), (center[0], center[1]));
            shaders::sweep_gradient(
                Point::new(center[0], center[1]),
                (0.0, 360.0),
                &sk_grad,
                &local,
            )
        }
        CanvasBrush::Pattern {
            source,
            repeat,
            transform,
        } => {
            let img = textures.get(source.as_ref())?;
            let (tx, ty) = match repeat {
                PatternRepeat::Repeat => (TileMode::Repeat, TileMode::Repeat),
                PatternRepeat::RepeatX => (TileMode::Repeat, TileMode::Decal),
                PatternRepeat::RepeatY => (TileMode::Decal, TileMode::Repeat),
                PatternRepeat::NoRepeat => (TileMode::Decal, TileMode::Decal),
            };
            let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::None);
            let local = matrix_from_affine(*transform);
            img.image().to_shader((tx, ty), sampling, Some(&local))
        }
    }
}

fn build_canvas_paint(
    paint_spec: &CanvasPaint,
    textures: &FxHashMap<std::sync::Arc<str>, GpuImage>,
) -> Option<Paint> {
    if paint_spec.alpha == 0 && paint_spec.composite == CanvasComposite::SourceOver {
        return None;
    }
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_blend_mode(canvas_composite_to_blend(paint_spec.composite));
    match &paint_spec.brush {
        CanvasBrush::Color(rgba) => {
            paint.set_color(srgb_u8_with_alpha(*rgba, paint_spec.alpha));
        }
        other => {
            let shader = build_canvas_brush_shader(other, paint_spec.alpha, textures)?;
            paint.set_shader(shader);
            if matches!(other, CanvasBrush::Pattern { .. }) {
                paint.set_alpha(paint_spec.alpha);
            }
        }
    }
    Some(paint)
}

#[expect(
    clippy::too_many_arguments,
    reason = "replays a Command::Canvas using shared font and image caches"
)]
pub(crate) fn draw_canvas(
    canvas: &Canvas,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    ops: &[CanvasOp],
    isolation: CanvasIsolation,
    fonts: &FontLibrary,
    textures: &FxHashMap<std::sync::Arc<str>, GpuImage>,
    path_cache: &mut SkPathCache,
    text_cache: &mut TextPlaybackCache,
    stats: &mut RenderStats,
    point_scale: f32,
) {
    let Some(outer_rect) = rect_from_array([x, y, width, height]) else {
        return;
    };
    let root_save = canvas.save();
    canvas.clip_rect(outer_rect, ClipOp::Intersect, true);
    if isolation == CanvasIsolation::Isolated {
        let rec = SaveLayerRec::default().bounds(&outer_rect);
        canvas.save_layer(&rec);
        stats.offscreen_passes = stats.offscreen_passes.saturating_add(1);
        stats.passes = stats.passes.saturating_add(1);
    }
    canvas.translate((x, y));

    let mut nested_saves = 0usize;
    for op in ops {
        match op {
            CanvasOp::Save => {
                canvas.save();
                nested_saves += 1;
            }
            CanvasOp::Restore => {
                if nested_saves > 0 {
                    canvas.restore();
                    nested_saves -= 1;
                }
            }
            CanvasOp::Clip { path } => {
                let sk_path = path_cache.get_or_build(path);
                canvas.clip_path(&sk_path, ClipOp::Intersect, true);
            }
            CanvasOp::Fill { path, paint } => {
                if path.verbs.is_empty() {
                    continue;
                }
                if let Some(mut sk_paint) = build_canvas_paint(paint, textures) {
                    sk_paint.set_style(PaintStyle::Fill);
                    let sk_path = path_cache.get_or_build(path);
                    canvas.draw_path(&sk_path, &sk_paint);
                    stats.draws = stats.draws.saturating_add(1);
                }
            }
            CanvasOp::Vector {
                path,
                asset,
                transform,
                paint,
            } => {
                let Some(mut sk_paint) = build_canvas_paint(paint, textures) else {
                    continue;
                };
                sk_paint.set_style(PaintStyle::Fill);
                if !path.verbs.is_empty() {
                    let sk_path = path_cache.get_or_build(path);
                    canvas.draw_path(&sk_path, &sk_paint);
                    stats.draws = stats.draws.saturating_add(1);
                } else if !asset.verbs.is_empty() {
                    canvas.save();
                    canvas.concat(&matrix_from_affine(*transform));
                    let sk_path = path_cache.get_or_build(asset);
                    canvas.draw_path(&sk_path, &sk_paint);
                    canvas.restore();
                    stats.draws = stats.draws.saturating_add(1);
                }
            }
            CanvasOp::SolidRect {
                bounds,
                radius,
                color,
                alpha,
            } => {
                let Some(rect) = rect_from_array(*bounds) else {
                    continue;
                };
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                paint.set_style(PaintStyle::Fill);
                paint.set_color(srgb_u8_with_alpha(*color, *alpha));
                if paint.alpha() == 0 {
                    continue;
                }
                let shape = RectShape::from_corner_shape(rect, *radius, None);
                shape.draw(canvas, &paint);
                stats.draws = stats.draws.saturating_add(1);
            }
            CanvasOp::RectBatch {
                bounds,
                radius,
                color,
                alpha,
            } => {
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                paint.set_style(PaintStyle::Fill);
                paint.set_color(srgb_u8_with_alpha(*color, *alpha));
                if paint.alpha() == 0 {
                    continue;
                }
                let mut drew = false;
                for item in bounds.iter() {
                    if let Some(rect) = rect_from_array(*item) {
                        let shape = RectShape::from_corner_shape(rect, *radius, None);
                        shape.draw(canvas, &paint);
                        drew = true;
                    }
                }
                if drew {
                    stats.draws = stats.draws.saturating_add(1);
                }
            }
            CanvasOp::StrokeSegments {
                points,
                polyline,
                closed,
                width: stroke_width,
                cap,
                join,
                miter_limit,
                dash,
                paint,
            } => {
                if points.len() < 2 || !stroke_width.is_finite() || *stroke_width <= 0.0 {
                    continue;
                }
                let Some(mut sk_paint) = build_canvas_paint(paint, textures) else {
                    continue;
                };
                sk_paint.set_style(PaintStyle::Stroke);
                sk_paint.set_stroke_width(*stroke_width);
                sk_paint.set_stroke_cap(match cap {
                    LineCap::Butt => PaintCap::Butt,
                    LineCap::Round => PaintCap::Round,
                    LineCap::Square => PaintCap::Square,
                });
                sk_paint.set_stroke_join(match join {
                    LineJoin::Miter => PaintJoin::Miter,
                    LineJoin::Round => PaintJoin::Round,
                    LineJoin::Bevel => PaintJoin::Bevel,
                });
                sk_paint.set_stroke_miter(miter_limit.max(1.0));
                if let Some(dash) = dash
                    && dash.on.is_finite()
                    && dash.off.is_finite()
                    && dash.on > 0.0
                    && dash.off >= 0.0
                    && (dash.on + dash.off) > 0.0
                {
                    let offset = if dash.offset.is_finite() {
                        dash.offset
                    } else {
                        0.0
                    };
                    if let Some(effect) = dash_path_effect::new(&[dash.on, dash.off], offset) {
                        let _: &mut Paint = sk_paint.set_path_effect(effect);
                        let _ = size_of::<PathEffect>();
                    }
                }

                let mut pb = PathBuilder::new();
                if *polyline {
                    pb.move_to((points[0][0], points[0][1]));
                    for pt in &points[1..] {
                        pb.line_to((pt[0], pt[1]));
                    }
                    if *closed {
                        pb.close();
                    }
                } else {
                    for pair in points.as_chunks::<2>().0 {
                        pb.move_to((pair[0][0], pair[0][1]));
                        pb.line_to((pair[1][0], pair[1][1]));
                    }
                }
                let sk_path = pb.detach();
                canvas.draw_path(&sk_path, &sk_paint);
                stats.draws = stats.draws.saturating_add(1);
            }
            CanvasOp::Text(text) => {
                draw_canvas_text(
                    canvas,
                    text,
                    fonts,
                    text_cache,
                    textures,
                    stats,
                    point_scale,
                );
            }
            CanvasOp::Image(img) => {
                draw_canvas_image(canvas, img, textures, stats);
            }
            CanvasOp::Clear {
                x: cx,
                y: cy,
                w: cw,
                h: ch,
                ctm,
            } => {
                let Some(rect) = rect_from_array([*cx, *cy, *cw, *ch]) else {
                    continue;
                };
                canvas.save();
                canvas.concat(&matrix_from_affine(*ctm));
                let mut paint = Paint::default();
                paint.set_blend_mode(BlendMode::Clear);
                canvas.draw_rect(rect, &paint);
                canvas.restore();
                stats.draws = stats.draws.saturating_add(1);
            }
        }
    }

    canvas.restore_to_count(root_save);
}

fn draw_canvas_text(
    canvas: &Canvas,
    text: &CanvasTextOp,
    fonts: &FontLibrary,
    text_cache: &mut TextPlaybackCache,
    textures: &FxHashMap<std::sync::Arc<str>, GpuImage>,
    stats: &mut RenderStats,
    point_scale: f32,
) {
    let Some(shaped) = text.shaped.as_deref() else {
        return;
    };
    let Some(mut paint) = build_canvas_paint(&text.paint, textures) else {
        return;
    };
    if let Some(stroke) = text.stroke {
        if !stroke.width.is_finite() || stroke.width <= 0.0 {
            return;
        }
        paint.set_style(PaintStyle::Stroke);
        paint.set_stroke_width(stroke.width);
        paint.set_stroke_cap(match stroke.cap {
            LineCap::Butt => PaintCap::Butt,
            LineCap::Round => PaintCap::Round,
            LineCap::Square => PaintCap::Square,
        });
        paint.set_stroke_join(match stroke.join {
            LineJoin::Miter => PaintJoin::Miter,
            LineJoin::Round => PaintJoin::Round,
            LineJoin::Bevel => PaintJoin::Bevel,
        });
        paint.set_stroke_miter(stroke.miter_limit.max(1.0));
    }
    let compress = if text.compress.is_finite() && text.compress > 0.0 {
        text.compress
    } else {
        1.0
    };
    let squeeze = [
        compress,
        0.0,
        0.0,
        1.0,
        text.anchor_x * (1.0 - compress),
        0.0,
    ];
    canvas.save();
    canvas.concat(&matrix_from_affine(text.ctm));
    canvas.concat(&matrix_from_affine(squeeze));
    canvas.translate((text.x, text.y));
    draw_shaped_paragraph_with_paint(
        canvas,
        shaped,
        fonts,
        text_cache,
        &paint,
        stats,
        point_scale,
    );
    canvas.restore();
}

fn draw_canvas_image(
    canvas: &Canvas,
    op: &CanvasImageOp,
    textures: &FxHashMap<std::sync::Arc<str>, GpuImage>,
    stats: &mut RenderStats,
) {
    let Some(gpu_img) = textures.get(op.source.as_ref()) else {
        return;
    };
    let dst_w = op.w.unwrap_or(gpu_img.width());
    let dst_h = op.h.unwrap_or(gpu_img.height());
    let Some(dst_rect) = rect_from_array([op.x, op.y, dst_w, dst_h]) else {
        return;
    };
    let src_rect = op.src.and_then(|[sx, sy, sw, sh]| {
        if ![sx, sy, sw, sh].into_iter().all(f32::is_finite) || sw <= 0.0 || sh <= 0.0 {
            return None;
        }
        let img_w = gpu_img.width();
        let img_h = gpu_img.height();
        let l = sx.clamp(0.0, img_w);
        let t = sy.clamp(0.0, img_h);
        let r = (sx + sw).clamp(l, img_w);
        let b = (sy + sh).clamp(t, img_h);
        (r > l && b > t).then(|| Rect::from_ltrb(l, t, r, b))
    });
    if op.src.is_some() && src_rect.is_none() {
        return;
    }

    canvas.save();
    canvas.concat(&matrix_from_affine(op.ctm));
    let mut paint = Paint::default();
    paint.set_alpha(op.alpha);
    paint.set_blend_mode(canvas_composite_to_blend(op.composite));
    let filter = if op.smoothing {
        FilterMode::Linear
    } else {
        FilterMode::Nearest
    };
    let sampling = SamplingOptions::new(filter, MipmapMode::None);
    canvas.draw_image_rect_with_sampling_options(
        gpu_img.image(),
        src_rect
            .as_ref()
            .map(|r| (r, skia_safe::canvas::SrcRectConstraint::Fast)),
        dst_rect,
        sampling,
        &paint,
    );
    canvas.restore();
    stats.draws = stats.draws.saturating_add(1);
}

//! Shaped paragraph emission, glyph snapping, and text decoration drawing.

use engine::scene::{ShapedParagraph, SpanPaint, TextDecorationStyle, TextShadow};
use skia_safe::{
    BlurStyle, Canvas, Font, FontHinting, MaskFilter, Matrix, Paint, PaintCap, PaintStyle,
    PathBuilder, Point, Rect, dash_path_effect, font,
};

use crate::RenderStats;
use crate::color::{build_gradient_shader, srgb_u8_to_color};
use crate::fonts::FontLibrary;
use crate::geometry::rect_from_array;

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
    shadow: Option<TextShadow>,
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
        shadow,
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
        None,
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
    shadow: Option<TextShadow>,
    stats: &mut RenderStats,
    point_scale: f32,
) {
    let matrix = canvas.local_to_device_as_3x3();
    let grid = if glyphs_follow_device_grid(&matrix, point_scale) {
        GlyphGrid::Device
    } else {
        GlyphGrid::Local
    };
    emit_shaped(canvas, shaped, fonts, &ink, shadow, stats, grid);
}

fn glyphs_follow_device_grid(matrix: &Matrix, point_scale: f32) -> bool {
    let tolerance = 0.001 * point_scale.abs().max(1.0);
    !matrix.has_perspective()
        && matrix.skew_x().abs() <= 1e-3
        && matrix.skew_y().abs() <= 1e-3
        && (matrix.scale_x() - point_scale).abs() <= tolerance
        && (matrix.scale_y() - point_scale).abs() <= tolerance
}

fn emit_shaped(
    canvas: &Canvas,
    shaped: &ShapedParagraph,
    fonts: &FontLibrary,
    ink: &ParagraphInk<'_>,
    shadow: Option<TextShadow>,
    stats: &mut RenderStats,
    grid: GlyphGrid,
) {
    if let Some(sh) = shadow
        && sh.color[3] > 0
    {
        let mut sh_paint = Paint::default();
        sh_paint.set_anti_alias(true);
        sh_paint.set_color(srgb_u8_to_color(sh.color));
        if sh.blur_sigma.is_finite()
            && sh.blur_sigma > 0.0
            && let Some(filter) = MaskFilter::blur(BlurStyle::Normal, sh.blur_sigma, false)
        {
            sh_paint.set_mask_filter(filter);
        }
        let saved = canvas.save();
        canvas.translate((sh.offset[0], sh.offset[1]));
        for run in &shaped.runs {
            let Some(typeface) = fonts.typeface(&run.face) else {
                continue;
            };
            draw_glyph_run(canvas, typeface, run, &sh_paint, GlyphGrid::Local);
            stats.draws = stats.draws.saturating_add(1);
        }
        canvas.restore_to_count(saved);
    }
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
        let mut owned_paint;
        let paint: &Paint = match ink {
            ParagraphInk::Paint(paint) => {
                if let Some(col) = line.color {
                    owned_paint = (*paint).clone();
                    owned_paint.set_shader(None);
                    owned_paint.set_color(srgb_u8_to_color(col));
                    &owned_paint
                } else {
                    paint
                }
            }
            ParagraphInk::Spans { color, span_paints } => {
                owned_paint = Paint::default();
                owned_paint.set_anti_alias(true);
                if let Some(col) = line.color {
                    owned_paint.set_color(srgb_u8_to_color(col));
                } else {
                    apply_span_paint(
                        &mut owned_paint,
                        line.span_index,
                        line.span_bounds,
                        *color,
                        span_paints,
                    );
                }
                &owned_paint
            }
        };
        draw_decoration_line(canvas, rect, line.style, paint);
        stats.draws = stats.draws.saturating_add(1);
    }
}

fn draw_decoration_line(
    canvas: &Canvas,
    rect: Rect,
    style: TextDecorationStyle,
    base_paint: &Paint,
) {
    let h = rect.height().max(0.5);
    match style {
        TextDecorationStyle::Solid => {
            canvas.draw_rect(rect, base_paint);
        }
        TextDecorationStyle::Double => {
            let gap = (h * 1.4).max(1.5);
            let r1 = Rect::from_xywh(rect.left, rect.top - gap * 0.5, rect.width(), h);
            let r2 = Rect::from_xywh(rect.left, rect.top + gap * 0.5, rect.width(), h);
            canvas.draw_rect(r1, base_paint);
            canvas.draw_rect(r2, base_paint);
        }
        TextDecorationStyle::Dashed => {
            let mut paint = base_paint.clone();
            paint.set_style(PaintStyle::Stroke);
            paint.set_stroke_width(h);
            paint.set_stroke_cap(PaintCap::Butt);
            if let Some(effect) =
                dash_path_effect::new(&[(h * 3.0).max(2.0), (h * 2.0).max(1.5)], 0.0)
            {
                let _: &mut Paint = paint.set_path_effect(effect);
            }
            let cy = rect.center_y();
            canvas.draw_line((rect.left, cy), (rect.right, cy), &paint);
        }
        TextDecorationStyle::Dotted => {
            let mut paint = base_paint.clone();
            paint.set_style(PaintStyle::Stroke);
            paint.set_stroke_width(h);
            paint.set_stroke_cap(PaintCap::Round);
            if let Some(effect) = dash_path_effect::new(&[0.01, (h * 2.0).max(2.0)], 0.0) {
                let _: &mut Paint = paint.set_path_effect(effect);
            }
            let cy = rect.center_y();
            canvas.draw_line((rect.left, cy), (rect.right, cy), &paint);
        }
        TextDecorationStyle::Wavy => {
            let mut paint = base_paint.clone();
            paint.set_style(PaintStyle::Stroke);
            paint.set_stroke_width(h);
            paint.set_stroke_cap(PaintCap::Round);
            let cy = rect.center_y();
            let half_wave = (h * 2.0).max(2.5);
            let amp = (h * 1.3).max(1.5);
            let mut pb = PathBuilder::new();
            pb.move_to((rect.left, cy));
            let mut x = rect.left;
            let mut sign = 1.0_f32;
            while x < rect.right {
                let next_x = (x + half_wave).min(rect.right);
                let frac = (next_x - x) / half_wave;
                let mid_x = (x + next_x) * 0.5;
                pb.quad_to((mid_x, cy + sign * amp * frac), (next_x, cy));
                x = next_x;
                sign = -sign;
            }
            let path = pb.detach();
            canvas.draw_path(&path, &paint);
        }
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

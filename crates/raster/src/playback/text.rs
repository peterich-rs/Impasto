//! Shaped paragraph emission, raster-local typeface & `TextBlob` caching, glyph snapping,
//! and text decoration drawing.

use engine::scene::{
    FontFaceId, ShapedParagraph, ShapedRun, SpanPaint, TextDecorationStyle, TextShadow,
};
use rustc_hash::FxHashMap;
use skia_safe::{
    BlurStyle, Canvas, Font, FontHinting, MaskFilter, Matrix, Paint, PaintCap, PaintStyle,
    PathBuilder, Point, Rect, TextBlob, TextBlobBuilder, Typeface, dash_path_effect, font,
};

use crate::RenderStats;
use crate::color::{build_gradient_shader, srgb_u8_to_color};
use crate::fonts::FontLibrary;
use crate::geometry::rect_from_array;

const MAX_CACHED_TEXT_BLOBS: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TextBlobGridKey {
    /// Unsnapped paragraph-local coordinates (rotated/skewed text and shadow passes).
    Local,
    /// Device-grid snapped positions for integer device translation `(tx, ty)` at `(sx, sy)`.
    DeviceInteger {
        scale_x_bits: u32,
        scale_y_bits: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct TextBlobKey {
    paragraph_id: u64,
    run_index: u32,
    grid: TextBlobGridKey,
}

struct CachedTextBlob {
    stamp: u64,
    blob: TextBlob,
    uniform_y: Option<f32>,
}

/// Raster-thread-local cache eliminating per-run `FontLibrary` mutex locking, per-draw
/// `Vec` allocations, and transient `SkTextBlob` builds during playback.
#[derive(Default)]
pub(crate) struct TextPlaybackCache {
    /// Local mirror of `FontLibrary`'s append-only `FontFaceId -> Typeface` registry.
    faces: FxHashMap<FontFaceId, Typeface>,
    /// Bounded LRU cache of Skia `TextBlob`s keyed by `(paragraph.id, run_index, grid)`.
    blobs: FxHashMap<TextBlobKey, CachedTextBlob>,
    clock: u64,
    /// Reusable scratch buffers for fractional-translation `GlyphGrid::Device` fallback.
    scratch_ids: Vec<u16>,
    scratch_pos: Vec<Point>,
    #[cfg(test)]
    pub(crate) blob_hits: u64,
    #[cfg(test)]
    pub(crate) blob_misses: u64,
}

/// Identity of one shaped run drawn through the playback text cache.
struct DrawnRun<'a> {
    paragraph_id: u64,
    index: usize,
    run: &'a ShapedRun,
}

impl TextPlaybackCache {
    /// Clears cached `TextBlob`s (e.g., on `trim()` or device loss) while keeping small
    /// device-independent `Typeface` handles warm.
    pub(crate) fn clear_blobs(&mut self) {
        self.blobs.clear();
        self.scratch_ids.clear();
        self.scratch_pos.clear();
    }

    fn resolve_typeface(&mut self, fonts: &FontLibrary, face: &FontFaceId) -> Option<Typeface> {
        if let Some(cached) = self.faces.get(face) {
            return Some(cached.clone());
        }
        let resolved = fonts.typeface(face)?;
        self.faces.insert(*face, resolved.clone());
        Some(resolved)
    }

    fn bump_clock(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        if self.clock == 0 {
            for entry in self.blobs.values_mut() {
                entry.stamp = 0;
            }
            self.clock = 1;
        }
        self.clock
    }

    fn evict_if_full(&mut self) {
        if self.blobs.len() < MAX_CACHED_TEXT_BLOBS {
            return;
        }
        let mut stamps: Vec<u64> = self.blobs.values().map(|entry| entry.stamp).collect();
        let keep_from = stamps.len() / 2;
        stamps.select_nth_unstable(keep_from);
        let cutoff = stamps[keep_from];
        self.blobs.retain(|_, entry| entry.stamp >= cutoff);
    }

    fn get_or_build_blob(
        &mut self,
        fonts: &FontLibrary,
        paragraph_id: u64,
        run_index: usize,
        run: &ShapedRun,
        grid_key: TextBlobGridKey,
    ) -> Option<(TextBlob, Option<f32>)> {
        let key = TextBlobKey {
            paragraph_id,
            run_index: u32::try_from(run_index).unwrap_or(u32::MAX),
            grid: grid_key,
        };
        let stamp = self.bump_clock();
        if let Some(entry) = self.blobs.get_mut(&key) {
            entry.stamp = stamp;
            #[cfg(test)]
            {
                self.blob_hits = self.blob_hits.saturating_add(1);
            }
            return Some((entry.blob.clone(), entry.uniform_y));
        }
        #[cfg(test)]
        {
            self.blob_misses = self.blob_misses.saturating_add(1);
        }
        let typeface = self.resolve_typeface(fonts, &run.face)?;
        let sk_font = build_sk_font(typeface, run);
        let mut builder = TextBlobBuilder::new();
        let (glyph_buf, pos_buf) = builder.alloc_run_pos(&sk_font, run.glyphs.len(), None);
        let uniform_y = run_uniform_y(run);
        match grid_key {
            TextBlobGridKey::Local => {
                for (idx, glyph) in run.glyphs.iter().enumerate() {
                    glyph_buf[idx] = glyph.id;
                    pos_buf[idx] = Point::new(glyph.x, glyph.y);
                }
            }
            TextBlobGridKey::DeviceInteger {
                scale_x_bits,
                scale_y_bits,
            } => {
                // For any integer device translation (tx, ty), `snap_device_glyph` produces
                // local coordinates identical to tx = 0, ty = 0.
                let zero_tx_matrix =
                    Matrix::scale((f32::from_bits(scale_x_bits), f32::from_bits(scale_y_bits)));
                for (idx, glyph) in run.glyphs.iter().enumerate() {
                    glyph_buf[idx] = glyph.id;
                    pos_buf[idx] = snap_device_glyph(&zero_tx_matrix, glyph.x, glyph.y);
                }
            }
        }
        let blob = builder.make()?;
        self.evict_if_full();
        self.blobs.insert(
            key,
            CachedTextBlob {
                stamp,
                blob: blob.clone(),
                uniform_y,
            },
        );
        Some((blob, uniform_y))
    }

    fn draw_run(
        &mut self,
        canvas: &Canvas,
        fonts: &FontLibrary,
        drawn: DrawnRun<'_>,
        paint: &Paint,
        grid: GlyphGrid,
    ) -> bool {
        let DrawnRun {
            paragraph_id,
            index: run_index,
            run,
        } = drawn;
        if run.glyphs.is_empty() {
            return false;
        }
        match grid {
            GlyphGrid::Local => {
                let Some((blob, _)) = self.get_or_build_blob(
                    fonts,
                    paragraph_id,
                    run_index,
                    run,
                    TextBlobGridKey::Local,
                ) else {
                    return false;
                };
                canvas.draw_text_blob(&blob, (0.0, 0.0), paint);
                return true;
            }
            GlyphGrid::Device {
                matrix,
                tx_integer: true,
                ty_integer: true,
            } => {
                let grid_key = TextBlobGridKey::DeviceInteger {
                    scale_x_bits: matrix.scale_x().to_bits(),
                    scale_y_bits: matrix.scale_y().to_bits(),
                };
                let Some((blob, _)) =
                    self.get_or_build_blob(fonts, paragraph_id, run_index, run, grid_key)
                else {
                    return false;
                };
                canvas.draw_text_blob(&blob, (0.0, 0.0), paint);
                return true;
            }
            GlyphGrid::Device {
                matrix,
                tx_integer: true,
                ty_integer: false,
            } => {
                let sy = matrix.scale_y();
                let ty = matrix.translate_y();
                // Pre-check uniform baseline before cache lookup so multi-baseline runs
                // never pollute `blobs` with an unusable `DeviceInteger` entry.
                if sy != 0.0 && ty.is_finite() && run_uniform_y(run).is_some() {
                    let grid_key = TextBlobGridKey::DeviceInteger {
                        scale_x_bits: matrix.scale_x().to_bits(),
                        scale_y_bits: sy.to_bits(),
                    };
                    let Some((blob, uniform_y)) =
                        self.get_or_build_blob(fonts, paragraph_id, run_index, run, grid_key)
                    else {
                        return false;
                    };
                    if let Some(y0) = uniform_y {
                        let snapped_with_ty = (sy * y0 + ty + 0.5).floor();
                        let snapped_zero_ty = (sy * y0 + 0.5).floor();
                        let dy_local = (snapped_with_ty - ty - snapped_zero_ty) / sy;
                        if dy_local.is_finite() {
                            canvas.draw_text_blob(&blob, (0.0, dy_local), paint);
                            return true;
                        }
                    }
                }
            }
            GlyphGrid::Device {
                tx_integer: false, ..
            } => {}
        }
        let GlyphGrid::Device { matrix, .. } = grid else {
            return false;
        };
        let Some(typeface) = self.resolve_typeface(fonts, &run.face) else {
            return false;
        };
        let sk_font = build_sk_font(typeface, run);
        self.scratch_ids.clear();
        self.scratch_pos.clear();
        self.scratch_ids.reserve(run.glyphs.len());
        self.scratch_pos.reserve(run.glyphs.len());
        for glyph in &run.glyphs {
            self.scratch_ids.push(glyph.id);
            self.scratch_pos
                .push(snap_device_glyph(&matrix, glyph.x, glyph.y));
        }
        canvas.draw_glyphs_at(
            &self.scratch_ids,
            self.scratch_pos.as_slice(),
            (0.0, 0.0),
            &sk_font,
            paint,
        );
        true
    }
}

fn run_uniform_y(run: &ShapedRun) -> Option<f32> {
    let first_bits = run.glyphs.first()?.y.to_bits();
    run.glyphs
        .iter()
        .all(|glyph| glyph.y.to_bits() == first_bits)
        .then(|| f32::from_bits(first_bits))
}

fn is_integer_coord(value: f32) -> bool {
    value.is_finite() && (value - value.round()).abs() <= 1e-4
}

fn build_sk_font(typeface: Typeface, run: &ShapedRun) -> Font {
    let mut sk_font = Font::from_typeface(typeface, run.font_size);
    sk_font.set_embolden(run.embolden);
    sk_font.set_subpixel(true);
    sk_font.set_edging(font::Edging::AntiAlias);
    // FreeType hinting does not match the previous swash masks.
    sk_font.set_hinting(FontHinting::None);
    if let Some(deg) = run.skew_degrees {
        sk_font.set_skew_x(-deg.to_radians().tan());
    }
    sk_font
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
    text_cache: &mut TextPlaybackCache,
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
        text_cache,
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
    text_cache: &mut TextPlaybackCache,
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
        text_cache,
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
    Device {
        matrix: Matrix,
        tx_integer: bool,
        ty_integer: bool,
    },
    /// Rotated or non-uniform text, rasterized before the CTM is applied.
    Local,
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal paragraph paint helper passes ink, cache, and metrics"
)]
fn paint_shaped(
    canvas: &Canvas,
    shaped: &ShapedParagraph,
    fonts: &FontLibrary,
    text_cache: &mut TextPlaybackCache,
    ink: ParagraphInk<'_>,
    shadow: Option<TextShadow>,
    stats: &mut RenderStats,
    point_scale: f32,
) {
    let matrix = canvas.local_to_device_as_3x3();
    let grid = if glyphs_follow_device_grid(&matrix, point_scale) {
        GlyphGrid::Device {
            matrix,
            tx_integer: is_integer_coord(matrix.translate_x()),
            ty_integer: is_integer_coord(matrix.translate_y()),
        }
    } else {
        GlyphGrid::Local
    };
    emit_shaped(canvas, shaped, fonts, text_cache, &ink, shadow, stats, grid);
}

fn glyphs_follow_device_grid(matrix: &Matrix, point_scale: f32) -> bool {
    let tolerance = 0.001 * point_scale.abs().max(1.0);
    !matrix.has_perspective()
        && matrix.skew_x().abs() <= 1e-3
        && matrix.skew_y().abs() <= 1e-3
        && (matrix.scale_x() - point_scale).abs() <= tolerance
        && (matrix.scale_y() - point_scale).abs() <= tolerance
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal emission helper iterates shadow, glyph runs, and decorations"
)]
fn emit_shaped(
    canvas: &Canvas,
    shaped: &ShapedParagraph,
    fonts: &FontLibrary,
    text_cache: &mut TextPlaybackCache,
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
        for (run_index, run) in shaped.runs.iter().enumerate() {
            if text_cache.draw_run(
                canvas,
                fonts,
                DrawnRun {
                    paragraph_id: shaped.id,
                    index: run_index,
                    run,
                },
                &sh_paint,
                GlyphGrid::Local,
            ) {
                stats.draws = stats.draws.saturating_add(1);
            }
        }
        canvas.restore_to_count(saved);
    }
    for (run_index, run) in shaped.runs.iter().enumerate() {
        match ink {
            ParagraphInk::Paint(paint) => {
                if text_cache.draw_run(
                    canvas,
                    fonts,
                    DrawnRun {
                        paragraph_id: shaped.id,
                        index: run_index,
                        run,
                    },
                    paint,
                    grid,
                ) {
                    stats.draws = stats.draws.saturating_add(1);
                }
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
                if text_cache.draw_run(
                    canvas,
                    fonts,
                    DrawnRun {
                        paragraph_id: shaped.id,
                        index: run_index,
                        run,
                    },
                    &paint,
                    grid,
                ) {
                    stats.draws = stats.draws.saturating_add(1);
                }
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use engine::scene::{PositionedGlyph, ShapedParagraph, ShapedRun, TextStyle};
    use engine::text::{Shaper as _, metrics_key};
    use skia_safe::{Color, ColorType, ImageInfo, Paint, Point, surfaces};

    use super::{TextPlaybackCache, build_sk_font, draw_shaped_paragraph, snap_device_glyph};
    use crate::color::srgb_u8_to_color;
    use crate::{DEFAULT_SANS_FONT, FontLibrary, RenderStats, SkiaShaper};

    fn make_shaper_and_paragraph(text: &str) -> (FontLibrary, Arc<ShapedParagraph>) {
        let fonts = FontLibrary::new();
        let mut shaper = SkiaShaper::new(fonts.clone());
        assert!(shaper.register_shared("Sans", Arc::from(DEFAULT_SANS_FONT)));
        let style = TextStyle {
            family: Some("Sans".to_owned()),
            ..TextStyle::default()
        };
        let key = metrics_key(Arc::from(text), Arc::new(style), &[], 14.0, 240.0);
        let Some(shaped) = shaper.metrics(&key).shaped.clone() else {
            panic!("expected shaped paragraph");
        };
        (fonts, shaped)
    }

    fn read_pixels(surf: &mut skia_safe::Surface) -> Vec<u8> {
        let info = ImageInfo::new(
            (surf.width(), surf.height()),
            ColorType::RGBA8888,
            skia_safe::AlphaType::Premul,
            None,
        );
        let row_bytes = surf.width() as usize * 4;
        let mut buf = vec![0u8; row_bytes * surf.height() as usize];
        assert!(surf.read_pixels(&info, &mut buf, row_bytes, (0, 0)));
        buf
    }

    fn render_reference_glyphs(
        fonts: &FontLibrary,
        shaped: &ShapedParagraph,
        size: (i32, i32),
        scale: f32,
        offset: (f32, f32),
        color: [u8; 4],
    ) -> Vec<u8> {
        let Some(mut surf) = surfaces::raster_n32_premul(size) else {
            panic!("reference surface");
        };
        let canvas = surf.canvas();
        canvas.clear(Color::TRANSPARENT);
        canvas.scale((scale, scale));
        canvas.translate(offset);
        let matrix = canvas.local_to_device_as_3x3();
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(srgb_u8_to_color(color));
        for run in &shaped.runs {
            let typeface = fonts.typeface(&run.face).expect("typeface");
            let sk_font = build_sk_font(typeface, run);
            let ids: Vec<u16> = run.glyphs.iter().map(|g| g.id).collect();
            let pos: Vec<Point> = run
                .glyphs
                .iter()
                .map(|g| snap_device_glyph(&matrix, g.x, g.y))
                .collect();
            canvas.draw_glyphs_at(&ids, pos.as_slice(), (0.0, 0.0), &sk_font, &paint);
        }
        read_pixels(&mut surf)
    }

    fn max_channel_diff(a: &[u8], b: &[u8]) -> (u8, usize) {
        assert_eq!(a.len(), b.len());
        let mut max_diff = 0u8;
        let mut diff_bytes = 0usize;
        for (&x, &y) in a.iter().zip(b.iter()) {
            let d = x.abs_diff(y);
            if d > 0 {
                diff_bytes += 1;
                max_diff = max_diff.max(d);
            }
        }
        (max_diff, diff_bytes)
    }

    #[test]
    fn text_blob_cache_hits_across_integer_translations_and_skips_fractional() {
        let (fonts, shaped) = make_shaper_and_paragraph("Hello Impasto");
        let Some(mut surf) = surfaces::raster_n32_premul((240, 80)) else {
            panic!("surface");
        };
        let mut cache = TextPlaybackCache::default();
        let mut stats = RenderStats::default();

        // First integer draw: builds TextBlob (miss).
        surf.canvas().clear(Color::TRANSPARENT);
        draw_shaped_paragraph(
            surf.canvas(),
            10.0,
            12.0,
            &shaped,
            &fonts,
            &mut cache,
            [255, 255, 255, 255],
            &[],
            None,
            &mut stats,
            1.0,
        );
        assert_eq!(cache.blob_misses, 1);
        assert_eq!(cache.blob_hits, 0);

        // Second integer draw at a DIFFERENT integer (x, y): must reuse the same cached TextBlob!
        draw_shaped_paragraph(
            surf.canvas(),
            42.0,
            28.0,
            &shaped,
            &fonts,
            &mut cache,
            [255, 255, 255, 255],
            &[],
            None,
            &mut stats,
            1.0,
        );
        assert_eq!(cache.blob_misses, 1);
        assert_eq!(cache.blob_hits, 1);

        // Fractional horizontal translation uses scratch fallback without polluting TextBlob cache.
        draw_shaped_paragraph(
            surf.canvas(),
            10.35,
            12.25,
            &shaped,
            &fonts,
            &mut cache,
            [255, 255, 255, 255],
            &[],
            None,
            &mut stats,
            1.0,
        );
        assert_eq!(cache.blob_misses, 1);
        assert_eq!(cache.blob_hits, 1);
    }

    #[test]
    fn vertical_fractional_scroll_hits_text_blob_cache_and_matches_pixel_exact() {
        let (fonts, shaped) = make_shaper_and_paragraph("Impasto 123,456.78 (+4.25%)");
        let color = [235, 240, 248, 255];
        let device_tys = [
            -12.73_f32, -0.5, -0.25, 0.0, 0.25, 0.5, 0.4999, 0.5001, 0.99,
        ];
        let scales = [1.0_f32, 1.5, 2.0, 3.0];

        for scale in scales {
            let mut cache = TextPlaybackCache::default();
            let mut stats = RenderStats::default();
            let width = 760;
            let height = 220;
            // Base local Y chosen so even negative device ty = -12.73 stays visible inside surface.
            let base_y_device = 32.0_f32 * scale;
            let tx_local = 12.0_f32;
            assert!(
                (tx_local * scale - (tx_local * scale).round()).abs() <= 1e-4,
                "tx must be integer in device space"
            );

            for (idx, ty_delta) in device_tys.iter().enumerate() {
                let ty_local = (base_y_device + *ty_delta) / scale;
                let Some(mut surf) = surfaces::raster_n32_premul((width, height)) else {
                    panic!("surface");
                };
                surf.canvas().clear(Color::TRANSPARENT);
                surf.canvas().scale((scale, scale));
                draw_shaped_paragraph(
                    surf.canvas(),
                    tx_local,
                    ty_local,
                    &shaped,
                    &fonts,
                    &mut cache,
                    color,
                    &[],
                    None,
                    &mut stats,
                    scale,
                );
                let actual = read_pixels(&mut surf);
                let expected = render_reference_glyphs(
                    &fonts,
                    &shaped,
                    (width, height),
                    scale,
                    (tx_local, ty_local),
                    color,
                );
                let (max_diff, diff_bytes) = max_channel_diff(&actual, &expected);
                assert_eq!(
                    diff_bytes, 0,
                    "pixel mismatch at scale={scale}, ty_delta={ty_delta}, idx={idx}: max_diff={max_diff}, diff_bytes={diff_bytes}"
                );
            }

            assert_eq!(
                cache.blob_misses, 1,
                "expected exactly 1 blob miss per scale={scale}"
            );
            assert_eq!(
                cache.blob_hits,
                (device_tys.len() - 1) as u64,
                "expected all remaining vertical offsets to hit blob cache at scale={scale}"
            );
        }
    }

    #[test]
    fn multi_baseline_run_falls_back_on_fractional_y_pixel_exact() {
        let (fonts, base) = make_shaper_and_paragraph("AB");
        let base_run = base.runs.first().expect("run");
        assert!(base_run.glyphs.len() >= 2);
        let mut glyphs = base_run.glyphs.clone();
        // Shift second glyph onto a distinct baseline so `uniform_y` is None.
        glyphs[1] = PositionedGlyph {
            y: glyphs[0].y + 4.25,
            ..glyphs[1]
        };
        let multi = ShapedParagraph {
            id: base.id.wrapping_add(1),
            runs: Box::from([ShapedRun {
                glyphs,
                ..base_run.clone()
            }]),
            decorations: Box::from([]),
            size: base.size,
            ink_bounds: base.ink_bounds,
        };
        let color = [255, 255, 255, 255];
        let mut cache = TextPlaybackCache::default();
        let mut stats = RenderStats::default();
        let (width, height) = (160, 120);
        let scale = 1.5_f32;
        let tx_local = 10.0_f32;
        let ty_local = 20.35_f32;

        let Some(mut surf) = surfaces::raster_n32_premul((width, height)) else {
            panic!("surface");
        };
        surf.canvas().clear(Color::TRANSPARENT);
        surf.canvas().scale((scale, scale));
        draw_shaped_paragraph(
            surf.canvas(),
            tx_local,
            ty_local,
            &multi,
            &fonts,
            &mut cache,
            color,
            &[],
            None,
            &mut stats,
            scale,
        );
        let actual = read_pixels(&mut surf);
        let expected = render_reference_glyphs(
            &fonts,
            &multi,
            (width, height),
            scale,
            (tx_local, ty_local),
            color,
        );
        let (max_diff, diff_bytes) = max_channel_diff(&actual, &expected);
        assert_eq!(
            diff_bytes, 0,
            "multi-baseline fallback mismatch: max_diff={max_diff}, diff_bytes={diff_bytes}"
        );
        assert_eq!(cache.blob_misses, 0);
        assert_eq!(cache.blob_hits, 0);
    }

    #[test]
    fn horizontal_fractional_tx_still_falls_back() {
        let (fonts, shaped) = make_shaper_and_paragraph("Impasto");
        let color = [255, 255, 255, 255];
        let mut cache = TextPlaybackCache::default();
        let mut stats = RenderStats::default();
        let (width, height) = (200, 80);

        for tx in [10.25_f32, 10.5, 10.75] {
            let Some(mut surf) = surfaces::raster_n32_premul((width, height)) else {
                panic!("surface");
            };
            surf.canvas().clear(Color::TRANSPARENT);
            draw_shaped_paragraph(
                surf.canvas(),
                tx,
                12.0,
                &shaped,
                &fonts,
                &mut cache,
                color,
                &[],
                None,
                &mut stats,
                1.0,
            );
            let actual = read_pixels(&mut surf);
            let expected =
                render_reference_glyphs(&fonts, &shaped, (width, height), 1.0, (tx, 12.0), color);
            let (max_diff, diff_bytes) = max_channel_diff(&actual, &expected);
            assert_eq!(
                diff_bytes, 0,
                "horizontal fractional tx={tx} mismatch: max_diff={max_diff}, diff_bytes={diff_bytes}"
            );
        }
        assert_eq!(cache.blob_misses, 0);
        assert_eq!(cache.blob_hits, 0);
    }
}

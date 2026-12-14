//! Turn a recording into an immutable [`crate::scene::CanvasList`].

use std::mem::{size_of, size_of_val};
use std::sync::Arc;

use crate::scene::{
    CanvasBrush, CanvasComposite, CanvasImageOp, CanvasImageRef, CanvasIsolation, CanvasList,
    CanvasOp, CanvasPaint, CanvasPath, CanvasTextOp, ColorStop as ProtoStop, DashPattern, LineJoin,
    PathVerb, TextStrokeStyle,
};
use kurbo::{Affine, BezPath, CubicBez, ParamCurve, PathEl, Point, QuadBez, Shape};

use super::paint::{GradientKind, PaintSource, text_unavailable};
use super::path::{FillRule, closed_for_fill, stroke_outline, transform_path};
use super::record::{self, Deadline, RecOp, Recording, TextAlign, TextBaseline};
use super::text::flatten_text;
use super::{CURVE_PIXELS, CanvasError, MAX_OPS, MAX_RECORD_BYTES, MAX_SEGMENTS, narrow};

pub fn prepare(
    mut recording: Recording,
    shaper: &mut dyn crate::text::Shaper,
    deadline: &Deadline,
) -> Result<CanvasList, CanvasError> {
    prepare_recording(&mut recording, shaper, deadline)
}

pub(super) fn prepare_recording(
    recording: &mut Recording,
    shaper: &mut dyn crate::text::Shaper,
    deadline: &Deadline,
) -> Result<CanvasList, CanvasError> {
    let list = build(recording, shaper, deadline)?;
    recording.release_charge();
    recording.budget.track(&list)?;
    Ok(list)
}

fn build(
    recording: &Recording,
    shaper: &mut dyn crate::text::Shaper,
    deadline: &Deadline,
) -> Result<CanvasList, CanvasError> {
    deadline.check()?;
    let tolerance = tolerance(recording.pixel_ratio);
    let mut ops = Vec::new();
    let mut images = Vec::new();
    let mut isolated = false;
    let mut segments = 0_usize;
    for op in &recording.ops {
        deadline.check()?;
        if ops.len() >= MAX_OPS {
            return Err(CanvasError::limit("prepare"));
        }
        match op {
            RecOp::Save => ops.push(CanvasOp::Save),
            RecOp::Restore => ops.push(CanvasOp::Restore),
            RecOp::Clip {
                path,
                fill,
                cache_key,
            } => {
                let mut path = path_of(&closed_for_fill(path), *fill, &mut segments)?
                    .unwrap_or_else(|| CanvasPath {
                        verbs: Arc::from([]),
                        fill: protocol_fill(*fill),
                        cache_key: 0,
                    });
                path.cache_key = *cache_key;
                ops.push(CanvasOp::Clip { path });
            }
            RecOp::Fill {
                path,
                asset_space,
                fill,
                cache_key,
                paint,
                alpha,
                composite,
                ctm,
            } => {
                if composite.reads_destination() {
                    isolated = true;
                }
                if let PaintSource::Pattern(pattern) = paint {
                    note_image(&mut images, &pattern.source);
                }
                let Some(paint) = paint_of(paint, *alpha, *composite, *ctm) else {
                    continue;
                };
                ops.extend(filled_path(
                    &closed_for_fill(path),
                    *fill,
                    *cache_key,
                    paint,
                    asset_space.then_some(*ctm),
                    &mut segments,
                )?);
            }
            RecOp::SolidRect {
                rect,
                radius,
                color,
                alpha,
            } => {
                if let (Some(x), Some(y), Some(w), Some(h), Some(radius)) = (
                    narrow(rect.x0),
                    narrow(rect.y0),
                    narrow(rect.width()),
                    narrow(rect.height()),
                    narrow(*radius),
                ) {
                    ops.push(CanvasOp::SolidRect {
                        bounds: [x, y, w, h],
                        radius,
                        color: *color,
                        alpha: super::paint::alpha_byte(*alpha),
                    });
                }
            }
            RecOp::RectBatch {
                bounds,
                color,
                alpha,
            } => {
                if !bounds.is_empty() {
                    ops.push(CanvasOp::RectBatch {
                        bounds: Arc::clone(bounds),
                        radius: 0.0,
                        color: *color,
                        alpha: *alpha,
                    });
                }
            }
            RecOp::Stroke {
                path,
                asset_space,
                style,
                paint,
                alpha,
                composite,
                ctm,
            } => {
                if composite.reads_destination() {
                    isolated = true;
                }
                if let PaintSource::Pattern(pattern) = paint {
                    note_image(&mut images, &pattern.source);
                }
                let Some(paint) = paint_of(paint, *alpha, *composite, *ctm) else {
                    continue;
                };
                if !asset_space
                    && let Some(fast) =
                        stroke_segments(path, *ctm, style, &paint, tolerance, deadline)?
                {
                    if ops.len().saturating_add(fast.len()) > MAX_OPS {
                        return Err(CanvasError::limit("prepare"));
                    }
                    segments = fast.iter().fold(segments, |total, op| {
                        let CanvasOp::StrokeSegments { points, .. } = op else {
                            return total;
                        };
                        total.saturating_add(points.len())
                    });
                    if segments > MAX_SEGMENTS {
                        return Err(CanvasError::limit("prepare"));
                    }
                    ops.extend(fast);
                    continue;
                }
                let outline = if *asset_space && super::path::invertible(*ctm).is_some() {
                    let bounds = path.bounding_box();
                    let asset_tolerance = bounds.width().max(bounds.height()) / 512.0;
                    stroke_outline(path, Affine::IDENTITY, style, asset_tolerance, deadline)?
                } else if *asset_space {
                    continue;
                } else {
                    stroke_outline(path, *ctm, style, tolerance, deadline)?
                };
                ops.extend(filled_path(
                    &outline,
                    FillRule::NonZero,
                    0,
                    paint,
                    asset_space.then_some(*ctm),
                    &mut segments,
                )?);
            }
            RecOp::Clear { x, y, w, h, ctm } => {
                isolated = true;
                if let Some(op) = clear_of(*x, *y, *w, *h, *ctm) {
                    ops.push(op);
                }
            }
            RecOp::Text {
                text,
                x,
                y,
                max_width,
                align,
                baseline,
                direction_rtl,
                font,
                paint,
                stroke,
                alpha,
                composite,
                ctm,
            } => {
                if composite.reads_destination() {
                    isolated = true;
                }
                if let PaintSource::Pattern(pattern) = paint {
                    note_image(&mut images, &pattern.source);
                }
                if let Some(op) = text_of(
                    text,
                    *x,
                    *y,
                    *max_width,
                    *align,
                    *baseline,
                    *direction_rtl,
                    font,
                    paint,
                    stroke.as_ref(),
                    *alpha,
                    *composite,
                    *ctm,
                    shaper,
                )? {
                    ops.push(CanvasOp::Text(op));
                }
            }
            RecOp::Image {
                source,
                src,
                x,
                y,
                w,
                h,
                smoothing,
                alpha,
                composite,
                ctm,
            } => {
                if composite.reads_destination() {
                    isolated = true;
                }
                if let Some(op) = image_of(
                    source, *src, *x, *y, *w, *h, *smoothing, *alpha, *composite, *ctm,
                ) {
                    note_image(&mut images, &op.source);
                    ops.push(CanvasOp::Image(op));
                }
            }
        }
    }
    if ops.len() > MAX_OPS || segments > MAX_SEGMENTS {
        return Err(CanvasError::limit("prepare"));
    }
    let images: Box<[CanvasImageRef]> = images.into();
    let ops: Box<[CanvasOp]> = ops.into();
    let bytes = list_bytes(&ops, &images);
    if bytes > MAX_RECORD_BYTES {
        return Err(CanvasError::limit("prepare"));
    }
    Ok(CanvasList {
        body: Arc::new(crate::scene::CanvasBody {
            ops,
            images,
            isolation: if isolated {
                CanvasIsolation::Isolated
            } else {
                CanvasIsolation::Shared
            },
            bytes,
        }),
    })
}

fn filled_path(
    path: &BezPath,
    rule: FillRule,
    cache_key: u64,
    paint: CanvasPaint,
    asset_transform: Option<Affine>,
    segments: &mut usize,
) -> Result<Option<CanvasOp>, CanvasError> {
    if let Some(ctm) = asset_transform {
        let Some(mapped) = path_of(&transform_path(&ctm, path), rule, segments)? else {
            return Ok(None);
        };
        if path.elements().len() <= 128
            && let [Some(a), Some(b), Some(c), Some(d), Some(x), Some(y)] =
                ctm.as_coeffs().map(narrow)
            && let Some(mut asset) = path_of(path, rule, segments)?
        {
            asset.cache_key = cache_key;
            return Ok(Some(CanvasOp::Vector {
                path: mapped,
                asset,
                transform: [a, b, c, d, x, y],
                paint,
            }));
        }
        return Ok(Some(CanvasOp::Fill {
            path: mapped,
            paint,
        }));
    }
    Ok(path_of(path, rule, segments)?.map(|mut path| {
        path.cache_key = cache_key;
        CanvasOp::Fill { path, paint }
    }))
}

pub(crate) fn path_to_scene(path: &super::Path2D, fill: FillRule) -> Option<CanvasPath> {
    let mut segments = 0_usize;
    let mut scene = path_of(path.path(), fill, &mut segments).ok()??;
    scene.cache_key = path.cache_key();
    Some(scene)
}

fn path_of(
    path: &BezPath,
    fill: FillRule,
    segments: &mut usize,
) -> Result<Option<CanvasPath>, CanvasError> {
    if path.is_empty() {
        return Ok(None);
    }
    let mut verbs = Vec::new();
    for element in path.elements() {
        if *segments >= MAX_SEGMENTS {
            return Err(CanvasError::limit("prepare"));
        }
        let Some(verb) = verb_of(*element) else {
            return Ok(None);
        };
        verbs.push(verb);
        *segments = segments.saturating_add(1);
    }
    if verbs.is_empty() {
        return Ok(None);
    }
    Ok(Some(CanvasPath {
        verbs: Arc::from(verbs),
        fill: protocol_fill(fill),
        cache_key: 0,
    }))
}

fn protocol_fill(fill: FillRule) -> crate::scene::FillRule {
    match fill {
        FillRule::NonZero => crate::scene::FillRule::NonZero,
        FillRule::EvenOdd => crate::scene::FillRule::EvenOdd,
    }
}

#[doc(hidden)]
pub fn verb_of(element: PathEl) -> Option<PathVerb> {
    match element {
        PathEl::MoveTo(point) => Some(PathVerb::Move(narrow(point.x)?, narrow(point.y)?)),
        PathEl::LineTo(point) => Some(PathVerb::Line(narrow(point.x)?, narrow(point.y)?)),
        PathEl::QuadTo(control, point) => Some(PathVerb::Quad(
            narrow(control.x)?,
            narrow(control.y)?,
            narrow(point.x)?,
            narrow(point.y)?,
        )),
        PathEl::CurveTo(c1, c2, point) => Some(PathVerb::Cubic(
            narrow(c1.x)?,
            narrow(c1.y)?,
            narrow(c2.x)?,
            narrow(c2.y)?,
            narrow(point.x)?,
            narrow(point.y)?,
        )),
        PathEl::ClosePath => Some(PathVerb::Close),
    }
}

fn paint_of(
    source: &PaintSource,
    alpha: f64,
    composite: CanvasComposite,
    ctm: Affine,
) -> Option<CanvasPaint> {
    let brush = match source {
        PaintSource::Color(color) => CanvasBrush::Color(*color),
        PaintSource::Gradient(gradient) => {
            if gradient.stops.is_empty() {
                CanvasBrush::Color([0, 0, 0, 0])
            } else {
                brush_gradient(gradient, ctm)?
            }
        }
        PaintSource::Pattern(pattern) => CanvasBrush::Pattern {
            source: Arc::clone(&pattern.source),
            repeat: pattern.repeat,
            transform: narrow_affine(ctm * pattern.transform)?,
        },
    };
    Some(CanvasPaint {
        brush,
        alpha: record::alpha_of(alpha),
        composite,
    })
}

fn brush_gradient(gradient: &super::paint::GradientSnap, ctm: Affine) -> Option<CanvasBrush> {
    let stops = proto_stops(&gradient.stops)?;
    match gradient.kind {
        GradientKind::Linear { x0, y0, x1, y1 } => {
            let start = ctm * Point::new(x0, y0);
            let end = ctm * Point::new(x1, y1);
            if (start - end).hypot() < 1.0e-6 {
                return None;
            }
            Some(CanvasBrush::Linear {
                start: [narrow(start.x)?, narrow(start.y)?],
                end: [narrow(end.x)?, narrow(end.y)?],
                stops,
            })
        }
        GradientKind::Radial {
            x0,
            y0,
            r0,
            x1,
            y1,
            r1,
        } => {
            let start = ctm * Point::new(x0, y0);
            let end = ctm * Point::new(x1, y1);
            let scale = average_scale(ctm);
            let start_radius = r0 * scale;
            let end_radius = r1 * scale;
            if (start - end).hypot() < 1.0e-6 && (start_radius - end_radius).abs() < 1.0e-6 {
                return None;
            }
            Some(CanvasBrush::Radial {
                start: [narrow(start.x)?, narrow(start.y)?],
                start_radius: narrow(start_radius)?,
                end: [narrow(end.x)?, narrow(end.y)?],
                end_radius: narrow(end_radius)?,
                stops,
            })
        }
        GradientKind::Conic { angle, x, y } => {
            let center = ctm * Point::new(x, y);
            let coeffs = ctm.as_coeffs();
            let rotation = coeffs[1].atan2(coeffs[0]);
            Some(CanvasBrush::Conic {
                center: [narrow(center.x)?, narrow(center.y)?],
                angle: narrow(angle + rotation)?,
                stops,
            })
        }
    }
}

fn proto_stops(stops: &[super::paint::ColorStop]) -> Option<Arc<[ProtoStop]>> {
    let mut out = Vec::with_capacity(stops.len());
    for stop in stops {
        out.push(ProtoStop::srgb(narrow(stop.offset)?, stop.color));
    }
    Some(Arc::from(out))
}

fn clear_of(x: f64, y: f64, w: f64, h: f64, ctm: Affine) -> Option<CanvasOp> {
    Some(CanvasOp::Clear {
        x: narrow(x)?,
        y: narrow(y)?,
        w: narrow(w)?,
        h: narrow(h)?,
        ctm: narrow_affine(ctm)?,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "one recorded text op is unpacked so prepare can resolve metrics without cloning the string"
)]
fn text_of(
    text: &str,
    x: f64,
    y: f64,
    max_width: Option<f64>,
    align: TextAlign,
    baseline: TextBaseline,
    direction_rtl: bool,
    font: &super::text::CanvasFont,
    paint: &PaintSource,
    stroke: Option<&record::StrokeSnap>,
    alpha: f64,
    composite: CanvasComposite,
    ctm: Affine,
    shaper: &mut dyn crate::text::Shaper,
) -> Result<Option<CanvasTextOp>, CanvasError> {
    let flat = flatten_text(text);
    if flat.is_empty() {
        return Ok(None);
    }
    let stroke_style = match stroke {
        None => None,
        Some(snap) => {
            let Some(width) = narrow(snap.width).filter(|w| *w > 0.0) else {
                return Ok(None);
            };
            let miter_limit = narrow(snap.miter_limit).unwrap_or(10.0).max(1.0);
            Some(TextStrokeStyle {
                width,
                cap: snap.cap,
                join: snap.join,
                miter_limit,
            })
        }
    };
    let style = font.text_style(direction_rtl);
    let Some(font_size) = narrow(font.size).filter(|size| *size > 0.0) else {
        return Ok(None);
    };
    let api = if stroke_style.is_some() {
        "strokeText"
    } else {
        "fillText"
    };
    // One unbreakable layout serves the anchor, the font box, and the glyphs.
    let layout = shaper
        .shape_canvas(&flat, &style, font_size)
        .ok_or_else(|| text_unavailable(api))?;
    let metrics = layout.metrics;
    let width = f64::from(metrics.width);
    let ascent = f64::from(metrics.ascent);
    let descent = f64::from(metrics.descent);
    let mut compress = 1.0;
    if let Some(limit) = max_width.filter(|limit| *limit > 0.0)
        && width > limit
        && width > 0.0
    {
        compress = limit / width;
    }
    let anchor_x = x;
    let left = match resolved_align(align, direction_rtl) {
        TextAlign::Left | TextAlign::Start => anchor_x,
        TextAlign::Center => anchor_x - width * 0.5,
        TextAlign::Right | TextAlign::End => anchor_x - width,
    };
    let em = ascent + descent;
    let top = match baseline {
        TextBaseline::Alphabetic => y - ascent,
        TextBaseline::Top => y,
        TextBaseline::Middle => y - em * 0.5,
        TextBaseline::Bottom | TextBaseline::Ideographic => y - em,
    };
    let Some(paint) = paint_of(paint, alpha, composite, ctm) else {
        return Ok(None);
    };
    let Some(ctm) = narrow_affine(ctm) else {
        return Ok(None);
    };
    let (Some(x), Some(y), Some(anchor_x), Some(compress)) = (
        narrow(left),
        narrow(top),
        narrow(anchor_x),
        narrow(compress),
    ) else {
        return Ok(None);
    };
    Ok(Some(CanvasTextOp {
        x,
        y,
        anchor_x,
        utf8: Arc::from(flat),
        compress,
        ctm,
        shaped: layout.shaped,
        paint,
        stroke: stroke_style,
    }))
}

fn resolved_align(align: TextAlign, rtl: bool) -> TextAlign {
    match align {
        TextAlign::Start => {
            if rtl {
                TextAlign::Right
            } else {
                TextAlign::Left
            }
        }
        TextAlign::End => {
            if rtl {
                TextAlign::Left
            } else {
                TextAlign::Right
            }
        }
        other => other,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "one recorded image op is unpacked into the protocol image command"
)]
fn image_of(
    source: &str,
    src: Option<[f64; 4]>,
    x: f64,
    y: f64,
    w: Option<f64>,
    h: Option<f64>,
    smoothing: bool,
    alpha: f64,
    composite: CanvasComposite,
    ctm: Affine,
) -> Option<CanvasImageOp> {
    let src = match src {
        Some(rect) => Some([
            narrow(rect[0])?,
            narrow(rect[1])?,
            narrow(rect[2])?,
            narrow(rect[3])?,
        ]),
        None => None,
    };
    Some(CanvasImageOp {
        source: Arc::from(source),
        src,
        x: narrow(x)?,
        y: narrow(y)?,
        w: w.and_then(narrow),
        h: h.and_then(narrow),
        smoothing,
        alpha: record::alpha_of(alpha),
        composite,
        ctm: narrow_affine(ctm)?,
    })
}

fn note_image(images: &mut Vec<CanvasImageRef>, source: &Arc<str>) {
    if images
        .iter()
        .any(|image| image.source.as_ref() == source.as_ref())
    {
        return;
    }
    images.push(CanvasImageRef {
        source: Arc::clone(source),
    });
}

fn narrow_affine(affine: Affine) -> Option<[f32; 6]> {
    let mut out = [0.0_f32; 6];
    for (slot, value) in out.iter_mut().zip(affine.as_coeffs()) {
        *slot = narrow(value)?;
    }
    Some(out)
}

fn average_scale(affine: Affine) -> f64 {
    let [a, b, c, d, _, _] = affine.as_coeffs();
    let sx = a.hypot(b);
    let sy = c.hypot(d);
    (sx + sy) * 0.5
}

fn tolerance(pixel_ratio: f64) -> f64 {
    let ratio = if pixel_ratio.is_finite() && pixel_ratio > 0.0 {
        pixel_ratio
    } else {
        1.0
    };
    (CURVE_PIXELS / ratio).max(1.0e-4)
}

// Bounds recursion for paths whose coordinates exceed the useful screen range.
const MAX_STROKE_FLATTEN_DEPTH: u8 = 160;

fn stroke_segments(
    path: &BezPath,
    ctm: Affine,
    style: &record::StrokeSnap,
    paint: &CanvasPaint,
    curve_tolerance: f64,
    deadline: &Deadline,
) -> Result<Option<Vec<CanvasOp>>, CanvasError> {
    let Some((width, miter_limit, dash)) = analytic_stroke_style(ctm, style, paint) else {
        return Ok(None);
    };
    let make_op = |points: Vec<[f32; 2]>, polyline, closed| CanvasOp::StrokeSegments {
        points: points.into(),
        polyline,
        closed,
        width,
        cap: style.cap,
        join: style.join,
        miter_limit,
        dash,
        paint: paint.clone(),
    };
    let mut ops = Vec::new();
    let mut points = Vec::new();
    let mut lines = Vec::new();
    let flush = |points: &mut Vec<_>, lines: &mut Vec<_>, ops: &mut Vec<_>, closed: bool| {
        if points.len() == 2 && !closed {
            lines.append(points);
        } else if points.len() >= 2 {
            if !lines.is_empty() {
                ops.push(make_op(std::mem::take(lines), false, false));
            }
            ops.push(make_op(std::mem::take(points), true, closed));
        } else {
            points.clear();
        }
    };
    let mut current = None;
    let mut first = None;
    let mut remaining = MAX_SEGMENTS;
    for element in path.elements() {
        if remaining.is_multiple_of(256) {
            deadline.check()?;
        }
        let mut append = |p: Point| -> Result<(), CanvasError> {
            if remaining == 0 {
                return Err(CanvasError::limit("prepare"));
            }
            remaining -= 1;
            if remaining.is_multiple_of(256) {
                deadline.check()?;
            }
            let point = [
                narrow(p.x).ok_or_else(|| CanvasError::limit("prepare"))?,
                narrow(p.y).ok_or_else(|| CanvasError::limit("prepare"))?,
            ];
            if points.last() != Some(&point) {
                points.push(point);
            }
            Ok(())
        };
        match *element {
            PathEl::MoveTo(p) => {
                flush(&mut points, &mut lines, &mut ops, false);
                current = Some(p);
                first = Some(p);
                points.push([
                    narrow(p.x).ok_or_else(|| CanvasError::limit("prepare"))?,
                    narrow(p.y).ok_or_else(|| CanvasError::limit("prepare"))?,
                ]);
            }
            PathEl::LineTo(p) => {
                append(p)?;
                current = Some(p);
            }
            PathEl::QuadTo(p1, p2) => {
                if let Some(p0) = current {
                    flatten_stroke(
                        QuadBez::new(p0, p1, p2),
                        curve_tolerance,
                        |q| q.p1.distance(q.p0.midpoint(q.p2)),
                        MAX_STROKE_FLATTEN_DEPTH,
                        &mut append,
                    )?;
                }
                current = Some(p2);
            }
            PathEl::CurveTo(p1, p2, p3) => {
                if let Some(p0) = current {
                    flatten_stroke(
                        CubicBez::new(p0, p1, p2, p3),
                        curve_tolerance,
                        |c| {
                            c.p1.distance(c.p0.lerp(c.p3, 1.0 / 3.0))
                                .max(c.p2.distance(c.p0.lerp(c.p3, 2.0 / 3.0)))
                        },
                        MAX_STROKE_FLATTEN_DEPTH,
                        &mut append,
                    )?;
                }
                current = Some(p3);
            }
            PathEl::ClosePath => {
                if points.len() > 1 && points.first() == points.last() {
                    points.pop();
                }
                flush(&mut points, &mut lines, &mut ops, true);
                current = first;
            }
        }
    }
    flush(&mut points, &mut lines, &mut ops, false);
    if !lines.is_empty() {
        ops.push(make_op(lines, false, false));
    }
    Ok(analytic_stroke_is_disjoint(&ops, paint).then_some(ops))
}

fn analytic_stroke_style(
    ctm: Affine,
    style: &record::StrokeSnap,
    paint: &CanvasPaint,
) -> Option<(f32, f32, Option<DashPattern>)> {
    if paint.composite != CanvasComposite::SourceOver {
        return None;
    }
    let [a, b, c, d, _, _] = ctm.as_coeffs();
    let scale = a.hypot(b);
    let tolerance = scale * 1e-9;
    if scale <= 0.0
        || (c.hypot(d) - scale).abs() > tolerance
        || (a * c + b * d).abs() > tolerance * scale
    {
        return None;
    }
    let dash = match style.dash.as_ref() {
        [] => None,
        [on, off] if *on > 0.0 && *off > 0.0 && (*on + *off) * scale >= 1e-3 => Some(DashPattern {
            on: narrow(on * scale)?,
            off: narrow(off * scale)?,
            offset: narrow(style.dash_offset.rem_euclid(on + off) * scale)?,
        }),
        _ => return None,
    };
    let width = narrow(style.width * scale)?;
    let miter_limit = narrow(style.miter_limit)?;
    Some((width, miter_limit, dash))
}

/// The Bézier difference from the chord is bounded by its control points.
fn flatten_stroke<C: ParamCurve>(
    curve: C,
    tolerance: f64,
    deviation: impl Fn(&C) -> f64 + Copy,
    depth: u8,
    append: &mut impl FnMut(Point) -> Result<(), CanvasError>,
) -> Result<(), CanvasError> {
    if deviation(&curve) <= tolerance {
        return append(curve.end());
    }
    if depth == 0 {
        return Err(CanvasError::limit("prepare"));
    }
    let (first, second) = curve.subdivide();
    flatten_stroke(first, tolerance, deviation, depth - 1, append)?;
    flatten_stroke(second, tolerance, deviation, depth - 1, append)
}

/// Translucent paths must composite once at intersections. The analytic join
/// partitions adjacent segments, so only apply it when the other segments can
/// be proven disjoint. A bounded sweep leaves tangled paths to the fill route.
fn analytic_stroke_is_disjoint(ops: &[CanvasOp], paint: &CanvasPaint) -> bool {
    let translucent = paint.alpha != u8::MAX
        || match &paint.brush {
            CanvasBrush::Color(color) => color[3] != u8::MAX,
            CanvasBrush::Linear { stops, .. }
            | CanvasBrush::Radial { stops, .. }
            | CanvasBrush::Conic { stops, .. } => stops.iter().any(|stop| stop.color[3] != u8::MAX),
            CanvasBrush::Pattern { .. } => true,
        };
    #[derive(Clone, Copy)]
    struct Segment {
        path: usize,
        ordinal: usize,
        count: usize,
        closed: bool,
        bounds: [f32; 4],
    }
    let mut bounds = Vec::new();
    for (path, op) in ops.iter().enumerate() {
        let CanvasOp::StrokeSegments {
            points,
            polyline,
            closed,
            width,
            join,
            miter_limit,
            ..
        } = op
        else {
            continue;
        };
        let count = if *polyline {
            points.len() - usize::from(!closed)
        } else {
            points.len() / 2
        };
        let endpoints = |index: usize| {
            if *polyline {
                (points[index], points[(index + 1) % points.len()])
            } else {
                (points[index * 2], points[index * 2 + 1])
            }
        };
        let tangent = |index| {
            let (a, b) = endpoints(index);
            let x = b[0] - a[0];
            let y = b[1] - a[1];
            let length = x.hypot(y);
            [x / length, y / length]
        };
        for ordinal in 0..count {
            let mut extent = 1.0_f32;
            if *polyline {
                let direction = tangent(ordinal);
                for other in [
                    (ordinal > 0 || *closed).then_some((ordinal + count - 1) % count),
                    (ordinal + 1 < count || *closed).then_some((ordinal + 1) % count),
                ]
                .into_iter()
                .flatten()
                {
                    let other = tangent(other);
                    let dot = direction[0] * other[0] + direction[1] * other[1];
                    if !dot.is_finite() || dot < -0.99999 {
                        return false;
                    }
                    if *join == LineJoin::Miter {
                        let ratio = (2.0 / (1.0 + dot)).sqrt();
                        if ratio <= *miter_limit {
                            extent = extent.max(ratio);
                        }
                    }
                }
            }
            if translucent {
                let (a, b) = endpoints(ordinal);
                let margin = 0.5 * width * extent + 1.0;
                bounds.push(Segment {
                    path,
                    ordinal,
                    count,
                    closed: *closed,
                    bounds: [
                        a[0].min(b[0]) - margin,
                        a[1].min(b[1]) - margin,
                        a[0].max(b[0]) + margin,
                        a[1].max(b[1]) + margin,
                    ],
                });
            }
        }
    }
    if bounds.is_empty() {
        return true;
    }
    let span = |axis| {
        let mut low = f32::INFINITY;
        let mut high = f32::NEG_INFINITY;
        for segment in &bounds {
            low = low.min(segment.bounds[axis]);
            high = high.max(segment.bounds[axis + 2]);
        }
        high - low
    };
    let primary = usize::from(span(1) > span(0));
    let other = 1 - primary;
    bounds.sort_unstable_by(|a, b| a.bounds[primary].total_cmp(&b.bounds[primary]));
    let mut active = Vec::<Segment>::new();
    for segment in bounds {
        active.retain(|previous| previous.bounds[primary + 2] >= segment.bounds[primary]);
        if active.len() >= 16 {
            return false;
        }
        for previous in &active {
            let difference = segment.ordinal.abs_diff(previous.ordinal);
            let adjacent = previous.path == segment.path
                && matches!(
                    ops[segment.path],
                    CanvasOp::StrokeSegments { polyline: true, .. }
                )
                && (difference == 1 || (segment.closed && difference + 1 == segment.count));
            if !adjacent
                && previous.bounds[other + 2] >= segment.bounds[other]
                && segment.bounds[other + 2] >= previous.bounds[other]
            {
                return false;
            }
        }
        active.push(segment);
    }
    true
}

fn list_bytes(ops: &[CanvasOp], images: &[CanvasImageRef]) -> usize {
    let mut bytes = size_of::<crate::scene::CanvasBody>();
    bytes = bytes.saturating_add(size_of_val(ops));
    bytes = bytes.saturating_add(size_of_val(images));
    // Two text ops in one list may share one frozen paragraph. Count it once.
    let mut seen: Vec<*const crate::scene::ShapedParagraph> = Vec::new();
    for op in ops {
        match op {
            CanvasOp::Clip { path } | CanvasOp::Fill { path, .. } => {
                bytes = bytes.saturating_add(size_of_val(path.verbs.as_ref()));
            }
            CanvasOp::Vector { path, asset, .. } => {
                bytes = bytes.saturating_add(size_of_val(path.verbs.as_ref()));
                bytes = bytes.saturating_add(size_of_val(asset.verbs.as_ref()));
            }
            CanvasOp::RectBatch { bounds, .. } => {
                bytes = bytes.saturating_add(size_of_val(bounds.as_ref()));
            }
            CanvasOp::StrokeSegments { points, .. } => {
                bytes = bytes.saturating_add(size_of_val(points.as_ref()));
            }
            CanvasOp::Text(text) => {
                bytes = bytes.saturating_add(text.utf8.len());
                if let Some(shaped) = &text.shaped {
                    let key = Arc::as_ptr(shaped);
                    if !seen.contains(&key) {
                        seen.push(key);
                        bytes = bytes.saturating_add(size_of_val(shaped.as_ref()));
                        bytes = bytes.saturating_add(size_of_val(shaped.decorations.as_ref()));
                        for run in &shaped.runs {
                            bytes = bytes.saturating_add(size_of_val(run));
                            bytes = bytes.saturating_add(size_of_val(run.glyphs.as_ref()));
                            bytes =
                                bytes.saturating_add(size_of_val(run.normalized_coords.as_ref()));
                        }
                    }
                }
            }
            CanvasOp::Image(image) => {
                bytes = bytes.saturating_add(image.source.len());
            }
            CanvasOp::Save
            | CanvasOp::Restore
            | CanvasOp::Clear { .. }
            | CanvasOp::SolidRect { .. } => {}
        }
    }
    for image in images {
        bytes = bytes.saturating_add(image.source.len());
    }
    bytes
}

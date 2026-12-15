use std::sync::Arc;

use super::PaintClip;
use crate::tree::node::{NodeRef, PaintFlags};

#[derive(Clone, Copy)]
pub(super) struct PaintKind {
    pub(super) scroll: bool,
    pub(super) clip: bool,
    pub(super) opacity: bool,
    pub(super) transform: bool,
    pub(super) clip_path: bool,
}

pub(super) fn paint_kind(node: NodeRef<'_>) -> PaintKind {
    PaintKind {
        scroll: node.is_scroll(),
        clip: node.paint_flags().contains(PaintFlags::CLIP),
        opacity: node.pushes_opacity(),
        transform: node.paints_transform(),
        clip_path: node.clip_shape().is_some(),
    }
}

pub(in crate::tree) fn positive_sigma(sigma: f32) -> Option<f32> {
    if sigma.is_finite() && sigma > 0.0 {
        Some(sigma)
    } else {
        None
    }
}

pub(super) struct RectPaint {
    pub(super) fill: Option<[u8; 4]>,
    pub(super) borders: crate::scene::EdgeBorders,
    pub(super) gradient: Option<crate::scene::Gradient>,
    pub(super) shadow: Option<crate::scene::Shadow>,
    pub(super) box_shadows: Arc<[crate::scene::BoxShadow]>,
}

pub(super) fn rect_paint(node: NodeRef<'_>) -> RectPaint {
    let shadow = node
        .shadow()
        .filter(|shadow| shadow.elevation.is_finite() && shadow.elevation > 0.0);
    RectPaint {
        fill: node.fill(),
        borders: node.borders(),
        gradient: node.gradient().cloned(),
        shadow,
        box_shadows: node.box_shadows(),
    }
}

pub(super) enum PreparedGradient {
    Paint(crate::scene::Gradient),
    Solid([u8; 4]),
    Drop,
}

pub(super) fn prepared_gradient(gradient: &crate::scene::Gradient) -> PreparedGradient {
    let stops = match gradient {
        crate::scene::Gradient::Linear { stops, .. }
        | crate::scene::Gradient::Radial { stops, .. }
        | crate::scene::Gradient::Sweep { stops, .. } => stops,
    };
    if stops.len() < 2
        || stops
            .iter()
            .any(|stop| !stop.offset.is_finite() || !(0.0..=1.0).contains(&stop.offset))
    {
        return PreparedGradient::Drop;
    }
    let mut stops = stops.clone();
    stops.sort_by(|left, right| {
        left.offset
            .partial_cmp(&right.offset)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    match gradient {
        crate::scene::Gradient::Linear { start, end, .. } => {
            if !start
                .iter()
                .chain(end.iter())
                .all(|value| value.is_finite())
            {
                return PreparedGradient::Drop;
            }
            if start == end {
                return PreparedGradient::Solid(
                    stops.last().map(|stop| stop.color).unwrap_or([0, 0, 0, 0]),
                );
            }
            PreparedGradient::Paint(crate::scene::Gradient::Linear {
                start: *start,
                end: *end,
                stops,
            })
        }
        crate::scene::Gradient::Radial {
            center,
            radii,
            repeat,
            ..
        } => {
            if !center[0].is_finite()
                || !center[1].is_finite()
                || !radii[0].is_finite()
                || !radii[1].is_finite()
                || radii[0] < 0.0
                || radii[1] < 0.0
                || repeat.is_some_and(|[first, period]| {
                    !first.is_finite() || !period.is_finite() || period <= 0.0
                })
            {
                return PreparedGradient::Drop;
            }
            if radii[0] == 0.0 || radii[1] == 0.0 {
                return PreparedGradient::Solid(
                    stops.last().map(|stop| stop.color).unwrap_or([0, 0, 0, 0]),
                );
            }
            PreparedGradient::Paint(crate::scene::Gradient::Radial {
                center: *center,
                radii: *radii,
                repeat: *repeat,
                stops,
            })
        }
        crate::scene::Gradient::Sweep {
            center,
            start_angle_rad,
            end_angle_rad,
            ..
        } => {
            if !center[0].is_finite()
                || !center[1].is_finite()
                || !start_angle_rad.is_finite()
                || !end_angle_rad.is_finite()
            {
                return PreparedGradient::Drop;
            }
            if start_angle_rad == end_angle_rad {
                return PreparedGradient::Solid(
                    stops.last().map(|stop| stop.color).unwrap_or([0, 0, 0, 0]),
                );
            }
            PreparedGradient::Paint(crate::scene::Gradient::Sweep {
                center: *center,
                start_angle_rad: *start_angle_rad,
                end_angle_rad: *end_angle_rad,
                stops,
            })
        }
    }
}

pub(super) fn outside(clip: Option<PaintClip>, x: f32, y: f32, w: f32, h: f32) -> bool {
    let Some(clip) = clip else {
        return false;
    };
    x + w <= clip.x || y + h <= clip.y || x >= clip.x + clip.w || y >= clip.y + clip.h
}

pub(super) fn intersect(
    clip: Option<PaintClip>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) -> Option<PaintClip> {
    let Some(clip) = clip else {
        return Some(PaintClip { x, y, w, h });
    };
    let left = clip.x.max(x);
    let top = clip.y.max(y);
    let right = (clip.x + clip.w).min(x + w);
    let bottom = (clip.y + clip.h).min(y + h);
    if right <= left || bottom <= top {
        None
    } else {
        Some(PaintClip {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        })
    }
}

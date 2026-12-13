//! Paint commands for one recorded node.

use std::sync::Arc;

use crate::scene::{Command, RectPaint as SceneRectPaint};

use super::super::node::{NodeRef, PaintFlags};
use super::{PreparedGradient, RectPaint, positive_sigma, prepared_gradient, rect_paint};

pub(super) fn emit_rect(
    commands: &mut Vec<Command>,
    node: NodeRef<'_>,
    x: f32,
    y: f32,
    replace_background: bool,
) {
    let RectPaint {
        mut fill,
        borders,
        mut gradient,
        shadow,
        box_shadows,
    } = rect_paint(node);
    if replace_background {
        fill = None;
        gradient = None;
    }
    let uniform_border = borders.uniform();
    let has_border = !borders.is_empty();
    if node.w() <= 0.0
        || node.h() <= 0.0
        || (fill.is_none()
            && !has_border
            && gradient.is_none()
            && shadow.is_none()
            && box_shadows.is_empty())
    {
        return;
    }
    let mut color = fill.unwrap_or([0, 0, 0, 0]);
    let mut has_fill = fill.is_some();
    let gradient = match gradient.as_ref().map(prepared_gradient) {
        Some(PreparedGradient::Paint(gradient)) => Some(gradient),
        Some(PreparedGradient::Solid(stop)) => {
            if stop[3] > 0 {
                color = composite_srgb_over(stop, color);
                has_fill = true;
            }
            None
        }
        None | Some(PreparedGradient::Drop) => None,
    };
    let bounds = [x, y, node.w(), node.h()];
    let radius = node.corner_radius();
    let corners = node.corners();
    if let Some((stroke_width, stroke_color)) = uniform_border {
        commands.push(
            SceneRectPaint {
                color,
                stroke_width,
                stroke_color,
                stroke_style: borders.style,
                gradient,
                shadow,
                box_shadows,
            }
            .command(bounds, radius, corners),
        );
        return;
    }
    let has_body = has_fill || gradient.is_some() || shadow.is_some() || !box_shadows.is_empty();
    if has_body {
        commands.push(
            SceneRectPaint {
                color,
                stroke_width: 0.0,
                stroke_color: [0; 4],
                stroke_style: crate::scene::StrokeLineStyle::Solid,
                gradient,
                shadow,
                box_shadows,
            }
            .command(bounds, radius, corners),
        );
    }
    if has_border {
        commands.push(Command::BorderRect {
            bounds,
            radius,
            corners,
            borders,
        });
    }
}

fn srgb_to_linear(channel: u8) -> f32 {
    let s = f32::from(channel) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(linear: f32) -> u8 {
    let linear = linear.clamp(0.0, 1.0);
    let s = if linear <= 0.0031308 {
        linear * 12.92
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped sRGB channel in [0, 255]"
    )]
    {
        (s * 255.0).round().clamp(0.0, 255.0) as u8
    }
}

fn composite_srgb_over(src: [u8; 4], dst: [u8; 4]) -> [u8; 4] {
    if src[3] == 255 || dst[3] == 0 {
        return src;
    }
    if src[3] == 0 {
        return dst;
    }
    let sa = f32::from(src[3]) / 255.0;
    let da = f32::from(dst[3]) / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.0 {
        return [0; 4];
    }
    let mix_channel = |s: u8, d: u8| {
        let premul = srgb_to_linear(s) * sa + srgb_to_linear(d) * da * (1.0 - sa);
        linear_to_srgb(premul / out_a)
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped sRGB alpha in [0, 255]"
    )]
    let a_byte = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    [
        mix_channel(src[0], dst[0]),
        mix_channel(src[1], dst[1]),
        mix_channel(src[2], dst[2]),
        a_byte,
    ]
}

pub(super) fn outline_bounds(node: NodeRef<'_>, x: f32, y: f32) -> Option<([f32; 4], f32)> {
    let paint = node.paint_props()?;
    let width = paint.outline_width;
    let offset = paint.outline_offset;
    if !width.is_finite()
        || !offset.is_finite()
        || width <= 0.0
        || !x.is_finite()
        || !y.is_finite()
        || !node.w().is_finite()
        || !node.h().is_finite()
        || node.w() <= 0.0
        || node.h() <= 0.0
    {
        return None;
    }
    let delta = width + offset;
    let bx = x - delta;
    let by = y - delta;
    let bw = node.w() + 2.0 * delta;
    let bh = node.h() + 2.0 * delta;
    if !bx.is_finite()
        || !by.is_finite()
        || !bw.is_finite()
        || !bh.is_finite()
        || !(bx + bw).is_finite()
        || !(by + bh).is_finite()
        || bw <= 0.0
        || bh <= 0.0
    {
        return None;
    }
    Some(([bx, by, bw, bh], delta))
}

pub(super) fn emit_outline(commands: &mut Vec<Command>, node: NodeRef<'_>, x: f32, y: f32) {
    let Some((bounds, delta)) = outline_bounds(node, x, y) else {
        return;
    };
    let Some(paint) = node.paint_props() else {
        return;
    };
    let width = paint.outline_width;
    let radius = (node.corner_radius() + delta).max(0.0);
    let corners = node.corners().map(|mut shape| {
        shape.radii = shape.radii.map(|r| (r + delta).max(0.0));
        shape
    });
    if !radius.is_finite()
        || corners
            .as_ref()
            .is_some_and(|shape| shape.radii.iter().any(|r| !r.is_finite()))
    {
        return;
    }
    commands.push(
        SceneRectPaint {
            color: [0; 4],
            stroke_width: width,
            stroke_color: paint.outline_color,
            stroke_style: paint.outline_style,
            gradient: None,
            shadow: None,
            box_shadows: Arc::from([]),
        }
        .command(bounds, radius, corners),
    );
}

pub(super) fn emit_text(
    commands: &mut Vec<Command>,
    node: NodeRef<'_>,
    x: f32,
    y: f32,
    marks: &[(super::super::Rect, [u8; 4])],
) {
    let Some(text) = node.text() else {
        return;
    };
    if text.display_text().is_empty() {
        return;
    }
    let clip_overflow = text.style.overflow == crate::scene::TextOverflow::Clip
        && !text.style.soft_wrap
        && node.w() > 0.0
        && node.h() > 0.0;
    if clip_overflow {
        commands.push(Command::PushClip {
            x,
            y,
            w: node.w(),
            h: node.h(),
            corner_radius: 0.0,
        });
    }
    // A collapsed soft-wrapped run has no line to draw. Failing the whole
    // frame would hide the page that contains it, such as a closed dialog.
    let collapsed = text
        .max_width
        .get()
        .partial_cmp(&0.0)
        .is_none_or(|order| order != std::cmp::Ordering::Greater);
    let draws = !(text.style.soft_wrap && collapsed);
    commands.push(Command::Text {
        x: x + node.content_x(),
        y: y + node.content_y(),
        shaped: if draws {
            text.metrics
                .as_ref()
                .and_then(|metrics| metrics.shaped.clone())
        } else {
            None
        },
        color: text.color,
        span_paints: crate::text::span_paints(&text.spans),
        shadow: text.shadow,
    });
    for (rect, mark) in marks {
        commands.push(Command::Rect {
            x: x + rect.x,
            y: y + rect.y,
            w: rect.w,
            h: rect.h,
            corner_radius: 0.0,
            color: *mark,
            stroke_width: 0.0,
            stroke_color: [0, 0, 0, 0],
            stroke_style: crate::scene::StrokeLineStyle::Solid,
            gradient: None,
            shadow: None,
            box_shadows: Arc::from([]),
        });
    }
    if clip_overflow {
        commands.push(Command::Pop);
    }
}

pub(super) fn emit_image(commands: &mut Vec<Command>, node: NodeRef<'_>, x: f32, y: f32) {
    let Some(image) = node.image() else {
        return;
    };
    commands.push(Command::Image {
        x: x + node.content_x(),
        y: y + node.content_y(),
        w: if node.content_w() > 0.0 {
            node.content_w()
        } else {
            node.w()
        },
        h: if node.content_h() > 0.0 {
            node.content_h()
        } else {
            node.h()
        },
        source: Arc::clone(&image.source),
        mode: image.mode,
        natural_size: (image.width > 0.0 && image.height > 0.0)
            .then_some([image.width, image.height]),
        tint: node.paint_props().and_then(|paint| paint.tint),
        required: image.required,
    });
}

pub(super) struct RecordFrame {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    corner_radius: f32,
    alpha: Option<u8>,
    translate_x: f32,
    translate_y: f32,
    rotate_rad: f32,
    scale_x: f32,
    scale_y: f32,
    pushes_matrix: bool,
    pushes_opacity: bool,
    pushes_clip: bool,
    blend: Option<crate::scene::BlendMode>,
    blur: Option<f32>,
    backdrop: Option<f32>,
}

impl RecordFrame {
    pub(super) fn capture(node: NodeRef<'_>, x: f32, y: f32) -> Self {
        let geom = node.transform().placed(x, y, node.w(), node.h());
        let alpha = node.alpha();
        let transformed = node.paint_flags().contains(PaintFlags::TRANSFORM);
        let clip = node.paint_flags().contains(PaintFlags::CLIP);
        let blend = node.blend();
        Self {
            x,
            y,
            w: node.w(),
            h: node.h(),
            corner_radius: if node.is_scroll() {
                0.0
            } else {
                node.corner_radius()
            },
            alpha,
            translate_x: geom.translate_x,
            translate_y: geom.translate_y,
            rotate_rad: geom.rotate_rad,
            scale_x: geom.scale_x,
            scale_y: geom.scale_y,
            pushes_matrix: transformed && !geom.is_identity(),
            pushes_opacity: alpha.is_some_and(|alpha| alpha != 255),
            pushes_clip: clip || node.is_scroll(),
            blend: (blend != crate::scene::BlendMode::SrcOver).then_some(blend),
            blur: positive_sigma(node.blur()),
            backdrop: positive_sigma(node.backdrop()),
        }
    }

    /// Transform, opacity, blend, backdrop, then blur. Content clip is separate.
    pub(super) fn push_outer(&self, commands: &mut Vec<Command>) {
        if self.pushes_matrix {
            commands.push(Command::PushTransform {
                translate_x: self.translate_x,
                translate_y: self.translate_y,
                rotate_rad: self.rotate_rad,
                scale_x: self.scale_x,
                scale_y: self.scale_y,
            });
        }
        if self.pushes_opacity {
            commands.push(Command::PushOpacity {
                x: self.x,
                y: self.y,
                w: self.w,
                h: self.h,
                alpha: self.alpha.unwrap_or(255),
            });
        }
        if let Some(mode) = self.blend {
            commands.push(Command::PushBlend {
                x: self.x,
                y: self.y,
                w: self.w,
                h: self.h,
                mode,
            });
        }
        if let Some(sigma) = self.backdrop {
            commands.push(Command::PushBackdropBlur {
                x: self.x,
                y: self.y,
                w: self.w,
                h: self.h,
                sigma,
            });
        }
        if let Some(sigma) = self.blur {
            commands.push(Command::PushBlur {
                x: self.x,
                y: self.y,
                w: self.w,
                h: self.h,
                sigma,
            });
        }
    }

    pub(super) fn push_content(&self, commands: &mut Vec<Command>) {
        if self.pushes_clip {
            commands.push(Command::PushClip {
                x: self.x,
                y: self.y,
                w: self.w,
                h: self.h,
                corner_radius: self.corner_radius,
            });
        }
    }

    pub(super) fn pop_content(&self, commands: &mut Vec<Command>) {
        if self.pushes_clip {
            commands.push(Command::Pop);
        }
    }

    pub(super) fn pop_outer(&self, commands: &mut Vec<Command>) {
        if self.blur.is_some() {
            commands.push(Command::Pop);
        }
        if self.backdrop.is_some() {
            commands.push(Command::Pop);
        }
        if self.blend.is_some() {
            commands.push(Command::Pop);
        }
        if self.pushes_opacity {
            commands.push(Command::Pop);
        }
        if self.pushes_matrix {
            commands.push(Command::Pop);
        }
    }
}

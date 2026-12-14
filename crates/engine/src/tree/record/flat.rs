//! Recording and replay of the flat command stream.

use std::sync::Arc;

use super::super::node::{LayoutFlags, PaintFlags};
use super::pass::{self, RecordFrame, emit_image, emit_rect, emit_text};
use super::{FlatList, NodeId, PaintClip, RecordAt, Tree, intersect, outside, paint_kind};
use crate::scene::{Command, ScrollTargetProp};

impl Tree {
    pub(super) fn record_node(
        &mut self,
        id: NodeId,
        commands: &mut Vec<Command>,
        at: RecordAt,
    ) -> usize {
        let marks = self.editor_mark_rects(id);
        let Some(node) = self.get(id) else {
            return 0;
        };
        if node.paint_flags().contains(PaintFlags::CULL_PAINT)
            || node.layout_flags().intersects(
                LayoutFlags::HIDDEN | LayoutFlags::INLINE_HIDDEN | LayoutFlags::LIST_SPARE,
            )
            || node.alpha() == Some(0)
                && !self
                    .scene
                    .motion_layers
                    .get(&id)
                    .is_some_and(|layers| layers.transition_opacity)
        {
            return 1;
        }
        let abs_x = at.parent.0 + node.x();
        let abs_y = at.parent.1 + node.y();
        let x = abs_x - at.offset.0 - at.space.0;
        let y = abs_y - at.offset.1 - at.space.1;
        let paint = paint_kind(node);
        if !paint.transform
            && outside(at.clip, x, y, node.w(), node.h())
            && pass::outline_bounds(node, x, y)
                .is_none_or(|([ox, oy, ow, oh], _)| outside(at.clip, ox, oy, ow, oh))
        {
            return 1;
        }
        let frame = RecordFrame::capture(node, x, y);
        if at.descend {
            frame.push_outer(commands);
        }
        let replace_background = self.motion.scroll_bindings.get(&id).is_some_and(|rules| {
            rules
                .values()
                .any(|rule| rule.prop == ScrollTargetProp::BackgroundColor)
        });
        if at.descend || !self.uses_paint_slot(id) {
            emit_rect(commands, node, x, y, replace_background);
        }
        pass::emit_outline(commands, node, x, y);
        if at.descend {
            frame.push_content(commands);
        }
        if node.content_w() > 0.0
            && node.content_h() > 0.0
            && let Some(list) = node.canvas().cloned()
        {
            commands.push(Command::Canvas {
                x: x + node.content_x(),
                y: y + node.content_y(),
                width: node.content_w(),
                height: node.content_h(),
                list,
            });
        }
        if node.content_w() > 0.0
            && node.content_h() > 0.0
            && let Some(effect) = self.scene.shader_effects.get(&id)
        {
            commands.push(Command::ShaderEffect {
                bounds: [
                    x + node.content_x(),
                    y + node.content_y(),
                    node.content_w(),
                    node.content_h(),
                ],
                shader: effect.shader,
                uniforms: Arc::clone(&effect.uniforms),
                textures: Arc::clone(&effect.textures),
            });
        }
        emit_text(commands, node, x, y, &marks);
        emit_image(commands, node, x, y);
        if !at.descend {
            return 1;
        }
        let scroll = node.scroll_paint();
        let child_offset = if paint.scroll {
            (at.offset.0 + scroll.0, at.offset.1 + scroll.1)
        } else {
            at.offset
        };
        let child_clip = if paint.scroll || paint.clip {
            intersect(at.clip, x, y, node.w(), node.h())
        } else if paint.transform {
            None
        } else {
            at.clip
        };
        let child_at = RecordAt {
            parent: (abs_x, abs_y),
            offset: child_offset,
            space: at.space,
            clip: child_clip,
            descend: true,
        };
        let mut visits = 1;
        if let Some(children) = self.ordered_children(id, false) {
            for child in children {
                visits += self.record_node(child, commands, child_at);
            }
        } else {
            self.for_each_logical_child_mut(id, |tree, child| {
                visits += tree.record_node(child, commands, child_at);
            });
        }
        if let Some(seps) = self.store.list_separators.get(&id) {
            for &[sx, sy, sw, sh] in &seps.rects {
                let rx = x + sx;
                let ry = y + sy;
                if !outside(child_clip, rx, ry, sw, sh) {
                    commands.push(Command::Rect {
                        x: rx,
                        y: ry,
                        w: sw,
                        h: sh,
                        corner_radius: 0.0,
                        color: seps.color,
                        stroke_width: 0.0,
                        stroke_color: [0; 4],
                        stroke_style: crate::scene::StrokeLineStyle::Solid,
                        gradient: None,
                        shadow: None,
                        box_shadows: Arc::default(),
                    });
                }
            }
        }
        frame.pop_content(commands);
        frame.pop_outer(commands);
        visits
    }

    pub(super) fn blit(
        &self,
        id: NodeId,
        out: &mut FlatList<'_>,
        dx: f32,
        dy: f32,
        clip: Option<PaintClip>,
    ) {
        let (Some(out), Some(picture)) = (out.0.as_deref_mut(), self.scene.pictures.get(&id))
        else {
            return;
        };
        self.replay_commands(picture.commands().as_ref(), dx, dy, clip, out);
    }

    pub(super) fn replay_commands(
        &self,
        commands: &[Command],
        dx: f32,
        dy: f32,
        clip: Option<PaintClip>,
        out: &mut Vec<Command>,
    ) {
        for command in commands {
            let moved = translate_command(command, dx, dy);
            if is_leaf_paint(&moved) && command_outside(&moved, clip) {
                continue;
            }
            out.push(moved);
        }
    }
}

pub(super) fn translate_command(command: &Command, dx: f32, dy: f32) -> Command {
    if dx == 0.0 && dy == 0.0 {
        return command.clone();
    }
    match command.clone() {
        Command::Rect {
            x,
            y,
            w,
            h,
            corner_radius,
            color,
            stroke_width,
            stroke_color,
            stroke_style,
            gradient,
            shadow,
            box_shadows,
        } => Command::Rect {
            x: x + dx,
            y: y + dy,
            w,
            h,
            corner_radius,
            color,
            stroke_width,
            stroke_color,
            stroke_style,
            gradient,
            shadow,
            box_shadows,
        },
        Command::ShapedRect {
            mut bounds,
            corners,
            paint,
        } => {
            bounds[0] += dx;
            bounds[1] += dy;
            Command::ShapedRect {
                bounds,
                corners,
                paint,
            }
        }
        Command::BorderRect {
            mut bounds,
            radius,
            corners,
            borders,
        } => {
            bounds[0] += dx;
            bounds[1] += dy;
            Command::BorderRect {
                bounds,
                radius,
                corners,
                borders,
            }
        }
        Command::PushClipPath {
            mut bounds,
            corners,
        } => {
            bounds[0] += dx;
            bounds[1] += dy;
            Command::PushClipPath { bounds, corners }
        }
        Command::PushPathClip { mut origin, path } => {
            origin[0] += dx;
            origin[1] += dy;
            Command::PushPathClip { origin, path }
        }
        Command::PushMask {
            mut bounds,
            gradients,
        } => {
            bounds[0] += dx;
            bounds[1] += dy;
            Command::PushMask { bounds, gradients }
        }
        Command::PushTransformMatrix {
            matrix,
            backface_hidden,
        } => {
            // Conjugate row-vector matrix: T(-dx, -dy) * M * T(dx, dy).
            let m = matrix;
            let [tx, ty] = [-dx, -dy];
            let mut tmp = m;
            tmp[12] += tx * m[0] + ty * m[4];
            tmp[13] += tx * m[1] + ty * m[5];
            tmp[14] += tx * m[2] + ty * m[6];
            tmp[15] += tx * m[3] + ty * m[7];
            for row in 0..4 {
                let w = tmp[row * 4 + 3];
                tmp[row * 4] += w * dx;
                tmp[row * 4 + 1] += w * dy;
            }
            Command::PushTransformMatrix {
                matrix: tmp,
                backface_hidden,
            }
        }
        Command::PushCornerClip {
            mut bounds,
            corners,
        } => {
            bounds[0] += dx;
            bounds[1] += dy;
            Command::PushCornerClip { bounds, corners }
        }
        Command::Text {
            x,
            y,
            shaped,
            color,
            span_paints,
            shadow,
        } => Command::Text {
            x: x + dx,
            y: y + dy,
            shaped,
            color,
            span_paints,
            shadow,
        },
        Command::Image {
            x,
            y,
            w,
            h,
            source,
            mode,
            natural_size,
            tint,
            required,
        } => Command::Image {
            x: x + dx,
            y: y + dy,
            w,
            h,
            source,
            mode,
            natural_size,
            tint,
            required,
        },
        Command::PushClip {
            x,
            y,
            w,
            h,
            corner_radius,
        } => Command::PushClip {
            x: x + dx,
            y: y + dy,
            w,
            h,
            corner_radius,
        },
        Command::PushOpacity { x, y, w, h, alpha } => Command::PushOpacity {
            x: x + dx,
            y: y + dy,
            w,
            h,
            alpha,
        },
        Command::PushBlur { x, y, w, h, sigma } => Command::PushBlur {
            x: x + dx,
            y: y + dy,
            w,
            h,
            sigma,
        },
        Command::PushBackdropMaterial {
            bounds: [x, y, w, h],
            corners,
            material,
        } => Command::PushBackdropMaterial {
            bounds: [x + dx, y + dy, w, h],
            corners,
            material,
        },
        Command::PushBackdropBlur { x, y, w, h, sigma } => Command::PushBackdropBlur {
            x: x + dx,
            y: y + dy,
            w,
            h,
            sigma,
        },
        Command::PushDropShadow {
            x,
            y,
            w,
            h,
            shadows,
        } => Command::PushDropShadow {
            x: x + dx,
            y: y + dy,
            w,
            h,
            shadows,
        },
        Command::Canvas {
            x,
            y,
            width,
            height,
            list,
        } => Command::Canvas {
            x: x + dx,
            y: y + dy,
            width,
            height,
            list,
        },
        Command::ShaderEffect {
            mut bounds,
            shader,
            uniforms,
            textures,
        } => {
            bounds[0] += dx;
            bounds[1] += dy;
            Command::ShaderEffect {
                bounds,
                shader,
                uniforms,
                textures,
            }
        }
        other => other,
    }
}

fn is_leaf_paint(command: &Command) -> bool {
    matches!(
        command,
        Command::Rect { .. }
            | Command::ShapedRect { .. }
            | Command::BorderRect { .. }
            | Command::Text { .. }
            | Command::Image { .. }
            | Command::Canvas { .. }
            | Command::ShaderEffect { .. }
    )
}

fn command_outside(command: &Command, clip: Option<PaintClip>) -> bool {
    match command {
        Command::ShapedRect {
            bounds: [x, y, w, h],
            ..
        }
        | Command::BorderRect {
            bounds: [x, y, w, h],
            ..
        }
        | Command::ShaderEffect {
            bounds: [x, y, w, h],
            ..
        }
        | Command::PushCornerClip {
            bounds: [x, y, w, h],
            ..
        }
        | Command::PushClipPath {
            bounds: [x, y, w, h],
            ..
        }
        | Command::PushMask {
            bounds: [x, y, w, h],
            ..
        }
        | Command::PushBackdropMaterial {
            bounds: [x, y, w, h],
            ..
        } => outside(clip, *x, *y, *w, *h),
        Command::Rect { x, y, w, h, .. }
        | Command::Image { x, y, w, h, .. }
        | Command::PushClip { x, y, w, h, .. }
        | Command::PushOpacity { x, y, w, h, .. }
        | Command::PushBlur { x, y, w, h, .. }
        | Command::PushBackdropBlur { x, y, w, h, .. }
        | Command::PushBlend { x, y, w, h, .. } => outside(clip, *x, *y, *w, *h),
        Command::PushDropShadow {
            x,
            y,
            w,
            h,
            shadows,
        } => {
            let (mut min_dx, mut min_dy, mut max_dx, mut max_dy) =
                (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
            for s in shadows.iter() {
                let pad = s.blur_sigma * 3.0;
                min_dx = min_dx.min(s.offset[0] - pad);
                min_dy = min_dy.min(s.offset[1] - pad);
                max_dx = max_dx.max(s.offset[0] + pad);
                max_dy = max_dy.max(s.offset[1] + pad);
            }
            outside(
                clip,
                *x + min_dx,
                *y + min_dy,
                *w + (max_dx - min_dx),
                *h + (max_dy - min_dy),
            )
        }
        Command::Text { x, y, shaped, .. } => {
            // Cull on the frozen glyph extent. A paragraph without glyphs
            // paints nothing, so it is always outside the clip.
            shaped.as_deref().is_none_or(|shaped| {
                outside(
                    clip,
                    *x,
                    *y,
                    shaped.size[0].max(1.0),
                    shaped.size[1].max(1.0),
                )
            })
        }
        Command::Canvas {
            x,
            y,
            width,
            height,
            ..
        } => outside(clip, *x, *y, *width, *height),
        Command::Fill { .. }
        | Command::PushTransform { .. }
        | Command::PushTransformMatrix { .. }
        | Command::PushPathClip { .. }
        | Command::PushColorFilter { .. }
        | Command::Pop => false,
    }
}

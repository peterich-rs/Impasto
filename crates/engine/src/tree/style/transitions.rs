//! Presentation projection application and CSS-transition-driven motions.

use super::*;

impl Tree {
    pub(super) fn apply_presentation(
        &mut self,
        id: NodeId,
        next: &Presentation,
    ) -> Result<(), Error> {
        let node = self.node(id)?;
        let old_paint = live_paint(node);
        let old_alpha = old_paint.alpha;
        let paint_changed = *old_paint != next.paint;
        let shape_changed = old_paint.fill != next.paint.fill
            || old_paint.borders != next.paint.borders
            || old_paint.corner_radius != next.paint.corner_radius
            || old_paint.corner_radii != next.paint.corner_radii
            || old_paint.corner_curve != next.paint.corner_curve;
        let other_picture_changed = old_paint.tint != next.paint.tint
            || old_paint.outline_width != next.paint.outline_width
            || old_paint.outline_color != next.paint.outline_color
            || old_paint.outline_style != next.paint.outline_style
            || old_paint.outline_offset != next.paint.outline_offset
            || old_paint.gradient != next.paint.gradient
            || old_paint.shadow != next.paint.shadow
            || old_paint.box_shadows != next.paint.box_shadows;
        let picture_changed = shape_changed || other_picture_changed;
        let clip_path_changed = old_paint.clip_shape != next.paint.clip_shape;
        let clip_path_inset_only = clip_path_changed
            && matches!(
                (&old_paint.clip_shape, &next.paint.clip_shape),
                (
                    Some(style::effects::ClipShape::Inset(_)),
                    Some(style::effects::ClipShape::Inset(_))
                )
            );
        let non_clip_layer_effects_same = old_paint.blur == next.paint.blur
            && old_paint.backdrop == next.paint.backdrop
            && old_paint.blend == next.paint.blend
            && old_paint.color_filter == next.paint.color_filter
            && old_paint.drop_shadows == next.paint.drop_shadows
            && old_paint.backdrop_material == next.paint.backdrop_material
            && old_paint.mask_images == next.paint.mask_images;
        let same_layer_effects = non_clip_layer_effects_same && !clip_path_changed;
        let alpha = next
            .paint
            .alpha
            .filter(|_| paint_changed && !picture_changed && same_layer_effects);
        let uniform_borders = |b: &crate::scene::EdgeBorders| b.is_empty() || b.uniform().is_some();
        let rect_only = paint_changed
            && same_layer_effects
            && old_paint.alpha == next.paint.alpha
            && uniform_borders(&old_paint.borders)
            && uniform_borders(&next.paint.borders)
            && !other_picture_changed;
        let old_t = node
            .transform_geom()
            .copied()
            .unwrap_or_else(TransformGeom::identity);
        let new_t = next.transform.unwrap_or_else(TransformGeom::identity);
        let topology_changed = alpha_bucket(old_paint.alpha.unwrap_or(255))
            != alpha_bucket(next.paint.alpha.unwrap_or(255))
            || (old_paint.blur > 0.0) != (next.paint.blur > 0.0)
            || (old_paint.backdrop > 0.0) != (next.paint.backdrop > 0.0)
            || (old_paint.blend != crate::scene::BlendMode::SrcOver)
                != (next.paint.blend != crate::scene::BlendMode::SrcOver)
            || old_paint.color_filter.is_some() != next.paint.color_filter.is_some()
            || old_paint.drop_shadows.is_empty() != next.paint.drop_shadows.is_empty()
            || old_paint.backdrop_material.is_some() != next.paint.backdrop_material.is_some()
            || (clip_path_changed && !clip_path_inset_only)
            || old_paint.mask_images != next.paint.mask_images
            || old_t.is_identity() != new_t.is_identity()
            || (old_t.matrix4.is_some() || old_t.backface_hidden)
                != (new_t.matrix4.is_some() || new_t.backface_hidden)
            || old_t.child_perspective != new_t.child_perspective;
        let clip_only = rect_only
            && old_paint.fill.is_none()
            && next.paint.fill.is_none()
            && old_paint.borders.is_empty()
            && next.paint.borders.is_empty();
        let transform_changed = node.transform_geom().copied() != next.transform;
        let paints_inside_owner = !topology_changed
            && !transform_changed
            && same_layer_effects
            && old_paint.alpha == next.paint.alpha;
        let mut measure_changed = false;
        let mut text_changed = false;
        if let (Some(text), Some(initial)) = (node.text(), next.text.as_ref()) {
            let style_changed = text.style != initial.style;
            measure_changed = text.font_size != initial.size
                || (style_changed && {
                    let mut metrics_style = (*text.style).clone();
                    metrics_style.underline = initial.style.underline;
                    metrics_style.line_through = initial.style.line_through;
                    metrics_style.decoration_style = initial.style.decoration_style;
                    metrics_style.decoration_color = initial.style.decoration_color;
                    metrics_style.decoration_thickness = initial.style.decoration_thickness;
                    metrics_style.underline_offset = initial.style.underline_offset;
                    metrics_style != *initial.style
                });
            text_changed = measure_changed
                || text.color != initial.color
                || text.shadow != initial.shadow
                || style_changed;
        }
        let image_changed = node
            .image()
            .is_some_and(|image| Some(image.mode) != next.image);
        if !(paint_changed || transform_changed || text_changed || image_changed) {
            return Ok(());
        }
        if !same_layer_effects {
            self.stage_repaint(id, RepaintReason::EFFECT_LAYER);
        }
        let mut node = self.node_mut(id)?;
        let zero_alpha_image = node
            .as_ref()
            .image()
            .is_some()
            .then_some(next.paint.alpha == Some(0));
        if paint_changed {
            node.write_paint(|paint| paint.clone_from(&next.paint));
        }
        if transform_changed {
            node.set_transform(next.transform);
            let has_transform = node.as_ref().transform_geom().is_some();
            node.paint_flags_mut()
                .set(PaintFlags::TRANSFORM, has_transform);
        }
        if text_changed && let (Some(text), Some(initial)) = (node.text_mut(), &next.text) {
            text.font_size = initial.size;
            text.color = initial.color;
            text.shadow = initial.shadow;
            Arc::clone_from(&mut text.style, &initial.style);
        }
        if let (Some(image), Some(mode)) = (node.image_mut(), next.image) {
            image.mode = mode;
        }
        if let Some(hidden) = zero_alpha_image {
            if hidden {
                self.scene.zero_alpha_images.insert(id);
            } else {
                self.scene.zero_alpha_images.remove(&id);
            }
        }
        if transform_changed {
            self.semantics_geometry_changed(Some(id));
        }
        if measure_changed {
            self.touch_measure(id)?;
        }
        if paints_inside_owner
            && let Some(cell) = self.list_cell_ancestor(id)
            && self.queue_list_cell_picture_patch(cell)
        {
            self.stage_repaint(id, RepaintReason::STYLE_PAINT);
            self.dirty_picture(cell);
            return Ok(());
        }
        if !topology_changed && !text_changed && !image_changed {
            let patched = if transform_changed {
                !paint_changed && self.update_transform_slot(id)
            } else if clip_path_inset_only {
                !picture_changed
                    && non_clip_layer_effects_same
                    && old_alpha == next.paint.alpha
                    && self.update_clip_path_slot(id)
            } else {
                rect_only && self.update_rect_slot(id)
                    || clip_only && self.update_clip_radius(id)
                    || alpha.is_some_and(|alpha| self.update_opacity_slot(id, alpha))
            };
            if patched {
                return Ok(());
            }
        }
        if picture_changed || text_changed || image_changed {
            self.mark_repaint(id);
        }
        if topology_changed {
            self.repaint_ancestors(id);
        } else if transform_changed || paint_changed {
            self.paint_layer_value();
        }
        Ok(())
    }

    pub(super) fn cancel_transition_motions(&mut self, id: NodeId) {
        self.motion
            .remove_motions_where(crate::motion::MotionEndReason::Cancelled, |motion| {
                motion.node == id && motion.origin == MotionOrigin::Transition
            });
    }

    fn has_transition_motion(&self, id: NodeId, prop: AnimProp) -> bool {
        self.motion.motions.iter().any(|motion| {
            motion.node == id
                && motion.origin == MotionOrigin::Transition
                && motion.prop.conflicts(prop)
        })
    }

    fn cancel_transition_prop(&mut self, id: NodeId, prop: AnimProp) {
        self.motion
            .remove_motions_where(crate::motion::MotionEndReason::Cancelled, |motion| {
                motion.node == id
                    && motion.origin == MotionOrigin::Transition
                    && motion.prop.conflicts(prop)
            });
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "drives a single transitioned scalar property with restore closure"
    )]
    fn drive_scalar_transition(
        &mut self,
        id: NodeId,
        spec: &Transition,
        group: u8,
        anim_prop: AnimProp,
        old_v: f32,
        new_v: f32,
        live_v: f32,
        out: &mut Presentation,
        restore: fn(&mut Presentation, f32),
    ) {
        if (old_v - new_v).abs() > 1e-4 {
            if spec.properties.has(group) && spec.run_ms() > 0.0 && (live_v - new_v).abs() > 1e-4 {
                self.start_motion_entry(
                    id,
                    anim_prop,
                    transition_curve(spec, anim_prop, live_v, new_v),
                    f64::from(spec.delay),
                    MotionOrigin::Transition,
                    None,
                );
                restore(out, live_v);
            } else {
                self.cancel_transition_prop(id, anim_prop);
            }
        } else if self.has_transition_motion(id, anim_prop) {
            restore(out, live_v);
        }
    }

    pub(super) fn drive_transitions(
        &mut self,
        id: NodeId,
        prev: &Presentation,
        next: &Presentation,
        out: &mut Presentation,
        spec: &Transition,
        live: &Presentation,
    ) {
        fn restore_alpha(p: &mut Presentation, v: f32) {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "clamped byte range 0..=255"
            )]
            let b = v.round().clamp(0.0, 255.0) as u8;
            p.paint.alpha = (b < 255).then_some(b);
        }
        fn restore_radius(p: &mut Presentation, v: f32) {
            p.paint.corner_radius = v.max(0.0);
        }
        fn restore_tx(p: &mut Presentation, v: f32) {
            p.transform_mut().translate_x = v;
        }
        fn restore_ty(p: &mut Presentation, v: f32) {
            p.transform_mut().translate_y = v;
        }
        fn restore_rotate(p: &mut Presentation, v: f32) {
            p.transform_mut().rotate_rad = v;
        }
        fn restore_sx(p: &mut Presentation, v: f32) {
            p.transform_mut().scale_x = v;
        }
        fn restore_sy(p: &mut Presentation, v: f32) {
            p.transform_mut().scale_y = v;
        }

        self.drive_scalar_transition(
            id,
            spec,
            TransitionProps::OPACITY,
            AnimProp::Opacity,
            f32::from(prev.paint.alpha.unwrap_or(255)),
            f32::from(next.paint.alpha.unwrap_or(255)),
            f32::from(live.paint.alpha.unwrap_or(255)),
            out,
            restore_alpha,
        );
        self.drive_scalar_transition(
            id,
            spec,
            TransitionProps::SHAPE,
            AnimProp::BorderRadius,
            prev.paint.corner_radius,
            next.paint.corner_radius,
            live.paint.corner_radius,
            out,
            restore_radius,
        );

        let pt = prev.transform.unwrap_or_else(TransformGeom::identity);
        let nt = next.transform.unwrap_or_else(TransformGeom::identity);
        let lt = live.transform.unwrap_or_else(TransformGeom::identity);
        self.drive_scalar_transition(
            id,
            spec,
            TransitionProps::TRANSFORM,
            AnimProp::TranslateX,
            pt.translate_x,
            nt.translate_x,
            lt.translate_x,
            out,
            restore_tx,
        );
        self.drive_scalar_transition(
            id,
            spec,
            TransitionProps::TRANSFORM,
            AnimProp::TranslateY,
            pt.translate_y,
            nt.translate_y,
            lt.translate_y,
            out,
            restore_ty,
        );
        self.drive_scalar_transition(
            id,
            spec,
            TransitionProps::TRANSFORM,
            AnimProp::Rotate,
            pt.rotate_rad,
            nt.rotate_rad,
            lt.rotate_rad,
            out,
            restore_rotate,
        );
        self.drive_scalar_transition(
            id,
            spec,
            TransitionProps::TRANSFORM,
            AnimProp::ScaleX,
            pt.scale_x,
            nt.scale_x,
            lt.scale_x,
            out,
            restore_sx,
        );
        self.drive_scalar_transition(
            id,
            spec,
            TransitionProps::TRANSFORM,
            AnimProp::ScaleY,
            pt.scale_y,
            nt.scale_y,
            lt.scale_y,
            out,
            restore_sy,
        );

        // Color transitions
        if (prev.paint.fill != next.paint.fill)
            && (prev.paint.fill.is_some() || next.paint.fill.is_some())
        {
            let from = live.paint.fill.unwrap_or([0; 4]);
            let to = next.paint.fill.unwrap_or([0; 4]);
            if spec.properties.has(TransitionProps::COLORS) && spec.run_ms() > 0.0 && from != to {
                self.start_color_transition(id, AnimProp::BackgroundColor, from, to, spec);
                out.paint.fill = live.paint.fill;
            } else {
                self.cancel_transition_prop(id, AnimProp::BackgroundColor);
            }
        } else if self.has_transition_motion(id, AnimProp::BackgroundColor) {
            out.paint.fill = live.paint.fill;
        }

        if prev.paint.borders.colors != next.paint.borders.colors {
            let from = live.paint.borders.colors[0];
            let to = next.paint.borders.colors[0];
            if spec.properties.has(TransitionProps::COLORS) && spec.run_ms() > 0.0 && from != to {
                self.start_color_transition(id, AnimProp::BorderColor, from, to, spec);
                out.paint.borders.colors = live.paint.borders.colors;
            } else {
                self.cancel_transition_prop(id, AnimProp::BorderColor);
            }
        } else if self.has_transition_motion(id, AnimProp::BorderColor) {
            out.paint.borders.colors = live.paint.borders.colors;
        }

        if let (Some(pt), Some(nt), Some(lt)) = (&prev.text, &next.text, &live.text) {
            if pt.color != nt.color {
                if spec.properties.has(TransitionProps::COLORS)
                    && spec.run_ms() > 0.0
                    && lt.color != nt.color
                {
                    self.start_color_transition(id, AnimProp::Color, lt.color, nt.color, spec);
                    if let Some(out_text) = out.text.as_mut() {
                        out_text.color = lt.color;
                    }
                } else {
                    self.cancel_transition_prop(id, AnimProp::Color);
                }
            } else if self.has_transition_motion(id, AnimProp::Color)
                && let Some(out_text) = out.text.as_mut()
            {
                out_text.color = lt.color;
            }
        }
    }

    fn start_color_transition(
        &mut self,
        id: NodeId,
        prop: AnimProp,
        from: [u8; 4],
        to: [u8; 4],
        spec: &Transition,
    ) {
        let endpoints = (
            crate::scene::srgb_bytes_to_linear(from),
            crate::scene::srgb_bytes_to_linear(to),
        );
        self.start_motion_entry(
            id,
            prop,
            transition_curve(spec, prop, 0.0, 1.0),
            f64::from(spec.delay),
            MotionOrigin::Transition,
            Some(endpoints),
        );
    }

    pub(in crate::tree) fn settle_style_motion(&mut self, id: NodeId, prop: AnimProp) {
        if (is_transform(prop)
            || matches!(
                prop,
                AnimProp::Opacity
                    | AnimProp::BorderRadius
                    | AnimProp::BackgroundColor
                    | AnimProp::BorderColor
                    | AnimProp::Color
            ))
            && let Ok(slot) = self.style_slot(id)
        {
            let motion = &mut slot.cold_mut().motion;
            motion.retain(|old| !old.conflicts(prop));
            motion.push(prop);
        }
    }

    pub(in crate::tree) fn restore_authored_motion_prop(&mut self, id: NodeId, prop: AnimProp) {
        let Ok(node) = self.node(id) else { return };
        let Some(authored) = self
            .style
            .nodes
            .get(id.index)
            .and_then(|slot| slot.authored())
        else {
            return;
        };
        let mut restored = Presentation::capture(node);
        restored.preserve_channel(authored, prop);
        let _ = self.apply_presentation(id, &restored);
    }
}

fn transition_curve(
    spec: &Transition,
    prop: AnimProp,
    from: f32,
    to: f32,
) -> Box<dyn crate::motion::Simulation> {
    use crate::motion::{Easing, RestThreshold, Spring, Tween};
    match spec.timing_function() {
        TimingFunction::Spring(spring) => Box::new(Spring::from_params(
            from,
            spring.velocity.unwrap_or_default(),
            to,
            spring.stiffness,
            spring.damping,
            spring.mass,
            RestThreshold::for_prop(prop),
        )),
        TimingFunction::CubicBezier(points) => Box::new(Tween {
            from,
            to,
            duration_ms: f64::from(spec.duration),
            easing: Easing::CubicBezier(points),
        }),
    }
}

fn alpha_bucket(alpha: u8) -> u8 {
    if alpha == 0 {
        0
    } else if alpha == 255 {
        2
    } else {
        1
    }
}

pub(super) fn position_bits(index: usize, prev_none: bool, next_none: bool) -> u8 {
    let mut bits = if index.is_multiple_of(2) {
        position::ODD
    } else {
        position::EVEN
    };
    if prev_none {
        bits |= position::FIRST;
    }
    if next_none {
        bits |= position::LAST;
    }
    if prev_none && next_none {
        bits |= position::ONLY;
    }
    bits
}

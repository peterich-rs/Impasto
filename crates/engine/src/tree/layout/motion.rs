use super::{Error, NodeId, PaintFlags, Tree, finite_number};

impl Tree {
    /// Writes each motion's end value, then drops it.
    ///
    /// Springs land on `target`. Friction lands on `x0 + v0 * tau`, clamped to
    /// the scroll limits. Overscroll lands on zero.
    pub fn finish_motions(&mut self) {
        self.finish_motions_with(crate::motion::MotionEndReason::Completed);
    }

    pub fn finish_motions_with(&mut self, reason: crate::motion::MotionEndReason) {
        self.constraints.finish_motions();
        let motions = self.motion.motions.take_all();
        for motion in motions {
            self.motion
                .record_motion_end(motion.id, motion.node, motion.prop, reason);
            let value = match motion.prop {
                crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY => 0.0,
                crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY => {
                    let (max_x, max_y) = self.scroll_limits(motion.node);
                    let limit = if motion.prop == crate::motion::AnimProp::ScrollX {
                        max_x
                    } else {
                        max_y
                    };
                    motion.simulation.terminal().clamp(0.0, limit.max(0.0))
                }
                _ => motion.simulation.terminal(),
            };
            let _ = self.apply_motion(motion.node, motion.prop, value, motion.color_endpoints);
            if motion.origin == super::super::MotionOrigin::Imperative {
                self.settle_style_motion(motion.node, motion.prop);
            }
        }
        self.finish_motion_graph(reason);
    }

    /// A spring, coast, timeline, or overscroll return is still sampling.
    ///
    /// The session asks for another frame while this is true. Scroll coast is
    /// not the only motion that has to keep moving on a static page.
    pub fn motion_active(&self) -> bool {
        !self.motion.motions.is_empty()
            || self.motion.graph_engine.is_active()
            || self.constraints.animating()
    }

    /// Current sample of the motion on this property, if it is still running.
    pub fn motion_position(&self, id: NodeId, prop: crate::motion::AnimProp) -> Option<f32> {
        self.motion_state(id, prop).map(|(x, _)| x)
    }

    /// Current `(position, velocity_per_ms)` of an active motion on `(id, prop)`.
    pub fn motion_state(&self, id: NodeId, prop: crate::motion::AnimProp) -> Option<(f32, f32)> {
        let motion = self
            .motion
            .motions
            .iter()
            .find(|motion| motion.node == id && motion.prop == prop)?;
        let time_ms = (self.motion.clock_ms - motion.started_ms).max(0.0);
        Some((motion.simulation.x(time_ms), motion.simulation.dx(time_ms)))
    }

    /// Updates the time base for new motions without sampling existing ones.
    pub fn set_motion_clock(&mut self, target_ms: f64) {
        if target_ms.is_finite() {
            self.motion.clock_ms = target_ms;
        }
    }

    /// Samples every active motion at `target_ms`. Returns whether any remain.
    pub fn tick_motions(&mut self, target_ms: f64) -> bool {
        if !target_ms.is_finite() {
            return self.motion_active();
        }
        self.motion.clock_ms = target_ms;
        let mut index = 0;
        while index < self.motion.motions.len() {
            let started = self.motion.motions[index].started_ms;
            if target_ms < started {
                index += 1;
                continue;
            }
            let t = (target_ms - started).max(0.0);
            let mut value = self.motion.motions[index].simulation.x(t);
            let mut finished = self.motion.motions[index].simulation.done(t);
            let velocity = self.motion.motions[index].simulation.dx(t);
            let node = self.motion.motions[index].node;
            let prop = self.motion.motions[index].prop;
            let snap = self.motion.motions[index].snap;
            let color_endpoints = self.motion.motions[index].color_endpoints;
            let origin = self.motion.motions[index].origin;
            if matches!(
                prop,
                crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY
            ) {
                let previous = self
                    .node(node)
                    .ok()
                    .map(|sampled| sampled.overscroll())
                    .unwrap_or((0.0, 0.0));
                let previous = if prop == crate::motion::AnimProp::OverscrollX {
                    previous.0
                } else {
                    previous.1
                };
                if previous * value < 0.0 {
                    value = 0.0;
                    finished = true;
                }
            }
            let stop = self.apply_motion(node, prop, value, color_endpoints) || finished;
            if stop {
                if origin == super::super::MotionOrigin::Imperative {
                    self.settle_style_motion(node, prop);
                }
                let ended = self.motion.motions.remove(index);
                self.motion.record_motion_end(
                    ended.id,
                    node,
                    prop,
                    crate::motion::MotionEndReason::Completed,
                );
                if matches!(
                    prop,
                    crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY
                ) {
                    self.settle_scroll_pixels(node);
                    self.after_scroll_motion(node, prop, velocity, snap);
                } else if matches!(
                    prop,
                    crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY
                ) {
                    // The sample that crosses the settle threshold is not zero.
                    // Land on the target, then let the phase notice carry that zero.
                    let _ = self.apply_overscroll(node, prop, 0.0);
                    self.sync_scroll_phase(node);
                }
            } else {
                index += 1;
            }
        }
        self.tick_motion_graph(target_ms);
        self.motion_active()
    }

    /// Motions that naturally completed or finished since the last take.
    pub fn take_motion_ends(&mut self) -> Vec<(NodeId, crate::motion::AnimProp)> {
        self.take_motion_end_events()
            .into_iter()
            .filter(|event| event.reason.is_finished())
            .map(|event| (event.node, event.prop))
            .collect()
    }

    #[doc(hidden)]
    pub fn take_motion_end_ids(
        &mut self,
    ) -> Vec<(
        crate::scene::CompositorTrackId,
        NodeId,
        crate::motion::AnimProp,
    )> {
        self.take_motion_end_events()
            .into_iter()
            .map(|event| (event.id, event.node, event.prop))
            .collect()
    }

    /// All motion termination events (completed, cancelled, interrupted, removed, reduced).
    pub fn take_motion_end_events(&mut self) -> Vec<crate::motion::MotionEndEvent> {
        std::mem::take(&mut self.motion.motion_ends)
    }

    /// Replaces any motion of `prop` on `id`, starting at the current motion clock.
    pub fn animate(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        simulation: Box<dyn crate::motion::Simulation>,
    ) -> crate::scene::CompositorTrackId {
        self.start_motion(id, prop, simulation, 0.0)
    }

    pub(in crate::tree) fn start_motion(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        simulation: Box<dyn crate::motion::Simulation>,
        delay_ms: f64,
    ) -> crate::scene::CompositorTrackId {
        self.start_motion_entry(
            id,
            prop,
            simulation,
            delay_ms,
            super::super::MotionOrigin::Imperative,
            None,
        )
    }

    pub(in crate::tree) fn start_motion_entry(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        simulation: Box<dyn crate::motion::Simulation>,
        delay_ms: f64,
        origin: super::super::MotionOrigin,
        color_endpoints: Option<([f32; 4], [f32; 4])>,
    ) -> crate::scene::CompositorTrackId {
        self.motion
            .remove_motions_where(crate::motion::MotionEndReason::Interrupted, |motion| {
                motion.node == id && motion.prop.conflicts(prop)
            });
        self.motion.next_motion_id = self.motion.next_motion_id.wrapping_add(1).max(1);
        let track = crate::scene::CompositorTrackId(self.motion.next_motion_id);
        let started_ms = self.motion.clock_ms + delay_ms;
        self.motion
            .motions
            .push(super::super::scroll::ActiveMotion {
                id: track,
                started_ms,
                node: id,
                prop,
                simulation,
                snap: false,
                origin,
                color_endpoints,
            });
        track
    }

    /// Starts a fixed-duration motion using the same scene clock as springs.
    pub fn animate_timing(
        &mut self,
        node: NodeId,
        prop: crate::motion::AnimProp,
        tween: crate::motion::Tween,
        delay_ms: f64,
    ) -> Result<crate::scene::CompositorTrackId, Error> {
        self.node(node)?;
        if prop.is_color()
            || !tween.from.is_finite()
            || !tween.to.is_finite()
            || !tween.duration_ms.is_finite()
            || tween.duration_ms < 0.0
            || !delay_ms.is_finite()
            || delay_ms < 0.0
            || !tween.easing.is_valid()
        {
            return Err(Error::BadNumber);
        }
        Ok(self.start_motion(node, prop, Box::new(tween), delay_ms))
    }

    /// Starts a fixed-duration color motion in premultiplied linear sRGB space.
    #[expect(
        clippy::too_many_arguments,
        reason = "matches animate_timing parameters with separate start/end RGBA colors"
    )]
    pub fn animate_color(
        &mut self,
        node: NodeId,
        prop: crate::motion::AnimProp,
        from: [u8; 4],
        to: [u8; 4],
        duration_ms: f64,
        easing: crate::motion::Easing,
        delay_ms: f64,
    ) -> Result<crate::scene::CompositorTrackId, Error> {
        self.animate_color_with_origin(
            node,
            prop,
            from,
            to,
            duration_ms,
            easing,
            delay_ms,
            super::super::MotionOrigin::Imperative,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared color track constructor parameterized by MotionOrigin"
    )]
    pub(in crate::tree) fn animate_color_with_origin(
        &mut self,
        node: NodeId,
        prop: crate::motion::AnimProp,
        from: [u8; 4],
        to: [u8; 4],
        duration_ms: f64,
        easing: crate::motion::Easing,
        delay_ms: f64,
        origin: super::super::MotionOrigin,
    ) -> Result<crate::scene::CompositorTrackId, Error> {
        self.node(node)?;
        if !prop.is_color()
            || !duration_ms.is_finite()
            || duration_ms < 0.0
            || !delay_ms.is_finite()
            || delay_ms < 0.0
            || !easing.is_valid()
        {
            return Err(Error::BadNumber);
        }
        if matches!(
            prop,
            crate::motion::AnimProp::BackgroundColor | crate::motion::AnimProp::BorderColor
        ) {
            self.arm_paint_slot_for_motion(node);
        }
        let endpoints = (
            crate::scene::srgb_bytes_to_linear(from),
            crate::scene::srgb_bytes_to_linear(to),
        );
        let tween = crate::motion::Tween {
            from: 0.0,
            to: 1.0,
            duration_ms,
            easing,
        };
        Ok(self.start_motion_entry(
            node,
            prop,
            Box::new(tween),
            delay_ms,
            origin,
            Some(endpoints),
        ))
    }

    pub fn cancel_motion(&mut self, id: crate::scene::CompositorTrackId) {
        let Some(position) = self
            .motion
            .motions
            .iter()
            .position(|motion| motion.id == id)
        else {
            return;
        };
        let removed = self.motion.motions.remove(position);
        self.motion.record_motion_end(
            removed.id,
            removed.node,
            removed.prop,
            crate::motion::MotionEndReason::Cancelled,
        );
        if removed.origin == super::super::MotionOrigin::Transition {
            self.restore_authored_motion_prop(removed.node, removed.prop);
        }
    }

    pub fn has_motion(&self, id: crate::scene::CompositorTrackId) -> bool {
        self.motion.motions.iter().any(|motion| motion.id == id)
    }

    pub(in crate::tree) fn animate_snap(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        simulation: Box<dyn crate::motion::Simulation>,
    ) {
        self.animate(id, prop, simulation);
        if let Some(motion) = self
            .motion
            .motions
            .iter_mut()
            .rev()
            .find(|motion| motion.node == id && motion.prop == prop)
        {
            motion.snap = true;
        }
    }

    pub(in crate::tree) fn apply_motion(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        value: f32,
        color_endpoints: Option<([f32; 4], [f32; 4])>,
    ) -> bool {
        self.motion.applying_motion = true;
        let stop = match prop {
            crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY => {
                self.apply_scroll(id, prop, value)
            }
            crate::motion::AnimProp::Opacity => {
                let alpha = crate::scene::compositor_alpha(value);
                self.write_alpha(id, alpha).is_err()
            }
            crate::motion::AnimProp::TranslateX
            | crate::motion::AnimProp::TranslateY
            | crate::motion::AnimProp::Rotate
            | crate::motion::AnimProp::Scale
            | crate::motion::AnimProp::ScaleX
            | crate::motion::AnimProp::ScaleY => self.apply_transform_prop(id, prop, value),
            crate::motion::AnimProp::BorderRadius => self.set_radius(id, value.max(0.0)).is_err(),
            crate::motion::AnimProp::BackgroundColor
            | crate::motion::AnimProp::BorderColor
            | crate::motion::AnimProp::Color => {
                self.apply_color_motion(id, prop, value, color_endpoints)
            }
            crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY => {
                self.apply_overscroll(id, prop, value)
            }
            crate::motion::AnimProp::ShaderUniform(index) => {
                self.apply_shader_uniform(id, index, value)
            }
        };
        self.motion.applying_motion = false;
        stop
    }

    fn apply_color_motion(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        t: f32,
        endpoints: Option<([f32; 4], [f32; 4])>,
    ) -> bool {
        let Some((from, to)) = endpoints else {
            return true;
        };
        let t = t.clamp(0.0, 1.0);
        let rgba = crate::scene::linear_color_bytes([
            from[0] + (to[0] - from[0]) * t,
            from[1] + (to[1] - from[1]) * t,
            from[2] + (to[2] - from[2]) * t,
            from[3] + (to[3] - from[3]) * t,
        ]);
        match prop {
            crate::motion::AnimProp::BackgroundColor => {
                let Ok(mut node) = self.node_mut(id) else {
                    return true;
                };
                node.write_paint(|paint| paint.fill = Some(rgba));
                if !self.update_rect_slot(id) {
                    self.mark_repaint(id);
                }
                false
            }
            crate::motion::AnimProp::BorderColor => {
                let Ok(mut node) = self.node_mut(id) else {
                    return true;
                };
                node.write_paint(|paint| paint.borders.colors = [rgba; 4]);
                if !self.update_rect_slot(id) {
                    self.mark_repaint(id);
                }
                false
            }
            crate::motion::AnimProp::Color => self.set_color(id, rgba).is_err(),
            _ => true,
        }
    }

    pub(in crate::tree) fn apply_transform_prop(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        value: f32,
    ) -> bool {
        let Ok(node) = self.node(id) else {
            return true;
        };
        let current = node.transform();
        let mut translate_x = current.translate_x;
        let mut translate_y = current.translate_y;
        let mut rotate = current.rotate_rad;
        let mut scale = [current.scale_x, current.scale_y];
        match prop {
            crate::motion::AnimProp::TranslateX => translate_x = value,
            crate::motion::AnimProp::TranslateY => translate_y = value,
            crate::motion::AnimProp::Rotate => rotate = value,
            crate::motion::AnimProp::Scale => scale = [value; 2],
            crate::motion::AnimProp::ScaleX => scale[0] = value,
            crate::motion::AnimProp::ScaleY => scale[1] = value,
            _ => return true,
        }
        self.set_transform_channels(id, translate_x, translate_y, rotate, scale)
            .is_err()
    }

    /// Paint transform. Scale is uniform. Rotation is clockwise radians.
    ///
    /// Does not mark Taffy dirty. Hit testing inverts this transform.
    pub fn set_transform(
        &mut self,
        id: NodeId,
        translate_x: f32,
        translate_y: f32,
        rotate_rad: f32,
        scale: f32,
    ) -> Result<(), Error> {
        self.set_transform_channels(id, translate_x, translate_y, rotate_rad, [scale; 2])
    }

    pub(super) fn set_transform_channels(
        &mut self,
        id: NodeId,
        translate_x: f32,
        translate_y: f32,
        rotate_rad: f32,
        scale: [f32; 2],
    ) -> Result<(), Error> {
        finite_number(translate_x)?;
        finite_number(translate_y)?;
        finite_number(rotate_rad)?;
        finite_number(scale[0])?;
        finite_number(scale[1])?;
        if self.node(id)?.paint_flags().contains(PaintFlags::TRANSFORM) {
            let geom = self.node(id)?.transform();
            if geom.translate_x == translate_x
                && geom.translate_y == translate_y
                && geom.rotate_rad == rotate_rad
                && geom.scale_x == scale[0]
                && geom.scale_y == scale[1]
            {
                return Ok(());
            }
        }
        let was_identity = self.node(id)?.transform().is_identity();
        {
            let mut node = self.node_mut(id)?;
            if node.as_ref().transform_geom().is_none()
                && translate_x == 0.0
                && translate_y == 0.0
                && rotate_rad == 0.0
                && scale == [1.0; 2]
            {
                return Ok(());
            }
            let geom = node.ensure_transform(super::super::node::TransformGeom::centered);
            geom.translate_x = translate_x;
            geom.translate_y = translate_y;
            geom.rotate_rad = rotate_rad;
            [geom.scale_x, geom.scale_y] = scale;
            node.paint_flags_mut().insert(PaintFlags::TRANSFORM);
        }
        self.semantics_geometry_changed(Some(id));
        let is_identity = self.node(id)?.transform().is_identity();
        if was_identity == is_identity {
            if !self.update_transform_slot(id) {
                self.paint_layer_value();
            }
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }
}

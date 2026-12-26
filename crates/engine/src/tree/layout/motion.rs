use super::{Error, NodeId, PaintFlags, Tree, finite_number};

/// Writes each motion's end value, then drops it.
///
/// Springs land on `target`. Friction lands on `x0 + v0 * tau`, clamped to
/// the scroll limits. Overscroll lands on zero.
pub(in crate::tree) fn finish_motions(tree: &mut Tree) {
    finish_motions_with(tree, crate::motion::MotionEndReason::Completed);
}

pub(in crate::tree) fn finish_motions_with(
    tree: &mut Tree,
    reason: crate::motion::MotionEndReason,
) {
    tree.constraints.finish_motions();
    let motions = tree.motion.motions.take_all();
    for motion in motions {
        tree.motion
            .record_motion_end(motion.id, motion.node, motion.prop, reason);
        let value = match motion.prop {
            crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY => 0.0,
            crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY => {
                let (max_x, max_y) = tree.scroll_limits(motion.node);
                let limit = if motion.prop == crate::motion::AnimProp::ScrollX {
                    max_x
                } else {
                    max_y
                };
                motion.simulation.terminal().clamp(0.0, limit.max(0.0))
            }
            _ => motion.simulation.terminal(),
        };
        let _ = apply_motion(
            tree,
            motion.node,
            motion.prop,
            value,
            motion.color_endpoints,
        );
        if motion.origin == super::super::MotionOrigin::Imperative {
            tree.settle_style_motion(motion.node, motion.prop);
        }
    }
    super::super::motion_graph::finish_motion_graph(tree, reason);
}

/// A spring, coast, timeline, or overscroll return is still sampling.
///
/// The session asks for another frame while this is true. Scroll coast is
/// not the only motion that has to keep moving on a static page.
pub(in crate::tree) fn motion_active(tree: &Tree) -> bool {
    !tree.motion.motions.is_empty()
        || tree.motion.graph_engine.is_active()
        || tree.constraints.animating()
}

/// Current sample of the motion on this property, if it is still running.
pub(in crate::tree) fn motion_position(
    tree: &Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
) -> Option<f32> {
    motion_state(tree, id, prop).map(|(x, _)| x)
}

/// Current `(position, velocity_per_ms)` of an active motion on `(id, prop)`.
pub(in crate::tree) fn motion_state(
    tree: &Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
) -> Option<(f32, f32)> {
    let motion = tree
        .motion
        .motions
        .iter()
        .find(|motion| motion.node == id && motion.prop == prop)?;
    let time_ms = (tree.motion.clock_ms - motion.started_ms).max(0.0);
    Some((motion.simulation.x(time_ms), motion.simulation.dx(time_ms)))
}

/// Updates the time base for new motions without sampling existing ones.
pub(in crate::tree) fn set_motion_clock(tree: &mut Tree, target_ms: f64) {
    if target_ms.is_finite() {
        tree.motion.clock_ms = target_ms;
    }
}

/// Samples every active motion at `target_ms`. Returns whether any remain.
pub(in crate::tree) fn tick_motions(tree: &mut Tree, target_ms: f64) -> bool {
    if !target_ms.is_finite() {
        return motion_active(tree);
    }
    tree.motion.clock_ms = target_ms;
    let mut index = 0;
    while index < tree.motion.motions.len() {
        let started = tree.motion.motions[index].started_ms;
        if target_ms < started {
            index += 1;
            continue;
        }
        let t = (target_ms - started).max(0.0);
        let mut value = tree.motion.motions[index].simulation.x(t);
        let mut finished = tree.motion.motions[index].simulation.done(t);
        let velocity = tree.motion.motions[index].simulation.dx(t);
        let node = tree.motion.motions[index].node;
        let prop = tree.motion.motions[index].prop;
        let snap = tree.motion.motions[index].snap;
        let color_endpoints = tree.motion.motions[index].color_endpoints;
        let origin = tree.motion.motions[index].origin;
        if matches!(
            prop,
            crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY
        ) {
            let previous = tree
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
        let stop = apply_motion(tree, node, prop, value, color_endpoints) || finished;
        if stop {
            if origin == super::super::MotionOrigin::Imperative {
                tree.settle_style_motion(node, prop);
            }
            let ended = tree.motion.motions.remove(index);
            tree.motion.record_motion_end(
                ended.id,
                node,
                prop,
                crate::motion::MotionEndReason::Completed,
            );
            if matches!(
                prop,
                crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY
            ) {
                super::super::scroll::settle_scroll_pixels(tree, node);
                super::super::scroll::after_scroll_motion(tree, node, prop, velocity, snap);
            } else if matches!(
                prop,
                crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY
            ) {
                // The sample that crosses the settle threshold is not zero.
                // Land on the target, then let the phase notice carry that zero.
                let _ = super::super::scroll::apply_overscroll(tree, node, prop, 0.0);
                super::super::scroll::sync_scroll_phase(tree, node);
            }
        } else {
            index += 1;
        }
    }
    super::super::motion_graph::tick_motion_graph(tree, target_ms);
    motion_active(tree)
}

/// Motions that naturally completed or finished since the last take.
pub(in crate::tree) fn take_motion_ends(tree: &mut Tree) -> Vec<(NodeId, crate::motion::AnimProp)> {
    take_motion_end_events(tree)
        .into_iter()
        .filter(|event| event.reason.is_finished())
        .map(|event| (event.node, event.prop))
        .collect()
}

pub(in crate::tree) fn take_motion_end_ids(
    tree: &mut Tree,
) -> Vec<(
    crate::scene::CompositorTrackId,
    NodeId,
    crate::motion::AnimProp,
)> {
    take_motion_end_events(tree)
        .into_iter()
        .map(|event| (event.id, event.node, event.prop))
        .collect()
}

/// All motion termination events (completed, cancelled, interrupted, removed, reduced).
pub(in crate::tree) fn take_motion_end_events(
    tree: &mut Tree,
) -> Vec<crate::motion::MotionEndEvent> {
    std::mem::take(&mut tree.motion.motion_ends)
}

/// Replaces any motion of `prop` on `id`, starting at the current motion clock.
pub(in crate::tree) fn animate(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    simulation: Box<dyn crate::motion::Simulation>,
) -> crate::scene::CompositorTrackId {
    start_motion(tree, id, prop, simulation, 0.0)
}

pub(in crate::tree) fn start_motion(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    simulation: Box<dyn crate::motion::Simulation>,
    delay_ms: f64,
) -> crate::scene::CompositorTrackId {
    start_motion_entry(
        tree,
        id,
        prop,
        simulation,
        delay_ms,
        super::super::MotionOrigin::Imperative,
        None,
    )
}

pub(in crate::tree) fn start_motion_entry(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    simulation: Box<dyn crate::motion::Simulation>,
    delay_ms: f64,
    origin: super::super::MotionOrigin,
    color_endpoints: Option<([f32; 4], [f32; 4])>,
) -> crate::scene::CompositorTrackId {
    tree.motion
        .remove_motions_where(crate::motion::MotionEndReason::Interrupted, |motion| {
            motion.node == id && motion.prop.conflicts(prop)
        });
    tree.motion.next_motion_id = tree.motion.next_motion_id.wrapping_add(1).max(1);
    let track = crate::scene::CompositorTrackId(tree.motion.next_motion_id);
    let started_ms = tree.motion.clock_ms + delay_ms;
    tree.store
        .nodes
        .add_presence(id.index, crate::tree::node::NodePresenceFlags::HAS_MOTION);
    tree.motion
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
pub(in crate::tree) fn animate_timing(
    tree: &mut Tree,
    node: NodeId,
    prop: crate::motion::AnimProp,
    tween: crate::motion::Tween,
    delay_ms: f64,
) -> Result<crate::scene::CompositorTrackId, Error> {
    tree.node(node)?;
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
    Ok(start_motion(tree, node, prop, Box::new(tween), delay_ms))
}

/// Starts a fixed-duration color motion in premultiplied linear sRGB space.
#[expect(
    clippy::too_many_arguments,
    reason = "matches animate_timing parameters with separate start/end RGBA colors"
)]
pub(in crate::tree) fn animate_color(
    tree: &mut Tree,
    node: NodeId,
    prop: crate::motion::AnimProp,
    from: [u8; 4],
    to: [u8; 4],
    duration_ms: f64,
    easing: crate::motion::Easing,
    delay_ms: f64,
) -> Result<crate::scene::CompositorTrackId, Error> {
    animate_color_with_origin(
        tree,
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
    tree: &mut Tree,
    node: NodeId,
    prop: crate::motion::AnimProp,
    from: [u8; 4],
    to: [u8; 4],
    duration_ms: f64,
    easing: crate::motion::Easing,
    delay_ms: f64,
    origin: super::super::MotionOrigin,
) -> Result<crate::scene::CompositorTrackId, Error> {
    tree.node(node)?;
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
        super::super::record::arm_retained_rect_for_motion(tree, node);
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
    Ok(start_motion_entry(
        tree,
        node,
        prop,
        Box::new(tween),
        delay_ms,
        origin,
        Some(endpoints),
    ))
}

pub(in crate::tree) fn cancel_motion(tree: &mut Tree, id: crate::scene::CompositorTrackId) {
    let Some(position) = tree
        .motion
        .motions
        .iter()
        .position(|motion| motion.id == id)
    else {
        return;
    };
    let removed = tree.motion.motions.remove(position);
    tree.motion.record_motion_end(
        removed.id,
        removed.node,
        removed.prop,
        crate::motion::MotionEndReason::Cancelled,
    );
    if removed.origin == super::super::MotionOrigin::Transition {
        tree.restore_authored_motion_prop(removed.node, removed.prop);
    }
}

pub(in crate::tree) fn has_motion(tree: &Tree, id: crate::scene::CompositorTrackId) -> bool {
    tree.motion.motions.iter().any(|motion| motion.id == id)
}

pub(in crate::tree) fn animate_snap(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    simulation: Box<dyn crate::motion::Simulation>,
) {
    animate(tree, id, prop, simulation);
    if let Some(motion) = tree
        .motion
        .motions
        .iter_mut()
        .rev()
        .find(|motion| motion.node == id && motion.prop == prop)
    {
        motion.snap = true;
    }
}

struct ApplyingMotionGuard<'a>(&'a mut Tree);

impl std::ops::Deref for ApplyingMotionGuard<'_> {
    type Target = Tree;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl std::ops::DerefMut for ApplyingMotionGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}

impl Drop for ApplyingMotionGuard<'_> {
    fn drop(&mut self) {
        self.0.motion.applying_motion = false;
    }
}

pub(in crate::tree) fn apply_motion(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    value: f32,
    color_endpoints: Option<([f32; 4], [f32; 4])>,
) -> bool {
    tree.motion.applying_motion = true;
    let mut guard = ApplyingMotionGuard(tree);
    match prop {
        crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY => {
            super::super::scroll::apply_scroll(&mut guard, id, prop, value)
        }
        crate::motion::AnimProp::Opacity => {
            let alpha = crate::scene::opacity_to_alpha_u8(value);
            guard.write_alpha(id, alpha).is_err()
        }
        crate::motion::AnimProp::TranslateX
        | crate::motion::AnimProp::TranslateY
        | crate::motion::AnimProp::Rotate
        | crate::motion::AnimProp::Scale
        | crate::motion::AnimProp::ScaleX
        | crate::motion::AnimProp::ScaleY => apply_transform_prop(&mut guard, id, prop, value),
        crate::motion::AnimProp::BorderRadius => guard.set_radius(id, value.max(0.0)).is_err(),
        crate::motion::AnimProp::BackgroundColor
        | crate::motion::AnimProp::BorderColor
        | crate::motion::AnimProp::Color => {
            apply_color_motion(&mut guard, id, prop, value, color_endpoints)
        }
        crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY => {
            super::super::scroll::apply_overscroll(&mut guard, id, prop, value)
        }
        crate::motion::AnimProp::ShaderUniform(index) => {
            super::super::shader::apply_shader_uniform(&mut guard, id, index, value)
        }
    }
}

fn apply_color_motion(
    tree: &mut Tree,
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
            let Ok(mut node) = tree.node_mut(id) else {
                return true;
            };
            node.write_paint(|paint| paint.fill = Some(rgba));
            if !super::super::record::update_retained_rect(tree, id) {
                tree.mark_repaint(id);
            }
            false
        }
        crate::motion::AnimProp::BorderColor => {
            let Ok(mut node) = tree.node_mut(id) else {
                return true;
            };
            node.write_paint(|paint| paint.borders.colors = [rgba; 4]);
            if !super::super::record::update_retained_rect(tree, id) {
                tree.mark_repaint(id);
            }
            false
        }
        crate::motion::AnimProp::Color => tree.set_color(id, rgba).is_err(),
        _ => true,
    }
}

pub(in crate::tree) fn apply_transform_prop(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    value: f32,
) -> bool {
    let Ok(node) = tree.node(id) else {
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
    set_transform_channels(tree, id, translate_x, translate_y, rotate, scale).is_err()
}

/// Paint transform. Scale is uniform. Rotation is clockwise radians.
///
/// Does not mark Taffy dirty. Hit testing inverts this transform.
pub(in crate::tree) fn set_transform(
    tree: &mut Tree,
    id: NodeId,
    translate_x: f32,
    translate_y: f32,
    rotate_rad: f32,
    scale: f32,
) -> Result<(), Error> {
    set_transform_channels(tree, id, translate_x, translate_y, rotate_rad, [scale; 2])
}

fn set_transform_channels(
    tree: &mut Tree,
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
    if tree.node(id)?.paint_flags().contains(PaintFlags::TRANSFORM) {
        let geom = tree.node(id)?.transform();
        if geom.translate_x == translate_x
            && geom.translate_y == translate_y
            && geom.rotate_rad == rotate_rad
            && geom.scale_x == scale[0]
            && geom.scale_y == scale[1]
        {
            return Ok(());
        }
    }
    let was_identity = tree.node(id)?.transform().is_identity();
    {
        let mut node = tree.node_mut(id)?;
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
    tree.semantics_geometry_changed(Some(id));
    let is_identity = tree.node(id)?.transform().is_identity();
    let persistent_layer = tree
        .scene
        .motion_layers
        .get(&id)
        .is_some_and(|layers| layers.linked_transform);
    if was_identity == is_identity || persistent_layer {
        if !super::super::record::update_transform_slot(tree, id) {
            if was_identity == is_identity {
                tree.paint_layer_value();
            } else {
                tree.repaint_ancestors(id);
            }
        }
    } else {
        tree.repaint_ancestors(id);
    }
    Ok(())
}

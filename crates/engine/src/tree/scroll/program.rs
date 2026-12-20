use super::motion_list::{is_scroll_motion, resting_spring};
use crate::Error;
use crate::tree::layout::{finite_number, nearest_offset};
use crate::tree::node::{Kind, NodeMut};
use crate::tree::{NodeId, Tree};

/// Starts coasting. Speeds are scene points per millisecond.
///
/// The finger velocity is negated: a positive drag speed decreases the offset,
/// matching the previous step. A slow release stops.
pub(super) fn arm_fling(tree: &mut Tree, id: NodeId, vx: f32, vy: f32) -> Result<(), Error> {
    if tree.node(id)?.kind() != Kind::Scroll {
        return Err(Error::WrongKind);
    }
    let axis = super::physics::axis_of(&tree.store, id);
    tree.motion
        .remove_motions_where(crate::motion::MotionEndReason::Interrupted, |motion| {
            motion.node == id
                && matches!(
                    motion.prop,
                    crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY
                )
        });
    if axis.allows_x() {
        arm_scroll_axis(tree, id, crate::motion::AnimProp::ScrollX, vx);
    }
    if axis.allows_y() {
        arm_scroll_axis(tree, id, crate::motion::AnimProp::ScrollY, vy);
    }
    super::tick::sync_scroll_phase(tree, id);
    Ok(())
}

/// Stops coast, snap, and overscroll springs on `id` only.
pub(super) fn stop_scroll(tree: &mut Tree, id: NodeId) -> Result<(), Error> {
    if tree.node(id)?.kind() != Kind::Scroll {
        return Err(Error::WrongKind);
    }
    tree.motion
        .motions
        .retain(|motion| motion.node != id || !is_scroll_motion(motion.prop));
    super::tick::note_scroll_phase(tree, id, crate::motion::ScrollPhase::Idle, 0.0, 0.0);
    Ok(())
}

/// Springs the offset to `(x, y)` using this scroll's spring, or the given pair when set.
pub(super) fn set_page_anchor(tree: &mut Tree, id: NodeId, page: Option<u32>) -> Result<(), Error> {
    tree.node_mut(id)?
        .scroll_mut()
        .ok_or(Error::WrongKind)?
        .page_anchor = page;
    Ok(())
}

pub(super) fn scroll_to(
    tree: &mut Tree,
    id: NodeId,
    x: f32,
    y: f32,
    motion: crate::motion::ScrollMotion,
) -> Result<(), Error> {
    finite_number(x)?;
    finite_number(y)?;
    if let crate::motion::ScrollMotion::Spring { stiffness, damping } = motion
        && (!stiffness.is_finite() || stiffness <= 0.0 || !damping.is_finite() || damping <= 0.0)
    {
        return Err(Error::BadNumber);
    }
    if tree.node(id)?.kind() != Kind::Scroll {
        return Err(Error::WrongKind);
    }
    let (max_x, max_y) = tree.scroll_limits(id);
    let (ox, oy) = tree.scroll_offset(id)?;
    let axis = super::physics::axis_of(&tree.store, id);
    let x = if axis.allows_x() {
        x.clamp(0.0, max_x.max(0.0))
    } else {
        ox
    };
    let y = if axis.allows_y() {
        y.clamp(0.0, max_y.max(0.0))
    } else {
        oy
    };
    if (ox - x).abs() < f32::EPSILON && (oy - y).abs() < f32::EPSILON {
        cancel_scroll_motion(tree, id);
        super::tick::sync_scroll_phase(tree, id);
        return Ok(());
    }
    let (stiffness, damping) = match motion {
        crate::motion::ScrollMotion::Instant => {
            cancel_scroll_motion(tree, id);
            tree.set_scroll_offset(id, x, y)?;
            super::tick::sync_scroll_phase(tree, id);
            return Ok(());
        }
        crate::motion::ScrollMotion::DefaultSpring => {
            let physics = super::physics::scroll_physics(tree, id).unwrap_or_default();
            (physics.snap_stiffness, physics.snap_damping)
        }
        crate::motion::ScrollMotion::Spring { stiffness, damping } => (stiffness, damping),
    };
    let (vx, vy) = {
        let mut vx = 0.0f32;
        let mut vy = 0.0f32;
        for motion in tree.motion.motions.iter() {
            if motion.node != id {
                continue;
            }
            let elapsed = (tree.motion.clock_ms - motion.started_ms).max(0.0);
            match motion.prop {
                crate::motion::AnimProp::ScrollX => vx = motion.simulation.dx(elapsed),
                crate::motion::AnimProp::ScrollY => vy = motion.simulation.dx(elapsed),
                _ => {}
            }
        }
        (vx, vy)
    };
    cancel_scroll_motion(tree, id);
    let mut sx = resting_spring(ox, x, stiffness, damping);
    sx.v0 = vx;
    let mut sy = resting_spring(oy, y, stiffness, damping);
    sy.v0 = vy;
    spring_axis(tree, id, crate::motion::AnimProp::ScrollX, sx, false);
    spring_axis(tree, id, crate::motion::AnimProp::ScrollY, sy, false);
    super::tick::note_scroll_phase(tree, id, crate::motion::ScrollPhase::Settling, 0.0, 0.0);
    Ok(())
}

/// Friction asymptote clamped to the scroll limits. `None` when this scroll
/// is not coasting. Callers treat the pair as an upper bound on the offset.
pub(super) fn fling_target(tree: &Tree, id: NodeId) -> Option<(f32, f32)> {
    if tree.node(id).ok()?.kind() != Kind::Scroll {
        return None;
    }
    let (mut x, mut y) = tree.scroll_offset(id).ok()?;
    let mut coasting = false;
    for motion in &tree.motion.motions {
        if motion.node != id {
            continue;
        }
        match motion.prop {
            crate::motion::AnimProp::ScrollX => {
                x = motion.simulation.terminal();
                coasting = true;
            }
            crate::motion::AnimProp::ScrollY => {
                y = motion.simulation.terminal();
                coasting = true;
            }
            _ => {}
        }
    }
    if !coasting {
        return None;
    }
    let (max_x, max_y) = tree.scroll_limits(id);
    Some((x.clamp(0.0, max_x.max(0.0)), y.clamp(0.0, max_y.max(0.0))))
}

/// Springs the nearest scroll ancestors so `id` sits on `edge`.
/// `Ok(false)` when nothing in the parent chain can scroll.
pub(super) fn scroll_into_view(
    tree: &mut Tree,
    id: NodeId,
    edge: crate::tree::ScrollEdge,
) -> Result<bool, Error> {
    tree.node(id)?;
    let mut scrolls = Vec::new();
    let mut parent = tree.node(id)?.parent();
    while let Some(current) = parent {
        if tree.node(current)?.kind() == Kind::Scroll {
            scrolls.push(current);
        }
        parent = tree.node(current)?.parent();
    }
    if scrolls.is_empty() {
        return Ok(false);
    }
    for scroll in scrolls {
        reveal(tree, id, scroll, edge)?;
    }
    Ok(true)
}

pub(super) fn reveal(
    tree: &mut Tree,
    id: NodeId,
    scroll: NodeId,
    edge: crate::tree::ScrollEdge,
) -> Result<(), Error> {
    let target = tree.rect(id)?;
    let view = tree.rect(scroll)?;
    let (ox, oy) = tree.scroll_offset(scroll)?;
    let (max_x, max_y) = tree.scroll_limits(scroll);
    let rel_x = target.x - view.x + ox;
    let rel_y = target.y - view.y + oy;
    let (nx, ny) = match edge {
        crate::tree::ScrollEdge::Start => (rel_x, rel_y),
        crate::tree::ScrollEdge::End => (rel_x + target.w - view.w, rel_y + target.h - view.h),
        crate::tree::ScrollEdge::Nearest => (
            nearest_offset(ox, rel_x, rel_x + target.w, view.w),
            nearest_offset(oy, rel_y, rel_y + target.h, view.h),
        ),
    };
    let axis = super::physics::axis_of(&tree.store, scroll);
    let nx = if axis.allows_x() {
        nx.clamp(0.0, max_x.max(0.0))
    } else {
        ox
    };
    let ny = if axis.allows_y() {
        ny.clamp(0.0, max_y.max(0.0))
    } else {
        oy
    };
    spring_scroll(tree, scroll, crate::motion::AnimProp::ScrollX, ox, nx);
    spring_scroll(tree, scroll, crate::motion::AnimProp::ScrollY, oy, ny);
    Ok(())
}

pub(super) fn spring_scroll(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    from: f32,
    to: f32,
) {
    if (from - to).abs() < f32::EPSILON {
        return;
    }
    let physics = super::physics::scroll_physics(tree, id).unwrap_or_default();
    spring_axis(
        tree,
        id,
        prop,
        resting_spring(from, to, physics.snap_stiffness, physics.snap_damping),
        false,
    );
}

pub(super) fn spring_axis(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    spring: crate::motion::Spring,
    snap: bool,
) {
    if (spring.x0 - spring.target).abs() < f32::EPSILON {
        return;
    }
    let simulation = Box::new(spring);
    if snap {
        crate::tree::layout::animate_snap(tree, id, prop, simulation);
    } else {
        tree.animate(id, prop, simulation);
    }
}

pub(super) fn clear_fling(tree: &mut Tree) {
    tree.motion
        .remove_motions_where(crate::motion::MotionEndReason::Cancelled, |motion| {
            matches!(
                motion.prop,
                crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY
            )
        });
}

/// Drops coast and overscroll springs on `id`. A locked drag owns both.
pub(super) fn cancel_scroll_motion(tree: &mut Tree, id: NodeId) {
    tree.motion
        .motions
        .retain(|motion| motion.node != id || !is_scroll_motion(motion.prop));
}

/// Shifts a scroll offset, any active friction coast base `x0`, and any locked
/// drag target together so a diff anchor preserves active drag/coast momentum.
pub(in crate::tree) fn shift_scroll_anchor(tree: &mut Tree, id: NodeId, dx: f32, dy: f32) -> bool {
    if dx.abs() <= f32::EPSILON && dy.abs() <= f32::EPSILON {
        return false;
    }
    let Ok((ox, oy)) = tree.scroll_offset(id) else {
        return false;
    };
    if tree.set_scroll_offset(id, ox + dx, oy + dy).is_err() {
        return false;
    }
    for motion in tree.motion.motions.iter_mut() {
        if motion.node != id {
            continue;
        }
        let delta = match motion.prop {
            crate::motion::AnimProp::ScrollX => dx,
            crate::motion::AnimProp::ScrollY => dy,
            _ => continue,
        };
        if delta.abs() <= f32::EPSILON {
            continue;
        }
        if let Some(crate::motion::MotionCurve::Friction { x0, v0, tau_ms }) =
            motion.simulation.compositor_curve()
        {
            motion.simulation = Box::new(crate::motion::Friction {
                x0: x0 + delta,
                v0,
                tau_ms,
            });
        }
    }
    for route in tree.interaction.pointers.routes.values_mut() {
        if let Some(drag) = route.drag.as_mut()
            && drag.locked
            && drag.scroll == Some(id)
        {
            drag.desired_x += dx;
            drag.desired_y += dy;
        }
    }
    true
}

pub(super) fn arm_scroll_axis(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    finger_v: f32,
) {
    if finger_v.abs() < 0.02 {
        return;
    }
    let sim_v = -finger_v;
    let owner = if sim_v > 0.0 {
        if let Some(anc) = super::chain::pre_scroll_ancestor_for_fling(tree, id, prop, sim_v) {
            if let Some(geom) = tree.node_mut(anc).ok().and_then(NodeMut::into_scroll_mut) {
                geom.pre_scroll_child = Some(id);
            }
            anc
        } else {
            super::chain::fling_owner(tree, id, prop, sim_v)
        }
    } else {
        super::chain::fling_owner(tree, id, prop, sim_v)
    };
    let Ok((over_x, over_y)) = tree.overscroll(owner) else {
        return;
    };
    let overscroll = if prop == crate::motion::AnimProp::ScrollX {
        over_x
    } else {
        over_y
    };
    if overscroll.abs() > f32::EPSILON {
        // The overscroll spring owns this axis until it returns to the edge.
        return;
    }
    let Ok((x, y)) = tree.scroll_offset(owner) else {
        return;
    };
    let x0 = if prop == crate::motion::AnimProp::ScrollX {
        x
    } else {
        y
    };
    tree.animate(
        owner,
        prop,
        Box::new(crate::motion::Friction {
            x0,
            v0: sim_v,
            tau_ms: super::physics::scroll_tau(tree, owner),
        }),
    );
}

/// `finger_vx` and `finger_vy` are scene points per millisecond, the same
/// sign as pointer movement. A positive finger speed decreases offset, so
/// the overscroll derivative is the negation times the band slope.
pub(super) fn arm_overscroll_spring(tree: &mut Tree, id: NodeId, finger_vx: f32, finger_vy: f32) {
    let physics = super::physics::scroll_physics(tree, id).unwrap_or_default();
    arm_scroll_return(tree, id, (-finger_vx, -finger_vy), physics);
}

pub(super) fn arm_wheel_return(tree: &mut Tree, id: NodeId, vx: f32, vy: f32) {
    let physics = super::physics::scroll_physics(tree, id)
        .unwrap_or_default()
        .for_trackpad();
    // Carry a fraction of contact velocity through the release. Bound the
    // offset derivative before mapping it through the local band slope.
    let release_velocity = |v: f32| (v * 0.35).clamp(-2.0, 2.0);
    arm_scroll_return(
        tree,
        id,
        (release_velocity(vx), release_velocity(vy)),
        physics,
    );
}

pub(super) fn arm_scroll_return(
    tree: &mut Tree,
    id: NodeId,
    (vx, vy): (f32, f32),
    physics: crate::motion::ScrollPhysics,
) {
    let Ok(node) = tree.node(id) else {
        return;
    };
    let (x, y) = node.overscroll();
    let (view_w, view_h) = (node.w(), node.h());
    let axis = super::physics::axis_of(&tree.store, id);
    if axis.allows_x() && x.abs() > f32::EPSILON {
        arm_overscroll_axis(
            tree,
            id,
            crate::motion::AnimProp::OverscrollX,
            x,
            vx * physics.resolved_band().slope_at_stretch(x, view_w),
            physics,
        );
    }
    if axis.allows_y() && y.abs() > f32::EPSILON {
        arm_overscroll_axis(
            tree,
            id,
            crate::motion::AnimProp::OverscrollY,
            y,
            vy * physics.resolved_band().slope_at_stretch(y, view_h),
            physics,
        );
    }
}

pub(super) fn arm_overscroll_axis(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    x0: f32,
    v0: f32,
    physics: crate::motion::ScrollPhysics,
) {
    if physics.overscroll == crate::motion::OverscrollMode::Clamp {
        return;
    }
    if x0.abs() <= f32::EPSILON && v0.abs() < 0.02 {
        return;
    }
    tree.animate(
        id,
        prop,
        Box::new(crate::motion::Spring {
            x0,
            v0,
            target: 0.0,
            stiffness: physics.resolved_overscroll_stiffness(),
            damping: physics.resolved_overscroll_damping(),
            threshold: crate::motion::RestThreshold::SCROLL,
        }),
    );
}

/// Leftover coast velocity becomes an overscroll spring at the wall.
/// `sim_v` is the offset derivative, the same sign `Friction` used.
pub(super) fn bounce_fling(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    sim_v: f32,
) -> bool {
    let physics = super::physics::scroll_physics(tree, id).unwrap_or_default();
    bounce_at_edge(tree, id, prop, sim_v, physics)
}

pub(in crate::tree) fn bounce_wheel(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    velocity: f32,
) {
    let physics = super::physics::scroll_physics(tree, id)
        .unwrap_or_default()
        .for_trackpad();
    bounce_at_edge(tree, id, prop, velocity, physics);
}

pub(super) fn bounce_at_edge(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    sim_v: f32,
    physics: crate::motion::ScrollPhysics,
) -> bool {
    if physics.overscroll == crate::motion::OverscrollMode::Clamp {
        return false;
    }
    let Ok(node) = tree.node(id) else {
        return false;
    };
    let (ox, oy) = node.overscroll();
    let (max_x, max_y) = tree.scroll_limits(id);
    let (over_prop, x0, dimension, limit) = if prop == crate::motion::AnimProp::ScrollX {
        (crate::motion::AnimProp::OverscrollX, ox, node.w(), max_x)
    } else {
        (crate::motion::AnimProp::OverscrollY, oy, node.h(), max_y)
    };
    if physics.accept == crate::motion::ScrollAccept::Overflow && limit <= 0.5 {
        return false;
    }
    if x0.abs() > f32::EPSILON {
        // Already past the wall. Pointer-up armed the return spring;
        // restarting it here would freeze the stretch on this sample.
        return false;
    }
    // From rest position, a critical spring peaks at v0 / (e * ω).
    // Use the undamped energy bound for softer damping.
    let omega = physics.resolved_overscroll_stiffness().sqrt();
    let max_peak = (dimension * 0.15).min(72.0);
    let gain = if physics.resolved_overscroll_damping() >= 2.0 * omega {
        std::f32::consts::E
    } else {
        1.0
    };
    let speed_limit = max_peak * omega * gain / 1000.0;
    if !speed_limit.is_finite() || speed_limit <= 0.0 {
        return false;
    }
    let v0 =
        (sim_v * physics.resolved_band().slope(0.0, dimension)).clamp(-speed_limit, speed_limit);
    if !v0.is_finite() || v0.abs() < 0.02 {
        return false;
    }
    if tree
        .motion
        .motions
        .iter()
        .any(|motion| motion.node == id && motion.prop == over_prop)
    {
        return true;
    }
    arm_overscroll_axis(tree, id, over_prop, x0, v0, physics);
    true
}

pub(super) fn axis_blocked(
    tree: &Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    sim_v: f32,
) -> bool {
    !super::chain::can_take_velocity(tree, id, prop, sim_v)
}

pub(super) fn axis_offset(tree: &Tree, id: NodeId, prop: crate::motion::AnimProp) -> f32 {
    let Ok((x, y)) = tree.scroll_offset(id) else {
        return 0.0;
    };
    if prop == crate::motion::AnimProp::ScrollX {
        x
    } else {
        y
    }
}

pub(super) fn snap_target(tree: &Tree, id: NodeId, prop: crate::motion::AnimProp) -> Option<f32> {
    if !super::physics::axis_of(&tree.store, id).allows(prop) {
        return None;
    }
    if let Some(target) = tree.drivers.list_snap_target(tree, id, prop) {
        return Some(target);
    }
    let physics = super::physics::scroll_physics(tree, id)?;
    let grid = match prop {
        crate::motion::AnimProp::ScrollX => physics.snap_x,
        crate::motion::AnimProp::ScrollY => physics.snap_y,
        _ => None,
    }?;
    if !(grid.interval.is_finite() && grid.interval > 0.5) {
        return None;
    }
    let (offset_x, offset_y) = tree.scroll_offset(id).ok()?;
    let node = tree.node(id).ok()?;
    let (offset, view) = if prop == crate::motion::AnimProp::ScrollX {
        (offset_x, node.w())
    } else {
        (offset_y, node.h())
    };
    let (max_x, max_y) = tree.scroll_limits(id);
    let limit = if prop == crate::motion::AnimProp::ScrollX {
        max_x.max(0.0)
    } else {
        max_y.max(0.0)
    };
    let origin = match grid.align {
        crate::motion::SnapAlign::Start => offset,
        crate::motion::SnapAlign::Center => offset + view * 0.5,
        crate::motion::SnapAlign::End => offset + view,
    };
    let index = (origin / grid.interval).round();
    let snapped = index * grid.interval;
    let next = match grid.align {
        crate::motion::SnapAlign::Start => snapped,
        crate::motion::SnapAlign::Center => snapped - view * 0.5,
        crate::motion::SnapAlign::End => snapped - view,
    };
    Some(next.clamp(0.0, limit))
}

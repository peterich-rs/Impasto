use super::motion_list::resting_spring;
use crate::tree::node::NodeMut;
use crate::tree::{Gesture, NodeId, Tree};

pub(super) fn take_scroll_paint_updates(tree: &mut Tree) -> u32 {
    std::mem::take(&mut tree.motion.scroll_paint_updates)
}

pub(in crate::tree) fn scroll_driver_epoch(tree: &Tree) -> (u64, u64) {
    (
        tree.layout.geometry_epoch,
        tree.motion.scroll_geometry_epoch,
    )
}

pub(super) fn mark_scroll_paint(tree: &mut Tree, id: NodeId) {
    tree.motion.bump_scroll_geometry_epoch();
    tree.motion.scroll_paint_updates = tree.motion.scroll_paint_updates.saturating_add(1);
    tree.canvas_geometry_changed();
    if !crate::tree::record::queue_scroll_patch(tree, id) {
        tree.scene.bump_layer_epoch();
        tree.mark_paint();
    }
}

/// Advances the clock by `dt_ms` and samples. Tests use this; the session
/// passes [`Tree::tick_motions`] an absolute timestamp.
pub(super) fn tick_fling(tree: &mut Tree, dt_ms: f64) -> bool {
    let dt = if dt_ms.is_finite() && dt_ms > 0.0 {
        dt_ms
    } else {
        16.0
    };
    tree.tick_motions(tree.motion.clock_ms + dt)
}

/// Adds wheel speed into a coast already running on `id`.
pub(in crate::tree) fn merge_wheel(tree: &mut Tree, id: NodeId, dx: f32, dy: f32) {
    let (dx, dy) = super::physics::axis_of(&tree.store, id).filter(dx, dy);
    kick_scroll(tree, id, crate::motion::AnimProp::ScrollX, dx);
    kick_scroll(tree, id, crate::motion::AnimProp::ScrollY, dy);
}

pub(super) fn kick_scroll(tree: &mut Tree, id: NodeId, prop: crate::motion::AnimProp, delta: f32) {
    if delta == 0.0 {
        return;
    }
    let Some(index) = tree
        .motion
        .motions
        .iter()
        .position(|motion| motion.node == id && motion.prop == prop)
    else {
        return;
    };
    let t = (tree.motion.clock_ms - tree.motion.motions[index].started_ms).max(0.0);
    let velocity = tree.motion.motions[index].simulation.dx(t) + delta;
    let Ok((x, y)) = tree.scroll_offset(id) else {
        return;
    };
    let x0 = if prop == crate::motion::AnimProp::ScrollX {
        x
    } else {
        y
    };
    let tau = super::physics::scroll_tau(tree, id);
    let clock = tree.motion.clock_ms;
    if let Some(motion) = tree.motion.motions.get_mut(index) {
        motion.started_ms = clock;
        motion.simulation = Box::new(crate::motion::Friction {
            x0,
            v0: velocity,
            tau_ms: tau,
        });
    }
}

pub(super) fn rebase_scroll(tree: &mut Tree, id: NodeId, x: f32, y: f32) {
    if !tree.motion.motions.iter().any(|motion| {
        motion.node == id
            && matches!(
                motion.prop,
                crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY
            )
    }) {
        return;
    }
    let clock = tree.motion.clock_ms;
    let tau = super::physics::scroll_tau(tree, id);
    for motion in &mut tree.motion.motions {
        if motion.node != id {
            continue;
        }
        let x0 = match motion.prop {
            crate::motion::AnimProp::ScrollX => x,
            crate::motion::AnimProp::ScrollY => y,
            _ => continue,
        };
        let t = (clock - motion.started_ms).max(0.0);
        let velocity = motion.simulation.dx(t);
        motion.started_ms = clock;
        motion.simulation = Box::new(crate::motion::Friction {
            x0,
            v0: velocity,
            tau_ms: tau,
        });
    }
}

pub(in crate::tree) fn apply_scroll(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    value: f32,
) -> bool {
    if !super::physics::axis_of(&tree.store, id).allows(prop) {
        return true;
    }
    let Ok((x, y)) = tree.scroll_offset(id) else {
        return true;
    };
    let (max_x, max_y) = tree.scroll_limits(id);
    let pre_scroll_cap = tree.node(id).ok().and_then(|node| {
        let geom = node.scroll_geom()?;
        let child = geom.pre_scroll_child?;
        match geom.chain_mode {
            crate::tree::ScrollChainMode::PreScroll { max, axis, .. } if axis.allows(prop) => {
                Some((child, max))
            }
            _ => None,
        }
    });
    let (nx, ny, hit) = if prop == crate::motion::AnimProp::ScrollX {
        let limit = pre_scroll_cap
            .map_or(max_x, |(_, cap)| max_x.min(cap))
            .max(0.0);
        let next = value.clamp(0.0, limit);
        (
            next,
            y,
            value < -0.5 || value > limit + 0.5 || (pre_scroll_cap.is_some() && value >= limit),
        )
    } else {
        let limit = pre_scroll_cap
            .map_or(max_y, |(_, cap)| max_y.min(cap))
            .max(0.0);
        let next = value.clamp(0.0, limit);
        (
            x,
            next,
            value < -0.5 || value > limit + 0.5 || (pre_scroll_cap.is_some() && value >= limit),
        )
    };
    if ((nx - x).abs() > f32::EPSILON || (ny - y).abs() > f32::EPSILON)
        && tree.set_scroll_offset(id, nx, ny).is_ok()
    {
        tree.motion.scroll_notices.push(Gesture::Scroll(id, nx, ny));
    }
    hit
}

pub(in crate::tree) fn apply_overscroll(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    value: f32,
) -> bool {
    if !super::physics::axis_of(&tree.store, id).allows(prop) {
        return true;
    }
    {
        let Ok(mut node) = tree.node_mut(id) else {
            return true;
        };
        let Some(geom) = node.scroll_mut() else {
            return true;
        };
        if prop == crate::motion::AnimProp::OverscrollX {
            geom.overscroll_x = value;
        } else {
            geom.overscroll_y = value;
        }
    }
    mark_scroll_paint(tree, id);
    // A coast that hits the wall starts an overscroll spring at x0 = 0
    // with leftover velocity. Stopping at |value| < 0.5 would kill that
    // spring on the first sample. `done` and the sign-cross in
    // `tick_motions` land it.
    false
}

pub(super) fn take_scroll_notices(tree: &mut Tree) -> Vec<Gesture> {
    std::mem::take(&mut tree.motion.scroll_notices)
}

pub(in crate::tree) fn after_scroll_motion(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    velocity: f32,
    snap: bool,
) {
    if !snap
        && velocity > 0.02
        && let Some(child) = super::chain::take_pre_scroll_child(tree, id)
        && super::chain::can_take_velocity(tree, child, prop, velocity)
    {
        super::program::arm_scroll_axis(tree, child, prop, -velocity);
        sync_scroll_phase(tree, child);
        note_scroll_phase(tree, id, crate::motion::ScrollPhase::Idle, 0.0, 0.0);
        return;
    }
    if !snap && velocity.abs() >= 0.02 && super::program::axis_blocked(tree, id, prop, velocity) {
        if super::chain::handoff_fling(tree, id, prop, velocity) {
            note_scroll_phase(tree, id, crate::motion::ScrollPhase::Idle, 0.0, 0.0);
            return;
        }
        if super::program::bounce_fling(tree, id, prop, velocity) {
            note_scroll_phase(tree, id, crate::motion::ScrollPhase::Settling, 0.0, 0.0);
            return;
        }
    }
    if !snap && let Some(target) = super::program::snap_target(tree, id, prop) {
        let current = super::program::axis_offset(tree, id, prop);
        if (target - current).abs() > 0.5 {
            let physics = super::physics::scroll_physics(tree, id).unwrap_or_default();
            super::program::spring_axis(
                tree,
                id,
                prop,
                resting_spring(
                    current,
                    target,
                    physics.snap_stiffness,
                    physics.snap_damping,
                ),
                true,
            );
            note_scroll_phase(tree, id, crate::motion::ScrollPhase::Settling, 0.0, 0.0);
            return;
        }
    }
    sync_scroll_phase(tree, id);
}

pub(in crate::tree) fn sync_scroll_phase(tree: &mut Tree, id: NodeId) {
    let mut coasting = false;
    let mut settling = false;
    let mut vx = 0.0f32;
    let mut vy = 0.0f32;
    for motion in tree.motion.motions.iter() {
        if motion.node != id {
            continue;
        }
        let elapsed = (tree.motion.clock_ms - motion.started_ms).max(0.0);
        match motion.prop {
            crate::motion::AnimProp::ScrollX => {
                if motion.snap {
                    settling = true;
                } else {
                    coasting = true;
                }
                vx = motion.simulation.dx(elapsed);
            }
            crate::motion::AnimProp::ScrollY => {
                if motion.snap {
                    settling = true;
                } else {
                    coasting = true;
                }
                vy = motion.simulation.dx(elapsed);
            }
            crate::motion::AnimProp::OverscrollX => {
                settling = true;
                if vx == 0.0 {
                    vx = motion.simulation.dx(elapsed);
                }
            }
            crate::motion::AnimProp::OverscrollY => {
                settling = true;
                if vy == 0.0 {
                    vy = motion.simulation.dx(elapsed);
                }
            }
            _ => {}
        }
    }
    let phase = if coasting {
        crate::motion::ScrollPhase::Coasting
    } else if settling {
        crate::motion::ScrollPhase::Settling
    } else {
        crate::motion::ScrollPhase::Idle
    };
    note_scroll_phase(tree, id, phase, vx, vy);
}

pub(in crate::tree) fn note_scroll_phase(
    tree: &mut Tree,
    id: NodeId,
    phase: crate::motion::ScrollPhase,
    vx: f32,
    vy: f32,
) {
    let (ox, oy, changed) = {
        let Ok(mut node) = tree.node_mut(id) else {
            return;
        };
        let Some(geom) = node.scroll_mut() else {
            return;
        };
        if geom.phase == phase {
            return;
        }
        geom.phase = phase;
        (geom.overscroll_x, geom.overscroll_y, true)
    };
    if changed {
        tree.motion.bump_scroll_geometry_epoch();
        tree.canvas_geometry_changed();
        let offset_y = tree.scroll_offset(id).map(|pair| pair.1).unwrap_or(0.0);
        tracing::info!(
            target: "impasto::gesture",
            scroll = id.to_raw(),
            phase = phase.name(),
            vx,
            vy,
            offset_y,
            overscroll_y = oy,
            "scroll phase"
        );
        tree.motion
            .scroll_notices
            .push(Gesture::ScrollPhaseChanged {
                id,
                phase,
                vx,
                vy,
                ox,
                oy,
            });
        if phase == crate::motion::ScrollPhase::Idle {
            super::pull::commit_overscroll_pull(tree, id);
        }
    }
}

/// Snap a scroll's offsets to whole device pixels after its motion ends.
/// A no-op at the default pixel scale of one. Overscroll stays; a fling
/// that just hit the wall still has leftover velocity to bounce.
pub(in crate::tree) fn settle_scroll_pixels(tree: &mut Tree, id: NodeId) {
    if (tree.viewport.pixel_scale() - 1.0).abs() <= f32::EPSILON {
        return;
    }
    let Ok((x, y)) = tree.scroll_offset(id) else {
        return;
    };
    let (max_x, max_y) = tree.scroll_limits(id);
    let axis = super::physics::axis_of(&tree.store, id);
    let nx = if axis.allows_x() {
        tree.settle_pixels(x).clamp(0.0, max_x.max(0.0))
    } else {
        x
    };
    let ny = if axis.allows_y() {
        tree.settle_pixels(y).clamp(0.0, max_y.max(0.0))
    } else {
        y
    };
    if (nx - x).abs() <= f32::EPSILON && (ny - y).abs() <= f32::EPSILON {
        return;
    }
    let Some(geom) = tree.node_mut(id).ok().and_then(NodeMut::into_scroll_mut) else {
        return;
    };
    geom.offset_x = nx;
    geom.offset_y = ny;
    mark_scroll_paint(tree, id);
}

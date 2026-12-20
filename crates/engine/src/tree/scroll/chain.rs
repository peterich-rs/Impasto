use super::ScrollSample;
use crate::Error;
use crate::tree::layout::finite_number;
use crate::tree::node::Kind;
use crate::tree::{NodeId, Tree};

pub(in crate::tree) fn chained_scroll_targets(tree: &Tree, id: NodeId) -> Vec<NodeId> {
    let mut targets = vec![id];
    let mut current = id;
    while super::physics::chain_enabled(tree, current) {
        let Some(parent) = scroll_parent(tree, current) else {
            break;
        };
        targets.push(parent);
        current = parent;
    }
    targets
}

pub(in crate::tree) fn has_pre_scroll_ancestor(tree: &Tree, id: NodeId) -> bool {
    chained_scroll_targets(tree, id)
        .into_iter()
        .skip(1)
        .any(|ancestor| {
            tree.get(ancestor)
                .and_then(|node| node.scroll_geom())
                .is_some_and(|geom| {
                    matches!(
                        geom.chain_mode,
                        crate::tree::ScrollChainMode::PreScroll { .. }
                    )
                })
        })
}

pub(in crate::tree) fn overscroll_target(tree: &Tree, id: NodeId) -> Option<NodeId> {
    chained_scroll_targets(tree, id)
        .into_iter()
        .rev()
        .find(|&node| {
            tree.overscroll(node)
                .is_ok_and(|(x, y)| x != 0.0 || y != 0.0)
        })
}

pub(in crate::tree) fn cancel_chained_scroll_motion(tree: &mut Tree, id: NodeId) {
    for node in chained_scroll_targets(tree, id) {
        super::program::cancel_scroll_motion(tree, node);
    }
}

pub(in crate::tree) fn arm_chained_overscroll_spring(
    tree: &mut Tree,
    id: NodeId,
    vx: f32,
    vy: f32,
) {
    for node in chained_scroll_targets(tree, id) {
        super::program::arm_overscroll_spring(tree, node, vx, vy);
        super::tick::sync_scroll_phase(tree, node);
    }
}

pub(in crate::tree) fn arm_chained_wheel_return(tree: &mut Tree, id: NodeId, vx: f32, vy: f32) {
    for node in chained_scroll_targets(tree, id) {
        if !super::physics::has_overscroll_motion(tree, node) {
            super::program::arm_wheel_return(tree, node, vx, vy);
        }
        super::tick::sync_scroll_phase(tree, node);
    }
}

/// 4-phase incremental delta distribution across nested scroll containers:
/// 1) PreScroll ancestors consume forward deltas up to `[min, max]`,
/// 2) `id` consumes remaining delta inside `[0, limits]`,
/// 3) chained ancestors consume remaining delta inside `[min, limits]`,
/// 4) only the final receiver enters overscroll.
pub(super) fn apply_chained_delta(
    tree: &mut Tree,
    id: NodeId,
    dx: f32,
    dy: f32,
) -> Result<ScrollSample, Error> {
    finite_number(dx)?;
    finite_number(dy)?;
    if tree.node(id)?.kind() != Kind::Scroll {
        return Err(Error::WrongKind);
    }
    let chain = chained_scroll_targets(tree, id);
    let chain_ancestors = &chain[1..];
    let mut rem_x = dx;
    let mut rem_y = dy;
    let mut overscroll_receiver = chain_ancestors.last().copied().unwrap_or(id);

    // Phase 1: PreScroll ancestors (outermost -> innermost) consume positive delta up to max.
    for &anc in chain_ancestors.iter().rev() {
        let Ok(node) = tree.node(anc) else {
            continue;
        };
        let Some(geom) = node.scroll_geom() else {
            continue;
        };
        let crate::tree::ScrollChainMode::PreScroll {
            min: _,
            max,
            axis: mode_axis,
        } = geom.chain_mode
        else {
            continue;
        };
        let anc_axis = geom.axis;
        let (ax, ay) = (geom.offset_x, geom.offset_y);
        let (amax_x, amax_y) = tree.scroll_limits(anc);
        let mut nx = ax;
        let mut ny = ay;
        if rem_x > 0.0 && mode_axis.allows_x() && anc_axis.allows_x() {
            let cap = amax_x.min(max).max(0.0);
            let take = rem_x.min((cap - ax).max(0.0));
            if take > 0.0 {
                nx = ax + take;
                rem_x -= take;
            }
        }
        if rem_y > 0.0 && mode_axis.allows_y() && anc_axis.allows_y() {
            let cap = amax_y.min(max).max(0.0);
            let take = rem_y.min((cap - ay).max(0.0));
            if take > 0.0 {
                ny = ay + take;
                rem_y -= take;
            }
        }
        if nx != ax || ny != ay {
            let _ = tree.resolve_scroll(anc, nx, ny);
        }
    }

    // Phase 2: Inner container consumes within its own clamped limits [0, max].
    {
        let (ix, iy) = tree.scroll_offset(id)?;
        let (imax_x, imax_y) = tree.scroll_limits(id);
        let (fx, fy) = super::physics::axis_of(&tree.store, id).filter(rem_x, rem_y);
        let nx = (ix + fx).clamp(0.0, imax_x.max(0.0));
        let ny = (iy + fy).clamp(0.0, imax_y.max(0.0));
        if nx != ix || ny != iy {
            let _ = tree.resolve_scroll(id, nx, ny);
            rem_x -= nx - ix;
            rem_y -= ny - iy;
        }
    }

    // Phase 3: PostScroll ancestors (innermost -> outermost) consume within clamped bounds.
    if (rem_x != 0.0 || rem_y != 0.0) && super::physics::chain_enabled(tree, id) {
        for &anc in chain_ancestors {
            let Ok(node) = tree.node(anc) else {
                continue;
            };
            let Some(geom) = node.scroll_geom() else {
                continue;
            };
            let min_bound = match geom.chain_mode {
                crate::tree::ScrollChainMode::PreScroll { min, .. } => min.max(0.0),
                _ => 0.0,
            };
            let (ax, ay) = (geom.offset_x, geom.offset_y);
            let (amax_x, amax_y) = tree.scroll_limits(anc);
            let (fx, fy) = geom.axis.filter(rem_x, rem_y);
            let nx = (ax + fx).clamp(min_bound.min(amax_x.max(0.0)), amax_x.max(0.0));
            let ny = (ay + fy).clamp(min_bound.min(amax_y.max(0.0)), amax_y.max(0.0));
            if nx != ax || ny != ay {
                let _ = tree.resolve_scroll(anc, nx, ny);
                rem_x -= nx - ax;
                rem_y -= ny - ay;
            }
        }
    }

    // Phase 4: Overscroll only on the final receiver capable of handling remaining delta.
    if rem_x != 0.0 || rem_y != 0.0 {
        let (fx, fy) =
            super::physics::axis_of(&tree.store, overscroll_receiver).filter(rem_x, rem_y);
        if fx == 0.0 && fy == 0.0 {
            overscroll_receiver = id;
        }
        let (rx, ry) =
            super::physics::axis_of(&tree.store, overscroll_receiver).filter(rem_x, rem_y);
        if rx != 0.0 || ry != 0.0 {
            let (ux, uy) = super::physics::unclamped_scroll_offset(tree, overscroll_receiver);
            let _ = tree.resolve_scroll(overscroll_receiver, ux + rx, uy + ry);
            super::pull::note_overscroll_pull(tree, overscroll_receiver);
        }
    }

    let (ox, oy) = tree.scroll_offset(id)?;
    let (sx, sy) = tree.node(id)?.overscroll();
    Ok(ScrollSample {
        offset_x: ox,
        offset_y: oy,
        overscroll_x: sx,
        overscroll_y: sy,
    })
}

pub(super) fn pre_scroll_ancestor_for_fling(
    tree: &Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    sim_v: f32,
) -> Option<NodeId> {
    if sim_v <= 0.0 {
        return None;
    }
    let mut candidates = Vec::new();
    let mut cursor = scroll_parent(tree, id);
    while let Some(anc) = cursor {
        candidates.push(anc);
        if !super::physics::chain_enabled(tree, anc) {
            break;
        }
        cursor = scroll_parent(tree, anc);
    }
    for &anc in candidates.iter().rev() {
        let geom = tree.node(anc).ok()?.scroll_geom()?;
        if let crate::tree::ScrollChainMode::PreScroll { max, axis, .. } = geom.chain_mode
            && axis.allows(prop)
            && geom.axis.allows(prop)
        {
            let (max_x, max_y) = tree.scroll_limits(anc);
            let (offset, limit) = if prop == crate::motion::AnimProp::ScrollX {
                (geom.offset_x, max_x.min(max))
            } else {
                (geom.offset_y, max_y.min(max))
            };
            if offset < limit - 0.5 {
                return Some(anc);
            }
        }
    }
    None
}

pub(super) fn take_pre_scroll_child(tree: &mut Tree, id: NodeId) -> Option<NodeId> {
    tree.node_mut(id)
        .ok()?
        .scroll_mut()?
        .pre_scroll_child
        .take()
}

/// The scroll that should coast. Walks ancestors when `id` is already at the edge.
pub(super) fn fling_owner(
    tree: &Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    sim_v: f32,
) -> NodeId {
    let mut current = id;
    loop {
        if can_take_velocity(tree, current, prop, sim_v)
            || !super::physics::chain_enabled(tree, current)
        {
            return if can_take_velocity(tree, current, prop, sim_v) {
                current
            } else {
                id
            };
        }
        let Some(parent) = scroll_parent(tree, current) else {
            return id;
        };
        current = parent;
    }
}

pub(super) fn scroll_parent(tree: &Tree, id: NodeId) -> Option<NodeId> {
    let mut parent = tree.node(id).ok()?.parent();
    while let Some(current) = parent {
        if tree.node(current).ok()?.kind() == Kind::Scroll {
            return Some(current);
        }
        parent = tree.node(current).ok()?.parent();
    }
    None
}

/// `sim_v` is the offset derivative. Positive moves toward the far edge.
pub(super) fn can_take_velocity(
    tree: &Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    sim_v: f32,
) -> bool {
    if !super::physics::axis_of(&tree.store, id).allows(prop) || sim_v.abs() < 0.02 {
        return false;
    }
    let Ok(node) = tree.node(id) else {
        return false;
    };
    if node.kind() != Kind::Scroll {
        return false;
    }
    let (offset_x, offset_y) = node.scroll_offset();
    let (max_x, max_y) = tree.scroll_limits(id);
    let (offset, limit) = if prop == crate::motion::AnimProp::ScrollX {
        (offset_x, max_x.max(0.0))
    } else {
        (offset_y, max_y.max(0.0))
    };
    if limit <= 0.5 {
        return false;
    }
    if sim_v > 0.0 {
        offset < limit - 0.5
    } else {
        offset > 0.5
    }
}

pub(super) fn handoff_fling(
    tree: &mut Tree,
    id: NodeId,
    prop: crate::motion::AnimProp,
    sim_v: f32,
) -> bool {
    if !super::physics::chain_enabled(tree, id) {
        return false;
    }
    let Some(parent) = scroll_parent(tree, id) else {
        return false;
    };
    let owner = fling_owner(tree, parent, prop, sim_v);
    if !can_take_velocity(tree, owner, prop, sim_v) {
        return false;
    }
    let Ok((x, y)) = tree.scroll_offset(owner) else {
        return false;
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
    let (vx, vy) = if prop == crate::motion::AnimProp::ScrollX {
        (sim_v, 0.0)
    } else {
        (0.0, sim_v)
    };
    super::tick::note_scroll_phase(tree, owner, crate::motion::ScrollPhase::Coasting, vx, vy);
    true
}

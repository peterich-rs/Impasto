use super::ScrollSample;
use crate::Error;
use crate::motion::Band;
use crate::tree::layout::{LayoutEngine, finite_number, rubber_band};
use crate::tree::node::Kind;
use crate::tree::store::NodeStore;
use crate::tree::{Gesture, NodeId, Tree};

pub(super) fn overscroll(tree: &Tree, id: NodeId) -> Result<(f32, f32), Error> {
    let node = tree.node(id)?;
    if node.kind() != Kind::Scroll {
        return Err(Error::WrongKind);
    }
    Ok(node.overscroll())
}

/// Unclamped desired offset matching current scroll offset plus unstretched overscroll.
pub(in crate::tree) fn unclamped_scroll_offset(tree: &Tree, id: NodeId) -> (f32, f32) {
    unstretch_scroll(
        tree,
        id,
        scroll_physics(tree, id).unwrap_or_default().resolved_band(),
    )
}

pub(super) fn unstretch_scroll(tree: &Tree, id: NodeId, band: Band) -> (f32, f32) {
    let Ok(node) = tree.node(id) else {
        return (0.0, 0.0);
    };
    let (ox, oy) = node.scroll_offset();
    let (sx, sy) = node.overscroll();
    (
        ox + band.unstretch(sx, node.w()),
        oy + band.unstretch(sy, node.h()),
    )
}

pub(in crate::tree) fn resolve_wheel_drag(tree: &mut Tree, id: NodeId, dx: f32, dy: f32) {
    let physics = scroll_physics(tree, id).unwrap_or_default().for_trackpad();
    let (x, y) = unstretch_scroll(tree, id, physics.resolved_band());
    let _ = resolve_scroll_with_physics(tree, id, x + dx, y + dy, physics);
}

pub(in crate::tree) fn has_overscroll_motion(tree: &Tree, id: NodeId) -> bool {
    tree.motion.motions.iter().any(|motion| {
        motion.node == id
            && matches!(
                motion.prop,
                crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY
            )
    })
}

/// Scroll paint offset in scene points. Does not run Taffy.
///
/// Hit testing and `record` apply the offset. A later `layout` keeps the
/// cached boxes when this was the only change. The value is resolved by
/// [`Tree::resolve_scroll`]. A locked drag on this node continues from the
/// requested position, not from the clamped offset.
pub(super) fn set_scroll_offset(
    tree: &mut Tree,
    id: NodeId,
    dx: f32,
    dy: f32,
) -> Result<(), Error> {
    let _ = tree.resolve_scroll(id, dx, dy)?;
    tree.rebase_drag_desired(id, dx, dy);
    Ok(())
}

/// The only clamp. Drag, wheel, and [`Tree::set_scroll_offset`] all call this.
///
/// Offset stays inside the limits. Overscroll is the stretch of whatever
/// this call did not clamp away. Motion samples do not stretch again.
pub(super) fn resolve_scroll(
    tree: &mut Tree,
    id: NodeId,
    desired_x: f32,
    desired_y: f32,
) -> Result<ScrollSample, Error> {
    let physics = scroll_physics(tree, id).unwrap_or_default();
    resolve_scroll_with_physics(tree, id, desired_x, desired_y, physics)
}

pub(super) fn resolve_scroll_with_physics(
    tree: &mut Tree,
    id: NodeId,
    desired_x: f32,
    desired_y: f32,
    physics: crate::motion::ScrollPhysics,
) -> Result<ScrollSample, Error> {
    finite_number(desired_x)?;
    finite_number(desired_y)?;
    if tree.node(id)?.kind() != Kind::Scroll {
        return Err(Error::WrongKind);
    }
    let axis = axis_of(&tree.store, id);
    let (desired_x, desired_y) = axis.filter(desired_x, desired_y);
    let (max_x, max_y) = tree.scroll_limits(id);
    let (ox, oy) = rubber_band(desired_x, desired_y, max_x, max_y);
    let applying = tree.motion.applying_motion;
    let (view_w, view_h) = {
        let node = tree.node(id)?;
        (node.w(), node.h())
    };
    let stretch = |over: f32, dimension: f32, limit: f32| -> f32 {
        if physics.accept == crate::motion::ScrollAccept::Overflow && limit <= 0.5 {
            0.0
        } else {
            physics.stretch(over, dimension)
        }
    };
    let overscroll = if applying {
        None
    } else {
        Some(axis.filter(
            stretch(desired_x - ox, view_w, max_x),
            stretch(desired_y - oy, view_h, max_y),
        ))
    };
    let wrote = {
        let mut node = tree.node_mut(id)?;
        let Some(geom) = node.scroll_mut() else {
            return Err(Error::WrongKind);
        };
        let (sx, sy) = overscroll.unwrap_or((geom.overscroll_x, geom.overscroll_y));
        let same = geom.offset_x == ox
            && geom.offset_y == oy
            && geom.overscroll_x == sx
            && geom.overscroll_y == sy;
        if !same {
            geom.offset_x = ox;
            geom.offset_y = oy;
            if overscroll.is_some() {
                geom.overscroll_x = sx;
                geom.overscroll_y = sy;
            }
        }
        !same
    };
    if wrote {
        super::tick::mark_scroll_paint(tree, id);
        tree.semantics.mark_scroll_changed(id);
        if !applying {
            super::tick::rebase_scroll(tree, id, desired_x, desired_y);
            tree.motion.scroll_notices.push(Gesture::Scroll(id, ox, oy));
        }
    }
    let (sx, sy) = tree.node(id)?.overscroll();
    Ok(ScrollSample {
        offset_x: ox,
        offset_y: oy,
        overscroll_x: sx,
        overscroll_y: sy,
    })
}

/// Writes a finger's unclamped desired offset. Ancestors on the fling chain
/// take the remainder. What nobody takes stretches on the end of that chain.
pub(in crate::tree) fn apply_drag_desired(
    tree: &mut Tree,
    id: NodeId,
    desired_x: f32,
    desired_y: f32,
) -> Result<ScrollSample, Error> {
    let (ox, oy) = tree.scroll_offset(id)?;
    let axis = axis_of(&tree.store, id);
    let (desired_x, desired_y) = axis.filter(desired_x, desired_y);
    let (max_x, max_y) = tree.scroll_limits(id);
    let (cx, cy) = rubber_band(desired_x, desired_y, max_x, max_y);
    let rem_x = desired_x - cx;
    let rem_y = desired_y - cy;
    let mut kept_x = rem_x;
    let mut kept_y = rem_y;
    if chain_enabled(tree, id)
        && let Some(parent) = super::chain::scroll_parent(tree, id)
    {
        give_remainder(tree, parent, rem_x, rem_y);
        kept_x = 0.0;
        kept_y = 0.0;
    }
    let _ = (ox, oy);
    tree.resolve_scroll(id, cx + kept_x, cy + kept_y)
}

/// Parent chain absorbs `rem`. The node that cannot pass it further stretches.
pub(super) fn give_remainder(tree: &mut Tree, id: NodeId, rem_x: f32, rem_y: f32) {
    let Ok((ox, oy)) = tree.scroll_offset(id) else {
        return;
    };
    let axis = axis_of(&tree.store, id);
    let (pass_x, pass_y) = axis.filter(rem_x, rem_y);
    let (max_x, max_y) = tree.scroll_limits(id);
    let (cx, cy) = rubber_band(ox + pass_x, oy + pass_y, max_x, max_y);
    let rest_x = ox + pass_x - cx;
    let rest_y = oy + pass_y - cy;
    let end = !chain_enabled(tree, id) || super::chain::scroll_parent(tree, id).is_none();
    if !end && let Some(parent) = super::chain::scroll_parent(tree, id) {
        give_remainder(tree, parent, rest_x, rest_y);
        let _ = tree.resolve_scroll(id, cx, cy);
        return;
    }
    let _ = tree.resolve_scroll(id, cx + rest_x, cy + rest_y);
}

/// Locks `id` to `axis`. The other component's offset, overscroll, and motions go to zero.
pub(super) fn set_scroll_axis(
    tree: &mut Tree,
    id: NodeId,
    axis: crate::motion::ScrollAxis,
) -> Result<(), Error> {
    if tree.node(id)?.kind() != Kind::Scroll {
        return Err(Error::WrongKind);
    }
    if axis_of(&tree.store, id) == axis {
        return Ok(());
    }
    let geom = tree
        .node_mut(id)?
        .into_scroll_mut()
        .ok_or(Error::WrongKind)?;
    geom.axis = axis;
    tree.motion
        .motions
        .retain(|motion| motion.node != id || axis.allows(motion.prop));
    sync_scroll_tracks(tree, id)?;
    let (x, y) = tree.scroll_offset(id)?;
    tree.set_scroll_offset(id, x, y)
}

/// Match the grid tracks to the axis. See [`crate::tree::layout::scroll_style_for`].
pub(super) fn sync_scroll_tracks(tree: &mut Tree, id: NodeId) -> Result<(), Error> {
    let next = crate::tree::layout::scroll_style_for(axis_of(&tree.store, id));
    let mut style = tree.node(id)?.style().as_ref().clone();
    style.grid_template_columns = next.grid_template_columns;
    style.grid_template_rows = next.grid_template_rows;
    style.align_items = next.align_items;
    style.justify_items = next.justify_items;
    tree.write_style(id, style)
}

pub(super) fn scroll_axis(tree: &Tree, id: NodeId) -> Result<crate::motion::ScrollAxis, Error> {
    let node = tree.node(id)?;
    node.scroll_geom()
        .map(|geom| geom.axis)
        .ok_or(Error::WrongKind)
}

/// Stores physics on `id`. Unknown nodes and non-scrolls fail.
pub(super) fn set_scroll_physics(
    tree: &mut Tree,
    id: NodeId,
    physics: crate::motion::ScrollPhysics,
) -> Result<(), Error> {
    let cleared = {
        let geom = tree
            .node_mut(id)?
            .into_scroll_mut()
            .ok_or(Error::WrongKind)?;
        if geom.physics == physics {
            return Ok(());
        }
        geom.physics = physics;
        if physics.overscroll == crate::motion::OverscrollMode::Clamp {
            let had_overscroll = geom.overscroll_x != 0.0 || geom.overscroll_y != 0.0;
            geom.overscroll_x = 0.0;
            geom.overscroll_y = 0.0;
            had_overscroll
        } else {
            false
        }
    };
    if physics.overscroll == crate::motion::OverscrollMode::Clamp {
        let had_motion = tree.motion.motions.iter().any(|motion| {
            motion.node == id
                && matches!(
                    motion.prop,
                    crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY
                )
        });
        if had_motion {
            tree.motion
                .remove_motions_where(crate::motion::MotionEndReason::Cancelled, |motion| {
                    motion.node == id
                        && matches!(
                            motion.prop,
                            crate::motion::AnimProp::OverscrollX
                                | crate::motion::AnimProp::OverscrollY
                        )
                });
        }
        if cleared {
            super::tick::mark_scroll_paint(tree, id);
        }
        if cleared || had_motion {
            super::tick::sync_scroll_phase(tree, id);
        }
    }
    Ok(())
}

/// `false` keeps a coast that hits the edge on this scroll.
/// The default is `true`.
pub(super) fn set_scroll_chain(tree: &mut Tree, id: NodeId, chain: bool) -> Result<(), Error> {
    let geom = tree
        .node_mut(id)?
        .into_scroll_mut()
        .ok_or(Error::WrongKind)?;
    geom.chain = chain;
    geom.chain_mode = if chain {
        crate::tree::ScrollChainMode::Default
    } else {
        crate::tree::ScrollChainMode::None
    };
    Ok(())
}

pub(super) fn set_scroll_chain_mode(
    tree: &mut Tree,
    id: NodeId,
    mode: crate::tree::ScrollChainMode,
) -> Result<(), Error> {
    if let crate::tree::ScrollChainMode::PreScroll { min, max, .. } = mode
        && (!min.is_finite() || !max.is_finite() || min < 0.0 || max < min)
    {
        return Err(Error::BadNumber);
    }
    let geom = tree
        .node_mut(id)?
        .into_scroll_mut()
        .ok_or(Error::WrongKind)?;
    geom.chain_mode = mode;
    geom.chain = !matches!(mode, crate::tree::ScrollChainMode::None);
    geom.pre_scroll_child = None;
    Ok(())
}

/// Maximum logical scroll offsets on each axis.
pub(in crate::tree) fn scroll_limits(
    store: &NodeStore,
    layout: &LayoutEngine,
    id: NodeId,
) -> (f32, f32) {
    let Ok(node) = store.nodes.node(id) else {
        return (0.0, 0.0);
    };
    let (width, height) = (node.w(), node.h());
    let has_layout = node.has_layout();
    let idx = node.idx;
    let (min_x, min_y) = node
        .scroll_geom()
        .map_or((0.0, 0.0), |geom| (geom.content_min_x, geom.content_min_y));
    let (scroll_x, scroll_y) = has_layout
        .then_some(idx)
        .and_then(|idx| layout.arena.layout(idx).ok())
        .map(|layout| (layout.scroll_width(), layout.scroll_height()))
        .unwrap_or((0.0, 0.0));
    // `scroll_width` / `scroll_height` are already the maximum offsets.
    let limit_x = scroll_x.max((min_x - width).max(0.0));
    let limit_y = scroll_y.max((min_y - height).max(0.0));
    axis_of(store, id).filter(limit_x, limit_y)
}

pub(in crate::tree) fn axis_of(store: &NodeStore, id: NodeId) -> crate::motion::ScrollAxis {
    store
        .nodes
        .node(id)
        .ok()
        .and_then(|node| node.scroll_geom())
        .map(|geom| geom.axis)
        .unwrap_or(crate::motion::ScrollAxis::Both)
}

pub(super) fn scroll_offset(tree: &Tree, id: NodeId) -> Result<(f32, f32), Error> {
    let node = tree.node(id)?;
    if node.kind() != Kind::Scroll {
        return Err(Error::WrongKind);
    }
    Ok(node.scroll_offset())
}

/// Coast, drag, or settle. The pull machine reads this after layout.
pub(super) fn scroll_phase(tree: &Tree, id: NodeId) -> Result<crate::motion::ScrollPhase, Error> {
    let node = tree.node(id)?;
    node.scroll_geom()
        .map(|geom| geom.phase)
        .ok_or(Error::WrongKind)
}

pub(super) fn scroll_physics(tree: &Tree, id: NodeId) -> Option<crate::motion::ScrollPhysics> {
    tree.node(id).ok()?.scroll_geom().map(|geom| geom.physics)
}

pub(super) fn scroll_tau(tree: &Tree, id: NodeId) -> f32 {
    scroll_physics(tree, id)
        .map(|physics| physics.tau_ms())
        .filter(|tau| tau.is_finite() && *tau > 0.0)
        .unwrap_or(crate::motion::SCROLL_TAU_MS)
}

pub(super) fn chain_enabled(tree: &Tree, id: NodeId) -> bool {
    tree.node(id)
        .ok()
        .and_then(|node| node.scroll_geom())
        .is_none_or(|geom| geom.chain)
}

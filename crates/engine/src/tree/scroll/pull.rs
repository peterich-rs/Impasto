use super::motion_list::is_scroll_motion;
use crate::Error;
use crate::tree::layout::finite_number;
use crate::tree::node::{Kind, LayoutFlags, NodeMut, PaintFlags};
use crate::tree::{NodeId, Tree};

/// Floor used by `Tree::scroll_limits`. Does not run layout.
pub(super) fn set_content_min(tree: &mut Tree, id: NodeId, min: f32) -> Result<(), Error> {
    finite_number(min)?;
    let geom = tree
        .node_mut(id)?
        .into_scroll_mut()
        .ok_or(Error::WrongKind)?;
    let min = min.max(0.0);
    if geom.content_min_y != min {
        geom.content_min_y = min;
        tree.motion.bump_scroll_geometry_epoch();
        tree.canvas_geometry_changed();
    }
    Ok(())
}

pub(in crate::tree) fn set_list_content_extent(
    tree: &mut Tree,
    viewport: NodeId,
    content: NodeId,
    w: f32,
    h: f32,
) {
    if let Some(geom) = tree
        .node_mut(viewport)
        .ok()
        .and_then(NodeMut::into_scroll_mut)
        && (geom.content_min_x, geom.content_min_y) != (w, h)
    {
        (geom.content_min_x, geom.content_min_y) = (w, h);
        if tree
            .motion
            .motions
            .iter()
            .any(|motion| motion.node == viewport && is_scroll_motion(motion.prop))
        {
            tree.paint_layer_value();
        }
    }
    set_list_container_extent(tree, content, w, h);
}

pub(in crate::tree) fn set_list_container_extent(tree: &mut Tree, id: NodeId, w: f32, h: f32) {
    let changed = {
        let Ok(mut node) = tree.node_mut(id) else {
            return;
        };
        node.layout_flags_mut().insert(LayoutFlags::LIST_CONTENT);
        let geom = node.geom_mut();
        if (geom.w, geom.h) == (w, h) {
            false
        } else {
            (geom.w, geom.h) = (w, h);
            (geom.content_w, geom.content_h) = (w, h);
            true
        }
    };
    if changed {
        let Ok(node) = tree.node(id) else {
            return;
        };
        let sized_paint = !matches!(node.kind(), Kind::View | Kind::Stack)
            || node.paint_flags().contains(PaintFlags::CLIP)
            || node.composites()
            || node.canvas().is_some()
            || node.paint_props().is_some_and(|paint| {
                paint.fill.is_some()
                    || !paint.borders.is_empty()
                    || paint.gradient.is_some()
                    || paint.shadow.is_some()
                    || !paint.box_shadows.is_empty()
                    || paint.outline_width > 0.0
            });
        tree.layout.bump_geometry_epoch();
        tree.motion.bump_scroll_geometry_epoch();
        tree.semantics_geometry_changed(Some(id));
        if sized_paint
            || crate::tree::record::uses_retained_rect(tree, id)
            || tree.scene.shader_effects.contains_key(&id)
            || tree.store.platform_views.contains(&id)
            || tree.motion.scroll_bindings.contains_key(&id)
        {
            tree.dirty_picture(id);
            tree.paint_layer_value();
        } else {
            tree.canvas_geometry_changed();
        }
    }
}

pub(in crate::tree) fn configure_list_pull(
    tree: &mut Tree,
    viewport: NodeId,
    enabled: bool,
) -> Result<(), Error> {
    use crate::motion::PullMode;
    tree.set_scroll_pull(
        viewport,
        if enabled {
            PullMode::Overscroll
        } else {
            PullMode::Off
        },
        crate::tree::list::REFRESH_THRESHOLD,
    )
}

/// Refresh threshold. `Overscroll` commits at idle. `Edge` commits on drag end.
pub(super) fn set_scroll_pull(
    tree: &mut Tree,
    id: NodeId,
    mode: crate::motion::PullMode,
    threshold: f32,
) -> Result<(), Error> {
    if !threshold.is_finite() || threshold < 0.0 {
        return Err(Error::BadNumber);
    }
    let geom = tree
        .node_mut(id)?
        .into_scroll_mut()
        .ok_or(Error::WrongKind)?;
    geom.pull_mode = mode;
    geom.pull_threshold = threshold;
    Ok(())
}

pub(super) fn take_refresh(tree: &mut Tree) -> Vec<NodeId> {
    std::mem::take(&mut tree.motion.refresh_pending)
}

/// Edge-mode loss at the top. Called with the unclamped desired and the clamp.
pub(in crate::tree) fn note_edge_pull(tree: &mut Tree, id: NodeId, raw_y: f32, next_y: f32) {
    let Ok(node) = tree.node(id) else {
        return;
    };
    let Some(geom) = node.scroll_geom() else {
        return;
    };
    if geom.pull_mode != crate::motion::PullMode::Edge {
        return;
    }
    let live_y = geom.offset_y;
    let delta = crate::tree::list::pull_delta(live_y, raw_y, next_y);
    if delta <= 0.0 {
        return;
    }
    let Some(geom) = tree.node_mut(id).ok().and_then(NodeMut::into_scroll_mut) else {
        return;
    };
    geom.pull += delta;
}

pub(in crate::tree) fn note_overscroll_pull(tree: &mut Tree, id: NodeId) {
    let Ok((_, oy)) = tree.overscroll(id) else {
        return;
    };
    let Some(geom) = tree.node_mut(id).ok().and_then(NodeMut::into_scroll_mut) else {
        return;
    };
    if geom.pull_mode != crate::motion::PullMode::Overscroll {
        return;
    }
    let distance = (-oy).max(0.0);
    if geom.pull_threshold > 0.0 && distance >= geom.pull_threshold {
        geom.pull_armed = true;
    }
}

pub(in crate::tree) fn commit_edge_pull(tree: &mut Tree, id: NodeId) {
    let fire = {
        let Ok(node) = tree.node(id) else {
            return;
        };
        let Some(geom) = node.scroll_geom() else {
            return;
        };
        geom.pull_mode == crate::motion::PullMode::Edge && geom.pull > geom.pull_threshold
    };
    if let Some(geom) = tree.node_mut(id).ok().and_then(NodeMut::into_scroll_mut) {
        geom.pull = 0.0;
    }
    if fire {
        tree.motion.refresh_pending.push(id);
    }
}

pub(super) fn commit_overscroll_pull(tree: &mut Tree, id: NodeId) {
    let fire = {
        let Ok(node) = tree.node(id) else {
            return;
        };
        let Some(geom) = node.scroll_geom() else {
            return;
        };
        geom.pull_armed && geom.pull_mode == crate::motion::PullMode::Overscroll
    };
    if let Some(geom) = tree.node_mut(id).ok().and_then(NodeMut::into_scroll_mut)
        && geom.pull_mode == crate::motion::PullMode::Overscroll
    {
        geom.pull_armed = false;
    }
    if fire {
        tree.motion.refresh_pending.push(id);
    }
}

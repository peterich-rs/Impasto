use super::{Error, LayoutFlags, NodeId, PaintFlags, Tree};

pub(in crate::tree) fn mark_layout(tree: &mut Tree) {
    tree.layout.needs_layout = true;
    mark_paint(tree);
}

pub(in crate::tree) fn mark_text_layout(tree: &mut Tree) {
    crate::tree::record::begin_text_layout_delta(tree);
    tree.layout.needs_layout = true;
    tree.scene.needs_paint = true;
}

pub(in crate::tree) fn mark_paint(tree: &mut Tree) {
    crate::tree::record::invalidate_layer_delta(tree);
    tree.scene.needs_paint = true;
}

/// Diries the picture that owns `id`. A layer also dirties its parent picture.
pub(in crate::tree) fn mark_repaint(tree: &mut Tree, id: NodeId) {
    crate::tree::repaint::stage_repaint(tree, id, super::super::RepaintReason::STYLE_PAINT);
    let owner = dirty_picture(tree, id);
    if renders_layer_node(tree, id) {
        if let Some(parent) = tree.get(id).and_then(|node| node.parent()) {
            dirty_picture(tree, parent);
        }
    } else if owner.is_some_and(|owner| crate::tree::record::queue_picture_patch(tree, owner, id)) {
        return;
    }
    tree.scene.bump_layer_epoch();
    mark_paint(tree);
}

/// A layer property changed and the run commands did not.
pub(in crate::tree) fn paint_layer_value(tree: &mut Tree) {
    tree.canvas_geometry_changed();
    tree.scene.bump_layer_epoch();
    mark_paint(tree);
}

/// The open-layer bracket flipped. Dirty every ancestor so outer runs rebuild.
///
/// A clip's layer bit depends on descendants, so its summary is invalidated.
pub(in crate::tree) fn repaint_ancestors(tree: &mut Tree, id: NodeId) {
    tree.canvas_geometry_changed();
    crate::tree::record::invalidate_subtree_layers(tree, id);
    let mut current = Some(id);
    while let Some(node_id) = current {
        crate::tree::repaint::stage_repaint(
            tree,
            node_id,
            super::super::RepaintReason::ANCESTOR_INVALIDATED,
        );
        mark_picture_dirty(tree, node_id);
        current = tree.get(node_id).and_then(|node| node.parent());
    }
    tree.scene.bump_layer_epoch();
    mark_paint(tree);
}

pub(in crate::tree) fn dirty_picture(tree: &mut Tree, mut id: NodeId) -> Option<NodeId> {
    loop {
        let parent = tree.node(id).ok()?.parent();
        if parent.is_none() || renders_layer_node(tree, id) || is_picture_owner(tree, id) {
            mark_picture_dirty(tree, id);
            return Some(id);
        }
        id = parent?;
    }
}

pub(in crate::tree) fn is_picture_owner(tree: &Tree, id: NodeId) -> bool {
    tree.get(id).is_some_and(|node| {
        node.paint_flags().intersects(
            PaintFlags::PICTURE_OWNER
                | PaintFlags::PICTURE_FROM_CANVAS
                | PaintFlags::PICTURE_FROM_SHADER
                | PaintFlags::PICTURE_FROM_BOUNDARY,
        )
    })
}

/// Records the subtree of `id` as its own picture. Toggles only the list-row
/// bit, so a canvas on the same node stays installed. The first transition
/// dirties `id` and its parent owner so the parent run drops the old commands.
/// A repeat call does not.
#[cfg(any(test, feature = "test-support"))]
pub(in crate::tree) fn set_picture_owner(
    tree: &mut Tree,
    id: NodeId,
    on: bool,
) -> Result<(), Error> {
    set_picture_flag(tree, id, PaintFlags::PICTURE_OWNER, on)
}

/// Records this node's independent picture for application-driven repaints.
pub(in crate::tree) fn set_repaint_boundary(
    tree: &mut Tree,
    id: NodeId,
    on: bool,
) -> Result<(), Error> {
    set_picture_flag(tree, id, PaintFlags::PICTURE_FROM_BOUNDARY, on)
}

/// Allows the rasterizer to cache this node's subtree during its transitions.
pub(in crate::tree) fn set_transition_snapshot(
    tree: &mut Tree,
    id: NodeId,
    on: bool,
) -> Result<(), Error> {
    if tree
        .node(id)?
        .paint_flags()
        .contains(PaintFlags::TRANSITION_SNAPSHOT)
        != on
    {
        tree.node_mut(id)?
            .paint_flags_mut()
            .set(PaintFlags::TRANSITION_SNAPSHOT, on);
        crate::tree::record::invalidate_subtree_layers(tree, id);
        tree.scene.bump_layer_epoch();
        mark_paint(tree);
    }
    Ok(())
}

fn set_picture_flag(tree: &mut Tree, id: NodeId, flag: PaintFlags, on: bool) -> Result<(), Error> {
    if tree.node(id)?.paint_flags().contains(flag) == on {
        return Ok(());
    }
    tree.node_mut(id)?.paint_flags_mut().set(flag, on);
    crate::tree::record::invalidate_subtree_layers(tree, id);
    dirty_picture(tree, id);
    if let Some(parent) = tree.get(id).and_then(|node| node.parent()) {
        dirty_picture(tree, parent);
    }
    tree.scene.bump_layer_epoch();
    mark_paint(tree);
    Ok(())
}

/// Installs or clears the canvas on `id`.
///
/// An empty op list still owns a picture. Repaint only; layout stays put.
/// Sources in the list join [`Tree::image_census`] until the canvas is cleared
/// or the node is retired. The list-row picture bit is left alone.
pub(in crate::tree) fn set_canvas(
    tree: &mut Tree,
    id: NodeId,
    list: Option<crate::scene::CanvasList>,
) -> Result<(), Error> {
    let was_owner = is_picture_owner(tree, id);
    let previous = tree.node_mut(id)?.replace_canvas(list.clone());
    if previous.is_none() && list.is_none() {
        return Ok(());
    }
    if let Some(previous) = previous.as_ref() {
        tree.note_canvas_images(previous, -1);
    }
    if let Some(next) = list.as_ref() {
        tree.note_canvas_images(next, 1);
    }
    tree.node_mut(id)?
        .paint_flags_mut()
        .set(PaintFlags::PICTURE_FROM_CANVAS, list.is_some());
    crate::tree::repaint::stage_repaint(tree, id, super::super::RepaintReason::CANVAS_CALLBACK);
    repaint_picture_owner(tree, id, was_owner);
    Ok(())
}

pub(in crate::tree) fn repaint_picture_owner(tree: &mut Tree, id: NodeId, was_owner: bool) {
    if was_owner == is_picture_owner(tree, id) {
        mark_repaint(tree, id);
    } else {
        crate::tree::record::invalidate_subtree_layers(tree, id);
        dirty_picture(tree, id);
        if let Some(parent) = tree.get(id).and_then(|node| node.parent()) {
            dirty_picture(tree, parent);
        }
        tree.scene.bump_layer_epoch();
        mark_paint(tree);
    }
}

pub(in crate::tree) fn has_compositor_motion_layer(tree: &Tree, id: NodeId) -> bool {
    tree.scene
        .motion_layers
        .get(&id)
        .is_some_and(super::super::compositor_motion::MotionLayers::forces_layer)
}

pub(in crate::tree) fn renders_layer_node(tree: &Tree, id: NodeId) -> bool {
    let subtree = tree
        .scene
        .subtree_layers
        .get(&id)
        .is_some_and(|value| value.requires_clip_layer());
    tree.get(id).is_some_and(|node| {
        node.renders_layers(subtree || node.external().is_some())
            || node
                .paint_flags()
                .contains(PaintFlags::PICTURE_FROM_BOUNDARY)
    }) || crate::tree::record::uses_retained_rect(tree, id)
        || has_compositor_motion_layer(tree, id)
}

pub(in crate::tree) fn is_repaint_dirty(tree: &Tree, id: NodeId) -> bool {
    tree.get(id)
        .is_some_and(|node| node.paint_flags().contains(PaintFlags::REPAINT_DIRTY))
}

fn mark_picture_dirty(tree: &mut Tree, id: NodeId) {
    let Ok(mut node) = tree.node_mut(id) else {
        return;
    };
    let pf = node.paint_flags_mut();
    let starts_repaint =
        pf.contains(PaintFlags::PICTURE_FROM_BOUNDARY) && !pf.contains(PaintFlags::REPAINT_DIRTY);
    pf.insert(PaintFlags::REPAINT_DIRTY);
    if starts_repaint {
        tree.scene.repaint_boundaries_dirtied =
            tree.scene.repaint_boundaries_dirtied.saturating_add(1);
    }
}

pub(in crate::tree) fn take_repaint_boundaries_dirtied(tree: &mut Tree) -> u32 {
    tree.scene.take_repaint_boundaries_dirtied()
}

pub(in crate::tree) fn dirty_every_picture(tree: &mut Tree) {
    let Some(root) = tree.store.root else {
        return;
    };
    let _ = crate::tree::record::sweep_subtree_layers(tree, root);
    for index in 0..tree.store.nodes.topo.len() {
        let slot = tree.store.nodes.topo[index];
        if !slot.is_live() {
            continue;
        }
        let id = NodeId {
            index: crate::cast::u32_from_usize(index),
            generation: slot.generation,
        };
        if slot.parent.is_none() || renders_layer_node(tree, id) {
            mark_picture_dirty(tree, id);
        }
    }
}

pub(in crate::tree) fn clear_paint(tree: &mut Tree) {
    tree.scene.needs_paint = false;
}

/// Marks `id` and the nearest relayout boundary. The boundary includes `id`
/// when `id` itself is one.
pub(in crate::tree) fn mark_layout_from(tree: &mut Tree, id: NodeId) {
    if let Ok(mut node) = tree.node_mut(id) {
        node.layout_flags_mut().insert(LayoutFlags::LAYOUT_DIRTY);
        let parent = node.as_ref().parent();
        note_parent_placement(tree, parent);
    }
    mark_boundary(tree, id);
    if tree.list_cell_ancestor(id).is_none() {
        mark_layout(tree);
    }
    mark_repaint(tree, id);
}

pub(super) fn note_parent_placement(tree: &mut Tree, parent: Option<NodeId>) {
    if let Some(idx) = parent
        .and_then(|parent| tree.store.nodes.opt_idx(parent))
        .filter(|idx| tree.store.nodes.topo[idx.slot()].is_layout_active())
    {
        tree.layout.arena.set_child_placement_pending(idx, true);
    }
}

pub(super) fn mark_boundary(tree: &mut Tree, origin: NodeId) {
    let mut id = origin;
    loop {
        let Ok(node) = tree.node(id) else {
            return;
        };
        let parent = node.parent();
        let boundary = node.layout_flags().contains(LayoutFlags::RELAYOUT_BOUNDARY);
        let is_root = parent.is_none() && tree.store.root == Some(id);
        if boundary || parent.is_none() {
            if let Ok(mut node) = tree.node_mut(id) {
                node.layout_flags_mut().insert(LayoutFlags::BOUNDARY_DIRTY);
                if is_root {
                    node.layout_flags_mut()
                        .insert(LayoutFlags::RELAYOUT_BOUNDARY);
                }
            }
            if origin != id {
                note_parent_placement(tree, parent);
            }
            return;
        }
        let Some(parent) = parent else {
            return;
        };
        id = parent;
    }
}

pub(in crate::tree) fn clear_layout_flags(tree: &mut Tree, id: NodeId) {
    if let Ok(mut node) = tree.node_mut(id) {
        node.layout_flags_mut()
            .remove(LayoutFlags::LAYOUT_DIRTY | LayoutFlags::BOUNDARY_DIRTY);
    }
}

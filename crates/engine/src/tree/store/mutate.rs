use std::sync::Arc;

use taffy::prelude::*;

use super::{ListSeparatorCommands, is_flow_attachment, pins_children};
use crate::Error;
use crate::text::InlineAlign;
use crate::tree::node::{Kind, LayoutFlags, NodePresenceFlags, TopoFlags};
use crate::tree::topology::{InsertPlan, Topology};
use crate::tree::{Gesture, NodeId, Tree};

pub(super) fn set_list_child_order(tree: &mut Tree, parent: NodeId, order: Vec<NodeId>) {
    if tree.store.list_child_order.get(&parent) != Some(&order) {
        tree.store.list_child_order.insert(parent, order);
        tree.store.nodes.invalidate_euler();
        tree.mark_semantics_chain(parent);
        tree.repaint_ancestors(parent);
    }
}

pub(super) fn set_list_separators(
    tree: &mut Tree,
    parent: NodeId,
    separators: Option<ListSeparatorCommands>,
) {
    let changed = match separators {
        Some(seps) if !seps.rects.is_empty() => {
            if tree.store.list_separators.get(&parent) == Some(&seps) {
                false
            } else {
                tree.store.list_separators.insert(parent, seps);
                true
            }
        }
        _ => tree.store.list_separators.remove(&parent).is_some(),
    };
    if changed {
        tree.dirty_picture(parent);
        tree.repaint_ancestors(parent);
        tree.paint_layer_value();
    }
}

/// Moves every child of `from` onto `to`. The placeholder stays put.
pub(super) fn reparent_children(tree: &mut Tree, from: NodeId, to: NodeId) -> Result<(), Error> {
    tree.node(from)?;
    tree.node(to)?;
    let mut child = tree.node(from)?.first_child();
    let mut kids = Vec::new();
    while let Some(current) = child {
        kids.push(current);
        child = tree.node(current)?.next();
    }
    let (mut changed_from, mut changed_to) = (false, false);
    let result = kids.into_iter().try_for_each(|id| {
        insert_child(tree, to, id, None, |parent| {
            changed_from |= parent != to;
            changed_to |= parent == to;
        })
    });
    if changed_from {
        tree.queue_positional_parent(from);
    }
    if changed_to {
        tree.queue_positional_parent(to);
    }
    result
}

pub(super) fn add_child(tree: &mut Tree, parent: NodeId, child: NodeId) -> Result<(), Error> {
    tree.insert(parent, child, None)
}

/// Places `child` under `parent`, before `before` when that anchor is set.
///
/// A child that already has a parent moves. Taffy nodes that are still
/// attached to the scene node stay; `revive` runs only when they were released.
pub(super) fn insert(
    tree: &mut Tree,
    parent: NodeId,
    child: NodeId,
    before: Option<NodeId>,
) -> Result<(), Error> {
    let mut changed_old_parent = None;
    let mut changed_parent = false;
    let result = insert_child(tree, parent, child, before, |changed| {
        if changed == parent {
            changed_parent = true;
        } else {
            changed_old_parent = Some(changed);
        }
    });
    if let Some(old_parent) = changed_old_parent {
        tree.queue_positional_parent(old_parent);
    }
    if changed_parent {
        tree.queue_positional_parent(parent);
    }
    result
}

pub(super) fn insert_child(
    tree: &mut Tree,
    parent: NodeId,
    child: NodeId,
    before: Option<NodeId>,
    mut changed_parent: impl FnMut(NodeId),
) -> Result<(), Error> {
    let before = match tree.plan_insert(parent, child, before)? {
        InsertPlan::AlreadyHere => return Ok(()),
        InsertPlan::Place { before } => before,
    };

    let previous_root = tree.store.root;
    if !tree.node(parent)?.has_layout() {
        tree.revive(parent)?;
    }
    if !tree.node(child)?.has_layout() {
        tree.revive(child)?;
    }
    if tree.node(child)?.parent().is_some() {
        unlink(tree, child, &mut changed_parent)?;
    } else if tree.store.root == Some(child) {
        tree.store.root = None;
    }

    let cell = tree
        .node(child)?
        .layout_flags()
        .contains(LayoutFlags::LIST_CELL);
    if !cell {
        tree.pin_stack_child(parent, child)?;
    }
    let parent_idx = tree.store.nodes.idx(parent)?;
    let child_idx = tree.store.nodes.idx(child)?;
    let inline = tree.store.nodes.topo[parent_idx.slot()].is_text();
    let flow = is_flow_attachment(
        inline,
        tree.store.nodes.topo[child_idx.slot()]
            .layout_flags
            .contains(LayoutFlags::LIST_CELL),
        tree.store.nodes.topo[child_idx.slot()].is_layout_active(),
    );
    attach_links(tree, parent, child, before)?;
    if flow {
        tree.layout
            .arena
            .on_attach(&tree.store.nodes, parent_idx, child_idx);
    }
    if !cell {
        changed_parent(parent);
    }
    if inline {
        tree.node_mut(child)?
            .layout_flags_mut()
            .insert(LayoutFlags::INLINE_HIDDEN);
        tree.refresh_inline_layout(parent)?;
    }
    tree.refresh_ancestor_style_deps(child);
    crate::tree::repaint::stage_repaint(tree, parent, crate::tree::RepaintReason::TREE_STRUCTURE);
    crate::tree::repaint::stage_repaint(tree, child, crate::tree::RepaintReason::TREE_STRUCTURE);

    crate::tree::record::invalidate_subtree_layers(tree, parent);
    if let Ok(mut node) = tree.node_mut(child) {
        node.layout_flags_mut().insert(LayoutFlags::LAYOUT_DIRTY);
    }
    tree.note_text_tree(child);
    if !cell {
        tree.mark_layout_from(parent);
    }
    tree.promote(parent);
    if previous_root != tree.store.root {
        tree.layout.laid_out = false;
        tree.store.nodes.invalidate_euler();
    }
    mark_structure_at(tree, (!cell).then_some(parent));
    tree.store.unqueue_pending_discard(child);
    Ok(())
}

/// Detaches `child` from `parent` and queues it for [`Tree::discard_detached`].
///
/// Taffy nodes, paint paragraphs, and picture cache entries stay with the
/// scene ids. A later [`Tree::insert`] drops the id from the queue and does
/// not rebuild Taffy. A focused node in the subtree produces [`Gesture::Blur`].
/// Focus scopes inside the subtree are popped. Handlers on a detached region
/// are never hit.
pub(super) fn remove(
    tree: &mut Tree,
    parent: NodeId,
    child: NodeId,
) -> Result<Vec<Gesture>, Error> {
    if tree.store.pending_discard.contains(&child) {
        return Ok(Vec::new());
    }
    if tree.node(child)?.parent() != Some(parent) {
        return Err(Error::NotAChild);
    }
    let mut changed = false;
    let result = unlink_kept(tree, parent, child, |_| changed = true);
    if changed {
        tree.queue_positional_parent(parent);
    }
    let gestures = result?;
    tree.store.queue_pending_discard(child);
    Ok(gestures)
}

/// Detaches `child` without queueing [`Tree::discard_detached`].
///
/// The subtree keeps its Taffy nodes and ids across frames. [`Tree::discard`]
/// is what retires it. A node already queued by [`Tree::remove`] is taken off
/// that queue. A focused node still produces [`Gesture::Blur`].
pub(super) fn detach(
    tree: &mut Tree,
    parent: NodeId,
    child: NodeId,
) -> Result<Vec<Gesture>, Error> {
    let mut changed = false;
    let result = detach_child(tree, parent, child, |_| changed = true);
    if changed {
        tree.queue_positional_parent(parent);
    }
    result
}

pub(super) fn detach_child(
    tree: &mut Tree,
    parent: NodeId,
    child: NodeId,
    changed_parent: impl FnMut(NodeId),
) -> Result<Vec<Gesture>, Error> {
    let gestures = if tree.node(child)?.parent() == Some(parent) {
        unlink_kept(tree, parent, child, changed_parent)?
    } else if tree.node(child)?.parent().is_none() {
        Vec::new()
    } else {
        return Err(Error::NotAChild);
    };
    tree.store.unqueue_pending_discard(child);
    Ok(gestures)
}

pub(super) fn unlink_kept(
    tree: &mut Tree,
    parent: NodeId,
    child: NodeId,
    changed_parent: impl FnMut(NodeId),
) -> Result<Vec<Gesture>, Error> {
    crate::tree::repaint::stage_repaint(tree, parent, crate::tree::RepaintReason::TREE_STRUCTURE);
    let mut gestures = super::retire::discontinue_interaction(tree, child);
    tree.motion
        .remove_motions_where(crate::motion::MotionEndReason::TargetRemoved, |motion| {
            tree.store.nodes.contains(child, motion.node)
        });
    unlink(tree, child, changed_parent)?;
    tree.refresh_ancestor_style_deps(child);
    let cell = tree
        .node(child)?
        .layout_flags()
        .contains(LayoutFlags::LIST_CELL);
    if !cell {
        tree.mark_layout_from(parent);
    }
    mark_structure_at(tree, (!cell).then_some(parent));
    gestures.extend(tree.drain_pending());
    Ok(gestures)
}

#[doc(hidden)]
pub(super) fn set_inline_object(
    tree: &mut Tree,
    id: NodeId,
    align: InlineAlign,
    alt: Option<Arc<str>>,
) -> Result<(), Error> {
    tree.node(id)?;
    if align == InlineAlign::Baseline && alt.is_none() {
        tree.store.inline_objects.remove(&id);
    } else {
        tree.store.inline_objects.insert(id, (align, alt));
    }
    Ok(())
}

pub(super) fn unlink(
    tree: &mut Tree,
    child: NodeId,
    mut changed_parent: impl FnMut(NodeId),
) -> Result<(), Error> {
    let Some(parent) = tree.node(child)?.parent() else {
        return Ok(());
    };
    let parent_idx = tree.store.nodes.idx(parent)?;
    let child_idx = tree.store.nodes.idx(child)?;
    let inline = tree.store.nodes.topo[parent_idx.slot()].is_text();
    let child_topo = tree.store.nodes.topo[child_idx.slot()];
    let cell = child_topo.layout_flags.contains(LayoutFlags::LIST_CELL);
    let flow = is_flow_attachment(inline, cell, child_topo.is_layout_active());
    detach_links(tree, child)?;
    if flow {
        tree.layout
            .arena
            .on_detach(&tree.store.nodes, parent_idx, child_idx);
    }
    if cell {
        if let Some(order) = tree.store.list_child_order.get_mut(&parent) {
            order.retain(|&entry| entry != child);
        }
    } else {
        changed_parent(parent);
    }
    if inline {
        tree.node_mut(child)?
            .layout_flags_mut()
            .remove(LayoutFlags::INLINE_HIDDEN);
        tree.refresh_inline_layout(parent)?;
    }
    crate::tree::record::invalidate_subtree_layers(tree, parent);
    Ok(())
}

/// Links a detached child at its new position.
pub(super) fn attach_links(
    tree: &mut Tree,
    parent: NodeId,
    child: NodeId,
    before: Option<NodeId>,
) -> Result<(), Error> {
    let parent_idx = tree.store.nodes.idx(parent)?;
    let child_idx = tree.store.nodes.idx(child)?;
    let before_idx = match before {
        Some(anchor) => Some(tree.store.nodes.idx(anchor)?),
        None => None,
    };
    let prev = match before_idx {
        Some(anchor) => tree.store.nodes.topo[anchor.slot()].prev,
        None => tree.store.nodes.topo[parent_idx.slot()].last_child,
    };
    {
        let node = &mut tree.store.nodes.topo[child_idx.slot()];
        node.parent = Some(parent_idx);
        node.prev = prev;
        node.next = before_idx;
    }
    if let Some(prev) = prev {
        tree.store.nodes.topo[prev.slot()].next = Some(child_idx);
    } else {
        tree.store.nodes.topo[parent_idx.slot()].first_child = Some(child_idx);
    }
    if let Some(anchor) = before_idx {
        tree.store.nodes.topo[anchor.slot()].prev = Some(child_idx);
    } else {
        tree.store.nodes.topo[parent_idx.slot()].last_child = Some(child_idx);
    }
    let child_topo = tree.store.nodes.topo[child_idx.slot()];
    let parent_topo = &mut tree.store.nodes.topo[parent_idx.slot()];
    parent_topo.child_count += 1;
    if is_flow_attachment(
        parent_topo.is_text(),
        child_topo.layout_flags.contains(LayoutFlags::LIST_CELL),
        child_topo.is_layout_active(),
    ) {
        parent_topo.flow_child_count += 1;
    }
    if child_topo.subtree_hit_slop > 0 {
        tree.add_subtree_hit_slop(parent_idx, child_topo.subtree_hit_slop);
    }
    tree.store.nodes.invalidate_euler();
    if tree
        .store
        .nodes
        .presence(child.index)
        .contains(NodePresenceFlags::CONSTRAINT_ANCESTOR)
    {
        tree.constraints.mark_order_dirty();
        tree.store.nodes.mark_constraint_ancestors(parent);
    }
    tree.mark_semantics_chain(parent);
    Ok(())
}

pub(super) fn detach_links(tree: &mut Tree, child: NodeId) -> Result<(), Error> {
    let child_idx = tree.store.nodes.idx(child)?;
    let child_topo = tree.store.nodes.topo[child_idx.slot()];
    let (parent, prev, next) = (child_topo.parent, child_topo.prev, child_topo.next);
    if let Some(prev) = prev {
        tree.store.nodes.topo[prev.slot()].next = next;
    } else if let Some(parent) = parent {
        tree.store.nodes.topo[parent.slot()].first_child = next;
    }
    if let Some(next) = next {
        tree.store.nodes.topo[next.slot()].prev = prev;
    } else if let Some(parent) = parent {
        tree.store.nodes.topo[parent.slot()].last_child = prev;
    }
    {
        let node = &mut tree.store.nodes.topo[child_idx.slot()];
        node.parent = None;
        node.prev = None;
        node.next = None;
    }
    if let Some(parent_idx) = parent {
        let parent_topo = &mut tree.store.nodes.topo[parent_idx.slot()];
        parent_topo.child_count -= 1;
        if is_flow_attachment(
            parent_topo.is_text(),
            child_topo.layout_flags.contains(LayoutFlags::LIST_CELL),
            child_topo.is_layout_active(),
        ) {
            parent_topo.flow_child_count -= 1;
        }
        if child_topo.subtree_hit_slop > 0 {
            tree.sub_subtree_hit_slop(parent_idx, child_topo.subtree_hit_slop);
        }
        let parent_id = tree.store.nodes.id_of(parent_idx);
        tree.mark_semantics_chain(parent_id);
    }
    tree.store.nodes.invalidate_euler();
    if tree
        .store
        .nodes
        .presence(child.index)
        .contains(NodePresenceFlags::CONSTRAINT_ANCESTOR)
    {
        tree.constraints.mark_order_dirty();
    }
    Ok(())
}

pub(super) fn pin_stack_child(tree: &mut Tree, parent: NodeId, child: NodeId) -> Result<(), Error> {
    if !pins_children(tree.node(parent)?.kind()) {
        return Ok(());
    }
    let mut style = tree.node(child)?.style().as_ref().clone();
    style.grid_row = line(1);
    style.grid_column = line(1);
    tree.write_style(child, style)
}

pub(super) fn revive(tree: &mut Tree, id: NodeId) -> Result<(), Error> {
    let idx = tree.store.nodes.idx(id)?;
    if tree.store.nodes.topo[idx.slot()].is_layout_active() {
        return Ok(());
    }
    let mut child = tree.store.nodes.topo[idx.slot()].first_child;
    let mut children = Vec::new();
    while let Some(c_idx) = child {
        children.push(c_idx);
        child = tree.store.nodes.topo[c_idx.slot()].next;
    }
    for c_idx in &children {
        let c_id = tree.store.nodes.id_of(*c_idx);
        tree.revive(c_id)?;
    }
    let topo = tree.store.nodes.topo[idx.slot()];
    let kind = topo.kind();
    let cell = topo.layout_flags.contains(LayoutFlags::LIST_CELL);
    tree.layout.arena.ensure_slot(idx);
    tree.store.nodes.topo[idx.slot()].insert_flags(TopoFlags::LAYOUT_ACTIVE);
    if cell {
        tree.layout
            .arena
            .set_independent_root(&mut tree.store.nodes, idx);
    }
    let mut flow_count = 0u32;
    if kind != Kind::Text {
        for &c_idx in &children {
            let c_topo = tree.store.nodes.topo[c_idx.slot()];
            if !c_topo.layout_flags.contains(LayoutFlags::LIST_CELL) && c_topo.is_layout_active() {
                flow_count += 1;
            }
        }
    }
    tree.store.nodes.topo[idx.slot()].flow_child_count = flow_count;
    if let Some(parent_idx) = tree.store.nodes.topo[idx.slot()].parent {
        let p_topo = tree.store.nodes.topo[parent_idx.slot()];
        if is_flow_attachment(p_topo.is_text(), cell, p_topo.is_layout_active()) {
            tree.store.nodes.topo[parent_idx.slot()].flow_child_count += 1;
        }
    }
    if kind == Kind::Text {
        tree.refresh_inline_layout(id)?;
    }
    Ok(())
}

pub(super) fn release_taffy(tree: &mut Tree, id: NodeId) -> Result<(), Error> {
    let idx = tree.store.nodes.idx(id)?;
    let mut child = tree.store.nodes.topo[idx.slot()].first_child;
    while let Some(c_idx) = child {
        let next = tree.store.nodes.topo[c_idx.slot()].next;
        let c_id = tree.store.nodes.id_of(c_idx);
        tree.release_taffy(c_id)?;
        child = next;
    }
    let child_topo = tree.store.nodes.topo[idx.slot()];
    if let Some(parent_idx) = child_topo.parent {
        let p_topo = tree.store.nodes.topo[parent_idx.slot()];
        if is_flow_attachment(
            p_topo.is_text(),
            child_topo.layout_flags.contains(LayoutFlags::LIST_CELL),
            child_topo.is_layout_active(),
        ) && p_topo.is_layout_active()
        {
            tree.store.nodes.topo[parent_idx.slot()].flow_child_count -= 1;
            tree.layout
                .arena
                .on_detach(&tree.store.nodes, parent_idx, idx);
        }
    }
    tree.store.nodes.topo[idx.slot()].remove_flags(TopoFlags::LAYOUT_ACTIVE);
    tree.store.nodes.topo[idx.slot()].flow_child_count = 0;
    tree.layout.arena.release_slot(idx);
    Ok(())
}

pub(super) fn promote(tree: &mut Tree, parent: NodeId) {
    let top = tree.top(parent);
    match tree.store.root {
        None => {
            tree.store.root = Some(top);
            tree.store.nodes.invalidate_euler();
        }
        Some(root) => {
            let rooted = tree
                .node(root)
                .ok()
                .is_some_and(|node| node.parent().is_some());
            if rooted {
                tree.store.root = Some(top);
                tree.store.nodes.invalidate_euler();
            }
        }
    }
}

pub(super) fn mark_structure_at(tree: &mut Tree, parent: Option<NodeId>) {
    tree.store.bump_structure_epoch();
    tree.note_layout(crate::tree::LayoutCause::Structure);
    tree.semantics_geometry_changed(None);
    if parent.is_some_and(|id| tree.list_cell_ancestor(id).is_none()) {
        tree.mark_layout();
    } else {
        tree.mark_paint();
    }
}

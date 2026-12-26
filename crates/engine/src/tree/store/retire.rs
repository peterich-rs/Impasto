use std::sync::Arc;

use crate::Error;
use crate::geometry::MAX_GENERATION;
use crate::tree::node::{NodePresenceFlags, SlotIdx};
use crate::tree::{Discarded, Gesture, NodeId, Tree};

pub(super) fn discontinue_interaction(tree: &mut Tree, child: NodeId) -> Vec<Gesture> {
    drop_scopes_under(tree, child);
    let gestures = tree.blur_contained(child);
    tree.drop_routes_in(child);
    gestures
}

pub(super) fn drop_scopes_under(tree: &mut Tree, root: NodeId) {
    if !tree.interaction.scopes.is_empty() {
        tree.interaction
            .scopes
            .retain(|&scope| !tree.store.nodes.contains(root, scope));
    }
}

/// Retires `id` and every descendant. The caller guarantees `id` has no parent.
///
/// `remove` leaves the slots so the subtree can be inserted again. `discard`
/// is the step that makes those ids unknown. The returned ids are the ones
/// that were retired, children before their parent. A focused node in the
/// subtree also produces [`Gesture::Blur`].
pub(super) fn discard(tree: &mut Tree, id: NodeId) -> Result<Discarded, Error> {
    if tree.node(id)?.parent().is_some() {
        return Err(Error::NotAChild);
    }
    let was_root = tree.store.root == Some(id);
    tree.store.unqueue_pending_discard(id);
    drop_scopes_under(tree, id);
    let gestures = tree.blur_contained(id);
    tree.drop_routes_in(id);
    if tree.node(id)?.has_layout() {
        tree.release_taffy(id)?;
    }
    let mut retired = Vec::new();
    tree.retire_postorder(id, &mut retired)?;
    let has_list_order = !tree.store.list_child_order.is_empty();
    let has_list_seps = !tree.store.list_separators.is_empty();
    let has_containers = tree.style.has_containers();
    let has_test_ids = !tree.debug.test_ids.is_empty();
    let has_platform_views = !tree.store.platform_views.is_empty();
    let mut ids = Vec::with_capacity(retired.len());
    for (id, flags) in retired {
        ids.push(id);
        if has_list_order && tree.store.list_child_order.remove(&id).is_some() {
            tree.store.nodes.invalidate_euler();
        }
        if has_list_seps {
            tree.store.list_separators.remove(&id);
        }
        if has_containers {
            tree.style.remove_container(&id);
        }
        if flags.contains(NodePresenceFlags::HAS_CONSTRAINT) {
            tree.constraints.forget(id);
        }
        if has_test_ids {
            tree.debug.test_ids.remove(&id);
        }
        if has_platform_views && tree.store.platform_views.remove(&id) {
            tree.store.nodes.invalidate_euler();
        }
        tree.semantics.remove_autofill_node(&id);
        if flags.contains(NodePresenceFlags::HAS_INTERACTION) {
            tree.interaction.remove_discarded_node(&id);
        }
        if flags.contains(NodePresenceFlags::HAS_MOTION) {
            tree.motion.retire_node(id);
        }
    }
    if was_root {
        tree.layout.laid_out = false;
        super::mutate::mark_structure_at(tree, None);
        tree.mark_layout();
    }
    let mut gestures = gestures;
    gestures.extend(tree.drain_pending());
    Ok(Discarded { ids, gestures })
}

pub(super) fn has_pending_discard(tree: &Tree) -> bool {
    !tree.store.pending_discard.is_empty()
}

/// Retires subtrees [`Tree::remove`] detached that were not inserted again.
///
/// A child inserted before this call is left in place. Ids already retired
/// by an earlier [`Tree::discard`] are skipped.
pub(super) fn discard_detached(tree: &mut Tree) -> Discarded {
    let pending = tree.store.take_pending_discard();
    let mut ids = Vec::new();
    let mut gestures = Vec::new();
    for id in pending {
        let parentless = tree
            .node(id)
            .ok()
            .is_some_and(|node| node.parent().is_none());
        if !parentless {
            continue;
        }
        let Ok(retired) = tree.discard(id) else {
            continue;
        };
        ids.extend(retired.ids);
        gestures.extend(retired.gestures);
    }
    Discarded { ids, gestures }
}

/// Queues a parentless non-root node for retirement unless it is inserted again.
pub(super) fn discard_if_unattached(tree: &mut Tree, id: NodeId) {
    if tree.store.root != Some(id) && tree.node(id).is_ok_and(|node| node.parent().is_none()) {
        tree.store.queue_pending_discard(id);
    }
}

pub(super) fn retire_postorder(
    tree: &mut Tree,
    id: NodeId,
    retired: &mut Vec<(NodeId, NodePresenceFlags)>,
) -> Result<(), Error> {
    let mut child = tree.node(id)?.first_child();
    while let Some(current) = child {
        let next = tree.node(current)?.next();
        tree.retire_postorder(current, retired)?;
        child = next;
    }
    let flags = tree.retire(id.index);
    retired.push((id, flags));
    Ok(())
}

/// Drops whatever occupies `index` and recycles it until the generation cap.
pub(super) fn retire(tree: &mut Tree, index: u32) -> NodePresenceFlags {
    let Some(idx) = SlotIdx::try_from_index(index) else {
        return NodePresenceFlags::empty();
    };
    let Some(generation) = tree
        .store
        .nodes
        .topo
        .get(idx.slot())
        .filter(|slot| slot.is_live())
        .map(|slot| slot.generation)
    else {
        return NodePresenceFlags::empty();
    };
    let id = NodeId { index, generation };
    let flags = tree.store.nodes.presence(index);
    tree.style.remove_group(&id);
    if let Some(tracker) = tree.debug.repaint.as_mut() {
        tracker.retire(index);
    }
    if let Some(text) = tree.store.nodes.contents[idx.slot()].text_mut() {
        text.metrics = None;
        text.cached = None;
        text.painted = None;
    }
    if let Some(source) = tree.store.nodes.contents[idx.slot()]
        .image()
        .map(|image| Arc::clone(&image.source))
    {
        tree.note_image(&source, -1);
    }
    if let Some(list) = tree.store.nodes.mut_at(idx).replace_canvas(None) {
        tree.note_canvas_images(&list, -1);
    }
    if tree.store.root.is_some_and(|root| root.index == index) {
        tree.store.root = None;
    }
    tree.drop_style(index);
    if !tree.store.inline_objects.is_empty() {
        tree.store.inline_objects.remove(&id);
    }
    if !tree.scene.shader_effects.is_empty() {
        crate::tree::shader::remove_shader_effect(tree, id);
    }
    crate::tree::record::forget_retained_rect(tree, id);
    if flags.contains(NodePresenceFlags::HAS_SCROLL_RULE) {
        crate::tree::scroll::forget_scroll_rules(tree, id);
    }
    tree.scene.retire_node(id);
    if flags.contains(NodePresenceFlags::HAS_INTERACTION) {
        tree.interaction.retire_slot(id, index);
    }
    tree.layout.arena.release_slot(idx);
    tree.store.nodes.clear_slot(idx);
    if generation >= MAX_GENERATION {
        return flags;
    }
    let next_gen = generation + 1;
    tree.store.nodes.topo[idx.slot()].generation = next_gen;
    tree.store.free_slots.push(NodeId {
        index,
        generation: next_gen,
    });
    flags
}

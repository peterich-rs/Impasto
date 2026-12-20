use std::collections::HashMap;
use std::sync::Arc;

use crate::Error;
use crate::tree::node::{NodeMut, NodeRef, SlotIdx};
use crate::tree::{NodeId, Tree};

pub(super) fn has_nonzero_child_z_index(tree: &Tree, parent: NodeId) -> bool {
    if let Some(order) = tree.store.list_child_order.get(&parent) {
        return order
            .iter()
            .any(|&child| tree.get(child).is_some_and(|node| node.z_index() != 0));
    }
    let mut cursor = tree.get(parent).and_then(|node| node.first_child());
    while let Some(id) = cursor {
        let Some(node) = tree.get(id) else {
            break;
        };
        if node.z_index() != 0 {
            return true;
        }
        cursor = node.next();
    }
    false
}

pub(super) fn for_each_logical_child(tree: &Tree, parent: NodeId, mut visit: impl FnMut(NodeId)) {
    if let Some(order) = tree.store.list_child_order.get(&parent) {
        order.iter().copied().for_each(visit);
    } else {
        let mut child = tree.get(parent).and_then(|node| node.first_child());
        while let Some(id) = child {
            visit(id);
            child = tree.get(id).and_then(|node| node.next());
        }
    }
}

pub(super) fn for_each_logical_child_mut(
    tree: &mut Tree,
    parent: NodeId,
    mut visit: impl FnMut(&mut Tree, NodeId),
) {
    if tree.store.list_child_order.contains_key(&parent) {
        let mut index = 0;
        while let Some(id) = tree
            .store
            .list_child_order
            .get(&parent)
            .and_then(|order| order.get(index))
            .copied()
        {
            visit(tree, id);
            index += 1;
        }
    } else {
        let mut child = tree.get(parent).and_then(|node| node.first_child());
        while let Some(id) = child {
            child = tree.get(id).and_then(|node| node.next());
            visit(tree, id);
        }
    }
}

pub(super) fn parent(tree: &Tree, id: NodeId) -> Result<Option<NodeId>, Error> {
    Ok(tree.node(id)?.parent())
}

pub(super) fn first_child(tree: &Tree, id: NodeId) -> Result<Option<NodeId>, Error> {
    Ok(tree.node(id)?.first_child())
}

#[doc(hidden)]
pub(super) fn live_node_count(tree: &Tree) -> usize {
    tree.store
        .nodes
        .topo
        .iter()
        .filter(|slot| slot.is_live())
        .count()
}

#[doc(hidden)]
pub(super) fn test_text_spans(tree: &Tree) -> Vec<crate::scene::TextSpan> {
    tree.store
        .nodes
        .contents
        .iter()
        .enumerate()
        .filter_map(|(i, c)| tree.store.nodes.topo[i].is_live().then_some(c)?.text())
        .flat_map(|text| text.spans.iter().cloned())
        .collect()
}

pub(super) fn next_sibling(tree: &Tree, id: NodeId) -> Result<Option<NodeId>, Error> {
    Ok(tree.node(id)?.next())
}

#[doc(hidden)]
pub(super) fn is_live(tree: &Tree, id: NodeId) -> bool {
    tree.node(id).is_ok()
}

pub(super) fn node(tree: &Tree, id: NodeId) -> Result<NodeRef<'_>, Error> {
    tree.store.nodes.node(id)
}

pub(super) fn node_mut(tree: &mut Tree, id: NodeId) -> Result<NodeMut<'_>, Error> {
    tree.store.nodes.node_mut(id)
}

pub(super) fn get(tree: &Tree, id: NodeId) -> Option<NodeRef<'_>> {
    tree.store.nodes.get(id)
}

/// Every image still attached to the tree, including children of a zero-size clip.
pub(super) fn image_source_counts(tree: &Tree) -> HashMap<Arc<str>, u32> {
    tree.store.image_counts.clone()
}

pub(super) fn image_generation(tree: &Tree) -> u64 {
    tree.store.image_generation
}

pub(super) fn image_census(tree: &Tree) -> crate::semantics::ImageCensus {
    crate::semantics::ImageCensus {
        generation: tree.store.image_generation,
        counts: Arc::new(tree.store.image_counts.clone()),
    }
}

pub(super) fn layer_epoch(tree: &Tree) -> u64 {
    tree.scene.layer_epoch
}

pub(super) fn layer_tree(tree: &Tree) -> crate::scene::LayerTree {
    tree.scene.layers.clone()
}

pub(super) fn note_canvas_images(tree: &mut Tree, list: &crate::scene::CanvasList, delta: i32) {
    for image in list.images() {
        tree.note_image(&image.source, delta);
    }
}

pub(super) fn note_image(tree: &mut Tree, source: &Arc<str>, delta: i32) {
    if source.is_empty() || delta == 0 {
        return;
    }
    if delta > 0 {
        *tree
            .store
            .image_counts
            .entry(Arc::clone(source))
            .or_insert(0) += delta as u32;
    } else if let Some(count) = tree.store.image_counts.get_mut(source) {
        *count = count.saturating_sub((-delta) as u32);
        if *count == 0 {
            tree.store.image_counts.remove(source);
        }
    }
    tree.store.bump_image_generation();
}

/// Siblings with a non-zero `z_index`, in paint order. `hit` reverses that
/// order. `None` means every sibling is zero and the default order is enough.
pub(in crate::tree) fn ordered_children(
    store: &super::NodeStore,
    id: NodeId,
    hit: bool,
) -> Option<Vec<NodeId>> {
    let mut rows = Vec::new();
    if let Some(order) = store.list_child_order.get(&id) {
        let children = order
            .iter()
            .filter_map(|&id| store.nodes.get(id).map(|node| (node.z_index(), id)));
        if !children.clone().any(|(z, _)| z != 0) {
            return None;
        }
        rows.extend(children);
    } else {
        let first = store.nodes.get(id).and_then(|node| node.first_child());
        let mut cursor = first;
        loop {
            let current = store.nodes.get(cursor?)?;
            if current.z_index() != 0 {
                break;
            }
            cursor = current.next();
        }
        let mut child = first;
        while let Some(current) = child {
            let Some(node) = store.nodes.get(current) else {
                break;
            };
            rows.push((node.z_index(), current));
            child = node.next();
        }
    }
    rows.sort_by_key(|(z, _)| *z);
    let mut ids: Vec<NodeId> = rows.into_iter().map(|(_, id)| id).collect();
    if hit {
        ids.reverse();
    }
    Some(ids)
}

pub(super) fn is_under(tree: &Tree, mut node: NodeId, ancestor: NodeId) -> Result<bool, Error> {
    let mut guard = tree.store.nodes.topo.len() + 1;
    loop {
        if node == ancestor {
            return Ok(true);
        }
        if guard == 0 {
            return Err(Error::NotAChild);
        }
        guard -= 1;
        let Some(parent) = tree.node(node)?.parent() else {
            return Ok(false);
        };
        node = parent;
    }
}

pub(super) fn child_count(tree: &Tree, id: NodeId) -> Result<usize, Error> {
    Ok(tree.node(id)?.child_count() as usize)
}

pub(super) fn child_index(tree: &Tree, parent: NodeId, child: NodeId) -> Result<usize, Error> {
    let mut index = 0;
    let mut current = tree.node(parent)?.first_child();
    while let Some(id) = current {
        if id == child {
            return Ok(index);
        }
        index += 1;
        current = tree.node(id)?.next();
    }
    Err(Error::NotAChild)
}

pub(super) fn add_subtree_hit_slop(tree: &mut Tree, start: SlotIdx, delta: u32) {
    let mut cur = Some(start);
    while let Some(idx) = cur {
        let topo = &mut tree.store.nodes.topo[idx.slot()];
        debug_assert!(
            topo.subtree_hit_slop.checked_add(delta).is_some(),
            "subtree_hit_slop overflow"
        );
        topo.subtree_hit_slop += delta;
        cur = topo.parent;
    }
}

pub(super) fn sub_subtree_hit_slop(tree: &mut Tree, start: SlotIdx, delta: u32) {
    let mut cur = Some(start);
    while let Some(idx) = cur {
        let topo = &mut tree.store.nodes.topo[idx.slot()];
        debug_assert!(
            topo.subtree_hit_slop >= delta,
            "subtree_hit_slop underflow: {} < {}",
            topo.subtree_hit_slop,
            delta
        );
        topo.subtree_hit_slop -= delta;
        cur = topo.parent;
    }
}

pub(super) fn top(tree: &Tree, mut id: NodeId) -> NodeId {
    while let Some(parent) = tree.get(id).and_then(|node| node.parent()) {
        id = parent;
    }
    id
}

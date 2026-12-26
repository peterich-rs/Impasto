use rustc_hash::FxHashSet;

use super::is_flow_attachment;
use crate::Error;
use crate::tree::node::{LayoutFlags, NodePresenceFlags};
use crate::tree::topology::{RangePlan, Topology};
use crate::tree::{Gesture, NodeId, Tree};

/// Batch a range within one parent. Cross-parent moves use the general insertion path.
pub(super) fn reconcile_range(
    tree: &mut Tree,
    parent: NodeId,
    previous: &[NodeId],
    next: &[NodeId],
    before: Option<NodeId>,
) -> Result<Vec<Gesture>, Error> {
    let (desired, attached, removed) = match tree.plan_range(parent, previous, next, before)? {
        RangePlan::AlreadyHere => return Ok(Vec::new()),
        RangePlan::Replace {
            desired,
            attached,
            removed,
        } => (desired, attached, removed),
        RangePlan::Fallback { removed } => {
            let mut changed_parents = FxHashSet::default();
            let mut changed_parent = |parent| {
                changed_parents.insert(parent);
            };
            let result = (|| {
                let mut gestures = Vec::new();
                for child in removed {
                    gestures.extend(super::mutate::detach_child(
                        tree,
                        parent,
                        child,
                        &mut changed_parent,
                    )?);
                }
                let mut anchor = before;
                for &child in next.iter().rev() {
                    if tree.parent(child)? != Some(parent) || tree.next_sibling(child)? != anchor {
                        super::mutate::insert_child(
                            tree,
                            parent,
                            child,
                            anchor,
                            &mut changed_parent,
                        )?;
                    }
                    anchor = Some(child);
                }
                Ok(gestures)
            })();
            for changed in changed_parents {
                tree.queue_positional_parent(changed);
            }
            return result;
        }
    };
    let previous_root = tree.store.root;
    tree.revive(parent)?;
    for &child in &attached {
        tree.revive(child)?;
        if !tree.store.nodes.topo[tree.store.nodes.idx(child)?.slot()]
            .layout_flags
            .contains(LayoutFlags::LIST_CELL)
        {
            tree.pin_stack_child(parent, child)?;
        }
    }
    let parent_idx = tree.store.nodes.idx(parent)?;
    let parent_topo = tree.store.nodes.topo[parent_idx.slot()];
    let inline = parent_topo.is_text();
    let is_flow = |id| {
        tree.store.nodes.opt_idx(id).and_then(|c_idx| {
            let c_topo = &tree.store.nodes.topo[c_idx.slot()];
            is_flow_attachment(
                inline,
                c_topo.layout_flags.contains(LayoutFlags::LIST_CELL),
                c_topo.is_layout_active(),
            )
            .then_some(c_idx)
        })
    };
    let desired_flow: Vec<_> = desired.iter().copied().filter_map(is_flow).collect();
    let mut current = parent_topo.first_child;
    let previous_layout = std::iter::from_fn(|| {
        let cur = current?;
        current = tree.store.nodes.topo[cur.slot()].next;
        let c_topo = &tree.store.nodes.topo[cur.slot()];
        is_flow_attachment(
            inline,
            c_topo.layout_flags.contains(LayoutFlags::LIST_CELL),
            c_topo.is_layout_active(),
        )
        .then_some(cur)
    });
    let layout_changed = inline || previous_layout.ne(desired_flow.iter().copied());
    let logical_changed = layout_changed || !attached.is_empty() || !removed.is_empty();
    let attached_idxs: Vec<_> = attached
        .iter()
        .filter_map(|&id| tree.store.nodes.opt_idx(id))
        .collect();
    let removed_idxs: Vec<_> = removed
        .iter()
        .filter_map(|&id| tree.store.nodes.opt_idx(id))
        .collect();
    tree.layout.arena.on_reconcile_range(
        &tree.store.nodes,
        parent_idx,
        &attached_idxs,
        &removed_idxs,
        inline,
        layout_changed,
    );

    let mut gestures = Vec::new();
    for child in removed {
        gestures.extend(super::retire::discontinue_interaction(tree, child));
        super::mutate::detach_links(tree, child)?;
        if let Some(order) = tree.store.list_child_order.get_mut(&parent) {
            order.retain(|&entry| entry != child);
        }
        tree.node_mut(child)?
            .layout_flags_mut()
            .remove(LayoutFlags::INLINE_HIDDEN);
        tree.refresh_ancestor_style_deps(child);
    }
    let mut desired_idxs = Vec::with_capacity(desired.len());
    for &child in &desired {
        desired_idxs.push(tree.store.nodes.idx(child)?);
    }
    let mut flow_count = 0u32;
    let mut prev_idx = None;
    for (index, &child_idx) in desired_idxs.iter().enumerate() {
        let next_idx = desired_idxs.get(index + 1).copied();
        let topo = &mut tree.store.nodes.topo[child_idx.slot()];
        topo.parent = Some(parent_idx);
        topo.prev = prev_idx;
        topo.next = next_idx;
        if is_flow_attachment(
            inline,
            topo.layout_flags.contains(LayoutFlags::LIST_CELL),
            topo.is_layout_active(),
        ) {
            flow_count += 1;
        }
        prev_idx = Some(child_idx);
    }
    let p_topo = &mut tree.store.nodes.topo[parent_idx.slot()];
    p_topo.first_child = desired_idxs.first().copied();
    p_topo.last_child = desired_idxs.last().copied();
    p_topo.child_count = crate::cast::u32_from_usize(desired_idxs.len());
    p_topo.flow_child_count = flow_count;
    // `detach_links` already subtracted every removed child's count; only add the
    // newly attached subtrees that bypassed `attach_links`.
    let attached_slop: u32 = attached_idxs
        .iter()
        .map(|idx| tree.store.nodes.topo[idx.slot()].subtree_hit_slop)
        .sum();
    if attached_slop > 0 {
        tree.add_subtree_hit_slop(parent_idx, attached_slop);
    }
    if layout_changed {
        tree.queue_positional_parent(parent);
    }
    if inline {
        for &child_idx in &desired_idxs {
            tree.store.nodes.topo[child_idx.slot()]
                .layout_flags
                .insert(LayoutFlags::INLINE_HIDDEN);
        }
        tree.refresh_inline_layout(parent)?;
    }
    let mut constraint_attached = false;
    for child in attached {
        tree.refresh_ancestor_style_deps(child);
        if tree.store.root == Some(child) {
            tree.store.root = None;
        }
        if tree
            .store
            .nodes
            .presence(child.index)
            .contains(NodePresenceFlags::CONSTRAINT_ANCESTOR)
        {
            constraint_attached = true;
        }
        tree.node_mut(child)?
            .layout_flags_mut()
            .insert(LayoutFlags::LAYOUT_DIRTY);
        tree.note_text_tree(child);
    }
    if constraint_attached {
        tree.constraints.mark_order_dirty();
        tree.store.nodes.mark_constraint_ancestors(parent);
    }
    tree.store.nodes.invalidate_euler();
    crate::tree::record::invalidate_subtree_layers(tree, parent);
    if logical_changed {
        tree.mark_layout_from(parent);
    }
    tree.promote(parent);
    if previous_root != tree.store.root {
        tree.layout.laid_out = false;
    }
    super::mutate::mark_structure_at(tree, logical_changed.then_some(parent));
    tree.mark_semantics_chain(parent);
    for &id in next {
        tree.store.unqueue_pending_discard(id);
    }
    gestures.extend(tree.drain_pending());
    Ok(gestures)
}

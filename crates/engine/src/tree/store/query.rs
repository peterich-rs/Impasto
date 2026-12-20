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

pub(in crate::tree) fn utf16_byte(text: &str, unit: u32) -> Option<usize> {
    let mut offset = 0;
    for (index, ch) in text.char_indices() {
        if offset == unit {
            return Some(index);
        }
        offset += if ch.len_utf16() == 1 { 1 } else { 2 };
        if offset > unit {
            return None;
        }
    }
    (offset == unit).then_some(text.len())
}

pub(in crate::tree) fn transformed_offset(
    text: &crate::tree::node::TextPayload,
    transform: crate::scene::TextTransform,
    orig_utf16: u32,
) -> (u32, usize) {
    if text.spans.is_empty() {
        return transform.map_utf16_offset(text.display_text(), orig_utf16);
    }
    let mut seen_utf16 = 0u32;
    let mut out_utf16 = 0u32;
    let mut out_byte = 0usize;
    for span in text.spans.iter() {
        let span_u16 = crate::text::utf16_len(&span.utf8);
        if orig_utf16 <= seen_utf16.saturating_add(span_u16) {
            let (du, db) =
                transform.map_utf16_offset(&span.utf8, orig_utf16.saturating_sub(seen_utf16));
            return (out_utf16.saturating_add(du), out_byte + db);
        }
        let transformed = transform.apply(&span.utf8);
        seen_utf16 = seen_utf16.saturating_add(span_u16);
        out_utf16 = out_utf16.saturating_add(crate::text::utf16_len(&transformed));
        out_byte += transformed.len();
    }
    (out_utf16, out_byte)
}

impl super::NodeStore {
    pub(in crate::tree) fn is_text(&self, id: NodeId) -> Result<bool, Error> {
        Ok(self.nodes.node(id)?.kind() == crate::tree::node::Kind::Text)
    }

    pub(in crate::tree) fn plain_text(&self, id: NodeId) -> Result<Option<&str>, Error> {
        let text = self.nodes.node(id)?.text().ok_or(Error::NotText)?;
        Ok((text.spans.is_empty() && text.links.is_empty()).then_some(text.utf8.as_ref()))
    }

    pub(in crate::tree) fn text_len(&self, id: NodeId) -> Result<u32, Error> {
        Ok(crate::text::utf16_len(
            &self.nodes.node(id)?.text().ok_or(Error::NotText)?.utf8,
        ))
    }

    pub(in crate::tree) fn text_grapheme_step(
        &self,
        id: NodeId,
        unit: u32,
        forward: bool,
    ) -> Result<u32, Error> {
        let text = &self.nodes.node(id)?.text().ok_or(Error::NotText)?.utf8;
        let index = crate::text::grapheme_index(text, unit);
        let next = if forward {
            index.saturating_add(1)
        } else {
            index.saturating_sub(1)
        };
        Ok(crate::text::grapheme_unit(text, next))
    }

    pub(in crate::tree) fn editor_snapshot(
        &self,
        id: NodeId,
    ) -> Option<(u64, crate::text::TextEditingValue)> {
        let editor = self.nodes.node(id).ok()?.text()?.editor.as_ref()?;
        Some((editor.revision(), editor.value().clone()))
    }

    pub(in crate::tree) fn editor_text(&self, id: NodeId) -> Option<String> {
        self.nodes
            .node(id)
            .ok()?
            .text()?
            .editor
            .as_ref()
            .map(|editor| editor.value().text.clone())
    }

    pub(in crate::tree) fn text_clipboard(&self, id: NodeId) -> Result<Option<String>, Error> {
        let node = self.nodes.node(id)?;
        Ok(node
            .text()
            .and_then(|text| text.editor.as_ref())
            .and_then(|editor| editor.clipboard().map(str::to_owned)))
    }

    pub(in crate::tree) fn secure_source_text(&self, id: NodeId) -> Option<Arc<str>> {
        let text = self.nodes.node(id).ok()?.text()?;
        (text.secure && !text.utf8.is_empty()).then(|| Arc::clone(&text.utf8))
    }

    pub(in crate::tree) fn is_paragraph(&self, id: NodeId) -> bool {
        self.nodes
            .get(id)
            .and_then(|node| node.text())
            .is_some_and(|text| text.paragraph)
    }

    pub(in crate::tree) fn display_utf16_range(
        &self,
        id: NodeId,
        start: u32,
        end: u32,
    ) -> (u32, u32) {
        let Ok(node) = self.nodes.node(id) else {
            return (start, end);
        };
        let Some(text) = node.text() else {
            return (start, end);
        };
        let transform = text.style.text_transform;
        if text.editor.is_some() || transform == crate::scene::TextTransform::None {
            return (start, end);
        }
        (
            transformed_offset(text, transform, start).0,
            transformed_offset(text, transform, end).0,
        )
    }

    pub(in crate::tree) fn text_plain_copy(
        &self,
        id: NodeId,
        start: u32,
        end: u32,
    ) -> Result<String, Error> {
        let text = self.nodes.node(id)?.text().ok_or(Error::NotText)?;
        let length = crate::text::utf16_len(&text.utf8);
        let start = start.min(length);
        let end = end.min(length);
        let (start, end) = (start.min(end), start.max(end));
        if start == end {
            return Ok(String::new());
        }
        let start_byte = utf16_byte(&text.utf8, start)
            .or_else(|| utf16_byte(&text.utf8, start.saturating_sub(1)))
            .ok_or(Error::BadNumber)?;
        let end_byte = utf16_byte(&text.utf8, end)
            .or_else(|| utf16_byte(&text.utf8, end.saturating_add(1)))
            .ok_or(Error::BadNumber)?;
        let mut copy = String::new();
        let mut cursor = start_byte;
        for anchor in text.inline_anchors.iter().filter(|anchor| {
            (start..end).contains(&anchor.utf16_index)
                && self
                    .nodes
                    .get(anchor.node)
                    .is_some_and(|node| node.parent() == Some(id))
        }) {
            if let Some(index) = utf16_byte(&text.utf8, anchor.utf16_index)
                && text
                    .utf8
                    .get(index..end_byte)
                    .is_some_and(|tail| tail.starts_with('\u{fffc}'))
            {
                copy.push_str(&text.utf8[cursor..index]);
                copy.push_str(&anchor.alt_text);
                cursor = index + '\u{fffc}'.len_utf8();
            }
        }
        copy.push_str(&text.utf8[cursor..end_byte]);
        Ok(copy)
    }

    pub(in crate::tree) fn paragraph_contents(&self, id: NodeId) -> Option<String> {
        self.plain_text(id)
            .ok()
            .flatten()
            .map(str::to_owned)
            .or_else(|| self.text_plain_copy(id, 0, self.text_len(id).ok()?).ok())
    }

    pub(in crate::tree) fn clear_metrics(&mut self, id: NodeId) {
        if let Ok(mut node) = self.nodes.node_mut(id)
            && let Some(text) = node.text_mut()
        {
            text.metrics = None;
            text.cached = None;
            text.painted = None;
        }
    }
}

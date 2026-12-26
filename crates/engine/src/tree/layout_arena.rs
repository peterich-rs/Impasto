//! Unified SoA layout state and direct Taffy trait adapters.

use crate::Error;
use crate::geometry::NodeId;
use crate::text::InlineBoxKey;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use taffy::prelude::{Layout, NodeId as TaffyId, *};
use taffy::style::{AlignContentKeyword, BoxSizing, Contain, Direction, Overflow};
use taffy::{
    AxisStaticEdge, AxisStaticPosition, Baselines, BlockContext, Cache, CacheTree, CalcHandle,
    DetailedGridInfo, DetailedLayoutInfo, LayoutBlockContainer, LayoutContainingBlock,
    LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree,
    MaybeResolve, OofCandidate, OofCandidates, OofPositioningArea, Point, RequestedAxis,
    ResolveOrZero, RoundTree, RunMode, ScrollableOverflow, SizingMode, TraversePartialTree,
    TraverseTree, compute_block_layout, compute_flexbox_layout, compute_grid_layout,
    compute_hidden_layout, compute_oof_layout, compute_root_layout, round_layout,
};

use super::layout::RootLayoutTrigger;
use super::node::{LayoutFlags, NodeArena, SlotIdx, TopoFlags, TopoSlot};

#[cfg(test)]
mod tests;
mod view;

use view::View;

type Query = (LayoutInput, LayoutOutput);

/// Maximum number of columns accepted by the Masonry layout solver.
pub const MAX_MASONRY_COLUMNS: u32 = 64;

const QUERY_LIMIT: usize = 8;
const ROUND_PARENT: TaffyId = TaffyId::new(u64::MAX);
// Even rounding epochs mark a box change. The low bit marks a descendant change.
const DESCENDANT_ROUNDED: u64 = 1;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LayoutSpec {
    Masonry {
        columns: u32,
        column_gap: f32,
        row_gap: f32,
    },
}

#[derive(Default)]
pub(super) struct Queries {
    first: Option<Query>,
    rest: Vec<Query>,
    complete: bool,
}

impl Queries {
    fn iter(&self) -> impl Iterator<Item = &Query> {
        self.first.iter().chain(&self.rest)
    }

    fn push(&mut self, input: LayoutInput, output: &LayoutOutput) {
        let Some((first_input, first_output)) = &mut self.first else {
            self.first = Some((input, output.clone()));
            self.complete = true;
            return;
        };
        if *first_input == input {
            first_output.clone_from(output);
        } else if let Some((_, previous)) = self.rest.iter_mut().find(|(key, _)| *key == input) {
            previous.clone_from(output);
        } else if self.rest.len() + 1 < QUERY_LIMIT {
            self.rest.push((input, output.clone()));
        } else {
            self.complete = false;
        }
    }
}

#[derive(Default)]
pub(super) struct BoundaryQueries {
    pub(super) latest_layout: Option<LayoutInput>,
    pub(super) queries: Queries,
}

#[derive(Default)]
pub(super) struct InlineChildren {
    pub(super) anchors: Arc<[(SlotIdx, InlineBoxKey)]>,
    pub(super) measured: Arc<[InlineBoxKey]>,
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    pub(super) struct LayoutSlotFlags: u8 {
        const OCCUPIED                = 1 << 0;
        const NEEDS_BASELINE          = 1 << 1;
        const CHILD_PLACEMENT_PENDING = 1 << 2;
    }
}

fn grow_to<T: Clone>(vec: &mut Vec<T>, new_len: usize, fill: T) {
    if new_len > vec.capacity() {
        let cap = vec.capacity();
        let target = new_len.max(cap.saturating_add((cap >> 2).max(64)));
        vec.reserve_exact(target - vec.len());
    }
    vec.resize(new_len, fill);
}

#[derive(Default)]
pub(super) struct LayoutArena {
    pub(super) unrounded: Vec<Layout>,
    pub(super) rounded: Vec<Layout>,
    pub(super) rounded_epochs: Vec<u64>,
    pub(super) slot_flags: Vec<LayoutSlotFlags>,
    pub(super) caches: FxHashMap<SlotIdx, Box<Cache>>,
    pub(super) queries: FxHashMap<SlotIdx, Box<BoundaryQueries>>,
    pub(super) hoisted: FxHashMap<SlotIdx, Vec<SlotIdx>>,
    pub(super) containing: FxHashMap<SlotIdx, SlotIdx>,
    pub(super) details: FxHashMap<SlotIdx, DetailedLayoutInfo>,
    pub(super) inline: FxHashMap<SlotIdx, Box<InlineChildren>>,
    pub(super) inline_owner: FxHashMap<SlotIdx, SlotIdx>,
    pub(super) baseline: FxHashMap<SlotIdx, f32>,
    pub(super) last_available: FxHashMap<SlotIdx, Size<AvailableSpace>>,
    had_inline: bool,
    // Count in reverse depth order during replay so a boundary sees the
    // results of any changed boundaries inside it.
    pending: FxHashSet<SlotIdx>,
    dirty_roots: FxHashSet<SlotIdx>,
    root_dirty: Option<RootLayoutTrigger>,
    rounded_epoch: u64,
    cache_hits: Cell<u32>,
    cache_misses: Cell<u32>,
    #[cfg(test)]
    pub(super) force_full_flex: bool,
    #[cfg(test)]
    pub(super) linear_flex_root: bool,
    #[cfg(test)]
    pub(super) linear_flex_layouts: usize,
}

impl LayoutArena {
    #[cfg(test)]
    pub(super) fn memory_stats(&self) -> (usize, usize, usize, usize, usize, usize) {
        let vec_cap = self.unrounded.capacity() * size_of::<Layout>()
            + self.rounded.capacity() * size_of::<Layout>()
            + self.rounded_epochs.capacity() * size_of::<u64>()
            + self.slot_flags.capacity() * size_of::<LayoutSlotFlags>();
        let live = self
            .slot_flags
            .iter()
            .filter(|f| f.contains(LayoutSlotFlags::OCCUPIED))
            .count();
        let live_caches = self.caches.len();
        let cache_bytes = self.caches.capacity()
            * (size_of::<SlotIdx>() + size_of::<Box<Cache>>() + 1)
            + live_caches * size_of::<Cache>();
        let query_bytes = self.queries.capacity()
            * (size_of::<SlotIdx>() + size_of::<Box<BoundaryQueries>>() + 1)
            + self.queries.len() * size_of::<BoundaryQueries>()
            + self
                .queries
                .values()
                .map(|q| q.queries.rest.capacity() * size_of::<Query>())
                .sum::<usize>();
        let hoisted_bytes = self.hoisted.capacity()
            * (size_of::<SlotIdx>() + size_of::<Vec<SlotIdx>>() + 1)
            + self
                .hoisted
                .values()
                .map(|v| v.capacity() * size_of::<SlotIdx>())
                .sum::<usize>()
            + self.containing.capacity() * (size_of::<SlotIdx>() + size_of::<SlotIdx>() + 1);
        let details_bytes =
            self.details.capacity() * (size_of::<SlotIdx>() + size_of::<DetailedLayoutInfo>() + 1);
        let inline_bytes = self.inline.capacity()
            * (size_of::<SlotIdx>() + size_of::<Box<InlineChildren>>() + 1)
            + self.inline.len() * size_of::<InlineChildren>()
            + self.inline_owner.capacity() * (size_of::<SlotIdx>() + size_of::<SlotIdx>() + 1)
            + self.baseline.capacity() * (size_of::<SlotIdx>() + size_of::<f32>() + 1)
            + self.last_available.capacity()
                * (size_of::<SlotIdx>() + size_of::<Size<AvailableSpace>>() + 1);
        let extra = cache_bytes + query_bytes + hoisted_bytes + details_bytes + inline_bytes;
        let per_slot_sz = size_of::<Layout>() * 2 + size_of::<u64>() + size_of::<LayoutSlotFlags>();
        (
            live,
            live_caches,
            per_slot_sz,
            size_of::<Cache>(),
            vec_cap,
            extra,
        )
    }

    #[inline]
    pub(super) fn is_occupied(&self, idx: SlotIdx) -> bool {
        self.slot_flags
            .get(idx.slot())
            .is_some_and(|flags| flags.contains(LayoutSlotFlags::OCCUPIED))
    }

    #[inline]
    pub(super) fn clear_cache(&mut self, idx: SlotIdx) {
        if let Some(cache) = self.caches.get_mut(&idx) {
            cache.clear();
        }
    }

    pub(super) fn ensure_slot(&mut self, idx: SlotIdx) {
        let slot = idx.slot();
        if slot >= self.slot_flags.len() {
            let new_len = slot + 1;
            grow_to(&mut self.unrounded, new_len, Layout::with_order(0));
            grow_to(&mut self.rounded, new_len, Layout::with_order(0));
            grow_to(&mut self.rounded_epochs, new_len, 0);
            grow_to(&mut self.slot_flags, new_len, LayoutSlotFlags::empty());
        }
        if !self.slot_flags[slot].contains(LayoutSlotFlags::OCCUPIED) {
            self.unrounded[slot] = Layout::with_order(0);
            self.rounded[slot] = Layout::with_order(0);
            self.rounded_epochs[slot] = 0;
            self.slot_flags[slot] = LayoutSlotFlags::OCCUPIED;
        }
    }

    pub(super) fn release_slot(&mut self, idx: SlotIdx) {
        let slot = idx.slot();
        if let Some(flags) = self.slot_flags.get_mut(slot) {
            *flags = LayoutSlotFlags::empty();
            self.rounded_epochs[slot] = 0;
        }
        self.caches.remove(&idx);
        self.queries.remove(&idx);
        self.details.remove(&idx);
        self.last_available.remove(&idx);
        self.baseline.remove(&idx);
        self.pending.remove(&idx);
        self.dirty_roots.remove(&idx);
        self.detach_from_containing(idx);
        if let Some(owner) = self.inline_owner.remove(&idx)
            && let Some(inline) = self.inline.get_mut(&owner)
        {
            inline.anchors = inline
                .anchors
                .iter()
                .copied()
                .filter(|(child, _)| *child != idx)
                .collect();
        }
        if let Some(inline) = self.inline.remove(&idx) {
            for &(child, _) in inline.anchors.iter() {
                self.inline_owner.remove(&child);
            }
        }
        if let Some(hoisted_children) = self.hoisted.remove(&idx) {
            for child in hoisted_children {
                if self.containing.get(&child) == Some(&idx) {
                    self.containing.remove(&child);
                }
            }
        }
    }

    pub(super) fn layout(&self, idx: SlotIdx) -> Result<&Layout, Error> {
        self.is_occupied(idx)
            .then(|| &self.rounded[idx.slot()])
            .ok_or_else(|| crate::LayoutError::InvalidNode(idx.index()).into())
    }

    pub(super) fn hoisted_owner(&self, nodes: &NodeArena, idx: SlotIdx) -> Option<NodeId> {
        let containing = *self.containing.get(&idx)?;
        let topo = nodes.topo.get(idx.slot())?;
        if topo.parent == Some(containing) {
            return None;
        }
        let c_topo = nodes.topo.get(containing.slot())?;
        c_topo.is_live().then(|| nodes.id_of(containing))
    }

    pub(super) fn set_inline(
        &mut self,
        nodes: &NodeArena,
        paragraph: SlotIdx,
        anchors: Vec<(SlotIdx, InlineBoxKey)>,
    ) {
        if let Some(old) = self.inline.remove(&paragraph) {
            for &(child, _) in old.anchors.iter() {
                self.inline_owner.remove(&child);
            }
        }
        if !anchors.is_empty() {
            for &(child, _) in &anchors {
                self.inline_owner.insert(child, paragraph);
            }
            self.had_inline = true;
            self.inline.insert(
                paragraph,
                Box::new(InlineChildren {
                    anchors: anchors.into(),
                    ..InlineChildren::default()
                }),
            );
        }
        self.invalidate(nodes, paragraph, paragraph, "inline_objects");
    }

    pub(super) fn inline_metrics(&self, paragraph: SlotIdx) -> Arc<[InlineBoxKey]> {
        self.inline
            .get(&paragraph)
            .map_or_else(|| Arc::from([]), |inline| Arc::clone(&inline.measured))
    }

    fn layout_parent(&self, topo: &[TopoSlot], idx: SlotIdx) -> Option<SlotIdx> {
        topo[idx.slot()]
            .parent
            .or_else(|| self.inline_owner.get(&idx).copied())
    }

    fn mark_rounded_change(&mut self, topo: &[TopoSlot], idx: SlotIdx) {
        if self.rounded_epoch == 0 {
            self.begin_layout();
        }
        let epoch = self.rounded_epoch;
        if self.is_occupied(idx) {
            let slot = idx.slot();
            self.rounded_epochs[slot] = self.rounded_epochs[slot].max(epoch);
        }
        let descendant = epoch | DESCENDANT_ROUNDED;
        let mut parent = self.layout_parent(topo, idx);
        while let Some(p_idx) = parent {
            if self.is_occupied(p_idx) {
                let p_slot = p_idx.slot();
                if self.rounded_epochs[p_slot] == descendant {
                    break;
                }
                self.rounded_epochs[p_slot] = descendant;
            }
            parent = self.layout_parent(topo, p_idx);
        }
    }

    pub(super) fn detach_from_containing(&mut self, child: SlotIdx) -> Option<SlotIdx> {
        let containing = self.containing.remove(&child)?;
        if let Some(list) = self.hoisted.get_mut(&containing) {
            list.retain(|&id| id != child);
            if list.is_empty() {
                self.hoisted.remove(&containing);
            }
            Some(containing)
        } else {
            None
        }
    }

    pub(super) fn detach_subtree_from_ancestors(
        &mut self,
        nodes: &NodeArena,
        root: SlotIdx,
        origin: SlotIdx,
    ) {
        if self.containing.is_empty() {
            return;
        }
        let mut subtree = FxHashSet::default();
        let mut stack = vec![root];
        while let Some(idx) = stack.pop() {
            if !subtree.insert(idx) {
                continue;
            }
            if let Some(slot) = nodes.topo.get(idx.slot()) {
                let mut child = slot.first_child;
                while let Some(c) = child {
                    stack.push(c);
                    child = nodes.topo[c.slot()].next;
                }
            }
        }
        let mut to_invalidate = FxHashSet::default();
        for &idx in &subtree {
            let Some(&containing) = self.containing.get(&idx) else {
                continue;
            };
            if subtree.contains(&containing) {
                continue;
            }
            if let Some(owner) = self.detach_from_containing(idx)
                && owner != origin
            {
                to_invalidate.insert(owner);
            }
        }
        for owner in to_invalidate {
            if self.is_occupied(owner) {
                self.invalidate(nodes, owner, origin, "structure");
            }
        }
    }

    pub(super) fn on_attach(&mut self, nodes: &NodeArena, parent: SlotIdx, child: SlotIdx) {
        self.queries.remove(&child);
        self.invalidate(nodes, parent, parent, "structure");
    }

    pub(super) fn on_detach(&mut self, nodes: &NodeArena, parent: SlotIdx, child: SlotIdx) {
        if let Some(bq) = self.queries.get_mut(&child) {
            bq.latest_layout = None;
        }
        self.pending.remove(&child);
        self.detach_subtree_from_ancestors(nodes, child, parent);
        self.invalidate(nodes, parent, parent, "structure");
    }

    pub(super) fn on_reconcile_range(
        &mut self,
        nodes: &NodeArena,
        parent: SlotIdx,
        attached: &[SlotIdx],
        removed: &[SlotIdx],
        inline: bool,
        layout_changed: bool,
    ) {
        for &child in attached {
            if nodes.topo[child.slot()].parent != Some(parent) {
                self.queries.remove(&child);
            }
        }
        for &child in removed {
            if let Some(bq) = self.queries.get_mut(&child) {
                bq.latest_layout = None;
            }
            self.pending.remove(&child);
            self.detach_subtree_from_ancestors(nodes, child, parent);
        }
        if layout_changed && !inline {
            self.invalidate(nodes, parent, parent, "structure");
        }
    }

    pub(super) fn on_style_changed(&mut self, nodes: &NodeArena, idx: SlotIdx, style: &Style) {
        let old_containing = self.containing.get(&idx).copied();
        let detach = old_containing.is_some()
            && (!matches!(style.position, Position::Absolute | Position::Fixed)
                || style.display == Display::None);
        if self.is_occupied(idx) {
            self.clear_cache(idx);
        }
        self.queries.remove(&idx);
        if detach {
            self.detach_from_containing(idx);
        }
        self.pending.remove(&idx);
        let parent = self.layout_parent(&nodes.topo, idx);
        if nodes.topo[idx.slot()]
            .flags()
            .contains(TopoFlags::INDEPENDENT_ROOT)
        {
            self.dirty_roots.insert(idx);
        }
        if let Some(parent) = parent {
            self.invalidate(nodes, parent, idx, "style");
        }
        if let Some(containing) = old_containing.filter(|&c| Some(c) != parent) {
            self.invalidate(nodes, containing, idx, "style");
        }
    }

    pub(super) fn invalidate_node(&mut self, nodes: &NodeArena, idx: SlotIdx, cause: &'static str) {
        self.invalidate(nodes, idx, idx, cause);
    }

    pub(super) fn invalidate_spec(&mut self, nodes: &NodeArena, idx: SlotIdx) {
        self.invalidate(nodes, idx, idx, "layout_spec");
    }

    fn note_root(&mut self, nodes: &NodeArena, idx: SlotIdx, cause: &'static str) {
        if self.root_dirty.is_none() {
            let node = nodes
                .topo
                .get(idx.slot())
                .filter(|t| t.is_live())
                .map(|_| nodes.id_of(idx));
            self.root_dirty = Some(RootLayoutTrigger { node, cause });
        }
    }

    pub(super) fn dirty_root(&mut self, nodes: &NodeArena, idx: SlotIdx, cause: &'static str) {
        self.clear_ancestors(nodes, idx, idx, cause);
    }

    fn clear_ancestors(
        &mut self,
        nodes: &NodeArena,
        mut idx: SlotIdx,
        origin: SlotIdx,
        cause: &'static str,
    ) {
        loop {
            if self.is_occupied(idx) {
                self.clear_cache(idx);
            }
            if nodes.topo[idx.slot()]
                .flags()
                .contains(TopoFlags::INDEPENDENT_ROOT)
            {
                self.dirty_roots.insert(idx);
                return;
            }
            if let Some(parent) = self.layout_parent(&nodes.topo, idx) {
                idx = parent;
            } else {
                self.note_root(nodes, origin, cause);
                return;
            }
        }
    }

    fn invalidate(
        &mut self,
        nodes: &NodeArena,
        mut idx: SlotIdx,
        origin: SlotIdx,
        cause: &'static str,
    ) {
        loop {
            if self.is_occupied(idx) {
                self.clear_cache(idx);
            }
            if nodes.topo[idx.slot()]
                .flags()
                .contains(TopoFlags::INDEPENDENT_ROOT)
            {
                self.dirty_roots.insert(idx);
                return;
            }
            if self.can_relayout(nodes, idx)
                && !self.in_inline_subtree(&nodes.topo, idx)
                && !self.in_independent_root(&nodes.topo, idx)
            {
                self.pending.insert(idx);
                return;
            }
            self.queries.remove(&idx);
            if let Some(parent) = self.layout_parent(&nodes.topo, idx) {
                idx = parent;
            } else {
                self.note_root(nodes, origin, cause);
                return;
            }
        }
    }

    fn in_independent_root(&self, topo: &[TopoSlot], mut idx: SlotIdx) -> bool {
        while let Some(parent) = self.layout_parent(topo, idx) {
            if topo[parent.slot()]
                .flags()
                .contains(TopoFlags::INDEPENDENT_ROOT)
            {
                return true;
            }
            idx = parent;
        }
        false
    }

    pub(super) fn set_independent_root(&mut self, nodes: &mut NodeArena, idx: SlotIdx) {
        nodes.topo[idx.slot()].insert_flags(TopoFlags::INDEPENDENT_ROOT);
        self.dirty_roots.insert(idx);
    }

    pub(super) fn has_dirty_roots(&self) -> bool {
        !self.dirty_roots.is_empty()
    }

    pub(super) fn is_cell_dirty(&self, idx: SlotIdx) -> bool {
        self.dirty_roots.contains(&idx)
    }

    fn take_dirty_cell(&mut self, idx: SlotIdx) -> bool {
        self.dirty_roots.remove(&idx)
    }

    pub(super) fn compute_cell_layout(
        &mut self,
        nodes: &NodeArena,
        idx: SlotIdx,
        available: Size<AvailableSpace>,
        measure: impl FnMut(LayoutInput, Option<usize>, &Style, bool, &[InlineBoxKey]) -> LayoutOutput,
    ) -> bool {
        if !self.take_dirty_cell(idx) && self.last_available.get(&idx).copied() == Some(available) {
            return false;
        }
        self.begin_layout();
        self.last_available.insert(idx, available);
        self.compute_layout_with_measure(nodes, idx, available, measure);
        true
    }

    fn in_inline_subtree(&self, topo: &[TopoSlot], mut idx: SlotIdx) -> bool {
        if !self.had_inline {
            return false;
        }
        loop {
            if self.inline_owner.contains_key(&idx) {
                return true;
            }
            let Some(parent) = topo[idx.slot()].parent else {
                return false;
            };
            idx = parent;
        }
    }

    fn eligible(&self, nodes: &NodeArena, idx: SlotIdx) -> bool {
        let slot = &nodes.topo[idx.slot()];
        if slot.flow_child_count == 0 {
            return false;
        }
        let Some(parent) = slot.parent else {
            return false;
        };
        let style = &nodes.styles[idx.slot()];
        let parent_style = &nodes.styles[parent.slot()];
        let points = |dimension: Dimension| dimension.into_raw().tag() == CompactLength::LENGTH_TAG;
        let definite = |dimension: Dimension| !dimension.is_auto();
        let specified_size = definite(style.size.width) && definite(style.size.height);
        let flex_size = style.flex_grow > 0.0
            && definite(style.flex_basis)
            && (!style.min_size.width.is_auto() || style.overflow.x != Overflow::Visible)
            && (!style.min_size.height.is_auto() || style.overflow.y != Overflow::Visible);
        let clipped =
            style.overflow.x != Overflow::Visible || style.overflow.y != Overflow::Visible;
        if style.display == Display::None || parent_style.display == Display::None {
            return false;
        }
        if style.position == Position::Absolute {
            return specified_size || flex_size || clipped;
        }
        if parent_style.display != Display::Flex || style.position != Position::Relative {
            return false;
        }
        let main_size = if matches!(
            parent_style.flex_direction,
            FlexDirection::Row | FlexDirection::RowReverse
        ) {
            style.size.width
        } else {
            style.size.height
        };
        // A fixed main axis can form a boundary even when the cross axis
        // gets its size from the parent's stretch alignment.
        let fixed_main = points(main_size)
            && style.flex_basis.is_auto()
            && style.flex_grow == 0.0
            && style.flex_shrink == 0.0
            && slot.flow_child_count > 0;
        let baseline = |align: AlignItems| align.keyword() == AlignItemsKeyword::Baseline;
        (specified_size || flex_size || clipped || fixed_main)
            && !baseline(parent_style.align_items)
            && !style.align_self.is_some_and(baseline)
    }

    fn can_relayout(&self, nodes: &NodeArena, idx: SlotIdx) -> bool {
        let points = |dimension: Dimension| dimension.into_raw().tag() == CompactLength::LENGTH_TAG;
        let Some(bq) = self.queries.get(&idx) else {
            return false;
        };
        let style = &nodes.styles[idx.slot()];
        let topo = &nodes.topo[idx.slot()];
        self.eligible(nodes, idx)
            && bq.latest_layout.is_some_and(|input| {
                (points(style.size.width) && points(style.size.height))
                    || (input.known_dimensions.width.is_some()
                        && input.known_dimensions.height.is_some())
            })
            && bq.queries.complete
            && (!matches!(style.position, Position::Absolute | Position::Fixed)
                || (self.containing.get(&idx).copied() == topo.parent
                    && self.containing.contains_key(&idx)))
            && bq
                .queries
                .iter()
                .all(|(_, output)| output.oof_candidates.is_empty())
    }

    fn wants_baseline(&self, nodes: &NodeArena, idx: SlotIdx) -> bool {
        let Some(parent) = nodes.topo[idx.slot()].parent else {
            return false;
        };
        let parent_style = &nodes.styles[parent.slot()];
        (parent_style.display == Display::Grid
            || (parent_style.display == Display::Flex
                && matches!(
                    parent_style.flex_direction,
                    FlexDirection::Row | FlexDirection::RowReverse
                )))
            && nodes.styles[idx.slot()]
                .align_self
                .unwrap_or(parent_style.align_items)
                .keyword()
                == AlignItemsKeyword::Baseline
    }

    fn ancestor_baseline(&self, nodes: &NodeArena, idx: SlotIdx) -> bool {
        let mut current = nodes.topo[idx.slot()].parent;
        while let Some(ancestor) = current {
            if self.wants_baseline(nodes, ancestor) {
                return true;
            }
            current = nodes.topo[ancestor.slot()].parent;
        }
        false
    }

    fn depth(&self, nodes: &NodeArena, mut idx: SlotIdx) -> usize {
        let mut depth = 0;
        while let Some(parent) = nodes.topo[idx.slot()].parent {
            idx = parent;
            depth += 1;
        }
        depth
    }

    pub(super) fn begin_layout(&mut self) {
        self.rounded_epoch = self.rounded_epoch.wrapping_add(2);
        if self.rounded_epoch == 0 {
            self.rounded_epochs.fill(0);
            self.rounded_epoch = 2;
        }
    }

    pub(super) fn subtree_changed(&self, idx: SlotIdx) -> bool {
        self.rounded_epoch != 0
            && self.is_occupied(idx)
            && self.rounded_epochs[idx.slot()] >= self.rounded_epoch
    }

    pub(super) fn children_need_placement(&self, idx: SlotIdx) -> bool {
        if !self.is_occupied(idx) {
            return false;
        }
        let slot = idx.slot();
        self.slot_flags[slot].contains(LayoutSlotFlags::CHILD_PLACEMENT_PENDING)
            || self.rounded_epochs[slot] == (self.rounded_epoch | DESCENDANT_ROUNDED)
    }

    pub(super) fn set_child_placement_pending(&mut self, idx: SlotIdx, pending: bool) {
        if self.is_occupied(idx) {
            self.slot_flags[idx.slot()].set(LayoutSlotFlags::CHILD_PLACEMENT_PENDING, pending);
        }
    }

    pub(super) fn can_probe_text(&self, nodes: &NodeArena, idx: SlotIdx) -> bool {
        if !self.is_occupied(idx) {
            return false;
        }
        let Some(bq) = self.queries.get(&idx) else {
            return false;
        };
        self.root_dirty.is_none()
            && self.caches.get(&idx).is_some_and(|cache| !cache.is_empty())
            && nodes.topo[idx.slot()].flow_child_count == 0
            && bq.latest_layout.is_some()
            && bq.queries.complete
    }

    pub(super) fn text_outputs_match(
        &self,
        nodes: &NodeArena,
        idx: SlotIdx,
        mut measure: impl FnMut(
            LayoutInput,
            Option<usize>,
            &Style,
            bool,
            &[InlineBoxKey],
        ) -> LayoutOutput,
    ) -> bool {
        if !self.is_occupied(idx) {
            return false;
        }
        let needs_baseline = self.slot_flags[idx.slot()].contains(LayoutSlotFlags::NEEDS_BASELINE);
        let Some(bq) = self.queries.get(&idx) else {
            return false;
        };
        let style = &nodes.styles[idx.slot()];
        let measure_idx = nodes.topo[idx.slot()]
            .is_measured()
            .then_some(idx.index() as usize);
        bq.queries.iter().all(|(input, previous)| {
            if input.run_mode == RunMode::ComputeSize
                && input.known_dimensions.width.is_some()
                && input.known_dimensions.height.is_some()
            {
                return true;
            }
            let mut current = measure(*input, measure_idx, style, needs_baseline, &[]);
            if input.run_mode == RunMode::PerformLayout
                && current.scrollable_overflow_rect.is_reversed()
                    == previous.scrollable_overflow_rect.is_reversed()
                && overflow_inside_box(&current)
                && overflow_inside_box(previous)
            {
                // Taffy always contributes the child's border box to its parent's
                // scrollable overflow. Text changes inside it preserve that
                // contribution. Size, baselines and other outputs still compare.
                current.scrollable_overflow_rect = previous.scrollable_overflow_rect;
            }
            same_output(*input, &current, previous)
        })
    }

    pub(super) fn relayout(
        &mut self,
        nodes: &NodeArena,
        force_root: bool,
        mut measure: impl FnMut(
            LayoutInput,
            Option<usize>,
            &Style,
            bool,
            &[InlineBoxKey],
        ) -> LayoutOutput,
    ) -> (Option<RootLayoutTrigger>, Vec<NodeId>) {
        let mut candidates: Vec<_> = self.pending.drain().collect();
        candidates.sort_unstable_by_key(|&idx| std::cmp::Reverse(self.depth(nodes, idx)));
        let mut local = Vec::new();
        for idx in candidates {
            if force_root || self.root_dirty.is_some() || !self.can_relayout(nodes, idx) {
                self.clear_ancestors(nodes, idx, idx, "boundary_ineligible");
                continue;
            }
            let Some(layout_input) = self.queries.get(&idx).and_then(|bq| bq.latest_layout) else {
                self.clear_ancestors(nodes, idx, idx, "boundary_ineligible");
                continue;
            };
            let previous = self
                .queries
                .get_mut(&idx)
                .map(|bq| std::mem::take(&mut bq.queries))
                .unwrap_or_default();
            let style = &nodes.styles[idx.slot()];
            let clips_overflow = style.overflow.x.is_scroll_container()
                || style.overflow.y.is_scroll_container()
                || style.contain.contains_scrollable_overflow();
            let expected_key = Self::normalize_cache_key(nodes, idx, layout_input, false);
            let needs_baseline = self.ancestor_baseline(nodes, idx);
            let mut view = View::new(nodes, self, &mut measure, needs_baseline, None);
            let same = previous.iter().all(|(input, output)| {
                *input == expected_key
                    || same_output(
                        *input,
                        &view.compute_child_layout(idx.to_taffy(), *input),
                        output,
                    )
            }) && previous.iter().any(|(input, output)| {
                *input == expected_key
                    && same_boundary_output(
                        &view.compute_child_layout(idx.to_taffy(), layout_input),
                        output,
                        clips_overflow,
                    )
            });
            if same {
                let parent = view.arena.rounding_parent(&nodes.topo, idx);
                view.rounding = Some((idx, parent));
                round_layout(&mut view, ROUND_PARENT);
                local.push(nodes.id_of(idx));
            } else if nodes.topo[idx.slot()]
                .flags()
                .contains(TopoFlags::INDEPENDENT_ROOT)
            {
                self.clear_ancestors(nodes, idx, idx, "boundary_output_changed");
            } else if let Some(parent) = self.layout_parent(&nodes.topo, idx) {
                // The boundary cache now contains fresh probes. The root pass
                // can reuse them if the parent asks the same questions.
                self.clear_ancestors(nodes, parent, idx, "boundary_output_changed");
            } else {
                self.note_root(nodes, idx, "boundary_output_changed");
            }
        }
        let root = self
            .root_dirty
            .take()
            .or(force_root.then_some(RootLayoutTrigger {
                node: None,
                cause: "initial",
            }));
        (root, local)
    }

    fn rounding_parent(&self, topo: &[TopoSlot], idx: SlotIdx) -> Point<f32> {
        let mut ancestors = [Point::ZERO; 32];
        let mut len = 0;
        let mut overflow = Vec::new();
        let mut current = idx;
        while let Some(parent) = self
            .containing
            .get(&current)
            .copied()
            .or_else(|| topo[current.slot()].parent)
        {
            let point = if self.is_occupied(parent) {
                self.unrounded[parent.slot()].location
            } else {
                Point::ZERO
            };
            if let Some(slot) = ancestors.get_mut(len) {
                *slot = point;
                len += 1;
            } else {
                overflow.push(point);
            }
            current = parent;
        }
        overflow
            .into_iter()
            .rev()
            .chain(ancestors[..len].iter().rev().copied())
            .fold(Point::ZERO, |origin, point| Point {
                x: origin.x + point.x,
                y: origin.y + point.y,
            })
    }

    pub(super) fn compute_layout_with_measure(
        &mut self,
        nodes: &NodeArena,
        idx: SlotIdx,
        available: Size<AvailableSpace>,
        mut measure: impl FnMut(
            LayoutInput,
            Option<usize>,
            &Style,
            bool,
            &[InlineBoxKey],
        ) -> LayoutOutput,
    ) {
        let needs_baseline = self.ancestor_baseline(nodes, idx);
        let mut view = View::new(nodes, self, &mut measure, needs_baseline, Some(idx));
        let taffy_id = idx.to_taffy();
        compute_root_layout(&mut view, taffy_id, available);
        round_layout(&mut view, taffy_id);
    }

    pub(super) fn begin_panel(
        &mut self,
        nodes: &mut NodeArena,
        idx: SlotIdx,
        definite: Size<Option<f32>>,
        available: Size<AvailableSpace>,
    ) -> Option<(Rc<Style>, bool, bool)> {
        if definite == Size::NONE {
            return None;
        }
        let calc = |_: CalcHandle, _: f32| 0.0;
        let parent_width = available.into_options().width;
        let original = Rc::clone(&nodes.styles[idx.slot()]);
        let old_flags = nodes.topo[idx.slot()].flags();
        let orig_w = old_flags.contains(TopoFlags::READS_PARENT_W);
        let orig_h = old_flags.contains(TopoFlags::READS_PARENT_H);
        let style = Rc::make_mut(&mut nodes.styles[idx.slot()]);
        let (extra_w, extra_h) = if style.box_sizing == BoxSizing::ContentBox {
            let padding = style.padding.resolve_or_zero(parent_width, calc);
            let border = style.border.resolve_or_zero(parent_width, calc);
            (
                padding.left + padding.right + border.left + border.right,
                padding.top + padding.bottom + border.top + border.bottom,
            )
        } else {
            (0.0, 0.0)
        };
        if let Some(width) = definite.width {
            style.size.width = Dimension::length((width - extra_w).max(0.0));
        }
        if let Some(height) = definite.height {
            style.size.height = Dimension::length((height - extra_h).max(0.0));
        }
        let rp = reads_parent(style);
        nodes.topo[idx.slot()].set_flag(TopoFlags::READS_PARENT_W, rp.width);
        nodes.topo[idx.slot()].set_flag(TopoFlags::READS_PARENT_H, rp.height);
        if self.is_occupied(idx) {
            self.clear_cache(idx);
        }
        Some((original, orig_w, orig_h))
    }

    pub(super) fn end_panel(
        &mut self,
        nodes: &mut NodeArena,
        idx: SlotIdx,
        saved: Option<(Rc<Style>, bool, bool)>,
    ) {
        if let Some((style, orig_w, orig_h)) = saved {
            nodes.styles[idx.slot()] = style;
            nodes.topo[idx.slot()].set_flag(TopoFlags::READS_PARENT_W, orig_w);
            nodes.topo[idx.slot()].set_flag(TopoFlags::READS_PARENT_H, orig_h);
            if self.is_occupied(idx) {
                self.clear_cache(idx);
            }
        }
        self.forget_parent_input(idx);
    }

    fn normalize_cache_key(
        nodes: &NodeArena,
        idx: SlotIdx,
        mut input: LayoutInput,
        in_block: bool,
    ) -> LayoutInput {
        let topo = &nodes.topo[idx.slot()];
        if !in_block && topo.parent.is_some() {
            let flags = topo.flags();
            if !flags.contains(TopoFlags::READS_PARENT_W) {
                input.parent_size.width = None;
            }
            if !flags.contains(TopoFlags::READS_PARENT_H) {
                input.parent_size.height = None;
            }
            if topo.is_measured() && topo.flow_child_count == 0 {
                input.available_space.height = AvailableSpace::MaxContent;
            }
        }
        input
    }

    pub(super) fn take_cache_counts(&mut self) -> (u32, u32) {
        (self.cache_hits.take(), self.cache_misses.take())
    }

    pub(super) fn forget_parent_input(&mut self, idx: SlotIdx) {
        self.queries.remove(&idx);
    }
}

pub(super) fn reads_parent(style: &Style) -> Size<bool> {
    let percent = CompactLength::uses_percentage;
    Size {
        width: percent(style.size.width.into_raw())
            || percent(style.min_size.width.into_raw())
            || percent(style.max_size.width.into_raw())
            || percent(style.inset.left.into_raw())
            || percent(style.inset.right.into_raw())
            || percent(style.flex_basis.into_raw())
            || [
                style.padding.left,
                style.padding.right,
                style.padding.top,
                style.padding.bottom,
                style.border.left,
                style.border.right,
                style.border.top,
                style.border.bottom,
            ]
            .into_iter()
            .any(|value| percent(value.into_raw()))
            || [
                style.margin.left,
                style.margin.right,
                style.margin.top,
                style.margin.bottom,
            ]
            .into_iter()
            .any(|value| percent(value.into_raw())),
        // Flex basis is measured on the owning flex container's main axis.
        height: percent(style.size.height.into_raw())
            || percent(style.min_size.height.into_raw())
            || percent(style.max_size.height.into_raw())
            || percent(style.inset.top.into_raw())
            || percent(style.inset.bottom.into_raw())
            || percent(style.flex_basis.into_raw()),
    }
}

fn overflow_inside_box(output: &LayoutOutput) -> bool {
    let rect = output.scrollable_overflow_rect.rect();
    rect.left >= 0.0
        && rect.top >= 0.0
        && rect.right <= output.size.width
        && rect.bottom <= output.size.height
}

fn same_output(input: LayoutInput, current: &LayoutOutput, previous: &LayoutOutput) -> bool {
    if input.run_mode == RunMode::ComputeSize {
        // Taffy's size cache and measure_child_size retain only this field.
        current.size == previous.size
    } else {
        current == previous
    }
}

fn same_boundary_output(
    current: &LayoutOutput,
    previous: &LayoutOutput,
    clips_overflow: bool,
) -> bool {
    if !clips_overflow {
        return current == previous;
    }
    current.size == previous.size
        && current.baselines == previous.baselines
        && current.top_margin == previous.top_margin
        && current.bottom_margin == previous.bottom_margin
        && current.margins_can_collapse_through == previous.margins_can_collapse_through
        && current.oof_candidates == previous.oof_candidates
        && current.oof_positioning_area == previous.oof_positioning_area
}

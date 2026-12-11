//! Storage and dispatch for Taffy's layout algorithms.

use crate::text::InlineBoxKey;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use rustc_hash::FxHashSet;

use taffy::prelude::*;
use taffy::style::{AlignContentKeyword, BoxSizing, Contain, Direction, Overflow};
use taffy::{
    AxisStaticEdge, AxisStaticPosition, Baselines, BlockContext, Cache, CacheTree, CalcHandle,
    DetailedGridInfo, DetailedLayoutInfo, Layout, LayoutBlockContainer, LayoutContainingBlock,
    LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree,
    MaybeResolve, OofCandidate, OofCandidates, OofPositioningArea, Point, RequestedAxis,
    ResolveOrZero, RoundTree, RunMode, ScrollableOverflow, SizingMode, TaffyError,
    TraversePartialTree, TraverseTree, compute_block_layout, compute_flexbox_layout,
    compute_grid_layout, compute_hidden_layout, compute_oof_layout, compute_root_layout,
    round_layout,
};

use super::layout::RootLayoutTrigger;

#[cfg(test)]
mod tests;
mod view;

use view::View;

type Result<T> = std::result::Result<T, TaffyError>;
type Query = (LayoutInput, LayoutOutput);

/// Maximum number of columns accepted by the Masonry layout solver.
pub const MAX_MASONRY_COLUMNS: u32 = 64;

const QUERY_LIMIT: usize = 8;
const ROUND_PARENT: NodeId = NodeId::new(u64::MAX);
// Even rounding epochs mark a box change. The low bit marks a descendant change.
const DESCENDANT_ROUNDED: u64 = 1;

#[derive(Default)]
struct Queries {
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LayoutSpec {
    Masonry {
        columns: u32,
        column_gap: f32,
        row_gap: f32,
    },
}

struct LayoutNode {
    style: Rc<Style>,
    reads_parent: Size<bool>,
    owner: Option<super::NodeId>,
    measure: bool,
    needs_baseline: bool,
    baseline: Option<f32>,
    parent: Option<NodeId>,
    containing: Option<NodeId>,
    inline: Option<Box<InlineChildren>>,
    inline_owner: Option<NodeId>,
    rounded_epoch: u64,
    child_placement_pending: bool,
    children: Vec<NodeId>,
    hoisted: Vec<NodeId>,
    details: Option<DetailedLayoutInfo>,
    layout_spec: Option<LayoutSpec>,
    cache: Cache,
    unrounded: Layout,
    rounded: Layout,
    latest_layout: Option<LayoutInput>,
    independent_root: bool,
    last_available: Option<Size<AvailableSpace>>,
    queries: Queries,
}

impl LayoutNode {
    fn measure_index(&self) -> Option<usize> {
        self.owner
            .filter(|_| self.measure)
            .map(|id| id.index as usize)
    }
}

#[derive(Default)]
struct InlineChildren {
    anchors: Arc<[(NodeId, InlineBoxKey)]>,
    measured: Arc<[InlineBoxKey]>,
}

#[derive(Default)]
pub(super) struct LayoutStore {
    nodes: Vec<Option<LayoutNode>>,
    free: Vec<NodeId>,
    hoisted_count: u32,
    had_inline: bool,
    // Count in reverse depth order during replay so a boundary sees the
    // results of any changed boundaries inside it.
    pending: FxHashSet<NodeId>,
    dirty_roots: FxHashSet<NodeId>,
    root_dirty: Option<RootLayoutTrigger>,
    rounded_epoch: u64,
    cache_hits: Cell<u32>,
    cache_misses: Cell<u32>,
    #[cfg(test)]
    force_full_flex: bool,
    #[cfg(test)]
    linear_flex_root: bool,
    #[cfg(test)]
    linear_flex_layouts: usize,
}

impl LayoutStore {
    fn get(&self, id: NodeId) -> Result<&LayoutNode> {
        self.nodes
            .get(usize::from(id))
            .and_then(Option::as_ref)
            .ok_or(TaffyError::InvalidInputNode(id))
    }

    fn get_mut(&mut self, id: NodeId) -> Result<&mut LayoutNode> {
        self.nodes
            .get_mut(usize::from(id))
            .and_then(Option::as_mut)
            .ok_or(TaffyError::InvalidInputNode(id))
    }

    #[inline]
    #[allow(
        clippy::expect_used,
        reason = "Taffy only traverses IDs in the live child and hoisted lists"
    )]
    fn at(&self, id: NodeId) -> &LayoutNode {
        self.nodes[usize::from(id)]
            .as_ref()
            .expect("live layout node")
    }

    #[inline]
    #[allow(
        clippy::expect_used,
        reason = "Taffy only mutates IDs in the live storage graph"
    )]
    fn at_mut(&mut self, id: NodeId) -> &mut LayoutNode {
        self.nodes[usize::from(id)]
            .as_mut()
            .expect("live layout node")
    }

    pub(super) fn new_node(
        &mut self,
        style: Rc<Style>,
        owner: super::NodeId,
        measure: bool,
    ) -> NodeId {
        let node = LayoutNode {
            reads_parent: reads_parent(&style),
            style,
            owner: Some(owner),
            measure,
            needs_baseline: false,
            baseline: None,
            parent: None,
            containing: None,
            inline: None,
            inline_owner: None,
            rounded_epoch: 0,
            child_placement_pending: false,
            children: Vec::new(),
            hoisted: Vec::new(),
            details: None,
            layout_spec: None,
            cache: Cache::new(),
            unrounded: Layout::with_order(0),
            rounded: Layout::with_order(0),
            latest_layout: None,
            independent_root: false,
            last_available: None,
            queries: Queries::default(),
        };
        if let Some(id) = self.free.pop() {
            self.nodes[usize::from(id)] = Some(node);
            id
        } else {
            let id = NodeId::from(self.nodes.len());
            self.nodes.push(Some(node));
            id
        }
    }

    pub(super) fn layout(&self, id: NodeId) -> Result<&Layout> {
        Ok(&self.get(id)?.rounded)
    }

    #[cfg(all(test, feature = "js"))]
    pub(super) fn test_owner(&self, id: NodeId) -> Option<super::NodeId> {
        self.get(id).ok()?.owner
    }

    pub(super) fn hoisted_owner(&self, id: NodeId) -> Option<super::NodeId> {
        let node = self.get(id).ok()?;
        let containing = node.containing?;
        if node.parent == Some(containing) {
            return None;
        }
        self.get(containing).ok()?.owner
    }

    pub(super) fn set_layout_spec(&mut self, id: NodeId, spec: Option<LayoutSpec>) -> Result<()> {
        let current = &mut self.get_mut(id)?.layout_spec;
        if *current == spec {
            return Ok(());
        }
        *current = spec;
        self.invalidate(id, id, "layout_spec");
        Ok(())
    }

    pub(super) fn set_inline(&mut self, paragraph: NodeId, anchors: Vec<(NodeId, InlineBoxKey)>) {
        if let Some(old) = self.at_mut(paragraph).inline.take() {
            for &(child, _) in old.anchors.iter() {
                self.at_mut(child).inline_owner = None;
            }
        }
        if !anchors.is_empty() {
            for &(child, _) in &anchors {
                self.at_mut(child).inline_owner = Some(paragraph);
            }
            self.had_inline = true;
            self.at_mut(paragraph).inline = Some(Box::new(InlineChildren {
                anchors: anchors.into(),
                ..InlineChildren::default()
            }));
        }
        self.invalidate(paragraph, paragraph, "inline_objects");
    }

    pub(super) fn inline_metrics(&self, paragraph: NodeId) -> Arc<[InlineBoxKey]> {
        self.get(paragraph)
            .ok()
            .and_then(|node| node.inline.as_deref())
            .map_or_else(|| Arc::from([]), |inline| Arc::clone(&inline.measured))
    }

    fn layout_parent(&self, id: NodeId) -> Option<NodeId> {
        let node = self.at(id);
        node.parent.or(node.inline_owner)
    }

    fn mark_rounded_change(&mut self, id: NodeId) {
        if self.rounded_epoch == 0 {
            self.begin_layout();
        }
        let epoch = self.rounded_epoch;
        let node = self.at_mut(id);
        node.rounded_epoch = node.rounded_epoch.max(epoch);
        let descendant = epoch | DESCENDANT_ROUNDED;
        let mut parent = self.layout_parent(id);
        while let Some(id) = parent {
            let node = self.at_mut(id);
            if node.rounded_epoch == descendant {
                break;
            }
            node.rounded_epoch = descendant;
            parent = node.parent.or(node.inline_owner);
        }
    }

    pub(super) fn insert_child_at_index(
        &mut self,
        parent: NodeId,
        index: usize,
        child: NodeId,
    ) -> Result<()> {
        let node = self.get_mut(child)?;
        node.parent = Some(parent);
        node.latest_layout = None;
        node.queries = Queries::default();
        self.get_mut(parent)?.children.insert(index, child);
        self.invalidate(parent, parent, "structure");
        Ok(())
    }

    pub(super) fn set_children(&mut self, parent: NodeId, children: &[NodeId]) -> Result<()> {
        for (index, child) in children.iter().enumerate() {
            self.insert_child_at_index(parent, index, *child)?;
        }
        Ok(())
    }

    fn detach_from_containing(&mut self, child: NodeId) -> Option<NodeId> {
        let containing = self.get_mut(child).ok()?.containing.take()?;
        self.hoisted_count -= 1;
        if let Ok(owner) = self.get_mut(containing) {
            owner.hoisted.retain(|&id| id != child);
            Some(containing)
        } else {
            None
        }
    }

    fn detach_subtree_from_ancestors(&mut self, root: NodeId, origin: NodeId) {
        if self.hoisted_count == 0 {
            return;
        }
        let mut subtree = FxHashSet::default();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if !subtree.insert(id) {
                continue;
            }
            if let Ok(node) = self.get(id) {
                stack.extend_from_slice(&node.children);
            }
        }
        let mut to_invalidate = FxHashSet::default();
        for &id in &subtree {
            let Some(containing) = self.get(id).ok().and_then(|node| node.containing) else {
                continue;
            };
            if subtree.contains(&containing) {
                continue;
            }
            if let Some(owner) = self.detach_from_containing(id)
                && owner != origin
            {
                to_invalidate.insert(owner);
            }
        }
        for owner in to_invalidate {
            if self.get(owner).is_ok() {
                self.invalidate(owner, origin, "structure");
            }
        }
    }

    #[cfg(feature = "js")]
    pub(super) fn reconcile_children(
        &mut self,
        parent: NodeId,
        children: Vec<NodeId>,
        removed: &[NodeId],
    ) -> Result<()> {
        for &child in &children {
            let node = self.get_mut(child)?;
            if node.parent != Some(parent) {
                node.parent = Some(parent);
                node.latest_layout = None;
                node.queries = Queries::default();
            }
        }
        for &child in removed {
            {
                let node = self.get_mut(child)?;
                node.parent = None;
                node.latest_layout = None;
            }
            self.pending.remove(&child);
            self.detach_subtree_from_ancestors(child, parent);
        }
        self.get_mut(parent)?.children = children;
        self.invalidate(parent, parent, "structure");
        Ok(())
    }

    pub(super) fn remove_child(&mut self, parent: NodeId, child: NodeId) -> Result<()> {
        self.get_mut(parent)?.children.retain(|&id| id != child);
        {
            let removed = self.get_mut(child)?;
            removed.parent = None;
            removed.latest_layout = None;
        }
        self.pending.remove(&child);
        self.detach_subtree_from_ancestors(child, parent);
        self.invalidate(parent, parent, "structure");
        Ok(())
    }

    pub(super) fn remove(&mut self, id: NodeId) -> Result<()> {
        if let Some(parent) = self.get(id)?.parent {
            self.remove_child(parent, id)?;
        }
        if let Some(owner) = self.at_mut(id).inline_owner.take() {
            if let Some(inline) = self.at_mut(owner).inline.as_deref_mut() {
                inline.anchors = inline
                    .anchors
                    .iter()
                    .copied()
                    .filter(|(child, _)| *child != id)
                    .collect();
            }
            self.invalidate(owner, owner, "inline_objects");
        }
        if let Some(inline) = self.at_mut(id).inline.take() {
            for &(child, _) in inline.anchors.iter() {
                self.at_mut(child).inline_owner = None;
            }
        }
        self.detach_from_containing(id);
        let (children, hoisted) = {
            let node = self.get_mut(id)?;
            (
                std::mem::take(&mut node.children),
                std::mem::take(&mut node.hoisted),
            )
        };
        for child in children {
            if let Ok(node) = self.get_mut(child)
                && node.parent == Some(id)
            {
                node.parent = None;
            }
        }
        for hoisted_child in hoisted {
            if let Ok(node) = self.get_mut(hoisted_child)
                && node.containing == Some(id)
            {
                node.containing = None;
                self.hoisted_count -= 1;
            }
        }
        self.pending.remove(&id);
        self.dirty_roots.remove(&id);
        self.nodes[usize::from(id)] = None;
        self.free.push(id);
        Ok(())
    }

    pub(super) fn set_style(&mut self, id: NodeId, style: Rc<Style>) -> Result<()> {
        let node = self.get_mut(id)?;
        if Rc::ptr_eq(&node.style, &style) || node.style == style {
            node.style = style;
            return Ok(());
        }
        let old_containing = node.containing;
        let detach = old_containing.is_some()
            && (!matches!(style.position, Position::Absolute | Position::Fixed)
                || style.display == Display::None);
        node.reads_parent = reads_parent(&style);
        node.style = style;
        node.cache.clear();
        node.latest_layout = None;
        node.queries = Queries::default();
        if detach {
            self.detach_from_containing(id);
        }
        self.pending.remove(&id);
        // Position, flex inputs, and inline dimensions are read by the owner.
        let parent = self.layout_parent(id);
        if self.at(id).independent_root {
            self.dirty_roots.insert(id);
        }
        if let Some(parent) = parent {
            self.invalidate(parent, id, "style");
        }
        if let Some(containing) = old_containing.filter(|&containing| Some(containing) != parent) {
            self.invalidate(containing, id, "style");
        }
        Ok(())
    }

    pub(super) fn mark_dirty(&mut self, id: NodeId) -> Result<()> {
        self.get(id)?;
        self.invalidate(id, id, "text");
        Ok(())
    }

    fn note_root(&mut self, id: NodeId, cause: &'static str) {
        if self.root_dirty.is_none() {
            self.root_dirty = Some(RootLayoutTrigger {
                node: self.at(id).owner,
                cause,
            });
        }
    }

    fn clear_to_root(&mut self, id: NodeId, cause: &'static str) {
        self.clear_ancestors(id, id, cause);
    }

    fn clear_ancestors(&mut self, mut id: NodeId, origin: NodeId, cause: &'static str) {
        loop {
            self.at_mut(id).cache.clear();
            if self.at(id).independent_root {
                self.dirty_roots.insert(id);
                return;
            }
            if let Some(parent) = self.layout_parent(id) {
                id = parent;
            } else {
                self.note_root(origin, cause);
                return;
            }
        }
    }

    fn invalidate(&mut self, mut id: NodeId, origin: NodeId, cause: &'static str) {
        loop {
            self.at_mut(id).cache.clear();
            if self.at(id).independent_root {
                self.dirty_roots.insert(id);
                return;
            }
            if self.can_relayout(id) && !self.in_inline_subtree(id) && !self.in_independent_root(id)
            {
                self.pending.insert(id);
                return;
            }
            self.at_mut(id).queries = Queries::default();
            if let Some(parent) = self.layout_parent(id) {
                id = parent;
            } else {
                self.note_root(origin, cause);
                return;
            }
        }
    }

    pub(super) fn flow_child_count(&self, id: NodeId) -> usize {
        self.at(id).children.len()
    }

    fn in_independent_root(&self, mut id: NodeId) -> bool {
        while let Some(parent) = self.layout_parent(id) {
            if self.at(parent).independent_root {
                return true;
            }
            id = parent;
        }
        false
    }

    pub(super) fn set_independent_root(&mut self, id: NodeId) {
        self.at_mut(id).independent_root = true;
        self.dirty_roots.insert(id);
    }

    pub(super) fn has_dirty_roots(&self) -> bool {
        !self.dirty_roots.is_empty()
    }

    pub(super) fn is_cell_dirty(&self, id: NodeId) -> bool {
        self.dirty_roots.contains(&id)
    }

    fn take_dirty_cell(&mut self, id: NodeId) -> bool {
        self.dirty_roots.remove(&id)
    }

    #[cfg(test)]
    fn take_dirty_roots(&mut self) -> FxHashSet<NodeId> {
        std::mem::take(&mut self.dirty_roots)
    }

    pub(super) fn compute_cell_layout(
        &mut self,
        id: NodeId,
        available: Size<AvailableSpace>,
        measure: impl FnMut(LayoutInput, Option<usize>, &Style, bool, &[InlineBoxKey]) -> LayoutOutput,
    ) -> bool {
        if !self.take_dirty_cell(id) && self.at(id).last_available == Some(available) {
            return false;
        }
        self.begin_layout();
        self.at_mut(id).last_available = Some(available);
        self.compute_layout_with_measure(id, available, measure);
        true
    }

    fn in_inline_subtree(&self, mut id: NodeId) -> bool {
        if !self.had_inline {
            return false;
        }
        loop {
            if self.at(id).inline_owner.is_some() {
                return true;
            }
            let Some(parent) = self.at(id).parent else {
                return false;
            };
            id = parent;
        }
    }

    fn eligible(&self, id: NodeId) -> bool {
        let node = self.at(id);
        let Some(parent) = node.parent else {
            return false;
        };
        let style = &node.style;
        let parent_style = &self.at(parent).style;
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
            && !node.children.is_empty();
        let baseline = |align: AlignItems| align.keyword() == AlignItemsKeyword::Baseline;
        (specified_size || flex_size || clipped || fixed_main)
            && !baseline(parent_style.align_items)
            && !style.align_self.is_some_and(baseline)
    }

    fn can_relayout(&self, id: NodeId) -> bool {
        let node = self.at(id);
        let points = |dimension: Dimension| dimension.into_raw().tag() == CompactLength::LENGTH_TAG;
        self.eligible(id)
            && node.latest_layout.is_some_and(|input| {
                (points(node.style.size.width) && points(node.style.size.height))
                    || (input.known_dimensions.width.is_some()
                        && input.known_dimensions.height.is_some())
            })
            && node.queries.complete
            && (!matches!(node.style.position, Position::Absolute | Position::Fixed)
                || (node.containing.is_some() && node.containing == node.parent))
            && node
                .queries
                .iter()
                .all(|(_, output)| output.oof_candidates.is_empty())
    }

    fn wants_baseline(&self, id: NodeId) -> bool {
        let node = self.at(id);
        let Some(parent) = node.parent else {
            return false;
        };
        let style = &self.at(parent).style;
        (style.display == Display::Grid
            || (style.display == Display::Flex
                && matches!(
                    style.flex_direction,
                    FlexDirection::Row | FlexDirection::RowReverse
                )))
            && node.style.align_self.unwrap_or(style.align_items).keyword()
                == AlignItemsKeyword::Baseline
    }

    fn ancestor_baseline(&self, id: NodeId) -> bool {
        let mut current = self.at(id).parent;
        while let Some(ancestor) = current {
            if self.wants_baseline(ancestor) {
                return true;
            }
            current = self.at(ancestor).parent;
        }
        false
    }

    fn depth(&self, mut id: NodeId) -> usize {
        let mut depth = 0;
        while let Some(parent) = self.at(id).parent {
            id = parent;
            depth += 1;
        }
        depth
    }

    pub(super) fn begin_layout(&mut self) {
        self.rounded_epoch = self.rounded_epoch.wrapping_add(2);
        if self.rounded_epoch == 0 {
            for node in self.nodes.iter_mut().flatten() {
                node.rounded_epoch = 0;
            }
            self.rounded_epoch = 2;
        }
    }

    pub(super) fn subtree_changed(&self, id: NodeId) -> bool {
        self.rounded_epoch != 0
            && self
                .get(id)
                .is_ok_and(|node| node.rounded_epoch >= self.rounded_epoch)
    }

    pub(super) fn children_need_placement(&self, id: NodeId) -> bool {
        let node = self.at(id);
        node.child_placement_pending
            || node.rounded_epoch == (self.rounded_epoch | DESCENDANT_ROUNDED)
    }

    pub(super) fn set_child_placement_pending(&mut self, id: NodeId, pending: bool) {
        self.at_mut(id).child_placement_pending = pending;
    }

    pub(super) fn can_probe_text(&self, id: NodeId) -> bool {
        let node = self.at(id);
        self.root_dirty.is_none()
            && !node.cache.is_empty()
            && node.children.is_empty()
            && node.latest_layout.is_some()
            && node.queries.complete
    }

    pub(super) fn text_outputs_match(
        &self,
        id: NodeId,
        mut measure: impl FnMut(
            LayoutInput,
            Option<usize>,
            &Style,
            bool,
            &[InlineBoxKey],
        ) -> LayoutOutput,
    ) -> bool {
        let node = self.at(id);
        node.queries.iter().all(|(input, previous)| {
            if input.run_mode == RunMode::ComputeSize
                && input.known_dimensions.width.is_some()
                && input.known_dimensions.height.is_some()
            {
                return true;
            }
            let mut current = measure(
                *input,
                node.measure_index(),
                &node.style,
                node.needs_baseline,
                &[],
            );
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
        force_root: bool,
        mut measure: impl FnMut(
            LayoutInput,
            Option<usize>,
            &Style,
            bool,
            &[InlineBoxKey],
        ) -> LayoutOutput,
    ) -> (Option<RootLayoutTrigger>, Vec<super::NodeId>) {
        let mut candidates: Vec<_> = self.pending.drain().collect();
        candidates.sort_unstable_by_key(|&id| std::cmp::Reverse(self.depth(id)));
        let mut local = Vec::new();
        for id in candidates {
            if force_root || self.root_dirty.is_some() || !self.can_relayout(id) {
                self.clear_to_root(id, "boundary_ineligible");
                continue;
            }
            let node = self.at_mut(id);
            let Some(layout_input) = node.latest_layout else {
                self.clear_to_root(id, "boundary_ineligible");
                continue;
            };
            let previous = std::mem::take(&mut node.queries);
            let clips_overflow = {
                let style = &self.at(id).style;
                style.overflow.x.is_scroll_container()
                    || style.overflow.y.is_scroll_container()
                    || style.contain.contains_scrollable_overflow()
            };
            let expected_key = self.normalize_cache_key(id, layout_input, false);
            let needs_baseline = self.ancestor_baseline(id);
            let mut view = View {
                store: self,
                measure: &mut measure,
                needs_baseline,
                rounding: None,
                in_block: false,
                root: None,
            };
            let same = previous.iter().all(|(input, output)| {
                *input == expected_key
                    || same_output(*input, &view.compute_child_layout(id, *input), output)
            }) && previous.iter().any(|(input, output)| {
                *input == expected_key
                    && same_boundary_output(
                        &view.compute_child_layout(id, layout_input),
                        output,
                        clips_overflow,
                    )
            });
            if same {
                let parent = view.store.rounding_parent(id);
                view.rounding = Some((id, parent));
                round_layout(&mut view, ROUND_PARENT);
                local.extend(view.store.at(id).owner);
            } else if self.at(id).independent_root {
                self.clear_to_root(id, "boundary_output_changed");
            } else if let Some(parent) = self.layout_parent(id) {
                // The boundary cache now contains fresh probes. The root pass
                // can reuse them if the parent asks the same questions.
                self.clear_ancestors(parent, id, "boundary_output_changed");
            } else {
                self.note_root(id, "boundary_output_changed");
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

    fn rounding_parent(&self, id: NodeId) -> Point<f32> {
        let mut ancestors = [Point::ZERO; 32];
        let mut len = 0;
        let mut overflow = Vec::new();
        let mut current = id;
        while let Some(parent) = self.at(current).containing.or(self.at(current).parent) {
            let point = self.at(parent).unrounded.location;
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
        id: NodeId,
        available: Size<AvailableSpace>,
        mut measure: impl FnMut(
            LayoutInput,
            Option<usize>,
            &Style,
            bool,
            &[InlineBoxKey],
        ) -> LayoutOutput,
    ) {
        let needs_baseline = self.ancestor_baseline(id);
        let mut view = View {
            store: self,
            measure: &mut measure,
            needs_baseline,
            rounding: None,
            in_block: false,
            root: Some(id),
        };
        compute_root_layout(&mut view, id, available);
        round_layout(&mut view, id);
    }

    pub(super) fn compute_panel_layout_with_measure(
        &mut self,
        id: NodeId,
        definite: Size<Option<f32>>,
        available: Size<AvailableSpace>,
        measure: impl FnMut(LayoutInput, Option<usize>, &Style, bool, &[InlineBoxKey]) -> LayoutOutput,
    ) {
        let original = if definite == Size::NONE {
            None
        } else {
            let calc = |_: CalcHandle, _: f32| 0.0;
            let parent_width = available.into_options().width;
            let node = self.at_mut(id);
            let original = Rc::clone(&node.style);
            let original_reads = node.reads_parent;
            let style = Rc::make_mut(&mut node.style);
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
            node.reads_parent = reads_parent(style);
            node.cache.clear();
            Some((original, original_reads))
        };
        self.compute_layout_with_measure(id, available, measure);
        if let Some((style, reads)) = original {
            let node = self.at_mut(id);
            node.style = style;
            node.reads_parent = reads;
            node.cache.clear();
        }
        self.forget_parent_input(id);
    }

    fn normalize_cache_key(
        &self,
        id: NodeId,
        mut input: LayoutInput,
        in_block: bool,
    ) -> LayoutInput {
        let node = self.at(id);
        if !in_block && node.parent.is_some() {
            if !node.reads_parent.width {
                input.parent_size.width = None;
            }
            if !node.reads_parent.height {
                input.parent_size.height = None;
            }
            if node.measure && node.children.is_empty() {
                input.available_space.height = AvailableSpace::MaxContent;
            }
        }
        input
    }

    pub(super) fn dirty_root(&mut self, id: NodeId, cause: &'static str) {
        self.clear_to_root(id, cause);
    }

    pub(super) fn take_cache_counts(&mut self) -> (u32, u32) {
        (self.cache_hits.take(), self.cache_misses.take())
    }

    pub(super) fn forget_parent_input(&mut self, id: NodeId) {
        self.at_mut(id).latest_layout = None;
        self.at_mut(id).queries = Queries::default();
    }
}

fn reads_parent(style: &Style) -> Size<bool> {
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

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

/// The single-line solver delegates wrapping, baseline alignment and min/max
/// redistribution to Taffy.
#[derive(Clone, Copy)]
struct LinearFlex {
    row: bool,
    outer: Size<Option<f32>>,
    inner: Size<Option<f32>>,
    available: Size<AvailableSpace>,
    definite_main: bool,
    definite_cross_space: bool,
    border: Rect<f32>,
    inset: Rect<f32>,
    align: AlignItems,
    justify: JustifyContent,
    gap: f32,
}

#[derive(Clone, Copy)]
struct LinearItem {
    basis: f32,
    main: f32,
    min_main: f32,
    preferred_main: Option<f32>,
    preferred_cross: Option<f32>,
    min_cross: Option<f32>,
    cross: f32,
    basis_definite: bool,
    automatic_min: bool,
    align: AlignItems,
    grow: f32,
    shrink: f32,
    padding: Rect<f32>,
    border: Rect<f32>,
    margin: Rect<f32>,
}

impl LinearItem {
    const EMPTY: Self = Self {
        basis: 0.0,
        main: 0.0,
        min_main: 0.0,
        preferred_main: None,
        preferred_cross: None,
        min_cross: None,
        cross: 0.0,
        basis_definite: false,
        automatic_min: false,
        align: AlignItems::START,
        grow: 0.0,
        shrink: 0.0,
        padding: Rect::ZERO,
        border: Rect::ZERO,
        margin: Rect::ZERO,
    };

    fn stretches(self) -> bool {
        self.preferred_cross.is_none()
            && (self.align == AlignItems::STRETCH
                || self.align.keyword() == AlignItemsKeyword::Normal)
    }
}

impl LinearFlex {
    fn prepare(style: &Style, input: LayoutInput) -> Option<Self> {
        if style.flex_wrap != FlexWrap::NoWrap
            || !matches!(
                style.flex_direction,
                FlexDirection::Row | FlexDirection::Column
            )
            || !linear_box(style)
            || !matches!(
                style.align_content.keyword(),
                AlignContentKeyword::Normal | AlignContentKeyword::Stretch
            )
        {
            return None;
        }
        let row = style.flex_direction == FlexDirection::Row;
        let border = linear_edges(style.border, input.parent_size.width)?;
        let padding = linear_edges(style.padding, input.parent_size.width)?;
        let inset = padding + border;
        let inset_size = inset.sum_axes();
        let padding_border = padding.sum_axes() + border.sum_axes();
        let adjustment = if style.box_sizing == BoxSizing::ContentBox {
            padding_border
        } else {
            Size::ZERO
        };
        let preferred = |known: Option<f32>, value, basis, additional, floor| {
            if known.is_some() || input.sizing_mode != SizingMode::InherentSize {
                return Some(known);
            }
            Some(linear_dimension(value, basis)?.map(|size| f32::max(size + additional, floor)))
        };
        let outer = Size {
            width: preferred(
                input.known_dimensions.width,
                style.size.width,
                input.parent_size.width,
                adjustment.width,
                padding_border.width,
            )?,
            height: preferred(
                input.known_dimensions.height,
                style.size.height,
                input.parent_size.height,
                adjustment.height,
                padding_border.height,
            )?,
        };
        let valid = |size: Option<f32>, inset| size.is_none_or(|v| v.is_finite() && v >= inset);
        if !valid(outer.width, inset_size.width)
            || !valid(outer.height, inset_size.height)
            || row && outer.width.is_none()
        {
            return None;
        }
        let min_fits = |authored: LengthPercentageAuto, size: Option<f32>, inset, additional| {
            authored.is_auto() || size.unwrap_or(inset) >= additional
        };
        if !min_fits(
            style.min_size.width,
            outer.width,
            inset_size.width,
            adjustment.width,
        ) || !min_fits(
            style.min_size.height,
            outer.height,
            inset_size.height,
            adjustment.height,
        ) {
            return None;
        }
        let inner = outer.zip_map(inset_size, |size, inset| size.map(|size| size - inset));
        let available = inner.zip_map(
            input.available_space.zip_map(inset_size, |space, inset| {
                space.map_definite_value(|size| (size - inset).max(0.0))
            }),
            |known, space| known.map_or(space, AvailableSpace::Definite),
        );
        let definite = input
            .known_dimensions_are_definite
            .zip_map(input.known_dimensions, |definite, known| {
                definite || known.is_none()
            });
        let (gap, basis, definite_main, definite_cross_space) = if row {
            (
                style.gap.width,
                inner.width,
                definite.width && outer.width.is_some(),
                definite.height && outer.height.is_some()
                    || matches!(input.available_space.height, AvailableSpace::Definite(_)),
            )
        } else {
            (
                style.gap.height,
                inner.height,
                definite.height && outer.height.is_some(),
                definite.width && outer.width.is_some()
                    || matches!(input.available_space.width, AvailableSpace::Definite(_)),
            )
        };
        // An intrinsic main size re-resolves percentage gaps after sizing.
        let gap = linear_length(gap.into_raw(), basis)?;
        Some(Self {
            row,
            outer,
            inner,
            available,
            definite_main,
            definite_cross_space,
            border,
            inset,
            align: style.align_items,
            justify: style.justify_content,
            gap,
        })
    }

    fn axes<T>(&self, size: Size<T>) -> (T, T) {
        if self.row {
            (size.width, size.height)
        } else {
            (size.height, size.width)
        }
    }

    fn size<T>(&self, main: T, cross: T) -> Size<T> {
        if self.row {
            Size {
                width: main,
                height: cross,
            }
        } else {
            Size {
                width: cross,
                height: main,
            }
        }
    }

    fn item(&self, style: &Style) -> Option<LinearItem> {
        if !linear_box(style)
            || style.display == Display::None
            || style.position.is_out_of_flow()
            || style.inset != Style::<String>::DEFAULT.inset
            || style.item_is_replaced
            || style.item_is_compressible_replaced
            || !style.flex_grow.is_finite()
            || style.flex_grow < 0.0
            || !style.flex_shrink.is_finite()
            || style.flex_shrink < 0.0
        {
            return None;
        }
        let align = style.align_self.unwrap_or(self.align);
        if !matches!(
            align.keyword(),
            AlignItemsKeyword::Normal
                | AlignItemsKeyword::Stretch
                | AlignItemsKeyword::Start
                | AlignItemsKeyword::FlexStart
                | AlignItemsKeyword::End
                | AlignItemsKeyword::FlexEnd
                | AlignItemsKeyword::Center
        ) {
            return None;
        }
        let width = self.inner.width;
        let padding = linear_edges(style.padding, width)?;
        let border = linear_edges(style.border, width)?;
        let margin = Rect {
            left: linear_length(style.margin.left.into_raw(), width)?,
            right: linear_length(style.margin.right.into_raw(), width)?,
            top: linear_length(style.margin.top.into_raw(), width)?,
            bottom: linear_length(style.margin.bottom.into_raw(), width)?,
        };
        let (inner_main, inner_cross) = self.axes(self.inner);
        let (main_style, cross_style) = self.axes(style.size);
        let main_basis = inner_main.filter(|_| self.definite_main);
        let main_size = linear_dimension(main_style, main_basis)?;
        let flex_basis = linear_dimension(style.flex_basis, main_basis)?;
        let (inset_main, inset_cross) = self.axes((padding + border).sum_axes());
        let (add_main, add_cross) = if style.box_sizing == BoxSizing::ContentBox {
            (inset_main, inset_cross)
        } else {
            (0.0, 0.0)
        };
        let (main_min, cross_min) = self.axes(style.min_size);
        let basis = flex_basis.or(main_size);
        Some(LinearItem {
            basis: basis.map_or(0.0, |size| size + add_main),
            preferred_main: main_size.map(|size| size + add_main),
            preferred_cross: linear_dimension(cross_style, inner_cross)?
                .map(|size| size + add_cross),
            min_main: if main_min.is_auto() { 0.0 } else { add_main },
            min_cross: (!cross_min.is_auto()).then_some(add_cross),
            basis_definite: basis.is_some(),
            automatic_min: main_min.is_auto(),
            align,
            grow: style.flex_grow,
            shrink: style.flex_shrink,
            padding,
            border,
            margin,
            ..LinearItem::EMPTY
        })
    }

    fn flex_lengths(&self, items: &mut [LinearItem], inner: f32, gaps: f32) -> Option<f32> {
        let used = |items: &[LinearItem]| {
            gaps + items
                .iter()
                .map(|item| item.main + self.axes(item.margin.sum_axes()).0)
                .sum::<f32>()
        };
        let free = inner - used(items);
        if !free.is_finite() {
            return None;
        }
        if free != 0.0 {
            let (grow, shrink, scaled) = items
                .iter()
                .filter(|item| item.grow != 0.0 || item.shrink != 0.0)
                .fold((0.0, 0.0, 0.0), |(grow, shrink, scaled), item| {
                    (
                        grow + item.grow,
                        shrink + item.shrink,
                        scaled + self.scaled_shrink(item),
                    )
                });
            let (space, sum) = if free > 0.0 {
                (
                    if grow < 1.0 {
                        (free * grow - gaps).min(free)
                    } else {
                        free
                    },
                    grow,
                )
            } else {
                (
                    if shrink < 1.0 {
                        (free * shrink - gaps).max(free)
                    } else {
                        free
                    },
                    scaled,
                )
            };
            if free > 0.0 && space < 0.0 {
                return None;
            }
            if sum > 0.0 && sum.is_finite() && space.is_normal() {
                for item in items.iter_mut() {
                    let factor = if free > 0.0 {
                        item.grow
                    } else {
                        self.scaled_shrink(item)
                    };
                    item.main = item.basis + space * (factor / sum);
                    let (inset_main, _) = self.axes((item.padding + item.border).sum_axes());
                    if item.main < inset_main.max(item.min_main) || !item.main.is_finite() {
                        return None;
                    }
                }
            } else if !sum.is_finite() {
                return None;
            }
        }
        Some(inner - used(items))
    }

    fn scaled_shrink(&self, item: &LinearItem) -> f32 {
        let (padding, _) = self.axes(item.padding.sum_axes());
        let (border, _) = self.axes(item.border.sum_axes());
        (item.basis - (padding + border)) * item.shrink
    }

    fn justify_offsets(&self, free: f32, count: usize) -> (f32, f32) {
        // Node IDs are u32. Round counts the same way as Taffy's alignment code.
        #[expect(
            clippy::cast_precision_loss,
            reason = "Taffy represents item counts in f32 for alignment"
        )]
        let count = count as f32;
        let keyword = self.justify.keyword();
        let positional = match keyword {
            AlignContentKeyword::End | AlignContentKeyword::FlexEnd => free,
            AlignContentKeyword::Center => free / 2.0,
            _ => 0.0,
        };
        if free <= 0.0 && self.justify.is_safe() {
            return (0.0, self.gap);
        }
        match keyword {
            AlignContentKeyword::SpaceAround | AlignContentKeyword::SpaceEvenly
                if count <= 1.0 || free <= 0.0 =>
            {
                (free.max(0.0) / 2.0, self.gap)
            }
            AlignContentKeyword::SpaceAround => {
                let space = free / count;
                (space / 2.0, self.gap + space)
            }
            AlignContentKeyword::SpaceEvenly => {
                let space = free / (count + 1.0);
                (space, self.gap + space)
            }
            AlignContentKeyword::SpaceBetween if count > 1.0 && free > 0.0 => {
                (0.0, self.gap + free / (count - 1.0))
            }
            _ => (positional, self.gap),
        }
    }
}

fn linear_box(style: &Style) -> bool {
    let zero_or_auto = |length: LengthPercentageAuto| {
        length.is_auto() || length == LengthPercentageAuto::length(0.0)
    };
    // Taffy 0.16.0 changes automatic minimum sizing and scrollable overflow
    // propagation/containment when either axis uses Hidden, Clip, or Scroll.
    style.direction == Direction::Ltr
        && style.contain == Contain::NONE
        && style.aspect_ratio.is_none()
        && style.overflow.x == Overflow::Visible
        && style.overflow.y == Overflow::Visible
        && zero_or_auto(style.min_size.width)
        && zero_or_auto(style.min_size.height)
        && style.max_size.width.is_auto()
        && style.max_size.height.is_auto()
}

fn linear_length(value: CompactLength, basis: Option<f32>) -> Option<f32> {
    let length = match value.tag() {
        CompactLength::LENGTH_TAG => value.value(),
        CompactLength::PERCENT_TAG => value.value() * basis?,
        _ => return None,
    };
    (length.is_finite() && length >= 0.0).then_some(length)
}

fn linear_edges(edges: Rect<LengthPercentage>, basis: Option<f32>) -> Option<Rect<f32>> {
    Some(Rect {
        left: linear_length(edges.left.into_raw(), basis)?,
        right: linear_length(edges.right.into_raw(), basis)?,
        top: linear_length(edges.top.into_raw(), basis)?,
        bottom: linear_length(edges.bottom.into_raw(), basis)?,
    })
}

fn linear_dimension(value: Dimension, basis: Option<f32>) -> Option<Option<f32>> {
    if value.is_auto() {
        return Some(None);
    }
    linear_length(value.into_raw(), basis).map(Some)
}

struct View<'a, M> {
    store: &'a mut LayoutStore,
    measure: &'a mut M,
    needs_baseline: bool,
    in_block: bool,
    root: Option<NodeId>,
    // Taffy's rounding starts at (0, 0). A synthetic parent supplies the
    // same cumulative origin as a full pass, including fractional offsets.
    rounding: Option<(NodeId, Point<f32>)>,
}

impl<M> TraversePartialTree for View<'_, M> {
    type ChildIter<'a>
        = std::iter::Copied<std::slice::Iter<'a, NodeId>>
    where
        Self: 'a;

    fn child_ids(&self, id: NodeId) -> Self::ChildIter<'_> {
        if id == ROUND_PARENT {
            self.rounding
                .as_ref()
                .map_or(&[][..], |(child, _)| std::slice::from_ref(child))
                .iter()
                .copied()
        } else {
            self.store.at(id).children.iter().copied()
        }
    }

    fn child_count(&self, id: NodeId) -> usize {
        if id == ROUND_PARENT {
            1
        } else {
            self.store.at(id).children.len()
        }
    }

    fn get_child_id(&self, id: NodeId, index: usize) -> NodeId {
        if id == ROUND_PARENT
            && let Some((child, _)) = self.rounding
        {
            child
        } else {
            self.store.at(id).children[index]
        }
    }
}

impl<M> TraverseTree for View<'_, M> {}

impl<M> View<'_, M>
where
    M: FnMut(LayoutInput, Option<usize>, &Style, bool, &[InlineBoxKey]) -> LayoutOutput,
{
    fn measure_leaf(&mut self, id: NodeId, input: LayoutInput, baseline: bool) -> LayoutOutput {
        let Some(inline) = self.store.at(id).inline.as_deref() else {
            let node = self.store.at(id);
            return (self.measure)(input, node.measure_index(), &node.style, baseline, &[]);
        };
        let anchors = Arc::clone(&inline.anchors);
        let style = Rc::clone(&self.store.at(id).style);
        let mut width = input.available_space.width;
        // Get the same content-box width that the paragraph's measurement sees.
        taffy::compute_leaf_layout(
            input,
            style.as_ref(),
            |_, _| 0.0,
            |_, available| {
                width = available.width;
                Size::ZERO
            },
        );
        let mut boxes = Vec::with_capacity(anchors.len());
        let inherited = self.needs_baseline;
        self.needs_baseline = true;
        for &(child, mut spec) in anchors.iter() {
            let available = Size {
                width,
                height: AvailableSpace::MaxContent,
            };
            let (size, baseline) = if input.run_mode == RunMode::PerformLayout {
                compute_root_layout(self, child, available);
                round_layout(self, child);
                let node = self.store.at(child);
                (node.rounded.size, node.baseline)
            } else {
                let probe = LayoutInput {
                    run_mode: RunMode::ComputeSize,
                    available_space: available,
                    parent_size: available.into_options(),
                    ..LayoutInput::HIDDEN
                };
                let result = self.compute(child, probe, None);
                (result.size, result.baselines.first)
            };
            spec.width_bits = size.width.to_bits();
            spec.height_bits = size.height.to_bits();
            spec.baseline_bits = baseline.map(f32::to_bits);
            boxes.push(spec);
        }
        self.needs_baseline = inherited;
        let node = self.store.at(id);
        let output = (self.measure)(input, node.measure_index(), &style, baseline, &boxes);
        if input.run_mode == RunMode::PerformLayout {
            if let Some(inline) = self.store.at_mut(id).inline.as_deref_mut() {
                inline.measured = boxes.into();
            }
            self.store.mark_rounded_change(id);
        }
        output
    }

    fn linear_basis(
        &mut self,
        child: NodeId,
        flex: LinearFlex,
        item: &mut LinearItem,
    ) -> Option<()> {
        let (main_space, cross_space) = flex.axes(flex.available);
        let (_, parent_cross) = flex.axes(flex.inner);
        let (_, cross_margin) = flex.axes(item.margin.sum_axes());
        let cross_space = match cross_space {
            AvailableSpace::Definite(space) => (parent_cross.unwrap_or(space) - cross_margin)
                .max(item.min_cross.unwrap_or(0.0))
                .into(),
            AvailableSpace::MinContent => item.min_cross.map_or(cross_space, Into::into),
            AvailableSpace::MaxContent => cross_space,
        };
        let known_cross = if item.stretches() {
            cross_space.into_option()
        } else {
            item.preferred_cross
                .map(|cross| cross.max(item.min_cross.unwrap_or(0.0)))
        };
        let axis = if flex.row {
            RequestedAxis::Horizontal
        } else {
            RequestedAxis::Vertical
        };
        let probe = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::ContentSize,
            axis,
            known_dimensions: flex.size(None, known_cross),
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: flex.size(None, parent_cross),
            available_space: flex.size(
                if main_space == AvailableSpace::MinContent {
                    AvailableSpace::MinContent
                } else {
                    AvailableSpace::MaxContent
                },
                cross_space,
            ),
            vertical_margins_are_collapsible: Line::FALSE,
        };
        let (inset, _) = flex.axes((item.padding + item.border).sum_axes());
        let (padding, _) = flex.axes(item.padding.sum_axes());
        let (border, _) = flex.axes(item.border.sum_axes());
        if !item.basis_definite {
            item.basis = flex.axes(self.compute_child_layout(child, probe).size).0;
        }
        item.basis = item.basis.max(padding + border);
        if item.automatic_min {
            // A preferred main size caps the automatic minimum. With a definite
            // container and no shrinking it cannot affect a basis at least that large.
            if flex.axes(flex.inner).0.is_some()
                && item.shrink == 0.0
                && item.preferred_main.is_some_and(|size| size <= item.basis)
            {
                item.min_main = inset;
            } else {
                let min_input = LayoutInput {
                    available_space: flex.size(AvailableSpace::MinContent, cross_space),
                    ..probe
                };
                let min_content = flex
                    .axes(self.compute_child_layout(child, min_input).size)
                    .0;
                item.min_main = min_content
                    .min(item.preferred_main.unwrap_or(f32::INFINITY))
                    .max(inset);
            }
        }
        // Delegate flex lines that require freezing and redistributing clamped items.
        if !item.basis.is_finite() || item.basis < item.min_main.max(inset) {
            return None;
        }
        item.main = item.basis;
        Some(())
    }

    fn linear_main_size(flex: LinearFlex, items: &[LinearItem], gaps: f32) -> Option<(f32, f32)> {
        let (inner, _) = flex.axes(flex.inner);
        let (inset, _) = flex.axes(flex.inset.sum_axes());
        if let Some(inner) = inner {
            return Some((inner + inset, inner));
        }
        let (space, _) = flex.axes(flex.available);
        // Under an intrinsic constraint, inflexible bases also serve as their
        // own min/max contributions. Other items need Taffy's content fractions.
        if !matches!(space, AvailableSpace::Definite(_))
            && items.iter().any(|item| {
                item.grow != 0.0
                    || (item.shrink != 0.0
                        && item.min_main < item.basis
                        && item.preferred_main.is_none_or(|size| size < item.basis))
            })
        {
            return None;
        }
        let used = items
            .iter()
            .map(|item| {
                let (margin, _) = flex.axes(item.margin.sum_axes());
                if matches!(space, AvailableSpace::Definite(_)) {
                    return item.basis + margin;
                }
                // Preserve Taffy 0.16.0 intrinsic contribution arithmetic even when
                // adding and removing the margin changes the last float bit.
                let inset =
                    flex.axes(item.padding.sum_axes()).0 + flex.axes(item.border.sum_axes()).0;
                let scaled = item.basis - inset;
                let delta = (item.basis + margin) - margin - item.basis;
                let contribution = if delta < 0.0 && scaled > 0.0 {
                    scaled * (delta / scaled)
                } else {
                    delta.max(0.0)
                };
                item.basis + contribution + margin
            })
            .sum::<f32>()
            + gaps;
        let outer = used + inset;
        outer
            .is_finite()
            .then_some((outer, (outer - inset).max(0.0)))
    }

    fn compute_linear_flex(&mut self, id: NodeId, input: LayoutInput) -> Option<LayoutOutput> {
        #[cfg(test)]
        if self.store.force_full_flex {
            return None;
        }
        let flex = LinearFlex::prepare(&self.store.at(id).style, input)?;
        let (_, outer_cross) = flex.axes(flex.outer);
        if input.run_mode == RunMode::ComputeSize {
            if let (Some(width), Some(height)) = (flex.outer.width, flex.outer.height) {
                return Some(LayoutOutput::from_outer_size(Size { width, height }));
            }
            if input.axis == RequestedAxis::Horizontal
                && let Some(width) = flex.outer.width
            {
                return Some(LayoutOutput::from_outer_size(Size { width, height: 0.0 }));
            }
        }
        let count = self.child_count(id);
        let mut inline = [LinearItem::EMPTY; 8];
        let mut heap;
        let items = if let Some(items) = inline.get_mut(..count) {
            items
        } else {
            heap = vec![LinearItem::EMPTY; count];
            &mut heap
        };
        for (item, child) in items.iter_mut().zip(self.child_ids(id)) {
            *item = flex.item(&self.store.at(child).style)?;
        }
        for (index, item) in items.iter_mut().enumerate() {
            let child = self.get_child_id(id, index);
            self.linear_basis(child, flex, item)?;
        }
        #[expect(
            clippy::cast_precision_loss,
            reason = "follow Taffy's f32 gap arithmetic"
        )]
        let gaps = flex.gap * count.saturating_sub(1) as f32;
        let (main_size, inner_main) = Self::linear_main_size(flex, items, gaps)?;
        let (main_axis, cross_axis) = if flex.row {
            (RequestedAxis::Horizontal, RequestedAxis::Vertical)
        } else {
            (RequestedAxis::Vertical, RequestedAxis::Horizontal)
        };
        if input.run_mode == RunMode::ComputeSize && input.axis == main_axis {
            return Some(LayoutOutput::from_outer_size(flex.size(main_size, 0.0)));
        }
        let remaining = flex.flex_lengths(items, inner_main, gaps)?;
        let (_, inner_cross) = flex.axes(flex.inner);
        let (_, cross_space) = flex.axes(flex.available);
        let (_, cross_inset) = flex.axes(flex.inset.sum_axes());
        let parent_size = flex.size(Some(inner_main), inner_cross);
        let mut line_cross = inner_cross.unwrap_or(0.0);
        for (order, item) in items.iter_mut().enumerate() {
            let (main_margin, cross_margin) = flex.axes(item.margin.sum_axes());
            let (_, inset) = flex.axes((item.padding + item.border).sum_axes());
            if !(item.stretches() && inner_cross.is_some()) {
                item.cross = item
                    .preferred_cross
                    .unwrap_or_else(|| {
                        let result = self.compute_child_layout(
                            self.get_child_id(id, order),
                            LayoutInput {
                                run_mode: RunMode::ComputeSize,
                                sizing_mode: SizingMode::ContentSize,
                                axis: cross_axis,
                                known_dimensions: flex.size(Some(item.main), None),
                                known_dimensions_are_definite: flex.size(
                                    flex.definite_main || item.basis_definite,
                                    item.stretches() || (!flex.row && flex.definite_cross_space),
                                ),
                                parent_size,
                                available_space: flex.size(
                                    (main_size - main_margin).max(0.0).into(),
                                    cross_space.map_definite_value(|space| {
                                        (space - cross_margin).max(inset)
                                    }),
                                ),
                                vertical_margins_are_collapsible: Line::FALSE,
                            },
                        );
                        flex.axes(result.size).1
                    })
                    .max(inset);
                if inner_cross.is_none() {
                    line_cross = line_cross.max(item.cross + cross_margin);
                }
            }
        }
        let cross_size = outer_cross.unwrap_or(line_cross + cross_inset);
        let size = flex.size(main_size, cross_size);
        if !cross_size.is_finite() {
            return None;
        }
        if input.run_mode == RunMode::ComputeSize {
            return Some(LayoutOutput::from_outer_size(size));
        }
        for item in items.iter_mut().filter(|item| item.stretches()) {
            let (_, cross_margin) = flex.axes(item.margin.sum_axes());
            let (_, inset) = flex.axes((item.padding + item.border).sum_axes());
            item.cross = (line_cross - cross_margin).max(item.min_cross.unwrap_or(0.0));
            // The child may floor a smaller target to its padding and border.
            if item.cross < inset {
                return None;
            }
        }
        let (first, step) = flex.justify_offsets(remaining, count);
        let mut overflow = Rect::ZERO;
        let mut baseline = None;
        let mut candidates = OofCandidates::new();
        let (mut cursor, cross_start) = flex.axes(Size {
            width: flex.inset.left,
            height: flex.inset.top,
        });
        for (order, item) in items.iter().enumerate() {
            let child = self.get_child_id(id, order);
            let (main_sum, cross_sum) = flex.axes(item.margin.sum_axes());
            let (main_start, item_cross_start) = flex.axes(Size {
                width: item.margin.left,
                height: item.margin.top,
            });
            let cross_is_definite = item.preferred_cross.is_some()
                || item.stretches()
                || (!flex.row && flex.definite_cross_space);
            let available = (size - item.margin.sum_axes()).map(|size| size.max(0.0).into());
            let cross = item.cross;
            let alignment_offset = if order == 0 { first } else { step };
            let room = line_cross - (cross + cross_sum);
            let cross_offset = match item.align.keyword() {
                _ if item.align.is_safe() && room < 0.0 => 0.0,
                AlignItemsKeyword::End | AlignItemsKeyword::FlexEnd => room,
                AlignItemsKeyword::Center => room / 2.0,
                _ => 0.0,
            };
            let offsets = flex.size(
                cursor + alignment_offset + main_start,
                cross_start + cross_offset + item_cross_start,
            );
            let location = Point {
                x: offsets.width,
                y: offsets.height,
            };
            let mut child_output = self.compute_child_layout(
                child,
                LayoutInput {
                    run_mode: RunMode::PerformLayout,
                    sizing_mode: SizingMode::ContentSize,
                    axis: RequestedAxis::Both,
                    known_dimensions: flex.size(Some(item.main), Some(cross)),
                    known_dimensions_are_definite: flex
                        .size(flex.definite_main || item.basis_definite, cross_is_definite),
                    parent_size,
                    available_space: available,
                    vertical_margins_are_collapsible: Line::FALSE,
                },
            );
            let size = child_output.size;
            self.set_unrounded_layout(
                child,
                &Layout {
                    order: crate::cast::u32_from_usize(order),
                    location,
                    size,
                    scrollable_overflow_rect: child_output.scrollable_overflow_rect,
                    scrollbar_size: Size::ZERO,
                    padding: item.padding,
                    border: item.border,
                    margin: item.margin,
                },
            );
            if order == 0 {
                baseline = Some(location.y + child_output.baselines.first.unwrap_or(size.height));
            }
            if !child_output.oof_candidates.is_empty() {
                child_output.oof_candidates.translate(location);
                candidates.append(&mut child_output.oof_candidates);
            }
            let rect = child_output.scrollable_overflow_rect.rect();
            let end_x = size.width.max(rect.right + item.border.left);
            let end_y = size.height.max(rect.bottom + item.border.top);
            if end_x > 0.0 && end_y > 0.0 {
                let left = location.x - flex.border.left;
                let top = location.y - flex.border.top;
                overflow = overflow.union(Rect {
                    left: left + (rect.left + item.border.left).min(0.0),
                    right: left + end_x,
                    top: top + (rect.top + item.border.top).min(0.0),
                    bottom: top + end_y,
                });
            }
            cursor += alignment_offset + main_sum + flex.axes(size).0;
        }
        #[cfg(test)]
        {
            self.store.linear_flex_root |= self.root == Some(id);
            self.store.linear_flex_layouts += 1;
        }
        Some(LayoutOutput {
            size,
            baselines: Baselines::from_first(baseline),
            scrollable_overflow_rect: ScrollableOverflow::new(
                overflow,
                Point { x: false, y: false },
            ),
            oof_candidates: candidates,
            oof_positioning_area: Some(OofPositioningArea {
                size: size - flex.border.sum_axes(),
                offset: Point {
                    x: flex.border.left,
                    y: flex.border.top,
                },
            }),
            ..LayoutOutput::DEFAULT
        })
    }

    fn column_probe_width(&self, id: NodeId, input: LayoutInput, space: f32) -> Option<f32> {
        #[cfg(test)]
        if self.store.force_full_flex {
            return None;
        }
        let style = &self.store.at(id).style;
        if !linear_box(style) || style.flex_wrap != FlexWrap::NoWrap {
            return None;
        }
        let padding = linear_edges(style.padding, input.parent_size.width)?;
        let border = linear_edges(style.border, input.parent_size.width)?;
        let authored_inset = padding.sum_axes().width + border.sum_axes().width;
        if input.sizing_mode == SizingMode::InherentSize
            && let Some(width) = linear_dimension(style.size.width, input.parent_size.width)?
        {
            return Some(if style.box_sizing == BoxSizing::ContentBox {
                width + authored_inset
            } else {
                width.max(authored_inset)
            });
        }
        let parent_inset = (padding + border).sum_axes().width;
        if !style.size.width.is_auto() || parent_inset > space {
            return None;
        }
        // With no cross-axis intrinsic inputs, each item's authored width,
        // its nonnegative margins and its box insets bound the line width.
        let fits = self.child_ids(id).all(|child| {
            let child = &self.store.at(child).style;
            if !linear_box(child)
                || child.position.is_out_of_flow()
                || child.display == Display::None
            {
                return false;
            }
            let fixed_width = || {
                let width = linear_dimension(child.size.width, None)??;
                let padding = linear_edges(child.padding, None)?;
                let border = linear_edges(child.border, None)?;
                let inset = (padding + border).sum_axes().width;
                let margin = linear_length(child.margin.left.into_raw(), None)?
                    + linear_length(child.margin.right.into_raw(), None)?;
                let width = if child.box_sizing == BoxSizing::ContentBox {
                    width + inset
                } else {
                    width.max(inset)
                };
                Some((width + margin) + parent_inset)
            };
            fixed_width().is_some_and(|width| width <= space)
        });
        // The caller only observes widths greater than the constraint.
        fits.then_some(space)
    }

    fn compute_flex_layout(&mut self, id: NodeId, mut input: LayoutInput) -> LayoutOutput {
        let vertical = matches!(
            self.store.at(id).style.flex_direction,
            FlexDirection::Column | FlexDirection::ColumnReverse
        );
        if vertical
            && input.axis != RequestedAxis::Horizontal
            && input.known_dimensions.width.is_none()
            && let AvailableSpace::Definite(space) = input.available_space.width
        {
            let width = self
                .column_probe_width(id, input, space)
                .unwrap_or_else(|| {
                    self.compute(
                        id,
                        LayoutInput {
                            run_mode: RunMode::ComputeSize,
                            axis: RequestedAxis::Horizontal,
                            ..input
                        },
                        None,
                    )
                    .size
                    .width
                });
            if width > space {
                input.known_dimensions.width = Some(width);
            }
        }
        if let Some(output) = self.compute_linear_flex(id, input) {
            return output;
        }
        compute_flexbox_layout(self, id, input)
    }

    fn compute(
        &mut self,
        id: NodeId,
        input: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        if input.run_mode == RunMode::PerformHiddenLayout {
            self.store.at_mut(id).latest_layout = None;
            self.set_final_layout(id, &Layout::with_order(0));
            return compute_hidden_layout(self, id);
        }
        if block.is_some() && input.run_mode == RunMode::PerformLayout {
            self.store.forget_parent_input(id);
        }
        let inherited_baseline = self.needs_baseline;
        let needs_baseline = inherited_baseline || self.store.wants_baseline(id);
        self.needs_baseline = needs_baseline;
        let node = self.store.at_mut(id);
        if node.needs_baseline != needs_baseline {
            node.needs_baseline = needs_baseline;
            node.cache.clear();
            node.queries = Queries::default();
        }
        // Inline children commit their authored constraints and final layouts
        // together. A cached output from a different final probe cannot restore
        // the detached roots' geometry.
        if input.run_mode == RunMode::PerformLayout
            && node.latest_layout != Some(input)
            && node.inline.is_some()
        {
            self.store.at_mut(id).cache.clear();
        }
        let node = self.store.at(id);
        let display = node.style.display;
        let layout_spec = node.layout_spec;
        let track = block.is_none() && (node.measure || self.store.eligible(id));
        let key = self
            .store
            .normalize_cache_key(id, input, self.in_block || self.root == Some(id));
        let output = if let Some(cached) = self.cached_output(id, &key) {
            cached
        } else {
            let mut output = match (display, self.child_count(id), layout_spec) {
                (Display::None, _, _) => {
                    if input.run_mode == RunMode::PerformLayout {
                        self.clear_hoisted_children(id);
                    }
                    compute_hidden_layout(self, id)
                }
                (_, 0, _) => {
                    if input.run_mode == RunMode::PerformLayout {
                        self.clear_hoisted_children(id);
                    }
                    self.measure_leaf(id, input, needs_baseline)
                }
                (
                    _,
                    _,
                    Some(LayoutSpec::Masonry {
                        columns,
                        column_gap,
                        row_gap,
                    }),
                ) => compute_masonry_layout(self, id, input, columns, column_gap, row_gap),
                (Display::Block, _, _) => compute_block_layout(self, id, input, block),
                (Display::FlowRoot, _, _) => compute_block_layout(self, id, input, None),
                (Display::Flex, _, _) => self.compute_flex_layout(id, input),
                (Display::Grid, _, _) => compute_grid_layout(self, id, input),
            };
            if input.run_mode == RunMode::PerformLayout {
                compute_oof_layout(self, id, &mut output);
            }
            self.store.at_mut(id).cache.store(&key, output.clone());
            output
        };
        self.needs_baseline = inherited_baseline;
        if input.run_mode == RunMode::PerformLayout && self.store.at(id).inline_owner.is_some() {
            self.store.at_mut(id).baseline = output.baselines.first;
        }
        if track && display != Display::None {
            let node = self.store.at_mut(id);
            node.queries.push(key, &output);
            if input.run_mode == RunMode::PerformLayout {
                node.latest_layout = Some(input);
            }
        }
        output
    }
}

impl<M> LayoutPartialTree for View<'_, M>
where
    M: FnMut(LayoutInput, Option<usize>, &Style, bool, &[InlineBoxKey]) -> LayoutOutput,
{
    type CoreContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type CustomIdent = String;

    fn get_core_container_style(&self, id: NodeId) -> &Style {
        &self.store.at(id).style
    }

    fn set_unrounded_layout(&mut self, id: NodeId, layout: &Layout) {
        self.store.at_mut(id).unrounded = *layout;
    }

    fn compute_child_layout(&mut self, id: NodeId, input: LayoutInput) -> LayoutOutput {
        self.compute(id, input, None)
    }
}

impl<M> View<'_, M> {
    fn cached_output(&self, id: NodeId, key: &LayoutInput) -> Option<LayoutOutput> {
        let result = self.store.at(id).cache.get(key);
        let count = if result.is_some() {
            &self.store.cache_hits
        } else {
            &self.store.cache_misses
        };
        count.set(count.get().saturating_add(1));
        result
    }
}

impl<M> CacheTree for View<'_, M> {
    fn cache_get(&self, id: NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        let key =
            self.store
                .normalize_cache_key(id, *input, self.in_block || self.root == Some(id));
        self.cached_output(id, &key)
    }

    fn cache_store(&mut self, id: NodeId, input: &LayoutInput, output: LayoutOutput) {
        let key =
            self.store
                .normalize_cache_key(id, *input, self.in_block || self.root == Some(id));
        self.store.at_mut(id).cache.store(&key, output);
    }

    fn cache_clear(&mut self, id: NodeId) {
        let node = self.store.at_mut(id);
        node.cache.clear();
        node.queries = Queries::default();
    }
}

impl<M> LayoutContainingBlock for View<'_, M>
where
    M: FnMut(LayoutInput, Option<usize>, &Style, bool, &[InlineBoxKey]) -> LayoutOutput,
{
    type OofItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_oof_item_style(&self, id: NodeId) -> &Style {
        self.get_core_container_style(id)
    }

    fn clear_hoisted_children(&mut self, id: NodeId) {
        let previous = std::mem::take(&mut self.store.at_mut(id).hoisted);
        for child in previous {
            if self
                .store
                .get(child)
                .is_ok_and(|node| node.containing == Some(id))
            {
                self.store.at_mut(child).containing = None;
                self.store.hoisted_count -= 1;
            }
        }
    }

    fn add_hoisted_children(&mut self, id: NodeId, children: &[NodeId]) {
        for &child in children {
            if self.store.at(child).containing == Some(id) {
                continue;
            }
            self.store.detach_from_containing(child);
            self.store.at_mut(child).containing = Some(id);
            self.store.at_mut(id).hoisted.push(child);
            self.store.hoisted_count += 1;
        }
    }

    fn get_detailed_layout_info(&self, id: NodeId) -> &DetailedLayoutInfo {
        self.store
            .at(id)
            .details
            .as_ref()
            .unwrap_or(&DetailedLayoutInfo::None)
    }
}

impl<M> LayoutBlockContainer for View<'_, M>
where
    M: FnMut(LayoutInput, Option<usize>, &Style, bool, &[InlineBoxKey]) -> LayoutOutput,
{
    type BlockContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type BlockItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_block_container_style(&self, id: NodeId) -> &Style {
        self.get_core_container_style(id)
    }
    fn get_block_child_style(&self, id: NodeId) -> &Style {
        self.get_core_container_style(id)
    }

    fn compute_block_child_layout(
        &mut self,
        id: NodeId,
        input: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let previous = std::mem::replace(&mut self.in_block, true);
        let output = self.compute(id, input, block);
        self.in_block = previous;
        output
    }
}

impl<M> LayoutFlexboxContainer for View<'_, M>
where
    M: FnMut(LayoutInput, Option<usize>, &Style, bool, &[InlineBoxKey]) -> LayoutOutput,
{
    type FlexboxContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, id: NodeId) -> &Style {
        self.get_core_container_style(id)
    }
    fn get_flexbox_child_style(&self, id: NodeId) -> &Style {
        self.get_core_container_style(id)
    }
}

impl<M> LayoutGridContainer for View<'_, M>
where
    M: FnMut(LayoutInput, Option<usize>, &Style, bool, &[InlineBoxKey]) -> LayoutOutput,
{
    type GridContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_grid_container_style(&self, id: NodeId) -> &Style {
        self.get_core_container_style(id)
    }
    fn get_grid_child_style(&self, id: NodeId) -> &Style {
        self.get_core_container_style(id)
    }

    fn set_detailed_grid_info(&mut self, id: NodeId, grid: DetailedGridInfo) {
        self.store.at_mut(id).details = Some(DetailedLayoutInfo::Grid(Box::new(grid)));
    }
}

impl<M> RoundTree for View<'_, M> {
    fn get_unrounded_layout(&self, id: NodeId) -> Layout {
        if id == ROUND_PARENT
            && let Some((_, location)) = self.rounding
        {
            Layout {
                location,
                ..Layout::with_order(0)
            }
        } else {
            self.store.at(id).unrounded
        }
    }

    fn set_final_layout(&mut self, id: NodeId, layout: &Layout) {
        if id == ROUND_PARENT {
            return;
        }
        let unchanged = self.store.at(id).rounded == *layout;
        // A hoisted box can have a new position relative to its scene parent even
        // when the box's layout relative to its containing block stays the same.
        if unchanged && self.store.hoisted_owner(id).is_none() {
            return;
        }
        self.store.at_mut(id).rounded = *layout;
        self.store.mark_rounded_change(id);
    }

    fn is_out_of_flow(&self, id: NodeId) -> bool {
        let node = self.store.at(id);
        self.rounding.is_none_or(|(root, _)| root != id)
            && node.style.position.is_out_of_flow()
            && node.style.display != Display::None
    }

    fn hoisted_child_count(&self, id: NodeId) -> usize {
        if id == ROUND_PARENT {
            0
        } else {
            self.store.at(id).hoisted.len()
        }
    }

    fn get_hoisted_child_id(&self, id: NodeId, index: usize) -> NodeId {
        self.store.at(id).hoisted[index]
    }
}

fn clamp_opt(value: f32, min: Option<f32>, max: Option<f32>) -> f32 {
    let value = match max {
        Some(limit) if value > limit => limit,
        _ => value,
    };
    match min {
        Some(limit) if value < limit => limit,
        _ => value,
    }
    .max(0.0)
}

fn box_adjustment(style: &Style, padding_border: Size<f32>) -> Size<f32> {
    if style.box_sizing == BoxSizing::ContentBox {
        padding_border
    } else {
        Size::ZERO
    }
}

fn compute_masonry_layout<M>(
    tree: &mut View<'_, M>,
    id: NodeId,
    input: LayoutInput,
    columns: u32,
    column_gap: f32,
    row_gap: f32,
) -> LayoutOutput
where
    M: FnMut(LayoutInput, Option<usize>, &Style, bool, &[InlineBoxKey]) -> LayoutOutput,
{
    let style = tree.get_core_container_style(id);
    let cols = usize::try_from(columns.max(1)).unwrap_or(1);
    let col_gap = if column_gap.is_finite() && column_gap >= 0.0 {
        column_gap
    } else {
        0.0
    };
    let r_gap = if row_gap.is_finite() && row_gap >= 0.0 {
        row_gap
    } else {
        0.0
    };
    let rtl = style.direction == Direction::Rtl;
    let is_scroll_container =
        style.overflow.x.is_scroll_container() || style.overflow.y.is_scroll_container();
    let reverse_x = is_scroll_container && rtl;
    let calc = |_: CalcHandle, _: f32| 0.0;
    let padding = style.padding.resolve_or_zero(input.parent_size.width, calc);
    let border = style.border.resolve_or_zero(input.parent_size.width, calc);
    let padding_border = Size {
        width: padding.left + padding.right + border.left + border.right,
        height: padding.top + padding.bottom + border.top + border.bottom,
    };
    let box_adj = box_adjustment(style, padding_border);
    let style_size = style.size.maybe_resolve(input.parent_size, calc);
    let min_size = style.min_size.maybe_resolve(input.parent_size, calc);
    let max_size = style.max_size.maybe_resolve(input.parent_size, calc);
    let min_w = min_size.width.map(|v| v + box_adj.width);
    let max_w = max_size.width.map(|v| v + box_adj.width);
    let min_h = min_size.height.map(|v| v + box_adj.height);
    let max_h = max_size.height.map(|v| v + box_adj.height);

    let known_w = input.known_dimensions.width.or_else(|| {
        style_size
            .width
            .map(|v| clamp_opt(v + box_adj.width, min_w, max_w))
    });

    let child_count = tree.child_count(id);
    if input.run_mode == RunMode::PerformLayout {
        tree.clear_hoisted_children(id);
    }

    let mut children = Vec::with_capacity(child_count);
    let mut oof_candidates = OofCandidates::NONE;
    for idx in 0..child_count {
        let child = tree.get_child_id(id, idx);
        let (display, position) = {
            let s = tree.get_core_container_style(child);
            (s.display, s.position)
        };
        if display == Display::None {
            if input.run_mode == RunMode::PerformLayout {
                let _ = tree.compute_child_layout(child, LayoutInput::HIDDEN);
            }
            continue;
        }
        children.push((idx, child, position));
    }

    let container_w = if let Some(w) = known_w {
        w
    } else if let AvailableSpace::Definite(avail_w) = input.available_space.width {
        clamp_opt(avail_w, min_w, max_w)
    } else {
        let mut widest = 0.0f32;
        for &(_, child, position) in &children {
            if position.is_out_of_flow() {
                continue;
            }
            let child_margin = tree.get_core_container_style(child).margin;
            let m_h = child_margin.left.resolve_or_zero(None::<f32>, calc)
                + child_margin.right.resolve_or_zero(None::<f32>, calc);
            let probe = tree.compute_child_layout(
                child,
                LayoutInput {
                    run_mode: RunMode::ComputeSize,
                    sizing_mode: SizingMode::InherentSize,
                    axis: RequestedAxis::Horizontal,
                    known_dimensions: Size::NONE,
                    parent_size: Size::NONE,
                    available_space: Size {
                        width: input.available_space.width,
                        height: AvailableSpace::MaxContent,
                    },
                    vertical_margins_are_collapsible: Line::FALSE,
                    ..LayoutInput::HIDDEN
                },
            );
            widest = widest.max(probe.size.width + m_h);
        }
        let natural =
            widest * cols as f32 + col_gap * (cols.saturating_sub(1) as f32) + padding_border.width;
        clamp_opt(natural, min_w, max_w)
    };

    let content_w = (container_w - padding_border.width).max(0.0);
    let total_col_gaps = col_gap * (cols.saturating_sub(1) as f32);
    let col_w = ((content_w - total_col_gaps) / cols as f32).max(0.0);
    let origin_x = padding.left + border.left;
    let origin_y = padding.top + border.top;
    let mut col_heights = vec![0.0f32; cols];
    let mut min_child_left = border.left;
    let mut max_child_right = origin_x + content_w;

    for (order_idx, child, position) in children {
        if position.is_out_of_flow() {
            if input.run_mode == RunMode::PerformLayout {
                let (anchor, edge) = if rtl {
                    (origin_x + content_w, AxisStaticEdge::End)
                } else {
                    (origin_x, AxisStaticEdge::Start)
                };
                oof_candidates.push(OofCandidate {
                    node: child,
                    order: u32::try_from(order_idx).unwrap_or(u32::MAX),
                    position,
                    static_position: Point {
                        x: AxisStaticPosition::from_edge(anchor, edge),
                        y: AxisStaticPosition::from_edge(origin_y, AxisStaticEdge::Start),
                    },
                });
            }
            continue;
        }
        let (
            child_margin,
            child_padding,
            child_border,
            child_size,
            child_min,
            child_max,
            child_box_sizing,
        ) = {
            let s = tree.get_core_container_style(child);
            (
                s.margin,
                s.padding,
                s.border,
                s.size,
                s.min_size,
                s.max_size,
                s.box_sizing,
            )
        };
        let m_left = child_margin.left.resolve_or_zero(Some(col_w), calc);
        let m_right = child_margin.right.resolve_or_zero(Some(col_w), calc);
        let m_top = child_margin.top.resolve_or_zero(Some(col_w), calc);
        let m_bottom = child_margin.bottom.resolve_or_zero(Some(col_w), calc);
        let slot_w = (col_w - m_left - m_right).max(0.0);

        let mut col = 0usize;
        let mut best_y = col_heights[0];
        for (idx, &h) in col_heights.iter().enumerate().skip(1) {
            if h < best_y {
                best_y = h;
                col = idx;
            }
        }

        let explicit_w = child_size.width.maybe_resolve(Some(col_w), calc);
        let c_pad = child_padding.resolve_or_zero(Some(col_w), calc);
        let c_bdr = child_border.resolve_or_zero(Some(col_w), calc);
        let c_pb_w = c_pad.left + c_pad.right + c_bdr.left + c_bdr.right;
        let c_adj_w = if child_box_sizing == BoxSizing::ContentBox {
            c_pb_w
        } else {
            0.0
        };
        let c_min_w = child_min
            .width
            .maybe_resolve(Some(col_w), calc)
            .map(|v| v + c_adj_w);
        let c_max_w = child_max
            .width
            .maybe_resolve(Some(col_w), calc)
            .map(|v| v + c_adj_w);
        let known_child_w = if explicit_w.is_some() {
            None
        } else {
            Some(clamp_opt(slot_w, c_min_w, c_max_w))
        };

        let mut child_out = tree.compute_child_layout(
            child,
            LayoutInput {
                run_mode: input.run_mode,
                sizing_mode: SizingMode::InherentSize,
                axis: RequestedAxis::Both,
                known_dimensions: Size {
                    width: known_child_w,
                    height: None,
                },
                parent_size: Size {
                    width: Some(col_w),
                    height: None,
                },
                available_space: Size {
                    width: AvailableSpace::Definite(slot_w),
                    height: AvailableSpace::MaxContent,
                },
                vertical_margins_are_collapsible: Line::FALSE,
                ..LayoutInput::HIDDEN
            },
        );

        let gap_before = if best_y > 0.0 { r_gap } else { 0.0 };
        let y = origin_y + best_y + gap_before + m_top;
        let col_offset = col as f32 * (col_w + col_gap);
        let x = if rtl {
            origin_x + content_w - col_offset - m_right - child_out.size.width
        } else {
            origin_x + col_offset + m_left
        };

        col_heights[col] = best_y + gap_before + m_top + child_out.size.height + m_bottom;
        min_child_left = min_child_left.min(x);
        max_child_right = max_child_right.max(x + child_out.size.width);

        if input.run_mode == RunMode::PerformLayout {
            child_out.oof_candidates.translate(Point { x, y });
            oof_candidates.append(&mut child_out.oof_candidates);
            tree.set_unrounded_layout(
                child,
                &Layout {
                    location: Point { x, y },
                    size: child_out.size,
                    scrollable_overflow_rect: child_out.scrollable_overflow_rect,
                    padding: c_pad,
                    border: c_bdr,
                    margin: Rect {
                        left: m_left,
                        right: m_right,
                        top: m_top,
                        bottom: m_bottom,
                    },
                    ..Layout::with_order(u32::try_from(order_idx).unwrap_or(u32::MAX))
                },
            );
        }
    }

    let content_h = col_heights.into_iter().fold(0.0f32, f32::max);
    let container_h = input
        .known_dimensions
        .height
        .or_else(|| {
            style_size
                .height
                .map(|v| clamp_opt(v + box_adj.height, min_h, max_h))
        })
        .unwrap_or_else(|| clamp_opt(content_h + padding_border.height, min_h, max_h));
    let client_width = (container_w - border.left - border.right).max(0.0);
    let overflow_right = (max_child_right - border.left).max(0.0);

    LayoutOutput {
        oof_candidates,
        oof_positioning_area: (input.run_mode == RunMode::PerformLayout).then_some(
            OofPositioningArea {
                size: Size {
                    width: client_width,
                    height: (container_h - border.top - border.bottom).max(0.0),
                },
                offset: Point {
                    x: border.left,
                    y: border.top,
                },
            },
        ),
        size: Size {
            width: container_w,
            height: container_h,
        },
        scrollable_overflow_rect: ScrollableOverflow::new(
            Rect {
                left: if is_scroll_container && !reverse_x {
                    0.0
                } else {
                    min_child_left - border.left
                },
                right: if reverse_x {
                    overflow_right.min(client_width)
                } else {
                    overflow_right
                },
                top: 0.0,
                bottom: (content_h + padding.top + padding.bottom).max(0.0),
            },
            Point {
                x: reverse_x,
                y: false,
            },
        ),
        ..LayoutOutput::DEFAULT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_flex_matches_taffy_for_nested_trees_and_fallbacks() -> Result<()> {
        let mut seed = 0xb2d9_f034_u32;
        let mut next = |limit| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 12) % limit
        };
        let points = |value| f32::from(u16::try_from(value).unwrap_or_default());
        let mut eligible = 0;
        for case in 0..768 {
            let root_style = Style {
                flex_direction: if case % 2 == 0 {
                    FlexDirection::Row
                } else {
                    FlexDirection::Column
                },
                size: Size {
                    width: length(96.5),
                    height: length(108.25),
                },
                gap: Size {
                    width: length(points(next(5)) / 4.0),
                    height: length(points(next(5)) / 4.0),
                },
                padding: Rect::length(points(next(5)) / 4.0),
                border: Rect::length(points(next(3)) / 4.0),
                justify_content: [
                    JustifyContent::START,
                    JustifyContent::END,
                    JustifyContent::CENTER,
                    JustifyContent::SPACE_AROUND,
                    JustifyContent::SPACE_BETWEEN,
                    JustifyContent::SPACE_EVENLY,
                ][case % 6],
                align_items: [
                    AlignItems::STRETCH,
                    AlignItems::CENTER,
                    AlignItems::START,
                    AlignItems::END,
                ][case / 3 % 4],
                box_sizing: if case % 3 == 0 {
                    BoxSizing::ContentBox
                } else {
                    BoxSizing::BorderBox
                },
                ..Style::default()
            };
            let mut styles = vec![root_style.clone()];
            let mut children = Vec::new();
            for _ in 0..(next(6) + 1) {
                let mut leaf = Style {
                    size: Size {
                        width: length(14.0 + points(next(19)) / 2.0),
                        height: length(14.0 + points(next(19)) / 2.0),
                    },
                    min_size: Size {
                        width: length(0.0),
                        height: length(0.0),
                    },
                    margin: Rect::length(points(next(6)) / 4.0),
                    flex_grow: points(next(3)),
                    flex_shrink: if case % 4 < 2 { points(next(3)) } else { 0.0 },
                    ..Style::default()
                };
                if case % 4 >= 2 {
                    leaf.padding = Rect::length(points(next(4)) / 4.0);
                    leaf.border = Rect::length(points(next(3)) / 4.0);
                }
                if next(4) == 0 {
                    if root_style.flex_direction == FlexDirection::Row {
                        leaf.size.width = percent(0.125);
                    } else {
                        leaf.size.height = percent(0.125);
                    }
                }
                if next(3) == 0 {
                    if root_style.flex_direction == FlexDirection::Row {
                        leaf.size.height = auto();
                    } else {
                        leaf.size.width = auto();
                    }
                }
                let child = styles.len();
                styles.push(leaf);
                children.push(child);
            }
            let nested = styles.len();
            styles.push(Style {
                size: Size {
                    width: length(8.5),
                    height: length(11.25),
                },
                flex_shrink: 0.0,
                ..Style::default()
            });
            if case >= 640 {
                match case % 4 {
                    0 => styles[0].flex_wrap = FlexWrap::Wrap,
                    1 => styles[children[0]].position = Position::Absolute,
                    2 => styles[children[0]].align_self = Some(AlignItems::BASELINE),
                    _ => styles[children[0]].aspect_ratio = Some(2.0),
                }
            }
            let make_store = |force_full_flex| -> Result<_> {
                let mut store = LayoutStore {
                    force_full_flex,
                    ..LayoutStore::default()
                };
                let ids: Vec<_> = styles
                    .iter()
                    .enumerate()
                    .map(|(index, style)| {
                        store.new_node(
                            Rc::new(style.clone()),
                            owner(crate::cast::u32_from_usize(index)),
                            index % 3 == 0,
                        )
                    })
                    .collect();
                let root_children: Vec<_> = children.iter().map(|&index| ids[index]).collect();
                store.set_children(ids[0], &root_children)?;
                store.set_children(ids[children[0]], &[ids[nested]])?;
                store.begin_layout();
                store.compute_layout_with_measure(
                    ids[0],
                    Size::MAX_CONTENT,
                    |input, context, style, _, _| {
                        taffy::compute_leaf_layout(
                            input,
                            style,
                            |_, _| 0.0,
                            |known, _| Size {
                                width: known.width.unwrap_or(if context.is_some() {
                                    7.5
                                } else {
                                    0.0
                                }),
                                height: known.height.unwrap_or(if context.is_some() {
                                    9.25
                                } else {
                                    0.0
                                }),
                            },
                        )
                    },
                );
                Ok((store, ids))
            };
            let (fast, ids) = make_store(false)?;
            let (full, full_ids) = make_store(true)?;
            if case < 640 {
                eligible += usize::from(fast.linear_flex_root);
            } else {
                assert!(!fast.linear_flex_root, "case {case} must use Taffy");
            }
            for (&id, &full_id) in ids.iter().zip(&full_ids) {
                let actual = fast.at(id);
                let expected = full.at(full_id);
                assert_eq!(
                    actual.unrounded, expected.unrounded,
                    "case {case}, node {id:?}"
                );
                let geometry = |layout: &Layout| {
                    [
                        layout.location.x.to_bits(),
                        layout.location.y.to_bits(),
                        layout.size.width.to_bits(),
                        layout.size.height.to_bits(),
                    ]
                };
                assert_eq!(
                    geometry(&actual.rounded),
                    geometry(&expected.rounded),
                    "case {case}, node {id:?}"
                );
            }
        }
        assert!(
            eligible >= 500,
            "only {eligible} trees reached the linear solver"
        );
        Ok(())
    }

    fn layout_bits(layout: &Layout) -> [u32; 22] {
        let overflow = layout.scrollable_overflow_rect.rect();
        [
            layout.location.x,
            layout.location.y,
            layout.size.width,
            layout.size.height,
            layout.padding.left,
            layout.padding.right,
            layout.padding.top,
            layout.padding.bottom,
            layout.border.left,
            layout.border.right,
            layout.border.top,
            layout.border.bottom,
            layout.margin.left,
            layout.margin.right,
            layout.margin.top,
            layout.margin.bottom,
            overflow.left,
            overflow.right,
            overflow.top,
            overflow.bottom,
            layout.scrollbar_size.width,
            layout.scrollbar_size.height,
        ]
        .map(f32::to_bits)
    }

    #[test]
    fn linear_flex_auto_sizes_match_taffy_bit_for_bit() -> std::result::Result<(), crate::Error> {
        use super::super::{Tree, node::Kind};
        use crate::text::MonoShaper;

        let mut seed = 0x0e28_76ed_u32;
        let mut next = |limit| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 12) % limit
        };
        let points = |value| f32::from(u16::try_from(value).unwrap_or_default());
        let align = [
            AlignItems::STRETCH,
            AlignItems::START,
            AlignItems::CENTER,
            AlignItems::END,
        ];
        let justify = [
            JustifyContent::START,
            JustifyContent::END,
            JustifyContent::CENTER,
            JustifyContent::SPACE_AROUND,
            JustifyContent::SPACE_BETWEEN,
            JustifyContent::SPACE_EVENLY,
        ];
        let zero = Size {
            width: length(0.0),
            height: length(0.0),
        };
        let (mut fast_rows, mut fast_columns, mut nested_passes, mut fallbacks) = (0, 0, 0, 0);
        for case in 0..2048 {
            let row = case % 2 == 0;
            let unit = if case % 3 == 0 { 0.1 } else { 0.25 };
            let root = Style {
                flex_direction: if row {
                    FlexDirection::Row
                } else {
                    FlexDirection::Column
                },
                size: Size {
                    width: length(130.0 + points(next(190)) * unit),
                    height: if case % 5 == 0 {
                        length(104.0 + points(next(30)) * unit)
                    } else {
                        auto()
                    },
                },
                gap: Size {
                    width: length(points(next(13)) * unit),
                    height: length(points(next(11)) * unit),
                },
                padding: Rect::length(points(next(7)) * unit),
                border: Rect::length(points(next(5)) * unit),
                align_items: align[case / 8 % align.len()],
                justify_content: justify[case / 2 % justify.len()],
                box_sizing: if case % 4 == 0 {
                    BoxSizing::ContentBox
                } else {
                    BoxSizing::BorderBox
                },
                ..Style::default()
            };
            let nested = Style {
                flex_direction: FlexDirection::Column,
                padding: Rect::length(points(next(7)) * unit),
                border: Rect::length(points(next(5)) * unit),
                margin: Rect::length(points(next(5)) * unit),
                gap: Size {
                    width: length(0.0),
                    height: length(points(next(9)) * unit),
                },
                flex_grow: if row { points(next(3)) } else { 0.0 },
                flex_shrink: 0.0,
                align_items: align[case / 11 % align.len()],
                justify_content: justify[case / 19 % justify.len()],
                min_size: if case % 7 == 0 { Size::auto() } else { zero },
                ..Style::default()
            };
            let mut styles = vec![(None, root, None), (Some(0), nested, None)];
            for index in 0..(1 + next(4)) {
                let leaf = Style {
                    size: Size {
                        width: if next(3) == 0 {
                            length(55.0 + points(next(40)) * unit)
                        } else {
                            auto()
                        },
                        height: if next(4) == 0 {
                            length(12.0 + points(next(30)) * unit)
                        } else {
                            auto()
                        },
                    },
                    padding: Rect::length(points(next(7)) * unit),
                    border: Rect::length(points(next(3)) * unit),
                    margin: Rect::length(points(next(5)) * unit),
                    flex_shrink: 0.0,
                    min_size: if next(3) == 0 { Size::auto() } else { zero },
                    ..Style::default()
                };
                let text = [
                    "A",
                    "A wider title",
                    "Line one\nLine two",
                    "abcdefghijklmnop",
                ][(case + usize::try_from(index).unwrap_or_default()) % 4];
                styles.push((Some(1), leaf, Some(text)));
            }
            if case % 7 != 0 {
                let sibling = Style {
                    size: Size {
                        width: if row && case % 3 == 0 {
                            percent(0.18)
                        } else {
                            length(18.0)
                        },
                        height: if !row && case % 5 == 0 {
                            percent(0.12)
                        } else {
                            length(14.0)
                        },
                    },
                    flex_grow: points(next(3)),
                    flex_shrink: 0.0,
                    min_size: zero,
                    ..Style::default()
                };
                styles.push((Some(0), sibling, None));
                styles.push((
                    Some(0),
                    Style {
                        size: Size {
                            width: length(21.0),
                            height: length(19.0),
                        },
                        flex_shrink: 0.0,
                        min_size: zero,
                        ..Style::default()
                    },
                    None,
                ));
            }
            let unsupported = case % 16 == 15;
            if unsupported {
                match case / 16 % 4 {
                    0 => styles[0].1.flex_wrap = FlexWrap::Wrap,
                    1 => styles[1].1.margin.left = auto(),
                    2 => styles[1].1.align_self = Some(AlignItems::BASELINE),
                    _ => styles[1].1.aspect_ratio = Some(1.5),
                }
            }

            let layout = |force_full_flex| -> std::result::Result<_, crate::Error> {
                let mut tree = Tree::new(MonoShaper::default());
                tree.taffy.force_full_flex = force_full_flex;
                tree.set_viewport(0.0, 0.0, 220.0, 170.0)?;
                let mut ids = Vec::new();
                for (parent, style, text) in &styles {
                    let id = if let Some(text) = text {
                        let id = tree.text(*text, 13.0, [0, 0, 0, 255])?;
                        tree.write_style(id, style.clone())?;
                        id
                    } else {
                        tree.container(Kind::View, style.clone())?
                    };
                    if let Some(parent) = parent {
                        tree.add_child(ids[*parent], id)?;
                    }
                    ids.push(id);
                }
                tree.layout()?;
                Ok((tree, ids))
            };
            let (fast, ids) = layout(false)?;
            let (full, full_ids) = layout(true)?;
            if unsupported {
                assert!(!fast.taffy.linear_flex_root, "unsupported case {case}");
                fallbacks += 1;
            } else if fast.taffy.linear_flex_root {
                if row {
                    fast_rows += 1;
                } else {
                    fast_columns += 1;
                }
                nested_passes += fast.taffy.linear_flex_layouts - 1;
            }
            for (index, (&id, &full_id)) in ids.iter().zip(&full_ids).enumerate() {
                let actual = fast.taffy.at(fast.node(id)?.taffy.unwrap());
                let expected = full.taffy.at(full.node(full_id)?.taffy.unwrap());
                for (actual, expected) in [
                    (&actual.unrounded, &expected.unrounded),
                    (&actual.rounded, &expected.rounded),
                ] {
                    assert_eq!(
                        actual, expected,
                        "case {case}, node {index}, styles {styles:#?}"
                    );
                    assert_eq!(
                        layout_bits(actual),
                        layout_bits(expected),
                        "case {case}, node {index}"
                    );
                }
                assert_eq!(
                    fast.rect(id)?,
                    full.rect(full_id)?,
                    "case {case}, node {index}"
                );
            }
        }
        println!(
            "auto flex cases: {fast_rows} fast rows, {fast_columns} fast columns, {nested_passes} nested fast layouts, {fallbacks} explicit fallbacks"
        );
        assert!(fast_rows + fast_columns >= 1_000);
        assert!(fast_rows >= 400 && fast_columns >= 400 && nested_passes >= 1_000);
        Ok(())
    }

    #[test]
    fn independent_cell_invalidations_do_not_dirty_the_main_root() -> Result<()> {
        let mut store = LayoutStore::default();
        let cell = store.new_node(Rc::new(Style::default()), owner(0), false);
        let leaf = store.new_node(Rc::new(Style::default()), owner(1), false);
        store.set_independent_root(cell);
        store.set_children(cell, &[leaf])?;
        assert_eq!(store.take_dirty_roots(), FxHashSet::from_iter([cell]));

        store.mark_dirty(leaf)?;
        assert!(store.root_dirty.is_none());
        assert!(store.is_cell_dirty(cell));
        store.take_dirty_roots();
        store.clear_to_root(leaf, "test");
        assert!(store.root_dirty.is_none());
        assert!(store.is_cell_dirty(cell));

        store.remove(cell)?;
        assert!(!store.has_dirty_roots());
        Ok(())
    }

    fn owner(index: u32) -> super::super::NodeId {
        super::super::NodeId {
            index,
            generation: 1,
        }
    }

    fn measure(
        input: LayoutInput,
        _: Option<usize>,
        style: &Style,
        _: bool,
        _: &[InlineBoxKey],
    ) -> LayoutOutput {
        taffy::compute_leaf_layout(
            input,
            style,
            |_, _| 0.,
            |_, _| Size {
                width: 20.,
                height: 10.,
            },
        )
    }

    #[test]
    fn repeated_root_layout_does_not_duplicate_fixed_children_and_reuses_removed_slots()
    -> Result<()> {
        let mut store = LayoutStore::default();
        let root = store.new_node(Rc::new(Style::default()), owner(0), false);
        let wrapper = store.new_node(Rc::new(Style::default()), owner(1), false);
        let fixed_style = Rc::new(Style {
            position: Position::Fixed,
            size: Size {
                width: Dimension::length(20.),
                height: Dimension::length(10.),
            },
            ..Style::default()
        });
        let fixed = store.new_node(Rc::clone(&fixed_style), owner(2), false);
        store.set_children(root, &[wrapper])?;
        store.set_children(wrapper, &[fixed])?;
        let available = Size {
            width: AvailableSpace::Definite(200.),
            height: AvailableSpace::Definite(100.),
        };
        for _ in 0..5 {
            store.compute_layout_with_measure(root, available, measure);
            assert_eq!(store.at(root).hoisted, [fixed]);
            assert_eq!(store.hoisted_count, 1);
        }
        store.remove(fixed)?;
        assert_eq!(store.hoisted_count, 0);
        assert!(store.at(root).hoisted.is_empty());
        let reused = store.new_node(fixed_style, owner(3), false);
        assert_eq!(reused, fixed);
        assert!(!store.can_relayout(reused));
        store.set_children(wrapper, &[reused])?;
        store.compute_layout_with_measure(root, available, measure);
        assert_eq!(store.at(root).hoisted, [reused]);
        assert_eq!(store.hoisted_count, 1);
        Ok(())
    }

    #[test]
    fn cache_keys_ignore_unused_parent_height_but_preserve_input_for_replay() -> Result<()> {
        let mut store = LayoutStore::default();
        let root = store.new_node(Rc::new(Style::default()), owner(0), false);
        let leaf = store.new_node(Rc::new(Style::default()), owner(1), true);
        store.set_children(root, &[leaf])?;
        let mut calls = 0;
        let mut counted = |input, id, style: &Style, baseline, inline: &[InlineBoxKey]| {
            calls += 1;
            measure(input, id, style, baseline, inline)
        };
        let mut view = View {
            store: &mut store,
            measure: &mut counted,
            needs_baseline: false,
            rounding: None,
            in_block: false,
            root: Some(root),
        };
        for height in [100., 200.] {
            let input = LayoutInput {
                parent_size: Size {
                    width: Some(100.),
                    height: Some(height),
                },
                run_mode: RunMode::PerformLayout,
                ..LayoutInput::HIDDEN
            };
            view.compute_child_layout(leaf, input);
            assert_eq!(view.store.at(leaf).latest_layout, Some(input));
        }
        assert_eq!(view.store.take_cache_counts(), (1, 1));
        assert_eq!(calls, 1);
        Ok(())
    }

    #[test]
    fn changes_to_hoisted_children_invalidate_the_containing_block() -> Result<()> {
        for position in [Position::Absolute, Position::Fixed] {
            let mut store = LayoutStore::default();
            let root = store.new_node(
                Rc::new(Style {
                    position: Position::Relative,
                    ..Style::default()
                }),
                owner(0),
                false,
            );
            let wrapper = store.new_node(
                Rc::new(Style {
                    position: if position == Position::Absolute {
                        Position::Static
                    } else {
                        Position::Relative
                    },
                    size: Size {
                        width: Dimension::length(80.),
                        height: Dimension::length(60.),
                    },
                    ..Style::default()
                }),
                owner(1),
                false,
            );
            let mut item_style = Style {
                position,
                size: Size {
                    width: Dimension::length(20.),
                    height: Dimension::length(10.),
                },
                ..Style::default()
            };
            let item = store.new_node(Rc::new(item_style.clone()), owner(2), false);
            store.set_children(root, &[wrapper])?;
            store.set_children(wrapper, &[item])?;
            let available = Size {
                width: AvailableSpace::Definite(200.),
                height: AvailableSpace::Definite(100.),
            };
            store.compute_layout_with_measure(root, available, measure);
            assert_eq!(store.at(item).containing, Some(root), "{position:?}");
            store.root_dirty = None;
            item_style.inset.left = LengthPercentageAuto::length(35.);
            store.set_style(item, Rc::new(item_style.clone()))?;
            assert!(store.root_dirty.is_some(), "{position:?}");
            assert!(!store.can_relayout(item));
            store.compute_layout_with_measure(root, available, measure);
            assert_eq!(store.layout(item)?.location.x, 35.);
            item_style.display = Display::None;
            store.set_style(item, Rc::new(item_style))?;
            assert_eq!(store.at(item).containing, None);
            assert_eq!(store.hoisted_count, 0);
        }
        Ok(())
    }
}

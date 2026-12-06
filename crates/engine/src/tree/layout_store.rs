//! Storage and dispatch for Taffy's layout algorithms.

use crate::text::InlineBoxKey;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use taffy::prelude::*;
use taffy::style::{BoxSizing, Direction, Overflow};
use taffy::{
    AxisStaticEdge, AxisStaticPosition, BlockContext, Cache, CacheTree, CalcHandle,
    DetailedGridInfo, DetailedLayoutInfo, Layout, LayoutBlockContainer, LayoutContainingBlock,
    LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree,
    MaybeResolve, OofCandidate, OofCandidates, OofPositioningArea, Point, RequestedAxis,
    ResolveOrZero, RoundTree, RunMode, ScrollableOverflow, SizingMode, TaffyError,
    TraversePartialTree, TraverseTree, compute_block_layout, compute_cached_layout,
    compute_flexbox_layout, compute_grid_layout, compute_hidden_layout, compute_oof_layout,
    compute_root_layout, round_layout,
};

use super::layout::RootLayoutTrigger;

type Result<T> = std::result::Result<T, TaffyError>;
type Query = (LayoutInput, LayoutOutput);

/// Maximum number of columns accepted by the Masonry layout solver.
pub const MAX_MASONRY_COLUMNS: u32 = 64;

const QUERY_LIMIT: usize = 8;
const ROUND_PARENT: NodeId = NodeId::new(u64::MAX);

#[derive(Default)]
struct Queries {
    entries: Vec<Query>,
    complete: bool,
}

impl Queries {
    fn push(&mut self, input: LayoutInput, output: &LayoutOutput) {
        if self.entries.is_empty() {
            self.complete = true;
        }
        if let Some((_, previous)) = self.entries.iter_mut().find(|(key, _)| *key == input) {
            previous.clone_from(output);
        } else if self.entries.len() < QUERY_LIMIT {
            self.entries.push((input, output.clone()));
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

#[derive(Default)]
struct LayoutNode {
    style: Rc<Style>,
    reads_parent: Size<bool>,
    owner: Option<super::NodeId>,
    measure: bool,
    needs_baseline: bool,
    baseline: Option<f32>,
    parent: Option<NodeId>,
    containing: Option<NodeId>,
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
    inline: FxHashMap<NodeId, InlineChildren>,
    inline_owner: FxHashMap<NodeId, NodeId>,
    // Count in reverse depth order during replay so a boundary sees the
    // results of any changed boundaries inside it.
    pending: FxHashSet<NodeId>,
    dirty_roots: FxHashSet<NodeId>,
    root_dirty: Option<RootLayoutTrigger>,
    rounded_changes: FxHashSet<NodeId>,
    cache_hits: Cell<u32>,
    cache_misses: Cell<u32>,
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
            ..LayoutNode::default()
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
        if let Some(old) = self.inline.remove(&paragraph) {
            for &(child, _) in old.anchors.iter() {
                self.inline_owner.remove(&child);
            }
        }
        if !anchors.is_empty() {
            for &(child, _) in &anchors {
                self.inline_owner.insert(child, paragraph);
            }
            self.inline.insert(
                paragraph,
                InlineChildren {
                    anchors: anchors.into(),
                    ..InlineChildren::default()
                },
            );
        }
        self.invalidate(paragraph, paragraph, "inline_objects");
    }

    pub(super) fn inline_metrics(&self, paragraph: NodeId) -> Arc<[InlineBoxKey]> {
        self.inline
            .get(&paragraph)
            .map_or_else(|| Arc::from([]), |inline| Arc::clone(&inline.measured))
    }

    fn layout_parent(&self, id: NodeId) -> Option<NodeId> {
        self.at(id)
            .parent
            .or_else(|| self.inline_owner.get(&id).copied())
    }

    fn mark_rounded_change(&mut self, id: NodeId) {
        let mut current = Some(id);
        while let Some(id) = current {
            if !self.rounded_changes.insert(id) {
                break;
            }
            current = self.layout_parent(id);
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
        if let Some(owner) = self.inline_owner.remove(&id) {
            if let Some(inline) = self.inline.get_mut(&owner) {
                inline.anchors = inline
                    .anchors
                    .iter()
                    .copied()
                    .filter(|(child, _)| *child != id)
                    .collect();
            }
            self.invalidate(owner, owner, "inline_objects");
        }
        if let Some(inline) = self.inline.remove(&id) {
            for &(child, _) in inline.anchors.iter() {
                self.inline_owner.remove(&child);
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
        self.rounded_changes.remove(&id);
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

    fn clear_to_root(&mut self, mut id: NodeId, cause: &'static str) {
        let origin = id;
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
        self.rounded_changes.clear();
        self.at_mut(id).last_available = Some(available);
        self.compute_layout_with_measure(id, available, measure);
        true
    }

    fn in_inline_subtree(&self, mut id: NodeId) -> bool {
        if self.inline_owner.is_empty() {
            return false;
        }
        loop {
            if self.inline_owner.contains_key(&id) {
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
        let absolute_size = points(style.size.width) && points(style.size.height);
        let definite = |dimension: Dimension| !dimension.is_auto();
        let specified_size = definite(style.size.width) && definite(style.size.height);
        let flex_size = style.flex_grow > 0.0
            && definite(style.flex_basis)
            && (!style.min_size.width.is_auto() || style.overflow.x != Overflow::Visible)
            && (!style.min_size.height.is_auto() || style.overflow.y != Overflow::Visible);
        let clipped =
            style.overflow.x != Overflow::Visible || style.overflow.y != Overflow::Visible;
        if style.display == Display::None
            || parent_style.display == Display::None
            || !(specified_size || flex_size || clipped)
        {
            return false;
        }
        if style.position == Position::Absolute {
            return true;
        }
        let baseline = |align: AlignItems| align.keyword() == AlignItemsKeyword::Baseline;
        parent_style.display == Display::Flex
            && style.position == Position::Relative
            && ((absolute_size && style.flex_shrink == 0.0 && style.flex_basis.is_auto())
                || specified_size
                || flex_size
                || clipped)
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
                .entries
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
        self.rounded_changes.clear();
    }

    pub(super) fn subtree_changed(&self, id: NodeId) -> bool {
        self.rounded_changes.contains(&id)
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
        node.queries.entries.iter().all(|(input, previous)| {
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
            let same = previous.entries.iter().all(|(input, output)| {
                *input == expected_key
                    || same_output(*input, &view.compute_child_layout(id, *input), output)
            }) && previous.entries.iter().any(|(input, output)| {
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
            } else {
                self.clear_to_root(id, "boundary_output_changed");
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
        let Some(inline) = self.store.inline.get(&id) else {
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
            if let Some(inline) = self.store.inline.get_mut(&id) {
                inline.measured = boxes.into();
            }
            self.store.mark_rounded_change(id);
        }
        output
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
                .compute(
                    id,
                    LayoutInput {
                        run_mode: RunMode::ComputeSize,
                        axis: RequestedAxis::Horizontal,
                        ..input
                    },
                    None,
                )
                .size
                .width;
            if width > space {
                input.known_dimensions.width = Some(width);
            }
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
            && self.store.inline.contains_key(&id)
        {
            self.store.at_mut(id).cache.clear();
        }
        let node = self.store.at(id);
        let display = node.style.display;
        let layout_spec = node.layout_spec;
        let track = block.is_none() && (self.store.at(id).measure || self.store.eligible(id));
        let query_input = track.then(|| {
            self.store
                .normalize_cache_key(id, input, self.in_block || self.root == Some(id))
        });
        let output = compute_cached_layout(self, id, input, |tree, id, input| {
            let mut output = match (display, tree.child_count(id), layout_spec) {
                (Display::None, _, _) => {
                    if input.run_mode == RunMode::PerformLayout {
                        tree.clear_hoisted_children(id);
                    }
                    compute_hidden_layout(tree, id)
                }
                (_, 0, _) => {
                    if input.run_mode == RunMode::PerformLayout {
                        tree.clear_hoisted_children(id);
                    }
                    tree.measure_leaf(id, input, needs_baseline)
                }
                (
                    _,
                    _,
                    Some(LayoutSpec::Masonry {
                        columns,
                        column_gap,
                        row_gap,
                    }),
                ) => compute_masonry_layout(tree, id, input, columns, column_gap, row_gap),
                (Display::Block, _, _) => compute_block_layout(tree, id, input, block),
                (Display::FlowRoot, _, _) => compute_block_layout(tree, id, input, None),
                (Display::Flex, _, _) => tree.compute_flex_layout(id, input),
                (Display::Grid, _, _) => compute_grid_layout(tree, id, input),
            };
            if input.run_mode == RunMode::PerformLayout {
                compute_oof_layout(tree, id, &mut output);
            }
            output
        });
        self.needs_baseline = inherited_baseline;
        if input.run_mode == RunMode::PerformLayout && self.store.inline_owner.contains_key(&id) {
            self.store.at_mut(id).baseline = output.baselines.first;
        }
        if let Some(query_input) = query_input
            && display != Display::None
        {
            let node = self.store.at_mut(id);
            node.queries.push(query_input, &output);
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

impl<M> CacheTree for View<'_, M> {
    fn cache_get(&self, id: NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        let key =
            self.store
                .normalize_cache_key(id, *input, self.in_block || self.root == Some(id));
        let result = self.store.at(id).cache.get(&key);
        let count = if result.is_some() {
            &self.store.cache_hits
        } else {
            &self.store.cache_misses
        };
        count.set(count.get().saturating_add(1));
        result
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

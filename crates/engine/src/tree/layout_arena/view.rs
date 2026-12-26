use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use taffy::NodeId as TaffyId;

use super::{
    AlignContentKeyword, AlignItems, AlignItemsKeyword, AvailableSpace, AxisStaticEdge,
    AxisStaticPosition, Baselines, BlockContext, BoxSizing, Cache, CacheTree, CalcHandle,
    CompactLength, Contain, DetailedGridInfo, DetailedLayoutInfo, Dimension, Direction, Display,
    FlexDirection, FlexWrap, InlineBoxKey, JustifyContent, Layout, LayoutArena,
    LayoutBlockContainer, LayoutContainingBlock, LayoutFlags, LayoutFlexboxContainer,
    LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree, LayoutSpec,
    LengthPercentage, LengthPercentageAuto, Line, MaybeResolve, NodeArena, OofCandidate,
    OofCandidates, OofPositioningArea, Overflow, Point, ROUND_PARENT, Rect, RequestedAxis,
    ResolveOrZero, RoundTree, RunMode, ScrollableOverflow, Size, SizingMode, SlotIdx, Style,
    TopoSlot, TraversePartialTree, TraverseTree, compute_block_layout, compute_flexbox_layout,
    compute_grid_layout, compute_hidden_layout, compute_oof_layout, compute_root_layout,
    round_layout,
};

mod linear_flex;
mod masonry;

use masonry::compute_masonry_layout;

pub(super) struct View<'a, M> {
    pub(super) nodes: &'a NodeArena,
    pub(super) arena: &'a mut LayoutArena,
    pub(super) measure: &'a mut M,
    pub(super) needs_baseline: bool,
    pub(super) in_block: bool,
    pub(super) root: Option<SlotIdx>,
    // Taffy's rounding starts at (0, 0). A synthetic parent supplies the
    // same cumulative origin as a full pass, including fractional offsets.
    pub(super) rounding: Option<(SlotIdx, Point<f32>)>,
    child_cursor: [Cell<(u32, usize, u32)>; 16],
}

impl<'a, M> View<'a, M> {
    pub(super) fn new(
        nodes: &'a NodeArena,
        arena: &'a mut LayoutArena,
        measure: &'a mut M,
        needs_baseline: bool,
        root: Option<SlotIdx>,
    ) -> Self {
        Self {
            nodes,
            arena,
            measure,
            needs_baseline,
            in_block: false,
            root,
            rounding: None,
            child_cursor: std::array::from_fn(|_| Cell::new((u32::MAX, 0, u32::MAX))),
        }
    }
}

pub(super) struct FlowChildIter<'a> {
    topo: &'a [TopoSlot],
    next: Option<SlotIdx>,
    parent_is_text: bool,
    rounding_only: Option<TaffyId>,
}

impl Iterator for FlowChildIter<'_> {
    type Item = TaffyId;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(child) = self.rounding_only.take() {
            return Some(child);
        }
        if self.parent_is_text {
            return None;
        }
        while let Some(idx) = self.next {
            let slot = &self.topo[idx.slot()];
            self.next = slot.next;
            if !slot.layout_flags.contains(LayoutFlags::LIST_CELL) && slot.is_layout_active() {
                return Some(idx.to_taffy());
            }
        }
        None
    }
}

impl<M> View<'_, M> {
    fn step_forward(&self, mut cur: SlotIdx, steps: usize) -> Option<SlotIdx> {
        let mut remaining = steps;
        loop {
            let slot = &self.nodes.topo[cur.slot()];
            if !slot.layout_flags.contains(LayoutFlags::LIST_CELL) && slot.is_layout_active() {
                if remaining == 0 {
                    return Some(cur);
                }
                remaining -= 1;
            }
            cur = slot.next?;
        }
    }

    fn step_backward(&self, mut cur: SlotIdx, steps: usize) -> Option<SlotIdx> {
        let mut remaining = steps;
        loop {
            let slot = &self.nodes.topo[cur.slot()];
            if !slot.layout_flags.contains(LayoutFlags::LIST_CELL) && slot.is_layout_active() {
                if remaining == 0 {
                    return Some(cur);
                }
                remaining -= 1;
            }
            cur = slot.prev?;
        }
    }

    fn flow_child_at(&self, parent_idx: SlotIdx, index: usize) -> SlotIdx {
        let parent_topo = &self.nodes.topo[parent_idx.slot()];
        let count = parent_topo.flow_child_count as usize;
        let cache = &self.child_cursor[(parent_idx.index() as usize) & 15];
        let (c_parent, c_idx, c_raw) = cache.get();
        let found = if c_parent == parent_idx.index()
            && let Some(cached) = SlotIdx::try_from_index(c_raw)
        {
            if c_idx == index {
                cached
            } else if index > c_idx {
                let fwd = index - c_idx;
                let back = count.saturating_sub(1).saturating_sub(index);
                if fwd <= back {
                    self.step_forward(cached, fwd)
                } else {
                    parent_topo
                        .last_child
                        .and_then(|last| self.step_backward(last, back))
                }
                .unwrap_or(cached)
            } else {
                let back = c_idx - index;
                if index <= back {
                    parent_topo
                        .first_child
                        .and_then(|first| self.step_forward(first, index))
                } else {
                    self.step_backward(cached, back)
                }
                .unwrap_or(cached)
            }
        } else {
            let back = count.saturating_sub(1).saturating_sub(index);
            if index <= back {
                parent_topo
                    .first_child
                    .and_then(|first| self.step_forward(first, index))
            } else {
                parent_topo
                    .last_child
                    .and_then(|last| self.step_backward(last, back))
            }
            .unwrap_or(parent_idx)
        };
        cache.set((parent_idx.index(), index, found.index()));
        found
    }
}

impl<M> TraversePartialTree for View<'_, M> {
    type ChildIter<'a>
        = FlowChildIter<'a>
    where
        Self: 'a;

    fn child_ids(&self, id: TaffyId) -> Self::ChildIter<'_> {
        if id == ROUND_PARENT {
            return FlowChildIter {
                topo: &self.nodes.topo,
                next: None,
                parent_is_text: true,
                rounding_only: self.rounding.map(|(child, _)| child.to_taffy()),
            };
        }
        let Some(idx) = SlotIdx::from_taffy(id) else {
            return FlowChildIter {
                topo: &self.nodes.topo,
                next: None,
                parent_is_text: true,
                rounding_only: None,
            };
        };
        let slot = &self.nodes.topo[idx.slot()];
        FlowChildIter {
            topo: &self.nodes.topo,
            next: slot.first_child,
            parent_is_text: slot.is_text(),
            rounding_only: None,
        }
    }

    fn child_count(&self, id: TaffyId) -> usize {
        if id == ROUND_PARENT {
            usize::from(self.rounding.is_some())
        } else if let Some(idx) = SlotIdx::from_taffy(id) {
            let topo = &self.nodes.topo[idx.slot()];
            if topo.is_text() {
                0
            } else {
                topo.flow_child_count as usize
            }
        } else {
            0
        }
    }

    fn get_child_id(&self, id: TaffyId, index: usize) -> TaffyId {
        if id == ROUND_PARENT
            && let Some((child, _)) = self.rounding
        {
            return child.to_taffy();
        }
        let Some(parent_idx) = SlotIdx::from_taffy(id) else {
            return TaffyId::new(0);
        };
        self.flow_child_at(parent_idx, index).to_taffy()
    }
}

impl<M> TraverseTree for View<'_, M> {}

impl<M> View<'_, M>
where
    M: FnMut(LayoutInput, Option<usize>, &Style, bool, &[InlineBoxKey]) -> LayoutOutput,
{
    fn measure_leaf(&mut self, idx: SlotIdx, input: LayoutInput, baseline: bool) -> LayoutOutput {
        let style = Rc::clone(&self.nodes.styles[idx.slot()]);
        let measure_idx = self.nodes.topo[idx.slot()]
            .is_measured()
            .then_some(idx.index() as usize);
        let Some(inline) = self.arena.inline.get(&idx) else {
            return (self.measure)(input, measure_idx, &style, baseline, &[]);
        };
        let anchors = Arc::clone(&inline.anchors);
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
            let (size, child_baseline) = if input.run_mode == RunMode::PerformLayout {
                let child_taffy = child.to_taffy();
                compute_root_layout(self, child_taffy, available);
                round_layout(self, child_taffy);
                let size = if self.arena.is_occupied(child) {
                    self.arena.rounded[child.slot()].size
                } else {
                    Size::ZERO
                };
                (size, self.arena.baseline.get(&child).copied())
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
            spec.baseline_bits = child_baseline.map(f32::to_bits);
            boxes.push(spec);
        }
        self.needs_baseline = inherited;
        let output = (self.measure)(input, measure_idx, &style, baseline, &boxes);
        if input.run_mode == RunMode::PerformLayout {
            if let Some(inline) = self.arena.inline.get_mut(&idx) {
                inline.measured = boxes.into();
            }
            self.arena.mark_rounded_change(&self.nodes.topo, idx);
        }
        output
    }

    fn compute_flex_layout(&mut self, idx: SlotIdx, mut input: LayoutInput) -> LayoutOutput {
        let vertical = matches!(
            self.nodes.styles[idx.slot()].flex_direction,
            FlexDirection::Column | FlexDirection::ColumnReverse
        );
        if vertical
            && input.axis != RequestedAxis::Horizontal
            && input.known_dimensions.width.is_none()
            && let AvailableSpace::Definite(space) = input.available_space.width
        {
            let width = self
                .column_probe_width(idx, input, space)
                .unwrap_or_else(|| {
                    self.compute(
                        idx,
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
        if let Some(output) = self.compute_linear_flex(idx, input) {
            return output;
        }
        compute_flexbox_layout(self, idx.to_taffy(), input)
    }

    fn compute(
        &mut self,
        idx: SlotIdx,
        input: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let taffy_id = idx.to_taffy();
        if input.run_mode == RunMode::PerformHiddenLayout {
            self.arena.queries.remove(&idx);
            self.set_final_layout(taffy_id, &Layout::with_order(0));
            return compute_hidden_layout(self, taffy_id);
        }
        if block.is_some() && input.run_mode == RunMode::PerformLayout {
            self.arena.forget_parent_input(idx);
        }
        let inherited_baseline = self.needs_baseline;
        let needs_baseline = inherited_baseline || self.arena.wants_baseline(self.nodes, idx);
        self.needs_baseline = needs_baseline;
        if self.arena.is_occupied(idx)
            && self.arena.slot_flags[idx.slot()].contains(super::LayoutSlotFlags::NEEDS_BASELINE)
                != needs_baseline
        {
            self.arena.slot_flags[idx.slot()]
                .set(super::LayoutSlotFlags::NEEDS_BASELINE, needs_baseline);
            self.arena.clear_cache(idx);
            self.arena.queries.remove(&idx);
        }
        // Inline children commit their authored constraints and final layouts
        // together. A cached output from a different final probe cannot restore
        // the detached roots' geometry.
        if input.run_mode == RunMode::PerformLayout
            && self.arena.inline.contains_key(&idx)
            && self.arena.queries.get(&idx).and_then(|bq| bq.latest_layout) != Some(input)
            && self.arena.is_occupied(idx)
        {
            self.arena.clear_cache(idx);
        }
        let display = self.nodes.styles[idx.slot()].display;
        let layout_spec = self.nodes.layout_spec.get(&idx).copied();
        let topo = &self.nodes.topo[idx.slot()];
        let is_measured = topo.is_measured();
        let track = block.is_none() && (is_measured || self.arena.eligible(self.nodes, idx));
        let key = LayoutArena::normalize_cache_key(
            self.nodes,
            idx,
            input,
            self.in_block || self.root == Some(idx),
        );
        let output = if let Some(cached) = self.cached_output(idx, &key) {
            cached
        } else {
            let child_count = self.child_count(taffy_id);
            let mut output = match (display, child_count, layout_spec) {
                (Display::None, _, _) => {
                    if input.run_mode == RunMode::PerformLayout {
                        self.clear_hoisted_children(taffy_id);
                    }
                    compute_hidden_layout(self, taffy_id)
                }
                (_, 0, _) => {
                    if input.run_mode == RunMode::PerformLayout {
                        self.clear_hoisted_children(taffy_id);
                    }
                    self.measure_leaf(idx, input, needs_baseline)
                }
                (
                    _,
                    _,
                    Some(LayoutSpec::Masonry {
                        columns,
                        column_gap,
                        row_gap,
                    }),
                ) => compute_masonry_layout(self, taffy_id, input, columns, column_gap, row_gap),
                (Display::Block, _, _) => compute_block_layout(self, taffy_id, input, block),
                (Display::FlowRoot, _, _) => compute_block_layout(self, taffy_id, input, None),
                (Display::Flex, _, _) => self.compute_flex_layout(idx, input),
                (Display::Grid, _, _) => compute_grid_layout(self, taffy_id, input),
            };
            if input.run_mode == RunMode::PerformLayout {
                compute_oof_layout(self, taffy_id, &mut output);
            }
            if (child_count > 0 || is_measured) && self.arena.is_occupied(idx) {
                self.arena
                    .caches
                    .entry(idx)
                    .or_insert_with(|| Box::new(Cache::new()))
                    .store(&key, output.clone());
            }
            output
        };
        self.needs_baseline = inherited_baseline;
        if input.run_mode == RunMode::PerformLayout && self.arena.inline_owner.contains_key(&idx) {
            if let Some(b) = output.baselines.first {
                self.arena.baseline.insert(idx, b);
            } else {
                self.arena.baseline.remove(&idx);
            }
        }
        if track && display != Display::None {
            let bq = self.arena.queries.entry(idx).or_default();
            bq.queries.push(key, &output);
            if input.run_mode == RunMode::PerformLayout {
                bq.latest_layout = Some(input);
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

    fn get_core_container_style(&self, id: TaffyId) -> &Style {
        if let Some(idx) = SlotIdx::from_taffy(id) {
            &self.nodes.styles[idx.slot()]
        } else {
            &self.nodes.default_style
        }
    }

    fn set_unrounded_layout(&mut self, id: TaffyId, layout: &Layout) {
        if let Some(idx) = SlotIdx::from_taffy(id)
            && self.arena.is_occupied(idx)
        {
            self.arena.unrounded[idx.slot()] = *layout;
        }
    }

    fn compute_child_layout(&mut self, id: TaffyId, input: LayoutInput) -> LayoutOutput {
        let Some(idx) = SlotIdx::from_taffy(id) else {
            return LayoutOutput::HIDDEN;
        };
        self.compute(idx, input, None)
    }
}

impl<M> View<'_, M> {
    fn cached_output(&self, idx: SlotIdx, key: &LayoutInput) -> Option<LayoutOutput> {
        let result = self.arena.caches.get(&idx).and_then(|cache| cache.get(key));
        let count = if result.is_some() {
            &self.arena.cache_hits
        } else {
            &self.arena.cache_misses
        };
        count.set(count.get().saturating_add(1));
        result
    }
}

impl<M> CacheTree for View<'_, M> {
    fn cache_get(&self, id: TaffyId, input: &LayoutInput) -> Option<LayoutOutput> {
        let idx = SlotIdx::from_taffy(id)?;
        let key = LayoutArena::normalize_cache_key(
            self.nodes,
            idx,
            *input,
            self.in_block || self.root == Some(idx),
        );
        self.cached_output(idx, &key)
    }

    fn cache_store(&mut self, id: TaffyId, input: &LayoutInput, output: LayoutOutput) {
        let Some(idx) = SlotIdx::from_taffy(id) else {
            return;
        };
        if self.child_count(id) == 0 && !self.nodes.topo[idx.slot()].is_measured() {
            return;
        }
        let key = LayoutArena::normalize_cache_key(
            self.nodes,
            idx,
            *input,
            self.in_block || self.root == Some(idx),
        );
        if self.arena.is_occupied(idx) {
            self.arena
                .caches
                .entry(idx)
                .or_insert_with(|| Box::new(Cache::new()))
                .store(&key, output);
        }
    }

    fn cache_clear(&mut self, id: TaffyId) {
        let Some(idx) = SlotIdx::from_taffy(id) else {
            return;
        };
        self.arena.clear_cache(idx);
        self.arena.queries.remove(&idx);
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

    fn get_oof_item_style(&self, id: TaffyId) -> &Style {
        self.get_core_container_style(id)
    }

    fn clear_hoisted_children(&mut self, id: TaffyId) {
        let Some(idx) = SlotIdx::from_taffy(id) else {
            return;
        };
        let Some(previous) = self.arena.hoisted.remove(&idx) else {
            return;
        };
        for child in previous {
            if self.arena.containing.get(&child) == Some(&idx) {
                self.arena.containing.remove(&child);
            }
        }
    }

    fn add_hoisted_children(&mut self, id: TaffyId, children: &[TaffyId]) {
        let Some(idx) = SlotIdx::from_taffy(id) else {
            return;
        };
        for &raw_child in children {
            let Some(child) = SlotIdx::from_taffy(raw_child) else {
                continue;
            };
            if self.arena.containing.get(&child) == Some(&idx) {
                continue;
            }
            self.arena.detach_from_containing(child);
            self.arena.containing.insert(child, idx);
            self.arena.hoisted.entry(idx).or_default().push(child);
        }
    }

    fn get_detailed_layout_info(&self, id: TaffyId) -> &DetailedLayoutInfo {
        let Some(idx) = SlotIdx::from_taffy(id) else {
            return &DetailedLayoutInfo::None;
        };
        self.arena
            .details
            .get(&idx)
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

    fn get_block_container_style(&self, id: TaffyId) -> &Style {
        self.get_core_container_style(id)
    }
    fn get_block_child_style(&self, id: TaffyId) -> &Style {
        self.get_core_container_style(id)
    }

    fn compute_block_child_layout(
        &mut self,
        id: TaffyId,
        input: LayoutInput,
        block: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let Some(idx) = SlotIdx::from_taffy(id) else {
            return LayoutOutput::HIDDEN;
        };
        let previous = std::mem::replace(&mut self.in_block, true);
        let output = self.compute(idx, input, block);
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

    fn get_flexbox_container_style(&self, id: TaffyId) -> &Style {
        self.get_core_container_style(id)
    }
    fn get_flexbox_child_style(&self, id: TaffyId) -> &Style {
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

    fn get_grid_container_style(&self, id: TaffyId) -> &Style {
        self.get_core_container_style(id)
    }
    fn get_grid_child_style(&self, id: TaffyId) -> &Style {
        self.get_core_container_style(id)
    }

    fn set_detailed_grid_info(&mut self, id: TaffyId, grid: DetailedGridInfo) {
        if let Some(idx) = SlotIdx::from_taffy(id) {
            self.arena
                .details
                .insert(idx, DetailedLayoutInfo::Grid(Box::new(grid)));
        }
    }
}

impl<M> RoundTree for View<'_, M> {
    fn get_unrounded_layout(&self, id: TaffyId) -> Layout {
        if id == ROUND_PARENT
            && let Some((_, location)) = self.rounding
        {
            Layout {
                location,
                ..Layout::with_order(0)
            }
        } else if let Some(idx) = SlotIdx::from_taffy(id) {
            if self.arena.is_occupied(idx) {
                self.arena.unrounded[idx.slot()]
            } else {
                Layout::with_order(0)
            }
        } else {
            Layout::with_order(0)
        }
    }

    fn set_final_layout(&mut self, id: TaffyId, layout: &Layout) {
        if id == ROUND_PARENT {
            return;
        }
        let Some(idx) = SlotIdx::from_taffy(id) else {
            return;
        };
        let unchanged = self.arena.is_occupied(idx) && self.arena.rounded[idx.slot()] == *layout;
        // A hoisted box can have a new position relative to its scene parent even
        // when the box's layout relative to its containing block stays the same.
        if unchanged && self.arena.hoisted_owner(self.nodes, idx).is_none() {
            return;
        }
        if self.arena.is_occupied(idx) {
            self.arena.rounded[idx.slot()] = *layout;
        }
        self.arena.mark_rounded_change(&self.nodes.topo, idx);
    }

    fn is_out_of_flow(&self, id: TaffyId) -> bool {
        let Some(idx) = SlotIdx::from_taffy(id) else {
            return false;
        };
        let style = &self.nodes.styles[idx.slot()];
        self.rounding.is_none_or(|(root, _)| root != idx)
            && style.position.is_out_of_flow()
            && style.display != Display::None
    }

    fn hoisted_child_count(&self, id: TaffyId) -> usize {
        if id == ROUND_PARENT {
            0
        } else if let Some(idx) = SlotIdx::from_taffy(id) {
            self.arena.hoisted.get(&idx).map_or(0, Vec::len)
        } else {
            0
        }
    }

    fn get_hoisted_child_id(&self, id: TaffyId, index: usize) -> TaffyId {
        SlotIdx::from_taffy(id)
            .and_then(|idx| self.arena.hoisted.get(&idx))
            .and_then(|list| list.get(index))
            .map_or(TaffyId::new(0), |idx| idx.to_taffy())
    }
}

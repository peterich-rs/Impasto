use super::{
    AlignContentKeyword, AlignItems, AlignItemsKeyword, Arc, AvailableSpace, AxisStaticEdge,
    AxisStaticPosition, Baselines, BlockContext, BoxSizing, CacheTree, CalcHandle, CompactLength,
    Contain, DetailedGridInfo, DetailedLayoutInfo, Dimension, Direction, Display, FlexDirection,
    FlexWrap, InlineBoxKey, JustifyContent, Layout, LayoutBlockContainer, LayoutContainingBlock,
    LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree,
    LayoutSpec, LayoutStore, LengthPercentage, LengthPercentageAuto, Line, MaybeResolve, NodeId,
    OofCandidate, OofCandidates, OofPositioningArea, Overflow, Point, Queries, ROUND_PARENT, Rc,
    Rect, RequestedAxis, ResolveOrZero, RoundTree, RunMode, ScrollableOverflow, Size, SizingMode,
    Style, TraversePartialTree, TraverseTree, compute_block_layout, compute_flexbox_layout,
    compute_grid_layout, compute_hidden_layout, compute_oof_layout, compute_root_layout,
    round_layout,
};

mod linear_flex;
mod masonry;

use masonry::compute_masonry_layout;

pub(super) struct View<'a, M> {
    pub(super) store: &'a mut LayoutStore,
    pub(super) measure: &'a mut M,
    pub(super) needs_baseline: bool,
    pub(super) in_block: bool,
    pub(super) root: Option<NodeId>,
    // Taffy's rounding starts at (0, 0). A synthetic parent supplies the
    // same cumulative origin as a full pass, including fractional offsets.
    pub(super) rounding: Option<(NodeId, Point<f32>)>,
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

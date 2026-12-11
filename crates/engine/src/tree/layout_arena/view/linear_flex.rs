use super::{
    AlignContentKeyword, AlignItems, AlignItemsKeyword, AvailableSpace, Baselines, BoxSizing,
    CompactLength, Contain, Dimension, Direction, Display, FlexDirection, FlexWrap, InlineBoxKey,
    JustifyContent, Layout, LayoutInput, LayoutOutput, LayoutPartialTree, LengthPercentage,
    LengthPercentageAuto, Line, OofCandidates, OofPositioningArea, Overflow, Point, Rect,
    RequestedAxis, RunMode, ScrollableOverflow, Size, SizingMode, Style, TraversePartialTree, View,
};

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

impl<M> View<'_, M>
where
    M: FnMut(LayoutInput, Option<usize>, &Style, bool, &[InlineBoxKey]) -> LayoutOutput,
{
    fn linear_basis(
        &mut self,
        child: super::TaffyId,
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

    pub(super) fn compute_linear_flex(
        &mut self,
        idx: super::SlotIdx,
        input: LayoutInput,
    ) -> Option<LayoutOutput> {
        #[cfg(test)]
        if self.arena.force_full_flex {
            return None;
        }
        let id = idx.to_taffy();
        let flex = LinearFlex::prepare(&self.nodes.styles[idx.slot()], input)?;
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
            *item = flex.item(self.get_core_container_style(child))?;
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
            self.arena.linear_flex_root |= self.root == Some(idx);
            self.arena.linear_flex_layouts += 1;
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

    pub(super) fn column_probe_width(
        &self,
        idx: super::SlotIdx,
        input: LayoutInput,
        space: f32,
    ) -> Option<f32> {
        #[cfg(test)]
        if self.arena.force_full_flex {
            return None;
        }
        let id = idx.to_taffy();
        let style = &self.nodes.styles[idx.slot()];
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
            let child = self.get_core_container_style(child);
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
}

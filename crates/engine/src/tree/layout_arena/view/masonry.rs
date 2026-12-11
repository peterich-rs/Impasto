use super::{
    AvailableSpace, AxisStaticEdge, AxisStaticPosition, BoxSizing, CalcHandle, Direction, Display,
    InlineBoxKey, Layout, LayoutContainingBlock, LayoutInput, LayoutOutput, LayoutPartialTree,
    Line, MaybeResolve, OofCandidate, OofCandidates, OofPositioningArea, Point, Rect,
    RequestedAxis, ResolveOrZero, RunMode, ScrollableOverflow, Size, SizingMode, Style,
    TraversePartialTree, View,
};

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

pub(super) fn compute_masonry_layout<M>(
    tree: &mut View<'_, M>,
    id: super::TaffyId,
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

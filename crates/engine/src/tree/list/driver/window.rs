use crate::motion::AnimProp;
use crate::tree::{NodeId, Tree};

use super::super::prefix::PrefixHeights;
use super::super::window::{HEIGHT_EPS, WindowRange, window_covers};
use super::{ListAlign, ListAxis, ListDriver, PendingScrollToIndex, SCROLL_TO_PASSES};

impl ListDriver {
    pub(super) fn cols(&self) -> usize {
        usize::from(self.layout.columns.get())
    }

    pub(super) fn has_row_prefix(&self) -> bool {
        self.cols() > 1 || self.layout.main_gap > 0.0
    }

    pub(super) fn item_cross(&self, index: usize, cross: f32) -> f32 {
        let cols = self.cols();
        let cell_cross = self.cell_cross(cross);
        let span = usize::from(self.plan.item_span(index).max(1)).min(cols);
        let span_f = f32::from(u16::try_from(span).unwrap_or(u16::MAX));
        span_f * cell_cross + (span_f - 1.0) * self.layout.cross_gap
    }

    pub(super) fn item_main_size(&self, index: usize) -> f32 {
        if let Some(p) = self.plan.placement(index, &self.prefix) {
            return p.main_extent;
        }
        if !self.has_row_prefix() {
            return self.prefix.height_at(index);
        }
        let row = index / self.cols();
        self.row_prefix.height_at(row) - self.row_gap_after(row)
    }

    pub(super) fn row_slot_extent(&self, index: usize) -> f32 {
        if self.plan.uses_masonry() {
            self.prefix.height_at(index)
        } else if self.plan.uses_span_grid() {
            self.plan.placement(index, &self.prefix).map_or_else(
                || self.prefix.height_at(index),
                |p| p.main_extent + self.layout.main_gap,
            )
        } else if !self.has_row_prefix() {
            self.prefix.height_at(index)
        } else {
            self.row_prefix.height_at(index / self.cols())
        }
    }

    pub(super) fn item_main_start(&self, index: usize) -> f32 {
        if let Some(p) = self.plan.placement(index, &self.prefix) {
            return p.main_start;
        }
        let cols = self.cols();
        if !self.has_row_prefix() {
            return self.prefix.item_start(index);
        }
        self.row_prefix.item_start(index / cols)
    }

    pub(super) fn items_total_extent(&self) -> f32 {
        if let Some(total) = self.plan.total_extent() {
            return total;
        }
        if self.has_row_prefix() {
            return self.row_prefix.total();
        }
        self.prefix.total()
    }

    pub(super) fn window_prefix(&self) -> &PrefixHeights {
        if let Some(prefix) = self.plan.span_row_prefix() {
            return prefix;
        }
        if !self.has_row_prefix() {
            &self.prefix
        } else {
            &self.row_prefix
        }
    }

    pub(super) fn row_window(&self, range: WindowRange) -> WindowRange {
        if let Some(row_range) = self.plan.span_row_window(range) {
            return row_range;
        }
        let cols = self.cols();
        let count = self.row_prefix.len();
        WindowRange {
            start: (range.start / cols).min(count),
            end: range.end.div_ceil(cols).min(count),
            ..range
        }
    }

    pub(super) fn covers(&self, offset: f32, view: f32) -> bool {
        let items_offset = self.logical_items_offset(offset, view);
        if self.plan.uses_masonry() {
            return self.plan.masonry_covers(self.range, items_offset, view);
        }
        if let Some(row_prefix) = self.plan.span_row_prefix() {
            return window_covers(row_prefix, self.row_window(self.range), items_offset, view);
        }
        if !self.has_row_prefix() {
            window_covers(&self.prefix, self.range, items_offset, view)
        } else {
            window_covers(
                &self.row_prefix,
                self.row_window(self.range),
                items_offset,
                view,
            )
        }
    }

    pub(super) fn item_at_offset(&self, offset: f32) -> usize {
        if let Some(index) = self.plan.item_at_offset(offset) {
            return index;
        }
        self.window_prefix().find_index(offset) * self.cols()
    }

    pub(super) fn row_gap_after(&self, row: usize) -> f32 {
        if row + 1 < self.prefix.len().div_ceil(self.cols()) {
            self.layout.main_gap
        } else {
            0.0
        }
    }

    pub(super) fn row_extent(&self, row: usize) -> f32 {
        row_extent_at(&self.prefix, self.cols(), self.layout.main_gap, row)
    }

    pub(super) fn total_extent(&self) -> f32 {
        self.layout.header_extent
            + self.items_total_extent()
            + self.empty_extent
            + self.layout.footer_extent
    }

    pub(super) fn logical_items_offset(&self, offset: f32, view: f32) -> f32 {
        let max_scroll = (self.total_extent() - view).max(0.0);
        let logical = if self.mirror_main() {
            (max_scroll - offset).clamp(0.0, max_scroll)
        } else {
            offset.max(0.0)
        };
        (logical - self.layout.header_extent).max(0.0)
    }

    pub fn offset_for_index(&self, index: usize, align: ListAlign, viewport: f32) -> Option<f32> {
        if index >= self.prefix.len() || !viewport.is_finite() || viewport <= 0.0 {
            return None;
        }
        let start = self.layout.header_extent + self.item_main_start(index);
        let size = self.item_main_size(index);
        let factor = match align {
            ListAlign::Start => 0.0,
            ListAlign::Center => 0.5,
            ListAlign::End => 1.0,
        };
        let max_scroll = (self.total_extent() - viewport).max(0.0);
        let logical = (start - (viewport - size) * factor).clamp(0.0, max_scroll);
        if self.mirror_main() {
            Some((max_scroll - logical).clamp(0.0, max_scroll))
        } else {
            Some(logical)
        }
    }

    pub fn snap_target(&self, tree: &Tree, prop: AnimProp) -> Option<f32> {
        let align = self.layout.snap_to_item?;
        if self.len == 0
            || !matches!(
                (self.axis, prop),
                (ListAxis::Vertical, AnimProp::ScrollY) | (ListAxis::Horizontal, AnimProp::ScrollX)
            )
        {
            return None;
        }
        let (_, main, _, offset) = self.sample(tree)?;
        let max_scroll = (self.total_extent() - main).max(0.0);
        let logical = self.logical_offset(offset, main).clamp(0.0, max_scroll);
        let ref_pos = match align {
            ListAlign::Start => logical - self.layout.header_extent,
            ListAlign::Center => logical + main * 0.5 - self.layout.header_extent,
            ListAlign::End => logical + main - self.layout.header_extent,
        };
        let len = self.len as usize;
        let base = self.item_at_offset(ref_pos.max(0.0)).min(len - 1);
        let radius = self.cols().saturating_mul(2);
        let start = base.saturating_sub(radius);
        let end = (base + radius).min(len - 1);
        let mut best: Option<(f32, f32)> = None;
        for cand in start..=end {
            let Some(cand_offset) = self.offset_for_index(cand, align, main) else {
                continue;
            };
            let dist = (cand_offset - offset).abs();
            if best.is_none_or(|(_, best_dist)| dist < best_dist) {
                best = Some((cand_offset, dist));
            }
        }
        best.map(|(target, _)| target)
    }

    pub(super) fn anchor(&self, offset: f32) -> Option<(usize, f32)> {
        // Resting at the top edge of a normal list stays pinned to the top across
        // prepends and live reorders instead of chasing the old first item down.
        if !self.layout.inverted && offset <= HEIGHT_EPS {
            return None;
        }
        let items_offset = self.logical_offset(offset, self.placed_h) - self.layout.header_extent;
        if !(0.0..self.items_total_extent()).contains(&items_offset) {
            return None;
        }
        let index = self
            .item_at_offset(items_offset)
            .min((self.len as usize).checked_sub(1)?);
        Some((index, items_offset - self.anchor_start(index)))
    }

    pub(super) fn anchored_offset(&self, index: usize, inside: f32) -> f32 {
        let offset = self.anchor_start(index)
            + inside.clamp(0.0, (self.row_slot_extent(index) - HEIGHT_EPS).max(0.0));
        self.logical_offset(self.layout.header_extent + offset, self.placed_h)
    }

    // The reflection converts between physical and logical offsets in either direction.
    pub(super) fn logical_offset(&self, offset: f32, viewport: f32) -> f32 {
        if self.mirror_main() {
            (self.total_extent() - viewport).max(0.0) - offset
        } else {
            offset
        }
    }

    pub(super) fn sticky_start(&self, index: usize) -> f32 {
        self.layout.header_extent + self.item_main_start(index)
    }

    pub(super) fn anchor_start(&self, index: usize) -> f32 {
        self.item_main_start(index)
    }

    pub fn scroll_to_index(
        &mut self,
        tree: &mut Tree,
        viewport: NodeId,
        index: usize,
        align: ListAlign,
        animated: bool,
    ) -> bool {
        let (Ok(view), Ok(offset)) = (tree.rect(viewport), tree.scroll_offset(viewport)) else {
            return false;
        };
        let (main, _) = self.axis.dimensions(view.w, view.h);
        let Some(target) = self.offset_for_index(index, align, main) else {
            return false;
        };
        let (_, cross) = self.axis.dimensions(offset.0, offset.1);
        let (x, y) = self.axis.dimensions(target, cross);
        let accepted = if animated {
            tree.scroll_to(viewport, x, y, crate::motion::ScrollMotion::DefaultSpring)
        } else {
            tree.set_scroll_offset(viewport, x, y)
        };
        if accepted.is_ok() {
            self.pending_scroll_to = Some(PendingScrollToIndex {
                index: crate::cast::u32_from_usize(index),
                align,
                animated,
                passes_left: SCROLL_TO_PASSES,
            });
        }
        accepted.is_ok()
    }

    pub(super) fn sample(&self, tree: &Tree) -> Option<(NodeId, f32, f32, f32)> {
        let viewport = self.nodes.viewport?;
        let view = tree.rect(viewport).ok()?;
        let (main, cross) = self.axis.dimensions(view.w, view.h);
        let (x, y) = tree.scroll_offset(viewport).ok()?;
        (main > 0.0
            && cross > 0.0
            && tree
                .store
                .root
                .is_some_and(|root| tree.store.nodes.contains(root, viewport)))
        .then_some((viewport, main, cross, self.axis.dimensions(x, y).0))
    }

    pub(super) fn sticky_at(&self, offset: f32, view: f32) -> (Option<u32>, Option<f32>) {
        if self.nodes.pin.is_none() {
            return (None, None);
        }
        let offset = self.logical_offset(offset, view);
        let index = self.sticky.partition_point(|&index| {
            index < self.len && self.sticky_start(index as usize) <= offset
        });
        (
            index.checked_sub(1).map(|i| self.sticky[i]),
            self.sticky
                .get(index)
                .filter(|&&i| i < self.len)
                .map(|&i| self.sticky_start(i as usize)),
        )
    }

    pub(super) fn rebuild_prefix(&mut self) {
        let estimate = self.estimate * self.scale;
        let count = self.len as usize;
        self.prefix.rebuild_estimated(
            count,
            estimate,
            self.sizes
                .iter()
                .map(|(&index, &extent)| (index as usize, extent)),
        );
        self.plan.rebuild(
            self.cols(),
            self.layout.main_gap,
            self.layout.mode,
            &self.prefix,
        );
        if self.has_row_prefix() && !self.plan.uses_masonry() && !self.plan.uses_span_grid() {
            let cols = self.cols();
            let gap = self.layout.main_gap;
            let rows = count.div_ceil(cols);
            let prefix = &self.prefix;
            if prefix.is_uniform() {
                self.row_prefix
                    .reset_estimate_with_gap(rows, estimate + gap, gap);
            } else {
                self.row_prefix
                    .rebuild_from((0..rows).map(|row| row_extent_at(prefix, cols, gap, row)));
            }
        }
    }

    pub(super) fn mirror_main(&self) -> bool {
        self.layout.inverted ^ (self.axis == ListAxis::Horizontal && self.layout.rtl)
    }

    pub(super) fn item_physical_main_start(&self, index: usize, total: f32) -> f32 {
        let start = self.sticky_start(index);
        if self.mirror_main() {
            let extent = self
                .sizes
                .get(&crate::cast::u32_from_usize(index))
                .copied()
                .unwrap_or_else(|| self.item_main_size(index));
            total - start - extent
        } else {
            start
        }
    }
}

pub(super) fn row_extent_at(prefix: &PrefixHeights, cols: usize, main_gap: f32, row: usize) -> f32 {
    let start = row * cols;
    let total_rows = prefix.len().div_ceil(cols);
    let end = (start + cols).min(prefix.len());
    let gap = if row + 1 < total_rows { main_gap } else { 0.0 };
    (start..end)
        .map(|i| prefix.height_at(i))
        .fold(0.0, f32::max)
        + gap
}

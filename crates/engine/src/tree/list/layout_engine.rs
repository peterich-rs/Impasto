//! Layout plan for Linear, Uniform Grid, SpanGrid, and Masonry list modes.

use super::driver::ListLayoutMode;
use super::prefix::PrefixHeights;
use super::window::WindowRange;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ItemPlacement {
    pub col: u16,
    pub span: u16,
    pub main_start: f32,
    pub main_extent: f32,
}

#[derive(Default)]
pub(super) struct LayoutPlan {
    cols: usize,
    main_gap: f32,
    mode: ListLayoutMode,
    spans: Vec<u16>,
    // SpanGrid
    row_starts: Vec<u32>,
    item_row: Vec<u32>,
    item_col: Vec<u16>,
    item_span: Vec<u16>,
    row_prefix: PrefixHeights,
    // Masonry
    masonry_col: Vec<u16>,
    masonry_span: Vec<u16>,
    masonry_start: Vec<f32>,
    masonry_extent: Vec<f32>,
    max_prefix_end: Vec<f32>,
    min_suffix_start: Vec<f32>,
    masonry_total: f32,
}

impl LayoutPlan {
    pub(super) fn uses_masonry(&self) -> bool {
        self.cols > 1 && self.mode == ListLayoutMode::Masonry
    }

    pub(super) fn uses_span_grid(&self) -> bool {
        self.cols > 1 && self.mode != ListLayoutMode::Masonry && !self.spans.is_empty()
    }

    pub(super) fn spans(&self) -> &[u16] {
        &self.spans
    }

    pub(super) fn set_spans(&mut self, spans: Vec<u16>) -> bool {
        if self.spans == spans {
            return false;
        }
        self.spans = spans;
        true
    }

    pub(super) fn splice_spans(&mut self, at: u32, removed: u32, added: Vec<u16>, new_len: usize) {
        if self.spans.is_empty() && added.iter().all(|&s| s <= 1) {
            return;
        }
        if self.spans.is_empty() {
            let prev_len = new_len
                .saturating_add(removed as usize)
                .saturating_sub(added.len());
            self.spans.resize(prev_len, 1);
        }
        let at = (at as usize).min(self.spans.len());
        let end = (at + removed as usize).min(self.spans.len());
        self.spans.splice(at..end, added);
        self.spans.resize(new_len, 1);
    }

    pub(super) fn set_span_at(&mut self, index: u32, span: u16, len: usize) -> bool {
        if self.spans.is_empty() && span <= 1 {
            return false;
        }
        if self.spans.is_empty() {
            self.spans.resize(len, 1);
        }
        let Some(slot) = self.spans.get_mut(index as usize) else {
            return false;
        };
        if *slot == span {
            return false;
        }
        *slot = span;
        true
    }

    pub(super) fn move_span(&mut self, from: u32, to: u32) {
        if (from as usize) < self.spans.len() && (to as usize) < self.spans.len() {
            let moved = self.spans.remove(from as usize);
            self.spans.insert(to as usize, moved);
        }
    }

    pub(super) fn remap_spans_on_diff(
        &mut self,
        at: Option<(u32, u32, u32, u32)>,
        map_indices: Option<&[u32]>,
        move_pair: Option<(u32, u32)>,
    ) {
        if self.spans.is_empty() {
            return;
        }
        if let Some((at, removed, added, new_len)) = at {
            let mut next = Vec::with_capacity(new_len as usize);
            let at = (at as usize).min(self.spans.len());
            next.extend_from_slice(&self.spans[..at]);
            next.resize(at + added as usize, 1);
            let tail = (at + removed as usize).min(self.spans.len());
            next.extend_from_slice(&self.spans[tail..]);
            next.resize(new_len as usize, 1);
            self.spans = next;
        } else if let Some(old_indices) = map_indices {
            self.spans = old_indices
                .iter()
                .map(|&old| self.spans.get(old as usize).copied().unwrap_or(1))
                .collect();
        } else if let Some((from, to)) = move_pair
            && (from as usize) < self.spans.len()
            && (to as usize) < self.spans.len()
        {
            let moved = self.spans.remove(from as usize);
            self.spans.insert(to as usize, moved);
        }
    }

    pub(super) fn rebuild(
        &mut self,
        cols: usize,
        main_gap: f32,
        mode: ListLayoutMode,
        prefix: &PrefixHeights,
    ) {
        self.cols = cols;
        self.main_gap = main_gap;
        self.mode = mode;
        if self.uses_masonry() {
            self.rebuild_masonry(prefix);
            self.row_starts.clear();
            self.item_row.clear();
            self.item_col.clear();
            self.item_span.clear();
        } else if self.uses_span_grid() {
            self.rebuild_span_grid(prefix);
            self.masonry_col.clear();
            self.masonry_span.clear();
            self.masonry_start.clear();
            self.masonry_extent.clear();
            self.max_prefix_end.clear();
            self.min_suffix_start.clear();
            self.masonry_total = 0.0;
        } else {
            self.row_starts.clear();
            self.item_row.clear();
            self.item_col.clear();
            self.item_span.clear();
            self.masonry_col.clear();
            self.masonry_span.clear();
            self.masonry_start.clear();
            self.masonry_extent.clear();
            self.max_prefix_end.clear();
            self.min_suffix_start.clear();
            self.masonry_total = 0.0;
        }
    }

    fn rebuild_span_grid(&mut self, prefix: &PrefixHeights) {
        let len = prefix.len();
        self.row_starts.clear();
        self.item_row.clear();
        self.item_col.clear();
        self.item_span.clear();
        self.item_row.reserve(len);
        self.item_col.reserve(len);
        self.item_span.reserve(len);

        let cols = self.cols;
        let max_span = u16::try_from(cols).unwrap_or(u16::MAX);
        let mut col = 0usize;
        let mut row = 0u32;
        if len > 0 {
            self.row_starts.push(0);
        }
        for i in 0..len {
            let span = self.spans.get(i).copied().unwrap_or(1).clamp(1, max_span) as usize;
            if col > 0 && col + span > cols {
                self.row_starts.push(crate::cast::u32_from_usize(i));
                row += 1;
                col = 0;
            }
            self.item_row.push(row);
            self.item_col.push(u16::try_from(col).unwrap_or(u16::MAX));
            self.item_span.push(u16::try_from(span).unwrap_or(u16::MAX));
            col += span;
            if col >= cols && i + 1 < len {
                self.row_starts.push(crate::cast::u32_from_usize(i + 1));
                row += 1;
                col = 0;
            }
        }
        self.row_starts.push(crate::cast::u32_from_usize(len));
        let rows = self.row_starts.len().saturating_sub(1);
        let gap = self.main_gap;
        let starts = &self.row_starts;
        self.row_prefix.rebuild_from((0..rows).map(|r| {
            let s = starts[r] as usize;
            let e = starts[r + 1] as usize;
            let max_h = (s..e).map(|idx| prefix.height_at(idx)).fold(0.0, f32::max);
            let row_gap = if r + 1 < rows { gap } else { 0.0 };
            max_h + row_gap
        }));
    }

    fn rebuild_masonry(&mut self, prefix: &PrefixHeights) {
        let len = prefix.len();
        self.masonry_col.clear();
        self.masonry_span.clear();
        self.masonry_start.clear();
        self.masonry_extent.clear();
        self.max_prefix_end.clear();
        self.min_suffix_start.clear();
        self.masonry_col.reserve(len);
        self.masonry_span.reserve(len);
        self.masonry_start.reserve(len);
        self.masonry_extent.reserve(len);
        self.max_prefix_end.reserve(len);
        self.min_suffix_start.resize(len, 0.0);

        let cols = self.cols;
        let max_span = u16::try_from(cols).unwrap_or(u16::MAX);
        let mut col_heights = vec![0.0f32; cols];
        let mut running_max = 0.0f32;
        for i in 0..len {
            let span = self.spans.get(i).copied().unwrap_or(1).clamp(1, max_span) as usize;
            let ext = prefix.height_at(i);
            let (best_col, base_y) = if span == cols {
                let y = col_heights.iter().copied().fold(0.0f32, f32::max);
                (0usize, y)
            } else {
                let mut best_c = 0usize;
                let mut best_y = f32::INFINITY;
                for c in 0..=cols - span {
                    let y = col_heights[c..c + span]
                        .iter()
                        .copied()
                        .fold(0.0f32, f32::max);
                    if y < best_y {
                        best_y = y;
                        best_c = c;
                    }
                }
                (best_c, best_y)
            };
            let start = if base_y > 0.0 {
                base_y + self.main_gap
            } else {
                0.0
            };
            let end = start + ext;
            for h in &mut col_heights[best_col..best_col + span] {
                *h = end;
            }
            running_max = running_max.max(end);
            self.masonry_col
                .push(u16::try_from(best_col).unwrap_or(u16::MAX));
            self.masonry_span
                .push(u16::try_from(span).unwrap_or(u16::MAX));
            self.masonry_start.push(start);
            self.masonry_extent.push(ext);
            self.max_prefix_end.push(running_max);
        }
        let mut running_min = f32::INFINITY;
        for i in (0..len).rev() {
            running_min = running_min.min(self.masonry_start[i]);
            self.min_suffix_start[i] = running_min;
        }
        self.masonry_total = col_heights.into_iter().fold(0.0f32, f32::max);
    }

    pub(super) fn on_item_measured(&mut self, index: usize, prefix: &PrefixHeights) {
        if self.uses_masonry() {
            self.rebuild_masonry(prefix);
        } else if self.uses_span_grid()
            && let Some(&row) = self.item_row.get(index)
        {
            let r = row as usize;
            let rows = self.row_prefix.len();
            let s = self.row_starts[r] as usize;
            let e = self.row_starts[r + 1] as usize;
            let max_h = (s..e).map(|idx| prefix.height_at(idx)).fold(0.0, f32::max);
            let gap = if r + 1 < rows { self.main_gap } else { 0.0 };
            let next = max_h + gap;
            let prev = self.row_prefix.height_at(r);
            if (next - prev).abs() > f32::EPSILON {
                self.row_prefix.add(r, next - prev);
            }
        }
    }

    pub(super) fn total_extent(&self) -> Option<f32> {
        if self.uses_masonry() {
            Some(self.masonry_total)
        } else if self.uses_span_grid() {
            Some(self.row_prefix.total())
        } else {
            None
        }
    }

    pub(super) fn item_span(&self, index: usize) -> u16 {
        if self.uses_masonry() {
            self.masonry_span.get(index).copied().unwrap_or(1)
        } else if self.uses_span_grid() {
            self.item_span.get(index).copied().unwrap_or(1)
        } else {
            1
        }
    }

    pub(super) fn item_has_next_row(&self, index: usize) -> bool {
        self.uses_span_grid()
            && self
                .item_row
                .get(index)
                .is_some_and(|&r| (r as usize) + 1 < self.row_prefix.len())
    }

    pub(super) fn placement(&self, index: usize, prefix: &PrefixHeights) -> Option<ItemPlacement> {
        if self.uses_masonry() {
            Some(ItemPlacement {
                col: *self.masonry_col.get(index)?,
                span: *self.masonry_span.get(index)?,
                main_start: *self.masonry_start.get(index)?,
                main_extent: *self.masonry_extent.get(index)?,
            })
        } else if self.uses_span_grid() {
            let row = *self.item_row.get(index)? as usize;
            let rows = self.row_prefix.len();
            let gap = if row + 1 < rows { self.main_gap } else { 0.0 };
            Some(ItemPlacement {
                col: *self.item_col.get(index)?,
                span: *self.item_span.get(index)?,
                main_start: self.row_prefix.item_start(row),
                main_extent: (self.row_prefix.height_at(row) - gap).max(prefix.height_at(index)),
            })
        } else {
            None
        }
    }

    pub(super) fn item_at_offset(&self, offset: f32) -> Option<usize> {
        if self.uses_masonry() {
            if self.masonry_start.is_empty() {
                return Some(0);
            }
            let idx = self.max_prefix_end.partition_point(|&end| end <= offset);
            Some(idx.min(self.masonry_start.len() - 1))
        } else if self.uses_span_grid() {
            let row = self.row_prefix.find_index(offset);
            Some(self.row_starts.get(row).copied().unwrap_or(0) as usize)
        } else {
            None
        }
    }

    pub(super) fn span_row_prefix(&self) -> Option<&PrefixHeights> {
        self.uses_span_grid().then_some(&self.row_prefix)
    }

    pub(super) fn span_row_window(&self, item_range: WindowRange) -> Option<WindowRange> {
        if !self.uses_span_grid() {
            return None;
        }
        let rows = self.row_prefix.len();
        if rows == 0 || self.item_row.is_empty() {
            return Some(WindowRange::EMPTY);
        }
        let start_row = self
            .item_row
            .get(item_range.start)
            .copied()
            .unwrap_or(crate::cast::u32_from_usize(rows)) as usize;
        let end_row = if item_range.end == 0 {
            0
        } else {
            let last = (item_range.end - 1).min(self.item_row.len() - 1);
            self.item_row[last] as usize + 1
        };
        Some(WindowRange {
            start: start_row.min(rows),
            end: end_row.min(rows),
            ..item_range
        })
    }

    pub(super) fn span_row_to_item_range(&self, row_range: WindowRange) -> WindowRange {
        let rows = self.row_prefix.len();
        if rows == 0 || self.row_starts.is_empty() {
            return WindowRange::EMPTY;
        }
        let start = self.row_starts[row_range.start.min(rows)] as usize;
        let end = self.row_starts[row_range.end.min(rows)] as usize;
        WindowRange {
            start,
            end,
            top: row_range.top,
            bottom: row_range.bottom,
        }
    }

    pub(super) fn masonry_window_range(
        &self,
        item_offset: f32,
        item_view: f32,
        overscan: usize,
        far: Option<f32>,
    ) -> WindowRange {
        let len = self.masonry_start.len();
        if len == 0 {
            return WindowRange::EMPTY;
        }
        let view = item_view.max(0.0);
        let mut win_start = item_offset.max(0.0);
        let mut win_end = win_start + view;
        if let Some(fling) = far.filter(|v| v.is_finite()) {
            let cap = super::window::FLING_VIEW_FACTOR * view;
            win_start = win_start.min(fling).max(0.0);
            win_end = win_end.max(fling);
            if win_end - win_start > cap {
                if fling >= item_offset {
                    win_start = item_offset.max(0.0);
                    win_end = win_start + cap;
                } else {
                    win_end = item_offset.max(0.0) + view;
                    win_start = (win_end - cap).max(0.0);
                }
            }
        }
        let raw_start = self.max_prefix_end.partition_point(|&end| end <= win_start);
        let raw_end = self.min_suffix_start.partition_point(|&s| s < win_end);
        let pad = overscan.saturating_mul(self.cols);
        let start = raw_start.saturating_sub(pad).min(len);
        let end = raw_end.saturating_add(pad).min(len);
        let top = if start == 0 {
            0.0
        } else {
            self.min_suffix_start[start]
        };
        let bottom = if end >= len {
            0.0
        } else {
            (self.masonry_total - self.max_prefix_end[end - 1]).max(0.0)
        };
        WindowRange {
            start,
            end: end.max(start),
            top,
            bottom,
        }
    }

    pub(super) fn masonry_covers(&self, range: WindowRange, items_offset: f32, view: f32) -> bool {
        if range.end <= range.start || self.masonry_start.is_empty() {
            return false;
        }
        let len = self.masonry_start.len();
        let top = if range.start == 0 {
            0.0
        } else {
            self.max_prefix_end[range.start - 1]
        };
        let bottom = if range.end >= len {
            self.masonry_total
        } else {
            self.min_suffix_start[range.end]
        };
        let slack = (view * 0.25).min(((bottom - top - view).max(0.0)) * 0.5);
        items_offset >= top + slack && items_offset + view <= bottom - slack
    }

    pub(super) fn masonry_mounted_bounds(&self, range: WindowRange) -> (f32, f32) {
        let len = self.masonry_start.len();
        if len == 0 || range.end <= range.start {
            return (0.0, 0.0);
        }
        let top = if range.start == 0 {
            0.0
        } else {
            self.max_prefix_end[range.start - 1]
        };
        let bottom = if range.end >= len {
            self.masonry_total
        } else {
            self.min_suffix_start[range.end]
        };
        (top, bottom)
    }
}

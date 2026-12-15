use rustc_hash::FxHashSet;

use crate::motion::ScrollPhase;
use crate::tree::compositor_motion::{ListCompositorLink, ListCompositorWindow};
use crate::tree::{NodeId, Tree};

use super::super::window::{HEIGHT_EPS, thumb_offset, window_range_for_offset};
use super::{ListAxis, ListDriver, ListViewabilityUpdate};

impl ListDriver {
    pub(super) fn visible_range_at(&self, offset: f32, main: f32) -> std::ops::Range<u32> {
        if self.len == 0 {
            return 0..0;
        }
        let logical = self.logical_offset(offset, main).max(0.0);
        let item_offset = (logical - self.layout.header_extent).max(0.0);
        let item_view = (logical + main - self.layout.header_extent).clamp(0.0, main);
        if item_view <= 0.0 {
            return 0..0;
        }
        if self.plan.uses_masonry() {
            let visible = self
                .plan
                .masonry_window_range(item_offset, item_view, 0, None);
            return crate::cast::u32_from_usize(visible.start)
                ..crate::cast::u32_from_usize(visible.end);
        }
        let visible =
            window_range_for_offset(self.window_prefix(), item_offset, item_view, 0, None);
        if self.plan.uses_span_grid() {
            let items = self.plan.span_row_to_item_range(visible);
            return crate::cast::u32_from_usize(items.start)
                ..crate::cast::u32_from_usize(items.end);
        }
        let cols = self.cols();
        let start = crate::cast::u32_from_usize((visible.start * cols).min(self.len as usize));
        let end = crate::cast::u32_from_usize((visible.end * cols).min(self.len as usize));
        start..end
    }

    pub fn visible_range(&self, tree: &Tree) -> Option<std::ops::Range<u32>> {
        let (_, main, _, offset) = self.sample(tree)?;
        Some(self.visible_range_at(offset, main))
    }

    pub(super) fn item_logical_span(&self, index: usize) -> (f32, f32) {
        let start = self.sticky_start(index);
        let extent = self
            .sizes
            .get(&crate::cast::u32_from_usize(index))
            .copied()
            .unwrap_or_else(|| self.item_main_size(index));
        (start, start + extent)
    }

    pub(super) fn update_viewability(
        &mut self,
        tree: &Tree,
        viewport: NodeId,
        offset: f32,
        main: f32,
        visible: &std::ops::Range<u32>,
        delta: f32,
    ) -> Option<ListViewabilityUpdate> {
        let cfg = self.viewability?;
        if delta.abs() > HEIGHT_EPS || tree.scroll_phase(viewport).ok() != Some(ScrollPhase::Idle) {
            self.has_interacted = true;
        }
        let now_ms = tree.motion.clock_ms;
        let mut qualifying = FxHashSet::default();
        if !cfg.wait_for_interaction || self.has_interacted {
            let logical = self.logical_offset(offset, main).max(0.0);
            let view_end = logical + main;
            let threshold = cfg.item_visible_percent_threshold.clamp(0.0, 100.0);
            for idx in visible.clone() {
                let (start, end) = self.item_logical_span(idx as usize);
                let overlap = (end.min(view_end) - start.max(logical)).max(0.0);
                let extent = (end - start).max(HEIGHT_EPS);
                let pct = (overlap / extent) * 100.0;
                let ok = if threshold <= 0.0 {
                    overlap > 0.0
                } else {
                    pct + 1e-3 >= threshold
                };
                if ok {
                    qualifying.insert(idx);
                }
            }
        }
        let mut entered = Vec::new();
        let mut exited = std::mem::take(&mut self.pending_viewability_exits);
        self.viewable_pending
            .retain(|idx, _| qualifying.contains(idx));
        self.viewable_confirmed.retain(|&idx| {
            if qualifying.contains(&idx) {
                true
            } else {
                exited.push(idx);
                false
            }
        });
        for &idx in &qualifying {
            if self.viewable_confirmed.contains(&idx) {
                continue;
            }
            if cfg.minimum_view_time_ms <= 0.0 {
                self.viewable_confirmed.insert(idx);
                entered.push(idx);
            } else {
                let entered_at = *self.viewable_pending.entry(idx).or_insert(now_ms);
                if now_ms - entered_at >= cfg.minimum_view_time_ms {
                    self.viewable_pending.remove(&idx);
                    self.viewable_confirmed.insert(idx);
                    entered.push(idx);
                }
            }
        }
        if entered.is_empty() && exited.is_empty() {
            return None;
        }
        entered.sort_unstable();
        exited.sort_unstable();
        exited.dedup();
        let mut viewable: Vec<u32> = self.viewable_confirmed.iter().copied().collect();
        viewable.sort_unstable();
        Some(ListViewabilityUpdate {
            viewable,
            entered,
            exited,
        })
    }

    pub fn next_wake_ms(&self) -> Option<f64> {
        let cfg = self.viewability?;
        if cfg.minimum_view_time_ms <= 0.0 || self.viewable_pending.is_empty() {
            return None;
        }
        self.viewable_pending
            .values()
            .map(|&entered_at| entered_at + cfg.minimum_view_time_ms)
            .min_by(f64::total_cmp)
    }

    pub(super) fn viewability_bounds(
        &self,
        offset: f32,
        view: f32,
        max_scroll: f32,
    ) -> Option<[f32; 2]> {
        let cfg = self.viewability?;
        if cfg.wait_for_interaction && !self.has_interacted {
            return None;
        }
        let logical = self.logical_offset(offset, view).max(0.0);
        let threshold = cfg.item_visible_percent_threshold.clamp(0.0, 100.0);
        let mut low = f32::NEG_INFINITY;
        let mut high = f32::INFINITY;
        for index in self.range.start..self.range.end {
            let (s, e) = self.item_logical_span(index);
            let extent = (e - s).max(HEIGHT_EPS);
            let req = if threshold <= 0.0 {
                0.0
            } else {
                (extent * (threshold / 100.0)).min(view)
            };
            for boundary in [s + req - view, e - req] {
                if boundary < logical - HEIGHT_EPS {
                    low = low.max(boundary);
                } else if boundary > logical + HEIGHT_EPS {
                    high = high.min(boundary);
                }
            }
        }
        let (phys_low, phys_high) = if self.mirror_main() {
            (max_scroll - high, max_scroll - low)
        } else {
            (low, high)
        };
        if phys_low <= offset && offset < phys_high {
            Some([phys_low, phys_high])
        } else {
            None
        }
    }

    pub(in crate::tree::list) fn wants_frame(&self, tree: &Tree) -> bool {
        let viewability_due = self.viewability.is_some_and(|cfg| {
            cfg.minimum_view_time_ms > 0.0
                && self
                    .viewable_pending
                    .values()
                    .any(|&entered| tree.motion.clock_ms - entered >= cfg.minimum_view_time_ms)
        });
        (self.force || self.pending_measure || !self.dying_slots.is_empty() || viewability_due)
            && self.sample(tree).is_some()
    }

    pub(in crate::tree::list) fn compositor_window(
        &self,
        tree: &Tree,
    ) -> Option<ListCompositorWindow> {
        let (_, view, _, offset) = self.sample(tree)?;
        if self.blocked || !self.dying_slots.is_empty() || !tree.motion_active() {
            return None;
        }
        let total = self.total_extent();
        for index in self.range.start..self.range.end {
            let slot = self.by_index.get(&crate::cast::u32_from_usize(index))?;
            let (_, node) = self.slots[*slot as usize].bound()?;
            let rect = tree.node(node).ok()?;
            let (phys_pos, _) = self.axis.dimensions(rect.x(), rect.y());
            let (main_size, _) = self.axis.dimensions(rect.w(), rect.h());
            if !tree.is_cell_ready(node)
                || main_size <= 0.0
                || (phys_pos - self.item_physical_main_start(index, total)).abs() > HEIGHT_EPS
            {
                return None;
            }
        }
        let (pin, next_start) = self.sticky_at(offset, view);
        if self.pin.rendered != pin
            || pin.is_some() && !self.pin.node.is_some_and(|id| tree.is_cell_ready(id))
        {
            return None;
        }
        let (top, bottom) = if self.plan.uses_masonry() {
            let (m_top, m_bottom) = self.plan.masonry_mounted_bounds(self.range);
            (
                if self.range.start == 0 {
                    0.0
                } else {
                    self.layout.header_extent + m_top
                },
                if self.range.end == self.len as usize {
                    total
                } else {
                    self.layout.header_extent + m_bottom
                },
            )
        } else {
            let top = if self.range.start == 0 {
                0.0
            } else {
                self.sticky_start(self.range.start)
            };
            let bottom = if self.range.end == self.len as usize {
                total
            } else {
                self.sticky_start(self.range.end) - self.layout.main_gap
            };
            (top, bottom)
        };
        let low = pin.map_or(top, |index| top.max(self.sticky_start(index as usize)));
        let high = next_start.map_or(bottom - view, |start| (bottom - view).min(start));
        let mirror = self.mirror_main();
        let max_scroll = (total - view).max(0.0);
        let (phys_low, phys_high) = if mirror {
            (max_scroll - high, max_scroll - low)
        } else {
            (low, high)
        };
        if phys_high < phys_low || offset + HEIGHT_EPS < phys_low || offset - HEIGHT_EPS > phys_high
        {
            return None;
        }
        let slack = (view * 0.25).min(((bottom - top - view).max(0.0)) * 0.5);
        let has_start = self.range.start > 0;
        let has_end = self.range.end < self.len as usize;
        let prefetch_edges = if mirror {
            [
                has_end.then_some(max_scroll - (bottom - view - slack)),
                has_start.then_some(max_scroll - (top + slack)),
            ]
        } else {
            [
                has_start.then_some(top + slack),
                has_end.then_some(bottom - view - slack),
            ]
        };
        if mirror && pin.is_some() && next_start.is_some() {
            return None;
        }
        let sticky = match (pin, next_start) {
            (Some(index), Some(start)) => Some(ListCompositorLink {
                node: self.nodes.pin?,
                factor: -1.0,
                offset: start
                    - self
                        .pin
                        .node
                        .and_then(|node| tree.rect(node).ok())
                        .map_or(self.item_main_size(index as usize), |r| {
                            self.axis.dimensions(r.w, r.h).0
                        }),
                maximum: Some(0.0),
            }),
            _ => None,
        };
        let thumb_link = |node| ListCompositorLink {
            node,
            factor: thumb_offset(view, total, 1.0),
            offset: 0.0,
            maximum: None,
        };
        let viewability_bounds = if self.viewability.is_some() {
            let bounds = self.viewability_bounds(offset, view, max_scroll)?;
            Some(bounds)
        } else {
            None
        };
        Some(ListCompositorWindow {
            bounds: [phys_low, phys_high],
            viewability_bounds,
            prefetch_edges,
            vertical_thumb: (self.axis == ListAxis::Vertical)
                .then_some(self.nodes.v_thumb)
                .flatten()
                .map(thumb_link),
            horizontal_thumb: (self.axis == ListAxis::Horizontal)
                .then_some(self.nodes.h_thumb)
                .flatten()
                .map(thumb_link),
            sticky,
        })
    }
}

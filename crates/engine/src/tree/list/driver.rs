//! Virtual list state machine. Tick reads the tree directly.

use std::collections::HashMap;

use crate::tree::compositor_motion::{ListCompositorLink, ListCompositorWindow};
use crate::tree::{NodeId, Tree};

use super::diff::{ListOp, ShownRow, diff_rows};
use super::prefix::PrefixHeights;
use super::window::{
    HEIGHT_EPS, MIN_THUMB, WindowRange, estimate_height, near_end, stabilize_window,
    sticky_translate, thumb_length, thumb_offset, window_covers, window_range_for_offset,
};

/// Scroll offset and viewport size sampled together for one placement.
#[derive(Clone, Copy)]
struct PlacedViewport {
    offset_x: f32,
    offset_y: f32,
    w: f32,
    h: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListAxis {
    #[default]
    Vertical,
    Horizontal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListAlign {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListLayout {
    pub axis: ListAxis,
    pub columns: std::num::NonZeroU16,
    pub main_gap: f32,
    pub cross_gap: f32,
    pub rtl: bool,
    pub header_extent: f32,
    pub footer_extent: f32,
}

impl Default for ListLayout {
    fn default() -> Self {
        Self {
            axis: ListAxis::Vertical,
            columns: std::num::NonZeroU16::MIN,
            main_gap: 0.0,
            cross_gap: 0.0,
            rtl: false,
            header_extent: 0.0,
            footer_extent: 0.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListConfigError {
    InvalidGap,
    InvalidExtent,
}

impl ListAxis {
    pub(super) fn for_viewport(tree: &Tree, viewport: NodeId) -> Self {
        if tree.axis_of(viewport) == crate::motion::ScrollAxis::Horizontal {
            Self::Horizontal
        } else {
            Self::Vertical
        }
    }

    pub(super) fn dimensions(self, x: f32, y: f32) -> (f32, f32) {
        match self {
            Self::Vertical => (y, x),
            Self::Horizontal => (x, y),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListItem {
    pub key: String,
    pub ty: String,
    pub sticky: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ListNodes {
    pub viewport: Option<NodeId>,
    pub content: Option<NodeId>,
    pub header: Option<NodeId>,
    pub top: Option<NodeId>,
    pub bottom: Option<NodeId>,
    pub rows: Option<NodeId>,
    pub footer: Option<NodeId>,
    pub v_thumb: Option<NodeId>,
    pub h_thumb: Option<NodeId>,
    pub pin: Option<NodeId>,
    pub v_size: Option<NodeId>,
    pub h_size: Option<NodeId>,
}

#[derive(Clone, Debug)]
pub struct Chrome {
    pub thumb_on: bool,
    pub thumb_len: f32,
    pub thumb_off: f32,
    pub h_on: bool,
    pub h_len: f32,
    pub h_off: f32,
    pub pin_index: i32,
    pub pin_key: String,
    pub pin_y: f32,
    pub extent: f32,
}

impl Default for Chrome {
    fn default() -> Self {
        Self {
            thumb_on: false,
            thumb_len: MIN_THUMB,
            thumb_off: 0.0,
            h_on: false,
            h_len: MIN_THUMB,
            h_off: 0.0,
            pin_index: -1,
            pin_key: String::new(),
            pin_y: 0.0,
            extent: 0.0,
        }
    }
}

impl Chrome {
    /// Visibility, lengths, pin identity, and extent. Offsets are written on the nodes.
    pub fn signal_changed(&self, next: &Chrome) -> bool {
        self.thumb_on != next.thumb_on
            || self.h_on != next.h_on
            || self.pin_index != next.pin_index
            || self.pin_key != next.pin_key
            || (self.thumb_len - next.thumb_len).abs() > HEIGHT_EPS
            || (self.h_len - next.h_len).abs() > HEIGHT_EPS
            || (self.extent - next.extent).abs() > HEIGHT_EPS
    }
}

struct Mounted {
    node: NodeId,
}

struct PendingScrollToIndex {
    key: String,
    align: ListAlign,
    animated: bool,
    passes_left: u8,
}

pub struct ListDriver {
    axis: ListAxis,
    layout: ListLayout,
    overscan: usize,
    estimate: f32,
    scale: f32,
    blocked: bool,
    nodes: ListNodes,
    items: Vec<ListItem>,
    staging: Vec<ListItem>,
    staging_indices: HashMap<String, usize>,
    indices: HashMap<String, usize>,
    pending_anchor: Option<(f32, f32)>,
    pending_scroll_to: Option<PendingScrollToIndex>,
    prefix: PrefixHeights,
    row_prefix: PrefixHeights,
    cache: HashMap<String, f32>,
    mounted: HashMap<String, Mounted>,
    range: WindowRange,
    shown: Vec<ShownRow>,
    placed_w: f32,
    placed_h: f32,
    previous_offset: f32,
    end_length: i32,
    content_w: f32,
    content_view_w: f32,
    chrome: Chrome,
    signaled: Chrome,
    force: bool,
    placed: bool,
    /// Consecutive ticks that corrected a measured row. Reset when a tick does not.
    measure_burst: u32,
    /// Leading rows whose laid-out height is still zero.
    zero_rows: u32,
    /// The blank-top warning is edge-triggered.
    gap_open: bool,
}

impl ListDriver {
    pub(super) fn viewport(&self) -> Option<NodeId> {
        self.nodes.viewport
    }

    pub fn configure_layout(&mut self, mut layout: ListLayout) -> Result<(), ListConfigError> {
        if !layout.main_gap.is_finite()
            || layout.main_gap < 0.0
            || !layout.cross_gap.is_finite()
            || layout.cross_gap < 0.0
        {
            return Err(ListConfigError::InvalidGap);
        }
        if !layout.header_extent.is_finite()
            || layout.header_extent < 0.0
            || !layout.footer_extent.is_finite()
            || layout.footer_extent < 0.0
        {
            return Err(ListConfigError::InvalidExtent);
        }
        if self.nodes.header.is_some() && layout.header_extent == 0.0 {
            layout.header_extent = self.layout.header_extent;
        }
        if self.nodes.footer.is_some() && layout.footer_extent == 0.0 {
            layout.footer_extent = self.layout.footer_extent;
        }
        if self.layout == layout {
            return Ok(());
        }
        let axis_changed = self.axis != layout.axis;
        let columns_changed = self.layout.columns != layout.columns;
        let gap_changed = self.layout.main_gap != layout.main_gap;
        self.layout = layout;
        self.axis = layout.axis;
        if axis_changed {
            self.cache.clear();
            self.rebuild_prefix();
            self.placed = false;
        } else if self.has_row_prefix() && (columns_changed || gap_changed) {
            self.rebuild_row_prefix();
        }
        if columns_changed || gap_changed {
            self.range = WindowRange::EMPTY;
            if !self.has_row_prefix() {
                self.row_prefix = PrefixHeights::default();
            }
        }
        self.force = true;
        Ok(())
    }

    fn cols(&self) -> usize {
        usize::from(self.layout.columns.get())
    }

    fn has_row_prefix(&self) -> bool {
        self.cols() > 1 || self.layout.main_gap > 0.0
    }

    fn item_main_size(&self, index: usize) -> f32 {
        if !self.has_row_prefix() {
            return self.prefix.height_at(index);
        }
        let row = index / self.cols();
        self.row_prefix.height_at(row) - self.row_gap_after(row)
    }

    fn row_slot_extent(&self, index: usize) -> f32 {
        if !self.has_row_prefix() {
            self.prefix.height_at(index)
        } else {
            self.row_prefix.height_at(index / self.cols())
        }
    }

    fn item_main_start(&self, index: usize) -> f32 {
        let cols = self.cols();
        if !self.has_row_prefix() {
            return self.prefix.item_start(index);
        }
        self.row_prefix.item_start(index / cols)
    }

    fn items_total_extent(&self) -> f32 {
        if self.has_row_prefix() {
            return self.row_prefix.total();
        }
        self.prefix.total()
    }

    fn window_prefix(&self) -> &PrefixHeights {
        if !self.has_row_prefix() {
            &self.prefix
        } else {
            &self.row_prefix
        }
    }

    fn row_window(&self, range: WindowRange) -> WindowRange {
        let cols = self.cols();
        let count = self.row_prefix.len();
        WindowRange {
            start: (range.start / cols).min(count),
            end: range.end.div_ceil(cols).min(count),
            ..range
        }
    }

    fn covers(&self, offset: f32, view: f32) -> bool {
        let items_offset = self.logical_items_offset(offset, view);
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

    fn item_at_offset(&self, offset: f32) -> usize {
        self.window_prefix().find_index(offset) * self.cols()
    }

    fn row_gap_after(&self, row: usize) -> f32 {
        if row + 1 < self.prefix.len().div_ceil(self.cols()) {
            self.layout.main_gap
        } else {
            0.0
        }
    }

    fn row_extent(&self, row: usize) -> f32 {
        let start = row * self.cols();
        let end = (start + self.cols()).min(self.prefix.len());
        (start..end)
            .map(|i| self.prefix.height_at(i))
            .fold(0.0, f32::max)
            + self.row_gap_after(row)
    }

    fn total_extent(&self) -> f32 {
        self.layout.header_extent + self.items_total_extent() + self.layout.footer_extent
    }

    fn logical_items_offset(&self, offset: f32, view: f32) -> f32 {
        let max_scroll = (self.total_extent() - view).max(0.0);
        let logical = if self.axis == ListAxis::Horizontal && self.layout.rtl {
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
        if self.axis == ListAxis::Horizontal && self.layout.rtl {
            Some((max_scroll - logical).clamp(0.0, max_scroll))
        } else {
            Some(logical)
        }
    }

    pub fn scroll_to_index(
        &mut self,
        tree: &mut Tree,
        viewport: NodeId,
        index: usize,
        align: ListAlign,
        animated: bool,
    ) -> bool {
        let Some(key) = self.items.get(index).map(|item| item.key.clone()) else {
            return false;
        };
        let (Ok(view), Ok((x, y))) = (tree.rect(viewport), tree.scroll_offset(viewport)) else {
            return false;
        };
        let axis = ListAxis::for_viewport(tree, viewport);
        self.axis = axis;
        self.layout.axis = axis;
        let Some(main) = self.offset_for_index(index, align, axis.dimensions(view.w, view.h).0)
        else {
            return false;
        };
        let (tx, ty) = axis.dimensions(main, axis.dimensions(x, y).1);
        let accepted = if animated {
            tree.scroll_to(viewport, tx, ty, None, None)
        } else {
            tree.set_scroll_offset(viewport, tx, ty)
        };
        if accepted.is_ok() {
            self.pending_scroll_to = Some(PendingScrollToIndex {
                key,
                align,
                animated,
                passes_left: 4,
            });
            true
        } else {
            false
        }
    }

    pub(super) fn compositor_window(&self, tree: &Tree) -> Option<ListCompositorWindow> {
        if self.axis == ListAxis::Horizontal {
            return None;
        }
        let viewport = self.nodes.viewport?;
        let view = tree.rect(viewport).ok()?;
        let (_, offset) = tree.scroll_offset(viewport).ok()?;
        if !self.placed || self.blocked || !tree.motion_active() || view.h <= 0.0 {
            return None;
        }
        let rows = self.items.get(self.range.start..self.range.end)?;
        let (mut top, mut bottom) = (None, 0.0_f32);
        let cols = self.cols();
        for (offset, item) in rows.iter().enumerate() {
            let rect = tree.rect(self.mounted.get(&item.key)?.node).ok()?;
            let y = rect.y - view.y;
            let new_row = offset.is_multiple_of(cols);
            let gap = if new_row { self.layout.main_gap } else { 0.0 };
            if rect.h <= 0.0 || top.is_some() && y > bottom + gap + HEIGHT_EPS {
                return None;
            }
            top.get_or_insert(y);
            if new_row {
                bottom = y + rect.h;
            } else {
                bottom = bottom.max(y + rect.h);
            }
        }
        let top = top?;
        let slack = (view.h * 0.25).min(((bottom - top - view.h).max(0.0)) * 0.5);
        let mut low = top;
        let mut high = bottom - view.h;
        let prefetch_edges = [
            (self.range.start > 0).then_some(low + slack),
            (self.range.end < self.items.len()).then_some(high - slack),
        ];
        let pin = usize::try_from(self.chrome.pin_index).ok();
        let next_start = self
            .items
            .iter()
            .enumerate()
            .skip(pin.map_or(0, |i| i + 1))
            .find(|(_, item)| item.sticky)
            .map(|(index, _)| self.sticky_start(index));
        if let Some(start) = next_start {
            high = high.min(start);
        }
        if let Some(index) = pin {
            low = low.max(self.sticky_start(index));
        }
        let limit = tree.scroll_limits(viewport).1;
        let covered_start = offset >= low || (offset == 0.0 && low.abs() <= HEIGHT_EPS);
        let covered_end = offset <= high || (offset == limit && (limit - high).abs() <= HEIGHT_EPS);
        if !(covered_start && covered_end) {
            return None;
        }
        let sticky = match (pin, next_start) {
            (Some(index), Some(start)) => Some(ListCompositorLink {
                node: self.nodes.pin?,
                factor: -1.0,
                offset: start - self.item_main_size(index),
                maximum: Some(0.0),
            }),
            _ => None,
        };
        let thumb = |node, view: f32, content, visible| {
            if visible {
                Some(ListCompositorLink {
                    node: node?,
                    factor: thumb_offset(view, content, 1.0),
                    offset: 0.0,
                    maximum: None,
                })
            } else {
                None
            }
        };
        let vertical_thumb = thumb(
            self.nodes.v_thumb,
            view.h,
            if cols == 1 {
                self.prefix.total()
            } else {
                self.total_extent()
            },
            self.chrome.thumb_on,
        );
        let horizontal_thumb = thumb(self.nodes.h_thumb, view.w, self.content_w, self.chrome.h_on);
        if (self.chrome.thumb_on && vertical_thumb.is_none())
            || (self.chrome.h_on && horizontal_thumb.is_none())
        {
            return None;
        }
        Some(ListCompositorWindow {
            bounds: [low, high],
            prefetch_edges,
            horizontal_thumb,
            vertical_thumb,
            sticky,
        })
    }

    pub fn new(overscan: i32, estimate: f32) -> Self {
        Self {
            axis: ListAxis::Vertical,
            layout: ListLayout::default(),
            overscan: overscan.max(0) as usize,
            estimate,
            scale: 1.0,
            blocked: false,
            nodes: ListNodes::default(),
            items: Vec::new(),
            staging: Vec::new(),
            staging_indices: HashMap::new(),
            indices: HashMap::new(),
            pending_anchor: None,
            pending_scroll_to: None,
            prefix: PrefixHeights::default(),
            row_prefix: PrefixHeights::default(),
            cache: HashMap::new(),
            mounted: HashMap::new(),
            range: WindowRange::EMPTY,
            shown: Vec::new(),
            placed_w: -1.0,
            placed_h: -1.0,
            previous_offset: 0.0,
            end_length: -1,
            content_w: -1.0,
            content_view_w: -1.0,
            chrome: Chrome::default(),
            signaled: Chrome::default(),
            force: true,
            placed: false,
            measure_burst: 0,
            zero_rows: 0,
            gap_open: false,
        }
    }

    pub fn bind(&mut self, nodes: ListNodes) {
        if nodes.viewport != self.nodes.viewport {
            self.mounted.clear();
            self.placed = false;
            self.pending_anchor = None;
            self.placed_w = -1.0;
            self.placed_h = -1.0;
        }
        self.nodes.viewport = nodes.viewport.or(self.nodes.viewport);
        self.nodes.content = nodes.content.or(self.nodes.content);
        self.nodes.header = nodes.header.or(self.nodes.header);
        self.nodes.top = nodes.top.or(self.nodes.top);
        self.nodes.bottom = nodes.bottom.or(self.nodes.bottom);
        self.nodes.rows = nodes.rows.or(self.nodes.rows);
        self.nodes.footer = nodes.footer.or(self.nodes.footer);
        self.nodes.v_thumb = nodes.v_thumb.or(self.nodes.v_thumb);
        self.nodes.h_thumb = nodes.h_thumb.or(self.nodes.h_thumb);
        self.nodes.pin = nodes.pin.or(self.nodes.pin);
        self.nodes.v_size = nodes.v_size.or(self.nodes.v_size);
        self.nodes.h_size = nodes.h_size.or(self.nodes.h_size);
        self.force = true;
    }

    pub fn configure(&mut self, estimate: f32, overscan: i32, blocked: bool) {
        let overscan = overscan.max(0) as usize;
        if self.estimate == estimate && self.overscan == overscan && self.blocked == blocked {
            return;
        }
        if self.estimate != estimate {
            self.estimate = estimate;
            self.rebuild_prefix();
        }
        self.overscan = overscan;
        self.blocked = blocked;
        self.force = true;
    }

    pub fn begin_items(&mut self) {
        self.staging.clear();
        self.staging_indices.clear();
    }

    pub fn push_item(&mut self, item: ListItem) {
        // The first occurrence owns the row identity.
        if !self.staging_indices.contains_key(&item.key) {
            self.staging_indices
                .insert(item.key.clone(), self.staging.len());
            self.staging.push(item);
        }
    }

    pub fn end_items(&mut self) {
        if self.staging == self.items {
            return;
        }
        let from = self
            .pending_anchor
            .map_or(self.previous_offset, |(from, _)| from);
        let offset = self
            .pending_anchor
            .map_or(self.previous_offset, |(_, to)| to);
        let anchor = self
            .placed
            .then(|| self.anchor_after_update(offset))
            .flatten();
        std::mem::swap(&mut self.items, &mut self.staging);
        std::mem::swap(&mut self.indices, &mut self.staging_indices);
        self.begin_items();
        self.cache.retain(|key, _| self.indices.contains_key(key));
        self.rebuild_prefix();
        self.pending_anchor =
            anchor.map(|(index, inside)| (from, self.anchored_offset(index, inside)));
        self.force = true;
    }

    fn anchor_after_update(&self, offset: f32) -> Option<(usize, f32)> {
        let (old, inside) = self.anchor(offset)?;
        if let Some(&index) = self.staging_indices.get(&self.items[old].key) {
            return Some((index, inside));
        }
        // Walk outward in the former order, preferring the following row on a tie.
        for distance in 1..self.items.len() {
            for neighbor in [old.checked_add(distance), old.checked_sub(distance)]
                .into_iter()
                .flatten()
            {
                if let Some(index) = self
                    .items
                    .get(neighbor)
                    .and_then(|item| self.staging_indices.get(&item.key))
                {
                    return Some((*index, inside));
                }
            }
        }
        None
    }

    fn anchor(&self, offset: f32) -> Option<(usize, f32)> {
        let items_offset = self.logical_offset(offset, self.placed_h) - self.layout.header_extent;
        if !(0.0..self.items_total_extent()).contains(&items_offset) {
            return None;
        }
        let index = self
            .item_at_offset(items_offset)
            .min(self.items.len().checked_sub(1)?);
        Some((index, items_offset - self.anchor_start(index)))
    }

    fn anchored_offset(&self, index: usize, inside: f32) -> f32 {
        let offset = self.anchor_start(index)
            + inside.clamp(0.0, (self.row_slot_extent(index) - HEIGHT_EPS).max(0.0));
        self.logical_offset(self.layout.header_extent + offset, self.placed_h)
    }

    // The RTL reflection converts between physical and logical offsets in either direction.
    fn logical_offset(&self, offset: f32, viewport: f32) -> f32 {
        if self.axis == ListAxis::Horizontal && self.layout.rtl {
            (self.total_extent() - viewport).max(0.0) - offset
        } else {
            offset
        }
    }

    fn sticky_start(&self, index: usize) -> f32 {
        self.layout.header_extent + self.item_main_start(index)
    }

    fn anchor_start(&self, index: usize) -> f32 {
        self.item_main_start(index)
    }

    fn own_rows(&self, tree: &mut Tree) {
        for mounted in self.mounted.values() {
            let _ = tree.set_picture_owner(mounted.node, true);
        }
    }

    pub fn note_row(&mut self, key: &str, node: Option<NodeId>) {
        let Some(node) = node else {
            self.mounted.remove(key);
            return;
        };
        if self.indices.contains_key(key) {
            self.mounted.insert(key.to_owned(), Mounted { node });
        }
    }

    pub fn tick(&mut self, tree: &mut Tree) -> (Vec<ListOp>, Option<Chrome>, bool, bool) {
        let Some(viewport) = self.nodes.viewport else {
            return (Vec::new(), None, false, false);
        };
        self.own_rows(tree);
        let Ok(view) = tree.rect(viewport) else {
            return (Vec::new(), None, false, false);
        };
        let Ok((x, y)) = tree.scroll_offset(viewport) else {
            return (Vec::new(), None, false, false);
        };
        let axis = ListAxis::for_viewport(tree, viewport);
        if self.axis != axis {
            self.axis = axis;
            self.layout.axis = axis;
            self.cache.clear();
            self.rebuild_prefix();
            self.pending_anchor = None;
            self.placed = false;
            self.force = true;
        }
        let (mut offset_y, offset_x) = axis.dimensions(x, y);
        let (main, cross) = axis.dimensions(view.w, view.h);
        if main <= 0.0 {
            return (Vec::new(), None, false, false);
        }
        let anchor_enabled = self.placed
            && tree.scroll_phase(viewport).ok() == Some(crate::motion::ScrollPhase::Idle);
        let scrolling_up = self.placed && offset_y < self.previous_offset - HEIGHT_EPS;
        let items_offset_before = self.logical_items_offset(offset_y, main);
        let up_idx = if scrolling_up && !anchor_enabled && self.prefix.len() > 0 {
            Some(self.item_at_offset(items_offset_before))
        } else {
            None
        };
        let up_before = up_idx.map(|idx| self.anchor_start(idx));
        let updated = self
            .pending_anchor
            .take()
            .filter(|(from, _)| anchor_enabled && (*from - offset_y).abs() <= HEIGHT_EPS);
        let anchor = anchor_enabled
            .then(|| self.anchor(updated.map_or(offset_y, |(_, to)| to)))
            .flatten();
        self.apply_scale(tree.text_scale());
        self.measure_ends(tree, axis);
        let pending_measure = self.measure(tree);
        if let (Some(idx), Some(before_start)) = (up_idx, up_before) {
            let after_start = self.anchor_start(idx);
            let shift = after_start - before_start;
            if shift.abs() > HEIGHT_EPS {
                let target = (offset_y + shift).clamp(0.0, (self.total_extent() - main).max(0.0));
                if (target - offset_y).abs() > HEIGHT_EPS {
                    if axis == ListAxis::Vertical {
                        let _ = tree.set_content_min(viewport, self.total_extent());
                    }
                    let (nx, ny) = axis.dimensions(target, offset_x);
                    if tree.set_scroll_offset(viewport, nx, ny).is_ok() {
                        offset_y = target;
                        self.previous_offset = target;
                    }
                }
            }
        }
        if let Some((index, inside)) = anchor {
            let target = self
                .anchored_offset(index, inside)
                .clamp(0.0, (self.total_extent() - main).max(0.0));
            if (target - offset_y).abs() > HEIGHT_EPS {
                if axis == ListAxis::Vertical {
                    let _ = tree.set_content_min(viewport, self.total_extent());
                }
                let (x, y) = axis.dimensions(target, offset_x);
                if tree.set_scroll_offset(viewport, x, y).is_ok() {
                    offset_y = target;
                    self.previous_offset = target;
                }
            }
        }
        if let Some(mut pending) = self.pending_scroll_to.take()
            && let Some(&index) = self.indices.get(&pending.key)
            && let Some(target) = self.offset_for_index(index, pending.align, main)
            && (target - offset_y).abs() > HEIGHT_EPS
            && pending.passes_left > 0
        {
            if axis == ListAxis::Vertical {
                let _ = tree.set_content_min(viewport, self.total_extent());
            }
            let (nx, ny) = axis.dimensions(target, offset_x);
            let settled = if pending.animated {
                tree.scroll_to(viewport, nx, ny, None, None).is_ok()
            } else {
                tree.set_scroll_offset(viewport, nx, ny).is_ok()
            };
            if settled {
                if !pending.animated {
                    offset_y = target;
                    self.previous_offset = target;
                }
                pending.passes_left -= 1;
                self.pending_scroll_to = Some(pending);
                self.force = true;
            }
        }
        let size_changed =
            (cross - self.placed_w).abs() > HEIGHT_EPS || (main - self.placed_h).abs() > HEIGHT_EPS;
        self.placed_w = cross;
        self.placed_h = main;
        self.placed = true;
        let predicted = tree.list_scroll_prediction(viewport, axis == ListAxis::Horizontal);
        let fling_y = tree
            .fling_target(viewport)
            .map(|(x, y)| axis.dimensions(x, y).0)
            .or(predicted);
        let refresh_width = size_changed || self.force || self.content_w < 0.0;
        let placed = PlacedViewport {
            offset_x,
            offset_y,
            w: cross,
            h: main,
        };
        let must_place = self.force
            || pending_measure
            || size_changed
            || !self.covers(offset_y, main)
            || predicted.is_some_and(|future| {
                (future < offset_y && self.range.start > 0
                    || future > offset_y && self.range.end < self.items.len())
                    && !self.covers(future, main)
            });
        if must_place {
            self.place(tree, placed, fling_y, refresh_width);
        } else {
            let delta = offset_y - self.previous_offset;
            self.previous_offset = offset_y;
            self.write_chrome(tree, placed, false);
            if delta.abs() > main * 0.5 {
                tracing::info!(
                    target: "impasto::list",
                    offset = offset_y,
                    delta,
                    start = self.range.start,
                    end = self.range.end,
                    top = self.range.top,
                    "list hold"
                );
            }
        }
        self.note_gap(offset_y, main);
        let ops = self.take_ops();
        if !ops.is_empty() {
            let (detach, adopt, set, order) = count_ops(&ops);
            tracing::info!(
                target: "impasto::list",
                start = self.range.start,
                end = self.range.end,
                detach,
                adopt,
                set,
                order,
                mounted = self.mounted.len(),
                "list ops"
            );
        }
        let end = self.maybe_end(self.range.end);
        let chrome = self.changed_chrome();
        let pending = !self.blocked
            && (pending_measure
                || self.needs_measure()
                || (!self.placed && !self.items.is_empty()));
        (ops, chrome, end, pending)
    }

    fn row_estimate(&self) -> f32 {
        estimate_height(self.estimate) * self.scale
    }

    fn rebuild_prefix(&mut self) {
        let estimate = self.row_estimate();
        let heights: Vec<f32> = self
            .items
            .iter()
            .map(|item| self.cache.get(&item.key).copied().unwrap_or(estimate))
            .collect();
        self.prefix.rebuild(&heights);
        if self.has_row_prefix() {
            self.rebuild_row_prefix();
        }
    }

    fn rebuild_row_prefix(&mut self) {
        let rows = self.prefix.len().div_ceil(self.cols());
        let heights: Vec<_> = (0..rows).map(|row| self.row_extent(row)).collect();
        self.row_prefix.rebuild(&heights);
    }

    fn measure_ends(&mut self, tree: &Tree, axis: ListAxis) {
        for (node, slot) in [
            (self.nodes.header, &mut self.layout.header_extent),
            (self.nodes.footer, &mut self.layout.footer_extent),
        ] {
            if let Some(id) = node
                && let Ok(rect) = tree.rect(id)
            {
                let extent = axis.dimensions(rect.w, rect.h).0;
                if extent.is_finite() && extent >= 0.0 && (extent - *slot).abs() > HEIGHT_EPS {
                    *slot = extent;
                    self.force = true;
                }
            }
        }
    }

    fn apply_scale(&mut self, scale: f32) {
        if !scale.is_finite() || scale <= 0.0 || (scale - self.scale).abs() <= f32::EPSILON {
            return;
        }
        let ratio = if self.scale > 0.0 {
            scale / self.scale
        } else {
            scale
        };
        self.scale = scale;
        for height in self.cache.values_mut() {
            *height *= ratio;
        }
        self.rebuild_prefix();
        self.force = true;
    }

    fn measure(&mut self, tree: &Tree) -> bool {
        let mut pending = false;
        let mut changed = false;
        let mut changed_rows = 0u32;
        let mut shift = 0.0f32;
        let mut zeros = 0u32;
        let keys: Vec<String> = self.mounted.keys().cloned().collect();
        let mut dead = Vec::new();
        for key in keys {
            let Some(mounted) = self.mounted.get(&key) else {
                continue;
            };
            let Ok(box_rect) = tree.rect(mounted.node) else {
                dead.push(key);
                continue;
            };
            let extent = self.axis.dimensions(box_rect.w, box_rect.h).0;
            if extent == 0.0 {
                pending = true;
                zeros += 1;
                continue;
            }
            let Some(&index) = self.indices.get(&key) else {
                continue;
            };
            let prev = self.prefix.height_at(index);
            self.cache.insert(key, extent);
            let delta = (extent - prev).abs();
            if delta > HEIGHT_EPS && index < self.prefix.len() {
                self.prefix.add(index, extent - prev);
                if self.has_row_prefix() {
                    let row = index / self.cols();
                    self.row_prefix
                        .add(row, self.row_extent(row) - self.row_prefix.height_at(row));
                }
                changed = true;
                changed_rows += 1;
                shift += delta;
            }
        }
        for key in dead {
            self.mounted.remove(&key);
        }
        if zeros != self.zero_rows {
            tracing::warn!(
                target: "impasto::list",
                rows = zeros,
                mounted = self.mounted.len(),
                "list zero-height rows"
            );
            self.zero_rows = zeros;
        }
        if changed {
            self.force = true;
            self.measure_burst = self.measure_burst.saturating_add(1);
            if self.measure_burst == 1 || self.measure_burst.is_multiple_of(10) {
                tracing::info!(
                    target: "impasto::list",
                    rows = changed_rows,
                    shift,
                    burst = self.measure_burst,
                    "list measure"
                );
            }
        } else {
            self.measure_burst = 0;
        }
        pending
    }

    fn place(
        &mut self,
        tree: &mut Tree,
        view: PlacedViewport,
        fling_y: Option<f32>,
        refresh_width: bool,
    ) {
        let PlacedViewport {
            offset_y,
            h: view_h,
            ..
        } = view;
        let delta = offset_y - self.previous_offset;
        self.previous_offset = offset_y;
        let lead = if delta == 0.0 || view_h <= 0.0 {
            None
        } else {
            Some(offset_y + delta.signum() * view_h)
        };
        let far = match (fling_y, lead) {
            (Some(flung), None) => Some(flung),
            (Some(flung), Some(lead)) if delta > 0.0 => Some(flung.max(lead)),
            (Some(flung), Some(lead)) => Some(flung.min(lead)),
            (None, _) => lead,
        };
        let item_off = self.logical_items_offset(offset_y, view_h);
        let item_far = far.map(|v| self.logical_items_offset(v, view_h));
        let prefix = self.window_prefix();
        let next = window_range_for_offset(prefix, item_off, view_h, self.overscan, item_far);
        let previous = self.range;
        if !self.has_row_prefix() {
            self.range = stabilize_window(prefix, previous, next, self.overscan);
        } else {
            let mut range =
                stabilize_window(prefix, self.row_window(previous), next, self.overscan);
            if range.start < range.end {
                // The mounted rows supply internal gaps. The bottom spacer
                // supplies the gap between the last mounted and first hidden row.
                range.bottom += self.row_gap_after(range.end - 1);
            }
            range.start *= self.cols();
            range.end = (range.end * self.cols()).min(self.items.len());
            range.start = range.start.min(range.end);
            self.range = range;
        }
        let top_changed = (self.range.top - previous.top).abs() > HEIGHT_EPS
            || (self.range.bottom - previous.bottom).abs() > HEIGHT_EPS;
        if self.range.start != previous.start || self.range.end != previous.end || top_changed {
            tracing::info!(
                target: "impasto::list",
                offset = offset_y,
                view = view_h,
                start = self.range.start,
                end = self.range.end,
                next_start = next.start,
                next_end = next.end,
                top = self.range.top,
                bottom = self.range.bottom,
                items = self.items.len(),
                mounted = self.mounted.len(),
                prefix = self.prefix.total(),
                lead = far.unwrap_or(-1.0),
                delta,
                "list window"
            );
        }
        self.write_chrome(tree, view, refresh_width);
    }

    /// Viewport starts in the top spacer, or the leading rows were collapsed out of the window.
    fn note_gap(&mut self, offset_y: f32, view_h: f32) {
        let collapsed = self.range.start > 0
            && offset_y <= 1.0
            && self.anchor_start(self.range.start) <= offset_y + 1.0;
        let blank = self.range.start > 0 && offset_y + 1.0 < self.range.top;
        let gap = collapsed || blank;
        if gap && !self.gap_open {
            let head = self.range.start.min(self.prefix.len()).min(4);
            let heights = (0..head)
                .map(|index| format!("{:.1}", self.prefix.height_at(index)))
                .collect::<Vec<_>>()
                .join(",");
            tracing::warn!(
                target: "impasto::list",
                offset = offset_y,
                view = view_h,
                start = self.range.start,
                end = self.range.end,
                top = self.range.top,
                prefix = self.prefix.total(),
                heights = heights.as_str(),
                collapsed,
                blank,
                "list top gap"
            );
        }
        self.gap_open = gap;
    }

    fn write_chrome(&mut self, tree: &mut Tree, view: PlacedViewport, refresh_width: bool) {
        let PlacedViewport {
            offset_x,
            offset_y,
            w: view_w,
            h: view_h,
        } = view;
        let content = self.total_extent();
        let overflow = content > view_h + HEIGHT_EPS && view_h > 0.0 && content > 0.0;
        if overflow {
            self.chrome.thumb_on = true;
            self.chrome.thumb_len = thumb_length(view_h, content);
            self.chrome.thumb_off = thumb_offset(view_h, content, offset_y);
        } else {
            self.chrome.thumb_on = false;
            self.chrome.thumb_len = MIN_THUMB;
            self.chrome.thumb_off = 0.0;
        }
        if refresh_width || (view_w - self.content_view_w).abs() > HEIGHT_EPS {
            self.content_view_w = view_w;
            if let Some(content_id) = self.nodes.content
                && let Ok(body) = tree.rect(content_id)
            {
                self.content_w = self.axis.dimensions(body.w, body.h).1;
            }
        }
        if self.content_w > view_w + HEIGHT_EPS && view_w > 0.0 {
            self.chrome.h_on = true;
            self.chrome.h_len = thumb_length(view_w, self.content_w);
            self.chrome.h_off = thumb_offset(view_w, self.content_w, offset_x);
        } else {
            self.chrome.h_on = false;
            self.chrome.h_len = MIN_THUMB;
            self.chrome.h_off = 0.0;
        }
        if self.axis == ListAxis::Horizontal {
            std::mem::swap(&mut self.chrome.thumb_on, &mut self.chrome.h_on);
            std::mem::swap(&mut self.chrome.thumb_len, &mut self.chrome.h_len);
            std::mem::swap(&mut self.chrome.thumb_off, &mut self.chrome.h_off);
        }
        let sticky_offset = self.logical_offset(offset_y, view_h);
        self.write_sticky(sticky_offset);
        self.cull_pinned_row(tree);
        self.chrome.extent = content;
        self.write_nodes(tree);
    }

    /// The pinned header is also mounted in the window. Hide that copy so it
    /// does not paint twice. The measured height stays in the prefix.
    fn cull_pinned_row(&self, tree: &mut Tree) {
        let pin = self.chrome.pin_key.as_str();
        let ready = self.nodes.pin.is_some_and(|id| {
            tree.rect(id).is_ok_and(|rect| rect.w > 0.0 && rect.h > 0.0)
                && tree.first_child(id).is_ok_and(|child| child.is_some())
        });
        for (key, mounted) in &self.mounted {
            let cull = ready && !pin.is_empty() && key == pin;
            let _ = tree.set_cull_paint(mounted.node, cull);
        }
    }

    fn write_sticky(&mut self, offset_y: f32) {
        let mut current = -1i32;
        for (index, item) in self.items.iter().enumerate() {
            if !item.sticky {
                continue;
            }
            if self.sticky_start(index) <= offset_y {
                current = crate::cast::i32_from_usize(index);
            } else {
                break;
            }
        }
        if current < 0 {
            self.chrome.pin_index = -1;
            self.chrome.pin_key.clear();
            self.chrome.pin_y = 0.0;
            return;
        }
        let mut next_start = None;
        for index in (current as usize + 1)..self.items.len() {
            if self.items[index].sticky {
                next_start = Some(self.sticky_start(index));
                break;
            }
        }
        let height = self.item_main_size(current as usize);
        self.chrome.pin_y = sticky_translate(next_start, offset_y, height);
        self.chrome.pin_index = current;
        let key = self.items[current as usize].key.as_str();
        if self.chrome.pin_key != key {
            self.chrome.pin_key = key.to_owned();
        }
    }

    fn write_nodes(&self, tree: &mut Tree) {
        if let Some(id) = self.nodes.top {
            let (w, h) = self.axis.dimensions(self.range.top.max(0.0), 1.0);
            let _ = tree.set_size(id, w, h);
        }
        if let Some(id) = self.nodes.bottom {
            let (w, h) = self.axis.dimensions(self.range.bottom.max(0.0), 1.0);
            let _ = tree.set_size(id, w, h);
        }
        if let Some(id) = self.nodes.content {
            let (w, h) = self.axis.dimensions(self.total_extent().max(0.0), 0.0);
            let _ = tree.set_min_size(id, w, h);
        }
        if self.chrome.thumb_on {
            if let Some(id) = self.nodes.v_thumb {
                let _ = tree.set_transform(id, 0.0, self.chrome.thumb_off, 0.0, 1.0);
            }
            if let Some(id) = self.nodes.v_size {
                let _ = tree.set_size(id, 3.0, self.chrome.thumb_len.max(1.0));
            }
        }
        if self.chrome.h_on {
            if let Some(id) = self.nodes.h_thumb {
                let _ = tree.set_transform(id, self.chrome.h_off, 0.0, 0.0, 1.0);
            }
            if let Some(id) = self.nodes.h_size {
                let _ = tree.set_size(id, self.chrome.h_len.max(1.0), 3.0);
            }
        }
        if let Some(id) = self.nodes.pin {
            if let Ok(index) = usize::try_from(self.chrome.pin_index) {
                if self.content_view_w > 0.0 {
                    let (w, h) = self
                        .axis
                        .dimensions(self.item_main_size(index), self.content_view_w);
                    let _ = tree.set_size(id, w, h);
                }
            } else {
                let _ = tree.set_size(id, 0.0, 0.0);
            }
            let (x, y) = self.axis.dimensions(self.chrome.pin_y, 0.0);
            let _ = tree.set_transform(id, x, y, 0.0, 1.0);
        }
    }

    fn take_ops(&mut self) -> Vec<ListOp> {
        let mut next = Vec::new();
        let end = self.range.end.min(self.items.len());
        let start = self.range.start.min(end);
        for (index, item) in self.items.iter().enumerate().take(end).skip(start) {
            next.push(ShownRow {
                key: item.key.clone(),
                ty: item.ty.clone(),
                index: crate::cast::u32_from_usize(index),
            });
        }
        let force = self.force;
        let ops = diff_rows(&self.shown, &next, force);
        if !ops.is_empty() {
            self.shown = next;
        }
        self.force = false;
        ops
    }

    fn maybe_end(&mut self, end: usize) -> bool {
        if self.blocked || self.items.is_empty() {
            return false;
        }
        let length = self.items.len();
        if !near_end(end, length, self.overscan) {
            return false;
        }
        if self.end_length == crate::cast::i32_from_usize(length) {
            return false;
        }
        self.end_length = crate::cast::i32_from_usize(length);
        true
    }

    fn needs_measure(&self) -> bool {
        let end = self.range.end.min(self.items.len());
        let start = self.range.start.min(end);
        (start..end).any(|index| {
            self.items
                .get(index)
                .is_some_and(|item| !self.cache.contains_key(&item.key))
        })
    }

    fn changed_chrome(&mut self) -> Option<Chrome> {
        // `chrome` is the live sample. Compare against the last signal we published.
        // The published copy lives in `signaled`.
        if self.signaled.signal_changed(&self.chrome) {
            self.signaled = self.chrome.clone();
            Some(self.chrome.clone())
        } else {
            None
        }
    }
}

fn count_ops(ops: &[ListOp]) -> (usize, usize, usize, usize) {
    let mut detach = 0;
    let mut adopt = 0;
    let mut set = 0;
    let mut order = 0;
    for op in ops {
        match op {
            ListOp::Detach { .. } => detach += 1,
            ListOp::Adopt { .. } => adopt += 1,
            ListOp::Set { .. } => set += 1,
            ListOp::Place { .. } => order += 1,
        }
    }
    (detach, adopt, set, order)
}

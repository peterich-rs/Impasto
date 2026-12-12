//! Virtual list state machine. Tick reads the tree directly.

use rustc_hash::FxHashMap;

use crate::tree::compositor_motion::{ListCompositorLink, ListCompositorWindow};
use crate::tree::{NodeId, Tree};

use super::prefix::PrefixHeights;
use super::set::{DriverId, ListBindBatch};
use super::window::{
    HEIGHT_EPS, WindowRange, estimate_height, near_end, stabilize_window, sticky_translate,
    thumb_offset, window_covers, window_range_for_offset,
};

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

impl ListLayout {
    #[doc(hidden)]
    pub fn validate(self) -> Result<(), ListConfigError> {
        if !self.main_gap.is_finite()
            || self.main_gap < 0.0
            || !self.cross_gap.is_finite()
            || self.cross_gap < 0.0
        {
            return Err(ListConfigError::InvalidGap);
        }
        if !self.header_extent.is_finite()
            || self.header_extent < 0.0
            || !self.footer_extent.is_finite()
            || self.footer_extent < 0.0
        {
            return Err(ListConfigError::InvalidExtent);
        }
        Ok(())
    }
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

#[derive(Clone, Copy, Debug, Default)]
pub struct ListNodes {
    pub viewport: Option<NodeId>,
    pub content: Option<NodeId>,
    pub header: Option<NodeId>,
    pub footer: Option<NodeId>,
    pub empty: Option<NodeId>,
    pub pin: Option<NodeId>,
    pub v_thumb: Option<NodeId>,
    pub h_thumb: Option<NodeId>,
}

/// References the previous item order without crossing into the VM's key representation.
#[derive(Debug)]
pub enum ListDiff {
    Splice {
        at: u32,
        removed: u32,
        added: u32,
        new_len: u32,
    },
    /// One old index per new item. `u32::MAX` denotes a new item.
    Map { old_indices: Vec<u32> },
}

const SCROLL_TO_PASSES: u8 = 8;
pub const PIN_SLOT: u32 = u32::MAX;

#[derive(Default)]
struct Slot {
    node: Option<NodeId>,
    index: Option<u32>,
    rendered: Option<u32>,
}

impl Slot {
    fn bound(&self) -> Option<(u32, NodeId)> {
        let index = self.index?;
        (self.rendered == Some(index)).then_some((index, self.node?))
    }
}

struct PendingScrollToIndex {
    index: u32,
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
    len: u32,
    sizes: FxHashMap<u32, f32>,
    sticky: Vec<u32>,
    slots: Vec<Slot>,
    by_index: FxHashMap<u32, u32>,
    free_slots: Vec<u32>,
    pin: Slot,
    empty_extent: f32,
    pending_anchor: Option<(f32, f32)>,
    pending_scroll_to: Option<PendingScrollToIndex>,
    prefix: PrefixHeights,
    row_prefix: PrefixHeights,
    range: WindowRange,
    placed_w: f32,
    placed_h: f32,
    previous_offset: f32,
    end_length: Option<u32>,
    force: bool,
    pending_measure: bool,
    placed: bool,
}

impl ListDriver {
    pub(super) fn viewport(&self) -> Option<NodeId> {
        self.nodes.viewport
    }

    pub fn new(overscan: i32, estimate: f32) -> Self {
        Self {
            axis: ListAxis::Vertical,
            layout: ListLayout::default(),
            overscan: overscan.max(0) as usize,
            estimate: estimate_height(estimate),
            scale: 1.0,
            blocked: false,
            nodes: ListNodes::default(),
            len: 0,
            sizes: FxHashMap::default(),
            sticky: Vec::new(),
            slots: Vec::new(),
            by_index: FxHashMap::default(),
            free_slots: Vec::new(),
            pin: Slot::default(),
            empty_extent: 0.0,
            pending_anchor: None,
            pending_scroll_to: None,
            prefix: PrefixHeights::default(),
            row_prefix: PrefixHeights::default(),
            range: WindowRange::EMPTY,
            placed_w: -1.0,
            placed_h: -1.0,
            previous_offset: 0.0,
            end_length: None,
            force: true,
            pending_measure: false,
            placed: false,
        }
    }

    pub fn bind(&mut self, nodes: ListNodes) {
        self.nodes = nodes;
        self.force = true;
    }

    pub fn configure(&mut self, estimate: f32, overscan: i32, blocked: bool) {
        let overscan = overscan.max(0) as usize;
        self.force |= self.overscan != overscan || self.blocked != blocked;
        self.overscan = overscan;
        self.blocked = blocked;
        let estimate = estimate_height(estimate);
        if self.estimate != estimate {
            self.estimate = estimate;
            self.rebuild_prefix();
            self.force = true;
        }
    }

    pub fn configure_layout(&mut self, mut layout: ListLayout) -> Result<(), ListConfigError> {
        layout.validate()?;
        if self.nodes.header.is_some() {
            layout.header_extent = self.layout.header_extent;
        }
        if self.nodes.footer.is_some() {
            layout.footer_extent = self.layout.footer_extent;
        }
        if self.layout != layout {
            if self.axis != layout.axis
                || self.layout.columns != layout.columns
                || self.layout.cross_gap != layout.cross_gap
            {
                self.sizes.clear();
                self.range = WindowRange::EMPTY;
            }
            self.axis = layout.axis;
            self.layout = layout;
            self.rebuild_prefix();
            self.force = true;
        }
        Ok(())
    }

    pub(super) fn set_pin(&mut self, pin: NodeId) {
        self.nodes.pin = Some(pin);
        self.force = true;
    }

    pub fn set_sticky(&mut self, mut sticky: Vec<u32>) -> bool {
        sticky.sort_unstable();
        sticky.dedup();
        if self.sticky == sticky {
            return false;
        }
        self.sticky = sticky;
        self.force = true;
        true
    }

    pub fn apply_diff(&mut self, tree: &mut Tree, diff: ListDiff) -> Vec<(u32, i32)> {
        let mut inverse = Vec::new();
        if let ListDiff::Map { old_indices } = &diff {
            inverse.resize(self.len as usize, None);
            for (new, &old) in old_indices.iter().enumerate() {
                if let Some(index) = inverse.get_mut(old as usize) {
                    *index = Some(crate::cast::u32_from_usize(new));
                }
            }
        }
        let map = |old: u32| match &diff {
            ListDiff::Splice {
                at, removed, added, ..
            } => {
                if old < *at {
                    Some(old)
                } else if old - at >= *removed {
                    Some(old - removed + added)
                } else {
                    None
                }
            }
            ListDiff::Map { .. } => inverse.get(old as usize).copied().flatten(),
        };
        let (from, offset) = self
            .pending_anchor
            .unwrap_or((self.previous_offset, self.previous_offset));
        let anchor = self
            .placed
            .then(|| self.anchor_after_update(offset, map))
            .flatten();
        if let Some(target) = &mut self.pending_scroll_to {
            if let Some(index) = map(target.index) {
                target.index = index;
            } else {
                self.pending_scroll_to = None;
            }
        }
        let mut shifts = Vec::new();
        self.by_index.clear();
        for (id, slot) in self.slots.iter_mut().enumerate() {
            let Some(old) = slot.index else { continue };
            let id = crate::cast::u32_from_usize(id);
            slot.index = map(old);
            if let Some(index) = slot.index {
                self.by_index.insert(index, id);
            } else {
                self.free_slots.push(id);
                if let Some(node) = slot.node {
                    tree.set_cell_spare(node, true);
                }
            }
            if slot.rendered.is_some() && slot.index != Some(old) {
                slot.rendered = slot.index;
                shifts.push((id, index_value(slot.index)));
            }
        }
        if let Some(old) = self.pin.index {
            self.pin.index = map(old);
            if self.pin.rendered.is_some() && self.pin.index != Some(old) {
                self.pin.rendered = self.pin.index;
                shifts.push((PIN_SLOT, index_value(self.pin.index)));
            }
            if self.pin.index.is_none()
                && let Some(node) = self.pin.node
            {
                tree.set_cell_spare(node, true);
            }
        }
        if !self.sizes.is_empty() {
            self.sizes = match &diff {
                ListDiff::Splice { .. } => self
                    .sizes
                    .iter()
                    .filter_map(|(&old, &extent)| Some((map(old)?, extent)))
                    .collect(),
                ListDiff::Map { old_indices } => old_indices
                    .iter()
                    .enumerate()
                    .filter_map(|(new, old)| {
                        Some((crate::cast::u32_from_usize(new), *self.sizes.get(old)?))
                    })
                    .collect(),
            };
        }
        self.len = match diff {
            ListDiff::Splice { new_len, .. } => new_len,
            ListDiff::Map { old_indices } => crate::cast::u32_from_usize(old_indices.len()),
        };
        self.rebuild_prefix();
        self.pending_anchor =
            anchor.map(|(index, inside)| (from, self.anchored_offset(index, inside)));
        self.range = WindowRange::EMPTY;
        self.force = true;
        shifts
    }

    fn anchor_after_update(
        &self,
        offset: f32,
        map: impl Fn(u32) -> Option<u32>,
    ) -> Option<(usize, f32)> {
        let (old, inside) = self.anchor(offset)?;
        if let Some(index) = map(crate::cast::u32_from_usize(old)) {
            return Some((index as usize, inside));
        }
        for distance in 1..self.len as usize {
            let following = (old + distance < self.len as usize).then(|| old + distance);
            for neighbor in [following, old.checked_sub(distance)].into_iter().flatten() {
                if let Some(index) = map(crate::cast::u32_from_usize(neighbor)) {
                    return Some((index as usize, inside));
                }
            }
        }
        None
    }

    pub fn note_cell_bound(&mut self, id: u32, node: NodeId, index: u32) {
        let slot = if id == PIN_SLOT {
            Some(&mut self.pin)
        } else {
            self.slots.get_mut(id as usize)
        };
        if let Some(slot) = slot
            && slot.index == Some(index)
        {
            slot.node = Some(node);
            slot.rendered = Some(index);
            self.pending_measure = true;
        }
    }

    pub(super) fn hide_failed_bind(&self, tree: &mut Tree, id: u32) {
        if let Some(slot) = self.slots.get(id as usize)
            && slot.bound().is_none()
            && let Some(node) = slot.node
        {
            tree.set_cell_spare(node, true);
        }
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
        row_extent_at(&self.prefix, self.cols(), self.layout.main_gap, row)
    }

    fn total_extent(&self) -> f32 {
        self.layout.header_extent
            + self.items_total_extent()
            + self.empty_extent
            + self.layout.footer_extent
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

    fn anchor(&self, offset: f32) -> Option<(usize, f32)> {
        let items_offset = self.logical_offset(offset, self.placed_h) - self.layout.header_extent;
        if !(0.0..self.items_total_extent()).contains(&items_offset) {
            return None;
        }
        let index = self
            .item_at_offset(items_offset)
            .min((self.len as usize).checked_sub(1)?);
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
            tree.scroll_to(viewport, x, y, None, None)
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

    fn sample(&self, tree: &Tree) -> Option<(NodeId, f32, f32, f32)> {
        let viewport = self.nodes.viewport?;
        let view = tree.rect(viewport).ok()?;
        let (main, cross) = self.axis.dimensions(view.w, view.h);
        let (x, y) = tree.scroll_offset(viewport).ok()?;
        (main > 0.0
            && cross > 0.0
            && tree
                .store
                .root
                .is_some_and(|root| tree.contains(root, viewport)))
        .then_some((viewport, main, cross, self.axis.dimensions(x, y).0))
    }

    pub(super) fn tick(&mut self, tree: &mut Tree, id: DriverId) -> ListBindBatch {
        let mut batch = ListBindBatch {
            id,
            binds: Vec::new(),
            pin_index: None,
            end_reached: false,
        };
        let Some((viewport, main, cross, offset)) = self.sample(tree) else {
            return batch;
        };
        let prediction = tree.list_scroll_prediction(viewport, self.axis == ListAxis::Horizontal);
        let delta = offset - self.previous_offset;
        let mut replace_window = self.force;
        if self.force
            || !self.covers(offset, main)
            || prediction.is_some_and(|future| !self.covers(future, main))
        {
            let fling = tree
                .fling_target(viewport)
                .map(|(x, y)| self.axis.dimensions(x, y).0)
                .or(prediction);
            let lead = (delta.abs() > HEIGHT_EPS).then_some(offset + delta.signum() * main);
            let far = match (fling, lead) {
                (Some(a), Some(b)) if delta > 0.0 => Some(a.max(b)),
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let logical = self.logical_offset(offset, main).max(0.0);
            let item_offset = (logical - self.layout.header_extent).max(0.0);
            let item_view = (logical + main - self.layout.header_extent).clamp(0.0, main);
            let prefix = self.window_prefix();
            let next = window_range_for_offset(
                prefix,
                item_offset,
                item_view,
                self.overscan,
                far.map(|value| self.logical_items_offset(value, main)),
            );
            let mut range = if self.force {
                next
            } else {
                let previous = if self.has_row_prefix() {
                    self.row_window(self.range)
                } else {
                    self.range
                };
                stabilize_window(prefix, previous, next, self.overscan)
            };
            range.start = (range.start * self.cols()).min(self.len as usize);
            range.end = (range.end * self.cols()).min(self.len as usize);
            replace_window |= self.range != range;
            self.range = range;
            self.force = false;
        }
        self.previous_offset = offset;

        let mut unbound = Vec::new();
        for (id, slot) in self.slots.iter_mut().enumerate() {
            let Some(index) = slot.index else { continue };
            if (self.range.start..self.range.end).contains(&(index as usize))
                || slot
                    .node
                    .zip(tree.focused())
                    .is_some_and(|(node, focused)| tree.contains(node, focused))
            {
                continue;
            }
            self.by_index.remove(&index);
            slot.index = None;
            let id = crate::cast::u32_from_usize(id);
            self.free_slots.push(id);
            unbound.push((id, slot.rendered.take().is_some()));
        }
        for index in self.range.start..self.range.end {
            let index = crate::cast::u32_from_usize(index);
            let id = *self.by_index.entry(index).or_insert_with(|| {
                let id = self.free_slots.pop().unwrap_or_else(|| {
                    let id = crate::cast::u32_from_usize(self.slots.len());
                    self.slots.push(Slot::default());
                    id
                });
                self.slots[id as usize].index = Some(index);
                id
            });
            if self.slots[id as usize].rendered != Some(index) {
                batch.binds.push((id, index_value(Some(index))));
            }
        }
        for (id, was_rendered) in unbound {
            let slot = &self.slots[id as usize];
            if slot.index.is_some() {
                // A same-turn rebind keeps the recorded owner but drops input from the old item.
                if let Some(node) = slot.node {
                    tree.conceal_list_cell_interactions(node);
                }
            } else {
                if let Some(node) = slot.node {
                    tree.set_cell_spare(node, true);
                }
                if was_rendered {
                    batch.binds.push((id, -1));
                }
            }
        }
        let pin = self.sticky_at(offset, main).0;
        if self.pin.index != pin || self.pin.rendered != pin {
            self.pin.index = pin;
            self.pin.rendered = None;
            if let Some(node) = self.pin.node {
                tree.set_cell_spare(node, true);
            }
            batch.pin_index = Some(index_value(pin));
        }
        if !self.blocked
            && self.len != 0
            && self.end_length != Some(self.len)
            && near_end(self.range.end, self.len as usize, self.overscan)
        {
            self.end_length = Some(self.len);
            batch.end_reached = true;
        }
        if replace_window || !batch.binds.is_empty() || batch.pin_index.is_some() {
            self.place_cells(tree, offset, main, cross);
        } else if delta != 0.0 {
            self.place_chrome(tree, offset, main, cross);
        }
        batch
    }

    fn sticky_at(&self, offset: f32, view: f32) -> (Option<u32>, Option<f32>) {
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

    fn rebuild_prefix(&mut self) {
        let estimate = self.estimate * self.scale;
        let count = self.len as usize;
        self.prefix.rebuild_estimated(
            count,
            estimate,
            self.sizes
                .iter()
                .map(|(&index, &extent)| (index as usize, extent)),
        );
        if self.has_row_prefix() {
            let cols = self.cols();
            let gap = self.layout.main_gap;
            let rows = count.div_ceil(cols);
            let prefix = &self.prefix;
            if prefix.is_uniform() && gap == 0.0 {
                self.row_prefix.reset_estimate(rows, estimate);
            } else {
                self.row_prefix
                    .rebuild_from((0..rows).map(|row| row_extent_at(prefix, cols, gap, row)));
            }
        }
    }

    pub fn layout_and_measure(&mut self, tree: &mut Tree) -> bool {
        let Some(viewport) = self.nodes.viewport else {
            return false;
        };
        let axis = ListAxis::for_viewport(tree, viewport);
        let axis_changed = axis != self.axis;
        self.axis = axis;
        self.layout.axis = axis;
        let Some((viewport, main, cross, mut offset)) = self.sample(tree) else {
            return false;
        };
        let scale = tree.text_scale();
        let resized = cross != self.placed_w || main != self.placed_h;
        let dirty_cell = || {
            tree.has_dirty_cells()
                && self
                    .slots
                    .iter()
                    .chain([&self.pin])
                    .filter_map(Slot::bound)
                    .map(|(_, node)| node)
                    .chain([self.nodes.header, self.nodes.footer].into_iter().flatten())
                    .chain(self.nodes.empty.filter(|_| self.len == 0))
                    .any(|node| tree.is_cell_dirty(node))
        };
        if !self.force
            && !self.pending_measure
            && self.pending_scroll_to.is_none()
            && self.pending_anchor.is_none()
            && !axis_changed
            && !resized
            && scale == self.scale
            && !dirty_cell()
        {
            return false;
        }
        self.pending_measure = false;
        let idle = self.placed
            && tree.scroll_phase(viewport).ok() == Some(crate::motion::ScrollPhase::Idle);
        let updated = self
            .pending_anchor
            .take()
            .filter(|(from, _)| idle && (*from - offset).abs() <= HEIGHT_EPS);
        let logical_up = self.logical_offset(offset, main) + HEIGHT_EPS
            < self.logical_offset(self.previous_offset, main);
        let anchor = (idle || self.placed && logical_up)
            .then(|| self.anchor(updated.map_or(offset, |(_, to)| to)))
            .flatten();
        let mut changed = resized || updated.is_some();
        if axis_changed || cross != self.placed_w || scale != self.scale {
            self.scale = scale;
            self.sizes.clear();
            self.rebuild_prefix();
            changed = true;
        }
        self.placed_w = cross;
        self.placed_h = main;
        self.placed = true;
        for (node, extent, visible) in [
            (self.nodes.header, &mut self.layout.header_extent, true),
            (self.nodes.footer, &mut self.layout.footer_extent, true),
            (self.nodes.empty, &mut self.empty_extent, self.len == 0),
        ] {
            if let Some(node) = node {
                tree.set_cell_spare(node, !visible);
                let next = if visible {
                    measured(tree, node, axis, cross)
                } else {
                    Some(0.0)
                };
                if let Some(next) = next
                    && *extent != next
                {
                    *extent = next;
                    changed = true;
                }
            }
        }

        let cols = self.cols();
        let cell_cross = self.cell_cross(cross);
        let has_row_prefix = self.has_row_prefix();
        for slot in &self.slots {
            if let Some((index, node)) = slot.bound()
                && let Some(extent) = measured(tree, node, axis, cell_cross)
            {
                if extent.is_nan() {
                    self.sizes.remove(&index);
                } else {
                    self.sizes.insert(index, extent);
                }
                let index = index as usize;
                let prev = self.prefix.height_at(index);
                if (extent - prev).abs() > f32::EPSILON {
                    self.prefix.add(index, extent - prev);
                    if has_row_prefix {
                        let row = index / cols;
                        let next = self.row_extent(row);
                        self.row_prefix
                            .add(row, next - self.row_prefix.height_at(row));
                    }
                    changed = true;
                }
                tree.set_cell_spare(node, false);
            }
        }
        if let Some((_, node)) = self.pin.bound()
            && measured(tree, node, axis, cell_cross).is_some()
        {
            tree.set_cell_spare(node, false);
        }

        if let Some(content) = self.nodes.content {
            let (w, h) = axis.dimensions(self.total_extent(), cross);
            tree.set_list_content_extent(viewport, content, w, h);
        } else if axis == ListAxis::Vertical {
            let _ = tree.set_content_min(viewport, self.total_extent());
        }
        let limit = (self.total_extent() - main).max(0.0);
        let mut target = if let Some((index, inside)) = anchor {
            self.anchored_offset(index, inside).clamp(0.0, limit)
        } else {
            updated
                .map_or(offset, |(_, target)| target)
                .clamp(0.0, limit)
        };
        if let Some(mut pending) = self.pending_scroll_to.take()
            && let Some(next) = self.offset_for_index(pending.index as usize, pending.align, main)
        {
            if pending.animated {
                if changed {
                    let (x, y) = axis.dimensions(next, 0.0);
                    let _ = tree.scroll_to(viewport, x, y, None, None);
                }
            } else {
                target = next;
            }
            pending.passes_left -= 1;
            if pending.passes_left > 0 && !self.sizes.contains_key(&pending.index) {
                self.pending_scroll_to = Some(pending);
            }
        }
        if (target - offset).abs() > HEIGHT_EPS {
            let (x, y) = axis.dimensions(target, 0.0);
            if tree.set_scroll_offset(viewport, x, y).is_ok() {
                offset = target;
                changed = true;
            }
        }
        self.force |= changed;
        self.place_cells(tree, offset, main, cross);
        changed
    }

    fn cell_cross(&self, cross: f32) -> f32 {
        let cols = f32::from(self.layout.columns.get());
        ((cross - (cols - 1.0) * self.layout.cross_gap) / cols).max(0.0)
    }

    fn place_cells(&self, tree: &mut Tree, offset: f32, main: f32, cross: f32) {
        let total = self.total_extent();
        let cell_cross = self.cell_cross(cross);
        let rtl = self.layout.rtl;
        let mirror_main = rtl && self.axis == ListAxis::Horizontal;
        let position = |start, extent, cross| {
            let main = if mirror_main {
                total - start - extent
            } else {
                start
            };
            self.axis.dimensions(main, cross)
        };
        let mut order = Vec::with_capacity(self.by_index.len() + 3);
        if let Some(node) = self.nodes.header {
            let (x, y) = position(0.0, self.layout.header_extent, 0.0);
            tree.set_cell_origin(node, x, y);
            order.push(node);
        }
        let pin = self
            .pin
            .bound()
            .filter(|&(_, node)| tree.is_cell_ready(node));
        let mut cells: Vec<_> = self.slots.iter().filter_map(Slot::bound).collect();
        cells.sort_unstable_by_key(|&(index, _)| index);
        for (index, node) in cells {
            let col = index as usize % self.cols();
            let col = if rtl && self.axis == ListAxis::Vertical {
                self.cols() - col - 1
            } else {
                col
            };
            let cross = f32::from(u16::try_from(col).unwrap_or(u16::MAX))
                * (cell_cross + self.layout.cross_gap);
            let extent = self
                .sizes
                .get(&index)
                .copied()
                .unwrap_or_else(|| self.item_main_size(index as usize));
            let (x, y) = position(self.sticky_start(index as usize), extent, cross);
            tree.set_cell_origin(node, x, y);
            let _ = tree.set_cull_paint(node, pin.is_some_and(|(pinned, _)| pinned == index));
            order.push(node);
        }
        if let Some(node) = self.nodes.empty
            && self.len == 0
        {
            let (x, y) = position(self.layout.header_extent, self.empty_extent, 0.0);
            tree.set_cell_origin(node, x, y);
            order.push(node);
        }
        if let Some(node) = self.nodes.footer {
            let (x, y) = position(
                total - self.layout.footer_extent,
                self.layout.footer_extent,
                0.0,
            );
            tree.set_cell_origin(node, x, y);
            order.push(node);
        }
        if let Some(content) = self.nodes.content {
            tree.set_list_child_order(content, order);
        }
        self.place_chrome(tree, offset, main, cross);
    }

    fn place_chrome(&self, tree: &mut Tree, offset: f32, main: f32, cross: f32) {
        let total = self.total_extent();
        let mirror_main = self.layout.rtl && self.axis == ListAxis::Horizontal;
        let pin = self
            .pin
            .bound()
            .filter(|&(_, node)| tree.is_cell_ready(node));
        if let Some(container) = self.nodes.pin {
            let (extent, translate) = if let Some((_, node)) = pin {
                let extent = tree
                    .rect(node)
                    .map_or(0.0, |rect| self.axis.dimensions(rect.w, rect.h).0);
                let (_, next) = self.sticky_at(offset, main);
                let shift = sticky_translate(next, self.logical_offset(offset, main), extent);
                let (x, y) = self
                    .axis
                    .dimensions(if mirror_main { main - extent } else { 0.0 }, 0.0);
                tree.set_cell_origin(node, x, y);
                (extent, if mirror_main { -shift } else { shift })
            } else {
                (0.0, 0.0)
            };
            let (w, h) = self.axis.dimensions(extent, cross);
            tree.set_list_container_extent(container, w, h);
            let (x, y) = self.axis.dimensions(translate, 0.0);
            let _ = tree.set_transform(container, x, y, 0.0, 1.0);
        }
        let (x, y) = self.axis.dimensions(thumb_offset(main, total, offset), 0.0);
        if let Some(id) = self.nodes.v_thumb {
            let _ = tree.set_transform(id, 0.0, y, 0.0, 1.0);
        }
        if let Some(id) = self.nodes.h_thumb {
            let _ = tree.set_transform(id, x, 0.0, 0.0, 1.0);
        }
    }

    pub(super) fn wants_frame(&self, tree: &Tree) -> bool {
        (self.force || self.pending_measure) && self.sample(tree).is_some()
    }

    pub(super) fn compositor_window(&self, tree: &Tree) -> Option<ListCompositorWindow> {
        let (_, view, _, offset) = self.sample(tree)?;
        if self.axis == ListAxis::Horizontal || self.blocked || !tree.motion_active() {
            return None;
        }
        for index in self.range.start..self.range.end {
            let slot = self.by_index.get(&crate::cast::u32_from_usize(index))?;
            let (_, node) = self.slots[*slot as usize].bound()?;
            let rect = tree.node(node).ok()?;
            if !tree.is_cell_ready(node)
                || rect.h() <= 0.0
                || (rect.y() - self.sticky_start(index)).abs() > HEIGHT_EPS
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
        let top = if self.range.start == 0 {
            0.0
        } else {
            self.sticky_start(self.range.start)
        };
        let bottom = if self.range.end == self.len as usize {
            self.total_extent()
        } else {
            self.sticky_start(self.range.end) - self.layout.main_gap
        };
        let low = pin.map_or(top, |index| top.max(self.sticky_start(index as usize)));
        let high = next_start.map_or(bottom - view, |start| (bottom - view).min(start));
        if high < low || offset + HEIGHT_EPS < low || offset - HEIGHT_EPS > high {
            return None;
        }
        let slack = (view * 0.25).min(((bottom - top - view).max(0.0)) * 0.5);
        let sticky = match (pin, next_start) {
            (Some(index), Some(start)) => Some(ListCompositorLink {
                node: self.nodes.pin?,
                factor: -1.0,
                offset: start
                    - self
                        .pin
                        .node
                        .and_then(|node| tree.rect(node).ok())
                        .map_or(self.item_main_size(index as usize), |r| r.h),
                maximum: Some(0.0),
            }),
            _ => None,
        };
        Some(ListCompositorWindow {
            bounds: [low, high],
            prefetch_edges: [
                (self.range.start > 0).then_some(top + slack),
                (self.range.end < self.len as usize).then_some(bottom - view - slack),
            ],
            vertical_thumb: self.nodes.v_thumb.map(|node| ListCompositorLink {
                node,
                factor: thumb_offset(view, self.total_extent(), 1.0),
                offset: 0.0,
                maximum: None,
            }),
            horizontal_thumb: None,
            sticky,
        })
    }
}

fn index_value(index: Option<u32>) -> i32 {
    index.map_or(-1, |index| i32::try_from(index).unwrap_or(i32::MAX))
}

fn measured(tree: &mut Tree, node: NodeId, axis: ListAxis, cross: f32) -> Option<f32> {
    let (w, h) = tree.layout_list_cell(node, axis, cross).ok()?;
    Some(axis.dimensions(w, h).0)
}

fn row_extent_at(prefix: &PrefixHeights, cols: usize, main_gap: f32, row: usize) -> f32 {
    let start = row * cols;
    let total_rows = prefix.len().div_ceil(cols);
    let end = (start + cols).min(prefix.len());
    let gap = if row + 1 < total_rows { main_gap } else { 0.0 };
    (start..end)
        .map(|i| prefix.height_at(i))
        .fold(0.0, f32::max)
        + gap
}

#[cfg(test)]
mod tests {
    use super::{ListAlign, ListDiff, ListDriver};
    use crate::{text::MonoShaper, tree::Tree};
    use std::hint::black_box;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore]
    fn bench_list_rebuild_offsets() {
        let mut samples = Vec::with_capacity(9);
        let mut tree = Tree::new(MonoShaper::default());
        for round in 0..9 {
            let mut driver = ListDriver::new(4, 44.0);
            let start = Instant::now();
            driver.apply_diff(
                &mut tree,
                ListDiff::Splice {
                    at: 0,
                    removed: 0,
                    added: 10_000,
                    new_len: 10_000,
                },
            );
            black_box(driver.offset_for_index(7_500, ListAlign::Start, 800.0));
            let took = start.elapsed();
            if round > 0 {
                samples.push(took);
            }
        }
        samples.sort_unstable();
        let fmt = |d: Duration| -> String {
            let ns = d.as_secs_f64() * 1e9;
            if ns >= 1e6 {
                format!("{:.2}ms", ns / 1e6)
            } else {
                format!("{:.2}µs", ns / 1e3)
            }
        };
        println!(
            "  list_rebuild_10k: min {}, median {}",
            fmt(samples[0]),
            fmt(samples[samples.len() / 2])
        );
    }
}

//! Virtual list state machine. Tick reads the tree directly.

mod diff;
mod layout;
mod types;
mod viewability;
mod window;

pub use types::{
    DEFAULT_MAX_POOL_PER_TYPE, ListAlign, ListAnimationConfig, ListAxis, ListConfigError, ListDiff,
    ListLayout, ListLayoutMode, ListNodes, ListRangeUpdate, ListSeparator, ListSlotBind,
    ListTypePatch, ListViewabilityConfig, ListViewabilityUpdate, PIN_SLOT,
};
use types::{DyingSlot, PendingScrollToIndex, SCROLL_TO_PASSES, Slot};

use rustc_hash::{FxHashMap, FxHashSet};

use crate::tree::{NodeId, Tree};

use super::layout_engine::LayoutPlan;
use super::prefix::PrefixHeights;
use super::set::{DriverId, ListBindBatch};
use super::window::{
    HEIGHT_EPS, WindowRange, estimate_height, near_end, stabilize_window, window_range_for_offset,
};

pub struct ListDriver {
    axis: ListAxis,
    layout: ListLayout,
    overscan: usize,
    estimate: f32,
    scale: f32,
    blocked: bool,
    max_pool_per_type: u16,
    nodes: ListNodes,
    len: u32,
    sizes: FxHashMap<u32, f32>,
    item_types: Vec<u16>,
    sticky: Vec<u32>,
    slots: Vec<Slot>,
    by_index: FxHashMap<u32, u32>,
    free_slots: FxHashMap<u16, Vec<u32>>,
    retired_slots: Vec<u32>,
    pending_unbinds: Vec<ListSlotBind>,
    pin: Slot,
    empty_extent: f32,
    pending_anchor: Option<(f32, f32)>,
    pending_scroll_to: Option<PendingScrollToIndex>,
    prefix: PrefixHeights,
    row_prefix: PrefixHeights,
    plan: LayoutPlan,
    inverted_anchored: bool,
    range: WindowRange,
    observe_range: bool,
    last_range_update: Option<ListRangeUpdate>,
    viewability: Option<ListViewabilityConfig>,
    viewable_confirmed: FxHashSet<u32>,
    viewable_pending: FxHashMap<u32, f64>,
    pending_viewability_exits: Vec<u32>,
    has_interacted: bool,
    animation: ListAnimationConfig,
    dying_slots: Vec<DyingSlot>,
    prev_origins: FxHashMap<u32, (f32, f32)>,
    pending_inserts: FxHashSet<u32>,
    placed_w: f32,
    placed_h: f32,
    previous_offset: f32,
    previous_end: Option<f32>,
    end_length: Option<u32>,
    force: bool,
    pub(super) pending_measure: bool,
    pub(super) placed: bool,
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
            max_pool_per_type: DEFAULT_MAX_POOL_PER_TYPE,
            nodes: ListNodes::default(),
            len: 0,
            sizes: FxHashMap::default(),
            item_types: Vec::new(),
            sticky: Vec::new(),
            slots: Vec::new(),
            by_index: FxHashMap::default(),
            free_slots: FxHashMap::default(),
            retired_slots: Vec::new(),
            pending_unbinds: Vec::new(),
            pin: Slot::default(),
            empty_extent: 0.0,
            pending_anchor: None,
            pending_scroll_to: None,
            prefix: PrefixHeights::default(),
            row_prefix: PrefixHeights::default(),
            plan: LayoutPlan::default(),
            inverted_anchored: false,
            range: WindowRange::EMPTY,
            observe_range: false,
            last_range_update: None,
            viewability: None,
            viewable_confirmed: FxHashSet::default(),
            viewable_pending: FxHashMap::default(),
            pending_viewability_exits: Vec::new(),
            has_interacted: false,
            animation: ListAnimationConfig::default(),
            dying_slots: Vec::new(),
            prev_origins: FxHashMap::default(),
            pending_inserts: FxHashSet::default(),
            placed_w: -1.0,
            placed_h: -1.0,
            previous_offset: 0.0,
            previous_end: None,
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

    pub fn configure(
        &mut self,
        estimate: f32,
        overscan: i32,
        blocked: bool,
        max_pool_per_type: u16,
    ) {
        let overscan = overscan.max(0) as usize;
        let max_pool_per_type = max_pool_per_type.max(1);
        self.force |= self.overscan != overscan
            || self.blocked != blocked
            || self.max_pool_per_type != max_pool_per_type;
        self.overscan = overscan;
        self.blocked = blocked;
        self.max_pool_per_type = max_pool_per_type;
        let estimate = estimate_height(estimate);
        if self.estimate != estimate {
            self.estimate = estimate;
            self.rebuild_prefix();
            self.force = true;
        }
    }

    pub fn set_observe_range(&mut self, observe: bool) -> bool {
        if self.observe_range == observe {
            return false;
        }
        self.observe_range = observe;
        if !observe {
            self.last_range_update = None;
        } else {
            self.force = true;
        }
        true
    }

    pub fn set_viewability(&mut self, config: Option<ListViewabilityConfig>) -> bool {
        if self.viewability == config {
            return false;
        }
        self.viewability = config;
        if config.is_none() {
            self.viewable_confirmed.clear();
            self.viewable_pending.clear();
            self.pending_viewability_exits.clear();
        } else {
            self.force = true;
        }
        true
    }

    pub fn set_animation(&mut self, tree: &mut Tree, config: ListAnimationConfig) -> bool {
        if config.enabled
            && (!config.stiffness.is_finite()
                || config.stiffness <= 0.0
                || !config.damping.is_finite()
                || config.damping <= 0.0)
        {
            return false;
        }
        if self.animation == config {
            return false;
        }
        self.animation = config;
        if !config.enabled {
            self.reap_dying_slots(tree, true, None);
            self.prev_origins.clear();
            self.pending_inserts.clear();
        }
        true
    }

    pub(super) fn item_type(&self, index: u32) -> u16 {
        self.item_types.get(index as usize).copied().unwrap_or(0)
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
            if self.layout.follow_end != layout.follow_end
                || self.axis != layout.axis
                || self.layout.inverted != layout.inverted
            {
                self.previous_end = None;
            }
            if layout.inverted && !self.layout.inverted {
                self.inverted_anchored = false;
            }
            if self.axis != layout.axis
                || self.layout.columns != layout.columns
                || self.layout.cross_gap != layout.cross_gap
                || self.layout.mode != layout.mode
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

    pub(super) fn tick(&mut self, tree: &mut Tree, id: DriverId) -> ListBindBatch {
        let mut batch = ListBindBatch {
            id,
            window: 0..0,
            binds: Vec::new(),
            pin_index: None,
            retired: Vec::new(),
            end_reached: false,
            range_update: None,
            viewability: None,
        };
        let Some((viewport, main, cross, offset)) = self.sample(tree) else {
            return batch;
        };
        let had_dying = !self.dying_slots.is_empty();
        self.reap_dying_slots(tree, false, Some(&mut batch.binds));
        let delta = offset - self.previous_offset;
        let logical_delta =
            self.logical_offset(offset, main) - self.logical_offset(self.previous_offset, main);

        let replace_window = self.refresh_window(tree, viewport, offset, main, delta);
        self.previous_offset = offset;
        batch.window = crate::cast::u32_from_usize(self.range.start)
            ..crate::cast::u32_from_usize(self.range.end);

        self.reconcile_slots(tree, &mut batch);
        self.sync_sticky_pin(tree, offset, main, &mut batch);
        self.record_range_and_viewability(
            tree,
            viewport,
            offset,
            main,
            delta,
            logical_delta,
            &mut batch,
        );

        if replace_window || !batch.binds.is_empty() || batch.pin_index.is_some() || had_dying {
            self.place_cells(tree, offset, main, cross);
        } else if delta != 0.0 {
            self.place_chrome(tree, offset, main, cross);
        }
        batch
    }

    fn refresh_window(
        &mut self,
        tree: &Tree,
        viewport: NodeId,
        offset: f32,
        main: f32,
        delta: f32,
    ) -> bool {
        let horizontal = self.axis == ListAxis::Horizontal;
        let (max_x, max_y) = tree.scroll_limits(viewport);
        let max_limit = if horizontal { max_x } else { max_y };
        let prediction = tree
            .motion
            .list_scroll_prediction(viewport, horizontal, max_limit);
        let mut replace_window = self.force;
        if !(self.force
            || !self.covers(offset, main)
            || prediction.is_some_and(|future| !self.covers(future, main)))
        {
            return replace_window;
        }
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
        let far_items = far.map(|value| self.logical_items_offset(value, main));
        let range = if self.plan.uses_masonry() {
            self.plan
                .masonry_window_range(item_offset, item_view, self.overscan, far_items)
        } else {
            let prefix = self.window_prefix();
            let next =
                window_range_for_offset(prefix, item_offset, item_view, self.overscan, far_items);
            let mut range = if self.force {
                next
            } else {
                let previous = if self.has_row_prefix() || self.plan.uses_span_grid() {
                    self.row_window(self.range)
                } else {
                    self.range
                };
                stabilize_window(prefix, previous, next, self.overscan)
            };
            if self.plan.uses_span_grid() {
                self.plan.span_row_to_item_range(range)
            } else {
                range.start = (range.start * self.cols()).min(self.len as usize);
                range.end = (range.end * self.cols()).min(self.len as usize);
                range
            }
        };
        replace_window |= self.range != range;
        self.range = range;
        self.force = false;
        replace_window
    }

    fn reconcile_slots(&mut self, tree: &mut Tree, batch: &mut ListBindBatch) {
        let mut unbound = Vec::new();
        for (id, slot) in self.slots.iter_mut().enumerate() {
            let Some(index) = slot.index else { continue };
            if (self.range.start..self.range.end).contains(&(index as usize))
                || slot
                    .node
                    .zip(tree.focused())
                    .is_some_and(|(node, focused)| tree.store.nodes.contains(node, focused))
            {
                continue;
            }
            self.by_index.remove(&index);
            slot.index = None;
            let id = crate::cast::u32_from_usize(id);
            self.free_slots.entry(slot.type_id).or_default().push(id);
            unbound.push((id, slot.type_id, slot.rendered.take().is_some()));
        }
        for index in self.range.start..self.range.end {
            let index = crate::cast::u32_from_usize(index);
            let kind = self.item_type(index);
            let id = *self.by_index.entry(index).or_insert_with(|| {
                let id = self
                    .free_slots
                    .get_mut(&kind)
                    .and_then(Vec::pop)
                    .unwrap_or_else(|| {
                        if let Some(reused) = self.retired_slots.pop() {
                            self.slots[reused as usize] = Slot {
                                type_id: kind,
                                ..Slot::default()
                            };
                            reused
                        } else {
                            let id = crate::cast::u32_from_usize(self.slots.len());
                            self.slots.push(Slot {
                                type_id: kind,
                                ..Slot::default()
                            });
                            id
                        }
                    });
                self.slots[id as usize].index = Some(index);
                self.slots[id as usize].type_id = kind;
                self.slots[id as usize].retired = false;
                id
            });
            if self.slots[id as usize].rendered != Some(index) {
                batch.binds.push(ListSlotBind {
                    slot: id,
                    index: index_value(Some(index)),
                    type_id: kind,
                });
            }
        }
        for (id, type_id, was_rendered) in unbound {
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
                    batch.binds.push(ListSlotBind {
                        slot: id,
                        index: -1,
                        type_id,
                    });
                }
            }
        }
        for bind in self.pending_unbinds.drain(..) {
            let slot = &self.slots[bind.slot as usize];
            if slot.index.is_some() {
                if let Some(node) = slot.node {
                    tree.conceal_list_cell_interactions(node);
                }
            } else if !slot.retired {
                batch.binds.push(bind);
            }
        }
        let max_per_type = usize::from(self.max_pool_per_type);
        for bucket in self.free_slots.values_mut() {
            while bucket.len() > max_per_type {
                if let Some(id) = bucket.pop() {
                    let slot = &mut self.slots[id as usize];
                    if !slot.retired {
                        if let Some(node) = slot.node.take() {
                            tree.set_cell_spare(node, true);
                        }
                        slot.index = None;
                        slot.rendered = None;
                        slot.retired = true;
                        self.retired_slots.push(id);
                        batch.retired.push(id);
                    }
                }
            }
        }
    }

    fn sync_sticky_pin(
        &mut self,
        tree: &mut Tree,
        offset: f32,
        main: f32,
        batch: &mut ListBindBatch,
    ) {
        let pin = self.sticky_at(offset, main).0;
        let pin_type = pin.map_or(self.pin.type_id, |idx| self.item_type(idx));
        if self.pin.index != pin || self.pin.rendered != pin || self.pin.type_id != pin_type {
            self.pin.index = pin;
            self.pin.rendered = None;
            self.pin.type_id = pin_type;
            if let Some(node) = self.pin.node {
                tree.set_cell_spare(node, true);
            }
            batch.pin_index = Some((index_value(pin), pin_type));
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "staged tick helper forwards the frame's scalar scroll sample"
    )]
    fn record_range_and_viewability(
        &mut self,
        tree: &Tree,
        viewport: NodeId,
        offset: f32,
        main: f32,
        delta: f32,
        logical_delta: f32,
        batch: &mut ListBindBatch,
    ) {
        if !self.blocked
            && self.len != 0
            && self.end_length != Some(self.len)
            && near_end(self.range.end, self.len as usize, self.overscan)
        {
            self.end_length = Some(self.len);
            batch.end_reached = true;
        }
        let visible = self.visible_range_at(offset, main);
        if self.observe_range {
            let direction = if logical_delta > HEIGHT_EPS {
                1
            } else if logical_delta < -HEIGHT_EPS {
                -1
            } else {
                0
            };
            let prefetch = if direction < 0 {
                batch.window.start..visible.start
            } else {
                visible.end..batch.window.end
            };
            let update = ListRangeUpdate {
                visible: visible.clone(),
                mounted: batch.window.clone(),
                prefetch,
                direction,
            };
            if self.last_range_update.as_ref() != Some(&update) {
                self.last_range_update = Some(update.clone());
                batch.range_update = Some(update);
            }
        }
        if self.viewability.is_some() {
            batch.viewability =
                self.update_viewability(tree, viewport, offset, main, &visible, delta);
        }
    }
}

pub(super) fn index_value(index: Option<u32>) -> i32 {
    index.map_or(-1, |index| i32::try_from(index).unwrap_or(i32::MAX))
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

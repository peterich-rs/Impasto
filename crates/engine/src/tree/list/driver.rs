//! Virtual list state machine. Tick reads the tree directly.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::motion::{AnimProp, ScrollPhase, Spring};
use crate::scene::CompositorTrackId;
use crate::tree::compositor_motion::{ListCompositorLink, ListCompositorWindow};
use crate::tree::store::ListSeparatorCommands;
use crate::tree::{NodeId, Tree};

use super::layout_engine::LayoutPlan;

use super::prefix::PrefixHeights;
use super::set::{DriverId, ListBindBatch};
use super::window::{
    HEIGHT_EPS, WindowRange, estimate_height, near_end, stabilize_window, sticky_translate,
    thumb_offset, window_covers, window_range_for_offset,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListLayoutMode {
    #[default]
    Linear,
    Masonry,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListSeparator {
    pub thickness: f32,
    pub color: [u8; 4],
    pub inset_start: f32,
    pub inset_end: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListLayout {
    pub axis: ListAxis,
    pub columns: std::num::NonZeroU16,
    pub main_gap: f32,
    pub cross_gap: f32,
    pub rtl: bool,
    pub follow_end: bool,
    pub header_extent: f32,
    pub footer_extent: f32,
    pub mode: ListLayoutMode,
    pub inverted: bool,
    pub snap_to_item: Option<ListAlign>,
    pub separator: Option<ListSeparator>,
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
        if let Some(sep) = self.separator
            && (!sep.thickness.is_finite()
                || sep.thickness < 0.0
                || !sep.inset_start.is_finite()
                || sep.inset_start < 0.0
                || !sep.inset_end.is_finite()
                || sep.inset_end < 0.0)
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
            follow_end: false,
            header_extent: 0.0,
            footer_extent: 0.0,
            mode: ListLayoutMode::Linear,
            inverted: false,
            snap_to_item: None,
            separator: None,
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
    /// O(1) single-item reorder.
    Move { from: u32, to: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListTypePatch {
    Splice {
        at: u32,
        removed: u32,
        added: Vec<u16>,
    },
    Set {
        index: u32,
        type_id: u16,
    },
    Move {
        from: u32,
        to: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListAnimationConfig {
    pub enabled: bool,
    pub stiffness: f32,
    pub damping: f32,
    pub insert: bool,
    pub remove: bool,
    pub move_items: bool,
}

impl Default for ListAnimationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            stiffness: 300.0,
            damping: 28.0,
            insert: true,
            remove: true,
            move_items: true,
        }
    }
}

struct DyingSlot {
    slot: u32,
    node: NodeId,
    type_id: u16,
    x: f32,
    y: f32,
    track: CompositorTrackId,
}

const SCROLL_TO_PASSES: u8 = 8;
pub const PIN_SLOT: u32 = u32::MAX;
pub const DEFAULT_MAX_POOL_PER_TYPE: u16 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListSlotBind {
    pub slot: u32,
    pub index: i32,
    pub type_id: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListRangeUpdate {
    pub visible: std::ops::Range<u32>,
    pub mounted: std::ops::Range<u32>,
    pub prefetch: std::ops::Range<u32>,
    pub direction: i8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListViewabilityConfig {
    pub item_visible_percent_threshold: f32,
    pub minimum_view_time_ms: f64,
    pub wait_for_interaction: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListViewabilityUpdate {
    pub viewable: Vec<u32>,
    pub entered: Vec<u32>,
    pub exited: Vec<u32>,
}

#[derive(Default)]
struct Slot {
    node: Option<NodeId>,
    index: Option<u32>,
    rendered: Option<u32>,
    type_id: u16,
    retired: bool,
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

    pub fn patch_item_types(&mut self, tree: &mut Tree, patch: ListTypePatch) -> Vec<(u32, i32)> {
        if self.item_types.is_empty()
            && !matches!(
                patch,
                ListTypePatch::Set { .. } | ListTypePatch::Splice { .. }
            )
        {
            return Vec::new();
        }
        match patch {
            ListTypePatch::Splice { at, removed, added } => {
                if self.item_types.is_empty() && added.iter().all(|&t| t == 0) {
                    return Vec::new();
                }
                if self.item_types.is_empty() {
                    let prev_len = (self.len as usize)
                        .saturating_add(removed as usize)
                        .saturating_sub(added.len());
                    self.item_types.resize(prev_len, 0);
                }
                let at = (at as usize).min(self.item_types.len());
                let end = (at + removed as usize).min(self.item_types.len());
                self.item_types.splice(at..end, added);
                self.item_types.resize(self.len as usize, 0);
            }
            ListTypePatch::Set { index, type_id } => {
                if self.item_types.is_empty() && type_id == 0 {
                    return Vec::new();
                }
                if self.item_types.is_empty() {
                    self.item_types.resize(self.len as usize, 0);
                }
                if let Some(slot) = self.item_types.get_mut(index as usize) {
                    *slot = type_id;
                }
            }
            ListTypePatch::Move { from, to } => {
                if let (Some(item), true) = (
                    (from as usize)
                        .checked_sub(0)
                        .filter(|&i| i < self.item_types.len()),
                    (to as usize) < self.item_types.len(),
                ) {
                    let moved = self.item_types.remove(item);
                    self.item_types.insert(to as usize, moved);
                }
            }
        }
        self.reconcile_slot_types(tree)
    }

    pub fn set_item_types(&mut self, tree: &mut Tree, types: Vec<u16>) -> Vec<(u32, i32)> {
        if self.item_types == types {
            return Vec::new();
        }
        self.item_types = types;
        self.reconcile_slot_types(tree)
    }

    fn reconcile_slot_types(&mut self, tree: &mut Tree) -> Vec<(u32, i32)> {
        let mut shifts = Vec::new();
        for (id, slot) in self.slots.iter_mut().enumerate() {
            let Some(index) = slot.index else { continue };
            let next_type = self.item_types.get(index as usize).copied().unwrap_or(0);
            if slot.type_id != next_type {
                self.by_index.remove(&index);
                slot.index = None;
                let was_rendered = slot.rendered.take().is_some();
                if let Some(node) = slot.node {
                    tree.set_cell_spare(node, true);
                }
                let id = crate::cast::u32_from_usize(id);
                self.free_slots.entry(slot.type_id).or_default().push(id);
                if was_rendered {
                    self.pending_unbinds.push(ListSlotBind {
                        slot: id,
                        index: -1,
                        type_id: slot.type_id,
                    });
                    shifts.push((id, -1));
                }
                self.force = true;
            }
        }
        shifts
    }

    fn reap_dying_slots(
        &mut self,
        tree: &mut Tree,
        force_all: bool,
        mut batch_binds: Option<&mut Vec<ListSlotBind>>,
    ) {
        if self.dying_slots.is_empty() {
            return;
        }
        let scrolling = self.nodes.viewport.is_some_and(|vp| {
            matches!(
                tree.scroll_phase(vp),
                Ok(ScrollPhase::Dragging | ScrollPhase::Coasting)
            )
        });
        let force = force_all || scrolling;
        let mut idx = 0;
        while idx < self.dying_slots.len() {
            let active = !force && tree.has_motion(self.dying_slots[idx].track);
            if active {
                idx += 1;
                continue;
            }
            let dying = self.dying_slots.swap_remove(idx);
            tree.cancel_motion(dying.track);
            let _ = tree.write_alpha(dying.node, 255);
            let _ = tree.set_transform(dying.node, 0.0, 0.0, 0.0, 1.0);
            tree.set_cell_spare(dying.node, true);
            if let Some(slot) = self.slots.get_mut(dying.slot as usize)
                && !slot.retired
            {
                slot.index = None;
                slot.rendered = None;
                self.free_slots
                    .entry(dying.type_id)
                    .or_default()
                    .push(dying.slot);
                let unbind = ListSlotBind {
                    slot: dying.slot,
                    index: -1,
                    type_id: dying.type_id,
                };
                if let Some(binds) = batch_binds.as_deref_mut() {
                    binds.push(unbind);
                } else {
                    self.pending_unbinds.push(unbind);
                }
            }
            self.force = true;
        }
    }

    fn item_type(&self, index: u32) -> u16 {
        self.item_types.get(index as usize).copied().unwrap_or(0)
    }

    pub fn set_spans(&mut self, spans: Vec<u16>) -> bool {
        if !self.plan.set_spans(spans) {
            return false;
        }
        self.sizes.clear();
        self.rebuild_prefix();
        self.range = WindowRange::EMPTY;
        self.force = true;
        true
    }

    pub fn patch_spans(&mut self, patch: ListTypePatch) -> bool {
        let changed = match patch {
            ListTypePatch::Splice { at, removed, added } => {
                if self.plan.spans().is_empty() && added.iter().all(|&s| s <= 1) {
                    return false;
                }
                self.plan
                    .splice_spans(at, removed, added, self.len as usize);
                true
            }
            ListTypePatch::Set { index, type_id } => {
                self.plan.set_span_at(index, type_id, self.len as usize)
            }
            ListTypePatch::Move { from, to } => {
                if self.plan.spans().is_empty() {
                    return false;
                }
                self.plan.move_span(from, to);
                true
            }
        };
        if changed {
            self.sizes.clear();
            self.rebuild_prefix();
            self.range = WindowRange::EMPTY;
            self.force = true;
        }
        changed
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
        if let ListDiff::Move { from, to } = &diff
            && (*from >= self.len || *to >= self.len || from == to)
        {
            return Vec::new();
        }
        if let ListDiff::Splice {
            at,
            removed: 0,
            new_len,
            ..
        } = &diff
            && *at == self.len
            && self.len > 0
            && *new_len > self.len
            && !self.mirror_main()
            && !self.has_row_prefix()
            && !self.plan.uses_masonry()
            && !self.plan.uses_span_grid()
            && self.plan.spans().is_empty()
        {
            self.prefix.extend_estimated(*new_len as usize);
            if !self.item_types.is_empty() {
                self.item_types.resize(*new_len as usize, 0);
            }
            self.len = *new_len;
            self.force = true;
            return Vec::new();
        }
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
            ListDiff::Move { from, to } => {
                if old == *from {
                    Some(*to)
                } else if from < to && old > *from && old <= *to {
                    Some(old - 1)
                } else if from > to && old >= *to && old < *from {
                    Some(old + 1)
                } else {
                    Some(old)
                }
            }
        };
        let animate_now = self.animation.enabled && self.placed;
        if animate_now {
            if self.animation.move_items {
                for (id, slot) in self.slots.iter().enumerate() {
                    if let Some((_, node)) = slot.bound()
                        && tree.is_cell_ready(node)
                        && let Ok(rect) = tree.rect(node)
                    {
                        self.prev_origins
                            .insert(crate::cast::u32_from_usize(id), (rect.x, rect.y));
                    }
                }
            }
            if self.animation.insert {
                match &diff {
                    ListDiff::Splice { at, added, .. } => {
                        let lo = (*at as usize).max(self.range.start.saturating_sub(self.overscan));
                        let hi = ((*at + *added) as usize).min(
                            self.range
                                .end
                                .saturating_add(self.overscan)
                                .saturating_add(*added as usize),
                        );
                        for idx in lo..hi {
                            self.pending_inserts
                                .insert(crate::cast::u32_from_usize(idx));
                        }
                    }
                    ListDiff::Map { old_indices } => {
                        for (new_idx, &old) in old_indices.iter().enumerate() {
                            if old == u32::MAX
                                && (self.range.start.saturating_sub(self.overscan)
                                    ..self.range.end.saturating_add(self.overscan))
                                    .contains(&new_idx)
                            {
                                self.pending_inserts
                                    .insert(crate::cast::u32_from_usize(new_idx));
                            }
                        }
                    }
                    ListDiff::Move { .. } => {}
                }
            }
        }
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
            let id_u32 = crate::cast::u32_from_usize(id);
            slot.index = map(old);
            if let Some(index) = slot.index {
                self.by_index.insert(index, id_u32);
                if slot.rendered.is_some() && slot.index != Some(old) {
                    slot.rendered = slot.index;
                    shifts.push((id_u32, index_value(slot.index)));
                }
            } else if animate_now
                && self.animation.remove
                && (self.range.start..self.range.end).contains(&(old as usize))
                && let Some(node) = slot.node
                && tree.is_cell_ready(node)
                && let Ok(rect) = tree.rect(node)
            {
                self.prev_origins.remove(&id_u32);
                slot.rendered = None;
                tree.conceal_list_cell_interactions(node);
                let _ = tree.write_alpha(node, 255);
                let track = tree.animate(
                    node,
                    AnimProp::Opacity,
                    Box::new(Spring {
                        x0: 255.0,
                        v0: 0.0,
                        target: 0.0,
                        stiffness: self.animation.stiffness,
                        damping: self.animation.damping,
                        threshold: crate::motion::RestThreshold::for_prop(AnimProp::Opacity),
                    }),
                );
                self.dying_slots.push(DyingSlot {
                    slot: id_u32,
                    node,
                    type_id: slot.type_id,
                    x: rect.x,
                    y: rect.y,
                    track,
                });
            } else {
                self.prev_origins.remove(&id_u32);
                self.free_slots
                    .entry(slot.type_id)
                    .or_default()
                    .push(id_u32);
                if let Some(node) = slot.node {
                    tree.set_cell_spare(node, true);
                }
                if slot.rendered.take().is_some() {
                    shifts.push((id_u32, -1));
                }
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
                ListDiff::Splice { .. } | ListDiff::Move { .. } => self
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
        if !self.item_types.is_empty() {
            self.item_types = match &diff {
                ListDiff::Splice {
                    at,
                    removed,
                    added,
                    new_len,
                } => {
                    let mut next = Vec::with_capacity(*new_len as usize);
                    let at = (*at as usize).min(self.item_types.len());
                    next.extend_from_slice(&self.item_types[..at]);
                    next.resize(at + *added as usize, 0);
                    let tail = (at + *removed as usize).min(self.item_types.len());
                    next.extend_from_slice(&self.item_types[tail..]);
                    next.resize(*new_len as usize, 0);
                    next
                }
                ListDiff::Map { old_indices } => old_indices
                    .iter()
                    .map(|&old| self.item_types.get(old as usize).copied().unwrap_or(0))
                    .collect(),
                ListDiff::Move { from, to } => {
                    let mut next = self.item_types.clone();
                    if (*from as usize) < next.len() && (*to as usize) < next.len() {
                        let moved = next.remove(*from as usize);
                        next.insert(*to as usize, moved);
                    }
                    next
                }
            };
        }
        if !self.viewable_confirmed.is_empty() || !self.viewable_pending.is_empty() {
            let mut next_confirmed = FxHashSet::default();
            for old in self.viewable_confirmed.drain() {
                if let Some(new_idx) = map(old) {
                    next_confirmed.insert(new_idx);
                } else {
                    self.pending_viewability_exits.push(old);
                }
            }
            self.viewable_confirmed = next_confirmed;
            self.viewable_pending = self
                .viewable_pending
                .drain()
                .filter_map(|(old, ts)| Some((map(old)?, ts)))
                .collect();
        }
        let preseeded_spans = self.len == 0
            && matches!(
                &diff,
                ListDiff::Splice {
                    at: 0,
                    removed: 0,
                    new_len,
                    ..
                } if self.plan.spans().len() == *new_len as usize
            );
        if !preseeded_spans {
            match &diff {
                ListDiff::Splice {
                    at,
                    removed,
                    added,
                    new_len,
                } => {
                    self.plan.remap_spans_on_diff(
                        Some((*at, *removed, *added, *new_len)),
                        None,
                        None,
                    );
                }
                ListDiff::Map { old_indices } => {
                    self.plan.remap_spans_on_diff(None, Some(old_indices), None);
                }
                ListDiff::Move { from, to } => {
                    self.plan
                        .remap_spans_on_diff(None, None, Some((*from, *to)));
                }
            }
        }
        self.len = match diff {
            ListDiff::Splice { new_len, .. } => new_len,
            ListDiff::Map { old_indices } => crate::cast::u32_from_usize(old_indices.len()),
            ListDiff::Move { .. } => self.len,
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

    fn item_cross(&self, index: usize, cross: f32) -> f32 {
        let cols = self.cols();
        let cell_cross = self.cell_cross(cross);
        let span = usize::from(self.plan.item_span(index).max(1)).min(cols);
        let span_f = f32::from(u16::try_from(span).unwrap_or(u16::MAX));
        span_f * cell_cross + (span_f - 1.0) * self.layout.cross_gap
    }

    fn item_main_size(&self, index: usize) -> f32 {
        if let Some(p) = self.plan.placement(index, &self.prefix) {
            return p.main_extent;
        }
        if !self.has_row_prefix() {
            return self.prefix.height_at(index);
        }
        let row = index / self.cols();
        self.row_prefix.height_at(row) - self.row_gap_after(row)
    }

    fn row_slot_extent(&self, index: usize) -> f32 {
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

    fn item_main_start(&self, index: usize) -> f32 {
        if let Some(p) = self.plan.placement(index, &self.prefix) {
            return p.main_start;
        }
        let cols = self.cols();
        if !self.has_row_prefix() {
            return self.prefix.item_start(index);
        }
        self.row_prefix.item_start(index / cols)
    }

    fn items_total_extent(&self) -> f32 {
        if let Some(total) = self.plan.total_extent() {
            return total;
        }
        if self.has_row_prefix() {
            return self.row_prefix.total();
        }
        self.prefix.total()
    }

    fn window_prefix(&self) -> &PrefixHeights {
        if let Some(prefix) = self.plan.span_row_prefix() {
            return prefix;
        }
        if !self.has_row_prefix() {
            &self.prefix
        } else {
            &self.row_prefix
        }
    }

    fn row_window(&self, range: WindowRange) -> WindowRange {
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

    fn covers(&self, offset: f32, view: f32) -> bool {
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

    fn item_at_offset(&self, offset: f32) -> usize {
        if let Some(index) = self.plan.item_at_offset(offset) {
            return index;
        }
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

    fn anchor(&self, offset: f32) -> Option<(usize, f32)> {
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

    fn anchored_offset(&self, index: usize, inside: f32) -> f32 {
        let offset = self.anchor_start(index)
            + inside.clamp(0.0, (self.row_slot_extent(index) - HEIGHT_EPS).max(0.0));
        self.logical_offset(self.layout.header_extent + offset, self.placed_h)
    }

    // The reflection converts between physical and logical offsets in either direction.
    fn logical_offset(&self, offset: f32, viewport: f32) -> f32 {
        if self.mirror_main() {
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
        let prediction = tree.list_scroll_prediction(viewport, self.axis == ListAxis::Horizontal);
        let delta = offset - self.previous_offset;
        let logical_delta =
            self.logical_offset(offset, main) - self.logical_offset(self.previous_offset, main);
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
            let far_items = far.map(|value| self.logical_items_offset(value, main));
            let range = if self.plan.uses_masonry() {
                self.plan
                    .masonry_window_range(item_offset, item_view, self.overscan, far_items)
            } else {
                let prefix = self.window_prefix();
                let next = window_range_for_offset(
                    prefix,
                    item_offset,
                    item_view,
                    self.overscan,
                    far_items,
                );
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
        }
        self.previous_offset = offset;
        batch.window = crate::cast::u32_from_usize(self.range.start)
            ..crate::cast::u32_from_usize(self.range.end);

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
        if replace_window || !batch.binds.is_empty() || batch.pin_index.is_some() || had_dying {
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
        self.reap_dying_slots(tree, false, None);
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
        let idle = self.placed && tree.scroll_phase(viewport).ok() == Some(ScrollPhase::Idle);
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
        let has_row_prefix = self.has_row_prefix();
        let uses_plan = self.plan.uses_masonry() || self.plan.uses_span_grid();
        for slot in &self.slots {
            if let Some((index, node)) = slot.bound() {
                let item_cross = self.item_cross(index as usize, cross);
                if let Some(extent) = measured(tree, node, axis, item_cross) {
                    if extent.is_nan() {
                        self.sizes.remove(&index);
                    } else {
                        self.sizes.insert(index, extent);
                    }
                    let index = index as usize;
                    let prev = self.prefix.height_at(index);
                    if (extent - prev).abs() > f32::EPSILON {
                        self.prefix.add(index, extent - prev);
                        if uses_plan {
                            self.plan.on_item_measured(index, &self.prefix);
                        } else if has_row_prefix {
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
        }
        if let Some((idx, node)) = self.pin.bound()
            && measured(tree, node, axis, self.item_cross(idx as usize, cross)).is_some()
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
        // Compare with the old edge before an append or a measurement moves it.
        // Scrolling away releases the edge until the reader returns.
        let end = if self.mirror_main() { 0.0 } else { limit };
        let follow = self.layout.follow_end
            && self
                .previous_end
                .is_none_or(|old| (old - offset).abs() <= HEIGHT_EPS);
        self.previous_end = Some(end);
        let mut target = if follow {
            end
        } else if let Some((index, inside)) = anchor {
            self.anchored_offset(index, inside).clamp(0.0, limit)
        } else {
            updated
                .map_or(offset, |(_, target)| target)
                .clamp(0.0, limit)
        };
        if self.layout.inverted && !self.inverted_anchored && self.len > 0 {
            self.inverted_anchored = true;
            if !follow && self.pending_scroll_to.is_none() {
                target = limit;
            }
        }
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

    fn place_cells(&mut self, tree: &mut Tree, offset: f32, main: f32, cross: f32) {
        let total = self.total_extent();
        let cols = self.cols();
        let cell_cross = self.cell_cross(cross);
        let rtl = self.layout.rtl;
        let mirror_main = self.mirror_main();
        let position = |start, extent, cross| {
            let main = if mirror_main {
                total - start - extent
            } else {
                start
            };
            self.axis.dimensions(main, cross)
        };
        let mut order = Vec::with_capacity(self.by_index.len() + self.dying_slots.len() + 3);
        if let Some(node) = self.nodes.header {
            let (x, y) = position(0.0, self.layout.header_extent, 0.0);
            tree.set_cell_origin(node, x, y);
            order.push(node);
        }
        for dying in &self.dying_slots {
            tree.set_cell_origin(dying.node, dying.x, dying.y);
            order.push(dying.node);
        }
        let pin = self
            .pin
            .bound()
            .filter(|&(_, node)| tree.is_cell_ready(node));
        let mut cells: Vec<_> = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(id, slot)| {
                let (index, node) = slot.bound()?;
                Some((crate::cast::u32_from_usize(id), index, node))
            })
            .collect();
        cells.sort_unstable_by_key(|&(_, index, _)| index);
        let mut sep_rects = Vec::new();
        let mut last_sep_row_start: Option<f32> = None;
        let sep_cfg = (!self.plan.uses_masonry())
            .then_some(self.layout.separator)
            .flatten()
            .filter(|s| s.thickness > 0.0 && s.color[3] > 0);
        for &(slot_id, index, node) in &cells {
            let idx = index as usize;
            let (col, span, row_main_start, row_main_extent) =
                if let Some(p) = self.plan.placement(idx, &self.prefix) {
                    (
                        usize::from(p.col),
                        usize::from(p.span).min(cols),
                        p.main_start,
                        p.main_extent,
                    )
                } else {
                    (
                        idx % cols,
                        1,
                        self.item_main_start(idx),
                        self.item_main_size(idx),
                    )
                };
            let col = if rtl && self.axis == ListAxis::Vertical {
                cols.saturating_sub(col + span)
            } else {
                col
            };
            let cross_pos = f32::from(u16::try_from(col).unwrap_or(u16::MAX))
                * (cell_cross + self.layout.cross_gap);
            let extent = self.sizes.get(&index).copied().unwrap_or(row_main_extent);
            let (x, y) = position(
                self.layout.header_extent + row_main_start,
                extent,
                cross_pos,
            );
            tree.set_cell_origin(node, x, y);
            if let Some(sep) = sep_cfg {
                let row_start = self.layout.header_extent + row_main_start;
                let has_next_row = if self.plan.uses_span_grid() {
                    self.plan.item_has_next_row(idx)
                } else {
                    ((idx / cols) + 1) * cols < self.len as usize
                };
                if has_next_row
                    && last_sep_row_start.is_none_or(|prev| (prev - row_start).abs() > HEIGHT_EPS)
                {
                    last_sep_row_start = Some(row_start);
                    let row_end = row_start + row_main_extent;
                    let sep_main = row_end + (self.layout.main_gap - sep.thickness).max(0.0) * 0.5;
                    let sep_cross_len = (cross - sep.inset_start - sep.inset_end).max(0.0);
                    let sep_cross_start = if rtl && self.axis == ListAxis::Vertical {
                        sep.inset_end
                    } else {
                        sep.inset_start
                    };
                    if sep_cross_len > 0.0 {
                        let (sx, sy) = position(sep_main, sep.thickness, sep_cross_start);
                        let (sw, sh) = self.axis.dimensions(sep.thickness, sep_cross_len);
                        sep_rects.push([sx, sy, sw, sh]);
                    }
                }
            }
            if self.animation.enabled {
                if self.animation.move_items
                    && let Some((old_x, old_y)) = self.prev_origins.remove(&slot_id)
                {
                    let cur_tx = tree
                        .motion_position(node, AnimProp::TranslateX)
                        .unwrap_or(0.0);
                    let cur_ty = tree
                        .motion_position(node, AnimProp::TranslateY)
                        .unwrap_or(0.0);
                    let dx = (old_x + cur_tx) - x;
                    let dy = (old_y + cur_ty) - y;
                    if dx.abs() > HEIGHT_EPS {
                        tree.animate(
                            node,
                            AnimProp::TranslateX,
                            Box::new(Spring {
                                x0: dx,
                                v0: 0.0,
                                target: 0.0,
                                stiffness: self.animation.stiffness,
                                damping: self.animation.damping,
                                threshold: crate::motion::RestThreshold::POINTS,
                            }),
                        );
                    }
                    if dy.abs() > HEIGHT_EPS {
                        tree.animate(
                            node,
                            AnimProp::TranslateY,
                            Box::new(Spring {
                                x0: dy,
                                v0: 0.0,
                                target: 0.0,
                                stiffness: self.animation.stiffness,
                                damping: self.animation.damping,
                                threshold: crate::motion::RestThreshold::POINTS,
                            }),
                        );
                    }
                }
                if self.animation.insert
                    && tree.is_cell_ready(node)
                    && self.pending_inserts.remove(&index)
                {
                    let _ = tree.write_alpha(node, 1);
                    tree.animate(
                        node,
                        AnimProp::Opacity,
                        Box::new(Spring {
                            x0: 1.0,
                            v0: 0.0,
                            target: 255.0,
                            stiffness: self.animation.stiffness,
                            damping: self.animation.damping,
                            threshold: crate::motion::RestThreshold::for_prop(AnimProp::Opacity),
                        }),
                    );
                }
            }
            let _ = tree.set_cull_paint(node, pin.is_some_and(|(pinned, _)| pinned == index));
            order.push(node);
        }
        self.prev_origins.clear();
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
            let seps = sep_cfg
                .filter(|_| !sep_rects.is_empty())
                .map(|sep| ListSeparatorCommands {
                    color: sep.color,
                    rects: sep_rects,
                });
            tree.set_list_separators(content, seps);
        }
        self.place_chrome(tree, offset, main, cross);
    }

    fn place_chrome(&self, tree: &mut Tree, offset: f32, main: f32, cross: f32) {
        let total = self.total_extent();
        let mirror_main = self.mirror_main();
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

    fn visible_range_at(&self, offset: f32, main: f32) -> std::ops::Range<u32> {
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

    fn item_logical_span(&self, index: usize) -> (f32, f32) {
        let start = self.sticky_start(index);
        let extent = self
            .sizes
            .get(&crate::cast::u32_from_usize(index))
            .copied()
            .unwrap_or_else(|| self.item_main_size(index));
        (start, start + extent)
    }

    fn update_viewability(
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

    fn viewability_bounds(&self, offset: f32, view: f32, max_scroll: f32) -> Option<[f32; 2]> {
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

    fn mirror_main(&self) -> bool {
        self.layout.inverted ^ (self.axis == ListAxis::Horizontal && self.layout.rtl)
    }

    fn item_physical_main_start(&self, index: usize, total: f32) -> f32 {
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

    pub(super) fn wants_frame(&self, tree: &Tree) -> bool {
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

    pub(super) fn compositor_window(&self, tree: &Tree) -> Option<ListCompositorWindow> {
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

use rustc_hash::FxHashSet;

use crate::motion::{AnimProp, ScrollPhase, Spring};
use crate::tree::Tree;

use super::super::window::WindowRange;
use super::{DyingSlot, ListDiff, ListDriver, ListSlotBind, ListTypePatch, PIN_SLOT, index_value};

impl ListDriver {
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

    pub(super) fn reconcile_slot_types(&mut self, tree: &mut Tree) -> Vec<(u32, i32)> {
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

    pub(super) fn reap_dying_slots(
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
}

/// Precomputed index mapping and animation intent for one `apply_diff` pass.
struct DiffPlan<'a> {
    diff: &'a ListDiff,
    inverse: Vec<Option<u32>>,
    animate_now: bool,
}

impl<'a> DiffPlan<'a> {
    fn new(diff: &'a ListDiff, prev_len: u32, animate_now: bool) -> Self {
        let mut inverse = Vec::new();
        if let ListDiff::Map { old_indices } = diff {
            inverse.resize(prev_len as usize, None);
            for (new, &old) in old_indices.iter().enumerate() {
                if let Some(index) = inverse.get_mut(old as usize) {
                    *index = Some(crate::cast::u32_from_usize(new));
                }
            }
        }
        Self {
            diff,
            inverse,
            animate_now,
        }
    }

    fn map_index(&self, old: u32) -> Option<u32> {
        match self.diff {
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
            ListDiff::Map { .. } => self.inverse.get(old as usize).copied().flatten(),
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
        }
    }
}

impl ListDriver {
    pub fn apply_diff(&mut self, tree: &mut Tree, diff: ListDiff) -> Vec<(u32, i32)> {
        if let ListDiff::Move { from, to } = &diff
            && (*from >= self.len || *to >= self.len || from == to)
        {
            return Vec::new();
        }
        if self.try_append_splice(&diff) {
            return Vec::new();
        }
        let plan = DiffPlan::new(&diff, self.len, self.animation.enabled && self.placed);
        // Stage 1: snapshot animation origins and pending inserts before slots move.
        self.stage_diff_animations(tree, &plan);
        // Stage 2: capture scroll anchor and remap any pending scroll-to target.
        let (from, anchor) = self.resolve_diff_anchor(tree, &plan);
        // Stage 3: remap active slots and pin, animating or freeing removed cells.
        let shifts = self.remap_diff_slots(tree, &plan);
        // Stage 4: remap auxiliary tables, rebuild prefix sums, and commit anchor.
        self.remap_diff_metadata(&plan);
        self.rebuild_prefix();
        self.pending_anchor =
            anchor.map(|(index, inside)| (from, self.anchored_offset(index, inside)));
        self.range = WindowRange::EMPTY;
        self.force = true;
        shifts
    }

    fn try_append_splice(&mut self, diff: &ListDiff) -> bool {
        let ListDiff::Splice {
            at,
            removed: 0,
            new_len,
            ..
        } = diff
        else {
            return false;
        };
        if *at != self.len
            || self.len == 0
            || *new_len <= self.len
            || self.mirror_main()
            || (self.has_row_prefix() && !(self.cols() == 1 && self.row_prefix.is_uniform()))
            || self.plan.uses_masonry()
            || self.plan.uses_span_grid()
            || !self.plan.spans().is_empty()
        {
            return false;
        }
        self.prefix.extend_estimated(*new_len as usize);
        if self.has_row_prefix() {
            self.row_prefix.extend_estimated(*new_len as usize);
        }
        if !self.item_types.is_empty() {
            self.item_types.resize(*new_len as usize, 0);
        }
        self.len = *new_len;
        self.force = true;
        true
    }

    fn stage_diff_animations(&mut self, tree: &Tree, plan: &DiffPlan<'_>) {
        if !plan.animate_now {
            return;
        }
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
            match plan.diff {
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

    fn resolve_diff_anchor(
        &mut self,
        tree: &Tree,
        plan: &DiffPlan<'_>,
    ) -> (f32, Option<(usize, f32)>) {
        let live_offset = self
            .nodes
            .viewport
            .and_then(|vp| tree.scroll_offset(vp).ok())
            .map(|(x, y)| match self.layout.axis {
                super::ListAxis::Vertical => y,
                super::ListAxis::Horizontal => x,
            })
            .unwrap_or(self.previous_offset);
        let (from, offset) = self.pending_anchor.unwrap_or((live_offset, live_offset));
        let anchor = self
            .placed
            .then(|| self.anchor_after_update(offset, |old| plan.map_index(old)))
            .flatten();
        if let Some(target) = &mut self.pending_scroll_to {
            if let Some(index) = plan.map_index(target.index) {
                target.index = index;
            } else {
                self.pending_scroll_to = None;
            }
        }
        (from, anchor)
    }

    fn remap_diff_slots(&mut self, tree: &mut Tree, plan: &DiffPlan<'_>) -> Vec<(u32, i32)> {
        let mut shifts = Vec::new();
        self.by_index.clear();
        for (id, slot) in self.slots.iter_mut().enumerate() {
            let Some(old) = slot.index else { continue };
            let id_u32 = crate::cast::u32_from_usize(id);
            slot.index = plan.map_index(old);
            if let Some(index) = slot.index {
                self.by_index.insert(index, id_u32);
                if slot.rendered.is_some() && slot.index != Some(old) {
                    slot.rendered = slot.index;
                    shifts.push((id_u32, index_value(slot.index)));
                }
            } else if plan.animate_now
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
            self.pin.index = plan.map_index(old);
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
        shifts
    }

    fn remap_diff_metadata(&mut self, plan: &DiffPlan<'_>) {
        if !self.sizes.is_empty() {
            self.sizes = match plan.diff {
                ListDiff::Splice { .. } | ListDiff::Move { .. } => self
                    .sizes
                    .iter()
                    .filter_map(|(&old, &extent)| Some((plan.map_index(old)?, extent)))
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
            self.item_types = match plan.diff {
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
                if let Some(new_idx) = plan.map_index(old) {
                    next_confirmed.insert(new_idx);
                } else {
                    self.pending_viewability_exits.push(old);
                }
            }
            self.viewable_confirmed = next_confirmed;
            self.viewable_pending = self
                .viewable_pending
                .drain()
                .filter_map(|(old, ts)| Some((plan.map_index(old)?, ts)))
                .collect();
        }
        let preseeded_spans = self.len == 0
            && matches!(
                plan.diff,
                ListDiff::Splice {
                    at: 0,
                    removed: 0,
                    new_len,
                    ..
                } if self.plan.spans().len() == *new_len as usize
            );
        if !preseeded_spans {
            match plan.diff {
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
        self.len = match plan.diff {
            ListDiff::Splice { new_len, .. } => *new_len,
            ListDiff::Map { old_indices } => crate::cast::u32_from_usize(old_indices.len()),
            ListDiff::Move { .. } => self.len,
        };
    }

    pub(super) fn anchor_after_update(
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
}

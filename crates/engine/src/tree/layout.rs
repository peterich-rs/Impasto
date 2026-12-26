//! Taffy styles, measure, and the viewport.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustc_hash::{FxHashMap, FxHashSet};

use taffy::prelude::*;
use taffy::style::{ExpandedDimension, ExpandedLengthPercentage, ExpandedLengthPercentageAuto};

use super::node::{Kind, LayoutFlags, PaintFlags, SubtreeSpace, TopoFlags};
use super::{Alignment, AxisSize, Edges, GridLine, Inset, Justify, NodeId, Rect, TrackSize, Tree};
use crate::{
    Error,
    text::{SINGLE_LINE_MAX, Shaper, TextSize},
};

pub(super) use super::style_presets::{
    content_box, fill_track, flex_style, scroll_style_for, stack_style,
};

mod invalidation;
mod metrics;
mod motion;
mod panel;
mod style_writes;
#[cfg(test)]
mod tests;
mod text_measure;

pub(super) use metrics::LayoutMetrics;
pub(in crate::tree) use motion::{
    animate, animate_color, animate_snap, animate_timing, apply_motion, cancel_motion,
    finish_motions, finish_motions_with, has_motion, motion_active, motion_position, motion_state,
    set_motion_clock, set_transform, start_motion_entry, take_motion_end_events,
    take_motion_end_ids, take_motion_ends, tick_motions,
};
pub(in crate::tree) use panel::layout_point;

use text_measure::{MeasureEnv, TextProbeScratch, leaf_output, measure_leaf};

/// Core layout arena, shaper handle, dirty/laid-out flags, text queues, and layout metrics.
pub(super) struct LayoutEngine {
    pub(super) arena: super::layout_arena::LayoutArena,
    pub(super) shaper: Box<dyn Shaper>,
    /// [`Shaper::begin_frame`] stays open until [`Tree::record_layers`] closes it.
    pub(super) measure_open: bool,
    /// Style or structure must run Taffy again.
    pub(super) needs_layout: bool,
    /// Laid out since the last `add` or `remove`. Applies to newly created list
    /// children when no layout pass has run yet.
    pub(super) laid_out: bool,
    pub(super) geometry_epoch: u64,
    /// Text nodes whose paint key must be retained before the next record.
    pub(super) pending_text: Vec<NodeId>,
    pub(super) changed_text: Vec<NodeId>,
    probe_scratch: TextProbeScratch,
    pub(super) metrics: LayoutMetrics,
}

impl LayoutEngine {
    pub(super) fn new(shaper: Box<dyn Shaper>) -> Self {
        Self {
            arena: super::layout_arena::LayoutArena::default(),
            shaper,
            measure_open: false,
            needs_layout: false,
            laid_out: false,
            geometry_epoch: 0,
            pending_text: Vec::new(),
            changed_text: Vec::new(),
            probe_scratch: TextProbeScratch::default(),
            metrics: LayoutMetrics::new(),
        }
    }

    pub(super) fn bump_geometry_epoch(&mut self) {
        self.geometry_epoch = self.geometry_epoch.wrapping_add(1);
    }
}

impl Tree {
    /// Content box for the next `layout`, in scene points.
    ///
    /// `(x, y)` is where the root is placed. `width` and `height` are the space
    /// Taffy may use. Unset size keeps `MAX_CONTENT`. Does not drop the previous
    /// geometry. Hit testing uses that geometry until `layout` runs again.
    pub fn set_viewport(&mut self, x: f32, y: f32, width: f32, height: f32) -> Result<(), Error> {
        finite_number(x)?;
        finite_number(y)?;
        finite_number(width)?;
        finite_number(height)?;
        let changed = self.viewport.set_viewport(x, y, width, height);
        self.invalidate_style_deps(changed);
        self.note_layout(LayoutCause::Viewport);
        if let Some(root) = self.store.root {
            if let Ok(idx) = self.store.nodes.idx(root)
                && self.store.nodes.topo[idx.slot()].is_layout_active()
            {
                self.layout
                    .arena
                    .dirty_root(&self.store.nodes, idx, "viewport");
            }
            self.mark_layout_from(root);
            self.dirty_every_picture();
        } else {
            self.mark_layout();
        }
        Ok(())
    }

    /// Always-on safe area and the full window, in scene points.
    ///
    /// `place_panel` clamps to this rect. Keyboard insets are not included.
    pub fn set_safe_area(
        &mut self,
        window_w: f32,
        window_h: f32,
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
    ) -> Result<(), Error> {
        finite_number(window_w)?;
        finite_number(window_h)?;
        finite_number(left)?;
        finite_number(top)?;
        finite_number(right)?;
        finite_number(bottom)?;
        let safe = super::viewport::SafeArea::new(left, top, right, bottom);
        if self.viewport.set_safe_area(window_w, window_h, safe) {
            self.invalidate_style_insets();
            self.canvas_geometry_changed();
        }

        Ok(())
    }

    /// Usable titlebar area excluding system window controls, in scene points.
    pub fn set_titlebar_area(&mut self, area: Rect) -> Result<(), Error> {
        finite_number(area.x)?;
        finite_number(area.y)?;
        finite_number(area.w)?;
        finite_number(area.h)?;
        if self.viewport.set_titlebar_area(area) {
            self.invalidate_style_insets();
        }
        Ok(())
    }

    /// True when the next `layout` must run Taffy.
    pub fn is_dirty(&self) -> bool {
        self.layout.needs_layout
    }

    pub fn needs_layout(&self) -> bool {
        self.layout.needs_layout
    }

    pub fn needs_paint(&self) -> bool {
        self.scene.needs_paint || self.style.has_pending_work()
    }

    pub fn layout_passes(&self) -> u64 {
        self.layout.metrics.layout_passes
    }

    pub(super) fn note_layout(&mut self, cause: LayoutCause) {
        self.layout.metrics.note_cause(cause);
    }

    pub fn trace_text_probes(&mut self, enabled: bool) {
        self.layout.metrics.trace_text_probes = enabled;
    }

    /// Layout counters since the previous take. The next frame starts at zero.
    pub fn take_layout_trace(&mut self) -> LayoutTrace {
        let (cache_hits, cache_misses) = self.layout.arena.take_cache_counts();
        self.layout.metrics.take_trace(cache_hits, cache_misses)
    }

    pub fn layout(&mut self) -> Result<(), Error> {
        self.layout_flow()?;
        const MAX_CONTAINER_PASSES: usize = 32;
        let mut seen: FxHashSet<Vec<(u64, Option<u32>)>> = FxHashSet::default();
        for _ in 0..MAX_CONTAINER_PASSES {
            if !self.style.has_containers() || !self.commit_container_sizes() {
                return self.solve_post_layout_constraints();
            }
            let mut snapshot: Vec<_> = self
                .style
                .containers
                .iter()
                .map(|(&id, &width)| (id.to_raw(), width.map(f32::to_bits)))
                .collect();
            snapshot.sort_unstable();
            if !seen.insert(snapshot) {
                self.flush_styles()?;
                return self.solve_post_layout_constraints();
            }
            self.layout_flow()?;
        }
        if self.commit_container_sizes() {
            self.flush_styles()?;
        }
        self.solve_post_layout_constraints()
    }

    pub(super) fn prepare_list_layout(&mut self) -> Result<(), Error> {
        if !self.layout.changed_text.is_empty() {
            self.open_measure();
            text_measure::check_changed_text(self)?;
        }
        Ok(())
    }

    pub(super) fn layout_list_cell(
        &mut self,
        cell: NodeId,
        axis: super::list::ListAxis,
        cross: f32,
    ) -> Result<(f32, f32), Error> {
        let percent = Dimension::percent(1.0);
        let size = match axis {
            super::list::ListAxis::Vertical => Size {
                width: percent,
                height: Dimension::AUTO,
            },
            super::list::ListAxis::Horizontal => Size {
                width: Dimension::AUTO,
                height: percent,
            },
        };
        if self.node(cell)?.style().size != size {
            let mut style = self.node(cell)?.style().as_ref().clone();
            style.size = size;
            self.write_style(cell, style)?;
        }
        let cell_idx = self.store.nodes.idx(cell)?;
        if !self.store.nodes.topo[cell_idx.slot()].is_layout_active() {
            return Err(Error::UnknownNode);
        }
        let origin = (
            self.store.nodes.geom[cell_idx.slot()].x,
            self.store.nodes.geom[cell_idx.slot()].y,
        );
        let available = match axis {
            super::list::ListAxis::Vertical => Size {
                width: AvailableSpace::Definite(cross),
                height: AvailableSpace::MaxContent,
            },
            super::list::ListAxis::Horizontal => Size {
                width: AvailableSpace::MaxContent,
                height: AvailableSpace::Definite(cross),
            },
        };
        self.open_measure();
        let mut measured = std::mem::take(&mut self.layout.probe_scratch.flow_measured);
        measured.clear();
        let mut provisional = std::mem::take(&mut self.layout.probe_scratch.provisional);
        provisional.clear();
        let mut env = MeasureEnv {
            topo: &self.store.nodes.topo,
            contents: &self.store.nodes.contents,
            shaper: &mut *self.layout.shaper,
            text_scale: self.viewport.text_scale(),
            text_reused: &self.layout.metrics.text_reused,
            text_shaped: &self.layout.metrics.text_shaped,
            provisional,
        };
        let changed = self.layout.arena.compute_cell_layout(
            &self.store.nodes,
            cell_idx,
            available,
            |input, context, style, baseline, inline| {
                leaf_output(input, style, |known, available| {
                    measure_leaf(
                        &mut env,
                        known,
                        available,
                        context,
                        &mut measured,
                        baseline,
                        inline,
                    )
                })
            },
        );
        self.layout
            .probe_scratch
            .restore_provisional(env.provisional);
        if changed {
            for &id in &measured {
                self.note_text(id);
            }
        }
        self.layout.probe_scratch.restore_flow_measured(measured);
        if changed {
            self.place_boundary_at(cell, Some(origin))?;
            self.sync_metrics();
            self.semantics_geometry_changed(Some(cell));
            self.canvas_geometry_changed();
            if !super::record::queue_list_cell_picture_patch(self, cell) {
                self.mark_paint();
            }
        }
        let geom = &self.store.nodes.geom[cell_idx.slot()];
        Ok((geom.w, geom.h))
    }

    pub(super) fn set_cell_origin(&mut self, cell: NodeId, x: f32, y: f32) {
        let Ok(idx) = self.store.nodes.idx(cell) else {
            return;
        };
        let geom = &mut self.store.nodes.geom[idx.slot()];
        if (geom.x, geom.y) != (x, y) {
            (geom.x, geom.y) = (x, y);
            let parent = self.store.nodes.topo[idx.slot()]
                .parent
                .map(|p| self.store.nodes.id_of(p));
            self.layout.bump_geometry_epoch();
            self.semantics_geometry_changed(Some(cell));
            if parent.is_some_and(|id| self.has_nonzero_child_z_index(id))
                || !super::record::queue_list_cell_origin_patch(self, cell, x, y)
            {
                if let Some(parent) = parent {
                    self.dirty_picture(parent);
                }
                self.paint_layer_value();
            } else {
                self.canvas_geometry_changed();
            }
        }
    }

    pub(super) fn set_cell_spare(&mut self, cell: NodeId, spare: bool) {
        let Ok(mut node) = self.node_mut(cell) else {
            return;
        };
        if node
            .as_ref()
            .layout_flags()
            .contains(LayoutFlags::LIST_SPARE)
            != spare
        {
            node.layout_flags_mut().set(LayoutFlags::LIST_SPARE, spare);
            if spare {
                self.conceal_list_cell_interactions(cell);
            }
            self.mark_semantics_chain(cell);
            self.paint_layer_value();
        }
    }

    pub(super) fn conceal_list_cell_interactions(&mut self, cell: NodeId) {
        let gestures = self.conceal(cell);
        self.style.push_gestures(gestures);
    }

    pub(super) fn has_dirty_cells(&self) -> bool {
        self.layout.arena.has_dirty_roots()
    }

    pub(super) fn is_cell_dirty(&self, cell: NodeId) -> bool {
        self.store
            .nodes
            .opt_idx(cell)
            .filter(|idx| self.store.nodes.topo[idx.slot()].is_layout_active())
            .is_some_and(|idx| self.layout.arena.is_cell_dirty(idx))
    }

    pub(super) fn is_cell_ready(&self, cell: NodeId) -> bool {
        self.get(cell).is_some_and(|node| {
            !node.layout_flags().contains(LayoutFlags::LIST_SPARE) && !self.is_cell_dirty(cell)
        })
    }

    pub(super) fn list_cell_ancestor(&self, mut id: NodeId) -> Option<NodeId> {
        loop {
            let node = self.get(id)?;
            if node.layout_flags().contains(LayoutFlags::LIST_CELL) {
                return Some(id);
            }
            id = node.parent()?;
        }
    }

    fn layout_flow(&mut self) -> Result<(), Error> {
        self.flush_styles()?;
        if !self.layout.needs_layout && self.layout.laid_out {
            return Ok(());
        }
        let pass = self.layout.metrics.layout_passes.saturating_add(1);
        let _trace = tracing::debug_span!(target: "impasto::layout", "layout_pass",
            pass, cause = self.layout.metrics.pending_layout_cause.name())
        .entered();
        let root = self.store.root.ok_or(Error::NoRoot)?;
        let root_idx = self
            .store
            .nodes
            .opt_idx(root)
            .filter(|idx| self.store.nodes.topo[idx.slot()].is_layout_active())
            .ok_or(Error::NoRoot)?;
        let available = self.viewport.available_space();
        let started = Instant::now();
        self.open_measure();
        {
            let _span =
                tracing::trace_span!(target: "impasto::layout", "check_changed_text").entered();
            text_measure::check_changed_text(self)?;
        }
        self.layout.arena.begin_layout();
        let mut measured = std::mem::take(&mut self.layout.probe_scratch.flow_measured);
        measured.clear();
        let mut provisional = std::mem::take(&mut self.layout.probe_scratch.provisional);
        provisional.clear();
        let taffy_started = Instant::now();
        let (root_trigger, local, provisional) = {
            let _span = tracing::debug_span!(target: "impasto::layout", "taffy_compute").entered();
            let mut env = MeasureEnv {
                topo: &self.store.nodes.topo,
                contents: &self.store.nodes.contents,
                shaper: &mut *self.layout.shaper,
                text_scale: self.viewport.text_scale(),
                text_reused: &self.layout.metrics.text_reused,
                text_shaped: &self.layout.metrics.text_shaped,
                provisional,
            };
            let mut measure = |inputs,
                               context,
                               style: &Style,
                               needs_baseline,
                               inline: &[crate::text::InlineBoxKey]| {
                leaf_output(inputs, style, |known, available| {
                    measure_leaf(
                        &mut env,
                        known,
                        available,
                        context,
                        &mut measured,
                        needs_baseline,
                        inline,
                    )
                })
            };
            let (root_trigger, local) =
                self.layout
                    .arena
                    .relayout(&self.store.nodes, !self.layout.laid_out, &mut measure);
            if root_trigger.is_some() {
                self.layout.arena.compute_layout_with_measure(
                    &self.store.nodes,
                    root_idx,
                    available,
                    &mut measure,
                );
            }
            (root_trigger, local, env.provisional)
        };
        self.layout
            .metrics
            .add_taffy_ms(taffy_started.elapsed().as_secs_f64() * 1000.0);
        self.layout.probe_scratch.restore_provisional(provisional);
        for &id in &measured {
            self.note_text(id);
        }
        self.layout.probe_scratch.restore_flow_measured(measured);
        {
            let _span = tracing::trace_span!(target: "impasto::layout", "place_boundary").entered();
            if let Some(trigger) = root_trigger {
                self.place_boundary(root)?;
                self.semantics_geometry_changed(None);
                self.layout.metrics.record_root_layout(trigger);
            } else {
                for &id in &local {
                    self.place_boundary(id)?;
                    self.semantics_geometry_changed(Some(id));
                }
            }
        }
        self.layout.metrics.record_local_layouts(local.len());
        if root_trigger.is_some() || !local.is_empty() {
            self.layout.metrics.record_pass();
            self.canvas_geometry_changed();
            self.mark_paint();
        }
        self.layout.needs_layout = false;
        self.layout.laid_out = true;
        self.refresh_size_dependent_styles()?;
        self.layout.metrics.clear_pending_cause();
        {
            let _span = tracing::trace_span!(target: "impasto::layout", "sync_metrics").entered();
            self.sync_metrics();
        }
        self.layout
            .metrics
            .add_layout_work_ms(started.elapsed().as_secs_f64() * 1000.0);
        if self.debug.debug_scan_enabled() {
            super::debug::scan_overflow(self);
        }
        Ok(())
    }

    pub(super) fn write_style(&mut self, id: NodeId, style: Style) -> Result<(), Error> {
        self.write_shared_style(id, Rc::new(style))
    }

    pub(super) fn write_shared_style(
        &mut self,
        id: NodeId,
        mut style: Rc<Style>,
    ) -> Result<(), Error> {
        let idx = self.store.nodes.idx(id)?;
        let topo = self.store.nodes.topo[idx.slot()];
        if let Some(parent_idx) = topo.parent {
            let parent_topo = self.store.nodes.topo[parent_idx.slot()];
            if super::store::pins_children(parent_topo.kind())
                && !topo.layout_flags.contains(LayoutFlags::LIST_CELL)
                && (style.grid_row != line(1) || style.grid_column != line(1))
            {
                let mut pinned = (*style).clone();
                pinned.grid_row = line(1);
                pinned.grid_column = line(1);
                style = Rc::new(pinned);
            }
        }
        let changed = !Rc::ptr_eq(&self.store.nodes.styles[idx.slot()], &style)
            && self.store.nodes.styles[idx.slot()] != style;
        if changed {
            let kind = topo.kind();
            let is_root = self.store.root == Some(id);
            let rp = super::layout_arena::reads_parent(&style);
            self.store.nodes.topo[idx.slot()].set_flag(TopoFlags::READS_PARENT_W, rp.width);
            self.store.nodes.topo[idx.slot()].set_flag(TopoFlags::READS_PARENT_H, rp.height);
            self.store.nodes.styles[idx.slot()] = Rc::clone(&style);
            let points = is_length(style.size.width) && is_length(style.size.height);
            let slot_topo = &mut self.store.nodes.topo[idx.slot()];
            slot_topo.layout_flags.set(
                LayoutFlags::RELAYOUT_BOUNDARY,
                slot_topo.layout_flags.contains(LayoutFlags::LIST_CELL)
                    || kind == Kind::Scroll
                    || is_root
                    || points,
            );
            if slot_topo.is_layout_active() {
                self.layout
                    .arena
                    .on_style_changed(&self.store.nodes, idx, &style);
                if is_root {
                    self.layout
                        .arena
                        .dirty_root(&self.store.nodes, idx, "style");
                }
            }
        }
        if !self.style.applying
            && let Some(slot) = self.style.nodes.get_mut(id.index)
        {
            slot.preset = Some(Rc::clone(&style));
            slot.set_preset_tag_1(false);
        }
        if changed {
            self.note_layout(LayoutCause::Style);
            self.mark_layout_from(id);
        }
        Ok(())
    }

    pub(super) fn touch_measure(&mut self, id: NodeId) -> Result<(), Error> {
        self.note_layout(LayoutCause::Text);
        self.note_text(id);
        let idx = self.store.nodes.idx(id)?;
        if self.store.nodes.topo[idx.slot()].is_layout_active() {
            self.layout
                .arena
                .invalidate_node(&self.store.nodes, idx, "text");
        }
        self.mark_layout_from(id);
        Ok(())
    }

    pub fn layout_timing(&self) -> (f64, f64) {
        self.layout.metrics.timing_ms()
    }

    pub fn layout_work_ms(&self) -> f64 {
        self.layout.metrics.work_ms()
    }

    pub(super) fn place_boundary(&mut self, id: NodeId) -> Result<(), Error> {
        self.place_boundary_at(id, None)
    }

    pub(super) fn place_boundary_at(
        &mut self,
        id: NodeId,
        origin: Option<(f32, f32)>,
    ) -> Result<(), Error> {
        self.write_box_at(id, origin)?;
        let idx = self.store.nodes.idx(id)?;
        let topo = self.store.nodes.topo[idx.slot()];
        if !topo.is_layout_active() {
            return Err(Error::UnknownNode);
        }
        if topo.kind() == Kind::Text {
            self.layout.arena.set_child_placement_pending(idx, false);
            return self.place_inline_children(id);
        }
        // A moved box can keep all of its descendants' scene-local geometry.
        // Rounding, hoisted positioning and inline measurement report descendant changes.
        let dirty = LayoutFlags::LAYOUT_DIRTY | LayoutFlags::BOUNDARY_DIRTY;
        if !topo.layout_flags.intersects(dirty) && !self.layout.arena.children_need_placement(idx) {
            return Ok(());
        }
        let mut child = topo.first_child;
        while let Some(c_idx) = child {
            let c_topo = self.store.nodes.topo[c_idx.slot()];
            child = c_topo.next;
            if !c_topo.layout_flags.contains(LayoutFlags::LIST_CELL)
                && (c_topo.layout_flags.intersects(dirty)
                    || (c_topo.is_layout_active() && self.layout.arena.subtree_changed(c_idx)))
            {
                let c_id = self.store.nodes.id_of(c_idx);
                self.place_boundary(c_id)?;
            }
        }
        self.layout.arena.set_child_placement_pending(idx, false);
        self.clear_layout_flags(id);
        Ok(())
    }

    fn place_inline_children(&mut self, id: NodeId) -> Result<(), Error> {
        if self.node(id)?.first_child().is_some() {
            self.sync_metrics_one(id);
            let node = self.node(id)?;
            let content = (node.content_x(), node.content_y());
            let placements = node
                .text()
                .and_then(|text| text.metrics.as_ref())
                .map_or_else(
                    || Arc::from([]),
                    |metrics| Arc::clone(&metrics.inline_placements),
                );
            let mut child = node.first_child();
            while let Some(current) = child {
                let placed = placements
                    .iter()
                    .find(|placement| placement.id == current.to_raw() && !placement.hidden);
                let mut node = self.node_mut(current)?;
                let hidden = node
                    .as_ref()
                    .layout_flags()
                    .contains(LayoutFlags::INLINE_HIDDEN);
                node.layout_flags_mut()
                    .set(LayoutFlags::INLINE_HIDDEN, placed.is_none());
                child = node.as_ref().next();
                if hidden != placed.is_none() {
                    super::record::invalidate_subtree_layers(self, current);
                    self.mark_semantics_chain(current);
                    if placed.is_none() {
                        let gestures = self.conceal(current);
                        self.style.push_gestures(gestures);
                    }
                }
                if let Some(placement) = placed {
                    self.place_boundary_at(
                        current,
                        Some((content.0 + placement.x, content.1 + placement.y)),
                    )?;
                }
            }
        }
        self.clear_layout_flags(id);
        Ok(())
    }

    pub fn layout_geometry_epoch(&self) -> u64 {
        self.layout.geometry_epoch
    }

    pub fn has_layout(&self) -> bool {
        self.layout.laid_out
    }

    fn write_box_at(&mut self, id: NodeId, origin: Option<(f32, f32)>) -> Result<(), Error> {
        let idx = self.store.nodes.idx(id)?;
        let topo = self.store.nodes.topo[idx.slot()];
        if !topo.is_layout_active() {
            return Err(Error::UnknownNode);
        }
        let origin = if origin.is_none()
            && let Some(parent_idx) = topo.parent
            && let Some(owner) = self.layout.arena.hoisted_owner(&self.store.nodes, idx)
        {
            let location = self.layout.arena.layout(idx)?.location;
            let parent = self.store.nodes.id_of(parent_idx);
            let (px, py) = self.layout_point(parent)?;
            let (ox, oy) = self.layout_point(owner)?;
            Some((location.x + ox - px, location.y + oy - py))
        } else {
            origin
        };
        let (x, y, w, h, content_x, content_y, content_w, content_h) = {
            let layout = self.layout.arena.layout(idx)?;
            let (content_x, content_y, content_w, content_h) = super::geometry::content_box(layout);
            let (x, y) = origin.unwrap_or((layout.location.x, layout.location.y));
            (
                x,
                y,
                layout.size.width,
                layout.size.height,
                content_x,
                content_y,
                content_w,
                content_h,
            )
        };
        let prev_geom = self.store.nodes.geom[idx.slot()];
        let (w, h, content_w, content_h) = if topo.layout_flags.contains(LayoutFlags::LIST_CONTENT)
        {
            (
                prev_geom.w,
                prev_geom.h,
                prev_geom.content_w,
                prev_geom.content_h,
            )
        } else {
            (w, h, content_w, content_h)
        };
        // Relative descendants keep their scene-local coordinates when their
        // parent moves. Hoisted boxes still go through the origin calculation.
        if (prev_geom.x, prev_geom.y, prev_geom.w, prev_geom.h) == (x, y, w, h)
            && (
                prev_geom.content_x,
                prev_geom.content_y,
                prev_geom.content_w,
                prev_geom.content_h,
            ) == (content_x, content_y, content_w, content_h)
        {
            return Ok(());
        }
        let resized_page = self
            .node(id)?
            .scroll_geom()
            .filter(|s| {
                prev_geom.w != w
                    && matches!(
                        s.phase,
                        crate::motion::ScrollPhase::Idle | crate::motion::ScrollPhase::Settling
                    )
            })
            .and_then(|s| s.page_anchor);
        let parent = topo.parent.map(|p| self.store.nodes.id_of(p));
        let geom = &mut self.store.nodes.geom[idx.slot()];
        geom.x = x;
        geom.y = y;
        geom.w = w;
        geom.h = h;
        geom.content_x = content_x;
        geom.content_y = content_y;
        geom.content_w = content_w;
        geom.content_h = content_h;
        if let Some(page) = resized_page {
            self.store
                .nodes
                .add_presence(id.index, super::node::NodePresenceFlags::HAS_CONSTRAINT);
            self.constraints.resized_pages.insert(id, page);
        }
        self.layout.bump_geometry_epoch();
        super::repaint::stage_repaint(self, id, super::RepaintReason::LAYOUT_GEOMETRY);
        self.dirty_picture(id);
        if (self.renders_layer_node(id) || self.is_picture_owner(id))
            && let Some(parent) = parent
        {
            self.dirty_picture(parent);
        }
        self.scene.bump_layer_epoch();
        Ok(())
    }

    // --- invalidation delegates ---

    pub(in crate::tree) fn mark_layout(&mut self) {
        invalidation::mark_layout(self);
    }

    pub(in crate::tree) fn mark_paint(&mut self) {
        invalidation::mark_paint(self);
    }

    pub(in crate::tree) fn mark_repaint(&mut self, id: NodeId) {
        invalidation::mark_repaint(self, id);
    }

    pub(in crate::tree) fn paint_layer_value(&mut self) {
        invalidation::paint_layer_value(self);
    }

    pub(in crate::tree) fn repaint_ancestors(&mut self, id: NodeId) {
        invalidation::repaint_ancestors(self, id);
    }

    pub(in crate::tree) fn dirty_picture(&mut self, id: NodeId) -> Option<NodeId> {
        invalidation::dirty_picture(self, id)
    }

    pub(in crate::tree) fn is_picture_owner(&self, id: NodeId) -> bool {
        invalidation::is_picture_owner(self, id)
    }

    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn set_picture_owner(&mut self, id: NodeId, on: bool) -> Result<(), Error> {
        invalidation::set_picture_owner(self, id, on)
    }

    pub fn set_repaint_boundary(&mut self, id: NodeId, on: bool) -> Result<(), Error> {
        invalidation::set_repaint_boundary(self, id, on)
    }

    pub fn set_transition_snapshot(&mut self, id: NodeId, on: bool) -> Result<(), Error> {
        invalidation::set_transition_snapshot(self, id, on)
    }

    pub fn set_canvas(
        &mut self,
        id: NodeId,
        list: Option<crate::scene::CanvasList>,
    ) -> Result<(), Error> {
        invalidation::set_canvas(self, id, list)
    }

    pub(in crate::tree) fn repaint_picture_owner(&mut self, id: NodeId, was_owner: bool) {
        invalidation::repaint_picture_owner(self, id, was_owner);
    }

    pub(in crate::tree) fn has_compositor_motion_layer(&self, id: NodeId) -> bool {
        invalidation::has_compositor_motion_layer(self, id)
    }

    pub(in crate::tree) fn renders_layer_node(&self, id: NodeId) -> bool {
        invalidation::renders_layer_node(self, id)
    }

    pub(in crate::tree) fn is_repaint_dirty(&self, id: NodeId) -> bool {
        invalidation::is_repaint_dirty(self, id)
    }

    pub fn take_repaint_boundaries_dirtied(&mut self) -> u32 {
        invalidation::take_repaint_boundaries_dirtied(self)
    }

    pub(in crate::tree) fn dirty_every_picture(&mut self) {
        invalidation::dirty_every_picture(self);
    }

    pub fn clear_paint(&mut self) {
        invalidation::clear_paint(self);
    }

    pub(in crate::tree) fn mark_layout_from(&mut self, id: NodeId) {
        invalidation::mark_layout_from(self, id);
    }

    pub(in crate::tree) fn clear_layout_flags(&mut self, id: NodeId) {
        invalidation::clear_layout_flags(self, id);
    }

    // --- panel delegates ---

    pub fn set_drag_claim(&mut self, id: NodeId, claim: super::DragClaim) -> Result<(), Error> {
        panel::set_drag_claim(self, id, claim)
    }

    pub fn set_drag_claim_for(
        &mut self,
        id: NodeId,
        claim: super::DragClaim,
        pointers: crate::input::PointerMask,
    ) -> Result<(), Error> {
        panel::set_drag_claim_for(self, id, claim, pointers)
    }

    pub fn set_panel(&mut self, id: NodeId) -> Result<(), Error> {
        panel::set_panel(self, id)
    }

    pub(in crate::tree) fn open_measure(&mut self) {
        panel::open_measure(self);
    }

    pub(in crate::tree) fn finish_measure(&mut self) {
        panel::finish_measure(self);
    }

    pub fn measure_panel(&mut self, id: NodeId, space: SubtreeSpace) -> Result<(f32, f32), Error> {
        panel::measure_panel(self, id, space)
    }

    pub fn rect(&self, id: NodeId) -> Result<Rect, Error> {
        panel::rect(self, id)
    }

    pub fn place_panel(
        &mut self,
        panel_id: NodeId,
        anchor: NodeId,
        align: super::PanelAlign,
    ) -> Result<(), Error> {
        panel::place_panel(self, panel_id, anchor, align)
    }

    pub(in crate::tree) fn layout_point(&self, id: NodeId) -> Result<(f32, f32), Error> {
        layout_point(&self.store, &self.viewport, id)
    }

    // --- style_writes delegates ---

    pub fn color(&self, id: NodeId) -> Result<Option<[u8; 4]>, Error> {
        style_writes::color(self, id)
    }

    pub fn set_color(&mut self, id: NodeId, color: [u8; 4]) -> Result<(), Error> {
        style_writes::set_color(self, id, color)
    }

    pub fn set_gap(&mut self, id: NodeId, gap: f32) -> Result<(), Error> {
        style_writes::set_gap(self, id, gap)
    }

    pub fn set_layout_spec(
        &mut self,
        id: NodeId,
        spec: Option<super::LayoutSpec>,
    ) -> Result<(), Error> {
        style_writes::set_layout_spec(self, id, spec)
    }

    pub fn set_grow(&mut self, id: NodeId, grow: f32) -> Result<(), Error> {
        style_writes::set_grow(self, id, grow)
    }

    pub fn set_padding(&mut self, id: NodeId, edges: f32) -> Result<(), Error> {
        style_writes::set_padding(self, id, edges)
    }

    pub fn set_padding_edges(&mut self, id: NodeId, edges: Edges) -> Result<(), Error> {
        style_writes::set_padding_edges(self, id, edges)
    }

    pub fn set_padding_edge(
        &mut self,
        id: NodeId,
        edge: super::BoxEdge,
        value: f32,
    ) -> Result<(), Error> {
        style_writes::set_padding_edge(self, id, edge, value)
    }

    pub fn set_inset_edge(
        &mut self,
        id: NodeId,
        edge: super::BoxEdge,
        value: Option<f32>,
    ) -> Result<(), Error> {
        style_writes::set_inset_edge(self, id, edge, value)
    }

    pub fn set_transform_component(
        &mut self,
        id: NodeId,
        component: u8,
        value: f32,
    ) -> Result<(), Error> {
        style_writes::set_transform_component(self, id, component, value)
    }

    pub fn set_margin(&mut self, id: NodeId, edges: Edges) -> Result<(), Error> {
        style_writes::set_margin(self, id, edges)
    }

    pub fn set_min_size(&mut self, id: NodeId, width: f32, height: f32) -> Result<(), Error> {
        style_writes::set_min_size(self, id, width, height)
    }

    pub fn set_min_axis(
        &mut self,
        id: NodeId,
        width: AxisSize,
        height: AxisSize,
    ) -> Result<(), Error> {
        style_writes::set_min_axis(self, id, width, height)
    }

    pub fn set_max_axis(
        &mut self,
        id: NodeId,
        width: AxisSize,
        height: AxisSize,
    ) -> Result<(), Error> {
        style_writes::set_max_axis(self, id, width, height)
    }

    pub fn set_max_size(&mut self, id: NodeId, width: f32, height: f32) -> Result<(), Error> {
        style_writes::set_max_size(self, id, width, height)
    }

    pub fn set_shrink(&mut self, id: NodeId, shrink: f32) -> Result<(), Error> {
        style_writes::set_shrink(self, id, shrink)
    }

    pub fn set_basis(&mut self, id: NodeId, basis: f32) -> Result<(), Error> {
        style_writes::set_basis(self, id, basis)
    }

    pub fn set_align_self(&mut self, id: NodeId, alignment: Alignment) -> Result<(), Error> {
        style_writes::set_align_self(self, id, alignment)
    }

    pub fn set_radius(&mut self, id: NodeId, radius: f32) -> Result<(), Error> {
        style_writes::set_radius(self, id, radius)
    }

    pub fn set_cull_paint(&mut self, id: NodeId, cull: bool) -> Result<(), Error> {
        style_writes::set_cull_paint(self, id, cull)
    }

    pub fn set_alpha(&mut self, id: NodeId, alpha: u8) -> Result<(), Error> {
        style_writes::set_alpha(self, id, alpha)
    }

    pub(in crate::tree) fn write_alpha(&mut self, id: NodeId, alpha: u8) -> Result<(), Error> {
        style_writes::write_alpha(self, id, alpha)
    }

    pub fn set_align(&mut self, id: NodeId, alignment: Alignment) -> Result<(), Error> {
        style_writes::set_align(self, id, alignment)
    }

    pub fn set_reverse(&mut self, id: NodeId, reverse: bool) -> Result<(), Error> {
        style_writes::set_reverse(self, id, reverse)
    }

    pub fn viewport_size(&self) -> (f32, f32) {
        style_writes::viewport_size(self)
    }

    pub fn set_row_cross(&mut self, id: NodeId, align: super::RowCrossAlign) -> Result<(), Error> {
        style_writes::set_row_cross(self, id, align)
    }

    pub fn set_justify(&mut self, id: NodeId, justify: Justify) -> Result<(), Error> {
        style_writes::set_justify(self, id, justify)
    }

    pub fn set_wrap(&mut self, id: NodeId, wrap: bool) -> Result<(), Error> {
        style_writes::set_wrap(self, id, wrap)
    }

    pub fn set_fill(&mut self, id: NodeId) -> Result<(), Error> {
        style_writes::set_fill(self, id)
    }

    pub fn set_size(&mut self, id: NodeId, width: f32, height: f32) -> Result<(), Error> {
        style_writes::set_size(self, id, width, height)
    }

    pub fn set_axis_size(
        &mut self,
        id: NodeId,
        width: AxisSize,
        height: AxisSize,
    ) -> Result<(), Error> {
        style_writes::set_axis_size(self, id, width, height)
    }

    pub fn set_size_axis(&mut self, id: NodeId, axis: u8, size: AxisSize) -> Result<(), Error> {
        style_writes::set_size_axis(self, id, axis, size)
    }

    pub fn set_aspect_ratio(&mut self, id: NodeId, ratio: Option<f32>) -> Result<(), Error> {
        style_writes::set_aspect_ratio(self, id, ratio)
    }

    pub fn set_position(&mut self, id: NodeId, absolute: bool) -> Result<(), Error> {
        style_writes::set_position(self, id, absolute)
    }

    pub fn set_inset(&mut self, id: NodeId, inset: Inset) -> Result<(), Error> {
        style_writes::set_inset(self, id, inset)
    }

    pub fn set_grid_placement(
        &mut self,
        id: NodeId,
        column_start: GridLine,
        column_end: GridLine,
        row_start: GridLine,
        row_end: GridLine,
    ) -> Result<(), Error> {
        style_writes::set_grid_placement(self, id, column_start, column_end, row_start, row_end)
    }

    pub fn set_grid_line(&mut self, id: NodeId, edge: u8, line: GridLine) -> Result<(), Error> {
        style_writes::set_grid_line(self, id, edge, line)
    }

    pub fn set_image(
        &mut self,
        id: NodeId,
        source: &str,
        intrinsic: Option<(f32, f32)>,
    ) -> Result<(), Error> {
        style_writes::set_image(self, id, source, intrinsic)
    }

    pub(in crate::tree) fn set_shared_image(
        &mut self,
        id: NodeId,
        source: Arc<str>,
        intrinsic: Option<(f32, f32)>,
    ) -> Result<(), Error> {
        style_writes::set_shared_image(self, id, source, intrinsic)
    }

    pub fn set_image_mode(
        &mut self,
        id: NodeId,
        mode: crate::scene::ContentMode,
        required: bool,
    ) -> Result<(), Error> {
        style_writes::set_image_mode(self, id, mode, required)
    }

    // --- text_measure delegates ---

    pub(in crate::tree) fn queue_text_measure(&mut self, id: NodeId) {
        text_measure::queue_text_measure(self, id);
    }
}

pub(super) fn rubber_band(x: f32, y: f32, max_x: f32, max_y: f32) -> (f32, f32) {
    (x.clamp(0.0, max_x.max(0.0)), y.clamp(0.0, max_y.max(0.0)))
}

pub(super) fn nearest_offset(current: f32, start: f32, end: f32, view: f32) -> f32 {
    if end - start <= view {
        if start < current {
            start
        } else if end > current + view {
            end - view
        } else {
            current
        }
    } else if start < current {
        start
    } else {
        end - view
    }
}

fn is_length(size: Dimension) -> bool {
    matches!(size.expand(), ExpandedDimension::Length(_))
}

/// 0 hides the subtree, 1 is an opacity layer, 2 draws into the parent run.
fn alpha_bucket(alpha: Option<u8>) -> u8 {
    match alpha {
        Some(0) => 0,
        Some(255) | None => 2,
        Some(_) => 1,
    }
}

pub(super) fn finite_number(value: f32) -> Result<(), Error> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(Error::BadNumber)
    }
}

/// Why the next `layout` has to run, plus how the last stretch measured text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayoutCause {
    #[default]
    None,
    Viewport,
    Style,
    Text,
    Structure,
}

impl LayoutCause {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Viewport => "viewport",
            Self::Style => "style",
            Self::Text => "text",
            Self::Structure => "structure",
        }
    }
}

/// Counters from [`Tree::take_layout_trace`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayoutTrace {
    pub laywork_ms: f64,
    pub passes: u32,
    pub root_layouts: u32,
    pub local_layouts: u32,
    pub same_text_layouts: u32,
    pub text_reused: u32,
    pub text_shaped: u32,
    pub text_probes: TextProbeTrace,
    pub cause: LayoutCause,
    pub root_trigger: Option<RootLayoutTrigger>,
    pub cache_hits: u32,
    pub cache_misses: u32,
}

/// Work spent replaying the saved leaf constraints of changed text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextProbeTrace {
    pub check_time: Duration,
    pub measure_time: Duration,
    pub queries: u32,
    pub intrinsic: u32,
    /// Queries with the same width and intrinsic mode as an earlier query of this node.
    pub repeated: u32,
    pub cache_hits: u32,
    pub cache_misses: u32,
}

/// The first invalidation that reached the root in one layout pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RootLayoutTrigger {
    pub node: Option<NodeId>,
    pub cause: &'static str,
}

pub(super) fn finite_positive(value: f32) -> Result<f32, Error> {
    if value.is_finite() && value >= 0.0 {
        Ok(value)
    } else {
        Err(Error::BadNumber)
    }
}

fn axis_dimension<T: TaffyAuto + FromLength + FromPercent>(size: AxisSize) -> Result<T, Error> {
    match size {
        AxisSize::Auto => Ok(auto()),
        AxisSize::Points(value) => Ok(length(finite_positive(value)?)),
        AxisSize::Fraction(value) => {
            finite_positive(value)?;
            Ok(percent(value))
        }
    }
}

fn inset_edge(edge: Option<f32>) -> Result<LengthPercentageAuto, Error> {
    match edge {
        None => Ok(auto()),
        Some(value) => {
            finite_number(value)?;
            Ok(length(value))
        }
    }
}

fn grid_placement(slot: GridLine) -> Result<GridPlacement, Error> {
    match slot {
        GridLine::Auto => Ok(GridPlacement::Auto),
        GridLine::Line(index) => {
            if index == 0 {
                return Err(Error::BadNumber);
            }
            Ok(line(index))
        }
        GridLine::Span(count) => {
            if count == 0 {
                return Err(Error::BadNumber);
            }
            Ok(span(count))
        }
    }
}

pub(super) fn align_axes(alignment: Alignment) -> (AlignItems, JustifyContent) {
    match alignment {
        Alignment::Start => (AlignItems::START, JustifyContent::START),
        Alignment::Center => (AlignItems::CENTER, JustifyContent::CENTER),
        Alignment::End => (AlignItems::END, JustifyContent::END),
    }
}

fn edges_rect<T: FromLength>(edges: Edges) -> Result<taffy::Rect<T>, Error> {
    finite_number(edges.top)?;
    finite_number(edges.right)?;
    finite_number(edges.bottom)?;
    finite_number(edges.left)?;
    Ok(taffy::Rect {
        left: length(edges.left),
        right: length(edges.right),
        top: length(edges.top),
        bottom: length(edges.bottom),
    })
}

fn edge_rect(edges: Edges) -> Result<taffy::Rect<LengthPercentage>, Error> {
    edges_rect(edges)
}

fn points_of(value: LengthPercentage) -> f32 {
    match value.expand() {
        ExpandedLengthPercentage::Length(points) => points,
        ExpandedLengthPercentage::Percent(_) => 0.0,
    }
}

fn auto_points(value: LengthPercentageAuto) -> Option<f32> {
    match value.expand() {
        ExpandedLengthPercentageAuto::Length(points) => Some(points),
        ExpandedLengthPercentageAuto::Auto | ExpandedLengthPercentageAuto::Percent(_) => None,
    }
}

fn axis_size_of(value: Dimension) -> AxisSize {
    match value.expand() {
        ExpandedDimension::Length(points) => AxisSize::Points(points),
        ExpandedDimension::Percent(fraction) => AxisSize::Fraction(fraction),
        _ => AxisSize::Auto,
    }
}

fn grid_line_of(value: GridPlacement) -> GridLine {
    match value {
        GridPlacement::Line(line) => GridLine::Line(line.as_i16()),
        GridPlacement::Span(count) => GridLine::Span(count),
        _ => GridLine::Auto,
    }
}

fn margin_rect(edges: Edges) -> Result<taffy::Rect<LengthPercentageAuto>, Error> {
    edges_rect(edges)
}

fn align_self(alignment: Alignment) -> AlignSelf {
    match alignment {
        Alignment::Start => AlignSelf::START,
        Alignment::Center => AlignSelf::CENTER,
        Alignment::End => AlignSelf::END,
    }
}

pub(super) fn tracks<T>(sizes: &[TrackSize]) -> Result<Vec<T>, Error>
where
    T: TaffyMinContent + TaffyMaxContent + FromLength + FromFr,
{
    let mut out = Vec::with_capacity(sizes.len());
    for size in sizes {
        out.push(match *size {
            TrackSize::MinContent => T::MIN_CONTENT,
            TrackSize::MaxContent => T::MAX_CONTENT,
            TrackSize::Points(value) => {
                finite_positive(value)?;
                T::from_length(value)
            }
            TrackSize::Fraction(value) => {
                finite_number(value)?;
                if value < 0.0 {
                    return Err(Error::BadNumber);
                }
                T::from_fr(value)
            }
        });
    }
    Ok(out)
}

fn justify_content(justify: Justify) -> JustifyContent {
    match justify {
        Justify::Start => JustifyContent::START,
        Justify::Center => JustifyContent::CENTER,
        Justify::End => JustifyContent::END,
        Justify::SpaceBetween => JustifyContent::SPACE_BETWEEN,
        Justify::SpaceAround => JustifyContent::SPACE_AROUND,
        Justify::SpaceEvenly => JustifyContent::SPACE_EVENLY,
    }
}

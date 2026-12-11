//! Taffy styles, measure, and the viewport.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustc_hash::{FxHashMap, FxHashSet};

use taffy::prelude::*;
use taffy::style::{ExpandedDimension, ExpandedLengthPercentage, ExpandedLengthPercentageAuto};

use super::node::{Kind, LayoutFlags, PaintFlags, Slot, SubtreeSpace};
use super::{Alignment, AxisSize, Edges, GridLine, Inset, Justify, NodeId, Rect, TrackSize, Tree};
use crate::{
    Error,
    text::{SINGLE_LINE_MAX, Shaper, TextSize},
};

pub(super) use super::style_presets::{
    content_box, fill_track, flex_style, scroll_style_for, stack_style,
};

mod invalidation;
mod motion;
mod panel;
mod style_writes;
#[cfg(test)]
mod tests;
mod text_measure;

use text_measure::{MeasureEnv, leaf_output, measure_leaf};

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
        self.origin = (x, y);
        let previous = self.viewport.unwrap_or_default();
        let next = (width.max(0.0), height.max(0.0));
        self.viewport = Some(next);
        use crate::style::tailwind::deps;
        let changed = (u16::from(previous.0 != next.0) * deps::WIDTH)
            | (u16::from(previous.1 != next.1) * deps::HEIGHT);
        self.invalidate_style_deps(changed);
        self.note_layout(LayoutCause::Viewport);
        if let Some(root) = self.root {
            if let Some(taffy) = self.node(root)?.taffy {
                self.taffy.dirty_root(taffy, "viewport");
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
        let window = (window_w.max(0.0), window_h.max(0.0));
        let safe = (left.max(0.0), top.max(0.0), right.max(0.0), bottom.max(0.0));
        if self.window != window || self.safe != safe {
            self.safe = safe;
            self.invalidate_style_insets();
            self.window = window;
            self.canvas_geometry_changed();
        }

        Ok(())
    }

    /// True when the next `layout` must run Taffy.
    pub fn is_dirty(&self) -> bool {
        self.needs_layout
    }

    pub fn needs_layout(&self) -> bool {
        self.needs_layout
    }

    pub fn needs_paint(&self) -> bool {
        self.needs_paint || !self.style_queue.is_empty() || !self.positional_parents.is_empty()
    }

    pub fn layout_passes(&self) -> u64 {
        self.layout_passes
    }

    pub(super) fn note_layout(&mut self, cause: LayoutCause) {
        if self.layout_cause == LayoutCause::None {
            self.layout_cause = cause;
        }
        if self.pending_layout_cause == LayoutCause::None {
            self.pending_layout_cause = cause;
        }
    }

    pub fn trace_text_probes(&mut self, enabled: bool) {
        self.trace_text_probes = enabled;
    }

    /// Layout counters since the previous take. The next frame starts at zero.
    pub fn take_layout_trace(&mut self) -> LayoutTrace {
        let (cache_hits, cache_misses) = self.taffy.take_cache_counts();
        let trace = LayoutTrace {
            laywork_ms: self.layout_work_ms,
            passes: self.layout_entries,
            root_layouts: self.root_layouts,
            local_layouts: self.local_layouts,
            same_text_layouts: self.same_text_layouts,
            text_reused: self.text_reused.take(),
            text_shaped: self.text_shaped.take(),
            text_probes: std::mem::take(&mut self.text_probes),
            cause: self.layout_cause,
            root_trigger: self.root_layout_trigger.take(),
            cache_hits,
            cache_misses,
        };
        self.layout_work_ms = 0.0;
        self.layout_entries = 0;
        self.root_layouts = 0;
        self.local_layouts = 0;
        self.same_text_layouts = 0;
        self.layout_cause = LayoutCause::None;
        trace
    }

    pub fn layout(&mut self) -> Result<(), Error> {
        self.layout_flow()?;
        const MAX_CONTAINER_PASSES: usize = 32;
        let mut seen: FxHashSet<Vec<(u64, Option<u32>)>> = FxHashSet::default();
        for _ in 0..MAX_CONTAINER_PASSES {
            if self.containers.is_empty() || !self.commit_container_sizes() {
                return self.solve_post_layout_constraints();
            }
            let mut snapshot: Vec<_> = self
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
        if !self.changed_text.is_empty() {
            self.open_measure();
            self.check_changed_text()?;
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
        if self.node(cell)?.style.size != size {
            let mut style = self.node(cell)?.style.as_ref().clone();
            style.size = size;
            self.write_style(cell, style)?;
        }
        let node = self.node(cell)?;
        let taffy = node.taffy.ok_or(Error::UnknownNode)?;
        let origin = (node.x, node.y);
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
        let mut measured = Vec::new();
        let mut env = MeasureEnv {
            slots: &self.slots,
            shaper: &mut *self.shaper,
            text_scale: self.text_scale,
            text_reused: &self.text_reused,
            text_shaped: &self.text_shaped,
            provisional: FxHashMap::default(),
        };
        if self.taffy.compute_cell_layout(
            taffy,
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
        ) {
            for id in measured {
                self.note_text(id);
            }
            self.place_boundary_at(cell, Some(origin))?;
            self.sync_metrics();
            self.semantics_geometry_changed(Some(cell));
            self.canvas_geometry_changed();
            if !self.queue_list_cell_picture_patch(cell) {
                self.mark_paint();
            }
        }
        let node = self.node(cell)?;
        Ok((node.w, node.h))
    }

    pub(super) fn set_cell_origin(&mut self, cell: NodeId, x: f32, y: f32) {
        let Some(node) = self.node_mut(cell).ok() else {
            return;
        };
        if (node.x, node.y) != (x, y) {
            (node.x, node.y) = (x, y);
            let parent = node.parent;
            self.layout_geometry_epoch = self.layout_geometry_epoch.wrapping_add(1);
            self.semantics_geometry_changed(Some(cell));
            if parent.is_some_and(|id| self.has_nonzero_child_z_index(id))
                || !self.queue_list_cell_origin_patch(cell, x, y)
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
        let Some(node) = self.node_mut(cell).ok() else {
            return;
        };
        if node.layout_flags.contains(LayoutFlags::LIST_SPARE) != spare {
            node.layout_flags.set(LayoutFlags::LIST_SPARE, spare);
            if spare {
                self.conceal_list_cell_interactions(cell);
            }
            self.mark_semantics_chain(cell);
            self.paint_layer_value();
        }
    }

    pub(super) fn conceal_list_cell_interactions(&mut self, cell: NodeId) {
        let gestures = self.conceal(cell);
        self.style_gestures.extend(gestures);
    }

    pub(super) fn has_dirty_cells(&self) -> bool {
        self.taffy.has_dirty_roots()
    }

    pub(super) fn is_cell_dirty(&self, cell: NodeId) -> bool {
        self.get(cell)
            .and_then(|node| node.taffy)
            .is_some_and(|id| self.taffy.is_cell_dirty(id))
    }

    pub(super) fn is_cell_ready(&self, cell: NodeId) -> bool {
        self.get(cell).is_some_and(|node| {
            !node.layout_flags.contains(LayoutFlags::LIST_SPARE) && !self.is_cell_dirty(cell)
        })
    }

    pub(super) fn list_cell_ancestor(&self, mut id: NodeId) -> Option<NodeId> {
        loop {
            let node = self.get(id)?;
            if node.layout_flags.contains(LayoutFlags::LIST_CELL) {
                return Some(id);
            }
            id = node.parent?;
        }
    }

    fn layout_flow(&mut self) -> Result<(), Error> {
        self.flush_styles()?;
        if !self.needs_layout && self.laid_out {
            return Ok(());
        }
        let pass = self.layout_passes.saturating_add(1);
        let _trace = tracing::debug_span!(target: "impasto::layout", "layout_pass",
            pass, cause = self.pending_layout_cause.name())
        .entered();
        let root = self.root.ok_or(Error::NoRoot)?;
        let root_taffy = self.node(root)?.taffy.ok_or(Error::NoRoot)?;
        let available = match self.viewport {
            Some((width, height)) => Size {
                width: AvailableSpace::Definite(width),
                height: AvailableSpace::Definite(height),
            },
            None => Size::MAX_CONTENT,
        };
        let started = Instant::now();
        let mut measured = Vec::new();
        self.open_measure();
        {
            let _span =
                tracing::trace_span!(target: "impasto::layout", "check_changed_text").entered();
            self.check_changed_text()?;
        }
        self.taffy.begin_layout();
        let taffy_started = Instant::now();
        let (root_trigger, local) = {
            let _span = tracing::debug_span!(target: "impasto::layout", "taffy_compute").entered();
            let mut env = MeasureEnv {
                slots: &self.slots,
                shaper: &mut *self.shaper,
                text_scale: self.text_scale,
                text_reused: &self.text_reused,
                text_shaped: &self.text_shaped,
                provisional: FxHashMap::default(),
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
            let (root_trigger, local) = self.taffy.relayout(!self.laid_out, &mut measure);
            if root_trigger.is_some() {
                self.taffy
                    .compute_layout_with_measure(root_taffy, available, &mut measure);
            }
            (root_trigger, local)
        };
        self.taffy_ms += taffy_started.elapsed().as_secs_f64() * 1000.0;
        for id in measured {
            self.note_text(id);
        }
        {
            let _span = tracing::trace_span!(target: "impasto::layout", "place_boundary").entered();
            if let Some(trigger) = root_trigger {
                self.place_boundary(root)?;
                self.semantics_geometry_changed(None);
                self.root_layout_trigger.get_or_insert(trigger);
                self.root_layouts = self.root_layouts.saturating_add(1);
            } else {
                for &id in &local {
                    self.place_boundary(id)?;
                    self.semantics_geometry_changed(Some(id));
                }
            }
        }
        self.local_layouts = self
            .local_layouts
            .saturating_add(crate::cast::u32_from_usize(local.len()));
        if root_trigger.is_some() || !local.is_empty() {
            self.layout_passes = self.layout_passes.saturating_add(1);
            self.layout_entries = self.layout_entries.saturating_add(1);
            self.canvas_geometry_changed();
            self.mark_paint();
        }
        self.needs_layout = false;
        self.laid_out = true;
        self.refresh_size_dependent_styles()?;
        self.pending_layout_cause = LayoutCause::None;
        {
            let _span = tracing::trace_span!(target: "impasto::layout", "sync_metrics").entered();
            self.sync_metrics();
        }
        self.layout_work_ms += started.elapsed().as_secs_f64() * 1000.0;
        if self.debug_scan_enabled() {
            self.scan_overflow();
        }
        Ok(())
    }

    pub(super) fn write_style(&mut self, id: NodeId, style: Style) -> Result<(), Error> {
        self.write_shared_style(id, Rc::new(style))
    }

    pub(super) fn write_shared_style(&mut self, id: NodeId, style: Rc<Style>) -> Result<(), Error> {
        let node = self.node(id)?;
        let changed = !Rc::ptr_eq(&node.style, &style) && node.style != style;
        if changed {
            let taffy_id = node.taffy;
            let kind = node.kind;
            let is_root = self.root == Some(id);
            {
                let node = self.node_mut(id)?;
                node.style = Rc::clone(&style);
                let points = is_length(style.size.width) && is_length(style.size.height);
                node.layout_flags.set(
                    LayoutFlags::RELAYOUT_BOUNDARY,
                    node.layout_flags.contains(LayoutFlags::LIST_CELL)
                        || kind == Kind::Scroll
                        || is_root
                        || points,
                );
            }
            if let Some(taffy_id) = taffy_id {
                self.taffy.set_style(taffy_id, Rc::clone(&style))?;
                if is_root {
                    self.taffy.dirty_root(taffy_id, "style");
                }
            }
        }
        if !self.style_applying {
            let generation = id.generation;
            if let Some(slot) = self.style_nodes.get_mut(id.index)
                && slot.generation == generation
            {
                slot.preset = Rc::clone(&style);
                slot.preset_tag = 0;
            }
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
        if let Some(taffy_id) = self.node(id)?.taffy {
            self.taffy.mark_dirty(taffy_id)?;
        }
        self.mark_layout_from(id);
        Ok(())
    }

    pub fn layout_timing(&self) -> (f64, f64) {
        (self.taffy_ms, self.sync_ms)
    }

    #[cfg(feature = "js")]
    pub(crate) fn layout_work_ms(&self) -> f64 {
        self.layout_work_ms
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
        let node = self.node(id)?;
        let taffy = node.taffy.ok_or(Error::UnknownNode)?;
        if node.kind == Kind::Text {
            self.taffy.set_child_placement_pending(taffy, false);
            return self.place_inline_children(id);
        }
        // A moved box can keep all of its descendants' scene-local geometry.
        // Rounding, hoisted positioning and inline measurement report descendant changes.
        let dirty = LayoutFlags::LAYOUT_DIRTY | LayoutFlags::BOUNDARY_DIRTY;
        if !node.layout_flags.intersects(dirty) && !self.taffy.children_need_placement(taffy) {
            return Ok(());
        }
        let mut child = node.first_child;
        while let Some(current) = child {
            let node = self.node(current)?;
            child = node.next;
            if !node.layout_flags.contains(LayoutFlags::LIST_CELL)
                && (node.layout_flags.intersects(dirty)
                    || node
                        .taffy
                        .is_some_and(|taffy| self.taffy.subtree_changed(taffy)))
            {
                self.place_boundary(current)?;
            }
        }
        self.taffy.set_child_placement_pending(taffy, false);
        self.clear_layout_flags(id);
        Ok(())
    }

    fn place_inline_children(&mut self, id: NodeId) -> Result<(), Error> {
        if self.node(id)?.first_child.is_some() {
            self.sync_metrics_one(id);
            let node = self.node(id)?;
            let content = (node.content_x, node.content_y);
            let placements = node
                .text()
                .and_then(|text| text.metrics.as_ref())
                .map_or_else(
                    || Arc::from([]),
                    |metrics| Arc::clone(&metrics.inline_placements),
                );
            let mut child = node.first_child;
            while let Some(current) = child {
                let placed = placements
                    .iter()
                    .find(|placement| placement.id == current.to_raw() && !placement.hidden);
                let node = self.node_mut(current)?;
                let hidden = node.layout_flags.contains(LayoutFlags::INLINE_HIDDEN);
                node.layout_flags
                    .set(LayoutFlags::INLINE_HIDDEN, placed.is_none());
                child = node.next;
                if hidden != placed.is_none() {
                    self.invalidate_subtree_layers(current);
                    self.mark_semantics_chain(current);
                    if placed.is_none() {
                        let gestures = self.conceal(current);
                        self.arena.pending.extend(gestures);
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

    #[cfg(feature = "js")]
    pub(crate) fn layout_geometry_epoch(&self) -> u64 {
        self.layout_geometry_epoch
    }

    #[cfg(feature = "js")]
    pub(crate) fn has_layout(&self) -> bool {
        self.laid_out
    }

    fn write_box_at(&mut self, id: NodeId, origin: Option<(f32, f32)>) -> Result<(), Error> {
        let scene_node = self.node(id)?;
        let taffy_id = scene_node.taffy.ok_or(Error::UnknownNode)?;
        let origin = if origin.is_none()
            && let Some(parent) = scene_node.parent
            && let Some(owner) = self.taffy.hoisted_owner(taffy_id)
        {
            let location = self.taffy.layout(taffy_id)?.location;
            let (px, py) = self.layout_point(parent)?;
            let (ox, oy) = self.layout_point(owner)?;
            Some((location.x + ox - px, location.y + oy - py))
        } else {
            origin
        };
        let (x, y, w, h, content_x, content_y, content_w, content_h) = {
            let layout = self.taffy.layout(taffy_id)?;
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
        let (w, h, content_w, content_h) =
            if scene_node.layout_flags.contains(LayoutFlags::LIST_CONTENT) {
                (
                    scene_node.w,
                    scene_node.h,
                    scene_node.content_w,
                    scene_node.content_h,
                )
            } else {
                (w, h, content_w, content_h)
            };
        // Relative descendants keep their scene-local coordinates when their
        // parent moves. Hoisted boxes still go through the origin calculation.
        if (scene_node.x, scene_node.y, scene_node.w, scene_node.h) == (x, y, w, h)
            && (
                scene_node.content_x,
                scene_node.content_y,
                scene_node.content_w,
                scene_node.content_h,
            ) == (content_x, content_y, content_w, content_h)
        {
            return Ok(());
        }
        let node = self.node_mut(id)?;
        let resized_page = node
            .scroll_geom()
            .filter(|s| {
                node.w != w
                    && matches!(
                        s.phase,
                        crate::motion::ScrollPhase::Idle | crate::motion::ScrollPhase::Settling
                    )
            })
            .and_then(|s| s.page_anchor);
        let parent = node.parent;
        node.x = x;
        node.y = y;
        node.w = w;
        node.h = h;
        node.content_x = content_x;
        node.content_y = content_y;
        node.content_w = content_w;
        node.content_h = content_h;
        if let Some(page) = resized_page {
            self.constraints.resized_pages.insert(id, page);
        }
        self.layout_geometry_epoch = self.layout_geometry_epoch.wrapping_add(1);
        self.stage_repaint(id, super::RepaintReason::LAYOUT_GEOMETRY);
        self.dirty_picture(id);
        if (self.renders_layer_node(id) || self.is_picture_owner(id))
            && let Some(parent) = parent
        {
            self.dirty_picture(parent);
        }
        self.layer_epoch = self.layer_epoch.wrapping_add(1);
        Ok(())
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

pub(super) fn live_node(slots: &[Slot], id: NodeId) -> Result<&super::node::Node, Error> {
    let slot = slots.get(id.slot()).ok_or(Error::UnknownNode)?;
    if slot.generation != id.generation {
        return Err(Error::UnknownNode);
    }
    slot.node.as_ref().ok_or(Error::UnknownNode)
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

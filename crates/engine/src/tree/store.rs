//! Slots, generations, and structural edits.

use crate::geometry::MAX_GENERATION;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use taffy::prelude::*;

use super::layout::{
    align_axes, content_box, finite_number, flex_style, scroll_style_for, stack_style, tracks,
};
use super::node::{
    Content, ImagePayload, Kind, LayoutFlags, Node, PaintFlags, Slot, TextPayload, TransformGeom,
};
use super::node_ids::ReservedNodeId;
#[cfg(feature = "js")]
use super::topology::RangePlan;
use super::topology::{InsertPlan, Links, Topology};
use super::{Alignment, Discarded, Gesture, NodeId, TextProbeTrace, TrackSize, Tree};
use crate::{Error, text::Shaper};

fn taffy_attached(parent: &Node, child: &Node) -> bool {
    !parent.is_text() && !child.layout_flags.contains(LayoutFlags::LIST_CELL)
}

impl Tree {
    pub fn new(shaper: impl Shaper + 'static) -> Self {
        Self {
            slots: Vec::new(),
            #[cfg(feature = "js")]
            inline_objects: HashMap::new(),
            #[cfg(feature = "js")]
            drivers: super::list::DriverSet::new(),
            ids: Rc::default(),
            taffy: super::LayoutStore::default(),
            shaper: Box::new(shaper),
            measure_open: false,
            root: None,
            pending_discard: Vec::new(),
            arena: super::gesture::PointerTable::default(),
            hit_slop: HashMap::new(),
            focused: None,
            blur_on_outside_tap: false,
            scopes: Vec::new(),
            motions: Vec::new(),
            next_motion_id: 0,
            next_scroll_rule: 0,
            back_progress: 0.0,
            scroll_bindings: HashMap::new(),
            scroll_geometry_epoch: 0,
            scroll_threshold_epoch: None,
            scroll_thresholds: Default::default(),
            motion_layers: HashMap::new(),
            list_child_order: Default::default(),
            list_compositor_windows: HashMap::new(),
            motion_ends: Vec::new(),
            clock_ms: 0.0,
            applying_motion: false,
            zero_alpha_images: HashSet::new(),
            pictures: HashMap::new(),
            runs: HashMap::new(),
            run: super::record::RunState::default(),
            finished_owners: Vec::new(),
            subtree_layers: HashMap::new(),
            layer_stack: Vec::new(),
            layer_tail: Vec::new(),
            layer_top: None,
            picture_writes: 0,
            layer_record_visits: 0,
            layer_epoch: 0,
            constraints: Default::default(),
            canvas_geometry_epoch: 0,
            structure_epoch: 0,
            layout_geometry_epoch: 0,
            layers: crate::scene::LayerTree::empty(),
            retained_layers: Default::default(),
            shader_effects: HashMap::new(),
            semantics_cache: Default::default(),
            semantics_generation: 0,
            semantics_mode_seen: crate::semantics::SemanticsMode::Off,
            semantics_autofill_seen: false,
            semantics_dirty: Vec::new(),
            semantics_dirty_subtrees: Vec::new(),
            semantics_order: Vec::new(),
            platform_views: HashSet::new(),
            image_counts: HashMap::new(),
            image_generation: 0,
            scroll_notices: Vec::new(),
            scroll_paint_updates: 0,
            needs_layout: false,
            needs_paint: false,
            layout_passes: 0,
            pending_text: Vec::new(),
            changed_text: Vec::new(),
            sync_visited: 0,
            sync_synced: 0,
            sync_ms: 0.0,
            taffy_ms: 0.0,
            layout_work_ms: 0.0,
            layout_entries: 0,
            root_layouts: 0,
            root_layout_trigger: None,
            local_layouts: 0,
            same_text_layouts: 0,
            layout_cause: super::LayoutCause::None,
            pending_layout_cause: super::LayoutCause::None,
            text_reused: Cell::new(0),
            text_shaped: Cell::new(0),
            trace_text_probes: false,
            text_probes: TextProbeTrace::default(),
            scroll_semantics: Vec::new(),
            semantics_full: false,
            semantics_enabled: false,
            autofill_enabled: false,
            autofill_nodes: Default::default(),
            sweep_stack: Vec::new(),
            sweep_children: Vec::new(),
            text_scale: 1.0,
            pixel_scale: 1.0,
            laid_out: false,
            origin: (0.0, 0.0),
            viewport: None,
            window: (0.0, 0.0),
            safe: (0.0, 0.0, 0.0, 0.0),
            refresh_pending: Vec::new(),
            debug: super::debug::DebugState::default(),
            containers: Default::default(),
            focus_groups: Default::default(),
            groups: Default::default(),
            cursors: Default::default(),
            cursor_pointer: None,
            cursor_hit: Default::default(),
            cursor_sent: style::Cursor::Default,
            style_nodes: HashMap::new(),
            style_queue: Vec::new(),
            positional_parents: Vec::new(),
            style_applying: false,
            class_env: Default::default(),
            style_theme_rev: 0,
            style_keyboard_height: 0.0,
            resolved_styles: Default::default(),
            tailwind: style::tailwind::Tailwind::with_default_tokens(),
            size_dependent_styles: Default::default(),
            style_gestures: Vec::new(),
            style_resolves: 0,
            repaint_boundaries_dirtied: 0,
        }
    }

    pub fn row(&mut self, gap: f32) -> Result<NodeId, Error> {
        self.container(Kind::View, flex_style(FlexDirection::Row, gap))
    }

    pub fn column(&mut self, gap: f32) -> Result<NodeId, Error> {
        self.container(Kind::View, flex_style(FlexDirection::Column, gap))
    }

    /// Column with min 0, shrink 0, and no parent max. Older constructors keep
    /// all constructors use the same sizing defaults.
    pub fn view(&mut self) -> Result<NodeId, Error> {
        self.container(Kind::View, super::style_presets::view_style())
    }

    pub fn grid(&mut self, columns: u16) -> Result<NodeId, Error> {
        let tracks = (0..columns).map(|_| min_content()).collect();
        self.grid_with_style(Style {
            display: Display::Grid,
            grid_template_columns: tracks,
            align_items: AlignItems::START,
            justify_items: AlignItems::START,
            flex_shrink: 0.0,
            min_size: super::style_presets::zero_min(),
            ..content_box()
        })
    }

    /// Grid with explicit column and row tracks. An empty list is [`Error::BadNumber`].
    pub fn grid_tracks(
        &mut self,
        columns: &[TrackSize],
        rows: &[TrackSize],
        gap: f32,
    ) -> Result<NodeId, Error> {
        finite_number(gap)?;
        if gap < 0.0 || columns.is_empty() || rows.is_empty() {
            return Err(Error::BadNumber);
        }
        let columns = tracks(columns)?;
        let rows = tracks(rows)?;
        self.grid_with_style(Style {
            display: Display::Grid,
            grid_template_columns: columns,
            grid_template_rows: rows,
            gap: Size {
                width: length(gap),
                height: length(gap),
            },
            align_items: AlignItems::STRETCH,
            justify_items: AlignItems::STRETCH,
            flex_shrink: 0.0,
            min_size: super::style_presets::zero_min(),
            ..content_box()
        })
    }

    /// Inset wrapper. A column, so several children stack and each one stretches
    /// to the inner width. A row here laid siblings out sideways and left the
    /// single child at its content width.
    pub fn padding(&mut self, edges: f32) -> Result<NodeId, Error> {
        let edge = length(edges);
        self.container(
            Kind::View,
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Column,
                flex_shrink: 0.0,
                min_size: super::style_presets::zero_min(),
                align_items: AlignItems::STRETCH,
                padding: Rect {
                    left: edge,
                    right: edge,
                    top: edge,
                    bottom: edge,
                },
                ..content_box()
            },
        )
    }

    pub fn align(&mut self, alignment: Alignment) -> Result<NodeId, Error> {
        let (cross, main) = align_axes(alignment);
        self.container(
            Kind::View,
            Style {
                display: Display::Flex,
                flex_shrink: 0.0,
                min_size: super::style_presets::zero_min(),
                align_items: cross,
                justify_content: main,
                ..content_box()
            },
        )
    }

    pub fn create_list_cell(&mut self, axis: super::list::ListAxis) -> Result<NodeId, Error> {
        self.materialize_list_cell(self.ids.reserve()?, axis)
    }

    pub(super) fn materialize_list_cell(
        &mut self,
        reserved: ReservedNodeId,
        axis: super::list::ListAxis,
    ) -> Result<NodeId, Error> {
        let mut style = super::style_presets::view_style();
        let cross = Dimension::percent(1.0);
        match axis {
            super::list::ListAxis::Vertical => style.size.width = cross,
            super::list::ListAxis::Horizontal => style.size.height = cross,
        }
        let id = self.materialize_reserved(reserved, Kind::View, style, Content::Container)?;
        let node = self.node_mut(id)?;
        node.layout_flags.insert(
            LayoutFlags::LIST_CELL | LayoutFlags::LIST_SPARE | LayoutFlags::RELAYOUT_BOUNDARY,
        );
        node.paint_flags
            .insert(PaintFlags::PICTURE_OWNER | PaintFlags::REPAINT_BOUNDARY);
        let layout = node.taffy.ok_or(Error::UnknownNode)?;
        self.taffy.set_independent_root(layout);
        Ok(id)
    }

    pub(super) fn set_list_child_order(&mut self, parent: NodeId, order: Vec<NodeId>) {
        if self.list_child_order.get(&parent) != Some(&order) {
            let z_ordered = self.has_nonzero_child_z_index(parent)
                || order
                    .iter()
                    .any(|&child| self.get(child).is_some_and(|node| node.z_index != 0));
            self.list_child_order.insert(parent, order);
            self.mark_semantics_chain(parent);
            if z_ordered {
                self.paint_layer_value();
            }
        }
    }

    pub(super) fn has_nonzero_child_z_index(&self, parent: NodeId) -> bool {
        if let Some(order) = self.list_child_order.get(&parent) {
            return order
                .iter()
                .any(|&child| self.get(child).is_some_and(|node| node.z_index != 0));
        }
        let mut cursor = self.get(parent).and_then(|node| node.first_child);
        while let Some(id) = cursor {
            let Some(node) = self.get(id) else {
                break;
            };
            if node.z_index != 0 {
                return true;
            }
            cursor = node.next;
        }
        false
    }

    pub(super) fn for_each_logical_child(&self, parent: NodeId, mut visit: impl FnMut(NodeId)) {
        if let Some(order) = self.list_child_order.get(&parent) {
            order.iter().copied().for_each(visit);
        } else {
            let mut child = self.get(parent).and_then(|node| node.first_child);
            while let Some(id) = child {
                visit(id);
                child = self.get(id).and_then(|node| node.next);
            }
        }
    }

    pub(super) fn for_each_logical_child_mut(
        &mut self,
        parent: NodeId,
        mut visit: impl FnMut(&mut Self, NodeId),
    ) {
        if self.list_child_order.contains_key(&parent) {
            let mut index = 0;
            while let Some(id) = self
                .list_child_order
                .get(&parent)
                .and_then(|order| order.get(index))
                .copied()
            {
                visit(self, id);
                index += 1;
            }
        } else {
            let mut child = self.get(parent).and_then(|node| node.first_child);
            while let Some(id) = child {
                child = self.get(id).and_then(|node| node.next);
                visit(self, id);
            }
        }
    }

    pub fn sized(&mut self, width: f32, height: f32) -> Result<NodeId, Error> {
        let id = self.container(
            Kind::View,
            Style {
                flex_shrink: 0.0,
                min_size: super::style_presets::zero_min(),
                size: Size {
                    width: length(width),
                    height: length(height),
                },
                ..content_box()
            },
        )?;
        self.node_mut(id)?
            .layout_flags
            .insert(LayoutFlags::RELAYOUT_BOUNDARY);
        Ok(id)
    }

    pub fn stack(&mut self) -> Result<NodeId, Error> {
        self.container(Kind::Stack, stack_style())
    }

    /// Clips descendants to this border box. A radius of zero is a rectangle.
    ///
    /// Hit testing uses the rounded outline. A point in the corner does not reach a child.
    pub fn clip(&mut self, corner_radius: f32) -> Result<NodeId, Error> {
        let id = self.container(Kind::Stack, stack_style())?;
        let node = self.node_mut(id)?;
        node.paint_flags.insert(PaintFlags::CLIP);
        node.paint_flags.insert(PaintFlags::REPAINT_BOUNDARY);
        node.write_paint(|paint| paint.corner_radius = corner_radius);
        Ok(id)
    }

    /// Composites descendants as one layer. `alpha` is 0–255.
    pub fn opacity(&mut self, alpha: u8) -> Result<NodeId, Error> {
        let id = self.container(Kind::Stack, stack_style())?;
        let node = self.node_mut(id)?;
        node.paint_flags.insert(PaintFlags::REPAINT_BOUNDARY);
        node.write_paint(|paint| paint.alpha = Some(alpha));
        Ok(id)
    }

    /// A viewport. Children lay out at their full size and may overflow the box.
    ///
    /// The border box is the viewport. `set_scroll_offset` moves paint and hit
    /// testing only, so a scroll frame does not invalidate Taffy's layout cache.
    /// The axis is [`crate::motion::ScrollAxis::Both`].
    pub fn scroll(&mut self) -> Result<NodeId, Error> {
        self.scroll_with(crate::motion::ScrollAxis::Both)
    }

    /// [`Tree::scroll`] locked to `axis` from the start.
    pub fn scroll_with(&mut self, axis: crate::motion::ScrollAxis) -> Result<NodeId, Error> {
        self.materialize_scroll(self.ids.reserve()?, axis)
    }

    pub(super) fn materialize_scroll(
        &mut self,
        reserved: ReservedNodeId,
        axis: crate::motion::ScrollAxis,
    ) -> Result<NodeId, Error> {
        let id = self.materialize_reserved(
            reserved,
            Kind::Scroll,
            scroll_style_for(axis),
            Content::Container,
        )?;
        if let Some(geom) = self.node_mut(id)?.scroll_mut() {
            geom.axis = axis;
        }
        Ok(id)
    }

    /// A paint transform around the current origin. Layout ignores it.
    ///
    /// Hit testing inverts the same translate, clockwise rotate, and uniform scale
    /// the recorder pushes.
    ///
    /// The initial transform is identity: no translation, no rotation, scale 1.
    pub fn transform(&mut self) -> Result<NodeId, Error> {
        let id = self.container(Kind::Stack, stack_style())?;
        let node = self.node_mut(id)?;
        node.paint_flags.insert(PaintFlags::TRANSFORM);
        node.paint_flags.insert(PaintFlags::REPAINT_BOUNDARY);
        node.transform = Some(Box::new(TransformGeom::identity()));
        Ok(id)
    }

    pub fn text(
        &mut self,
        utf8: impl Into<String>,
        font_size: f32,
        color: [u8; 4],
    ) -> Result<NodeId, Error> {
        let reserved = self.ids.reserve()?;
        self.materialize_text(reserved, Arc::from(utf8.into()), font_size, color)
    }

    pub(super) fn materialize_text(
        &mut self,
        reserved: ReservedNodeId,
        utf8: Arc<str>,
        font_size: f32,
        color: [u8; 4],
    ) -> Result<NodeId, Error> {
        let id = self.materialize_reserved(
            reserved,
            Kind::Text,
            content_box(),
            Content::Text(Box::new(TextPayload::new(utf8, font_size, color))),
        )?;
        self.note_text(id);
        Ok(id)
    }

    pub fn image(
        &mut self,
        source: impl Into<String>,
        width: f32,
        height: f32,
    ) -> Result<NodeId, Error> {
        let reserved = self.ids.reserve()?;
        self.materialize_image(reserved, Arc::from(source.into()), width, height, false)
    }

    pub(super) fn materialize_image(
        &mut self,
        reserved: ReservedNodeId,
        source: Arc<str>,
        width: f32,
        height: f32,
        required: bool,
    ) -> Result<NodeId, Error> {
        let id = self.materialize_reserved(
            reserved,
            Kind::Image,
            content_box(),
            Content::Image(ImagePayload {
                source: Arc::clone(&source),
                width,
                height,
                mode: crate::scene::ContentMode::Fill,
                required,
            }),
        )?;
        self.note_image(&source, 1);
        Ok(id)
    }

    /// Paints its border box and sizes itself to its children.
    ///
    /// `corner_radius` is in scene points. Zero paints a sharp rectangle and does not
    /// change hit testing.
    pub fn decorated(&mut self, color: [u8; 4], corner_radius: f32) -> Result<NodeId, Error> {
        let id = self.container(Kind::View, flex_style(FlexDirection::Column, 0.0))?;
        let node = self.node_mut(id)?;
        node.write_paint(|paint| {
            paint.fill = Some(color);
            paint.corner_radius = corner_radius;
        });
        Ok(id)
    }

    /// A view with pointer listeners participates in target selection.
    #[cfg(feature = "js")]
    pub(crate) fn set_event_listener(
        &mut self,
        id: NodeId,
        kind: u32,
        enabled: bool,
    ) -> Result<(), Error> {
        let node = self.node_mut(id)?;
        let before = node.is_pointer();
        let mask = 1u64.checked_shl(kind).ok_or(Error::BadNumber)?;
        if enabled {
            node.behavior_mut().event_mask |= mask;
        } else if let Some(b) = &mut node.behavior {
            b.event_mask &= !mask;
        }
        if before != node.is_pointer() {
            self.arena.hit_dirty = true;
            self.mark_semantics_text(id);
        }
        Ok(())
    }

    pub fn set_pointer_target(&mut self, id: NodeId) -> Result<(), Error> {
        self.node_mut(id)?.behavior_mut().pointer = true;
        self.mark_semantics_text(id);
        Ok(())
    }

    pub fn set_zoom_target(&mut self, id: NodeId, enabled: bool) -> Result<(), Error> {
        if enabled {
            self.node_mut(id)?.behavior_mut().zoom = true;
        } else if let Some(behavior) = self.node_mut(id)?.behavior.as_mut() {
            behavior.zoom = false;
        }
        Ok(())
    }

    pub fn pointer_region(&mut self) -> Result<NodeId, Error> {
        let id = self.container(
            Kind::View,
            Style {
                display: Display::Flex,
                flex_shrink: 0.0,
                min_size: super::style_presets::zero_min(),
                align_items: AlignItems::STRETCH,
                justify_content: JustifyContent::START,
                ..content_box()
            },
        )?;
        self.set_pointer_target(id)?;
        Ok(id)
    }

    fn grid_with_style(&mut self, style: Style) -> Result<NodeId, Error> {
        let id = self.container(Kind::View, style)?;
        self.node_mut(id)?.layout_flags.insert(LayoutFlags::GRID);
        Ok(id)
    }

    /// Moves every child of `from` onto `to`. The placeholder stays put.
    pub fn reparent_children(&mut self, from: NodeId, to: NodeId) -> Result<(), Error> {
        self.node(from)?;
        self.node(to)?;
        let mut child = self.node(from)?.first_child;
        let mut kids = Vec::new();
        while let Some(current) = child {
            kids.push(current);
            child = self.node(current)?.next;
        }
        let (mut changed_from, mut changed_to) = (false, false);
        let result = kids.into_iter().try_for_each(|id| {
            self.insert_child(to, id, None, |parent| {
                changed_from |= parent != to;
                changed_to |= parent == to;
            })
        });
        if changed_from {
            self.queue_positional_parent(from);
        }
        if changed_to {
            self.queue_positional_parent(to);
        }
        result
    }

    pub fn add_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), Error> {
        self.insert(parent, child, None)
    }

    /// Places `child` under `parent`, before `before` when that anchor is set.
    ///
    /// A child that already has a parent moves. Taffy nodes that are still
    /// attached to the scene node stay; `revive` runs only when they were released.
    pub fn insert(
        &mut self,
        parent: NodeId,
        child: NodeId,
        before: Option<NodeId>,
    ) -> Result<(), Error> {
        let mut changed_old_parent = None;
        let mut changed_parent = false;
        let result = self.insert_child(parent, child, before, |changed| {
            if changed == parent {
                changed_parent = true;
            } else {
                changed_old_parent = Some(changed);
            }
        });
        if let Some(old_parent) = changed_old_parent {
            self.queue_positional_parent(old_parent);
        }
        if changed_parent {
            self.queue_positional_parent(parent);
        }
        result
    }

    fn insert_child(
        &mut self,
        parent: NodeId,
        child: NodeId,
        before: Option<NodeId>,
        mut changed_parent: impl FnMut(NodeId),
    ) -> Result<(), Error> {
        let before = match self.plan_insert(parent, child, before)? {
            InsertPlan::AlreadyHere => return Ok(()),
            InsertPlan::Place { before } => before,
        };

        let previous_root = self.root;
        if self.node(parent)?.taffy.is_none() {
            self.revive(parent)?;
        }
        if self.node(child)?.taffy.is_none() {
            self.revive(child)?;
        }
        if self.node(child)?.parent.is_some() {
            self.unlink(child, &mut changed_parent)?;
        } else if self.root == Some(child) {
            self.root = None;
        }

        let cell = self
            .node(child)?
            .layout_flags
            .contains(LayoutFlags::LIST_CELL);
        if !cell {
            self.pin_stack_child(parent, child)?;
        }
        let inline = self.node(parent)?.is_text();
        if taffy_attached(self.node(parent)?, self.node(child)?) {
            let parent_node = self.node(parent)?;
            let parent_taffy = parent_node.taffy.ok_or(Error::UnknownNode)?;
            let index = if let Some(anchor) = before {
                let mut index = 0;
                let mut current = parent_node.first_child;
                while current != Some(anchor) {
                    let sibling = self.node(current.ok_or(Error::NotAChild)?)?;
                    index += usize::from(taffy_attached(parent_node, sibling));
                    current = sibling.next;
                }
                index
            } else {
                self.taffy.flow_child_count(parent_taffy)
            };
            let child_taffy = self.node(child)?.taffy.ok_or(Error::UnknownNode)?;
            self.taffy
                .insert_child_at_index(parent_taffy, index, child_taffy)?;
        }
        self.attach_links(parent, child, before)?;
        if !cell {
            changed_parent(parent);
        }
        if inline {
            self.node_mut(child)?
                .layout_flags
                .insert(LayoutFlags::INLINE_HIDDEN);
            self.refresh_inline_layout(parent)?;
        }
        self.refresh_ancestor_style_deps(child);
        self.stage_repaint(parent, super::RepaintReason::TREE_STRUCTURE);
        self.stage_repaint(child, super::RepaintReason::TREE_STRUCTURE);

        self.invalidate_subtree_layers(parent);
        if let Ok(node) = self.node_mut(child) {
            node.layout_flags.insert(LayoutFlags::LAYOUT_DIRTY);
        }
        self.note_text_tree(child);
        if !cell {
            self.mark_layout_from(parent);
        }
        self.promote(parent);
        if previous_root != self.root {
            self.laid_out = false;
        }
        self.mark_structure_at((!cell).then_some(parent));
        self.pending_discard.retain(|id| *id != child);
        Ok(())
    }

    /// Batch a range within one parent. Cross-parent moves use the general insertion path.
    #[cfg(feature = "js")]
    pub(crate) fn reconcile_range(
        &mut self,
        parent: NodeId,
        previous: &[NodeId],
        next: &[NodeId],
        before: Option<NodeId>,
    ) -> Result<Vec<Gesture>, Error> {
        let (desired, attached, removed) = match self.plan_range(parent, previous, next, before)? {
            RangePlan::AlreadyHere => return Ok(Vec::new()),
            RangePlan::Replace {
                desired,
                attached,
                removed,
            } => (desired, attached, removed),
            RangePlan::Fallback { removed } => {
                let mut changed_parents = HashSet::new();
                let mut changed_parent = |parent| {
                    changed_parents.insert(parent);
                };
                let result = (|| {
                    let mut gestures = Vec::new();
                    for child in removed {
                        gestures.extend(self.detach_child(parent, child, &mut changed_parent)?);
                    }
                    let mut anchor = before;
                    for &child in next.iter().rev() {
                        if self.parent(child)? != Some(parent)
                            || self.next_sibling(child)? != anchor
                        {
                            self.insert_child(parent, child, anchor, &mut changed_parent)?;
                        }
                        anchor = Some(child);
                    }
                    Ok(gestures)
                })();
                for changed in changed_parents {
                    self.queue_positional_parent(changed);
                }
                return result;
            }
        };
        let previous_root = self.root;
        self.revive(parent)?;
        for &child in &attached {
            self.revive(child)?;
            self.pin_stack_child(parent, child)?;
        }
        let parent_node = self.node(parent)?;
        let layout_id = |id| {
            self.get(id)
                .filter(|node| taffy_attached(parent_node, node))
                .and_then(|node| node.taffy)
        };
        let children_layout: Vec<_> = desired.iter().copied().filter_map(layout_id).collect();
        let removed_layout: Vec<_> = removed.iter().copied().filter_map(layout_id).collect();
        let inline = parent_node.is_text();
        let mut current = parent_node.first_child;
        let previous_layout = std::iter::from_fn(|| {
            let id = current?;
            current = self.get(id)?.next;
            Some(id)
        });
        let layout_changed = inline
            || previous_layout
                .filter_map(layout_id)
                .ne(children_layout.iter().copied());
        if layout_changed && !inline {
            let parent_layout = parent_node.taffy.ok_or(Error::UnknownNode)?;
            self.taffy
                .reconcile_children(parent_layout, children_layout, &removed_layout)?;
        }

        let mut gestures = Vec::new();
        for child in removed {
            gestures.extend(self.discontinue_interaction(child));
            self.detach_links(child)?;
            self.node_mut(child)?
                .layout_flags
                .remove(LayoutFlags::INLINE_HIDDEN);
            self.refresh_ancestor_style_deps(child);
        }
        let node = self.node_mut(parent)?;
        node.first_child = desired.first().copied();
        node.last_child = desired.last().copied();
        node.child_count = crate::cast::u32_from_usize(desired.len());
        let mut prev = None;
        for (index, &child) in desired.iter().enumerate() {
            let node = self.node_mut(child)?;
            node.parent = Some(parent);
            node.prev = prev;
            node.next = desired.get(index + 1).copied();
            prev = Some(child);
        }
        if layout_changed {
            self.queue_positional_parent(parent);
        }
        if inline {
            for &child in &desired {
                self.node_mut(child)?
                    .layout_flags
                    .insert(LayoutFlags::INLINE_HIDDEN);
            }
            self.refresh_inline_layout(parent)?;
        }
        for child in attached {
            self.refresh_ancestor_style_deps(child);
            if self.root == Some(child) {
                self.root = None;
            }
            self.node_mut(child)?
                .layout_flags
                .insert(LayoutFlags::LAYOUT_DIRTY);
            self.note_text_tree(child);
        }
        self.invalidate_subtree_layers(parent);
        if layout_changed {
            self.mark_layout_from(parent);
        }
        self.promote(parent);
        if previous_root != self.root {
            self.laid_out = false;
        }
        self.mark_structure_at(layout_changed.then_some(parent));
        self.mark_semantics_chain(parent);
        let retained: HashSet<_> = next.iter().copied().collect();
        self.pending_discard.retain(|id| !retained.contains(id));
        gestures.extend(self.drain_pending());
        Ok(gestures)
    }

    /// Detaches `child` from `parent` and queues it for [`Tree::discard_detached`].
    ///
    /// Taffy nodes, paint paragraphs, and picture cache entries stay with the
    /// scene ids. A later [`Tree::insert`] drops the id from the queue and does
    /// not rebuild Taffy. A focused node in the subtree produces [`Gesture::Blur`].
    /// Focus scopes inside the subtree are popped. Handlers on a detached region
    /// are never hit.
    pub fn remove(&mut self, parent: NodeId, child: NodeId) -> Result<Vec<Gesture>, Error> {
        if self.pending_discard.contains(&child) {
            return Ok(Vec::new());
        }
        if self.node(child)?.parent != Some(parent) {
            return Err(Error::NotAChild);
        }
        let mut changed = false;
        let result = self.unlink_kept(parent, child, |_| changed = true);
        if changed {
            self.queue_positional_parent(parent);
        }
        let gestures = result?;
        self.pending_discard.push(child);
        Ok(gestures)
    }

    /// Detaches `child` without queueing [`Tree::discard_detached`].
    ///
    /// The subtree keeps its Taffy nodes and ids across frames. [`Tree::discard`]
    /// is what retires it. A node already queued by [`Tree::remove`] is taken off
    /// that queue. A focused node still produces [`Gesture::Blur`].
    pub fn detach(&mut self, parent: NodeId, child: NodeId) -> Result<Vec<Gesture>, Error> {
        let mut changed = false;
        let result = self.detach_child(parent, child, |_| changed = true);
        if changed {
            self.queue_positional_parent(parent);
        }
        result
    }

    fn detach_child(
        &mut self,
        parent: NodeId,
        child: NodeId,
        changed_parent: impl FnMut(NodeId),
    ) -> Result<Vec<Gesture>, Error> {
        let gestures = if self.node(child)?.parent == Some(parent) {
            self.unlink_kept(parent, child, changed_parent)?
        } else if self.node(child)?.parent.is_none() {
            Vec::new()
        } else {
            return Err(Error::NotAChild);
        };
        self.pending_discard.retain(|id| *id != child);
        Ok(gestures)
    }

    fn unlink_kept(
        &mut self,
        parent: NodeId,
        child: NodeId,
        changed_parent: impl FnMut(NodeId),
    ) -> Result<Vec<Gesture>, Error> {
        self.stage_repaint(parent, super::RepaintReason::TREE_STRUCTURE);
        let mut gestures = self.discontinue_interaction(child);
        self.unlink(child, changed_parent)?;
        self.refresh_ancestor_style_deps(child);
        let cell = self
            .node(child)?
            .layout_flags
            .contains(LayoutFlags::LIST_CELL);
        if !cell {
            self.mark_layout_from(parent);
        }
        self.mark_structure_at((!cell).then_some(parent));
        gestures.extend(self.drain_pending());
        Ok(gestures)
    }

    fn discontinue_interaction(&mut self, child: NodeId) -> Vec<Gesture> {
        self.drop_scopes_under(child);
        let gestures = self.blur_contained(child);
        self.drop_routes_in(child);
        gestures
    }

    fn drop_scopes_under(&mut self, root: NodeId) {
        let scopes = self.scopes.clone();
        self.scopes = scopes
            .into_iter()
            .filter(|scope| !self.contains(root, *scope))
            .collect();
    }

    /// Retires `id` and every descendant. The caller guarantees `id` has no parent.
    ///
    /// `remove` leaves the slots so the subtree can be inserted again. `discard`
    /// is the step that makes those ids unknown. The returned ids are the ones
    /// that were retired, children before their parent. A focused node in the
    /// subtree also produces [`Gesture::Blur`].
    pub fn discard(&mut self, id: NodeId) -> Result<Discarded, Error> {
        if self.node(id)?.parent.is_some() {
            return Err(Error::NotAChild);
        }
        let was_root = self.root == Some(id);
        self.pending_discard.retain(|pending| *pending != id);
        self.drop_scopes_under(id);
        let gestures = self.blur_contained(id);
        self.drop_routes_in(id);
        if self.node(id)?.taffy.is_some() {
            self.release_taffy(id)?;
        }
        let mut ids = Vec::new();
        self.retire_postorder(id, &mut ids)?;
        for id in &ids {
            self.list_child_order.remove(id);
            self.containers.remove(id);
            self.focus_groups.remove(id);
            self.constraints.forget(*id);
            self.debug.test_ids.remove(id);
            self.platform_views.remove(id);
            self.autofill_nodes.remove(id);
            self.hit_slop.remove(id);
            self.motions.retain(|motion| motion.node != *id);
        }
        if was_root {
            self.laid_out = false;
            self.mark_structure_at(None);
            self.mark_layout();
        }
        let mut gestures = gestures;
        gestures.extend(self.drain_pending());
        Ok(Discarded { ids, gestures })
    }

    #[cfg(feature = "js")]
    pub(crate) fn has_pending_discard(&self) -> bool {
        !self.pending_discard.is_empty()
    }

    /// Retires subtrees [`Tree::remove`] detached that were not inserted again.
    ///
    /// A child inserted before this call is left in place. Ids already retired
    /// by an earlier [`Tree::discard`] are skipped.
    pub fn discard_detached(&mut self) -> Discarded {
        let pending = std::mem::take(&mut self.pending_discard);
        let mut ids = Vec::new();
        let mut gestures = Vec::new();
        for id in pending {
            let parentless = self.node(id).ok().is_some_and(|node| node.parent.is_none());
            if !parentless {
                continue;
            }
            let Ok(retired) = self.discard(id) else {
                continue;
            };
            ids.extend(retired.ids);
            gestures.extend(retired.gestures);
        }
        Discarded { ids, gestures }
    }

    /// Queues a parentless non-root node for retirement unless it is inserted again.
    pub fn discard_if_unattached(&mut self, id: NodeId) {
        if self.root != Some(id) && self.node(id).is_ok_and(|node| node.parent.is_none()) {
            self.pending_discard.push(id);
        }
    }

    pub(super) fn retire_postorder(
        &mut self,
        id: NodeId,
        retired: &mut Vec<NodeId>,
    ) -> Result<(), Error> {
        let mut child = self.node(id)?.first_child;
        while let Some(current) = child {
            let next = self.node(current)?.next;
            self.retire_postorder(current, retired)?;
            child = next;
        }
        retired.push(id);
        self.retire(id.index);
        Ok(())
    }

    pub fn parent(&self, id: NodeId) -> Result<Option<NodeId>, Error> {
        Ok(self.node(id)?.parent)
    }

    pub fn first_child(&self, id: NodeId) -> Result<Option<NodeId>, Error> {
        Ok(self.node(id)?.first_child)
    }

    #[cfg(all(test, feature = "gallery-tests"))]
    pub(crate) fn live_node_count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.node.is_some()).count()
    }

    #[cfg(all(test, feature = "js"))]
    pub(crate) fn test_text_spans(&self) -> Vec<crate::scene::TextSpan> {
        self.slots
            .iter()
            .filter_map(|slot| slot.node.as_ref()?.text())
            .flat_map(|text| text.spans.iter().cloned())
            .collect()
    }

    pub fn next_sibling(&self, id: NodeId) -> Result<Option<NodeId>, Error> {
        Ok(self.node(id)?.next)
    }

    pub(super) fn container(&mut self, kind: Kind, style: Style) -> Result<NodeId, Error> {
        self.materialize_reserved(self.ids.reserve()?, kind, style, Content::Container)
    }

    #[cfg(feature = "js")]
    pub(crate) fn node_ids(&self) -> Rc<super::NodeIds> {
        Rc::clone(&self.ids)
    }

    pub(super) fn materialize_reserved(
        &mut self,
        reserved: ReservedNodeId,
        kind: Kind,
        style: Style,
        content: Content,
    ) -> Result<NodeId, Error> {
        let id = reserved.id();
        if self
            .slots
            .get(id.slot())
            .is_some_and(|slot| slot.generation != id.generation || slot.node.is_some())
        {
            return Err(Error::UnknownNode);
        }
        let id = reserved.consume(&self.ids)?;
        self.slots
            .resize_with(self.slots.len().max(id.slot() + 1), || Slot {
                generation: 1,
                node: None,
            });
        let style = Rc::new(style);
        let measured = matches!(kind, Kind::Text | Kind::Image);
        let taffy = self.taffy.new_node(Rc::clone(&style), id, measured);
        let mut node = Node::new(kind, style, taffy, content);
        if self.root.is_none() {
            self.root = Some(id);
            node.layout_flags.insert(LayoutFlags::RELAYOUT_BOUNDARY);
            node.paint_flags.insert(PaintFlags::REPAINT_BOUNDARY);
        }
        self.slots[id.slot()].node = Some(node);
        Ok(id)
    }

    /// Drops whatever occupies `index` and recycles it until the generation cap.
    pub(super) fn retire(&mut self, index: u32) {
        if let Some(slot) = self.slots.get(index as usize) {
            self.groups.remove(&NodeId {
                index,
                generation: slot.generation,
            });
            self.cursors.remove(&NodeId {
                index,
                generation: slot.generation,
            });
        }
        if let Some(tracker) = self.debug.repaint.as_mut() {
            tracker.retire(index);
        }
        if let Some(slot) = self.slots.get_mut(index as usize)
            && let Some(node) = slot.node.as_mut()
            && let Some(text) = node.text_mut()
        {
            text.metrics = None;
            text.cached = None;
            text.painted = None;
        }
        if let Some(source) = self
            .slots
            .get(index as usize)
            .and_then(|slot| slot.node.as_ref())
            .and_then(|node| node.image())
            .map(|image| Arc::clone(&image.source))
        {
            self.note_image(&source, -1);
        }
        if let Some(list) = self
            .slots
            .get_mut(index as usize)
            .and_then(|slot| slot.node.as_mut())
            .and_then(|node| node.replace_canvas(None))
        {
            self.note_canvas_images(&list, -1);
        }
        if self.root.is_some_and(|root| root.index == index) {
            self.root = None;
        }
        self.drop_style(index);
        let generation = self.slots.get(index as usize).map(|slot| slot.generation);
        if let Some(generation) = generation {
            let id = NodeId { index, generation };
            #[cfg(feature = "js")]
            self.inline_objects.remove(&id);
            self.remove_shader_effect(id);
            self.forget_paint_slot(id);
            self.forget_scroll_rules(id);
            self.zero_alpha_images.remove(&id);
            self.pictures.remove(&id);
            self.runs.remove(&id);
            self.subtree_layers.remove(&id);
        }
        self.arena.clear_index(index);
        if self.focused.is_some_and(|focused| focused.index == index) {
            self.focused = None;
        }
        let Some(slot) = self.slots.get_mut(index as usize) else {
            return;
        };
        slot.node = None;
        if slot.generation >= MAX_GENERATION {
            return;
        }
        slot.generation += 1;
        self.ids.recycle(NodeId {
            index,
            generation: slot.generation,
        });
    }

    pub(super) fn node(&self, id: NodeId) -> Result<&Node, Error> {
        let slot = self.slots.get(id.slot()).ok_or(Error::UnknownNode)?;
        if slot.generation != id.generation {
            return Err(Error::UnknownNode);
        }
        slot.node.as_ref().ok_or(Error::UnknownNode)
    }

    pub(super) fn node_mut(&mut self, id: NodeId) -> Result<&mut Node, Error> {
        let slot = self.slots.get_mut(id.slot()).ok_or(Error::UnknownNode)?;
        if slot.generation != id.generation {
            return Err(Error::UnknownNode);
        }
        slot.node.as_mut().ok_or(Error::UnknownNode)
    }

    pub(super) fn get(&self, id: NodeId) -> Option<&Node> {
        self.node(id).ok()
    }

    /// Every image still attached to the tree, including children of a zero-size clip.
    pub fn image_source_counts(&self) -> HashMap<Arc<str>, u32> {
        self.image_counts.clone()
    }

    pub fn image_generation(&self) -> u64 {
        self.image_generation
    }

    pub fn image_census(&self) -> crate::semantics::ImageCensus {
        crate::semantics::ImageCensus {
            generation: self.image_generation,
            counts: Arc::new(self.image_counts.clone()),
        }
    }

    pub fn layer_epoch(&self) -> u64 {
        self.layer_epoch
    }

    pub fn layer_tree(&self) -> crate::scene::LayerTree {
        self.layers.clone()
    }

    pub(super) fn note_canvas_images(&mut self, list: &crate::scene::CanvasList, delta: i32) {
        for image in list.images() {
            self.note_image(&image.source, delta);
        }
    }

    pub(super) fn note_image(&mut self, source: &Arc<str>, delta: i32) {
        if source.is_empty() || delta == 0 {
            return;
        }
        if delta > 0 {
            *self.image_counts.entry(Arc::clone(source)).or_insert(0) += delta as u32;
        } else if let Some(count) = self.image_counts.get_mut(source) {
            *count = count.saturating_sub((-delta) as u32);
            if *count == 0 {
                self.image_counts.remove(source);
            }
        }
        self.image_generation = self.image_generation.wrapping_add(1);
    }

    /// Siblings with a non-zero `z_index`, in paint order. `hit` reverses that
    /// order. `None` means every sibling is zero and the default order is enough.
    pub(super) fn ordered_children(&self, id: NodeId, hit: bool) -> Option<Vec<NodeId>> {
        let mut rows = Vec::new();
        if let Some(order) = self.list_child_order.get(&id) {
            let children = order
                .iter()
                .filter_map(|&id| self.get(id).map(|node| (node.z_index, id)));
            if !children.clone().any(|(z, _)| z != 0) {
                return None;
            }
            rows.extend(children);
        } else {
            let first = self.get(id).and_then(|node| node.first_child);
            let mut cursor = first;
            loop {
                let current = self.get(cursor?)?;
                if current.z_index != 0 {
                    break;
                }
                cursor = current.next;
            }
            let mut child = first;
            while let Some(current) = child {
                let Some(node) = self.get(current) else {
                    break;
                };
                rows.push((node.z_index, current));
                child = node.next;
            }
        }
        rows.sort_by_key(|(z, _)| *z);
        let mut ids: Vec<NodeId> = rows.into_iter().map(|(_, id)| id).collect();
        if hit {
            ids.reverse();
        }
        Some(ids)
    }

    pub(super) fn is_under(&self, mut node: NodeId, ancestor: NodeId) -> Result<bool, Error> {
        let mut guard = self.slots.len() + 1;
        loop {
            if node == ancestor {
                return Ok(true);
            }
            if guard == 0 {
                return Err(Error::NotAChild);
            }
            guard -= 1;
            let Some(parent) = self.node(node)?.parent else {
                return Ok(false);
            };
            node = parent;
        }
    }

    fn unlink(
        &mut self,
        child: NodeId,
        mut changed_parent: impl FnMut(NodeId),
    ) -> Result<(), Error> {
        let Some(parent) = self.node(child)?.parent else {
            return Ok(());
        };
        let parent_taffy = self.node(parent)?.taffy;
        let child_taffy = self.node(child)?.taffy;
        let inline = self.node(parent)?.is_text();
        let cell = self
            .node(child)?
            .layout_flags
            .contains(LayoutFlags::LIST_CELL);
        if taffy_attached(self.node(parent)?, self.node(child)?)
            && let (Some(parent_taffy), Some(child_taffy)) = (parent_taffy, child_taffy)
        {
            self.taffy.remove_child(parent_taffy, child_taffy)?;
        }
        self.detach_links(child)?;
        if cell {
            if let Some(order) = self.list_child_order.get_mut(&parent) {
                order.retain(|&entry| entry != child);
            }
        } else {
            changed_parent(parent);
        }
        if inline {
            self.node_mut(child)?
                .layout_flags
                .remove(LayoutFlags::INLINE_HIDDEN);
            self.refresh_inline_layout(parent)?;
        }
        self.invalidate_subtree_layers(parent);
        Ok(())
    }

    pub fn child_count(&self, id: NodeId) -> Result<usize, Error> {
        Ok(self.node(id)?.child_count as usize)
    }

    pub(super) fn child_index(&self, parent: NodeId, child: NodeId) -> Result<usize, Error> {
        let mut index = 0;
        let mut current = self.node(parent)?.first_child;
        while let Some(id) = current {
            if id == child {
                return Ok(index);
            }
            index += 1;
            current = self.node(id)?.next;
        }
        Err(Error::NotAChild)
    }

    /// Links a detached child at its new position.
    fn attach_links(
        &mut self,
        parent: NodeId,
        child: NodeId,
        before: Option<NodeId>,
    ) -> Result<(), Error> {
        let prev = match before {
            Some(anchor) => self.node(anchor)?.prev,
            None => self.node(parent)?.last_child,
        };
        {
            let node = self.node_mut(child)?;
            node.parent = Some(parent);
            node.prev = prev;
            node.next = before;
        }
        if let Some(prev) = prev {
            self.node_mut(prev)?.next = Some(child);
        } else {
            self.node_mut(parent)?.first_child = Some(child);
        }
        if let Some(anchor) = before {
            self.node_mut(anchor)?.prev = Some(child);
        } else {
            self.node_mut(parent)?.last_child = Some(child);
        }
        self.node_mut(parent)?.child_count += 1;
        self.mark_semantics_chain(parent);
        Ok(())
    }

    fn detach_links(&mut self, child: NodeId) -> Result<(), Error> {
        let (parent, prev, next) = {
            let node = self.node(child)?;
            (node.parent, node.prev, node.next)
        };
        if let Some(prev) = prev {
            self.node_mut(prev)?.next = next;
        } else if let Some(parent) = parent {
            self.node_mut(parent)?.first_child = next;
        }
        if let Some(next) = next {
            self.node_mut(next)?.prev = prev;
        } else if let Some(parent) = parent {
            self.node_mut(parent)?.last_child = prev;
        }
        let node = self.node_mut(child)?;
        node.parent = None;
        node.prev = None;
        node.next = None;
        if let Some(parent) = parent {
            self.node_mut(parent)?.child_count -= 1;
            self.mark_semantics_chain(parent);
        }
        Ok(())
    }

    pub(super) fn pin_stack_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), Error> {
        if !pins_children(self.node(parent)?.kind) {
            return Ok(());
        }
        let mut style = self.node(child)?.style.as_ref().clone();
        style.grid_row = line(1);
        style.grid_column = line(1);
        self.write_style(child, style)
    }

    pub(super) fn revive(&mut self, id: NodeId) -> Result<(), Error> {
        if self.node(id)?.taffy.is_some() {
            return Ok(());
        }
        let mut child = self.node(id)?.first_child;
        let mut children = Vec::new();
        while let Some(current) = child {
            children.push(current);
            child = self.node(current)?.next;
        }
        for child in &children {
            self.revive(*child)?;
        }
        let node = self.node(id)?;
        let style = Rc::clone(&node.style);
        let kind = node.kind;
        let spec = node.layout_spec;
        let cell = node.layout_flags.contains(LayoutFlags::LIST_CELL);
        let taffy_id = self
            .taffy
            .new_node(style, id, matches!(kind, Kind::Text | Kind::Image));
        if spec.is_some() {
            self.taffy.set_layout_spec(taffy_id, spec)?;
        }
        if cell {
            self.taffy.set_independent_root(taffy_id);
        }
        if kind != Kind::Text && !children.is_empty() {
            let mut child_ids = Vec::with_capacity(children.len());
            for child in &children {
                let child = self.node(*child)?;
                if taffy_attached(self.node(id)?, child) {
                    child_ids.push(child.taffy.ok_or(Error::UnknownNode)?);
                }
            }
            self.taffy.set_children(taffy_id, &child_ids)?;
        }
        self.node_mut(id)?.taffy = Some(taffy_id);
        if kind == Kind::Text {
            self.refresh_inline_layout(id)?;
        }
        Ok(())
    }

    pub(super) fn release_taffy(&mut self, id: NodeId) -> Result<(), Error> {
        let mut child = self.node(id)?.first_child;
        while let Some(current) = child {
            let next = self.node(current)?.next;
            self.release_taffy(current)?;
            child = next;
        }
        let taffy_id = self.node_mut(id)?.taffy.take();
        if let Some(taffy_id) = taffy_id {
            self.taffy.remove(taffy_id)?;
        }
        Ok(())
    }

    pub(super) fn promote(&mut self, parent: NodeId) {
        let top = self.top(parent);
        match self.root {
            None => self.root = Some(top),
            Some(root) => {
                let rooted = self
                    .node(root)
                    .ok()
                    .is_some_and(|node| node.parent.is_some());
                if rooted {
                    self.root = Some(top);
                }
            }
        }
    }

    pub(super) fn top(&self, mut id: NodeId) -> NodeId {
        while let Some(parent) = self.get(id).and_then(|node| node.parent) {
            id = parent;
        }
        id
    }

    fn mark_structure_at(&mut self, parent: Option<NodeId>) {
        self.structure_epoch = self.structure_epoch.wrapping_add(1);
        self.note_layout(super::LayoutCause::Structure);
        self.semantics_geometry_changed(None);
        if parent.is_some_and(|id| self.list_cell_ancestor(id).is_none()) {
            self.mark_layout();
        } else {
            self.mark_paint();
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.finish_measure();
    }
}

impl Topology for Tree {
    fn links(&self, id: NodeId) -> Result<Links, Error> {
        let node = self.node(id)?;
        Ok(Links {
            parent: node.parent,
            first: node.first_child,
            last: node.last_child,
            prev: node.prev,
            next: node.next,
        })
    }

    fn can_parent(&self, id: NodeId) -> Result<bool, Error> {
        Ok(can_parent(self.node(id)?.kind))
    }

    fn pending_discard(&self, id: NodeId) -> bool {
        self.pending_discard.contains(&id)
    }
}

fn can_parent(kind: Kind) -> bool {
    kind != Kind::Image
}

fn pins_children(kind: Kind) -> bool {
    matches!(kind, Kind::Stack | Kind::Scroll)
}

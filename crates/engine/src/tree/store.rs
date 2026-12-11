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
    Content, ImagePayload, Kind, LayoutFlags, NodeArena, NodeMut, NodeRef, PaintFlags, SlotIdx,
    TextPayload, TopoFlags, TransformGeom,
};
use super::ops::CreateKind;
use super::topology::RangePlan;
use super::topology::{InsertPlan, Links, Topology};
use super::{Alignment, Discarded, Gesture, NodeId, TextProbeTrace, TrackSize, Tree};
use crate::{Error, text::InlineAlign, text::Shaper};

fn is_flow_attachment(parent_text: bool, child_list_cell: bool, child_active: bool) -> bool {
    !parent_text && !child_list_cell && child_active
}

impl Tree {
    pub fn new(shaper: impl Shaper + 'static) -> Self {
        Self {
            nodes: NodeArena::default(),
            inline_objects: HashMap::new(),
            drivers: super::list::DriverSet::new(),
            free_slots: Vec::new(),
            layout_arena: super::LayoutArena::default(),
            shaper: Box::new(shaper),
            measure_open: false,
            root: None,
            pending_discard: Vec::new(),
            arena: super::gesture::PointerTable::default(),
            hit_slop: HashMap::new(),
            focused: None,
            blur_on_outside_tap: false,
            scopes: Vec::new(),
            motions: super::MotionList::default(),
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
            style_nodes: Default::default(),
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
        let mut style = super::style_presets::view_style();
        let cross = Dimension::percent(1.0);
        match axis {
            super::list::ListAxis::Vertical => style.size.width = cross,
            super::list::ListAxis::Horizontal => style.size.height = cross,
        }
        let id = self.allocate_node(Kind::View, style, Content::Container)?;
        let mut node = self.node_mut(id)?;
        node.layout_flags_mut().insert(
            LayoutFlags::LIST_CELL | LayoutFlags::LIST_SPARE | LayoutFlags::RELAYOUT_BOUNDARY,
        );
        node.paint_flags_mut()
            .insert(PaintFlags::PICTURE_OWNER | PaintFlags::REPAINT_BOUNDARY);
        let idx = node.idx;
        self.layout_arena.set_independent_root(&mut self.nodes, idx);
        Ok(id)
    }

    pub(super) fn set_list_child_order(&mut self, parent: NodeId, order: Vec<NodeId>) {
        if self.list_child_order.get(&parent) != Some(&order) {
            self.list_child_order.insert(parent, order);
            self.mark_semantics_chain(parent);
            self.repaint_ancestors(parent);
        }
    }

    pub(super) fn has_nonzero_child_z_index(&self, parent: NodeId) -> bool {
        if let Some(order) = self.list_child_order.get(&parent) {
            return order
                .iter()
                .any(|&child| self.get(child).is_some_and(|node| node.z_index() != 0));
        }
        let mut cursor = self.get(parent).and_then(|node| node.first_child());
        while let Some(id) = cursor {
            let Some(node) = self.get(id) else {
                break;
            };
            if node.z_index() != 0 {
                return true;
            }
            cursor = node.next();
        }
        false
    }

    pub(super) fn for_each_logical_child(&self, parent: NodeId, mut visit: impl FnMut(NodeId)) {
        if let Some(order) = self.list_child_order.get(&parent) {
            order.iter().copied().for_each(visit);
        } else {
            let mut child = self.get(parent).and_then(|node| node.first_child());
            while let Some(id) = child {
                visit(id);
                child = self.get(id).and_then(|node| node.next());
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
            let mut child = self.get(parent).and_then(|node| node.first_child());
            while let Some(id) = child {
                child = self.get(id).and_then(|node| node.next());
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
            .layout_flags_mut()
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
        let mut node = self.node_mut(id)?;
        node.paint_flags_mut().insert(PaintFlags::CLIP);
        node.paint_flags_mut().insert(PaintFlags::REPAINT_BOUNDARY);
        node.write_paint(|paint| paint.corner_radius = corner_radius);
        Ok(id)
    }

    /// Composites descendants as one layer. `alpha` is 0–255.
    pub fn opacity(&mut self, alpha: u8) -> Result<NodeId, Error> {
        let id = self.container(Kind::Stack, stack_style())?;
        let mut node = self.node_mut(id)?;
        node.paint_flags_mut().insert(PaintFlags::REPAINT_BOUNDARY);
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
        let id = self.allocate_node(Kind::Scroll, scroll_style_for(axis), Content::Container)?;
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
        let mut node = self.node_mut(id)?;
        node.paint_flags_mut().insert(PaintFlags::TRANSFORM);
        node.paint_flags_mut().insert(PaintFlags::REPAINT_BOUNDARY);
        node.set_transform(Some(TransformGeom::identity()));
        Ok(id)
    }

    pub fn text(
        &mut self,
        utf8: impl Into<String>,
        font_size: f32,
        color: [u8; 4],
    ) -> Result<NodeId, Error> {
        self.create_text_node(Arc::from(utf8.into()), font_size, color)
    }

    fn create_text_node(
        &mut self,
        utf8: Arc<str>,
        font_size: f32,
        color: [u8; 4],
    ) -> Result<NodeId, Error> {
        let id = self.allocate_node(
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
        self.create_image_node(Arc::from(source.into()), width, height, false)
    }

    fn create_image_node(
        &mut self,
        source: Arc<str>,
        width: f32,
        height: f32,
        required: bool,
    ) -> Result<NodeId, Error> {
        let id = self.allocate_node(
            Kind::Image,
            content_box(),
            Content::Image(Box::new(ImagePayload {
                source: Arc::clone(&source),
                width,
                height,
                mode: crate::scene::ContentMode::Fill,
                required,
            })),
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
        let mut node = self.node_mut(id)?;
        node.write_paint(|paint| {
            paint.fill = Some(color);
            paint.corner_radius = corner_radius;
        });
        Ok(id)
    }

    /// A view with pointer listeners participates in target selection.
    pub fn set_event_listener(
        &mut self,
        id: NodeId,
        kind: u32,
        enabled: bool,
    ) -> Result<(), Error> {
        let mask = 1u64.checked_shl(kind).ok_or(Error::BadNumber)?;
        let mut node = self.node_mut(id)?;
        let before = node.as_ref().is_pointer();
        if enabled {
            node.behavior_mut().event_mask |= mask;
        } else if let Some(b) = node.arena.behavior.get_mut(&node.idx) {
            b.event_mask &= !mask;
        }
        if before != node.as_ref().is_pointer() {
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
        } else {
            let idx = self.nodes.idx(id)?;
            if let Some(behavior) = self.nodes.behavior.get_mut(&idx) {
                behavior.zoom = false;
            }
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
        self.node_mut(id)?
            .layout_flags_mut()
            .insert(LayoutFlags::GRID);
        Ok(id)
    }

    /// Moves every child of `from` onto `to`. The placeholder stays put.
    pub fn reparent_children(&mut self, from: NodeId, to: NodeId) -> Result<(), Error> {
        self.node(from)?;
        self.node(to)?;
        let mut child = self.node(from)?.first_child();
        let mut kids = Vec::new();
        while let Some(current) = child {
            kids.push(current);
            child = self.node(current)?.next();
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
        if !self.node(parent)?.has_layout() {
            self.revive(parent)?;
        }
        if !self.node(child)?.has_layout() {
            self.revive(child)?;
        }
        if self.node(child)?.parent().is_some() {
            self.unlink(child, &mut changed_parent)?;
        } else if self.root == Some(child) {
            self.root = None;
        }

        let cell = self
            .node(child)?
            .layout_flags()
            .contains(LayoutFlags::LIST_CELL);
        if !cell {
            self.pin_stack_child(parent, child)?;
        }
        let parent_idx = self.nodes.idx(parent)?;
        let child_idx = self.nodes.idx(child)?;
        let inline = self.nodes.topo[parent_idx.slot()].is_text();
        let flow = is_flow_attachment(
            inline,
            self.nodes.topo[child_idx.slot()]
                .layout_flags
                .contains(LayoutFlags::LIST_CELL),
            self.nodes.topo[child_idx.slot()].is_layout_active(),
        );
        self.attach_links(parent, child, before)?;
        if flow {
            self.layout_arena
                .on_attach(&self.nodes, parent_idx, child_idx);
        }
        if !cell {
            changed_parent(parent);
        }
        if inline {
            self.node_mut(child)?
                .layout_flags_mut()
                .insert(LayoutFlags::INLINE_HIDDEN);
            self.refresh_inline_layout(parent)?;
        }
        self.refresh_ancestor_style_deps(child);
        self.stage_repaint(parent, super::RepaintReason::TREE_STRUCTURE);
        self.stage_repaint(child, super::RepaintReason::TREE_STRUCTURE);

        self.invalidate_subtree_layers(parent);
        if let Ok(mut node) = self.node_mut(child) {
            node.layout_flags_mut().insert(LayoutFlags::LAYOUT_DIRTY);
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
    pub fn reconcile_range(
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
        let parent_idx = self.nodes.idx(parent)?;
        let parent_topo = self.nodes.topo[parent_idx.slot()];
        let inline = parent_topo.is_text();
        let is_flow = |id| {
            self.nodes.opt_idx(id).and_then(|c_idx| {
                let c_topo = &self.nodes.topo[c_idx.slot()];
                is_flow_attachment(
                    inline,
                    c_topo.layout_flags.contains(LayoutFlags::LIST_CELL),
                    c_topo.is_layout_active(),
                )
                .then_some(c_idx)
            })
        };
        let desired_flow: Vec<_> = desired.iter().copied().filter_map(is_flow).collect();
        let mut current = parent_topo.first_child;
        let previous_layout = std::iter::from_fn(|| {
            let cur = current?;
            current = self.nodes.topo[cur.slot()].next;
            let c_topo = &self.nodes.topo[cur.slot()];
            is_flow_attachment(
                inline,
                c_topo.layout_flags.contains(LayoutFlags::LIST_CELL),
                c_topo.is_layout_active(),
            )
            .then_some(cur)
        });
        let layout_changed = inline || previous_layout.ne(desired_flow.iter().copied());
        let attached_idxs: Vec<_> = attached
            .iter()
            .filter_map(|&id| self.nodes.opt_idx(id))
            .collect();
        let removed_idxs: Vec<_> = removed
            .iter()
            .filter_map(|&id| self.nodes.opt_idx(id))
            .collect();
        self.layout_arena.on_reconcile_range(
            &self.nodes,
            parent_idx,
            &attached_idxs,
            &removed_idxs,
            inline,
            layout_changed,
        );

        let mut gestures = Vec::new();
        for child in removed {
            gestures.extend(self.discontinue_interaction(child));
            self.detach_links(child)?;
            if let Some(order) = self.list_child_order.get_mut(&parent) {
                order.retain(|&entry| entry != child);
            }
            self.node_mut(child)?
                .layout_flags_mut()
                .remove(LayoutFlags::INLINE_HIDDEN);
            self.refresh_ancestor_style_deps(child);
        }
        let mut desired_idxs = Vec::with_capacity(desired.len());
        for &child in &desired {
            desired_idxs.push(self.nodes.idx(child)?);
        }
        let mut flow_count = 0u32;
        let mut prev_idx = None;
        for (index, &child_idx) in desired_idxs.iter().enumerate() {
            let next_idx = desired_idxs.get(index + 1).copied();
            let topo = &mut self.nodes.topo[child_idx.slot()];
            topo.parent = Some(parent_idx);
            topo.prev = prev_idx;
            topo.next = next_idx;
            if is_flow_attachment(
                inline,
                topo.layout_flags.contains(LayoutFlags::LIST_CELL),
                topo.is_layout_active(),
            ) {
                flow_count += 1;
            }
            prev_idx = Some(child_idx);
        }
        let p_topo = &mut self.nodes.topo[parent_idx.slot()];
        p_topo.first_child = desired_idxs.first().copied();
        p_topo.last_child = desired_idxs.last().copied();
        p_topo.child_count = crate::cast::u32_from_usize(desired_idxs.len());
        p_topo.flow_child_count = flow_count;
        // `detach_links` already subtracted every removed child's count; only add the
        // newly attached subtrees that bypassed `attach_links`.
        let attached_slop: u32 = attached_idxs
            .iter()
            .map(|idx| self.nodes.topo[idx.slot()].subtree_hit_slop)
            .sum();
        if attached_slop > 0 {
            self.add_subtree_hit_slop(parent_idx, attached_slop);
        }
        if layout_changed {
            self.queue_positional_parent(parent);
        }
        if inline {
            for &child_idx in &desired_idxs {
                self.nodes.topo[child_idx.slot()]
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
                .layout_flags_mut()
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
        if self.node(child)?.parent() != Some(parent) {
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
        let gestures = if self.node(child)?.parent() == Some(parent) {
            self.unlink_kept(parent, child, changed_parent)?
        } else if self.node(child)?.parent().is_none() {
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
            .layout_flags()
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
        if self.node(id)?.parent().is_some() {
            return Err(Error::NotAChild);
        }
        let was_root = self.root == Some(id);
        self.pending_discard.retain(|pending| *pending != id);
        self.drop_scopes_under(id);
        let gestures = self.blur_contained(id);
        self.drop_routes_in(id);
        if self.node(id)?.has_layout() {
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

    pub fn has_pending_discard(&self) -> bool {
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
            let parentless = self
                .node(id)
                .ok()
                .is_some_and(|node| node.parent().is_none());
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
        if self.root != Some(id) && self.node(id).is_ok_and(|node| node.parent().is_none()) {
            self.pending_discard.push(id);
        }
    }

    pub(super) fn retire_postorder(
        &mut self,
        id: NodeId,
        retired: &mut Vec<NodeId>,
    ) -> Result<(), Error> {
        let mut child = self.node(id)?.first_child();
        while let Some(current) = child {
            let next = self.node(current)?.next();
            self.retire_postorder(current, retired)?;
            child = next;
        }
        retired.push(id);
        self.retire(id.index);
        Ok(())
    }

    pub fn parent(&self, id: NodeId) -> Result<Option<NodeId>, Error> {
        Ok(self.node(id)?.parent())
    }

    pub fn first_child(&self, id: NodeId) -> Result<Option<NodeId>, Error> {
        Ok(self.node(id)?.first_child())
    }

    #[doc(hidden)]
    pub fn live_node_count(&self) -> usize {
        self.nodes.topo.iter().filter(|slot| slot.is_live()).count()
    }

    #[doc(hidden)]
    pub fn test_text_spans(&self) -> Vec<crate::scene::TextSpan> {
        self.nodes
            .contents
            .iter()
            .enumerate()
            .filter_map(|(i, c)| self.nodes.topo[i].is_live().then_some(c)?.text())
            .flat_map(|text| text.spans.iter().cloned())
            .collect()
    }

    pub fn next_sibling(&self, id: NodeId) -> Result<Option<NodeId>, Error> {
        Ok(self.node(id)?.next())
    }

    pub(super) fn container(&mut self, kind: Kind, style: Style) -> Result<NodeId, Error> {
        self.allocate_node(kind, style, Content::Container)
    }

    #[doc(hidden)]
    pub fn is_live(&self, id: NodeId) -> bool {
        self.node(id).is_ok()
    }

    #[doc(hidden)]
    pub fn create_node(&mut self, kind: CreateKind) -> Result<NodeId, Error> {
        match kind {
            CreateKind::View => self.container(Kind::View, super::style_presets::view_style()),
            CreateKind::ListCell(axis) => self.create_list_cell(axis),
            CreateKind::Stack => self.container(Kind::Stack, stack_style()),
            CreateKind::Scroll(axis) => {
                let id = self.scroll_with(axis)?;
                self.set_scroll_physics(
                    id,
                    crate::motion::ScrollPhysics {
                        accept: crate::motion::ScrollAccept::Overflow,
                        ..crate::motion::ScrollPhysics::BOUNCING
                    },
                )?;
                Ok(id)
            }
            CreateKind::Image(image) => {
                let [width, height] = image.intrinsic;
                self.create_image_node(image.source, width, height, image.required)
            }
            CreateKind::Paragraph(text) => {
                let id = self.create_text_node(text, 16.0, [24, 24, 27, 255])?;
                self.node_mut(id)?
                    .text_mut()
                    .ok_or(Error::NotText)?
                    .paragraph = true;
                Ok(id)
            }
            CreateKind::Literal(text) => self.create_text_node(text, 16.0, [24, 24, 27, 255]),
            CreateKind::Input => {
                let id = self.create_text_node(Arc::from(""), 16.0, [24, 24, 27, 255])?;
                self.text_edit(id, crate::text::Edit::Load(String::new()))?;
                self.set_focusable(id, true)?;
                Ok(id)
            }
        }
    }

    #[doc(hidden)]
    pub fn set_inline_object(
        &mut self,
        id: NodeId,
        align: InlineAlign,
        alt: Option<Arc<str>>,
    ) -> Result<(), Error> {
        self.node(id)?;
        if align == InlineAlign::Baseline && alt.is_none() {
            self.inline_objects.remove(&id);
        } else {
            self.inline_objects.insert(id, (align, alt));
        }
        Ok(())
    }

    fn allocate_node(
        &mut self,
        kind: Kind,
        style: Style,
        content: Content,
    ) -> Result<NodeId, Error> {
        let (id, idx) = if let Some(id) = self.free_slots.pop()
            && let Some(idx) = SlotIdx::from_node(id)
        {
            (id, idx)
        } else {
            let idx = self.nodes.allocate_slot()?;
            (
                NodeId {
                    index: idx.index(),
                    generation: 1,
                },
                idx,
            )
        };
        let style = Rc::new(style);
        let mut extra_layout = LayoutFlags::empty();
        let mut extra_paint = PaintFlags::empty();
        if self.root.is_none() {
            self.root = Some(id);
            extra_layout.insert(LayoutFlags::RELAYOUT_BOUNDARY);
            extra_paint.insert(PaintFlags::REPAINT_BOUNDARY);
        }
        self.nodes
            .init_slot(idx, kind, style, content, extra_layout, extra_paint);
        self.layout_arena.ensure_slot(idx);
        Ok(id)
    }

    /// Drops whatever occupies `index` and recycles it until the generation cap.
    pub(super) fn retire(&mut self, index: u32) {
        let Some(idx) = SlotIdx::try_from_index(index) else {
            return;
        };
        let Some(generation) = self
            .nodes
            .topo
            .get(idx.slot())
            .filter(|slot| slot.is_live())
            .map(|slot| slot.generation)
        else {
            return;
        };
        let id = NodeId { index, generation };
        self.groups.remove(&id);
        self.cursors.remove(&id);
        if let Some(tracker) = self.debug.repaint.as_mut() {
            tracker.retire(index);
        }
        if let Some(text) = self.nodes.contents[idx.slot()].text_mut() {
            text.metrics = None;
            text.cached = None;
            text.painted = None;
        }
        if let Some(source) = self.nodes.contents[idx.slot()]
            .image()
            .map(|image| Arc::clone(&image.source))
        {
            self.note_image(&source, -1);
        }
        if let Some(list) = self.nodes.mut_at(idx).replace_canvas(None) {
            self.note_canvas_images(&list, -1);
        }
        if self.root.is_some_and(|root| root.index == index) {
            self.root = None;
        }
        self.drop_style(index);
        self.inline_objects.remove(&id);
        self.remove_shader_effect(id);
        self.forget_paint_slot(id);
        self.forget_scroll_rules(id);
        self.zero_alpha_images.remove(&id);
        self.pictures.remove(&id);
        self.runs.remove(&id);
        self.subtree_layers.remove(&id);
        self.arena.clear_index(index);
        if self.focused.is_some_and(|focused| focused.index == index) {
            self.focused = None;
        }
        self.layout_arena.release_slot(idx);
        self.nodes.clear_slot(idx);
        if generation >= MAX_GENERATION {
            return;
        }
        let next_gen = generation + 1;
        self.nodes.topo[idx.slot()].generation = next_gen;
        self.free_slots.push(NodeId {
            index,
            generation: next_gen,
        });
    }

    pub(super) fn node(&self, id: NodeId) -> Result<NodeRef<'_>, Error> {
        self.nodes.node(id)
    }

    pub(super) fn node_mut(&mut self, id: NodeId) -> Result<NodeMut<'_>, Error> {
        self.nodes.node_mut(id)
    }

    pub(super) fn get(&self, id: NodeId) -> Option<NodeRef<'_>> {
        self.nodes.get(id)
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
                .filter_map(|&id| self.get(id).map(|node| (node.z_index(), id)));
            if !children.clone().any(|(z, _)| z != 0) {
                return None;
            }
            rows.extend(children);
        } else {
            let first = self.get(id).and_then(|node| node.first_child());
            let mut cursor = first;
            loop {
                let current = self.get(cursor?)?;
                if current.z_index() != 0 {
                    break;
                }
                cursor = current.next();
            }
            let mut child = first;
            while let Some(current) = child {
                let Some(node) = self.get(current) else {
                    break;
                };
                rows.push((node.z_index(), current));
                child = node.next();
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
        let mut guard = self.nodes.topo.len() + 1;
        loop {
            if node == ancestor {
                return Ok(true);
            }
            if guard == 0 {
                return Err(Error::NotAChild);
            }
            guard -= 1;
            let Some(parent) = self.node(node)?.parent() else {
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
        let Some(parent) = self.node(child)?.parent() else {
            return Ok(());
        };
        let parent_idx = self.nodes.idx(parent)?;
        let child_idx = self.nodes.idx(child)?;
        let inline = self.nodes.topo[parent_idx.slot()].is_text();
        let child_topo = self.nodes.topo[child_idx.slot()];
        let cell = child_topo.layout_flags.contains(LayoutFlags::LIST_CELL);
        let flow = is_flow_attachment(inline, cell, child_topo.is_layout_active());
        self.detach_links(child)?;
        if flow {
            self.layout_arena
                .on_detach(&self.nodes, parent_idx, child_idx);
        }
        if cell {
            if let Some(order) = self.list_child_order.get_mut(&parent) {
                order.retain(|&entry| entry != child);
            }
        } else {
            changed_parent(parent);
        }
        if inline {
            self.node_mut(child)?
                .layout_flags_mut()
                .remove(LayoutFlags::INLINE_HIDDEN);
            self.refresh_inline_layout(parent)?;
        }
        self.invalidate_subtree_layers(parent);
        Ok(())
    }

    pub fn child_count(&self, id: NodeId) -> Result<usize, Error> {
        Ok(self.node(id)?.child_count() as usize)
    }

    pub(super) fn child_index(&self, parent: NodeId, child: NodeId) -> Result<usize, Error> {
        let mut index = 0;
        let mut current = self.node(parent)?.first_child();
        while let Some(id) = current {
            if id == child {
                return Ok(index);
            }
            index += 1;
            current = self.node(id)?.next();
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
        let parent_idx = self.nodes.idx(parent)?;
        let child_idx = self.nodes.idx(child)?;
        let before_idx = match before {
            Some(anchor) => Some(self.nodes.idx(anchor)?),
            None => None,
        };
        let prev = match before_idx {
            Some(anchor) => self.nodes.topo[anchor.slot()].prev,
            None => self.nodes.topo[parent_idx.slot()].last_child,
        };
        {
            let node = &mut self.nodes.topo[child_idx.slot()];
            node.parent = Some(parent_idx);
            node.prev = prev;
            node.next = before_idx;
        }
        if let Some(prev) = prev {
            self.nodes.topo[prev.slot()].next = Some(child_idx);
        } else {
            self.nodes.topo[parent_idx.slot()].first_child = Some(child_idx);
        }
        if let Some(anchor) = before_idx {
            self.nodes.topo[anchor.slot()].prev = Some(child_idx);
        } else {
            self.nodes.topo[parent_idx.slot()].last_child = Some(child_idx);
        }
        let child_topo = self.nodes.topo[child_idx.slot()];
        let parent_topo = &mut self.nodes.topo[parent_idx.slot()];
        parent_topo.child_count += 1;
        if is_flow_attachment(
            parent_topo.is_text(),
            child_topo.layout_flags.contains(LayoutFlags::LIST_CELL),
            child_topo.is_layout_active(),
        ) {
            parent_topo.flow_child_count += 1;
        }
        if child_topo.subtree_hit_slop > 0 {
            self.add_subtree_hit_slop(parent_idx, child_topo.subtree_hit_slop);
        }
        self.mark_semantics_chain(parent);
        Ok(())
    }

    fn detach_links(&mut self, child: NodeId) -> Result<(), Error> {
        let child_idx = self.nodes.idx(child)?;
        let child_topo = self.nodes.topo[child_idx.slot()];
        let (parent, prev, next) = (child_topo.parent, child_topo.prev, child_topo.next);
        if let Some(prev) = prev {
            self.nodes.topo[prev.slot()].next = next;
        } else if let Some(parent) = parent {
            self.nodes.topo[parent.slot()].first_child = next;
        }
        if let Some(next) = next {
            self.nodes.topo[next.slot()].prev = prev;
        } else if let Some(parent) = parent {
            self.nodes.topo[parent.slot()].last_child = prev;
        }
        {
            let node = &mut self.nodes.topo[child_idx.slot()];
            node.parent = None;
            node.prev = None;
            node.next = None;
        }
        if let Some(parent_idx) = parent {
            let parent_topo = &mut self.nodes.topo[parent_idx.slot()];
            parent_topo.child_count -= 1;
            if is_flow_attachment(
                parent_topo.is_text(),
                child_topo.layout_flags.contains(LayoutFlags::LIST_CELL),
                child_topo.is_layout_active(),
            ) {
                parent_topo.flow_child_count -= 1;
            }
            if child_topo.subtree_hit_slop > 0 {
                self.sub_subtree_hit_slop(parent_idx, child_topo.subtree_hit_slop);
            }
            let parent_id = self.nodes.id_of(parent_idx);
            self.mark_semantics_chain(parent_id);
        }
        Ok(())
    }

    pub(super) fn add_subtree_hit_slop(&mut self, start: SlotIdx, delta: u32) {
        let mut cur = Some(start);
        while let Some(idx) = cur {
            let topo = &mut self.nodes.topo[idx.slot()];
            debug_assert!(
                topo.subtree_hit_slop.checked_add(delta).is_some(),
                "subtree_hit_slop overflow"
            );
            topo.subtree_hit_slop += delta;
            cur = topo.parent;
        }
    }

    pub(super) fn sub_subtree_hit_slop(&mut self, start: SlotIdx, delta: u32) {
        let mut cur = Some(start);
        while let Some(idx) = cur {
            let topo = &mut self.nodes.topo[idx.slot()];
            debug_assert!(
                topo.subtree_hit_slop >= delta,
                "subtree_hit_slop underflow: {} < {}",
                topo.subtree_hit_slop,
                delta
            );
            topo.subtree_hit_slop -= delta;
            cur = topo.parent;
        }
    }

    pub(super) fn pin_stack_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), Error> {
        if !pins_children(self.node(parent)?.kind()) {
            return Ok(());
        }
        let mut style = self.node(child)?.style().as_ref().clone();
        style.grid_row = line(1);
        style.grid_column = line(1);
        self.write_style(child, style)
    }

    pub(super) fn revive(&mut self, id: NodeId) -> Result<(), Error> {
        let idx = self.nodes.idx(id)?;
        if self.nodes.topo[idx.slot()].is_layout_active() {
            return Ok(());
        }
        let mut child = self.nodes.topo[idx.slot()].first_child;
        let mut children = Vec::new();
        while let Some(c_idx) = child {
            children.push(c_idx);
            child = self.nodes.topo[c_idx.slot()].next;
        }
        for c_idx in &children {
            let c_id = self.nodes.id_of(*c_idx);
            self.revive(c_id)?;
        }
        let topo = self.nodes.topo[idx.slot()];
        let kind = topo.kind();
        let cell = topo.layout_flags.contains(LayoutFlags::LIST_CELL);
        self.layout_arena.ensure_slot(idx);
        self.nodes.topo[idx.slot()].insert_flags(TopoFlags::LAYOUT_ACTIVE);
        if cell {
            self.layout_arena.set_independent_root(&mut self.nodes, idx);
        }
        let mut flow_count = 0u32;
        if kind != Kind::Text {
            for &c_idx in &children {
                let c_topo = self.nodes.topo[c_idx.slot()];
                if !c_topo.layout_flags.contains(LayoutFlags::LIST_CELL)
                    && c_topo.is_layout_active()
                {
                    flow_count += 1;
                }
            }
        }
        self.nodes.topo[idx.slot()].flow_child_count = flow_count;
        if let Some(parent_idx) = self.nodes.topo[idx.slot()].parent {
            let p_topo = self.nodes.topo[parent_idx.slot()];
            if is_flow_attachment(p_topo.is_text(), cell, p_topo.is_layout_active()) {
                self.nodes.topo[parent_idx.slot()].flow_child_count += 1;
            }
        }
        if kind == Kind::Text {
            self.refresh_inline_layout(id)?;
        }
        Ok(())
    }

    pub(super) fn release_taffy(&mut self, id: NodeId) -> Result<(), Error> {
        let idx = self.nodes.idx(id)?;
        let mut child = self.nodes.topo[idx.slot()].first_child;
        while let Some(c_idx) = child {
            let next = self.nodes.topo[c_idx.slot()].next;
            let c_id = self.nodes.id_of(c_idx);
            self.release_taffy(c_id)?;
            child = next;
        }
        let child_topo = self.nodes.topo[idx.slot()];
        if let Some(parent_idx) = child_topo.parent {
            let p_topo = self.nodes.topo[parent_idx.slot()];
            if is_flow_attachment(
                p_topo.is_text(),
                child_topo.layout_flags.contains(LayoutFlags::LIST_CELL),
                child_topo.is_layout_active(),
            ) && p_topo.is_layout_active()
            {
                self.nodes.topo[parent_idx.slot()].flow_child_count -= 1;
                self.layout_arena.on_detach(&self.nodes, parent_idx, idx);
            }
        }
        self.nodes.topo[idx.slot()].remove_flags(TopoFlags::LAYOUT_ACTIVE);
        self.nodes.topo[idx.slot()].flow_child_count = 0;
        self.layout_arena.release_slot(idx);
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
                    .is_some_and(|node| node.parent().is_some());
                if rooted {
                    self.root = Some(top);
                }
            }
        }
    }

    pub(super) fn top(&self, mut id: NodeId) -> NodeId {
        while let Some(parent) = self.get(id).and_then(|node| node.parent()) {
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
            parent: node.parent(),
            first: node.first_child(),
            last: node.last_child(),
            prev: node.prev(),
            next: node.next(),
        })
    }

    fn can_parent(&self, id: NodeId) -> Result<bool, Error> {
        Ok(can_parent(self.node(id)?.kind()))
    }

    fn pending_discard(&self, id: NodeId) -> bool {
        self.pending_discard.contains(&id)
    }
}

fn can_parent(kind: Kind) -> bool {
    kind != Kind::Image
}

pub(super) fn pins_children(kind: Kind) -> bool {
    matches!(kind, Kind::Stack | Kind::Scroll)
}

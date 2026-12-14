use super::{Error, LayoutFlags, NodeId, PaintFlags, Tree};

impl Tree {
    pub(in crate::tree) fn mark_layout(&mut self) {
        self.layout.needs_layout = true;
        self.mark_paint();
    }

    pub(in crate::tree) fn mark_paint(&mut self) {
        self.invalidate_layer_delta();
        self.scene.needs_paint = true;
    }

    /// Diries the picture that owns `id`. A layer also dirties its parent picture.
    pub(in crate::tree) fn mark_repaint(&mut self, id: NodeId) {
        self.stage_repaint(id, super::super::RepaintReason::STYLE_PAINT);
        let owner = self.dirty_picture(id);
        if self.renders_layer_node(id) {
            if let Some(parent) = self.get(id).and_then(|node| node.parent()) {
                self.dirty_picture(parent);
            }
        } else if owner.is_some_and(|owner| self.queue_picture_patch(owner)) {
            return;
        }
        self.scene.bump_layer_epoch();
        self.mark_paint();
    }

    /// A layer property changed and the run commands did not.
    pub(in crate::tree) fn paint_layer_value(&mut self) {
        self.canvas_geometry_changed();
        self.scene.bump_layer_epoch();
        self.mark_paint();
    }

    /// The open-layer bracket flipped. Dirty every ancestor so outer runs rebuild.
    ///
    /// A clip's layer bit depends on descendants, so its summary is invalidated.
    pub(in crate::tree) fn repaint_ancestors(&mut self, id: NodeId) {
        self.canvas_geometry_changed();
        self.invalidate_subtree_layers(id);
        let mut current = Some(id);
        while let Some(node_id) = current {
            self.stage_repaint(node_id, super::super::RepaintReason::ANCESTOR_INVALIDATED);
            self.mark_picture_dirty(node_id);
            current = self.get(node_id).and_then(|node| node.parent());
        }
        self.scene.bump_layer_epoch();
        self.mark_paint();
    }

    pub(in crate::tree) fn dirty_picture(&mut self, mut id: NodeId) -> Option<NodeId> {
        loop {
            let parent = self.node(id).ok()?.parent();
            if parent.is_none() || self.renders_layer_node(id) || self.is_picture_owner(id) {
                self.mark_picture_dirty(id);
                return Some(id);
            }
            id = parent?;
        }
    }

    pub(in crate::tree) fn is_picture_owner(&self, id: NodeId) -> bool {
        self.get(id).is_some_and(|node| {
            node.paint_flags().intersects(
                PaintFlags::PICTURE_OWNER
                    | PaintFlags::PICTURE_FROM_CANVAS
                    | PaintFlags::PICTURE_FROM_SHADER
                    | PaintFlags::PICTURE_FROM_BOUNDARY,
            )
        })
    }

    /// Records the subtree of `id` as its own picture. Toggles only the list-row
    /// bit, so a canvas on the same node stays installed. The first transition
    /// dirties `id` and its parent owner so the parent run drops the old commands.
    /// A repeat call does not.
    #[cfg(test)]
    pub(crate) fn set_picture_owner(&mut self, id: NodeId, on: bool) -> Result<(), Error> {
        self.set_picture_flag(id, PaintFlags::PICTURE_OWNER, on)
    }

    /// Records this node's independent picture for application-driven repaints.
    pub fn set_repaint_boundary(&mut self, id: NodeId, on: bool) -> Result<(), Error> {
        self.set_picture_flag(id, PaintFlags::PICTURE_FROM_BOUNDARY, on)
    }

    /// Allows the rasterizer to cache this node's subtree during its transitions.
    pub fn set_transition_snapshot(&mut self, id: NodeId, on: bool) -> Result<(), Error> {
        if self
            .node(id)?
            .paint_flags()
            .contains(PaintFlags::TRANSITION_SNAPSHOT)
            != on
        {
            self.node_mut(id)?
                .paint_flags_mut()
                .set(PaintFlags::TRANSITION_SNAPSHOT, on);
            self.invalidate_subtree_layers(id);
            self.scene.bump_layer_epoch();
            self.mark_paint();
        }
        Ok(())
    }

    fn set_picture_flag(&mut self, id: NodeId, flag: PaintFlags, on: bool) -> Result<(), Error> {
        if self.node(id)?.paint_flags().contains(flag) == on {
            return Ok(());
        }
        self.node_mut(id)?.paint_flags_mut().set(flag, on);
        self.invalidate_subtree_layers(id);
        self.dirty_picture(id);
        if let Some(parent) = self.get(id).and_then(|node| node.parent()) {
            self.dirty_picture(parent);
        }
        self.scene.bump_layer_epoch();
        self.mark_paint();
        Ok(())
    }

    /// Installs or clears the canvas on `id`.
    ///
    /// An empty op list still owns a picture. Repaint only; layout stays put.
    /// Sources in the list join [`Tree::image_census`] until the canvas is cleared
    /// or the node is retired. The list-row picture bit is left alone.
    pub fn set_canvas(
        &mut self,
        id: NodeId,
        list: Option<crate::scene::CanvasList>,
    ) -> Result<(), Error> {
        let was_owner = self.is_picture_owner(id);
        let previous = self.node_mut(id)?.replace_canvas(list.clone());
        if previous.is_none() && list.is_none() {
            return Ok(());
        }
        if let Some(previous) = previous.as_ref() {
            self.note_canvas_images(previous, -1);
        }
        if let Some(next) = list.as_ref() {
            self.note_canvas_images(next, 1);
        }
        self.node_mut(id)?
            .paint_flags_mut()
            .set(PaintFlags::PICTURE_FROM_CANVAS, list.is_some());
        self.stage_repaint(id, super::super::RepaintReason::CANVAS_CALLBACK);
        self.repaint_picture_owner(id, was_owner);
        Ok(())
    }

    pub(in crate::tree) fn repaint_picture_owner(&mut self, id: NodeId, was_owner: bool) {
        if was_owner == self.is_picture_owner(id) {
            self.mark_repaint(id);
        } else {
            self.invalidate_subtree_layers(id);
            self.dirty_picture(id);
            if let Some(parent) = self.get(id).and_then(|node| node.parent()) {
                self.dirty_picture(parent);
            }
            self.scene.bump_layer_epoch();
            self.mark_paint();
        }
    }

    pub(in crate::tree) fn has_compositor_motion_layer(&self, id: NodeId) -> bool {
        self.scene
            .motion_layers
            .get(&id)
            .is_some_and(super::super::compositor_motion::MotionLayers::forces_layer)
    }

    pub(in crate::tree) fn renders_layer_node(&self, id: NodeId) -> bool {
        let subtree = self
            .scene
            .subtree_layers
            .get(&id)
            .is_some_and(|value| value.requires_clip_layer());
        self.get(id).is_some_and(|node| {
            node.renders_layers(subtree || node.external().is_some())
                || node
                    .paint_flags()
                    .contains(PaintFlags::PICTURE_FROM_BOUNDARY)
        }) || self.uses_paint_slot(id)
            || self.has_compositor_motion_layer(id)
    }

    pub(in crate::tree) fn is_repaint_dirty(&self, id: NodeId) -> bool {
        self.get(id)
            .is_some_and(|node| node.paint_flags().contains(PaintFlags::REPAINT_DIRTY))
    }

    fn mark_picture_dirty(&mut self, id: NodeId) {
        let Ok(mut node) = self.node_mut(id) else {
            return;
        };
        let pf = node.paint_flags_mut();
        let starts_repaint = pf.contains(PaintFlags::PICTURE_FROM_BOUNDARY)
            && !pf.contains(PaintFlags::REPAINT_DIRTY);
        pf.insert(PaintFlags::REPAINT_DIRTY);
        if starts_repaint {
            self.scene.repaint_boundaries_dirtied =
                self.scene.repaint_boundaries_dirtied.saturating_add(1);
        }
    }

    pub fn take_repaint_boundaries_dirtied(&mut self) -> u32 {
        self.scene.take_repaint_boundaries_dirtied()
    }

    pub(in crate::tree) fn dirty_every_picture(&mut self) {
        let Some(root) = self.store.root else {
            return;
        };
        let _ = self.sweep_subtree_layers(root);
        for index in 0..self.store.nodes.topo.len() {
            let slot = self.store.nodes.topo[index];
            if !slot.is_live() {
                continue;
            }
            let id = NodeId {
                index: crate::cast::u32_from_usize(index),
                generation: slot.generation,
            };
            if slot.parent.is_none() || self.renders_layer_node(id) {
                self.mark_picture_dirty(id);
            }
        }
    }

    pub fn clear_paint(&mut self) {
        self.scene.needs_paint = false;
    }

    /// Marks `id` and the nearest relayout boundary. The boundary includes `id`
    /// when `id` itself is one.
    pub(in crate::tree) fn mark_layout_from(&mut self, id: NodeId) {
        if let Ok(mut node) = self.node_mut(id) {
            node.layout_flags_mut().insert(LayoutFlags::LAYOUT_DIRTY);
            let parent = node.as_ref().parent();
            self.note_parent_placement(parent);
        }
        self.mark_boundary(id);
        if self.list_cell_ancestor(id).is_none() {
            self.mark_layout();
        }
        self.mark_repaint(id);
    }

    pub(super) fn note_parent_placement(&mut self, parent: Option<NodeId>) {
        if let Some(idx) = parent
            .and_then(|parent| self.store.nodes.opt_idx(parent))
            .filter(|idx| self.store.nodes.topo[idx.slot()].is_layout_active())
        {
            self.layout.arena.set_child_placement_pending(idx, true);
        }
    }

    pub(super) fn mark_boundary(&mut self, origin: NodeId) {
        let mut id = origin;
        loop {
            let Ok(node) = self.node(id) else {
                return;
            };
            let parent = node.parent();
            let boundary = node.layout_flags().contains(LayoutFlags::RELAYOUT_BOUNDARY);
            let is_root = parent.is_none() && self.store.root == Some(id);
            if boundary || parent.is_none() {
                if let Ok(mut node) = self.node_mut(id) {
                    node.layout_flags_mut().insert(LayoutFlags::BOUNDARY_DIRTY);
                    if is_root {
                        node.layout_flags_mut()
                            .insert(LayoutFlags::RELAYOUT_BOUNDARY);
                    }
                }
                if origin != id {
                    self.note_parent_placement(parent);
                }
                return;
            }
            let Some(parent) = parent else {
                return;
            };
            id = parent;
        }
    }

    pub(in crate::tree) fn clear_layout_flags(&mut self, id: NodeId) {
        if let Ok(mut node) = self.node_mut(id) {
            node.layout_flags_mut()
                .remove(LayoutFlags::LAYOUT_DIRTY | LayoutFlags::BOUNDARY_DIRTY);
        }
    }
}

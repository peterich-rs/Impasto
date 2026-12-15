//! Hit testing.
//!
//! Scroll and transform steps follow the same order as the painted layer tree.

mod ancestors;
mod math;
#[cfg(test)]
mod tests;
mod traversal;

pub(crate) use math::Affine;
pub(in crate::tree) use math::SubtreeHitPolicy;

use super::{NodeId, Rect, Tree};

/// Read-only hit-testing and ancestor-query context borrowed from [`Tree`].
#[derive(Clone, Copy)]
pub(super) struct HitCtx<'a> {
    pub(super) tree: &'a Tree,
}

impl<'a> HitCtx<'a> {
    #[inline]
    pub(super) fn new(tree: &'a Tree) -> Self {
        Self { tree }
    }
}

impl Tree {
    #[inline]
    fn hit_ctx(&self) -> HitCtx<'_> {
        HitCtx::new(self)
    }

    pub(super) fn node_hit_policy(&self, id: NodeId) -> SubtreeHitPolicy {
        self.hit_ctx().node_hit_policy(id)
    }

    /// Extends the local hit box by top, right, bottom and left scene points.
    pub fn set_hit_slop(&mut self, id: NodeId, edges: [f32; 4]) -> Result<(), crate::Error> {
        self.node(id)?;
        if edges.iter().any(|edge| !edge.is_finite() || *edge < 0.0) {
            return Err(crate::Error::BadNumber);
        }
        let had_slop = self.interaction.hit_slop.contains_key(&id);
        let has_slop = edges != [0.0; 4];
        if has_slop {
            self.interaction.hit_slop.insert(id, edges);
        } else {
            self.interaction.hit_slop.remove(&id);
        }
        if had_slop != has_slop {
            let idx = self.store.nodes.idx(id)?;
            if has_slop {
                self.add_subtree_hit_slop(idx, 1);
            } else {
                self.sub_subtree_hit_slop(idx, 1);
            }
        }
        self.interaction.mark_hit_dirty();
        Ok(())
    }

    pub(super) fn point_hits_node(&self, id: NodeId, scene_x: f32, scene_y: f32) -> bool {
        self.hit_ctx().point_hits_node(id, scene_x, scene_y)
    }

    /// Fills `out` from the root to the leaf under the scene point. The buffer is cleared first.
    pub fn hit_path(&self, x: f32, y: f32, out: &mut crate::input::HitPath) {
        self.hit_ctx().hit_path(x, y, out)
    }

    /// Returns a new cursor only when the pointer's resolved shape changes.
    pub fn take_cursor(&mut self) -> Option<style::Cursor> {
        if self.interaction.pointers.hit_dirty {
            let gestures = self.refresh_hover();
            self.interaction.push_pending(gestures);
        }
        let next = self
            .interaction
            .pointers
            .hover_path
            .entries()
            .iter()
            .rev()
            .find_map(|entry| self.interaction.cursors.get(&entry.id).copied())
            .unwrap_or(style::Cursor::Default);
        if next == self.interaction.cursor_sent {
            return None;
        }
        self.interaction.cursor_sent = next;
        Some(next)
    }

    pub(super) fn hit_root(&self, x: f32, y: f32) -> Option<NodeId> {
        self.hit_ctx().hit_root(x, y)
    }

    pub(super) fn scene_to_layout(&self, id: NodeId, x: f32, y: f32) -> Option<(f32, f32)> {
        self.hit_ctx().scene_to_layout(id, x, y)
    }

    pub(super) fn layout_to_scene(&self, id: NodeId, x: f32, y: f32) -> Option<(f32, f32)> {
        self.hit_ctx().layout_to_scene(id, x, y)
    }

    pub fn canvas_local(&self, id: NodeId, scene_x: f32, scene_y: f32) -> Option<(f32, f32)> {
        self.hit_ctx().canvas_local(id, scene_x, scene_y)
    }

    pub fn pointer_local(&self, id: NodeId, x: f32, y: f32) -> Option<(f32, f32)> {
        self.hit_ctx().pointer_local(id, x, y)
    }

    pub fn scene_rect(&self, id: NodeId) -> Result<Rect, crate::Error> {
        self.hit_ctx().scene_rect(id)
    }

    pub fn visible_scene_rect(&self, id: NodeId) -> Result<Rect, crate::Error> {
        self.hit_ctx().visible_scene_rect(id)
    }

    /// Nearest scroll ancestor, including the supplied node.
    pub fn scroll_ancestor(&self, id: NodeId) -> Option<NodeId> {
        self.hit_ctx().scroll_ancestor(id)
    }

    pub(super) fn drag_of(&self, id: NodeId) -> Option<NodeId> {
        self.hit_ctx().drag_of(id)
    }

    pub(super) fn scroll_for(
        &self,
        start: NodeId,
        dx: f32,
        dy: f32,
        pointer: Option<crate::input::PointerId>,
        lock_at_edge: bool,
    ) -> Option<NodeId> {
        self.hit_ctx()
            .scroll_for(start, dx, dy, pointer, lock_at_edge)
    }

    pub(super) fn scroll_content(&self, id: NodeId) -> Option<(f32, f32)> {
        self.hit_ctx().scroll_content(id)
    }

    pub(super) fn focusable_of(&self, id: NodeId) -> Option<NodeId> {
        self.hit_ctx().focusable_of(id)
    }

    pub(super) fn inside_scope(&self, id: NodeId) -> bool {
        self.hit_ctx().inside_scope(id)
    }

    pub(super) fn region_of(&self, id: NodeId) -> Option<NodeId> {
        self.hit_ctx().region_of(id)
    }

    pub(super) fn contains(&self, target: NodeId, hit: NodeId) -> bool {
        self.hit_ctx().contains(target, hit)
    }
}

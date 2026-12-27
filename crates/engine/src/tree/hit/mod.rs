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

use super::gesture::InteractionState;
use super::layout::LayoutEngine;
use super::node::{NodeRef, TransformGeom};
use super::scroll::MotionScrollEngine;
use super::store::NodeStore;
use super::style::StyleEngine;
use super::viewport::ViewportState;
use super::{NodeId, Rect, Tree};

/// Read-only hit-testing and ancestor-query context borrowed from [`Tree`].
#[derive(Clone, Copy)]
pub(in crate::tree) struct HitCtx<'a> {
    pub(super) store: &'a NodeStore,
    pub(super) layout: &'a LayoutEngine,
    pub(super) interaction: &'a InteractionState,
    pub(super) motion: &'a MotionScrollEngine,
    pub(super) viewport: &'a ViewportState,
    pub(super) style: &'a StyleEngine,
}

impl<'a> HitCtx<'a> {
    #[inline]
    pub(super) fn get(self, id: NodeId) -> Option<NodeRef<'a>> {
        self.store.nodes.get(id)
    }

    #[inline]
    pub(super) fn node(self, id: NodeId) -> Result<NodeRef<'a>, crate::Error> {
        self.store.nodes.node(id)
    }

    #[inline]
    pub(super) fn layout_point(self, id: NodeId) -> Result<(f32, f32), crate::Error> {
        super::layout::layout_point(self.store, self.viewport, id)
    }

    #[inline]
    pub(super) fn effective_transform(self, id: NodeId) -> Option<TransformGeom> {
        super::scroll::effective_transform(self.store, self.layout, self.motion, id)
    }

    #[inline]
    pub(super) fn scroll_limits(self, id: NodeId) -> (f32, f32) {
        super::scroll::scroll_limits(self.store, self.layout, id)
    }

    #[inline]
    pub(super) fn scroll_offset(self, id: NodeId) -> Result<(f32, f32), crate::Error> {
        let node = self.node(id)?;
        if node.kind() != super::node::Kind::Scroll {
            return Err(crate::Error::WrongKind);
        }
        Ok(node.scroll_offset())
    }

    #[inline]
    pub(super) fn rect(self, id: NodeId) -> Result<Rect, crate::Error> {
        let (x, y) = self.layout_point(id)?;
        let node = self.node(id)?;
        Ok(Rect {
            x,
            y,
            w: node.w(),
            h: node.h(),
        })
    }
}

impl Tree {
    #[inline]
    pub(in crate::tree) fn hit_ctx(&self) -> HitCtx<'_> {
        HitCtx {
            store: &self.store,
            layout: &self.layout,
            interaction: &self.interaction,
            motion: &self.motion,
            viewport: &self.viewport,
            style: &self.style,
        }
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
            self.store
                .nodes
                .add_presence(id.index, super::node::NodePresenceFlags::HAS_INTERACTION);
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

    /// Fills `out` from the root to the leaf under the scene point. The buffer is cleared first.
    pub fn hit_path(&self, x: f32, y: f32, out: &mut crate::input::HitPath) {
        self.hit_ctx().hit_path(x, y, out)
    }

    /// Returns a new cursor only when the pointer's resolved shape changes.
    pub fn take_cursor(&mut self) -> Option<crate::style::Cursor> {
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
            .unwrap_or(crate::style::Cursor::Default);
        if next == self.interaction.cursor_sent {
            return None;
        }
        self.interaction.cursor_sent = next;
        Some(next)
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
}

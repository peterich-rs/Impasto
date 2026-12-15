use super::HitCtx;
use crate::motion::{OverscrollMode, ScrollAccept, ScrollAxis};
use crate::tree::NodeId;

impl HitCtx<'_> {
    /// Nearest scroll ancestor, including the supplied node.
    pub(super) fn scroll_ancestor(&self, id: NodeId) -> Option<NodeId> {
        self.drag_of(id)
    }

    pub(super) fn drag_of(&self, mut id: NodeId) -> Option<NodeId> {
        loop {
            let node = self.tree.get(id)?;
            if node.is_scroll() {
                return Some(id);
            }
            id = node.parent()?;
        }
    }

    /// Scroll that should take a drag or a wheel sample.
    ///
    /// A declared axis looks only at its own component. `Both` still picks the
    /// larger delta. `Content` needs room in the drag direction. `Overflow`
    /// also accepts direct drags at an elastic edge with a scrollable range.
    /// `Always` accepts even empty scrolls. If nothing can move, a drag can
    /// still lock the innermost overflowing `Both` scroll to suppress clicks.
    pub(super) fn scroll_for(
        &self,
        start: NodeId,
        dx: f32,
        dy: f32,
        pointer: Option<crate::input::PointerId>,
        lock_at_edge: bool,
    ) -> Option<NodeId> {
        if dx == 0.0 && dy == 0.0 {
            return None;
        }
        let horizontal = dx.abs() >= dy.abs();
        let mut id = start;
        let mut edge: Option<NodeId> = None;
        loop {
            let node = self.tree.get(id)?;
            if node.is_scroll() && !self.scroll_held_by_other(id, pointer) {
                let (axis, accept) = node
                    .scroll_geom()
                    .map(|geom| {
                        let mut accept = geom.physics.accept;
                        if accept == ScrollAccept::Overflow
                            && (!lock_at_edge || geom.physics.overscroll == OverscrollMode::Clamp)
                        {
                            accept = ScrollAccept::Content;
                        }
                        (geom.axis, accept)
                    })
                    .unwrap_or((ScrollAxis::Both, ScrollAccept::Content));
                if accept != ScrollAccept::Never {
                    if self.can_consume(id, axis, accept, dx, dy) {
                        // An elastic edge gets the drag only if no ancestor can actually scroll.
                        let yield_edge = pointer.is_some()
                            && accept == ScrollAccept::Overflow
                            && node.scroll_geom().is_some_and(|scroll| scroll.chain)
                            && !self.can_consume(id, axis, ScrollAccept::Content, dx, dy);
                        if !yield_edge {
                            return Some(id);
                        }
                        edge.get_or_insert(id);
                    }
                    if edge.is_none() && axis == ScrollAxis::Both && self.overflows(id, horizontal)
                    {
                        edge = Some(id);
                    }
                }
            }
            let Some(parent) = node.parent() else {
                break;
            };
            id = parent;
        }
        lock_at_edge.then_some(edge).flatten()
    }

    fn scroll_held_by_other(&self, id: NodeId, pointer: Option<crate::input::PointerId>) -> bool {
        crate::input::gesture::scroll_locked_by_other(
            &self.tree.interaction.pointers.scroll_locks,
            id,
            pointer,
        )
    }

    fn overflows(&self, id: NodeId, horizontal: bool) -> bool {
        let (max_x, max_y) = self.tree.scroll_limits(id);
        if horizontal { max_x > 0.5 } else { max_y > 0.5 }
    }

    /// `dx` and `dy` use drag sign: positive moves the content with the finger.
    fn can_consume(
        &self,
        id: NodeId,
        axis: ScrollAxis,
        accept: ScrollAccept,
        dx: f32,
        dy: f32,
    ) -> bool {
        let horizontal = match axis {
            ScrollAxis::Horizontal => true,
            ScrollAxis::Vertical => false,
            ScrollAxis::Both => dx.abs() >= dy.abs(),
        };
        let delta = if horizontal { dx } else { dy };
        delta != 0.0
            && match accept {
                ScrollAccept::Never => false,
                ScrollAccept::Always => true,
                ScrollAccept::Content => self.room_along(id, horizontal, delta),
                ScrollAccept::Overflow => self.overflows(id, horizontal),
            }
    }

    fn room_along(&self, id: NodeId, horizontal: bool, delta: f32) -> bool {
        let Ok((offset_x, offset_y)) = self.tree.scroll_offset(id) else {
            return false;
        };
        let (max_x, max_y) = self.tree.scroll_limits(id);
        let (offset, max) = if horizontal {
            (offset_x, max_x)
        } else {
            (offset_y, max_y)
        };
        max > 0.5
            && if delta > 0.0 {
                offset > 0.5
            } else {
                offset < max - 0.5
            }
    }

    pub(super) fn scroll_content(&self, id: NodeId) -> Option<(f32, f32)> {
        let node = self.tree.get(id)?;
        let (mut width, mut height) = node
            .scroll_geom()
            .map_or((0.0, 0.0), |geom| (geom.content_min_x, geom.content_min_y));
        let mut child = node.first_child();
        while let Some(current) = child {
            let next = self.tree.get(current)?.next();
            let child_node = self.tree.get(current)?;
            width = width.max(child_node.w());
            height = height.max(child_node.h());
            child = next;
        }
        Some((width, height))
    }

    pub(super) fn focusable_of(&self, mut id: NodeId) -> Option<NodeId> {
        loop {
            if !self.inside_scope(id) {
                return None;
            }
            let node = self.tree.get(id)?;
            if node.is_focusable() {
                return Some(id);
            }
            id = node.parent()?;
        }
    }

    pub(super) fn inside_scope(&self, id: NodeId) -> bool {
        let Some(scope) = self.tree.interaction.active_scope() else {
            return true;
        };
        id == scope || self.contains(scope, id)
    }

    pub(super) fn region_of(&self, mut id: NodeId) -> Option<NodeId> {
        loop {
            let node = self.tree.get(id)?;
            if node.pointer_events() != crate::tree::PointerEvents::BoxNone
                && (node.accepts_press()
                    || self
                        .tree
                        .has_pointer_style(id, crate::tree::NodeState::ACTIVE))
            {
                return Some(id);
            }
            id = node.parent()?;
        }
    }

    pub(super) fn contains(&self, target: NodeId, hit: NodeId) -> bool {
        self.tree.store.nodes.contains(target, hit)
    }
}

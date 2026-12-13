//! Hit testing.
//!
//! Scroll and transform steps follow the same order as the painted layer tree.

use super::node::TransformGeom;
use super::{NodeId, Tree};
use crate::motion::{OverscrollMode, ScrollAccept, ScrollAxis};

const SCALE_EPSILON: f32 = 1.0e-4;

enum PaintStep {
    Transform(TransformGeom),
    TransformMatrix([f32; 16], bool),
    Scroll(f32, f32),
}

/// Steps are collected from the target towards the root.
struct AncestorPaint {
    steps: Vec<PaintStep>,
}

impl AncestorPaint {
    fn scene_to_layout(&self, mut x: f32, mut y: f32) -> Option<(f32, f32)> {
        let mut flipped = false;
        for step in self.steps.iter().rev() {
            match step {
                PaintStep::Scroll(sx, sy) => {
                    x += sx;
                    y += sy;
                }
                PaintStep::Transform(geom) => {
                    flipped ^= geom.scale_x * geom.scale_y < 0.0;
                    if geom.backface_hidden && flipped {
                        return None;
                    }
                    (x, y) = inverse_transform(
                        x,
                        y,
                        geom.translate_x,
                        geom.translate_y,
                        geom.rotate_rad,
                        geom.scale_x,
                        geom.scale_y,
                    )?;
                }
                PaintStep::TransformMatrix(matrix, backface_hidden) => {
                    (x, y) = unproject_point_4x4(matrix, x, y)?;
                    flipped ^= matrix4_flips_orientation(matrix, x, y);
                    if *backface_hidden && flipped {
                        return None;
                    }
                }
            }
        }
        Some((x, y))
    }

    fn layout_to_scene(&self, mut x: f32, mut y: f32) -> (f32, f32) {
        for step in &self.steps {
            match step {
                PaintStep::Scroll(sx, sy) => {
                    x -= sx;
                    y -= sy;
                }
                PaintStep::Transform(geom) => {
                    (x, y) = forward_transform(
                        x,
                        y,
                        geom.translate_x,
                        geom.translate_y,
                        geom.rotate_rad,
                        geom.scale_x,
                        geom.scale_y,
                    );
                }
                PaintStep::TransformMatrix(matrix, _) => {
                    (x, y) = project_point_4x4_clamped(matrix, x, y);
                }
            }
        }
        (x, y)
    }
}

#[derive(Clone, Copy)]
struct HitQuery {
    x: f32,
    y: f32,
}

impl Tree {
    pub(super) fn node_hit_policy(&self, id: NodeId) -> SubtreeHitPolicy {
        use super::PointerEvents;
        let Some(node) = self.get(id) else {
            return SubtreeHitPolicy::SkipSubtree;
        };
        let policy = node.pointer_events();
        if policy == PointerEvents::None
            || node
                .paint_flags()
                .contains(super::node::PaintFlags::CULL_PAINT)
            || node.layout_flags().intersects(
                super::node::LayoutFlags::HIDDEN
                    | super::node::LayoutFlags::INLINE_HIDDEN
                    | super::node::LayoutFlags::LIST_SPARE,
            )
            || self.effective_transform(id).is_some_and(|geom| {
                geom.matrix4.is_none()
                    && (geom.scale_x.abs() < SCALE_EPSILON || geom.scale_y.abs() < SCALE_EPSILON)
            })
        {
            return SubtreeHitPolicy::SkipSubtree;
        }
        if policy == PointerEvents::BoxOnly {
            return SubtreeHitPolicy::SelfOnly;
        }
        SubtreeHitPolicy::SelfAndChildren(
            policy != PointerEvents::BoxNone
                && (policy == PointerEvents::Opaque
                    || node.accepts_press()
                    || node.is_scroll()
                    || node.external().is_some()
                    || self.interaction.cursors.contains_key(&id)
                    || self.has_pointer_style(
                        id,
                        super::NodeState::HOVERED | super::NodeState::ACTIVE,
                    )),
        )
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

    /// True when the scene point lies in `id`'s own box, including a transform's
    /// scene bounds. Does not walk the rest of the tree.
    pub(super) fn point_hits_node(&self, id: NodeId, scene_x: f32, scene_y: f32) -> bool {
        if self.interaction.hit_slop.contains_key(&id) {
            let mut path = crate::input::HitPath::default();
            self.hit_path(scene_x, scene_y, &mut path);
            return path.contains(id);
        }
        let Some((
            transformed,
            matrix_or_backface,
            clipped_shape,
            shaped,
            w,
            h,
            radius,
            corners,
            scale_x,
            scale_y,
        )) = self.get(id).map(|node| {
            let geom = self
                .effective_transform(id)
                .unwrap_or_else(|| node.transform());
            let has_clip_shape = node.clip_shape().is_some();
            let has_matrix = geom.matrix4.is_some()
                || geom.backface_hidden
                || node
                    .parent()
                    .and_then(|pid| self.get(pid)?.transform_geom()?.child_perspective)
                    .is_some();
            (
                !geom.is_identity(),
                has_matrix,
                has_clip_shape,
                radius_shapes_hit(node),
                node.w(),
                node.h(),
                node.corner_radius(),
                node.corners(),
                geom.scale_x,
                geom.scale_y,
            )
        })
        else {
            return false;
        };
        if transformed && !matrix_or_backface && !clipped_shape {
            return scale_x.abs() >= SCALE_EPSILON
                && scale_y.abs() >= SCALE_EPSILON
                && self.transformed_box_contains(id, scene_x, scene_y);
        }
        let Some((x, y)) = self
            .ancestor_paint(id, transformed)
            .and_then(|paint| paint.scene_to_layout(scene_x, scene_y))
        else {
            return false;
        };
        let Ok((bx, by)) = self.layout_point(id) else {
            return false;
        };
        if let Some(shape) = self.get(id).and_then(|node| node.clip_shape())
            && !point_in_clip_shape(shape, bx, by, w, h, x, y)
        {
            return false;
        }
        if x < bx || y < by || x >= bx + w || y >= by + h {
            return false;
        }
        !shaped
            || corners.map_or_else(
                || rounded_contains(bx, by, w, h, radius, x, y),
                |shape| shape.contains([w, h], [x - bx, y - by]),
            )
    }

    /// Fills `out` from the root to the leaf under the scene point. The buffer is cleared first.
    pub fn hit_path(&self, x: f32, y: f32, out: &mut crate::input::HitPath) {
        self.hit_path_with::<true>(x, y, out);
    }

    fn hit_path_with<const PRUNE: bool>(&self, x: f32, y: f32, out: &mut crate::input::HitPath) {
        out.clear();
        let (origin_x, origin_y) = self.viewport.origin();
        if let Some(root) = self.store.root {
            let query = HitQuery { x, y };
            let direct = self.hit::<PRUNE>(root, query, origin_x, origin_y, false, out);
            let try_slop = if PRUNE {
                self.get(root)
                    .is_some_and(|node| node.topo().subtree_hit_slop > 0)
            } else {
                !self.interaction.hit_slop.is_empty()
            };
            if try_slop {
                let mut expanded = crate::input::HitPath::default();
                if let Some(leaf) =
                    self.hit::<PRUNE>(root, query, origin_x, origin_y, true, &mut expanded)
                    && direct.is_none_or(|id| id != leaf && expanded.contains(id))
                {
                    *out = expanded;
                }
            }
        }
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
        let mut path = crate::input::HitPath::default();
        self.hit_path(x, y, &mut path);
        path.leaf()
    }

    fn hit<const PRUNE: bool>(
        &self,
        id: NodeId,
        query: HitQuery,
        parent_x: f32,
        parent_y: f32,
        allow_slop: bool,
        path: &mut crate::input::HitPath,
    ) -> Option<NodeId> {
        self.hit_with_orientation::<PRUNE>(id, query, parent_x, parent_y, allow_slop, false, path)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "hit traversal carries query, parent origin, slop flag, cumulative orientation, and output path"
    )]
    fn hit_with_orientation<const PRUNE: bool>(
        &self,
        id: NodeId,
        query: HitQuery,
        parent_x: f32,
        parent_y: f32,
        allow_slop: bool,
        flipped: bool,
        path: &mut crate::input::HitPath,
    ) -> Option<NodeId> {
        let node = self.get(id)?;
        if PRUNE && allow_slop && node.topo().subtree_hit_slop == 0 {
            return None;
        }
        let policy = self.node_hit_policy(id);
        if matches!(policy, SubtreeHitPolicy::SkipSubtree) {
            return None;
        }
        let abs_x = parent_x + node.x();
        let abs_y = parent_y + node.y();
        let mut child_query = query;
        let mut node_flipped = flipped;
        if let Some(geom) = self
            .effective_transform(id)
            .filter(|geom| !geom.is_identity())
        {
            let parent_perspective = node.parent().and_then(|pid| {
                let parent = self.get(pid)?;
                let d = parent.transform_geom()?.child_perspective?;
                Some((d, parent_x + parent.w() * 0.5, parent_y + parent.h() * 0.5))
            });
            if let Some(matrix) =
                geom.placed_matrix4(abs_x, abs_y, node.w(), node.h(), parent_perspective)
            {
                let (x, y) = unproject_point_4x4(&matrix, query.x, query.y)?;
                node_flipped ^= matrix4_flips_orientation(&matrix, x, y);
                if geom.backface_hidden && node_flipped {
                    return None;
                }
                child_query.x = x;
                child_query.y = y;
            } else {
                node_flipped ^= geom.scale_x * geom.scale_y < 0.0;
                if geom.backface_hidden && node_flipped {
                    return None;
                }
                let geom = geom.placed(abs_x, abs_y, node.w(), node.h());
                if geom.scale_x.abs() < SCALE_EPSILON || geom.scale_y.abs() < SCALE_EPSILON {
                    return None;
                }
                let (x, y) = inverse_transform(
                    query.x,
                    query.y,
                    geom.translate_x,
                    geom.translate_y,
                    geom.rotate_rad,
                    geom.scale_x,
                    geom.scale_y,
                )?;
                child_query.x = x;
                child_query.y = y;
            }
        }
        let (x, y) = (child_query.x, child_query.y);
        if node.clip_shape().is_some_and(|shape| {
            !point_in_clip_shape(shape, abs_x, abs_y, node.w(), node.h(), x, y)
        }) {
            return None;
        }
        let inside = node.w() > 0.0
            && node.h() > 0.0
            && x >= abs_x
            && y >= abs_y
            && x < abs_x + node.w()
            && y < abs_y + node.h()
            && (!radius_shapes_hit(node)
                || node.corners().map_or_else(
                    || {
                        rounded_contains(
                            abs_x,
                            abs_y,
                            node.w(),
                            node.h(),
                            node.corner_radius(),
                            x,
                            y,
                        )
                    },
                    |shape| shape.contains([node.w(), node.h()], [x - abs_x, y - abs_y]),
                ));
        if !inside
            && (node.is_scroll() || node.paint_flags().contains(super::node::PaintFlags::CLIP))
        {
            return None;
        }
        let expanded = allow_slop
            && node.w() > 0.0
            && node.h() > 0.0
            && self
                .interaction
                .hit_slop
                .get(&id)
                .is_some_and(|[top, right, bottom, left]| {
                    x >= abs_x - left
                        && y >= abs_y - top
                        && x < abs_x + node.w() + right
                        && y < abs_y + node.h() + bottom
                });
        path.push(crate::input::HitEntry {
            id,
            x: x - abs_x,
            y: y - abs_y,
        });
        if node.is_scroll() {
            let scroll = node.scroll_paint();
            child_query.x += scroll.0;
            child_query.y += scroll.1;
        }
        if matches!(policy, SubtreeHitPolicy::SelfOnly) {
            if inside || expanded {
                return Some(id);
            }
            path.pop();
            return None;
        }
        if let Some(list) = self.ordered_children(id, true) {
            for current in list {
                if let Some(hit) = self.hit_with_orientation::<PRUNE>(
                    current,
                    child_query,
                    abs_x,
                    abs_y,
                    allow_slop,
                    node_flipped,
                    path,
                ) {
                    return Some(hit);
                }
            }
        } else if let Some(order) = self.store.list_child_order.get(&id) {
            for &child in order.iter().rev() {
                if let Some(hit) = self.hit_with_orientation::<PRUNE>(
                    child,
                    child_query,
                    abs_x,
                    abs_y,
                    allow_slop,
                    node_flipped,
                    path,
                ) {
                    return Some(hit);
                }
            }
        } else {
            let mut child = node.last_child();
            while let Some(current) = child {
                let prev = self.get(current)?.prev();
                if let Some(hit) = self.hit_with_orientation::<PRUNE>(
                    current,
                    child_query,
                    abs_x,
                    abs_y,
                    allow_slop,
                    node_flipped,
                    path,
                ) {
                    return Some(hit);
                }
                child = prev;
            }
        }
        if !inside && !expanded {
            path.pop();
            return None;
        }
        if matches!(policy, SubtreeHitPolicy::SelfAndChildren(true)) {
            Some(id)
        } else {
            path.pop();
            None
        }
    }

    /// Layout-space point for a scene point, undoing the ancestor paint steps.
    pub(super) fn scene_to_layout(&self, id: NodeId, x: f32, y: f32) -> Option<(f32, f32)> {
        self.ancestor_paint(id, false)?.scene_to_layout(x, y)
    }

    /// Scene point for a layout point on `id`, including `id`'s own transform.
    pub(super) fn layout_to_scene(&self, id: NodeId, x: f32, y: f32) -> Option<(f32, f32)> {
        Some(self.ancestor_paint(id, true)?.layout_to_scene(x, y))
    }

    /// Maps a scene point into the canvas content box without applying the canvas CTM.
    pub fn canvas_local(&self, id: NodeId, scene_x: f32, scene_y: f32) -> Option<(f32, f32)> {
        let node = self.get(id)?;
        if node.layout_flags().intersects(
            super::node::LayoutFlags::HIDDEN
                | super::node::LayoutFlags::INLINE_HIDDEN
                | super::node::LayoutFlags::LIST_SPARE,
        ) {
            return None;
        }
        let mut ancestor = Some(id);
        while let Some(id) = ancestor {
            let node = self.get(id)?;
            if node
                .layout_flags()
                .contains(super::node::LayoutFlags::LIST_SPARE)
                || node
                    .paint_flags()
                    .contains(super::node::PaintFlags::CULL_PAINT)
            {
                return None;
            }
            ancestor = node.parent();
        }
        let (x, y) = self
            .ancestor_paint(id, true)?
            .scene_to_layout(scene_x, scene_y)?;
        let (origin_x, origin_y) = self.layout_point(id).ok()?;
        Some((
            x - origin_x - node.content_x(),
            y - origin_y - node.content_y(),
        ))
    }

    pub fn pointer_local(&self, id: NodeId, x: f32, y: f32) -> Option<(f32, f32)> {
        let node = self.get(id)?;
        let (cx, cy) = self.canvas_local(id, x, y)?;
        Some((cx + node.content_x(), cy + node.content_y()))
    }

    fn ancestor_paint(&self, id: NodeId, include_self: bool) -> Option<AncestorPaint> {
        let mut steps = Vec::new();
        let mut current = Some(id);
        while let Some(node_id) = current {
            let node = self.get(node_id)?;
            if node_id != id && node.is_scroll() {
                let (x, y) = node.scroll_paint();
                if x != 0.0 || y != 0.0 {
                    steps.push(PaintStep::Scroll(x, y));
                }
            }
            if (node_id != id || include_self)
                && let Some(geom) = self
                    .effective_transform(node_id)
                    .filter(|geom| !geom.is_identity())
            {
                let (x, y) = self.layout_point(node_id).ok()?;
                let parent_perspective = node.parent().and_then(|pid| {
                    let parent = self.get(pid)?;
                    let d = parent.transform_geom()?.child_perspective?;
                    let (px, py) = self.layout_point(pid).ok()?;
                    Some((d, px + parent.w() * 0.5, py + parent.h() * 0.5))
                });
                if let Some(matrix) =
                    geom.placed_matrix4(x, y, node.w(), node.h(), parent_perspective)
                {
                    steps.push(PaintStep::TransformMatrix(matrix, geom.backface_hidden));
                } else {
                    steps.push(PaintStep::Transform(geom.placed(x, y, node.w(), node.h())));
                }
            }
            current = node.parent();
        }
        Some(AncestorPaint { steps })
    }

    /// Visual scene box. Layout box plus ancestor scroll and transform.
    ///
    /// [`Tree::rect`] is the layout box and must not be used to place a panel
    /// or a caret. A rotated node returns the axis-aligned bounds of its corners.
    pub fn scene_rect(&self, id: NodeId) -> Result<super::Rect, crate::Error> {
        let node = self.node(id)?;
        let (bx, by) = self.layout_point(id)?;
        let (w, h) = (node.w(), node.h());
        let mut scroll_x = 0.0;
        let mut scroll_y = 0.0;
        let mut current = Some(id);
        while let Some(ancestor) = current {
            let node = self.node(ancestor)?;
            if self
                .effective_transform(ancestor)
                .is_some_and(|transform| !transform.is_identity())
            {
                break;
            }
            if ancestor != id && node.is_scroll() {
                let (x, y) = node.scroll_paint();
                scroll_x += x;
                scroll_y += y;
            }
            current = node.parent();
        }
        if current.is_none() {
            return Ok(super::Rect {
                x: bx - scroll_x,
                y: by - scroll_y,
                w,
                h,
            });
        }
        let corners = [(bx, by), (bx + w, by), (bx + w, by + h), (bx, by + h)];
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        let Some(paint) = self.ancestor_paint(id, true) else {
            return self.rect(id);
        };
        for (x, y) in corners {
            let (sx, sy) = paint.layout_to_scene(x, y);
            min_x = min_x.min(sx);
            min_y = min_y.min(sy);
            max_x = max_x.max(sx);
            max_y = max_y.max(sy);
        }
        Ok(super::Rect {
            x: min_x,
            y: min_y,
            w: (max_x - min_x).max(0.0),
            h: (max_y - min_y).max(0.0),
        })
    }

    /// The visible part of a projected scene box after ancestor viewport clips.
    pub fn visible_scene_rect(&self, id: NodeId) -> Result<super::Rect, crate::Error> {
        let mut rect = self.scene_rect(id)?;
        let mut current = Some(id);
        while let Some(ancestor) = current {
            let node = self.node(ancestor)?;
            if node
                .layout_flags()
                .contains(super::node::LayoutFlags::LIST_SPARE)
            {
                rect.w = 0.0;
                rect.h = 0.0;
                return Ok(rect);
            }
            if ancestor != id
                && (node.is_scroll() || node.paint_flags().contains(super::node::PaintFlags::CLIP))
            {
                let clip = self.scene_rect(ancestor)?;
                let right = (rect.x + rect.w).min(clip.x + clip.w);
                let bottom = (rect.y + rect.h).min(clip.y + clip.h);
                rect.x = rect.x.max(clip.x);
                rect.y = rect.y.max(clip.y);
                rect.w = (right - rect.x).max(0.0);
                rect.h = (bottom - rect.y).max(0.0);
            }
            current = node.parent();
        }
        Ok(rect)
    }

    fn transformed_box_contains(&self, id: NodeId, scene_x: f32, scene_y: f32) -> bool {
        let Ok(box_) = self.scene_rect(id) else {
            return false;
        };
        scene_x >= box_.x
            && scene_y >= box_.y
            && scene_x < box_.x + box_.w
            && scene_y < box_.y + box_.h
    }

    /// Nearest scroll ancestor, including the supplied node.
    pub fn scroll_ancestor(&self, id: NodeId) -> Option<NodeId> {
        self.drag_of(id)
    }

    pub(super) fn drag_of(&self, mut id: NodeId) -> Option<NodeId> {
        loop {
            let node = self.get(id)?;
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
            let node = self.get(id)?;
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
            &self.interaction.pointers.scroll_locks,
            id,
            pointer,
        )
    }

    fn overflows(&self, id: NodeId, horizontal: bool) -> bool {
        let (max_x, max_y) = self.scroll_limits(id);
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
        let Ok((offset_x, offset_y)) = self.scroll_offset(id) else {
            return false;
        };
        let (max_x, max_y) = self.scroll_limits(id);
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
        let node = self.get(id)?;
        let (mut width, mut height) = node
            .scroll_geom()
            .map_or((0.0, 0.0), |geom| (geom.content_min_x, geom.content_min_y));
        let mut child = node.first_child();
        while let Some(current) = child {
            let next = self.get(current)?.next();
            let child_node = self.get(current)?;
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
            let node = self.get(id)?;
            if node.is_focusable() {
                return Some(id);
            }
            id = node.parent()?;
        }
    }

    pub(super) fn inside_scope(&self, id: NodeId) -> bool {
        let Some(scope) = self.interaction.active_scope() else {
            return true;
        };
        id == scope || self.contains(scope, id)
    }

    pub(super) fn region_of(&self, mut id: NodeId) -> Option<NodeId> {
        loop {
            let node = self.get(id)?;
            if node.pointer_events() != super::PointerEvents::BoxNone
                && (node.accepts_press() || self.has_pointer_style(id, super::NodeState::ACTIVE))
            {
                return Some(id);
            }
            id = node.parent()?;
        }
    }

    pub(super) fn contains(&self, target: NodeId, hit: NodeId) -> bool {
        self.store.nodes.contains(target, hit)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Affine {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Affine {
    #[cfg(test)]
    pub(crate) fn identity() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 0.0,
            e: 1.0,
            f: 0.0,
        }
    }

    #[cfg(test)]
    pub(crate) fn translate(x: f32, y: f32) -> Self {
        Self::paint(x, y, 0.0, 1.0, 1.0)
    }

    pub(crate) fn paint(
        translate_x: f32,
        translate_y: f32,
        rotate_rad: f32,
        scale_x: f32,
        scale_y: f32,
    ) -> Self {
        let (sin, cos) = rotate_rad.sin_cos();
        Self {
            a: scale_x * cos,
            b: -scale_y * sin,
            c: translate_x,
            d: scale_x * sin,
            e: scale_y * cos,
            f: translate_y,
        }
    }

    pub(crate) fn apply(self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.b * y + self.c,
            self.d * x + self.e * y + self.f,
        )
    }

    /// `self` applied after `inner`.
    pub(crate) fn around(self, inner: Self) -> Self {
        Self {
            a: self.a * inner.a + self.b * inner.d,
            b: self.a * inner.b + self.b * inner.e,
            c: self.a * inner.c + self.b * inner.f + self.c,
            d: self.d * inner.a + self.e * inner.d,
            e: self.d * inner.b + self.e * inner.e,
            f: self.d * inner.c + self.e * inner.f + self.f,
        }
    }
}

pub(super) enum SubtreeHitPolicy {
    SkipSubtree,
    SelfAndChildren(bool),
    SelfOnly,
}

fn radius_shapes_hit(node: super::node::NodeRef<'_>) -> bool {
    node.paint_flags().contains(super::node::PaintFlags::CLIP)
        || node.is_text()
        || node.is_image()
        || node.is_pointer()
}

fn rounded_contains(x: f32, y: f32, w: f32, h: f32, radius: f32, px: f32, py: f32) -> bool {
    let radius = radius.max(0.0).min(w.min(h) * 0.5);
    if radius <= 0.0 {
        return true;
    }
    let left = x;
    let top = y;
    let right = x + w;
    let bottom = y + h;
    if px >= left + radius && px < right - radius {
        return py >= top && py < bottom;
    }
    if py >= top + radius && py < bottom - radius {
        return px >= left && px < right;
    }
    let cx = if px < left + radius {
        left + radius
    } else {
        right - radius
    };
    let cy = if py < top + radius {
        top + radius
    } else {
        bottom - radius
    };
    let dx = px - cx;
    let dy = py - cy;
    dx * dx + dy * dy <= radius * radius
}

/// Scale, then clockwise rotation, then translation. Y grows downward.
pub(super) fn forward_transform(
    x: f32,
    y: f32,
    translate_x: f32,
    translate_y: f32,
    rotate_rad: f32,
    scale_x: f32,
    scale_y: f32,
) -> (f32, f32) {
    let (sin, cos) = rotate_rad.sin_cos();
    let x = x * scale_x;
    let y = y * scale_y;
    (
        x * cos - y * sin + translate_x,
        x * sin + y * cos + translate_y,
    )
}

pub(super) fn inverse_transform(
    x: f32,
    y: f32,
    translate_x: f32,
    translate_y: f32,
    rotate_rad: f32,
    scale_x: f32,
    scale_y: f32,
) -> Option<(f32, f32)> {
    if scale_x.abs() < SCALE_EPSILON || scale_y.abs() < SCALE_EPSILON {
        return None;
    }
    let x = x - translate_x;
    let y = y - translate_y;
    let (sin, cos) = rotate_rad.sin_cos();
    let unrotated_x = x * cos + y * sin;
    let unrotated_y = -x * sin + y * cos;
    Some((unrotated_x / scale_x, unrotated_y / scale_y))
}

fn project_point_4x4_clamped(m: &[f32; 16], x: f32, y: f32) -> (f32, f32) {
    let xc = x * m[0] + y * m[4] + m[12];
    let yc = x * m[1] + y * m[5] + m[13];
    let wc = (x * m[3] + y * m[7] + m[15]).max(1.0e-3);
    (xc / wc, yc / wc)
}

fn unproject_point_4x4(m: &[f32; 16], sx: f32, sy: f32) -> Option<(f32, f32)> {
    // 3x3 planar homography mapping row vector [lx, ly, 1] -> [xc, yc, wc].
    let (a, b, c) = (f64::from(m[0]), f64::from(m[1]), f64::from(m[3]));
    let (d, e, f) = (f64::from(m[4]), f64::from(m[5]), f64::from(m[7]));
    let (g, h, i) = (f64::from(m[12]), f64::from(m[13]), f64::from(m[15]));

    // Cofactors for row-vector inversion ([sx, sy, 1] * adj(H) / det(H)).
    let c00 = e * i - f * h;
    let c01 = -(d * i - f * g);
    let c02 = d * h - e * g;
    let c10 = -(b * i - c * h);
    let c11 = a * i - c * g;
    let c12 = -(a * h - b * g);
    let c20 = b * f - c * e;
    let c21 = -(a * f - c * d);
    let c22 = a * e - b * d;

    let det = a * c00 + b * c01 + c * c02;
    if !det.is_finite() || det.abs() < 1.0e-12 {
        return None;
    }
    let (sx, sy) = (f64::from(sx), f64::from(sy));
    let lxq = sx * c00 + sy * c01 + c02;
    let lyq = sx * c10 + sy * c11 + c12;
    let q = sx * c20 + sy * c21 + c22;
    if !q.is_finite() || q.abs() < 1.0e-12 {
        return None;
    }
    let lx = crate::cast::f32_from_f64(lxq / q);
    let ly = crate::cast::f32_from_f64(lyq / q);
    let wc = lx * m[3] + ly * m[7] + m[15];
    if !lx.is_finite() || !ly.is_finite() || !wc.is_finite() || wc <= 1.0e-6 {
        return None;
    }
    Some((lx, ly))
}

fn matrix4_flips_orientation(m: &[f32; 16], lx: f32, ly: f32) -> bool {
    let xc = lx * m[0] + ly * m[4] + m[12];
    let yc = lx * m[1] + ly * m[5] + m[13];
    let wc = lx * m[3] + ly * m[7] + m[15];
    if !wc.is_finite() || wc <= 1.0e-6 {
        return true;
    }
    let cx = m[0] * wc - xc * m[3];
    let cy = m[1] * wc - yc * m[3];
    let rx = m[4] * wc - xc * m[7];
    let ry = m[5] * wc - yc * m[7];
    (cx * ry - cy * rx) <= 0.0
}

fn resolve_hit_len(len: style::geometry::DefiniteLength, base: f32) -> f32 {
    len.to_points(
        style::geometry::AbsoluteLength::Points(style::geometry::px(base)),
        style::geometry::REM_SIZE,
    )
    .0
}

fn point_in_clip_shape(
    shape: &style::effects::ClipShape,
    abs_x: f32,
    abs_y: f32,
    w: f32,
    h: f32,
    px: f32,
    py: f32,
) -> bool {
    use style::effects::{ClipRadius, ClipShape};
    let lx = px - abs_x;
    let ly = py - abs_y;
    match shape {
        ClipShape::Inset(inset) => inset.contains(
            style::geometry::size(style::geometry::px(w), style::geometry::px(h)),
            style::geometry::point(style::geometry::px(lx), style::geometry::px(ly)),
        ),
        ClipShape::Circle { radius, center } => {
            let cx = resolve_hit_len(center[0], w);
            let cy = resolve_hit_len(center[1], h);
            let r = match *radius {
                ClipRadius::ClosestSide => cx
                    .abs()
                    .min((w - cx).abs())
                    .min(cy.abs())
                    .min((h - cy).abs()),
                ClipRadius::FarthestSide => cx
                    .abs()
                    .max((w - cx).abs())
                    .max(cy.abs())
                    .max((h - cy).abs()),
                ClipRadius::Length(l) => {
                    resolve_hit_len(l, w.hypot(h) * std::f32::consts::FRAC_1_SQRT_2)
                }
            };
            if r <= 0.0 {
                return false;
            }
            let (dx, dy) = (lx - cx, ly - cy);
            dx * dx + dy * dy <= r * r
        }
        ClipShape::Ellipse { rx, ry, center } => {
            let cx = resolve_hit_len(center[0], w);
            let cy = resolve_hit_len(center[1], h);
            let rx_pts = match *rx {
                ClipRadius::ClosestSide => cx.abs().min((w - cx).abs()),
                ClipRadius::FarthestSide => cx.abs().max((w - cx).abs()),
                ClipRadius::Length(l) => resolve_hit_len(l, w),
            };
            let ry_pts = match *ry {
                ClipRadius::ClosestSide => cy.abs().min((h - cy).abs()),
                ClipRadius::FarthestSide => cy.abs().max((h - cy).abs()),
                ClipRadius::Length(l) => resolve_hit_len(l, h),
            };
            if rx_pts <= 0.0 || ry_pts <= 0.0 {
                return false;
            }
            let (nx, ny) = ((lx - cx) / rx_pts, (ly - cy) / ry_pts);
            nx * nx + ny * ny <= 1.0
        }
        ClipShape::Polygon { even_odd, points } => {
            let mut path = crate::canvas::Path2D::new();
            if let Some((first, rest)) = points.split_first() {
                let _ = path.move_to(
                    f64::from(resolve_hit_len(first.0, w)),
                    f64::from(resolve_hit_len(first.1, h)),
                );
                for &(x, y) in rest {
                    let _ = path.line_to(
                        f64::from(resolve_hit_len(x, w)),
                        f64::from(resolve_hit_len(y, h)),
                    );
                }
                let _ = path.close();
            }
            let rule = if *even_odd {
                crate::canvas::FillRule::EvenOdd
            } else {
                crate::canvas::FillRule::NonZero
            };
            path.contains_point(f64::from(lx), f64::from(ly), rule)
        }
        ClipShape::Path { even_odd, data } => {
            let path = crate::canvas::Path2D::from_svg(data);
            let rule = if *even_odd {
                crate::canvas::FillRule::EvenOdd
            } else {
                crate::canvas::FillRule::NonZero
            };
            path.contains_point(f64::from(lx), f64::from(ly), rule)
        }
    }
}

#[cfg(test)]
mod hit_slop_tests {
    use super::super::{Inset, PointerEvents, node::SlotIdx};
    use super::*;
    use crate::Error;
    use crate::input::HitPath;
    use crate::motion::ScrollAxis;
    use crate::text::MonoShaper;

    fn pressable_box(tree: &mut Tree, w: f32, h: f32) -> Result<NodeId, Error> {
        let id = tree.sized(w, h)?;
        tree.set_pointer_target(id)?;
        Ok(id)
    }

    fn place_at(tree: &mut Tree, id: NodeId, left: f32, top: f32) -> Result<(), Error> {
        tree.set_position(id, true)?;
        tree.set_inset(
            id,
            Inset {
                left: Some(left),
                top: Some(top),
                right: None,
                bottom: None,
            },
        )
    }

    fn subtree_slop_count(tree: &Tree, id: NodeId) -> Result<u32, Error> {
        Ok(tree.node(id)?.topo().subtree_hit_slop)
    }

    fn assert_subtree_hit_slop_invariants(tree: &Tree) {
        fn verify_node(tree: &Tree, id: NodeId) -> u32 {
            let Some(node) = tree.get(id) else {
                panic!("missing live child {id:?}");
            };
            let mut sum = u32::from(tree.interaction.hit_slop.contains_key(&id));
            let mut child = node.first_child();
            while let Some(c) = child {
                sum += verify_node(tree, c);
                child = tree.get(c).and_then(|n| n.next());
            }
            assert_eq!(
                node.topo().subtree_hit_slop,
                sum,
                "subtree_hit_slop mismatch on {id:?}"
            );
            sum
        }
        for slot in 1..tree.store.nodes.topo.len() {
            if !tree.store.nodes.topo[slot].is_live() {
                continue;
            }
            if let Some(idx) = SlotIdx::try_from_index(crate::cast::u32_from_usize(slot)) {
                let id = tree.store.nodes.id_of(idx);
                if tree.get(id).is_some_and(|node| node.parent().is_none()) {
                    let _ = verify_node(tree, id);
                }
            }
        }
    }

    fn assert_grid_matches_reference(tree: &Tree, width: usize, height: usize, step: usize) {
        assert_subtree_hit_slop_invariants(tree);
        let mut pruned = HitPath::default();
        let mut reference = HitPath::default();
        for y in (0..=height).step_by(step) {
            for x in (0..=width).step_by(step) {
                let fx = x as f32 + 0.5;
                let fy = y as f32 + 0.5;
                tree.hit_path(fx, fy, &mut pruned);
                tree.hit_path_with::<false>(fx, fy, &mut reference);
                assert_eq!(
                    pruned.entries(),
                    reference.entries(),
                    "hit_path mismatch at ({fx}, {fy})"
                );
            }
        }
    }

    #[test]
    fn reconcile_replace_with_single_slop_node_never_underflows() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::new());
        let root = tree.column(0.0)?;
        let parent = tree.column(0.0)?;
        tree.set_size(parent, 100.0, 100.0)?;
        let slop_child = pressable_box(&mut tree, 20.0, 20.0)?;
        tree.set_hit_slop(slop_child, [10.0; 4])?;
        let replacement = pressable_box(&mut tree, 20.0, 20.0)?;

        tree.add_child(root, parent)?;
        tree.add_child(parent, slop_child)?;
        tree.layout()?;
        assert_subtree_hit_slop_invariants(&tree);
        assert_eq!(subtree_slop_count(&tree, root)?, 1);

        // Replace `slop_child` with `replacement`: must decrement by 1 without underflow.
        tree.reconcile_range(parent, &[slop_child], &[replacement], None)?;
        tree.layout()?;
        assert_subtree_hit_slop_invariants(&tree);
        assert_eq!(subtree_slop_count(&tree, root)?, 0);
        assert_grid_matches_reference(&tree, 120, 120, 5);

        // Re-attaching a slop subtree via `reconcile_range` `Replace` must restore the ancestor count.
        let slop_subtree = tree.column(0.0)?;
        let deep_slop = pressable_box(&mut tree, 16.0, 16.0)?;
        tree.set_hit_slop(deep_slop, [8.0; 4])?;
        tree.add_child(slop_subtree, deep_slop)?;
        tree.reconcile_range(parent, &[replacement], &[slop_subtree], None)?;
        tree.layout()?;
        assert_subtree_hit_slop_invariants(&tree);
        assert_eq!(subtree_slop_count(&tree, root)?, 1);
        assert_eq!(subtree_slop_count(&tree, slop_subtree)?, 1);
        assert_grid_matches_reference(&tree, 120, 120, 5);

        // Detaching `parent` leaves `hit_slop` non-empty globally while root count == 0.
        tree.remove(root, parent)?;
        tree.layout()?;
        assert_eq!(subtree_slop_count(&tree, root)?, 0);
        assert!(!tree.interaction.hit_slop.is_empty());
        assert_grid_matches_reference(&tree, 120, 120, 10);
        Ok(())
    }

    #[test]
    fn pruned_hit_path_matches_unpruned_reference_across_mutations() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::new());
        let root = tree.stack()?;
        tree.set_size(root, 200.0, 200.0)?;
        tree.node_mut(root)?
            .set_pointer_events(PointerEvents::BoxNone);

        // Branch A: clipped scroll container holding a slop child.
        let clipped = tree.scroll_with(ScrollAxis::Vertical)?;
        tree.set_size(clipped, 80.0, 80.0)?;
        place_at(&mut tree, clipped, 0.0, 0.0)?;
        let clip_btn = pressable_box(&mut tree, 40.0, 40.0)?;
        tree.set_hit_slop(clip_btn, [15.0; 4])?;
        tree.add_child(clipped, clip_btn)?;

        // Branch B & C: overlapping z-index siblings testing occlusion and expanded.contains(direct).
        let base_press = pressable_box(&mut tree, 100.0, 100.0)?;
        place_at(&mut tree, base_press, 40.0, 40.0)?;

        let high_z_slop = pressable_box(&mut tree, 30.0, 30.0)?;
        place_at(&mut tree, high_z_slop, 50.0, 10.0)?;
        tree.set_hit_slop(high_z_slop, [25.0; 4])?;
        tree.set_class_str(high_z_slop, "z-10")?;

        let occluder_no_slop = pressable_box(&mut tree, 30.0, 30.0)?;
        place_at(&mut tree, occluder_no_slop, 45.0, 45.0)?;
        tree.set_class_str(occluder_no_slop, "z-20")?;

        // Branch D: container with list_child_order and PointerEvents::Opaque / None.
        let list_parent = tree.stack()?;
        tree.set_size(list_parent, 80.0, 80.0)?;
        place_at(&mut tree, list_parent, 110.0, 110.0)?;
        let list_a = pressable_box(&mut tree, 30.0, 30.0)?;
        tree.set_hit_slop(list_a, [12.0; 4])?;
        let list_b = pressable_box(&mut tree, 30.0, 30.0)?;
        tree.node_mut(list_b)?
            .set_pointer_events(PointerEvents::Opaque);
        let skipped = pressable_box(&mut tree, 30.0, 30.0)?;
        tree.node_mut(skipped)?
            .set_pointer_events(PointerEvents::None);
        tree.set_hit_slop(skipped, [20.0; 4])?;
        tree.add_child(list_parent, list_a)?;
        tree.add_child(list_parent, list_b)?;
        tree.add_child(list_parent, skipped)?;
        tree.set_list_child_order(list_parent, vec![list_b, list_a, skipped]);

        // Attach children and include a BoxOnly parent holding a slop descendant.
        let box_only = pressable_box(&mut tree, 40.0, 40.0)?;
        place_at(&mut tree, box_only, 10.0, 130.0)?;
        tree.node_mut(box_only)?
            .set_pointer_events(PointerEvents::BoxOnly);
        let hidden_slop = pressable_box(&mut tree, 10.0, 10.0)?;
        tree.set_hit_slop(hidden_slop, [10.0; 4])?;
        tree.add_child(box_only, hidden_slop)?;

        tree.add_child(root, clipped)?;
        tree.add_child(root, base_press)?;
        tree.add_child(root, high_z_slop)?;
        tree.add_child(root, occluder_no_slop)?;
        tree.add_child(root, list_parent)?;
        tree.add_child(root, box_only)?;
        tree.layout()?;
        assert_grid_matches_reference(&tree, 200, 200, 5);

        // Order swap under root via reconcile_range.
        tree.reconcile_range(
            root,
            &[
                clipped,
                base_press,
                high_z_slop,
                occluder_no_slop,
                list_parent,
                box_only,
            ],
            &[
                box_only,
                list_parent,
                occluder_no_slop,
                high_z_slop,
                base_press,
                clipped,
            ],
            None,
        )?;
        tree.layout()?;
        assert_grid_matches_reference(&tree, 200, 200, 5);

        // Cross-parent move via reconcile_range (triggers RangePlan::Fallback).
        tree.reconcile_range(clipped, &[clip_btn], &[clip_btn, list_a], None)?;
        tree.set_list_child_order(list_parent, vec![list_b, skipped]);
        tree.layout()?;
        assert_grid_matches_reference(&tree, 200, 200, 5);

        // Toggle hit_slop off and back on.
        tree.set_hit_slop(high_z_slop, [0.0; 4])?;
        assert_grid_matches_reference(&tree, 200, 200, 5);
        tree.set_hit_slop(high_z_slop, [18.0, 18.0, 18.0, 18.0])?;
        assert_grid_matches_reference(&tree, 200, 200, 5);

        Ok(())
    }

    #[test]
    fn clip_path_shapes_prune_hit_testing() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::new());
        let root = pressable_box(&mut tree, 200.0, 200.0)?;

        // Circle clip centered at (50, 50), radius 40 in a 100x100 box.
        let circle_box = pressable_box(&mut tree, 100.0, 100.0)?;
        tree.set_inline_style(
            circle_box,
            Some(
                style::StylePatch::parse([(
                    "clipPath",
                    style::StyleValue::Str("circle(40px at 50px 50px)"),
                )])
                .unwrap(),
            ),
        )?;
        tree.add_child(root, circle_box)?;

        // Triangle polygon clip placed at (100, 0).
        let poly_box = pressable_box(&mut tree, 100.0, 100.0)?;
        place_at(&mut tree, poly_box, 100.0, 0.0)?;
        tree.set_inline_style(
            poly_box,
            Some(
                style::StylePatch::parse([(
                    "clipPath",
                    style::StyleValue::Str("polygon(50% 0%, 100% 100%, 0% 100%)"),
                )])
                .unwrap(),
            ),
        )?;
        tree.add_child(root, poly_box)?;
        tree.layout()?;

        // Inside circle (50, 50) hits circle_box; corner (5, 5) misses to root.
        assert_eq!(tree.hit_root(50.0, 50.0), Some(circle_box));
        assert_eq!(tree.hit_root(5.0, 5.0), Some(root));

        // Inside triangle center (150, 75) hits poly_box; top-left (105, 5) misses to root.
        assert_eq!(tree.hit_root(150.0, 75.0), Some(poly_box));
        assert_eq!(tree.hit_root(105.0, 5.0), Some(root));

        Ok(())
    }

    #[test]
    fn clip_path_inset_patch_updates_layer_in_place() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::new());
        let root = tree.view()?;
        tree.set_size(root, 100.0, 100.0)?;
        tree.set_inline_style(
            root,
            Some(
                style::StylePatch::parse([(
                    "clipPath",
                    style::StyleValue::Str("inset(10px round 8px)"),
                )])
                .unwrap(),
            ),
        )?;
        tree.layout()?;
        tree.record_layers()?;
        let _ = tree.take_scene_delta();

        tree.set_inline_style(
            root,
            Some(
                style::StylePatch::parse([(
                    "clipPath",
                    style::StyleValue::Str("inset(20px round 4px)"),
                )])
                .unwrap(),
            ),
        )?;
        tree.record_layers()?;
        let delta = tree.take_scene_delta().expect("expected LayerValues delta");
        assert!(matches!(
            delta.changes,
            crate::scene::SceneChanges::LayerValues
        ));
        let clipped = tree.layer_tree();
        assert!(clipped.layers.iter().any(|layer| matches!(
            layer.kind,
            crate::scene::LayerKind::ClipPath {
                bounds: [20.0, 20.0, 60.0, 60.0],
                ..
            }
        )));
        Ok(())
    }

    #[test]
    fn transform_matrix_homography_and_backface_cull() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::new());
        let root = pressable_box(&mut tree, 200.0, 200.0)?;

        // Flip card rotated 180deg around Y: front face with backfaceVisibility: "hidden" is culled;
        // back face nested inside rotated another 180deg faces the viewer and is hit!
        let card = tree.stack()?;
        tree.set_size(card, 100.0, 100.0)?;
        place_at(&mut tree, card, 50.0, 50.0)?;
        tree.set_inline_style(
            card,
            Some(
                style::StylePatch::parse([(
                    "transform",
                    style::StyleValue::Str("rotateY(180deg)"),
                )])
                .unwrap(),
            ),
        )?;

        let front = pressable_box(&mut tree, 100.0, 100.0)?;
        tree.set_inline_style(
            front,
            Some(
                style::StylePatch::parse([(
                    "backfaceVisibility",
                    style::StyleValue::Str("hidden"),
                )])
                .unwrap(),
            ),
        )?;
        let back = pressable_box(&mut tree, 100.0, 100.0)?;
        tree.set_inline_style(
            back,
            Some(
                style::StylePatch::parse([
                    ("transform", style::StyleValue::Str("rotateY(180deg)")),
                    ("backfaceVisibility", style::StyleValue::Str("hidden")),
                ])
                .unwrap(),
            ),
        )?;
        tree.add_child(card, front)?;
        tree.add_child(card, back)?;
        tree.add_child(root, card)?;

        // SkewX(45deg) box at (0, 0) size (40, 40) centered at (20, 20): bottom shifts +20 in x.
        let skew_box = pressable_box(&mut tree, 40.0, 40.0)?;
        tree.set_inline_style(
            skew_box,
            Some(
                style::StylePatch::parse([("transform", style::StyleValue::Str("skewX(45deg)"))])
                    .unwrap(),
            ),
        )?;
        tree.add_child(root, skew_box)?;

        tree.layout()?;
        // Hit inside flipped card hits `back`, NOT `front` (culled).
        assert_eq!(tree.hit_root(100.0, 100.0), Some(back));
        // Inside skewed bottom corner (55, 38) hits `skew_box`!
        assert_eq!(tree.hit_root(55.0, 38.0), Some(skew_box));
        Ok(())
    }
}

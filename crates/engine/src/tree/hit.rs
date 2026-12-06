//! Hit testing.
//!
//! Scroll and transform steps follow the same order as the painted layer tree.

use super::node::TransformGeom;
use super::{NodeId, Tree};
use crate::motion::{OverscrollMode, ScrollAccept, ScrollAxis};

const SCALE_EPSILON: f32 = 1.0e-4;

enum PaintStep {
    Transform(TransformGeom),
    Scroll(f32, f32),
}

/// Steps are collected from the target towards the root.
struct AncestorPaint {
    steps: Vec<PaintStep>,
}

impl AncestorPaint {
    fn scene_to_layout(&self, mut x: f32, mut y: f32) -> Option<(f32, f32)> {
        for step in self.steps.iter().rev() {
            match step {
                PaintStep::Scroll(sx, sy) => {
                    x += sx;
                    y += sy;
                }
                PaintStep::Transform(geom) => {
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
        let policy = node.pointer_events;
        if policy == PointerEvents::None
            || node
                .paint_flags
                .contains(super::node::PaintFlags::CULL_PAINT)
            || node.layout_flags.intersects(
                super::node::LayoutFlags::HIDDEN
                    | super::node::LayoutFlags::INLINE_HIDDEN
                    | super::node::LayoutFlags::LIST_SPARE,
            )
            || self.effective_transform(id).is_some_and(|geom| {
                geom.scale_x.abs() < SCALE_EPSILON || geom.scale_y.abs() < SCALE_EPSILON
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
                    || self.cursors.contains_key(&id)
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
        if edges == [0.0; 4] {
            self.hit_slop.remove(&id);
        } else {
            self.hit_slop.insert(id, edges);
        }
        self.arena.hit_dirty = true;
        Ok(())
    }

    /// True when the scene point lies in `id`'s own box, including a transform's
    /// scene bounds. Does not walk the rest of the tree.
    pub(super) fn point_hits_node(&self, id: NodeId, scene_x: f32, scene_y: f32) -> bool {
        if self.hit_slop.contains_key(&id) {
            let mut path = crate::input::HitPath::default();
            self.hit_path(scene_x, scene_y, &mut path);
            return path.contains(id);
        }
        let Some((transformed, shaped, w, h, radius, corners, scale_x, scale_y)) =
            self.get(id).map(|node| {
                let geom = self
                    .effective_transform(id)
                    .unwrap_or_else(|| node.transform());
                (
                    !geom.is_identity(),
                    radius_shapes_hit(node),
                    node.w,
                    node.h,
                    node.corner_radius(),
                    node.corners(),
                    geom.scale_x,
                    geom.scale_y,
                )
            })
        else {
            return false;
        };
        if transformed {
            return scale_x.abs() >= SCALE_EPSILON
                && scale_y.abs() >= SCALE_EPSILON
                && self.transformed_box_contains(id, scene_x, scene_y);
        }
        let Some((x, y)) = self.scene_to_layout(id, scene_x, scene_y) else {
            return false;
        };
        let Ok((bx, by)) = self.layout_point(id) else {
            return false;
        };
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
        out.clear();
        let (origin_x, origin_y) = self.origin;
        if let Some(root) = self.root {
            let query = HitQuery { x, y };
            let direct = self.hit(root, query, origin_x, origin_y, false, out);
            if !self.hit_slop.is_empty() {
                let mut expanded = crate::input::HitPath::default();
                if let Some(leaf) = self.hit(root, query, origin_x, origin_y, true, &mut expanded)
                    && direct.is_none_or(|id| id != leaf && expanded.contains(id))
                {
                    *out = expanded;
                }
            }
        }
    }

    /// Returns a new cursor only when the pointer's resolved shape changes.
    pub fn take_cursor(&mut self) -> Option<style::Cursor> {
        if self.arena.hit_dirty {
            let gestures = self.refresh_hover();
            self.arena.pending.extend(gestures);
        }
        let next = self
            .arena
            .hover_path
            .entries()
            .iter()
            .rev()
            .find_map(|entry| self.cursors.get(&entry.id).copied())
            .unwrap_or(style::Cursor::Default);
        if next == self.cursor_sent {
            return None;
        }
        self.cursor_sent = next;
        Some(next)
    }

    pub(super) fn hit_root(&self, x: f32, y: f32) -> Option<NodeId> {
        let mut path = crate::input::HitPath::default();
        self.hit_path(x, y, &mut path);
        path.leaf()
    }

    fn hit(
        &self,
        id: NodeId,
        query: HitQuery,
        parent_x: f32,
        parent_y: f32,
        allow_slop: bool,
        path: &mut crate::input::HitPath,
    ) -> Option<NodeId> {
        let node = self.get(id)?;
        let policy = self.node_hit_policy(id);
        if matches!(policy, SubtreeHitPolicy::SkipSubtree) {
            return None;
        }
        let abs_x = parent_x + node.x;
        let abs_y = parent_y + node.y;
        let mut child_query = query;
        if let Some(geom) = self
            .effective_transform(id)
            .filter(|geom| !geom.is_identity())
        {
            let geom = geom.placed(abs_x, abs_y, node.w, node.h);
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
        let (x, y) = (child_query.x, child_query.y);
        let inside = node.w > 0.0
            && node.h > 0.0
            && x >= abs_x
            && y >= abs_y
            && x < abs_x + node.w
            && y < abs_y + node.h
            && (!radius_shapes_hit(node)
                || node.corners().map_or_else(
                    || rounded_contains(abs_x, abs_y, node.w, node.h, node.corner_radius(), x, y),
                    |shape| shape.contains([node.w, node.h], [x - abs_x, y - abs_y]),
                ));
        if !inside && (node.is_scroll() || node.paint_flags.contains(super::node::PaintFlags::CLIP))
        {
            return None;
        }
        let expanded = allow_slop
            && node.w > 0.0
            && node.h > 0.0
            && self
                .hit_slop
                .get(&id)
                .is_some_and(|[top, right, bottom, left]| {
                    x >= abs_x - left
                        && y >= abs_y - top
                        && x < abs_x + node.w + right
                        && y < abs_y + node.h + bottom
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
                if let Some(hit) = self.hit(current, child_query, abs_x, abs_y, allow_slop, path) {
                    return Some(hit);
                }
            }
        } else if let Some(order) = self.list_child_order.get(&id) {
            for &child in order.iter().rev() {
                if let Some(hit) = self.hit(child, child_query, abs_x, abs_y, allow_slop, path) {
                    return Some(hit);
                }
            }
        } else {
            let mut child = node.last_child;
            while let Some(current) = child {
                let prev = self.get(current)?.prev;
                if let Some(hit) = self.hit(current, child_query, abs_x, abs_y, allow_slop, path) {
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
        if node.layout_flags.intersects(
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
                .layout_flags
                .contains(super::node::LayoutFlags::LIST_SPARE)
                || node
                    .paint_flags
                    .contains(super::node::PaintFlags::CULL_PAINT)
            {
                return None;
            }
            ancestor = node.parent;
        }
        let (x, y) = self
            .ancestor_paint(id, true)?
            .scene_to_layout(scene_x, scene_y)?;
        let (origin_x, origin_y) = self.layout_point(id).ok()?;
        Some((x - origin_x - node.content_x, y - origin_y - node.content_y))
    }

    pub fn pointer_local(&self, id: NodeId, x: f32, y: f32) -> Option<(f32, f32)> {
        let node = self.get(id)?;
        let (cx, cy) = self.canvas_local(id, x, y)?;
        Some((cx + node.content_x, cy + node.content_y))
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
                steps.push(PaintStep::Transform(geom.placed(x, y, node.w, node.h)));
            }
            current = node.parent;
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
        let (w, h) = (node.w, node.h);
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
            current = node.parent;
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
                .layout_flags
                .contains(super::node::LayoutFlags::LIST_SPARE)
            {
                rect.w = 0.0;
                rect.h = 0.0;
                return Ok(rect);
            }
            if ancestor != id
                && (node.is_scroll() || node.paint_flags.contains(super::node::PaintFlags::CLIP))
            {
                let clip = self.scene_rect(ancestor)?;
                let right = (rect.x + rect.w).min(clip.x + clip.w);
                let bottom = (rect.y + rect.h).min(clip.y + clip.h);
                rect.x = rect.x.max(clip.x);
                rect.y = rect.y.max(clip.y);
                rect.w = (right - rect.x).max(0.0);
                rect.h = (bottom - rect.y).max(0.0);
            }
            current = node.parent;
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
            id = node.parent?;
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
            let Some(parent) = node.parent else {
                break;
            };
            id = parent;
        }
        lock_at_edge.then_some(edge).flatten()
    }

    fn scroll_held_by_other(&self, id: NodeId, pointer: Option<crate::input::PointerId>) -> bool {
        crate::input::gesture::scroll_locked_by_other(&self.arena.scroll_locks, id, pointer)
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
        let mut child = node.first_child;
        while let Some(current) = child {
            let next = self.get(current)?.next;
            let child_node = self.get(current)?;
            width = width.max(child_node.w);
            height = height.max(child_node.h);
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
            id = node.parent?;
        }
    }

    pub(super) fn inside_scope(&self, id: NodeId) -> bool {
        let Some(scope) = self.scopes.last().copied() else {
            return true;
        };
        id == scope || self.contains(scope, id)
    }

    pub(super) fn region_of(&self, mut id: NodeId) -> Option<NodeId> {
        loop {
            let node = self.get(id)?;
            if node.pointer_events != super::PointerEvents::BoxNone
                && (node.accepts_press() || self.has_pointer_style(id, super::NodeState::ACTIVE))
            {
                return Some(id);
            }
            id = node.parent?;
        }
    }

    pub(super) fn contains(&self, target: NodeId, mut hit: NodeId) -> bool {
        loop {
            if hit == target {
                return true;
            }
            let Some(node) = self.get(hit) else {
                return false;
            };
            let Some(parent) = node.parent else {
                return false;
            };
            hit = parent;
        }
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

fn radius_shapes_hit(node: &super::node::Node) -> bool {
    node.paint_flags.contains(super::node::PaintFlags::CLIP)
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

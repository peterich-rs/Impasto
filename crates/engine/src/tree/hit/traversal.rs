use super::HitCtx;
use super::math::{
    AncestorPaint, HitQuery, PaintStep, SCALE_EPSILON, SubtreeHitPolicy, inverse_transform,
    matrix4_flips_orientation, point_in_clip_shape, radius_shapes_hit, rounded_contains,
    unproject_point_4x4,
};
use crate::tree::{NodeId, PointerEvents};

impl HitCtx<'_> {
    pub(super) fn node_hit_policy(&self, id: NodeId) -> SubtreeHitPolicy {
        let Some(node) = self.tree.get(id) else {
            return SubtreeHitPolicy::SkipSubtree;
        };
        let policy = node.pointer_events();
        if policy == PointerEvents::None
            || node
                .paint_flags()
                .contains(crate::tree::node::PaintFlags::CULL_PAINT)
            || node.layout_flags().intersects(
                crate::tree::node::LayoutFlags::HIDDEN
                    | crate::tree::node::LayoutFlags::INLINE_HIDDEN
                    | crate::tree::node::LayoutFlags::LIST_SPARE,
            )
            || self.tree.effective_transform(id).is_some_and(|geom| {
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
                    || self.tree.interaction.cursors.contains_key(&id)
                    || self.tree.has_pointer_style(
                        id,
                        crate::tree::NodeState::HOVERED | crate::tree::NodeState::ACTIVE,
                    )),
        )
    }

    /// True when the scene point lies in `id`'s own box, including a transform's
    /// scene bounds. Does not walk the rest of the tree.
    pub(super) fn point_hits_node(&self, id: NodeId, scene_x: f32, scene_y: f32) -> bool {
        if self.tree.interaction.hit_slop.contains_key(&id) {
            let mut path = crate::input::HitPath::default();
            self.hit_path(scene_x, scene_y, &mut path);
            return path.contains(id);
        }
        let Some((transformed, shaped, w, h, radius, corners, scale_x, scale_y, parent)) =
            self.tree.get(id).map(|node| {
                let geom = self
                    .tree
                    .effective_transform(id)
                    .unwrap_or_else(|| node.transform());
                (
                    !geom.is_identity(),
                    radius_shapes_hit(node),
                    node.w(),
                    node.h(),
                    node.corner_radius(),
                    node.corners(),
                    geom.scale_x,
                    geom.scale_y,
                    node.parent(),
                )
            })
        else {
            return false;
        };
        if transformed && (scale_x.abs() < SCALE_EPSILON || scale_y.abs() < SCALE_EPSILON) {
            return false;
        }
        let Some((x, y)) = self
            .ancestor_paint(id, transformed)
            .and_then(|paint| paint.scene_to_layout(scene_x, scene_y))
        else {
            return false;
        };
        let Ok((bx, by)) = self.tree.layout_point(id) else {
            return false;
        };
        if let Some(shape) = self.tree.get(id).and_then(|node| node.clip_shape())
            && !point_in_clip_shape(shape, bx, by, w, h, x, y)
        {
            return false;
        }
        if x < bx || y < by || x >= bx + w || y >= by + h {
            return false;
        }
        let hit_self = !shaped
            || corners.map_or_else(
                || rounded_contains(bx, by, w, h, radius, x, y),
                |shape| shape.contains([w, h], [x - bx, y - by]),
            );
        if !hit_self {
            return false;
        }
        let mut cursor = parent;
        while let Some(ancestor_id) = cursor {
            let Some(ancestor) = self.tree.get(ancestor_id) else {
                return false;
            };
            let clips = ancestor.is_scroll()
                || ancestor
                    .paint_flags()
                    .contains(crate::tree::node::PaintFlags::CLIP);
            let has_shape = ancestor.clip_shape().is_some();
            if clips || has_shape {
                let anc_transformed = self
                    .tree
                    .effective_transform(ancestor_id)
                    .is_some_and(|g| !g.is_identity());
                let Some((ax, ay)) = self
                    .ancestor_paint(ancestor_id, anc_transformed)
                    .and_then(|paint| paint.scene_to_layout(scene_x, scene_y))
                else {
                    return false;
                };
                let Ok((abx, aby)) = self.tree.layout_point(ancestor_id) else {
                    return false;
                };
                let (aw, ah) = (ancestor.w(), ancestor.h());
                if let Some(shape) = ancestor.clip_shape()
                    && !point_in_clip_shape(shape, abx, aby, aw, ah, ax, ay)
                {
                    return false;
                }
                if clips {
                    if ax < abx || ay < aby || ax >= abx + aw || ay >= aby + ah {
                        return false;
                    }
                    if radius_shapes_hit(ancestor) {
                        let inside_round = ancestor.corners().map_or_else(
                            || rounded_contains(abx, aby, aw, ah, ancestor.corner_radius(), ax, ay),
                            |shape| shape.contains([aw, ah], [ax - abx, ay - aby]),
                        );
                        if !inside_round {
                            return false;
                        }
                    }
                }
            }
            cursor = ancestor.parent();
        }
        true
    }

    /// Fills `out` from the root to the leaf under the scene point. The buffer is cleared first.
    pub(super) fn hit_path(&self, x: f32, y: f32, out: &mut crate::input::HitPath) {
        self.hit_path_with::<true>(x, y, out);
    }

    pub(super) fn hit_path_with<const PRUNE: bool>(
        &self,
        x: f32,
        y: f32,
        out: &mut crate::input::HitPath,
    ) {
        out.clear();
        let (origin_x, origin_y) = self.tree.viewport.origin();
        if let Some(root) = self.tree.store.root {
            let query = HitQuery { x, y };
            let direct = self.hit::<PRUNE>(root, query, origin_x, origin_y, false, out);
            let try_slop = if PRUNE {
                self.tree
                    .get(root)
                    .is_some_and(|node| node.topo().subtree_hit_slop > 0)
            } else {
                !self.tree.interaction.hit_slop.is_empty()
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
        let node = self.tree.get(id)?;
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
            .tree
            .effective_transform(id)
            .filter(|geom| !geom.is_identity())
        {
            let parent_perspective = node.parent().and_then(|pid| {
                let parent = self.tree.get(pid)?;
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
        let expanded =
            allow_slop
                && node.w() > 0.0
                && node.h() > 0.0
                && self.tree.interaction.hit_slop.get(&id).is_some_and(
                    |[top, right, bottom, left]| {
                        x >= abs_x - left
                            && y >= abs_y - top
                            && x < abs_x + node.w() + right
                            && y < abs_y + node.h() + bottom
                    },
                );
        let clipped = node.is_scroll()
            || node
                .paint_flags()
                .contains(crate::tree::node::PaintFlags::CLIP);
        if !inside && clipped {
            if !expanded
                || matches!(
                    policy,
                    SubtreeHitPolicy::SkipSubtree | SubtreeHitPolicy::SelfAndChildren(false)
                )
            {
                return None;
            }
            path.push(crate::input::HitEntry {
                id,
                x: x - abs_x,
                y: y - abs_y,
            });
            return Some(id);
        }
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
        if let Some(list) = self.tree.ordered_children(id, true) {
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
        } else if let Some(order) = self.tree.store.list_child_order.get(&id) {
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
                let prev = self.tree.get(current)?.prev();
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
    pub(super) fn canvas_local(
        &self,
        id: NodeId,
        scene_x: f32,
        scene_y: f32,
    ) -> Option<(f32, f32)> {
        let node = self.tree.get(id)?;
        if node.layout_flags().intersects(
            crate::tree::node::LayoutFlags::HIDDEN
                | crate::tree::node::LayoutFlags::INLINE_HIDDEN
                | crate::tree::node::LayoutFlags::LIST_SPARE,
        ) {
            return None;
        }
        let mut ancestor = Some(id);
        while let Some(id) = ancestor {
            let node = self.tree.get(id)?;
            if node
                .layout_flags()
                .contains(crate::tree::node::LayoutFlags::LIST_SPARE)
                || node
                    .paint_flags()
                    .contains(crate::tree::node::PaintFlags::CULL_PAINT)
            {
                return None;
            }
            ancestor = node.parent();
        }
        let (x, y) = self
            .ancestor_paint(id, true)?
            .scene_to_layout(scene_x, scene_y)?;
        let (origin_x, origin_y) = self.tree.layout_point(id).ok()?;
        Some((
            x - origin_x - node.content_x(),
            y - origin_y - node.content_y(),
        ))
    }

    pub(super) fn pointer_local(&self, id: NodeId, x: f32, y: f32) -> Option<(f32, f32)> {
        let node = self.tree.get(id)?;
        let (cx, cy) = self.canvas_local(id, x, y)?;
        Some((cx + node.content_x(), cy + node.content_y()))
    }

    fn ancestor_paint(&self, id: NodeId, include_self: bool) -> Option<AncestorPaint> {
        let mut steps = Vec::new();
        let mut current = Some(id);
        while let Some(node_id) = current {
            let node = self.tree.get(node_id)?;
            if node_id != id && node.is_scroll() {
                let (x, y) = node.scroll_paint();
                if x != 0.0 || y != 0.0 {
                    steps.push(PaintStep::Scroll(x, y));
                }
            }
            if (node_id != id || include_self)
                && let Some(geom) = self
                    .tree
                    .effective_transform(node_id)
                    .filter(|geom| !geom.is_identity())
            {
                let (x, y) = self.tree.layout_point(node_id).ok()?;
                let parent_perspective = node.parent().and_then(|pid| {
                    let parent = self.tree.get(pid)?;
                    let d = parent.transform_geom()?.child_perspective?;
                    let (px, py) = self.tree.layout_point(pid).ok()?;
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
    pub(super) fn scene_rect(&self, id: NodeId) -> Result<crate::tree::Rect, crate::Error> {
        let node = self.tree.node(id)?;
        let (bx, by) = self.tree.layout_point(id)?;
        let (w, h) = (node.w(), node.h());
        let mut scroll_x = 0.0;
        let mut scroll_y = 0.0;
        let mut current = Some(id);
        while let Some(ancestor) = current {
            let node = self.tree.node(ancestor)?;
            if self
                .tree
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
            return Ok(crate::tree::Rect {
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
            return self.tree.rect(id);
        };
        for (x, y) in corners {
            let (sx, sy) = paint.layout_to_scene(x, y);
            min_x = min_x.min(sx);
            min_y = min_y.min(sy);
            max_x = max_x.max(sx);
            max_y = max_y.max(sy);
        }
        Ok(crate::tree::Rect {
            x: min_x,
            y: min_y,
            w: (max_x - min_x).max(0.0),
            h: (max_y - min_y).max(0.0),
        })
    }

    /// The visible part of a projected scene box after ancestor viewport clips.
    pub(super) fn visible_scene_rect(&self, id: NodeId) -> Result<crate::tree::Rect, crate::Error> {
        let mut rect = self.scene_rect(id)?;
        let mut current = Some(id);
        while let Some(ancestor) = current {
            let node = self.tree.node(ancestor)?;
            if node
                .layout_flags()
                .contains(crate::tree::node::LayoutFlags::LIST_SPARE)
            {
                rect.w = 0.0;
                rect.h = 0.0;
                return Ok(rect);
            }
            if ancestor != id
                && (node.is_scroll()
                    || node
                        .paint_flags()
                        .contains(crate::tree::node::PaintFlags::CLIP))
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
}

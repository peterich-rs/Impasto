//! Scroll offset, overscroll, fling, and snap.

use std::collections::{BTreeMap, HashMap};

use super::layout::{finite_number, nearest_offset, rubber_band};
use super::node::{Kind, LayoutFlags, NodeMut, PaintFlags};
use super::{Gesture, MotionOrigin, NodeId, Tree};
use crate::Error;
use crate::motion::Band;

pub(super) struct ActiveMotion {
    pub(super) id: crate::scene::CompositorTrackId,
    pub(super) started_ms: f64,
    pub(super) node: NodeId,
    pub(super) prop: crate::motion::AnimProp,
    pub(super) simulation: Box<dyn crate::motion::Simulation>,
    /// This spring is the snap that follows coast. Its end must not snap again.
    pub(super) snap: bool,
    pub(super) origin: MotionOrigin,
    pub(super) color_endpoints: Option<([f32; 4], [f32; 4])>,
}

/// Active motions plus a stale bit set on every mutating operation until the
/// next compositor track rebuild.
pub(super) struct MotionList {
    items: Vec<ActiveMotion>,
    tracks_stale: bool,
}

impl MotionList {
    pub(super) fn new() -> Self {
        Self {
            items: Vec::new(),
            tracks_stale: false,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    pub(super) fn tracks_stale(&self) -> bool {
        self.tracks_stale
    }

    pub(super) fn mark_tracks_fresh(&mut self) {
        self.tracks_stale = false;
    }

    pub(super) fn iter(&self) -> std::slice::Iter<'_, ActiveMotion> {
        self.items.iter()
    }

    pub(super) fn iter_mut(&mut self) -> std::slice::IterMut<'_, ActiveMotion> {
        if !self.items.is_empty() {
            self.tracks_stale = true;
        }
        self.items.iter_mut()
    }

    pub(super) fn get_mut(&mut self, index: usize) -> Option<&mut ActiveMotion> {
        let item = self.items.get_mut(index)?;
        self.tracks_stale = true;
        Some(item)
    }

    pub(super) fn push(&mut self, motion: ActiveMotion) {
        self.tracks_stale = true;
        self.items.push(motion);
    }

    pub(super) fn remove(&mut self, index: usize) -> ActiveMotion {
        self.tracks_stale = true;
        self.items.remove(index)
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&ActiveMotion) -> bool) {
        let before = self.items.len();
        self.items.retain(&mut keep);
        if self.items.len() != before {
            self.tracks_stale = true;
        }
    }

    pub(super) fn drain_where(
        &mut self,
        mut remove: impl FnMut(&ActiveMotion) -> bool,
    ) -> Vec<ActiveMotion> {
        let mut removed = Vec::new();
        let mut i = 0;
        while i < self.items.len() {
            if remove(&self.items[i]) {
                removed.push(self.items.remove(i));
            } else {
                i += 1;
            }
        }
        if !removed.is_empty() {
            self.tracks_stale = true;
        }
        removed
    }

    #[cfg(test)]
    pub(super) fn clear(&mut self) {
        if !self.items.is_empty() {
            self.items.clear();
            self.tracks_stale = true;
        }
    }

    pub(super) fn take_all(&mut self) -> Vec<ActiveMotion> {
        if !self.items.is_empty() {
            self.tracks_stale = true;
        }
        std::mem::take(&mut self.items)
    }
}

impl<'a> IntoIterator for &'a MotionList {
    type Item = &'a ActiveMotion;
    type IntoIter = std::slice::Iter<'a, ActiveMotion>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

impl<'a> IntoIterator for &'a mut MotionList {
    type Item = &'a mut ActiveMotion;
    type IntoIter = std::slice::IterMut<'a, ActiveMotion>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl std::ops::Index<usize> for MotionList {
    type Output = ActiveMotion;

    fn index(&self, index: usize) -> &Self::Output {
        &self.items[index]
    }
}

/// Active motions, scroll bindings/thresholds, list compositor windows, and scroll notices.
pub(super) struct MotionScrollEngine {
    pub(super) motions: MotionList,
    pub(super) next_motion_id: u64,
    pub(super) next_scroll_rule: u32,
    pub(super) back_progress: f32,
    pub(super) scroll_bindings:
        HashMap<NodeId, BTreeMap<u32, super::scroll_rules::NodeScrollBinding>>,
    pub(super) scroll_geometry_epoch: u64,
    pub(super) scroll_threshold_epoch: Option<(u64, u64)>,
    pub(super) scroll_thresholds: BTreeMap<u32, super::scroll_rules::ThresholdState>,
    pub(super) list_compositor_windows:
        HashMap<NodeId, Option<super::compositor_motion::ListCompositorWindow>>,
    /// Motions that terminated since the last [`Tree::take_motion_end_events`].
    pub(super) motion_ends: Vec<crate::motion::MotionEndEvent>,
    /// Last timestamp passed to [`Tree::tick_motions`]. New motions start here.
    pub(super) clock_ms: f64,
    /// Set while a sample writes a property, so that write does not rebase itself.
    pub(super) applying_motion: bool,
    /// Offset notices produced by [`Tree::tick_motions`], drained by the session.
    pub(super) scroll_notices: Vec<Gesture>,
    pub(super) scroll_paint_updates: u32,
    /// Scroll nodes whose pull threshold committed since the last take.
    pub(super) refresh_pending: Vec<NodeId>,
    /// Native `MotionGraph`, `MotionBinding`, and `MotionTimeline` engine.
    pub(super) graph_engine: super::motion_graph::MotionGraphEngine,
}

impl MotionScrollEngine {
    pub(super) fn new() -> Self {
        Self {
            motions: MotionList::new(),
            next_motion_id: 0,
            next_scroll_rule: 0,
            back_progress: 0.0,
            scroll_bindings: HashMap::new(),
            scroll_geometry_epoch: 0,
            scroll_threshold_epoch: None,
            scroll_thresholds: BTreeMap::new(),
            list_compositor_windows: HashMap::new(),
            motion_ends: Vec::new(),
            clock_ms: 0.0,
            applying_motion: false,
            scroll_notices: Vec::new(),
            scroll_paint_updates: 0,
            refresh_pending: Vec::new(),
            graph_engine: super::motion_graph::MotionGraphEngine::new(),
        }
    }

    pub(super) fn bump_scroll_geometry_epoch(&mut self) {
        self.scroll_geometry_epoch = self.scroll_geometry_epoch.wrapping_add(1);
    }

    pub(super) fn record_motion_end(
        &mut self,
        id: crate::scene::CompositorTrackId,
        node: NodeId,
        prop: crate::motion::AnimProp,
        reason: crate::motion::MotionEndReason,
    ) {
        self.motion_ends.push(crate::motion::MotionEndEvent {
            id,
            node,
            prop,
            reason,
        });
    }

    pub(super) fn remove_motions_where(
        &mut self,
        reason: crate::motion::MotionEndReason,
        remove: impl FnMut(&ActiveMotion) -> bool,
    ) {
        for removed in self.motions.drain_where(remove) {
            self.record_motion_end(removed.id, removed.node, removed.prop, reason);
        }
    }

    pub(super) fn retire_node(&mut self, id: NodeId) {
        self.remove_motions_where(crate::motion::MotionEndReason::TargetRemoved, |motion| {
            motion.node == id
        });
        self.graph_engine.retire_node(id);
    }
}

/// Offset and overscroll after [`Tree::resolve_scroll`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollSample {
    pub offset_x: f32,
    pub offset_y: f32,
    pub overscroll_x: f32,
    pub overscroll_y: f32,
}

fn resting_spring(from: f32, to: f32, stiffness: f32, damping: f32) -> crate::motion::Spring {
    crate::motion::Spring {
        x0: from,
        v0: 0.0,
        target: to,
        stiffness,
        damping,
        threshold: crate::motion::RestThreshold::SCROLL,
    }
}

impl Tree {
    pub fn take_scroll_paint_updates(&mut self) -> u32 {
        std::mem::take(&mut self.motion.scroll_paint_updates)
    }

    pub(super) fn scroll_driver_epoch(&self) -> (u64, u64) {
        (
            self.layout.geometry_epoch,
            self.motion.scroll_geometry_epoch,
        )
    }

    fn mark_scroll_paint(&mut self, id: NodeId) {
        self.motion.bump_scroll_geometry_epoch();
        self.motion.scroll_paint_updates = self.motion.scroll_paint_updates.saturating_add(1);
        self.canvas_geometry_changed();
        if !self.queue_scroll_patch(id) {
            self.scene.bump_layer_epoch();
            self.mark_paint();
        }
    }

    pub fn overscroll(&self, id: NodeId) -> Result<(f32, f32), Error> {
        let node = self.node(id)?;
        if node.kind() != Kind::Scroll {
            return Err(Error::WrongKind);
        }
        Ok(node.overscroll())
    }

    /// Unclamped desired offset matching current scroll offset plus unstretched overscroll.
    pub(super) fn unclamped_scroll_offset(&self, id: NodeId) -> (f32, f32) {
        self.unstretch_scroll(id, self.scroll_physics(id).unwrap_or_default().band)
    }

    fn unstretch_scroll(&self, id: NodeId, band: Band) -> (f32, f32) {
        let Ok(node) = self.node(id) else {
            return (0.0, 0.0);
        };
        let (ox, oy) = node.scroll_offset();
        let (sx, sy) = node.overscroll();
        (
            ox + band.unstretch(sx, node.w()),
            oy + band.unstretch(sy, node.h()),
        )
    }

    pub(super) fn resolve_wheel_drag(&mut self, id: NodeId, dx: f32, dy: f32) {
        let physics = self.scroll_physics(id).unwrap_or_default().for_trackpad();
        let (x, y) = self.unstretch_scroll(id, physics.band);
        let _ = self.resolve_scroll_with_physics(id, x + dx, y + dy, physics);
    }

    pub(super) fn has_overscroll_motion(&self, id: NodeId) -> bool {
        self.motion.motions.iter().any(|motion| {
            motion.node == id
                && matches!(
                    motion.prop,
                    crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY
                )
        })
    }

    /// Scroll paint offset in scene points. Does not run Taffy.
    ///
    /// Hit testing and `record` apply the offset. A later `layout` keeps the
    /// cached boxes when this was the only change. The value is resolved by
    /// [`Tree::resolve_scroll`]. A locked drag on this node continues from the
    /// requested position, not from the clamped offset.
    pub fn set_scroll_offset(&mut self, id: NodeId, dx: f32, dy: f32) -> Result<(), Error> {
        let _ = self.resolve_scroll(id, dx, dy)?;
        self.rebase_drag_desired(id, dx, dy);
        Ok(())
    }

    /// The only clamp. Drag, wheel, and [`Tree::set_scroll_offset`] all call this.
    ///
    /// Offset stays inside the limits. Overscroll is the stretch of whatever
    /// this call did not clamp away. Motion samples do not stretch again.
    pub fn resolve_scroll(
        &mut self,
        id: NodeId,
        desired_x: f32,
        desired_y: f32,
    ) -> Result<ScrollSample, Error> {
        let physics = self.scroll_physics(id).unwrap_or_default();
        self.resolve_scroll_with_physics(id, desired_x, desired_y, physics)
    }

    fn resolve_scroll_with_physics(
        &mut self,
        id: NodeId,
        desired_x: f32,
        desired_y: f32,
        physics: crate::motion::ScrollPhysics,
    ) -> Result<ScrollSample, Error> {
        finite_number(desired_x)?;
        finite_number(desired_y)?;
        if self.node(id)?.kind() != Kind::Scroll {
            return Err(Error::WrongKind);
        }
        let axis = self.axis_of(id);
        let (desired_x, desired_y) = axis.filter(desired_x, desired_y);
        let (max_x, max_y) = self.scroll_limits(id);
        let (ox, oy) = rubber_band(desired_x, desired_y, max_x, max_y);
        let applying = self.motion.applying_motion;
        let (view_w, view_h) = {
            let node = self.node(id)?;
            (node.w(), node.h())
        };
        let stretch = |over: f32, dimension: f32, limit: f32| -> f32 {
            if physics.accept == crate::motion::ScrollAccept::Overflow && limit <= 0.5 {
                0.0
            } else {
                physics.stretch(over, dimension)
            }
        };
        let overscroll = if applying {
            None
        } else {
            Some(axis.filter(
                stretch(desired_x - ox, view_w, max_x),
                stretch(desired_y - oy, view_h, max_y),
            ))
        };
        let wrote = {
            let mut node = self.node_mut(id)?;
            let Some(geom) = node.scroll_mut() else {
                return Err(Error::WrongKind);
            };
            let (sx, sy) = overscroll.unwrap_or((geom.overscroll_x, geom.overscroll_y));
            let same = geom.offset_x == ox
                && geom.offset_y == oy
                && geom.overscroll_x == sx
                && geom.overscroll_y == sy;
            if !same {
                geom.offset_x = ox;
                geom.offset_y = oy;
                if overscroll.is_some() {
                    geom.overscroll_x = sx;
                    geom.overscroll_y = sy;
                }
            }
            !same
        };
        if wrote {
            self.mark_scroll_paint(id);
            self.semantics.mark_scroll_changed(id);
            if !applying {
                self.rebase_scroll(id, desired_x, desired_y);
                self.motion.scroll_notices.push(Gesture::Scroll(id, ox, oy));
            }
        }
        let (sx, sy) = self.node(id)?.overscroll();
        Ok(ScrollSample {
            offset_x: ox,
            offset_y: oy,
            overscroll_x: sx,
            overscroll_y: sy,
        })
    }

    /// Writes a finger's unclamped desired offset. Ancestors on the fling chain
    /// take the remainder. What nobody takes stretches on the end of that chain.
    pub(super) fn apply_drag_desired(
        &mut self,
        id: NodeId,
        desired_x: f32,
        desired_y: f32,
    ) -> Result<ScrollSample, Error> {
        let (ox, oy) = self.scroll_offset(id)?;
        let axis = self.axis_of(id);
        let (desired_x, desired_y) = axis.filter(desired_x, desired_y);
        let (max_x, max_y) = self.scroll_limits(id);
        let (cx, cy) = rubber_band(desired_x, desired_y, max_x, max_y);
        let rem_x = desired_x - cx;
        let rem_y = desired_y - cy;
        let mut kept_x = rem_x;
        let mut kept_y = rem_y;
        if self.chain_enabled(id)
            && let Some(parent) = self.scroll_parent(id)
        {
            self.give_remainder(parent, rem_x, rem_y);
            kept_x = 0.0;
            kept_y = 0.0;
        }
        let _ = (ox, oy);
        self.resolve_scroll(id, cx + kept_x, cy + kept_y)
    }

    /// Parent chain absorbs `rem`. The node that cannot pass it further stretches.
    fn give_remainder(&mut self, id: NodeId, rem_x: f32, rem_y: f32) {
        let Ok((ox, oy)) = self.scroll_offset(id) else {
            return;
        };
        let axis = self.axis_of(id);
        let (pass_x, pass_y) = axis.filter(rem_x, rem_y);
        let (max_x, max_y) = self.scroll_limits(id);
        let (cx, cy) = rubber_band(ox + pass_x, oy + pass_y, max_x, max_y);
        let rest_x = ox + pass_x - cx;
        let rest_y = oy + pass_y - cy;
        let end = !self.chain_enabled(id) || self.scroll_parent(id).is_none();
        if !end && let Some(parent) = self.scroll_parent(id) {
            self.give_remainder(parent, rest_x, rest_y);
            let _ = self.resolve_scroll(id, cx, cy);
            return;
        }
        let _ = self.resolve_scroll(id, cx + rest_x, cy + rest_y);
    }

    pub(super) fn chained_scroll_targets(&self, id: NodeId) -> Vec<NodeId> {
        let mut targets = vec![id];
        let mut current = id;
        while self.chain_enabled(current) {
            let Some(parent) = self.scroll_parent(current) else {
                break;
            };
            targets.push(parent);
            current = parent;
        }
        targets
    }

    pub(super) fn has_pre_scroll_ancestor(&self, id: NodeId) -> bool {
        self.chained_scroll_targets(id)
            .into_iter()
            .skip(1)
            .any(|ancestor| {
                self.get(ancestor)
                    .and_then(|node| node.scroll_geom())
                    .is_some_and(|geom| {
                        matches!(geom.chain_mode, super::ScrollChainMode::PreScroll { .. })
                    })
            })
    }

    pub(super) fn overscroll_target(&self, id: NodeId) -> Option<NodeId> {
        self.chained_scroll_targets(id)
            .into_iter()
            .rev()
            .find(|&node| {
                self.overscroll(node)
                    .is_ok_and(|(x, y)| x != 0.0 || y != 0.0)
            })
    }

    pub(super) fn cancel_chained_scroll_motion(&mut self, id: NodeId) {
        for node in self.chained_scroll_targets(id) {
            self.cancel_scroll_motion(node);
        }
    }

    pub(super) fn arm_chained_overscroll_spring(&mut self, id: NodeId, vx: f32, vy: f32) {
        for node in self.chained_scroll_targets(id) {
            self.arm_overscroll_spring(node, vx, vy);
            self.sync_scroll_phase(node);
        }
    }

    pub(super) fn arm_chained_wheel_return(&mut self, id: NodeId, vx: f32, vy: f32) {
        for node in self.chained_scroll_targets(id) {
            if !self.has_overscroll_motion(node) {
                self.arm_wheel_return(node, vx, vy);
            }
            self.sync_scroll_phase(node);
        }
    }

    /// 4-phase incremental delta distribution across nested scroll containers:
    /// 1) PreScroll ancestors consume forward deltas up to `[min, max]`,
    /// 2) `id` consumes remaining delta inside `[0, limits]`,
    /// 3) chained ancestors consume remaining delta inside `[min, limits]`,
    /// 4) only the final receiver enters overscroll.
    pub fn apply_chained_delta(
        &mut self,
        id: NodeId,
        dx: f32,
        dy: f32,
    ) -> Result<ScrollSample, Error> {
        finite_number(dx)?;
        finite_number(dy)?;
        if self.node(id)?.kind() != Kind::Scroll {
            return Err(Error::WrongKind);
        }
        let chain = self.chained_scroll_targets(id);
        let chain_ancestors = &chain[1..];
        let mut rem_x = dx;
        let mut rem_y = dy;
        let mut overscroll_receiver = chain_ancestors.last().copied().unwrap_or(id);

        // Phase 1: PreScroll ancestors (outermost -> innermost) consume positive delta up to max.
        for &anc in chain_ancestors.iter().rev() {
            let Ok(node) = self.node(anc) else {
                continue;
            };
            let Some(geom) = node.scroll_geom() else {
                continue;
            };
            let super::ScrollChainMode::PreScroll {
                min: _,
                max,
                axis: mode_axis,
            } = geom.chain_mode
            else {
                continue;
            };
            let anc_axis = geom.axis;
            let (ax, ay) = (geom.offset_x, geom.offset_y);
            let (amax_x, amax_y) = self.scroll_limits(anc);
            let mut nx = ax;
            let mut ny = ay;
            if rem_x > 0.0 && mode_axis.allows_x() && anc_axis.allows_x() {
                let cap = amax_x.min(max).max(0.0);
                let take = rem_x.min((cap - ax).max(0.0));
                if take > 0.0 {
                    nx = ax + take;
                    rem_x -= take;
                }
            }
            if rem_y > 0.0 && mode_axis.allows_y() && anc_axis.allows_y() {
                let cap = amax_y.min(max).max(0.0);
                let take = rem_y.min((cap - ay).max(0.0));
                if take > 0.0 {
                    ny = ay + take;
                    rem_y -= take;
                }
            }
            if nx != ax || ny != ay {
                let _ = self.resolve_scroll(anc, nx, ny);
            }
        }

        // Phase 2: Inner container consumes within its own clamped limits [0, max].
        {
            let (ix, iy) = self.scroll_offset(id)?;
            let (imax_x, imax_y) = self.scroll_limits(id);
            let (fx, fy) = self.axis_of(id).filter(rem_x, rem_y);
            let nx = (ix + fx).clamp(0.0, imax_x.max(0.0));
            let ny = (iy + fy).clamp(0.0, imax_y.max(0.0));
            if nx != ix || ny != iy {
                let _ = self.resolve_scroll(id, nx, ny);
                rem_x -= nx - ix;
                rem_y -= ny - iy;
            }
        }

        // Phase 3: PostScroll ancestors (innermost -> outermost) consume within clamped bounds.
        if (rem_x != 0.0 || rem_y != 0.0) && self.chain_enabled(id) {
            for &anc in chain_ancestors {
                let Ok(node) = self.node(anc) else {
                    continue;
                };
                let Some(geom) = node.scroll_geom() else {
                    continue;
                };
                let min_bound = match geom.chain_mode {
                    super::ScrollChainMode::PreScroll { min, .. } => min.max(0.0),
                    _ => 0.0,
                };
                let (ax, ay) = (geom.offset_x, geom.offset_y);
                let (amax_x, amax_y) = self.scroll_limits(anc);
                let (fx, fy) = geom.axis.filter(rem_x, rem_y);
                let nx = (ax + fx).clamp(min_bound.min(amax_x.max(0.0)), amax_x.max(0.0));
                let ny = (ay + fy).clamp(min_bound.min(amax_y.max(0.0)), amax_y.max(0.0));
                if nx != ax || ny != ay {
                    let _ = self.resolve_scroll(anc, nx, ny);
                    rem_x -= nx - ax;
                    rem_y -= ny - ay;
                }
            }
        }

        // Phase 4: Overscroll only on the final receiver capable of handling remaining delta.
        if rem_x != 0.0 || rem_y != 0.0 {
            let (fx, fy) = self.axis_of(overscroll_receiver).filter(rem_x, rem_y);
            if fx == 0.0 && fy == 0.0 {
                overscroll_receiver = id;
            }
            let (rx, ry) = self.axis_of(overscroll_receiver).filter(rem_x, rem_y);
            if rx != 0.0 || ry != 0.0 {
                let (ux, uy) = self.unclamped_scroll_offset(overscroll_receiver);
                let _ = self.resolve_scroll(overscroll_receiver, ux + rx, uy + ry);
                self.note_overscroll_pull(overscroll_receiver);
            }
        }

        let (ox, oy) = self.scroll_offset(id)?;
        let (sx, sy) = self.node(id)?.overscroll();
        Ok(ScrollSample {
            offset_x: ox,
            offset_y: oy,
            overscroll_x: sx,
            overscroll_y: sy,
        })
    }

    /// Floor used by `Tree::scroll_limits`. Does not run layout.
    pub fn set_content_min(&mut self, id: NodeId, min: f32) -> Result<(), Error> {
        finite_number(min)?;
        let geom = self
            .node_mut(id)?
            .into_scroll_mut()
            .ok_or(Error::WrongKind)?;
        let min = min.max(0.0);
        if geom.content_min_y != min {
            geom.content_min_y = min;
            self.motion.bump_scroll_geometry_epoch();
            self.canvas_geometry_changed();
        }
        Ok(())
    }

    pub(super) fn set_list_content_extent(
        &mut self,
        viewport: NodeId,
        content: NodeId,
        w: f32,
        h: f32,
    ) {
        if let Some(geom) = self
            .node_mut(viewport)
            .ok()
            .and_then(NodeMut::into_scroll_mut)
            && (geom.content_min_x, geom.content_min_y) != (w, h)
        {
            (geom.content_min_x, geom.content_min_y) = (w, h);
            if self
                .motion
                .motions
                .iter()
                .any(|motion| motion.node == viewport && is_scroll_motion(motion.prop))
            {
                self.paint_layer_value();
            }
        }
        self.set_list_container_extent(content, w, h);
    }

    pub(super) fn set_list_container_extent(&mut self, id: NodeId, w: f32, h: f32) {
        let changed = {
            let Ok(mut node) = self.node_mut(id) else {
                return;
            };
            node.layout_flags_mut().insert(LayoutFlags::LIST_CONTENT);
            let geom = node.geom_mut();
            if (geom.w, geom.h) == (w, h) {
                false
            } else {
                (geom.w, geom.h) = (w, h);
                (geom.content_w, geom.content_h) = (w, h);
                true
            }
        };
        if changed {
            let Ok(node) = self.node(id) else {
                return;
            };
            let sized_paint = !matches!(node.kind(), Kind::View | Kind::Stack)
                || node.paint_flags().contains(PaintFlags::CLIP)
                || node.composites()
                || node.canvas().is_some()
                || node.paint_props().is_some_and(|paint| {
                    paint.fill.is_some()
                        || !paint.borders.is_empty()
                        || paint.gradient.is_some()
                        || paint.shadow.is_some()
                        || !paint.box_shadows.is_empty()
                        || paint.outline_width > 0.0
                });
            self.layout.bump_geometry_epoch();
            self.motion.bump_scroll_geometry_epoch();
            self.semantics_geometry_changed(Some(id));
            if sized_paint
                || self.uses_paint_slot(id)
                || self.scene.shader_effects.contains_key(&id)
                || self.store.platform_views.contains(&id)
                || self.motion.scroll_bindings.contains_key(&id)
            {
                self.dirty_picture(id);
                self.paint_layer_value();
            } else {
                self.canvas_geometry_changed();
            }
        }
    }

    pub(super) fn configure_list_pull(
        &mut self,
        viewport: NodeId,
        enabled: bool,
    ) -> Result<(), Error> {
        use crate::motion::PullMode;
        self.set_scroll_pull(
            viewport,
            if enabled {
                PullMode::Overscroll
            } else {
                PullMode::Off
            },
            super::list::REFRESH_THRESHOLD,
        )
    }

    /// Refresh threshold. `Overscroll` commits at idle. `Edge` commits on drag end.
    pub fn set_scroll_pull(
        &mut self,
        id: NodeId,
        mode: crate::motion::PullMode,
        threshold: f32,
    ) -> Result<(), Error> {
        if !threshold.is_finite() || threshold < 0.0 {
            return Err(Error::BadNumber);
        }
        let geom = self
            .node_mut(id)?
            .into_scroll_mut()
            .ok_or(Error::WrongKind)?;
        geom.pull_mode = mode;
        geom.pull_threshold = threshold;
        Ok(())
    }

    pub fn take_refresh(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.motion.refresh_pending)
    }

    /// Edge-mode loss at the top. Called with the unclamped desired and the clamp.
    pub(super) fn note_edge_pull(&mut self, id: NodeId, raw_y: f32, next_y: f32) {
        let Ok(node) = self.node(id) else {
            return;
        };
        let Some(geom) = node.scroll_geom() else {
            return;
        };
        if geom.pull_mode != crate::motion::PullMode::Edge {
            return;
        }
        let live_y = geom.offset_y;
        let delta = crate::tree::list::pull_delta(live_y, raw_y, next_y);
        if delta <= 0.0 {
            return;
        }
        let Some(geom) = self.node_mut(id).ok().and_then(NodeMut::into_scroll_mut) else {
            return;
        };
        geom.pull += delta;
    }

    pub(super) fn note_overscroll_pull(&mut self, id: NodeId) {
        let Ok((_, oy)) = self.overscroll(id) else {
            return;
        };
        let Some(geom) = self.node_mut(id).ok().and_then(NodeMut::into_scroll_mut) else {
            return;
        };
        if geom.pull_mode != crate::motion::PullMode::Overscroll {
            return;
        }
        let distance = (-oy).max(0.0);
        if geom.pull_threshold > 0.0 && distance >= geom.pull_threshold {
            geom.pull_armed = true;
        }
    }

    pub(super) fn commit_edge_pull(&mut self, id: NodeId) {
        let fire = {
            let Ok(node) = self.node(id) else {
                return;
            };
            let Some(geom) = node.scroll_geom() else {
                return;
            };
            geom.pull_mode == crate::motion::PullMode::Edge && geom.pull > geom.pull_threshold
        };
        if let Some(geom) = self.node_mut(id).ok().and_then(NodeMut::into_scroll_mut) {
            geom.pull = 0.0;
        }
        if fire {
            self.motion.refresh_pending.push(id);
        }
    }

    fn commit_overscroll_pull(&mut self, id: NodeId) {
        let fire = {
            let Ok(node) = self.node(id) else {
                return;
            };
            let Some(geom) = node.scroll_geom() else {
                return;
            };
            geom.pull_armed && geom.pull_mode == crate::motion::PullMode::Overscroll
        };
        if let Some(geom) = self.node_mut(id).ok().and_then(NodeMut::into_scroll_mut)
            && geom.pull_mode == crate::motion::PullMode::Overscroll
        {
            geom.pull_armed = false;
        }
        if fire {
            self.motion.refresh_pending.push(id);
        }
    }

    /// Starts coasting. Speeds are scene points per millisecond.
    ///
    /// The finger velocity is negated: a positive drag speed decreases the offset,
    /// matching the previous step. A slow release stops.
    pub fn arm_fling(&mut self, id: NodeId, vx: f32, vy: f32) -> Result<(), Error> {
        if self.node(id)?.kind() != Kind::Scroll {
            return Err(Error::WrongKind);
        }
        let axis = self.axis_of(id);
        self.motion
            .remove_motions_where(crate::motion::MotionEndReason::Interrupted, |motion| {
                motion.node == id
                    && matches!(
                        motion.prop,
                        crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY
                    )
            });
        if axis.allows_x() {
            self.arm_scroll_axis(id, crate::motion::AnimProp::ScrollX, vx);
        }
        if axis.allows_y() {
            self.arm_scroll_axis(id, crate::motion::AnimProp::ScrollY, vy);
        }
        self.sync_scroll_phase(id);
        Ok(())
    }

    /// Locks `id` to `axis`. The other component's offset, overscroll, and motions go to zero.
    pub fn set_scroll_axis(
        &mut self,
        id: NodeId,
        axis: crate::motion::ScrollAxis,
    ) -> Result<(), Error> {
        if self.node(id)?.kind() != Kind::Scroll {
            return Err(Error::WrongKind);
        }
        if self.axis_of(id) == axis {
            return Ok(());
        }
        let geom = self
            .node_mut(id)?
            .into_scroll_mut()
            .ok_or(Error::WrongKind)?;
        geom.axis = axis;
        self.motion
            .motions
            .retain(|motion| motion.node != id || axis.allows(motion.prop));
        self.sync_scroll_tracks(id)?;
        let (x, y) = self.scroll_offset(id)?;
        self.set_scroll_offset(id, x, y)
    }

    /// Match the grid tracks to the axis. See [`super::layout::scroll_style_for`].
    fn sync_scroll_tracks(&mut self, id: NodeId) -> Result<(), Error> {
        let next = super::layout::scroll_style_for(self.axis_of(id));
        let mut style = self.node(id)?.style().as_ref().clone();
        style.grid_template_columns = next.grid_template_columns;
        style.grid_template_rows = next.grid_template_rows;
        style.align_items = next.align_items;
        style.justify_items = next.justify_items;
        self.write_style(id, style)
    }

    pub fn scroll_axis(&self, id: NodeId) -> Result<crate::motion::ScrollAxis, Error> {
        let node = self.node(id)?;
        node.scroll_geom()
            .map(|geom| geom.axis)
            .ok_or(Error::WrongKind)
    }

    /// Stores physics on `id`. Unknown nodes and non-scrolls fail.
    pub fn set_scroll_physics(
        &mut self,
        id: NodeId,
        physics: crate::motion::ScrollPhysics,
    ) -> Result<(), Error> {
        let cleared = {
            let geom = self
                .node_mut(id)?
                .into_scroll_mut()
                .ok_or(Error::WrongKind)?;
            if geom.physics == physics {
                return Ok(());
            }
            geom.physics = physics;
            if physics.overscroll == crate::motion::OverscrollMode::Clamp {
                let had_overscroll = geom.overscroll_x != 0.0 || geom.overscroll_y != 0.0;
                geom.overscroll_x = 0.0;
                geom.overscroll_y = 0.0;
                had_overscroll
            } else {
                false
            }
        };
        if physics.overscroll == crate::motion::OverscrollMode::Clamp {
            let had_motion = self.motion.motions.iter().any(|motion| {
                motion.node == id
                    && matches!(
                        motion.prop,
                        crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY
                    )
            });
            if had_motion {
                self.motion.remove_motions_where(
                    crate::motion::MotionEndReason::Cancelled,
                    |motion| {
                        motion.node == id
                            && matches!(
                                motion.prop,
                                crate::motion::AnimProp::OverscrollX
                                    | crate::motion::AnimProp::OverscrollY
                            )
                    },
                );
            }
            if cleared {
                self.mark_scroll_paint(id);
            }
            if cleared || had_motion {
                self.sync_scroll_phase(id);
            }
        }
        Ok(())
    }

    /// `false` keeps a coast that hits the edge on this scroll.
    /// The default is `true`.
    pub fn set_scroll_chain(&mut self, id: NodeId, chain: bool) -> Result<(), Error> {
        let geom = self
            .node_mut(id)?
            .into_scroll_mut()
            .ok_or(Error::WrongKind)?;
        geom.chain = chain;
        geom.chain_mode = if chain {
            super::ScrollChainMode::Default
        } else {
            super::ScrollChainMode::None
        };
        Ok(())
    }

    pub fn set_scroll_chain_mode(
        &mut self,
        id: NodeId,
        mode: super::ScrollChainMode,
    ) -> Result<(), Error> {
        if let super::ScrollChainMode::PreScroll { min, max, .. } = mode
            && (!min.is_finite() || !max.is_finite() || min < 0.0 || max < min)
        {
            return Err(Error::BadNumber);
        }
        let geom = self
            .node_mut(id)?
            .into_scroll_mut()
            .ok_or(Error::WrongKind)?;
        geom.chain_mode = mode;
        geom.chain = !matches!(mode, super::ScrollChainMode::None);
        geom.pre_scroll_child = None;
        Ok(())
    }

    /// Stops coast, snap, and overscroll springs on `id` only.
    pub fn stop_scroll(&mut self, id: NodeId) -> Result<(), Error> {
        if self.node(id)?.kind() != Kind::Scroll {
            return Err(Error::WrongKind);
        }
        self.motion
            .motions
            .retain(|motion| motion.node != id || !is_scroll_motion(motion.prop));
        self.note_scroll_phase(id, crate::motion::ScrollPhase::Idle, 0.0, 0.0);
        Ok(())
    }

    /// Springs the offset to `(x, y)` using this scroll's spring, or the given pair when set.
    pub fn set_page_anchor(&mut self, id: NodeId, page: Option<u32>) -> Result<(), Error> {
        self.node_mut(id)?
            .scroll_mut()
            .ok_or(Error::WrongKind)?
            .page_anchor = page;
        Ok(())
    }

    pub fn scroll_to(
        &mut self,
        id: NodeId,
        x: f32,
        y: f32,
        stiffness: Option<f32>,
        damping: Option<f32>,
    ) -> Result<(), Error> {
        finite_number(x)?;
        finite_number(y)?;
        if self.node(id)?.kind() != Kind::Scroll {
            return Err(Error::WrongKind);
        }
        let (max_x, max_y) = self.scroll_limits(id);
        let (ox, oy) = self.scroll_offset(id)?;
        let axis = self.axis_of(id);
        let x = if axis.allows_x() {
            x.clamp(0.0, max_x.max(0.0))
        } else {
            ox
        };
        let y = if axis.allows_y() {
            y.clamp(0.0, max_y.max(0.0))
        } else {
            oy
        };
        let physics = self.scroll_physics(id).unwrap_or_default();
        let stiffness = stiffness.unwrap_or(physics.snap_stiffness);
        let damping = damping.unwrap_or(physics.snap_damping);
        if (ox - x).abs() < f32::EPSILON && (oy - y).abs() < f32::EPSILON {
            return Ok(());
        }
        if !(stiffness.is_finite() && stiffness > 0.0) {
            self.set_scroll_offset(id, x, y)?;
            return Ok(());
        }
        self.spring_axis(
            id,
            crate::motion::AnimProp::ScrollX,
            resting_spring(ox, x, stiffness, damping),
            false,
        );
        self.spring_axis(
            id,
            crate::motion::AnimProp::ScrollY,
            resting_spring(oy, y, stiffness, damping),
            false,
        );
        self.note_scroll_phase(id, crate::motion::ScrollPhase::Settling, 0.0, 0.0);
        Ok(())
    }

    /// Friction asymptote clamped to the scroll limits. `None` when this scroll
    /// is not coasting. Callers treat the pair as an upper bound on the offset.
    pub fn fling_target(&self, id: NodeId) -> Option<(f32, f32)> {
        if self.node(id).ok()?.kind() != Kind::Scroll {
            return None;
        }
        let (mut x, mut y) = self.scroll_offset(id).ok()?;
        let mut coasting = false;
        for motion in &self.motion.motions {
            if motion.node != id {
                continue;
            }
            match motion.prop {
                crate::motion::AnimProp::ScrollX => {
                    x = motion.simulation.terminal();
                    coasting = true;
                }
                crate::motion::AnimProp::ScrollY => {
                    y = motion.simulation.terminal();
                    coasting = true;
                }
                _ => {}
            }
        }
        if !coasting {
            return None;
        }
        let (max_x, max_y) = self.scroll_limits(id);
        Some((x.clamp(0.0, max_x.max(0.0)), y.clamp(0.0, max_y.max(0.0))))
    }

    /// Springs the nearest scroll ancestors so `id` sits on `edge`.
    /// `Ok(false)` when nothing in the parent chain can scroll.
    pub fn scroll_into_view(&mut self, id: NodeId, edge: super::ScrollEdge) -> Result<bool, Error> {
        self.node(id)?;
        let mut scrolls = Vec::new();
        let mut parent = self.node(id)?.parent();
        while let Some(current) = parent {
            if self.node(current)?.kind() == Kind::Scroll {
                scrolls.push(current);
            }
            parent = self.node(current)?.parent();
        }
        if scrolls.is_empty() {
            return Ok(false);
        }
        for scroll in scrolls {
            self.reveal(id, scroll, edge)?;
        }
        Ok(true)
    }

    pub(super) fn reveal(
        &mut self,
        id: NodeId,
        scroll: NodeId,
        edge: super::ScrollEdge,
    ) -> Result<(), Error> {
        let target = self.rect(id)?;
        let view = self.rect(scroll)?;
        let (ox, oy) = self.scroll_offset(scroll)?;
        let (max_x, max_y) = self.scroll_limits(scroll);
        let rel_x = target.x - view.x + ox;
        let rel_y = target.y - view.y + oy;
        let (nx, ny) = match edge {
            super::ScrollEdge::Start => (rel_x, rel_y),
            super::ScrollEdge::End => (rel_x + target.w - view.w, rel_y + target.h - view.h),
            super::ScrollEdge::Nearest => (
                nearest_offset(ox, rel_x, rel_x + target.w, view.w),
                nearest_offset(oy, rel_y, rel_y + target.h, view.h),
            ),
        };
        let axis = self.axis_of(scroll);
        let nx = if axis.allows_x() {
            nx.clamp(0.0, max_x.max(0.0))
        } else {
            ox
        };
        let ny = if axis.allows_y() {
            ny.clamp(0.0, max_y.max(0.0))
        } else {
            oy
        };
        self.spring_scroll(scroll, crate::motion::AnimProp::ScrollX, ox, nx);
        self.spring_scroll(scroll, crate::motion::AnimProp::ScrollY, oy, ny);
        Ok(())
    }

    pub(super) fn spring_scroll(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        from: f32,
        to: f32,
    ) {
        if (from - to).abs() < f32::EPSILON {
            return;
        }
        let physics = self.scroll_physics(id).unwrap_or_default();
        self.spring_axis(
            id,
            prop,
            resting_spring(from, to, physics.snap_stiffness, physics.snap_damping),
            false,
        );
    }

    fn spring_axis(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        spring: crate::motion::Spring,
        snap: bool,
    ) {
        if (spring.x0 - spring.target).abs() < f32::EPSILON {
            return;
        }
        let simulation = Box::new(spring);
        if snap {
            self.animate_snap(id, prop, simulation);
        } else {
            self.animate(id, prop, simulation);
        }
    }

    pub fn clear_fling(&mut self) {
        self.motion
            .remove_motions_where(crate::motion::MotionEndReason::Cancelled, |motion| {
                matches!(
                    motion.prop,
                    crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY
                )
            });
    }

    /// Advances the clock by `dt_ms` and samples. Tests use this; the session
    /// passes [`Tree::tick_motions`] an absolute timestamp.
    pub fn tick_fling(&mut self, dt_ms: f64) -> bool {
        let dt = if dt_ms.is_finite() && dt_ms > 0.0 {
            dt_ms
        } else {
            16.0
        };
        self.tick_motions(self.motion.clock_ms + dt)
    }

    /// Drops coast and overscroll springs on `id`. A locked drag owns both.
    pub(super) fn cancel_scroll_motion(&mut self, id: NodeId) {
        self.motion
            .motions
            .retain(|motion| motion.node != id || !is_scroll_motion(motion.prop));
    }

    /// Adds wheel speed into a coast already running on `id`.
    pub(super) fn merge_wheel(&mut self, id: NodeId, dx: f32, dy: f32) {
        let (dx, dy) = self.axis_of(id).filter(dx, dy);
        self.kick_scroll(id, crate::motion::AnimProp::ScrollX, dx);
        self.kick_scroll(id, crate::motion::AnimProp::ScrollY, dy);
    }

    pub(super) fn kick_scroll(&mut self, id: NodeId, prop: crate::motion::AnimProp, delta: f32) {
        if delta == 0.0 {
            return;
        }
        let Some(index) = self
            .motion
            .motions
            .iter()
            .position(|motion| motion.node == id && motion.prop == prop)
        else {
            return;
        };
        let t = (self.motion.clock_ms - self.motion.motions[index].started_ms).max(0.0);
        let velocity = self.motion.motions[index].simulation.dx(t) + delta;
        let Ok((x, y)) = self.scroll_offset(id) else {
            return;
        };
        let x0 = if prop == crate::motion::AnimProp::ScrollX {
            x
        } else {
            y
        };
        let tau = self.scroll_tau(id);
        let clock = self.motion.clock_ms;
        if let Some(motion) = self.motion.motions.get_mut(index) {
            motion.started_ms = clock;
            motion.simulation = Box::new(crate::motion::Friction {
                x0,
                v0: velocity,
                tau_ms: tau,
            });
        }
    }

    pub(super) fn rebase_scroll(&mut self, id: NodeId, x: f32, y: f32) {
        if !self.motion.motions.iter().any(|motion| {
            motion.node == id
                && matches!(
                    motion.prop,
                    crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY
                )
        }) {
            return;
        }
        let clock = self.motion.clock_ms;
        let tau = self.scroll_tau(id);
        for motion in &mut self.motion.motions {
            if motion.node != id {
                continue;
            }
            let x0 = match motion.prop {
                crate::motion::AnimProp::ScrollX => x,
                crate::motion::AnimProp::ScrollY => y,
                _ => continue,
            };
            let t = (clock - motion.started_ms).max(0.0);
            let velocity = motion.simulation.dx(t);
            motion.started_ms = clock;
            motion.simulation = Box::new(crate::motion::Friction {
                x0,
                v0: velocity,
                tau_ms: tau,
            });
        }
    }

    pub(super) fn apply_scroll(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        value: f32,
    ) -> bool {
        if !self.axis_of(id).allows(prop) {
            return true;
        }
        let Ok((x, y)) = self.scroll_offset(id) else {
            return true;
        };
        let (max_x, max_y) = self.scroll_limits(id);
        let pre_scroll_cap = self.node(id).ok().and_then(|node| {
            let geom = node.scroll_geom()?;
            let child = geom.pre_scroll_child?;
            match geom.chain_mode {
                super::ScrollChainMode::PreScroll { max, axis, .. } if axis.allows(prop) => {
                    Some((child, max))
                }
                _ => None,
            }
        });
        let (nx, ny, hit) = if prop == crate::motion::AnimProp::ScrollX {
            let limit = pre_scroll_cap
                .map_or(max_x, |(_, cap)| max_x.min(cap))
                .max(0.0);
            let next = value.clamp(0.0, limit);
            (
                next,
                y,
                value < -0.5 || value > limit + 0.5 || (pre_scroll_cap.is_some() && value >= limit),
            )
        } else {
            let limit = pre_scroll_cap
                .map_or(max_y, |(_, cap)| max_y.min(cap))
                .max(0.0);
            let next = value.clamp(0.0, limit);
            (
                x,
                next,
                value < -0.5 || value > limit + 0.5 || (pre_scroll_cap.is_some() && value >= limit),
            )
        };
        if ((nx - x).abs() > f32::EPSILON || (ny - y).abs() > f32::EPSILON)
            && self.set_scroll_offset(id, nx, ny).is_ok()
        {
            self.motion.scroll_notices.push(Gesture::Scroll(id, nx, ny));
        }
        hit
    }

    pub(super) fn apply_overscroll(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        value: f32,
    ) -> bool {
        if !self.axis_of(id).allows(prop) {
            return true;
        }
        {
            let Ok(mut node) = self.node_mut(id) else {
                return true;
            };
            let Some(geom) = node.scroll_mut() else {
                return true;
            };
            if prop == crate::motion::AnimProp::OverscrollX {
                geom.overscroll_x = value;
            } else {
                geom.overscroll_y = value;
            }
        }
        self.mark_scroll_paint(id);
        // A coast that hits the wall starts an overscroll spring at x0 = 0
        // with leftover velocity. Stopping at |value| < 0.5 would kill that
        // spring on the first sample. `done` and the sign-cross in
        // `tick_motions` land it.
        false
    }

    /// `finger_vx` and `finger_vy` are scene points per millisecond, the same
    /// sign as pointer movement. A positive finger speed decreases offset, so
    /// the overscroll derivative is the negation times the band slope.
    pub(super) fn arm_overscroll_spring(&mut self, id: NodeId, finger_vx: f32, finger_vy: f32) {
        let physics = self.scroll_physics(id).unwrap_or_default();
        self.arm_scroll_return(id, (-finger_vx, -finger_vy), physics);
    }

    pub(super) fn arm_wheel_return(&mut self, id: NodeId, vx: f32, vy: f32) {
        let physics = self.scroll_physics(id).unwrap_or_default().for_trackpad();
        // Carry a fraction of contact velocity through the release. Bound the
        // offset derivative before mapping it through the local band slope.
        let release_velocity = |v: f32| (v * 0.35).clamp(-2.0, 2.0);
        self.arm_scroll_return(id, (release_velocity(vx), release_velocity(vy)), physics);
    }

    fn arm_scroll_return(
        &mut self,
        id: NodeId,
        (vx, vy): (f32, f32),
        physics: crate::motion::ScrollPhysics,
    ) {
        let Ok(node) = self.node(id) else {
            return;
        };
        let (x, y) = node.overscroll();
        let (view_w, view_h) = (node.w(), node.h());
        let axis = self.axis_of(id);
        if axis.allows_x() && x.abs() > f32::EPSILON {
            self.arm_overscroll_axis(
                id,
                crate::motion::AnimProp::OverscrollX,
                x,
                vx * physics.band.slope_at_stretch(x, view_w),
                physics,
            );
        }
        if axis.allows_y() && y.abs() > f32::EPSILON {
            self.arm_overscroll_axis(
                id,
                crate::motion::AnimProp::OverscrollY,
                y,
                vy * physics.band.slope_at_stretch(y, view_h),
                physics,
            );
        }
    }

    fn arm_overscroll_axis(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        x0: f32,
        v0: f32,
        physics: crate::motion::ScrollPhysics,
    ) {
        if physics.overscroll == crate::motion::OverscrollMode::Clamp {
            return;
        }
        if x0.abs() <= f32::EPSILON && v0.abs() < 0.02 {
            return;
        }
        self.animate(
            id,
            prop,
            Box::new(crate::motion::Spring {
                x0,
                v0,
                target: 0.0,
                stiffness: physics.overscroll_stiffness,
                damping: physics.overscroll_damping,
                threshold: crate::motion::RestThreshold::SCROLL,
            }),
        );
    }

    pub fn take_scroll_notices(&mut self) -> Vec<Gesture> {
        std::mem::take(&mut self.motion.scroll_notices)
    }

    /// Maximum logical scroll offsets on each axis.
    pub fn scroll_limits(&self, id: NodeId) -> (f32, f32) {
        let Ok(node) = self.node(id) else {
            return (0.0, 0.0);
        };
        let (width, height) = (node.w(), node.h());
        let has_layout = node.has_layout();
        let idx = node.idx;
        let (min_x, min_y) = node
            .scroll_geom()
            .map_or((0.0, 0.0), |geom| (geom.content_min_x, geom.content_min_y));
        let (scroll_x, scroll_y) = has_layout
            .then_some(idx)
            .and_then(|idx| self.layout.arena.layout(idx).ok())
            .map(|layout| (layout.scroll_width(), layout.scroll_height()))
            .unwrap_or((0.0, 0.0));
        // `scroll_width` / `scroll_height` are already the maximum offsets.
        let limit_x = scroll_x.max((min_x - width).max(0.0));
        let limit_y = scroll_y.max((min_y - height).max(0.0));
        self.axis_of(id).filter(limit_x, limit_y)
    }

    pub(super) fn axis_of(&self, id: NodeId) -> crate::motion::ScrollAxis {
        self.node(id)
            .ok()
            .and_then(|node| node.scroll_geom())
            .map(|geom| geom.axis)
            .unwrap_or(crate::motion::ScrollAxis::Both)
    }

    pub fn scroll_offset(&self, id: NodeId) -> Result<(f32, f32), Error> {
        let node = self.node(id)?;
        if node.kind() != Kind::Scroll {
            return Err(Error::WrongKind);
        }
        Ok(node.scroll_offset())
    }

    /// Coast, drag, or settle. The pull machine reads this after layout.
    pub fn scroll_phase(&self, id: NodeId) -> Result<crate::motion::ScrollPhase, Error> {
        let node = self.node(id)?;
        node.scroll_geom()
            .map(|geom| geom.phase)
            .ok_or(Error::WrongKind)
    }

    fn scroll_physics(&self, id: NodeId) -> Option<crate::motion::ScrollPhysics> {
        self.node(id).ok()?.scroll_geom().map(|geom| geom.physics)
    }

    fn scroll_tau(&self, id: NodeId) -> f32 {
        self.scroll_physics(id)
            .map(|physics| physics.tau_ms())
            .filter(|tau| tau.is_finite() && *tau > 0.0)
            .unwrap_or(crate::motion::SCROLL_TAU_MS)
    }

    fn chain_enabled(&self, id: NodeId) -> bool {
        self.node(id)
            .ok()
            .and_then(|node| node.scroll_geom())
            .is_none_or(|geom| geom.chain)
    }

    fn arm_scroll_axis(&mut self, id: NodeId, prop: crate::motion::AnimProp, finger_v: f32) {
        if finger_v.abs() < 0.02 {
            return;
        }
        let sim_v = -finger_v;
        let owner = if sim_v > 0.0 {
            if let Some(anc) = self.pre_scroll_ancestor_for_fling(id, prop, sim_v) {
                if let Some(geom) = self.node_mut(anc).ok().and_then(NodeMut::into_scroll_mut) {
                    geom.pre_scroll_child = Some(id);
                }
                anc
            } else {
                self.fling_owner(id, prop, sim_v)
            }
        } else {
            self.fling_owner(id, prop, sim_v)
        };
        let Ok((over_x, over_y)) = self.overscroll(owner) else {
            return;
        };
        let overscroll = if prop == crate::motion::AnimProp::ScrollX {
            over_x
        } else {
            over_y
        };
        if overscroll.abs() > f32::EPSILON {
            // The overscroll spring owns this axis until it returns to the edge.
            return;
        }
        let Ok((x, y)) = self.scroll_offset(owner) else {
            return;
        };
        let x0 = if prop == crate::motion::AnimProp::ScrollX {
            x
        } else {
            y
        };
        self.animate(
            owner,
            prop,
            Box::new(crate::motion::Friction {
                x0,
                v0: sim_v,
                tau_ms: self.scroll_tau(owner),
            }),
        );
    }

    fn pre_scroll_ancestor_for_fling(
        &self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        sim_v: f32,
    ) -> Option<NodeId> {
        if sim_v <= 0.0 {
            return None;
        }
        let mut candidates = Vec::new();
        let mut cursor = self.scroll_parent(id);
        while let Some(anc) = cursor {
            candidates.push(anc);
            if !self.chain_enabled(anc) {
                break;
            }
            cursor = self.scroll_parent(anc);
        }
        for &anc in candidates.iter().rev() {
            let geom = self.node(anc).ok()?.scroll_geom()?;
            if let super::ScrollChainMode::PreScroll { max, axis, .. } = geom.chain_mode
                && axis.allows(prop)
                && geom.axis.allows(prop)
            {
                let (max_x, max_y) = self.scroll_limits(anc);
                let (offset, limit) = if prop == crate::motion::AnimProp::ScrollX {
                    (geom.offset_x, max_x.min(max))
                } else {
                    (geom.offset_y, max_y.min(max))
                };
                if offset < limit - 0.5 {
                    return Some(anc);
                }
            }
        }
        None
    }

    fn take_pre_scroll_child(&mut self, id: NodeId) -> Option<NodeId> {
        self.node_mut(id)
            .ok()?
            .scroll_mut()?
            .pre_scroll_child
            .take()
    }

    /// The scroll that should coast. Walks ancestors when `id` is already at the edge.
    fn fling_owner(&self, id: NodeId, prop: crate::motion::AnimProp, sim_v: f32) -> NodeId {
        let mut current = id;
        loop {
            if self.can_take_velocity(current, prop, sim_v) || !self.chain_enabled(current) {
                return if self.can_take_velocity(current, prop, sim_v) {
                    current
                } else {
                    id
                };
            }
            let Some(parent) = self.scroll_parent(current) else {
                return id;
            };
            current = parent;
        }
    }

    fn scroll_parent(&self, id: NodeId) -> Option<NodeId> {
        let mut parent = self.node(id).ok()?.parent();
        while let Some(current) = parent {
            if self.node(current).ok()?.kind() == Kind::Scroll {
                return Some(current);
            }
            parent = self.node(current).ok()?.parent();
        }
        None
    }

    /// `sim_v` is the offset derivative. Positive moves toward the far edge.
    fn can_take_velocity(&self, id: NodeId, prop: crate::motion::AnimProp, sim_v: f32) -> bool {
        if !self.axis_of(id).allows(prop) || sim_v.abs() < 0.02 {
            return false;
        }
        let Ok(node) = self.node(id) else {
            return false;
        };
        if node.kind() != Kind::Scroll {
            return false;
        }
        let (offset_x, offset_y) = node.scroll_offset();
        let (max_x, max_y) = self.scroll_limits(id);
        let (offset, limit) = if prop == crate::motion::AnimProp::ScrollX {
            (offset_x, max_x.max(0.0))
        } else {
            (offset_y, max_y.max(0.0))
        };
        if limit <= 0.5 {
            return false;
        }
        if sim_v > 0.0 {
            offset < limit - 0.5
        } else {
            offset > 0.5
        }
    }

    pub(super) fn after_scroll_motion(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        velocity: f32,
        snap: bool,
    ) {
        if !snap
            && velocity > 0.02
            && let Some(child) = self.take_pre_scroll_child(id)
            && self.can_take_velocity(child, prop, velocity)
        {
            self.arm_scroll_axis(child, prop, -velocity);
            self.sync_scroll_phase(child);
            self.note_scroll_phase(id, crate::motion::ScrollPhase::Idle, 0.0, 0.0);
            return;
        }
        if !snap && velocity.abs() >= 0.02 && self.axis_blocked(id, prop, velocity) {
            if self.handoff_fling(id, prop, velocity) {
                self.note_scroll_phase(id, crate::motion::ScrollPhase::Idle, 0.0, 0.0);
                return;
            }
            if self.bounce_fling(id, prop, velocity) {
                self.note_scroll_phase(id, crate::motion::ScrollPhase::Settling, 0.0, 0.0);
                return;
            }
        }
        if !snap && let Some(target) = self.snap_target(id, prop) {
            let current = self.axis_offset(id, prop);
            if (target - current).abs() > 0.5 {
                let physics = self.scroll_physics(id).unwrap_or_default();
                self.spring_axis(
                    id,
                    prop,
                    resting_spring(
                        current,
                        target,
                        physics.snap_stiffness,
                        physics.snap_damping,
                    ),
                    true,
                );
                self.note_scroll_phase(id, crate::motion::ScrollPhase::Settling, 0.0, 0.0);
                return;
            }
        }
        self.sync_scroll_phase(id);
    }

    /// Leftover coast velocity becomes an overscroll spring at the wall.
    /// `sim_v` is the offset derivative, the same sign `Friction` used.
    fn bounce_fling(&mut self, id: NodeId, prop: crate::motion::AnimProp, sim_v: f32) -> bool {
        let physics = self.scroll_physics(id).unwrap_or_default();
        self.bounce_at_edge(id, prop, sim_v, physics)
    }

    pub(super) fn bounce_wheel(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        velocity: f32,
    ) {
        let physics = self.scroll_physics(id).unwrap_or_default().for_trackpad();
        self.bounce_at_edge(id, prop, velocity, physics);
    }

    fn bounce_at_edge(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        sim_v: f32,
        physics: crate::motion::ScrollPhysics,
    ) -> bool {
        if physics.overscroll == crate::motion::OverscrollMode::Clamp {
            return false;
        }
        let Ok(node) = self.node(id) else {
            return false;
        };
        let (ox, oy) = node.overscroll();
        let (max_x, max_y) = self.scroll_limits(id);
        let (over_prop, x0, dimension, limit) = if prop == crate::motion::AnimProp::ScrollX {
            (crate::motion::AnimProp::OverscrollX, ox, node.w(), max_x)
        } else {
            (crate::motion::AnimProp::OverscrollY, oy, node.h(), max_y)
        };
        if physics.accept == crate::motion::ScrollAccept::Overflow && limit <= 0.5 {
            return false;
        }
        if x0.abs() > f32::EPSILON {
            // Already past the wall. Pointer-up armed the return spring;
            // restarting it here would freeze the stretch on this sample.
            return false;
        }
        // From rest position, a critical spring peaks at v0 / (e * ω).
        // Use the undamped energy bound for softer damping.
        let omega = physics.overscroll_stiffness.sqrt();
        let max_peak = (dimension * 0.15).min(72.0);
        let gain = if physics.overscroll_damping >= 2.0 * omega {
            std::f32::consts::E
        } else {
            1.0
        };
        let speed_limit = max_peak * omega * gain / 1000.0;
        if !speed_limit.is_finite() || speed_limit <= 0.0 {
            return false;
        }
        let v0 = (sim_v * physics.band.slope(0.0, dimension)).clamp(-speed_limit, speed_limit);
        if !v0.is_finite() || v0.abs() < 0.02 {
            return false;
        }
        if self
            .motion
            .motions
            .iter()
            .any(|motion| motion.node == id && motion.prop == over_prop)
        {
            return true;
        }
        self.arm_overscroll_axis(id, over_prop, x0, v0, physics);
        true
    }

    fn handoff_fling(&mut self, id: NodeId, prop: crate::motion::AnimProp, sim_v: f32) -> bool {
        if !self.chain_enabled(id) {
            return false;
        }
        let Some(parent) = self.scroll_parent(id) else {
            return false;
        };
        let owner = self.fling_owner(parent, prop, sim_v);
        if !self.can_take_velocity(owner, prop, sim_v) {
            return false;
        }
        let Ok((x, y)) = self.scroll_offset(owner) else {
            return false;
        };
        let x0 = if prop == crate::motion::AnimProp::ScrollX {
            x
        } else {
            y
        };
        self.animate(
            owner,
            prop,
            Box::new(crate::motion::Friction {
                x0,
                v0: sim_v,
                tau_ms: self.scroll_tau(owner),
            }),
        );
        let (vx, vy) = if prop == crate::motion::AnimProp::ScrollX {
            (sim_v, 0.0)
        } else {
            (0.0, sim_v)
        };
        self.note_scroll_phase(owner, crate::motion::ScrollPhase::Coasting, vx, vy);
        true
    }

    fn axis_blocked(&self, id: NodeId, prop: crate::motion::AnimProp, sim_v: f32) -> bool {
        !self.can_take_velocity(id, prop, sim_v)
    }

    fn axis_offset(&self, id: NodeId, prop: crate::motion::AnimProp) -> f32 {
        let Ok((x, y)) = self.scroll_offset(id) else {
            return 0.0;
        };
        if prop == crate::motion::AnimProp::ScrollX {
            x
        } else {
            y
        }
    }

    fn snap_target(&self, id: NodeId, prop: crate::motion::AnimProp) -> Option<f32> {
        if !self.axis_of(id).allows(prop) {
            return None;
        }
        if let Some(target) = self.drivers.list_snap_target(self, id, prop) {
            return Some(target);
        }
        let physics = self.scroll_physics(id)?;
        let grid = match prop {
            crate::motion::AnimProp::ScrollX => physics.snap_x,
            crate::motion::AnimProp::ScrollY => physics.snap_y,
            _ => None,
        }?;
        if !(grid.interval.is_finite() && grid.interval > 0.5) {
            return None;
        }
        let (offset_x, offset_y) = self.scroll_offset(id).ok()?;
        let node = self.node(id).ok()?;
        let (offset, view) = if prop == crate::motion::AnimProp::ScrollX {
            (offset_x, node.w())
        } else {
            (offset_y, node.h())
        };
        let (max_x, max_y) = self.scroll_limits(id);
        let limit = if prop == crate::motion::AnimProp::ScrollX {
            max_x.max(0.0)
        } else {
            max_y.max(0.0)
        };
        let origin = match grid.align {
            crate::motion::SnapAlign::Start => offset,
            crate::motion::SnapAlign::Center => offset + view * 0.5,
            crate::motion::SnapAlign::End => offset + view,
        };
        let index = (origin / grid.interval).round();
        let snapped = index * grid.interval;
        let next = match grid.align {
            crate::motion::SnapAlign::Start => snapped,
            crate::motion::SnapAlign::Center => snapped - view * 0.5,
            crate::motion::SnapAlign::End => snapped - view,
        };
        Some(next.clamp(0.0, limit))
    }

    pub(super) fn sync_scroll_phase(&mut self, id: NodeId) {
        let coasting = self.motion.motions.iter().any(|motion| {
            motion.node == id
                && matches!(
                    motion.prop,
                    crate::motion::AnimProp::ScrollX | crate::motion::AnimProp::ScrollY
                )
                && !motion.snap
        });
        let settling = self.motion.motions.iter().any(|motion| {
            motion.node == id
                && (motion.snap
                    || matches!(
                        motion.prop,
                        crate::motion::AnimProp::OverscrollX | crate::motion::AnimProp::OverscrollY
                    ))
        });
        let phase = if coasting {
            crate::motion::ScrollPhase::Coasting
        } else if settling {
            crate::motion::ScrollPhase::Settling
        } else {
            crate::motion::ScrollPhase::Idle
        };
        self.note_scroll_phase(id, phase, 0.0, 0.0);
    }

    pub(super) fn note_scroll_phase(
        &mut self,
        id: NodeId,
        phase: crate::motion::ScrollPhase,
        vx: f32,
        vy: f32,
    ) {
        let (ox, oy, changed) = {
            let Ok(mut node) = self.node_mut(id) else {
                return;
            };
            let Some(geom) = node.scroll_mut() else {
                return;
            };
            if geom.phase == phase {
                return;
            }
            geom.phase = phase;
            (geom.overscroll_x, geom.overscroll_y, true)
        };
        if changed {
            self.motion.bump_scroll_geometry_epoch();
            self.canvas_geometry_changed();
            let offset_y = self.scroll_offset(id).map(|pair| pair.1).unwrap_or(0.0);
            tracing::info!(
                target: "impasto::gesture",
                scroll = id.to_raw(),
                phase = phase.name(),
                vx,
                vy,
                offset_y,
                overscroll_y = oy,
                "scroll phase"
            );
            self.motion
                .scroll_notices
                .push(Gesture::ScrollPhaseChanged {
                    id,
                    phase,
                    vx,
                    vy,
                    ox,
                    oy,
                });
            if phase == crate::motion::ScrollPhase::Idle {
                self.commit_overscroll_pull(id);
            }
        }
    }
}

fn is_scroll_motion(prop: crate::motion::AnimProp) -> bool {
    matches!(
        prop,
        crate::motion::AnimProp::ScrollX
            | crate::motion::AnimProp::ScrollY
            | crate::motion::AnimProp::OverscrollX
            | crate::motion::AnimProp::OverscrollY
    )
}

impl Tree {
    /// Snap a scroll's offsets to whole device pixels after its motion ends.
    /// A no-op at the default pixel scale of one. Overscroll stays; a fling
    /// that just hit the wall still has leftover velocity to bounce.
    pub(super) fn settle_scroll_pixels(&mut self, id: NodeId) {
        if (self.viewport.pixel_scale() - 1.0).abs() <= f32::EPSILON {
            return;
        }
        let Ok((x, y)) = self.scroll_offset(id) else {
            return;
        };
        let (max_x, max_y) = self.scroll_limits(id);
        let axis = self.axis_of(id);
        let nx = if axis.allows_x() {
            self.settle_pixels(x).clamp(0.0, max_x.max(0.0))
        } else {
            x
        };
        let ny = if axis.allows_y() {
            self.settle_pixels(y).clamp(0.0, max_y.max(0.0))
        } else {
            y
        };
        if (nx - x).abs() <= f32::EPSILON && (ny - y).abs() <= f32::EPSILON {
            return;
        }
        let Some(geom) = self.node_mut(id).ok().and_then(NodeMut::into_scroll_mut) else {
            return;
        };
        geom.offset_x = nx;
        geom.offset_y = ny;
        self.mark_scroll_paint(id);
    }
}

use std::collections::BTreeMap;
use std::sync::Arc;

use rustc_hash::FxHashMap;

use crate::Error;
use crate::geometry::NodeId;
use crate::scene::{ScrollCurve, ScrollSource, ScrollTargetProp, ScrollThreshold};
use crate::tree::{Gesture, MotionOrigin};

pub(in crate::tree) struct ActiveMotion {
    pub(in crate::tree) id: crate::scene::CompositorTrackId,
    pub(in crate::tree) started_ms: f64,
    pub(in crate::tree) node: NodeId,
    pub(in crate::tree) prop: crate::motion::AnimProp,
    pub(in crate::tree) simulation: Box<dyn crate::motion::Simulation>,
    /// This spring is the snap that follows coast. Its end must not snap again.
    pub(in crate::tree) snap: bool,
    pub(in crate::tree) origin: MotionOrigin,
    pub(in crate::tree) color_endpoints: Option<([f32; 4], [f32; 4])>,
}

/// Active motions plus a stale bit set on every mutating operation until the
/// next compositor track rebuild.
pub(in crate::tree) struct MotionList {
    items: Vec<ActiveMotion>,
    tracks_stale: bool,
    epoch: u64,
}

impl MotionList {
    pub(in crate::tree) fn new() -> Self {
        Self {
            items: Vec::new(),
            tracks_stale: false,
            epoch: 0,
        }
    }

    pub(in crate::tree) fn epoch(&self) -> u64 {
        self.epoch
    }

    fn bump(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
    }

    pub(in crate::tree) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(in crate::tree) fn len(&self) -> usize {
        self.items.len()
    }

    pub(in crate::tree) fn tracks_stale(&self) -> bool {
        self.tracks_stale
    }

    pub(in crate::tree) fn mark_tracks_fresh(&mut self) {
        self.tracks_stale = false;
    }

    pub(in crate::tree) fn iter(&self) -> std::slice::Iter<'_, ActiveMotion> {
        self.items.iter()
    }

    pub(in crate::tree) fn iter_mut(&mut self) -> std::slice::IterMut<'_, ActiveMotion> {
        if !self.items.is_empty() {
            self.tracks_stale = true;
            self.bump();
        }
        self.items.iter_mut()
    }

    pub(in crate::tree) fn get_mut(&mut self, index: usize) -> Option<&mut ActiveMotion> {
        let item = self.items.get_mut(index)?;
        self.tracks_stale = true;
        self.epoch = self.epoch.wrapping_add(1);
        Some(item)
    }

    pub(in crate::tree) fn push(&mut self, motion: ActiveMotion) {
        self.tracks_stale = true;
        self.bump();
        self.items.push(motion);
    }

    pub(in crate::tree) fn remove(&mut self, index: usize) -> ActiveMotion {
        self.tracks_stale = true;
        self.bump();
        self.items.remove(index)
    }

    pub(in crate::tree) fn retain(&mut self, mut keep: impl FnMut(&ActiveMotion) -> bool) {
        let before = self.items.len();
        self.items.retain(&mut keep);
        if self.items.len() != before {
            self.tracks_stale = true;
            self.bump();
        }
    }

    pub(in crate::tree) fn drain_where(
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
            self.bump();
        }
        removed
    }

    #[cfg(test)]
    pub(in crate::tree) fn clear(&mut self) {
        if !self.items.is_empty() {
            self.items.clear();
            self.tracks_stale = true;
            self.bump();
        }
    }

    pub(in crate::tree) fn take_all(&mut self) -> Vec<ActiveMotion> {
        if !self.items.is_empty() {
            self.tracks_stale = true;
            self.bump();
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
pub(in crate::tree) struct MotionScrollEngine {
    pub(in crate::tree) motions: MotionList,
    pub(in crate::tree) next_motion_id: u64,
    pub(in crate::tree) next_scroll_rule: u32,
    pub(in crate::tree) back_progress: f32,
    pub(in crate::tree) scroll_bindings: FxHashMap<NodeId, BTreeMap<u32, NodeScrollBinding>>,
    pub(in crate::tree) rules_epoch: u64,
    pub(in crate::tree) scroll_geometry_epoch: u64,
    pub(in crate::tree) scroll_threshold_epoch: Option<(u64, u64)>,
    pub(in crate::tree) scroll_thresholds: BTreeMap<u32, ThresholdState>,
    pub(in crate::tree) list_compositor_windows:
        FxHashMap<NodeId, Option<crate::tree::compositor_motion::ListCompositorWindow>>,
    /// Motions that terminated since the last [`Tree::take_motion_end_events`].
    pub(in crate::tree) motion_ends: Vec<crate::motion::MotionEndEvent>,
    /// Last timestamp passed to [`Tree::tick_motions`]. New motions start here.
    pub(in crate::tree) clock_ms: f64,
    /// Set while a sample writes a property, so that write does not rebase itself.
    pub(in crate::tree) applying_motion: bool,
    /// Offset notices produced by [`Tree::tick_motions`], drained by the session.
    pub(in crate::tree) scroll_notices: Vec<Gesture>,
    pub(in crate::tree) scroll_paint_updates: u32,
    /// Scroll nodes whose pull threshold committed since the last take.
    pub(in crate::tree) refresh_pending: Vec<NodeId>,
    /// Native `MotionGraph`, `MotionBinding`, and `MotionTimeline` engine.
    pub(in crate::tree) graph_engine: crate::tree::motion_graph::MotionGraphEngine,
}

impl MotionScrollEngine {
    pub(in crate::tree) fn new() -> Self {
        Self {
            motions: MotionList::new(),
            next_motion_id: 0,
            next_scroll_rule: 0,
            back_progress: 0.0,
            scroll_bindings: FxHashMap::default(),
            rules_epoch: 0,
            scroll_geometry_epoch: 0,
            scroll_threshold_epoch: None,
            scroll_thresholds: BTreeMap::new(),
            list_compositor_windows: FxHashMap::default(),
            motion_ends: Vec::new(),
            clock_ms: 0.0,
            applying_motion: false,
            scroll_notices: Vec::new(),
            scroll_paint_updates: 0,
            refresh_pending: Vec::new(),
            graph_engine: crate::tree::motion_graph::MotionGraphEngine::new(),
        }
    }

    pub(in crate::tree) fn bump_scroll_geometry_epoch(&mut self) {
        self.scroll_geometry_epoch = self.scroll_geometry_epoch.wrapping_add(1);
    }

    pub(in crate::tree) fn bump_rules_epoch(&mut self) {
        self.rules_epoch = self.rules_epoch.wrapping_add(1);
    }

    pub(in crate::tree) fn conflict_epoch(&self) -> u64 {
        let mut h = self.motions.epoch();
        h = h.rotate_left(13) ^ self.scroll_geometry_epoch;
        h = h.rotate_left(13) ^ self.rules_epoch;
        h = h.rotate_left(13) ^ (self.list_compositor_windows.len() as u64);
        h = h.rotate_left(13) ^ self.graph_engine.conflict_epoch();
        h = h.rotate_left(13) ^ self.clock_ms.to_bits();
        h
    }

    pub(in crate::tree) fn record_motion_end(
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

    pub(in crate::tree) fn remove_motions_where(
        &mut self,
        reason: crate::motion::MotionEndReason,
        remove: impl FnMut(&ActiveMotion) -> bool,
    ) {
        for removed in self.motions.drain_where(remove) {
            self.record_motion_end(removed.id, removed.node, removed.prop, reason);
        }
    }

    pub(in crate::tree) fn retire_node(&mut self, id: NodeId) {
        self.remove_motions_where(crate::motion::MotionEndReason::TargetRemoved, |motion| {
            motion.node == id
        });
        self.graph_engine.retire_node(id);
    }

    pub(in crate::tree) fn cancel_transition_motions(&mut self, id: NodeId) {
        self.remove_motions_where(crate::motion::MotionEndReason::Cancelled, |motion| {
            motion.node == id && motion.origin == MotionOrigin::Transition
        });
    }

    pub(in crate::tree) fn has_transition_motion(
        &self,
        id: NodeId,
        prop: crate::motion::AnimProp,
    ) -> bool {
        self.motions.iter().any(|motion| {
            motion.node == id
                && motion.origin == MotionOrigin::Transition
                && motion.prop.conflicts(prop)
        })
    }

    pub(in crate::tree) fn cancel_transition_prop(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
    ) {
        self.remove_motions_where(crate::motion::MotionEndReason::Cancelled, |motion| {
            motion.node == id
                && motion.origin == MotionOrigin::Transition
                && motion.prop.conflicts(prop)
        });
    }
    pub(in crate::tree) fn has_non_scroll_motion(&self, target: NodeId) -> bool {
        self.motions
            .iter()
            .any(|motion| motion.node == target && !is_scroll_motion(motion.prop))
    }

    pub(in crate::tree) fn scroll_target_blocked(
        &self,
        target: NodeId,
        channel: ScrollSource,
    ) -> bool {
        self.list_compositor_windows.contains_key(&target)
            || self
                .scroll_thresholds
                .values()
                .any(|state| state.node == target && state.rule.source == channel)
            || self.scroll_bindings.values().any(|rules| {
                rules.values().any(|rule| {
                    rule.source
                        == (BindingSource::Scroll {
                            node: target,
                            channel,
                        })
                })
            })
            || self.motions.iter().any(|motion| motion.node == target)
    }

    pub(in crate::tree) fn list_scroll_prediction(
        &self,
        node: NodeId,
        horizontal: bool,
        max_limit: f32,
    ) -> Option<f32> {
        let prop = if horizontal {
            crate::motion::AnimProp::ScrollX
        } else {
            crate::motion::AnimProp::ScrollY
        };
        let motion = self
            .motions
            .iter()
            .find(|motion| motion.node == node && motion.prop == prop)?;
        let curve = motion.simulation.compositor_curve()?;
        let predicted =
            crate::scene::list_scroll_prediction(curve, motion.started_ms, self.clock_ms);
        Some(predicted.clamp(0.0, max_limit.max(0.0)))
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

pub(super) fn resting_spring(
    from: f32,
    to: f32,
    stiffness: f32,
    damping: f32,
) -> crate::motion::Spring {
    crate::motion::Spring {
        x0: from,
        v0: 0.0,
        target: to,
        stiffness,
        damping,
        threshold: crate::motion::RestThreshold::SCROLL,
    }
}

pub(super) fn is_scroll_motion(prop: crate::motion::AnimProp) -> bool {
    matches!(
        prop,
        crate::motion::AnimProp::ScrollX
            | crate::motion::AnimProp::ScrollY
            | crate::motion::AnimProp::OverscrollX
            | crate::motion::AnimProp::OverscrollY
    )
}

pub(in crate::tree) struct ThresholdState {
    pub node: NodeId,
    pub rule: ScrollThreshold,
    pub active: Option<bool>,
}

impl MotionScrollEngine {
    pub(in crate::tree) fn insert_scroll_threshold(
        &mut self,
        node: NodeId,
        rule: ScrollThreshold,
    ) -> Result<u32, Error> {
        self.next_scroll_rule = self
            .next_scroll_rule
            .checked_add(1)
            .ok_or(Error::BadNumber)?;
        let id = self.next_scroll_rule;
        self.scroll_threshold_epoch = None;
        self.scroll_thresholds.insert(
            id,
            ThresholdState {
                node,
                rule,
                active: None,
            },
        );
        Ok(id)
    }

    pub(in crate::tree) fn remove_scroll_threshold(&mut self, id: u32) -> bool {
        self.scroll_thresholds.remove(&id).is_some()
    }

    pub(in crate::tree) fn remove_scroll_binding(&mut self, id: u32) -> Option<NodeId> {
        let target = self
            .scroll_bindings
            .iter_mut()
            .find_map(|(&target, rules)| rules.remove(&id).map(|_| target))?;
        if self
            .scroll_bindings
            .get(&target)
            .is_some_and(|rules| rules.is_empty())
        {
            self.scroll_bindings.remove(&target);
        }
        self.bump_rules_epoch();
        Some(target)
    }

    pub(in crate::tree) fn forget_scroll_rules(&mut self, node: NodeId) -> Vec<NodeId> {
        let had_threshold = self.scroll_thresholds.len();
        self.scroll_thresholds.retain(|_, state| state.node != node);
        let removed_self = self.scroll_bindings.remove(&node).is_some();
        if self.scroll_thresholds.len() != had_threshold || removed_self {
            self.bump_rules_epoch();
        }
        let stale: Vec<_> = self
            .scroll_bindings
            .values()
            .flat_map(|rules| rules.iter())
            .filter_map(|(&id, rule)| rule.source.on_node(node).then_some(id))
            .collect();
        stale
            .into_iter()
            .filter_map(|id| self.remove_scroll_binding(id))
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tree) enum BindingSource {
    Scroll { node: NodeId, channel: ScrollSource },
    BackProgress,
}

impl BindingSource {
    pub(in crate::tree) fn on_node(self, node: NodeId) -> bool {
        matches!(self, Self::Scroll { node: source, .. } if source == node)
    }
}

pub(in crate::tree) struct NodeScrollBinding {
    pub source: BindingSource,
    pub prop: ScrollTargetProp,
    pub curve: Arc<ScrollCurve>,
}

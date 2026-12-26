//! Native `MotionGraph`, `MotionBinding`, and `MotionTimeline` engine owned by [`Tree`].

use std::sync::Arc;

use crate::Error;
use crate::motion::{
    ActiveTimeline, AnimProp, DerivedOp, MotionEndReason, MotionGraph, StartPolicy, TimelineId,
    TimelineSpec, TimelineTick, ValueId,
};
use crate::scene::{
    CompositorProgram, CompositorProgramSample, CompositorProp, CompositorScrollProgram,
    CompositorScrollProgramSample, CompositorTrack, LayerId, LayerKind, ProgramBinding,
    ScrollProgramInput, ScrollValueSource,
};

use super::compositor_motion::anim_prop_geometry_impact;
use super::constraints::GeometryImpact;
use super::node::Kind;
use super::picture_id::child_picture_id;
use super::{NodeId, Tree};

/// Structured reason why a scroll-driven `MotionGraph` could not compile to Raster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollProgramBlock {
    UnsupportedBindingProp {
        scroll_node: NodeId,
        target_node: NodeId,
    },
    LayerWriteConflict {
        scroll_node: NodeId,
        layer: LayerId,
        prop: CompositorProp,
    },
    SharedTimelineSource {
        scroll_node: NodeId,
        value: ValueId,
    },
    IndirectScrollRuleDependency {
        scroll_node: NodeId,
        intermediate: NodeId,
    },
}

impl ScrollProgramBlock {
    pub const fn scroll_node(self) -> NodeId {
        match self {
            Self::UnsupportedBindingProp { scroll_node, .. }
            | Self::LayerWriteConflict { scroll_node, .. }
            | Self::SharedTimelineSource { scroll_node, .. }
            | Self::IndirectScrollRuleDependency { scroll_node, .. } => scroll_node,
        }
    }
}

/// Handle to a native [`MotionGraph`] -> View/Shader/Scroll/Canvas binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MotionBindingId(pub u64);

/// Termination event emitted when a [`TimelineId`] finishes, stops, or is interrupted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimelineEndEvent {
    pub id: TimelineId,
    pub finished: bool,
    pub reason: MotionEndReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MotionBindingTarget {
    View { node: NodeId, prop: AnimProp },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MotionBindingEntry {
    pub(super) id: MotionBindingId,
    pub(super) value: ValueId,
    pub(super) target: MotionBindingTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ScrollValueBinding {
    pub(super) id: MotionBindingId,
    pub(super) scroll_node: NodeId,
    pub(super) source: ScrollValueSource,
    pub(super) target: ValueId,
}

#[derive(Clone, Debug)]
pub(super) struct ActiveTimelineEntry {
    pub(super) timeline: ActiveTimeline,
    pub(super) owned_values: Vec<ValueId>,
    pub(super) owned_bindings: Vec<MotionBindingId>,
}

/// Generational membership table for `ValueId` checks.
struct ValueMask {
    generations: Vec<Option<u32>>,
}

impl ValueMask {
    fn from_values(values: &[ValueId]) -> Self {
        let max_idx = values
            .iter()
            .map(|id| id.index as usize + 1)
            .max()
            .unwrap_or(0);
        let mut generations = vec![None; max_idx];
        for &id in values {
            generations[id.index as usize] = Some(id.generation);
        }
        Self { generations }
    }

    #[inline]
    fn contains(&self, id: ValueId) -> bool {
        self.generations.get(id.index as usize).copied().flatten() == Some(id.generation)
    }
}

/// Tree-resident coordinator for `MotionGraph`, `MotionBinding`, and `ActiveTimeline`.
#[derive(Default)]
pub(super) struct MotionGraphEngine {
    pub(super) graph: MotionGraph,
    pub(super) bindings: Vec<MotionBindingEntry>,
    pub(super) scroll_values: Vec<ScrollValueBinding>,
    pub(super) timelines: Vec<ActiveTimelineEntry>,
    pub(super) timeline_ends: Vec<TimelineEndEvent>,
    pub(super) next_timeline_id: u64,
    pub(super) next_binding_id: u64,
    pub(super) scroll_topology_version: u64,
    pub(super) scroll_program_block: Option<ScrollProgramBlock>,
    pub(super) programs_topology_dirty: bool,
    pub(super) programs_constants_dirty: bool,
}

impl MotionGraphEngine {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn conflict_epoch(&self) -> u64 {
        let mut h = self.next_timeline_id;
        h = h.rotate_left(13) ^ self.next_binding_id;
        h = h.rotate_left(13) ^ self.scroll_topology_version;
        h = h.rotate_left(13) ^ (self.timelines.len() as u64);
        h = h.rotate_left(13) ^ (self.bindings.len() as u64);
        h = h.rotate_left(13) ^ (self.scroll_values.len() as u64);
        h = h.rotate_left(13) ^ u64::from(self.programs_topology_dirty);
        h
    }

    pub(super) fn is_active(&self) -> bool {
        !self.timelines.is_empty()
    }

    fn alloc_binding_id(&mut self) -> MotionBindingId {
        self.next_binding_id = self.next_binding_id.wrapping_add(1).max(1);
        MotionBindingId(self.next_binding_id)
    }

    fn alloc_timeline_id(&mut self) -> TimelineId {
        self.next_timeline_id = self.next_timeline_id.wrapping_add(1).max(1);
        TimelineId(self.next_timeline_id)
    }

    fn release_entry_resources(&mut self, entry: &ActiveTimelineEntry) {
        if !entry.owned_bindings.is_empty() {
            self.bindings
                .retain(|binding| !entry.owned_bindings.contains(&binding.id));
        }
        for &val in &entry.owned_values {
            self.graph.release(val);
        }
    }

    pub(super) fn has_live_binding(&self, targets: &[ValueId]) -> bool {
        let driven = ValueMask::from_values(&self.graph.dependent_values(targets));
        self.bindings.iter().any(|b| driven.contains(b.value))
    }

    pub(super) fn affects_active_programs(&self, id: ValueId) -> bool {
        if self.timelines.is_empty() && self.scroll_values.is_empty() {
            return false;
        }
        let touched = self.graph.dependent_values(&[id]);
        let touched_mask = ValueMask::from_values(&touched);
        if self.timelines.iter().any(|entry| {
            let driven = self.graph.dependent_values(&entry.timeline.targets);
            driven.iter().any(|&val| touched_mask.contains(val))
        }) {
            return true;
        }
        if !self.scroll_values.is_empty() {
            let scroll_targets: Vec<ValueId> =
                self.scroll_values.iter().map(|b| b.target).collect();
            let scroll_driven = self.graph.dependent_values(&scroll_targets);
            if scroll_driven.iter().any(|&val| touched_mask.contains(val)) {
                return true;
            }
            let scroll_nodes = self.scroll_binding_nodes();
            if !scroll_nodes.is_empty()
                && self.bindings.iter().any(|binding| {
                    let MotionBindingTarget::View { node, .. } = binding.target;
                    touched_mask.contains(binding.value) && scroll_nodes.contains(&node)
                })
            {
                return true;
            }
        }
        let active_nodes = self.active_binding_nodes();
        !active_nodes.is_empty()
            && self.bindings.iter().any(|binding| {
                let MotionBindingTarget::View { node, .. } = binding.target;
                touched_mask.contains(binding.value) && active_nodes.contains(&node)
            })
    }

    pub(super) fn scroll_binding_targets(&self) -> Vec<(NodeId, GeometryImpact)> {
        if self.scroll_values.is_empty() || self.bindings.is_empty() {
            return Vec::new();
        }
        let targets: Vec<ValueId> = self.scroll_values.iter().map(|b| b.target).collect();
        let driven = ValueMask::from_values(&self.graph.dependent_values(&targets));
        let mut nodes = Vec::new();
        for binding in &self.bindings {
            if driven.contains(binding.value) {
                let MotionBindingTarget::View { node, prop } = binding.target;
                push_binding_target(&mut nodes, node, anim_prop_geometry_impact(prop));
            }
        }
        nodes
    }

    pub(super) fn scroll_binding_nodes(&self) -> Vec<NodeId> {
        self.scroll_binding_targets()
            .into_iter()
            .map(|(node, _)| node)
            .collect()
    }

    pub(super) fn bump_scroll_topology(&mut self) {
        self.scroll_topology_version = self.scroll_topology_version.wrapping_add(1).max(1);
    }

    pub(super) fn active_binding_targets(&self) -> Vec<(NodeId, GeometryImpact)> {
        if self.timelines.is_empty() || self.bindings.is_empty() {
            return Vec::new();
        }
        let mut nodes = Vec::new();
        for entry in &self.timelines {
            let driven =
                ValueMask::from_values(&self.graph.dependent_values(&entry.timeline.targets));
            for binding in &self.bindings {
                if driven.contains(binding.value) {
                    let MotionBindingTarget::View { node, prop } = binding.target;
                    push_binding_target(&mut nodes, node, anim_prop_geometry_impact(prop));
                }
            }
        }
        nodes
    }

    pub(super) fn active_binding_nodes(&self) -> Vec<NodeId> {
        self.active_binding_targets()
            .into_iter()
            .map(|(node, _)| node)
            .collect()
    }

    pub(super) fn retire_node(&mut self, node: NodeId) {
        let mut removed_values: Vec<ValueId> = Vec::new();
        let before_bindings = self.bindings.len();
        self.bindings.retain(|binding| {
            let MotionBindingTarget::View {
                node: target_node, ..
            } = binding.target;
            if target_node == node {
                if !removed_values.contains(&binding.value) {
                    removed_values.push(binding.value);
                }
                false
            } else {
                true
            }
        });
        let before_scrolls = self.scroll_values.len();
        self.scroll_values.retain(|b| b.scroll_node != node);
        if self.bindings.len() != before_bindings || self.scroll_values.len() != before_scrolls {
            self.programs_topology_dirty = true;
            self.bump_scroll_topology();
        }

        // Terminate timelines whose direct or transitively derived bindings targeted the retired
        // node when zero live bindings remain on any of their transitive dependents.
        if !removed_values.is_empty() {
            let removed_mask = ValueMask::from_values(&removed_values);
            let mut idx = 0;
            while idx < self.timelines.len() {
                let driven_list = self
                    .graph
                    .dependent_values(&self.timelines[idx].timeline.targets);
                let driven = ValueMask::from_values(&driven_list);
                let touched_removed = driven_list.iter().any(|&val| removed_mask.contains(val));
                let has_remaining_binding = self
                    .bindings
                    .iter()
                    .any(|binding| driven.contains(binding.value));
                let owned_removed = !self.timelines[idx].owned_values.is_empty()
                    && self.timelines[idx]
                        .owned_values
                        .iter()
                        .all(|&val| removed_mask.contains(val));
                if (touched_removed && !has_remaining_binding) || owned_removed {
                    let removed = self.timelines.remove(idx);
                    self.release_entry_resources(&removed);
                    self.timeline_ends.push(TimelineEndEvent {
                        id: removed.timeline.id,
                        finished: false,
                        reason: MotionEndReason::TargetRemoved,
                    });
                    self.programs_topology_dirty = true;
                } else {
                    idx += 1;
                }
            }
        }
    }

    /// Creates a mutable native scalar `MotionValue` slot.
    pub(in crate::tree) fn create_motion_value(&mut self, initial: f32) -> ValueId {
        self.graph.create_value(initial)
    }

    /// Creates a pure native `DerivedValue` node in the tree's `MotionGraph`.
    pub(in crate::tree) fn create_derived_value(&mut self, op: DerivedOp) -> Option<ValueId> {
        let diff_clamp_input = match &op {
            DerivedOp::DiffClamp { input, .. } => Some(*input),
            _ => None,
        };
        let id = self.graph.create_derived(op)?;
        if let Some(input) = diff_clamp_input
            && !self.scroll_values.is_empty()
        {
            let scroll_targets: Vec<ValueId> =
                self.scroll_values.iter().map(|b| b.target).collect();
            let scroll_driven = self.graph.dependent_values(&scroll_targets);
            if scroll_driven.contains(&input) {
                self.bump_scroll_topology();
            }
        }
        Some(id)
    }

    /// Releases a `MotionValue` or `DerivedValue`, removing its bindings and interrupting
    /// timelines that exclusively own or target it.
    pub(in crate::tree) fn release_motion_value(&mut self, id: ValueId) {
        self.bindings.retain(|b| b.value != id);
        self.scroll_values.retain(|b| b.target != id);
        let mut idx = 0;
        while idx < self.timelines.len() {
            if self.timelines[idx].timeline.targets.contains(&id) {
                let removed = self.timelines.remove(idx);
                self.release_entry_resources(&removed);
                self.timeline_ends.push(TimelineEndEvent {
                    id: removed.timeline.id,
                    finished: false,
                    reason: MotionEndReason::TargetRemoved,
                });
                self.programs_topology_dirty = true;
            } else {
                idx += 1;
            }
        }
        self.graph.release(id);
        self.programs_topology_dirty = true;
        self.bump_scroll_topology();
    }

    /// Reads the current evaluated scalar value of a `MotionValue` or `DerivedValue`.
    pub(in crate::tree) fn motion_value_get(&self, id: ValueId) -> Option<f32> {
        self.graph.get(id)
    }

    pub(in crate::tree) fn motion_value_flatten_offset(&mut self, id: ValueId) {
        self.graph.flatten_offset(id);
    }

    pub(in crate::tree) fn motion_value_extract_offset(&mut self, id: ValueId) {
        self.graph.extract_offset(id);
    }

    pub(in crate::tree) fn unbind_motion(&mut self, id: MotionBindingId) {
        let before = self.bindings.len();
        self.bindings.retain(|b| b.id != id);
        let before_scroll = self.scroll_values.len();
        self.scroll_values.retain(|b| b.id != id);
        if self.bindings.len() != before || self.scroll_values.len() != before_scroll {
            self.programs_topology_dirty = true;
            self.bump_scroll_topology();
        }
    }

    /// Stops an active timeline (`finished: false`, `reason: Cancelled`).
    pub(in crate::tree) fn stop_timeline(&mut self, id: TimelineId) {
        let Some(pos) = self
            .timelines
            .iter()
            .position(|entry| entry.timeline.id == id)
        else {
            return;
        };
        let removed = self.timelines.remove(pos);
        self.release_entry_resources(&removed);
        self.timeline_ends.push(TimelineEndEvent {
            id,
            finished: false,
            reason: MotionEndReason::Cancelled,
        });
        self.programs_topology_dirty = true;
    }

    /// Whether any timeline termination events are waiting to be drained.
    pub(in crate::tree) fn has_timeline_end_events(&self) -> bool {
        !self.timeline_ends.is_empty()
    }

    /// Drains all completed/cancelled/interrupted/removed/reduced timeline events.
    pub(in crate::tree) fn take_timeline_end_events(&mut self) -> Vec<TimelineEndEvent> {
        std::mem::take(&mut self.timeline_ends)
    }

    /// Highest explicitly requested frame rate (Hz) across active timelines.
    pub(in crate::tree) fn active_timeline_frame_rate_hz(&self) -> Option<f32> {
        self.timelines
            .iter()
            .filter_map(|entry| entry.timeline.frame_rate_hz)
            .reduce(f32::max)
    }

    pub(in crate::tree) fn live_motion_value_count(&self) -> usize {
        self.graph.live_count()
    }

    pub(in crate::tree) fn active_timeline_count(&self) -> usize {
        self.timelines.len()
    }

    pub(in crate::tree) fn graph_bound_props(&self, node: NodeId) -> Vec<AnimProp> {
        let mut props = Vec::new();
        for binding in &self.bindings {
            let MotionBindingTarget::View {
                node: b_node,
                prop: b_prop,
            } = binding.target;
            if b_node == node && !props.contains(&b_prop) {
                props.push(b_prop);
            }
        }
        props
    }
}

fn push_binding_target(
    targets: &mut Vec<(NodeId, GeometryImpact)>,
    node: NodeId,
    impact: GeometryImpact,
) {
    if let Some((_, existing)) = targets.iter_mut().find(|(id, _)| *id == node) {
        *existing = existing.merge(impact);
    } else {
        targets.push((node, impact));
    }
}

/// Reads the current live scalar value of a view/shader property in normalized public units
/// (`opacity` in `0.0..=1.0`, `rotate` in radians).
pub(in crate::tree) fn read_motion_prop(tree: &Tree, node: NodeId, prop: AnimProp) -> f32 {
    match prop {
        AnimProp::TranslateX => tree.node(node).map_or(0.0, |n| n.transform().translate_x),
        AnimProp::TranslateY => tree.node(node).map_or(0.0, |n| n.transform().translate_y),
        AnimProp::Rotate => tree.node(node).map_or(0.0, |n| n.transform().rotate_rad),
        AnimProp::Scale | AnimProp::ScaleX => {
            tree.node(node).map_or(1.0, |n| n.transform().scale_x)
        }
        AnimProp::ScaleY => tree.node(node).map_or(1.0, |n| n.transform().scale_y),
        AnimProp::Opacity => tree
            .node(node)
            .map_or(1.0, |n| f32::from(n.alpha().unwrap_or(255)) / 255.0),
        AnimProp::BorderRadius => tree.node(node).map_or(0.0, |n| n.corner_radius()),
        AnimProp::ShaderUniform(slot) => tree
            .scene
            .shader_effects
            .get(&node)
            .and_then(|effect| {
                let offset = usize::from(slot) * size_of::<f32>();
                let bytes: [u8; 4] = effect.uniforms.get(offset..offset + 4)?.try_into().ok()?;
                Some(f32::from_le_bytes(bytes))
            })
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Writes a scalar value into a `MotionValue`, evaluates dirty derived nodes, and applies
/// every bound View/Shader target immediately.
pub(in crate::tree) fn motion_value_set(tree: &mut Tree, id: ValueId, value: f32) {
    if tree.motion.graph_engine.graph.set(id, value) {
        if tree.motion.graph_engine.affects_active_programs(id) {
            tree.motion.graph_engine.programs_constants_dirty = true;
            if !tree.motion.motions.is_empty() || !tree.motion.graph_engine.timelines.is_empty() {
                tree.mark_paint();
            }
        }
        flush_motion_graph_bindings(tree);
    }
}

pub(in crate::tree) fn motion_value_set_offset(tree: &mut Tree, id: ValueId, offset: f32) {
    if tree.motion.graph_engine.graph.set_offset(id, offset) {
        if tree.motion.graph_engine.affects_active_programs(id) {
            tree.motion.graph_engine.programs_constants_dirty = true;
            if !tree.motion.motions.is_empty() || !tree.motion.graph_engine.timelines.is_empty() {
                tree.mark_paint();
            }
        }
        flush_motion_graph_bindings(tree);
    }
}

/// Binds a `MotionValue` / `DerivedValue` directly to a View or Shader property.
///
/// Note: `AnimProp::Opacity` uses normalized `0.0..=1.0` in `MotionGraph` and maps to
/// `0..=255` alpha at layer/node write time.
pub(in crate::tree) fn bind_motion(
    tree: &mut Tree,
    value: ValueId,
    node: NodeId,
    prop: AnimProp,
) -> Result<MotionBindingId, Error> {
    tree.node(node)?;
    if !tree.motion.graph_engine.graph.is_live(value) {
        return Err(Error::BadNumber);
    }
    // Remove any prior binding to the same (node, conflicting prop) to prevent fighting writes.
    tree.motion.graph_engine.bindings.retain(|b| {
        let MotionBindingTarget::View {
            node: b_node,
            prop: b_prop,
        } = b.target;
        !(b_node == node && b_prop.conflicts(prop))
    });
    let id = tree.motion.graph_engine.alloc_binding_id();
    tree.store
        .nodes
        .add_presence(node.index, crate::tree::node::NodePresenceFlags::HAS_MOTION);
    tree.motion.graph_engine.bindings.push(MotionBindingEntry {
        id,
        value,
        target: MotionBindingTarget::View { node, prop },
    });
    tree.motion.graph_engine.programs_topology_dirty = true;
    tree.scene.bump_layer_epoch();
    tree.mark_paint();
    if let Some(current) = tree.motion.graph_engine.graph.get(value) {
        apply_graph_binding(tree, node, prop, current);
    }
    Ok(id)
}

/// Binds a Scroll node's live offset, overscroll, or continuous paint coordinate into a mutable `MotionValue`.
pub(in crate::tree) fn bind_scroll_value(
    tree: &mut Tree,
    scroll_node: NodeId,
    source: ScrollValueSource,
    target: ValueId,
) -> Result<MotionBindingId, Error> {
    if tree.node(scroll_node)?.kind() != Kind::Scroll {
        return Err(Error::WrongKind);
    }
    if !tree.motion.graph_engine.graph.is_source(target) {
        return Err(Error::BadNumber);
    }
    // Single driver per source ValueId prevents UI traversal order diverging from active Raster tracks.
    tree.motion
        .graph_engine
        .scroll_values
        .retain(|b| b.target != target);
    let id = tree.motion.graph_engine.alloc_binding_id();
    tree.store.nodes.add_presence(
        scroll_node.index,
        crate::tree::node::NodePresenceFlags::HAS_MOTION,
    );
    tree.motion
        .graph_engine
        .scroll_values
        .push(ScrollValueBinding {
            id,
            scroll_node,
            source,
            target,
        });
    tree.motion.graph_engine.programs_topology_dirty = true;
    tree.motion.graph_engine.bump_scroll_topology();
    tree.mark_paint();
    sync_scroll_value_bindings(tree);
    Ok(id)
}

/// Starts an immutable [`TimelineSpec`] on the tree's motion clock.
pub(in crate::tree) fn play_timeline(
    tree: &mut Tree,
    spec: TimelineSpec,
    start_policy: StartPolicy,
    frame_rate_hz: Option<f32>,
    owned_values: Vec<ValueId>,
    owned_bindings: Vec<MotionBindingId>,
) -> TimelineId {
    let mut targets = Vec::new();
    spec.collect_targets(&mut targets);

    // Interrupt any existing active timeline that writes any overlapping target ValueId.
    let mut idx = 0;
    while idx < tree.motion.graph_engine.timelines.len() {
        let conflicts = tree.motion.graph_engine.timelines[idx]
            .timeline
            .targets
            .iter()
            .any(|t| targets.contains(t));
        if conflicts {
            let removed = tree.motion.graph_engine.timelines.remove(idx);
            tree.motion.graph_engine.release_entry_resources(&removed);
            tree.motion
                .graph_engine
                .timeline_ends
                .push(TimelineEndEvent {
                    id: removed.timeline.id,
                    finished: false,
                    reason: MotionEndReason::Interrupted,
                });
        } else {
            idx += 1;
        }
    }

    let id = tree.motion.graph_engine.alloc_timeline_id();
    let started_ms = tree.motion.clock_ms;
    let timeline = ActiveTimeline::new(id, &spec, started_ms, start_policy, frame_rate_hz);
    tree.motion
        .graph_engine
        .timelines
        .push(ActiveTimelineEntry {
            timeline,
            owned_values,
            owned_bindings,
        });
    tree.motion.graph_engine.programs_topology_dirty = true;
    tree.scene.bump_layer_epoch();
    tree.mark_paint();
    id
}

/// Forces a finite timeline to its end state (`finished: true`, `reason: Completed`),
/// or stops an infinite loop cleanly (`finished: false`).
pub(in crate::tree) fn finish_timeline(tree: &mut Tree, id: TimelineId) {
    let Some(pos) = tree
        .motion
        .graph_engine
        .timelines
        .iter()
        .position(|entry| entry.timeline.id == id)
    else {
        return;
    };
    let mut entry = tree.motion.graph_engine.timelines.remove(pos);
    let finished = entry.timeline.finish(
        &mut tree.motion.graph_engine.graph,
        MotionEndReason::Completed,
    );
    flush_motion_graph_bindings(tree);
    tree.motion.graph_engine.release_entry_resources(&entry);
    tree.motion
        .graph_engine
        .timeline_ends
        .push(TimelineEndEvent {
            id,
            finished,
            reason: MotionEndReason::Completed,
        });
    tree.motion.graph_engine.programs_topology_dirty = true;
}

/// Earliest finite completion deadline (in motion clock ms). Returns `None` if no finite
/// timelines or motions are active (infinite loops never arm background deadline timers).
pub(in crate::tree) fn next_motion_deadline_ms(tree: &Tree) -> Option<f64> {
    let mut earliest: Option<f64> = None;
    for entry in &tree.motion.graph_engine.timelines {
        if let Some(deadline) = entry.timeline.deadline_ms() {
            earliest = Some(earliest.map_or(deadline, |cur| cur.min(deadline)));
        }
    }
    for motion in &tree.motion.motions {
        if let Some(curve) = motion.simulation.compositor_curve() {
            let deadline = motion.started_ms + curve.expected_end_ms();
            if deadline.is_finite() {
                earliest = Some(earliest.map_or(deadline, |cur| cur.min(deadline)));
            }
        }
    }
    earliest
}

pub(in crate::tree) fn sync_scroll_value_bindings(tree: &mut Tree) {
    let len = tree.motion.graph_engine.scroll_values.len();
    if len == 0 {
        return;
    }
    let mut changed = false;
    for i in 0..len {
        let binding = tree.motion.graph_engine.scroll_values[i];
        let Ok(node) = tree.node(binding.scroll_node) else {
            continue;
        };
        if node.kind() != Kind::Scroll {
            continue;
        }
        let value = match binding.source {
            ScrollValueSource::OffsetX => node.scroll_offset().0,
            ScrollValueSource::OffsetY => node.scroll_offset().1,
            ScrollValueSource::OverscrollX => node.overscroll().0,
            ScrollValueSource::OverscrollY => node.overscroll().1,
            ScrollValueSource::PaintX => node.scroll_paint().0,
            ScrollValueSource::PaintY => node.scroll_paint().1,
        };
        if tree.motion.graph_engine.graph.set(binding.target, value) {
            changed = true;
        }
    }
    if changed {
        flush_motion_graph_bindings(tree);
    }
}

pub(in crate::tree) fn tick_motion_graph(tree: &mut Tree, target_ms: f64) {
    sync_scroll_value_bindings(tree);
    if tree.motion.graph_engine.timelines.is_empty() {
        return;
    }
    let mut idx = 0;
    let mut finished_entries = Vec::new();
    while idx < tree.motion.graph_engine.timelines.len() {
        let outcome = tree.motion.graph_engine.timelines[idx]
            .timeline
            .tick(target_ms, &mut tree.motion.graph_engine.graph);
        if outcome == TimelineTick::Completed {
            finished_entries.push(tree.motion.graph_engine.timelines.remove(idx));
        } else {
            idx += 1;
        }
    }
    flush_motion_graph_bindings(tree);
    if !finished_entries.is_empty() {
        tree.motion.graph_engine.programs_topology_dirty = true;
        for entry in finished_entries {
            tree.motion.graph_engine.release_entry_resources(&entry);
            tree.motion
                .graph_engine
                .timeline_ends
                .push(TimelineEndEvent {
                    id: entry.timeline.id,
                    finished: true,
                    reason: MotionEndReason::Completed,
                });
        }
    }
}

pub(in crate::tree) fn finish_motion_graph(tree: &mut Tree, reason: MotionEndReason) {
    let entries = std::mem::take(&mut tree.motion.graph_engine.timelines);
    if entries.is_empty() {
        return;
    }
    tree.motion.graph_engine.programs_topology_dirty = true;
    let mut results = Vec::with_capacity(entries.len());
    for mut entry in entries {
        let finished = entry
            .timeline
            .finish(&mut tree.motion.graph_engine.graph, reason);
        results.push((entry, finished));
    }
    // Apply final values to bound View/Shader targets BEFORE releasing anonymous bindings/values!
    flush_motion_graph_bindings(tree);
    for (entry, finished) in results {
        tree.motion.graph_engine.release_entry_resources(&entry);
        tree.motion
            .graph_engine
            .timeline_ends
            .push(TimelineEndEvent {
                id: entry.timeline.id,
                finished,
                reason,
            });
    }
}

pub(in crate::tree) fn flush_motion_graph_bindings(tree: &mut Tree) {
    let touched = tree.motion.graph_engine.graph.evaluate_dirty();
    if touched.is_empty() {
        return;
    }
    let mut writes = Vec::new();
    for binding in &tree.motion.graph_engine.bindings {
        if touched.contains(&binding.value)
            && let Some(val) = tree.motion.graph_engine.graph.get(binding.value)
        {
            let MotionBindingTarget::View { node, prop } = binding.target;
            writes.push((node, prop, val));
        }
    }
    for (node, prop, val) in writes {
        apply_graph_binding(tree, node, prop, val);
    }
}

fn apply_graph_binding(tree: &mut Tree, node: NodeId, prop: AnimProp, value: f32) {
    let _ = super::layout::apply_motion(tree, node, prop, value, None);
}

/// Marks `MotionLayers` flags so nodes bound via `bind_motion` always emit compositable
/// transform/opacity/radius layers (even when initial opacity is 0 or transform is identity!).
pub(in crate::tree) fn mark_motion_graph_layers(tree: &mut Tree) {
    let mut radius_nodes = Vec::new();
    for binding in &tree.motion.graph_engine.bindings {
        let MotionBindingTarget::View { node, prop } = binding.target;
        let layers = tree.scene.motion_layers.entry(node).or_default();
        match prop {
            AnimProp::Opacity => layers.transition_opacity = true,
            AnimProp::TranslateX
            | AnimProp::TranslateY
            | AnimProp::Rotate
            | AnimProp::Scale
            | AnimProp::ScaleX
            | AnimProp::ScaleY => layers.linked_transform = true,
            AnimProp::BorderRadius => {
                layers.linked_radius = true;
                radius_nodes.push(node);
            }
            _ => {}
        }
    }
    for node in radius_nodes {
        if tree
            .get(node)
            .is_some_and(|n| n.fill().is_some() || n.has_border())
        {
            super::record::arm_retained_rect_for_motion(tree, node);
        }
    }
}

/// Compiles eligible active [`ActiveTimeline`]s into Raster-autonomous [`CompositorProgram`]s.
///
/// Pure-script timelines with zero live node bindings are skipped so they never poison
/// unrelated off-thread tracks or scrolls.
pub(in crate::tree) fn build_compositor_programs(tree: &mut Tree) -> Vec<CompositorProgram> {
    tree.motion.graph_engine.programs_topology_dirty = false;
    tree.motion.graph_engine.programs_constants_dirty = false;
    if tree.motion.graph_engine.timelines.is_empty()
        || super::compositor_motion::CompositorCtx::from_tree(tree)
            .platform_view_conflict()
            .is_some()
    {
        return Vec::new();
    }
    let mut programs = Vec::with_capacity(tree.motion.graph_engine.timelines.len());
    for entry in &tree.motion.graph_engine.timelines {
        match compile_compositor_program(tree, entry) {
            ProgramCompile::Compiled(program) => programs.push(*program),
            ProgramCompile::Unbound => continue,
            ProgramCompile::Blocked => return Vec::new(),
        }
    }
    if has_conflicting_program_bindings(&programs) {
        return Vec::new();
    }
    programs
}

fn compositor_props_conflict(a: CompositorProp, b: CompositorProp) -> bool {
    a.conflicts(b)
}

/// Detects when two separately-compiled [`CompositorProgram`]s write overlapping properties on the
/// same layer (for example, two independent timelines feeding a shared derived `MotionGraph` node
/// like `scaleY = squash * pop`). Each program snapshots the graph independently, so Raster would
/// overwrite one timeline's contribution with the other's stale snapshot; fall back to the single
/// authoritative UI `MotionGraph` instead.
fn has_conflicting_program_bindings(programs: &[CompositorProgram]) -> bool {
    for i in 0..programs.len() {
        for j in (i + 1)..programs.len() {
            for a in programs[i].bindings.iter() {
                for b in programs[j].bindings.iter() {
                    if a.layer == b.layer && compositor_props_conflict(a.prop, b.prop) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn compile_compositor_program(tree: &Tree, entry: &ActiveTimelineEntry) -> ProgramCompile {
    let driven = ValueMask::from_values(
        &tree
            .motion
            .graph_engine
            .graph
            .dependent_values(&entry.timeline.targets),
    );
    let mut resolved = Vec::new();
    for binding in &tree.motion.graph_engine.bindings {
        if !driven.contains(binding.value) {
            continue;
        }
        let MotionBindingTarget::View { node, prop } = binding.target;
        let Some(targets) = resolve_program_binding_targets(tree, node, prop) else {
            return ProgramCompile::Blocked;
        };
        for (layer, comp_prop, transform) in targets.into_iter().flatten() {
            resolved.push(ProgramBinding {
                value: binding.value,
                layer,
                prop: comp_prop,
                transform,
            });
        }
    }
    if resolved.is_empty() {
        return ProgramCompile::Unbound;
    }
    let (graph, remap) = tree
        .motion
        .graph_engine
        .graph
        .compile_dense_subgraph(&entry.timeline.targets);
    let mut timeline = entry.timeline.clone();
    timeline.remap_value_ids(|id| remap.get(&id).copied().unwrap_or(id));
    for binding in &mut resolved {
        let Some(&dense) = remap.get(&binding.value) else {
            return ProgramCompile::Blocked;
        };
        binding.value = dense;
    }
    ProgramCompile::Compiled(Box::new(CompositorProgram {
        id: entry.timeline.id,
        timeline,
        graph,
        bindings: Arc::from(resolved),
        started_ms: entry.timeline.started_ms,
        expected_end_ms: entry.timeline.deadline_ms(),
    }))
}

type ResolvedProgramTarget = (
    LayerId,
    CompositorProp,
    Option<crate::scene::CompositorTransform>,
);

fn resolve_program_binding_targets(
    tree: &Tree,
    node: NodeId,
    prop: AnimProp,
) -> Option<[Option<ResolvedProgramTarget>; 2]> {
    if prop == AnimProp::BorderRadius {
        let [paint, clip] = super::compositor_motion::resolve_radius_layers(tree, node)?;
        return Some([
            paint.map(|layer| (layer, CompositorProp::BorderRadius, None)),
            clip.map(|layer| (layer, CompositorProp::BorderRadius, None)),
        ]);
    }
    let single = resolve_program_binding_target(tree, node, prop)?;
    Some([Some(single), None])
}

fn resolve_program_binding_target(
    tree: &Tree,
    node: NodeId,
    prop: AnimProp,
) -> Option<ResolvedProgramTarget> {
    let layers = tree.scene.motion_layers.get(&node)?;
    match prop {
        AnimProp::Opacity => Some((layers.opacity?, CompositorProp::Opacity, None)),
        AnimProp::TranslateX => {
            let (layer, base) = layers.transform?;
            Some((layer, CompositorProp::TranslateX, Some(base)))
        }
        AnimProp::TranslateY => {
            let (layer, base) = layers.transform?;
            Some((layer, CompositorProp::TranslateY, Some(base)))
        }
        AnimProp::Rotate => {
            let (layer, base) = layers.transform?;
            Some((layer, CompositorProp::Rotate, Some(base)))
        }
        AnimProp::Scale => {
            let (layer, base) = layers.transform?;
            Some((layer, CompositorProp::Scale, Some(base)))
        }
        AnimProp::ScaleX => {
            let (layer, base) = layers.transform?;
            Some((layer, CompositorProp::ScaleX, Some(base)))
        }
        AnimProp::ScaleY => {
            let (layer, base) = layers.transform?;
            Some((layer, CompositorProp::ScaleY, Some(base)))
        }
        AnimProp::ShaderUniform(index) => {
            if tree.node(node).ok()?.first_child().is_some() {
                return None;
            }
            let picture = tree.scene.pictures.get(&node)?;
            if !picture
                .commands()
                .iter()
                .any(|cmd| matches!(cmd, crate::scene::Command::ShaderEffect { .. }))
            {
                return None;
            }
            let picture_id = child_picture_id(node);
            let layer = tree.scene.layers.layers.iter().position(|layer| {
                matches!(layer.kind, LayerKind::Picture { picture } if picture == picture_id)
            })?;
            Some((
                LayerId(crate::cast::u32_from_usize(layer)),
                CompositorProp::ShaderUniform(index),
                None,
            ))
        }
        // BorderRadius / Color / Scroll stay on UI thread.
        _ => None,
    }
}

/// Commits Raster's latest sampled [`CompositorProgramSample`]s back into the UI `MotionGraph`,
/// active timelines, and node styles on handoff so UI continuation never rewinds.
pub(in crate::tree) fn commit_compositor_programs(
    tree: &mut Tree,
    target_ms: f64,
    samples: &[CompositorProgramSample],
) {
    if samples.is_empty() {
        return;
    }
    super::layout::set_motion_clock(tree, target_ms);
    for sample in samples {
        if let Some(entry) = tree
            .motion
            .graph_engine
            .timelines
            .iter_mut()
            .find(|entry| entry.timeline.id == sample.id)
        {
            entry.timeline = sample.timeline_state.clone();
        }
        for &(value_id, value, vel_per_sec) in &sample.source_values {
            tree.motion
                .graph_engine
                .graph
                .set_with_velocity(value_id, value, vel_per_sec);
        }
        tree.motion
            .graph_engine
            .graph
            .restore_diff_clamp_states(&sample.diff_clamp_states);
    }
    flush_motion_graph_bindings(tree);
}

fn stable_scroll_program_id(inputs: &[ScrollProgramInput], bindings: &[ScrollValueBinding]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        hash ^= v;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    };
    let mut keys: Vec<(u64, u64, u8)> = inputs
        .iter()
        .filter_map(|inp| {
            let b = bindings.iter().find(|b| b.target == inp.target_value)?;
            let src_tag = match b.source {
                ScrollValueSource::OffsetX => 1,
                ScrollValueSource::OffsetY => 2,
                ScrollValueSource::OverscrollX => 3,
                ScrollValueSource::OverscrollY => 4,
                ScrollValueSource::PaintX => 5,
                ScrollValueSource::PaintY => 6,
            };
            Some((b.scroll_node.to_raw(), b.target.to_raw(), src_tag))
        })
        .collect();
    keys.sort_unstable();
    for (node, val, tag) in keys {
        mix(node);
        mix(val);
        mix(u64::from(tag));
    }
    hash.max(1)
}

/// Compiles active scroll-track-linked `MotionGraph` subgraphs into off-thread
/// [`CompositorScrollProgram`]s with full cross-graph conflict and indirect-dependency checks.
pub(in crate::tree) fn build_compositor_scroll_programs(
    tree: &Tree,
    tracks: &[CompositorTrack],
    programs: &[CompositorProgram],
) -> Result<Vec<CompositorScrollProgram>, ScrollProgramBlock> {
    if tree.motion.graph_engine.scroll_values.is_empty() || tracks.is_empty() {
        return Ok(Vec::new());
    }
    if super::compositor_motion::CompositorCtx::from_tree(tree)
        .platform_view_conflict()
        .is_some()
    {
        return Err(ScrollProgramBlock::UnsupportedBindingProp {
            scroll_node: tree.motion.graph_engine.scroll_values[0].scroll_node,
            target_node: tree.motion.graph_engine.scroll_values[0].scroll_node,
        });
    }

    // Reject indirect legacy scroll_bindings -> ScrollValueBinding chains so Raster never drops downstream updates.
    for binding in &tree.motion.graph_engine.scroll_values {
        if !tree.motion.graph_engine.has_live_binding(&[binding.target]) {
            continue;
        }
        if let Some(rules) = tree.motion.scroll_bindings.get(&binding.scroll_node)
            && rules
                .values()
                .any(|rule| rule.prop.scroll_channel().is_some())
        {
            return Err(ScrollProgramBlock::IndirectScrollRuleDependency {
                scroll_node: binding.scroll_node,
                intermediate: binding.scroll_node,
            });
        }
    }

    // Match each ScrollValueBinding to the active CompositorTrack driving its channel.
    let mut active_inputs: Vec<(ScrollValueBinding, ScrollProgramInput)> = Vec::new();
    for &binding in &tree.motion.graph_engine.scroll_values {
        if !tree.motion.graph_engine.has_live_binding(&[binding.target]) {
            continue;
        }
        let matching_motion = tree.motion.motions.iter().find(|motion| {
            motion.node == binding.scroll_node
                && tracks.iter().any(|track| {
                    track.id == motion.id && binding.source.observes_compositor_prop(track.prop)
                })
        });
        let Some(motion) = matching_motion else {
            continue;
        };
        let Some(track) = tracks.iter().find(|t| t.id == motion.id) else {
            continue;
        };
        let paint_base = if binding.source.is_paint() {
            match track.prop {
                CompositorProp::OverscrollX | CompositorProp::OverscrollY => track.overscroll_base,
                CompositorProp::ScrollX | CompositorProp::ScrollY => 0.0,
                _ => continue,
            }
        } else {
            0.0
        };
        active_inputs.push((
            binding,
            ScrollProgramInput {
                track_id: track.id,
                target_value: binding.target,
                source: binding.source,
                paint_base,
            },
        ));
    }
    if active_inputs.is_empty() {
        return Ok(Vec::new());
    }

    // Merge all active scroll inputs into one unified scroll program so multi-scroll derived fan-in
    // evaluates atomically in a single topological pass without stale cross-program snapshots.
    let source_ids: Vec<ValueId> = active_inputs.iter().map(|(_, i)| i.target_value).collect();
    let driven_list = tree.motion.graph_engine.graph.dependent_values(&source_ids);
    let driven = ValueMask::from_values(&driven_list);

    // Check shared timeline overlap: if any driven derived value also depends on an active timeline,
    // fall back to the single authoritative UI MotionGraph.
    for entry in &tree.motion.graph_engine.timelines {
        let tl_driven = ValueMask::from_values(
            &tree
                .motion
                .graph_engine
                .graph
                .dependent_values(&entry.timeline.targets),
        );
        if let Some(&overlap) = driven_list.iter().find(|&&v| tl_driven.contains(v)) {
            return Err(ScrollProgramBlock::SharedTimelineSource {
                scroll_node: active_inputs[0].0.scroll_node,
                value: overlap,
            });
        }
    }

    let mut resolved = Vec::new();
    for binding in &tree.motion.graph_engine.bindings {
        if !driven.contains(binding.value) {
            continue;
        }
        let MotionBindingTarget::View { node, prop } = binding.target;
        let Some(targets) = resolve_program_binding_targets(tree, node, prop) else {
            return Err(ScrollProgramBlock::UnsupportedBindingProp {
                scroll_node: active_inputs[0].0.scroll_node,
                target_node: node,
            });
        };
        for (layer, comp_prop, transform) in targets.into_iter().flatten() {
            // Check write conflict against existing tracks, legacy scroll_bindings, and timeline programs.
            for track in tracks {
                if track.layer == layer && compositor_props_conflict(track.prop, comp_prop) {
                    return Err(ScrollProgramBlock::LayerWriteConflict {
                        scroll_node: active_inputs[0].0.scroll_node,
                        layer,
                        prop: comp_prop,
                    });
                }
                for sb in track.scroll_bindings.iter() {
                    let sb_prop = match sb.prop {
                        crate::scene::ScrollTargetProp::TranslateX => {
                            Some(CompositorProp::TranslateX)
                        }
                        crate::scene::ScrollTargetProp::TranslateY => {
                            Some(CompositorProp::TranslateY)
                        }
                        crate::scene::ScrollTargetProp::Scale => Some(CompositorProp::Scale),
                        crate::scene::ScrollTargetProp::ScaleX => Some(CompositorProp::ScaleX),
                        crate::scene::ScrollTargetProp::ScaleY => Some(CompositorProp::ScaleY),
                        crate::scene::ScrollTargetProp::Rotate => Some(CompositorProp::Rotate),
                        crate::scene::ScrollTargetProp::Opacity => Some(CompositorProp::Opacity),
                        crate::scene::ScrollTargetProp::ShaderUniform(s) => {
                            Some(CompositorProp::ShaderUniform(s))
                        }
                        _ => None,
                    };
                    if sb.layer == layer
                        && sb_prop.is_some_and(|p| compositor_props_conflict(p, comp_prop))
                    {
                        return Err(ScrollProgramBlock::LayerWriteConflict {
                            scroll_node: active_inputs[0].0.scroll_node,
                            layer,
                            prop: comp_prop,
                        });
                    }
                }
            }
            for prog in programs {
                if prog
                    .bindings
                    .iter()
                    .any(|pb| pb.layer == layer && compositor_props_conflict(pb.prop, comp_prop))
                {
                    return Err(ScrollProgramBlock::LayerWriteConflict {
                        scroll_node: active_inputs[0].0.scroll_node,
                        layer,
                        prop: comp_prop,
                    });
                }
            }
            resolved.push(ProgramBinding {
                value: binding.value,
                layer,
                prop: comp_prop,
                transform,
            });
        }
    }

    if resolved.is_empty() {
        return Ok(Vec::new());
    }

    let mut inputs: Vec<ScrollProgramInput> = active_inputs.iter().map(|(_, i)| *i).collect();
    let id = stable_scroll_program_id(&inputs, &tree.motion.graph_engine.scroll_values);
    let topology_version = tree.motion.graph_engine.scroll_topology_version;
    let (graph, remap) = tree
        .motion
        .graph_engine
        .graph
        .compile_dense_subgraph(&source_ids);
    for input in &mut inputs {
        let Some(&dense) = remap.get(&input.target_value) else {
            return Err(ScrollProgramBlock::UnsupportedBindingProp {
                scroll_node: active_inputs[0].0.scroll_node,
                target_node: active_inputs[0].0.scroll_node,
            });
        };
        input.target_value = dense;
    }
    for binding in &mut resolved {
        let Some(&dense) = remap.get(&binding.value) else {
            return Err(ScrollProgramBlock::UnsupportedBindingProp {
                scroll_node: active_inputs[0].0.scroll_node,
                target_node: active_inputs[0].0.scroll_node,
            });
        };
        binding.value = dense;
    }
    Ok(vec![CompositorScrollProgram {
        id,
        topology_version,
        inputs: Arc::from(inputs),
        graph,
        bindings: Arc::from(resolved),
    }])
}

/// Commits Raster's latest [`CompositorScrollProgramSample`]s (source base values + `DiffClamp`
/// states) back into the UI `MotionGraph` on handoff.
pub(in crate::tree) fn commit_compositor_scroll_programs(
    tree: &mut Tree,
    samples: &[CompositorScrollProgramSample],
) {
    if samples.is_empty() {
        return;
    }
    for sample in samples {
        for &(value_id, base_scalar) in &sample.source_values {
            let _ = tree.motion.graph_engine.graph.set(value_id, base_scalar);
        }
        tree.motion
            .graph_engine
            .graph
            .restore_diff_clamp_states(&sample.diff_clamp_states);
    }
    flush_motion_graph_bindings(tree);
}

enum ProgramCompile {
    Compiled(Box<CompositorProgram>),
    Unbound,
    Blocked,
}

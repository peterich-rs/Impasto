//! Native `MotionGraph`, `MotionBinding`, and `MotionTimeline` engine owned by [`Tree`].

use std::sync::Arc;

use crate::Error;
use crate::motion::{
    ActiveTimeline, AnimProp, DerivedOp, MotionEndReason, MotionGraph, ScrollAxis, StartPolicy,
    TimelineId, TimelineSpec, TimelineTick, ValueId,
};
use crate::scene::{
    CompositorProgram, CompositorProgramSample, CompositorProp, LayerKind, ProgramBinding,
};

use super::picture_id::child_picture_id;
use super::{NodeId, Tree};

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
    pub(super) axis: ScrollAxis,
    pub(super) target: ValueId,
}

#[derive(Clone, Debug)]
pub(super) struct ActiveTimelineEntry {
    pub(super) timeline: ActiveTimeline,
    pub(super) owned_values: Vec<ValueId>,
    pub(super) owned_bindings: Vec<MotionBindingId>,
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
    pub(super) programs_stale: bool,
}

impl MotionGraphEngine {
    pub(super) fn new() -> Self {
        Self::default()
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
        let driven = self.graph.dependent_values(targets);
        self.bindings.iter().any(|b| driven.contains(&b.value))
    }

    pub(super) fn active_binding_nodes(&self) -> Vec<NodeId> {
        if self.timelines.is_empty() || self.bindings.is_empty() {
            return Vec::new();
        }
        let mut nodes = Vec::new();
        for entry in &self.timelines {
            let driven = self.graph.dependent_values(&entry.timeline.targets);
            for binding in &self.bindings {
                if driven.contains(&binding.value) {
                    let MotionBindingTarget::View { node, .. } = binding.target;
                    if !nodes.contains(&node) {
                        nodes.push(node);
                    }
                }
            }
        }
        nodes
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
            self.programs_stale = true;
        }

        // Terminate timelines whose direct or transitively derived bindings targeted the retired
        // node when zero live bindings remain on any of their transitive dependents.
        if !removed_values.is_empty() {
            let mut idx = 0;
            while idx < self.timelines.len() {
                let driven = self
                    .graph
                    .dependent_values(&self.timelines[idx].timeline.targets);
                let touched_removed = driven.iter().any(|val| removed_values.contains(val));
                let has_remaining_binding = self
                    .bindings
                    .iter()
                    .any(|binding| driven.contains(&binding.value));
                let owned_removed = !self.timelines[idx].owned_values.is_empty()
                    && self.timelines[idx]
                        .owned_values
                        .iter()
                        .all(|val| removed_values.contains(val));
                if (touched_removed && !has_remaining_binding) || owned_removed {
                    let removed = self.timelines.remove(idx);
                    self.release_entry_resources(&removed);
                    self.timeline_ends.push(TimelineEndEvent {
                        id: removed.timeline.id,
                        finished: false,
                        reason: MotionEndReason::TargetRemoved,
                    });
                    self.programs_stale = true;
                } else {
                    idx += 1;
                }
            }
        }
    }
}

impl Tree {
    /// Creates a mutable native scalar `MotionValue` slot.
    pub fn create_motion_value(&mut self, initial: f32) -> ValueId {
        self.motion.graph_engine.graph.create_value(initial)
    }

    /// Creates a pure native `DerivedValue` node in the tree's `MotionGraph`.
    pub fn create_derived_value(&mut self, op: DerivedOp) -> Option<ValueId> {
        self.motion.graph_engine.graph.create_derived(op)
    }

    /// Releases a `MotionValue` or `DerivedValue`, removing its bindings and interrupting
    /// timelines that exclusively own or target it.
    pub fn release_motion_value(&mut self, id: ValueId) {
        let engine = &mut self.motion.graph_engine;
        engine.bindings.retain(|b| b.value != id);
        engine.scroll_values.retain(|b| b.target != id);
        let mut idx = 0;
        while idx < engine.timelines.len() {
            if engine.timelines[idx].timeline.targets.contains(&id) {
                let removed = engine.timelines.remove(idx);
                engine.release_entry_resources(&removed);
                engine.timeline_ends.push(TimelineEndEvent {
                    id: removed.timeline.id,
                    finished: false,
                    reason: MotionEndReason::TargetRemoved,
                });
                engine.programs_stale = true;
            } else {
                idx += 1;
            }
        }
        engine.graph.release(id);
        engine.programs_stale = true;
    }

    /// Reads the current live scalar value of a view/shader property in normalized public units
    /// (`opacity` in `0.0..=1.0`, `rotate` in radians).
    pub fn read_motion_prop(&self, node: NodeId, prop: AnimProp) -> f32 {
        match prop {
            AnimProp::TranslateX => self.node(node).map_or(0.0, |n| n.transform().translate_x),
            AnimProp::TranslateY => self.node(node).map_or(0.0, |n| n.transform().translate_y),
            AnimProp::Rotate => self.node(node).map_or(0.0, |n| n.transform().rotate_rad),
            AnimProp::Scale | AnimProp::ScaleX => {
                self.node(node).map_or(1.0, |n| n.transform().scale_x)
            }
            AnimProp::ScaleY => self.node(node).map_or(1.0, |n| n.transform().scale_y),
            AnimProp::Opacity => self
                .node(node)
                .map_or(1.0, |n| f32::from(n.alpha().unwrap_or(255)) / 255.0),
            AnimProp::BorderRadius => self.node(node).map_or(0.0, |n| n.corner_radius()),
            AnimProp::ShaderUniform(slot) => self
                .scene
                .shader_effects
                .get(&node)
                .and_then(|effect| {
                    let offset = usize::from(slot) * size_of::<f32>();
                    let bytes: [u8; 4] =
                        effect.uniforms.get(offset..offset + 4)?.try_into().ok()?;
                    Some(f32::from_le_bytes(bytes))
                })
                .unwrap_or(0.0),
            _ => 0.0,
        }
    }

    /// Reads the current evaluated scalar value of a `MotionValue` or `DerivedValue`.
    pub fn motion_value_get(&self, id: ValueId) -> Option<f32> {
        self.motion.graph_engine.graph.get(id)
    }

    /// Writes a scalar value into a `MotionValue`, evaluates dirty derived nodes, and applies
    /// every bound View/Shader target immediately.
    pub fn motion_value_set(&mut self, id: ValueId, value: f32) {
        if self.motion.graph_engine.graph.set(id, value) {
            self.motion.graph_engine.programs_stale = true;
            self.flush_motion_graph_bindings();
        }
    }

    pub fn motion_value_set_offset(&mut self, id: ValueId, offset: f32) {
        if self.motion.graph_engine.graph.set_offset(id, offset) {
            self.motion.graph_engine.programs_stale = true;
            self.flush_motion_graph_bindings();
        }
    }

    pub fn motion_value_flatten_offset(&mut self, id: ValueId) {
        self.motion.graph_engine.graph.flatten_offset(id);
    }

    pub fn motion_value_extract_offset(&mut self, id: ValueId) {
        self.motion.graph_engine.graph.extract_offset(id);
    }

    /// Binds a `MotionValue` / `DerivedValue` directly to a View or Shader property.
    ///
    /// Note: `AnimProp::Opacity` uses normalized `0.0..=1.0` in `MotionGraph` and maps to
    /// `0..=255` alpha at layer/node write time.
    pub fn bind_motion(
        &mut self,
        value: ValueId,
        node: NodeId,
        prop: AnimProp,
    ) -> Result<MotionBindingId, Error> {
        self.node(node)?;
        if !self.motion.graph_engine.graph.is_live(value) {
            return Err(Error::BadNumber);
        }
        // Remove any prior binding to the same (node, conflicting prop) to prevent fighting writes.
        self.motion.graph_engine.bindings.retain(|b| {
            let MotionBindingTarget::View {
                node: b_node,
                prop: b_prop,
            } = b.target;
            !(b_node == node && b_prop.conflicts(prop))
        });
        let id = self.motion.graph_engine.alloc_binding_id();
        self.motion.graph_engine.bindings.push(MotionBindingEntry {
            id,
            value,
            target: MotionBindingTarget::View { node, prop },
        });
        self.motion.graph_engine.programs_stale = true;
        self.scene.bump_layer_epoch();
        self.mark_paint();
        if let Some(current) = self.motion.graph_engine.graph.get(value) {
            self.apply_graph_binding(node, prop, current);
        }
        Ok(id)
    }

    pub fn unbind_motion(&mut self, id: MotionBindingId) {
        let engine = &mut self.motion.graph_engine;
        let before = engine.bindings.len();
        engine.bindings.retain(|b| b.id != id);
        let before_scroll = engine.scroll_values.len();
        engine.scroll_values.retain(|b| b.id != id);
        if engine.bindings.len() != before || engine.scroll_values.len() != before_scroll {
            engine.programs_stale = true;
        }
    }

    /// Binds a Scroll node's live offset (`Horizontal` -> x, `Vertical` -> y) into a `MotionValue`.
    pub fn bind_scroll_value(
        &mut self,
        scroll_node: NodeId,
        axis: ScrollAxis,
        target: ValueId,
    ) -> Result<MotionBindingId, Error> {
        self.node(scroll_node)?;
        if !self.motion.graph_engine.graph.is_live(target) {
            return Err(Error::BadNumber);
        }
        let id = self.motion.graph_engine.alloc_binding_id();
        self.motion
            .graph_engine
            .scroll_values
            .push(ScrollValueBinding {
                id,
                scroll_node,
                axis,
                target,
            });
        self.sync_scroll_value_bindings();
        Ok(id)
    }

    /// Starts an immutable [`TimelineSpec`] on the tree's motion clock.
    pub fn play_timeline(
        &mut self,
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
        while idx < self.motion.graph_engine.timelines.len() {
            let conflicts = self.motion.graph_engine.timelines[idx]
                .timeline
                .targets
                .iter()
                .any(|t| targets.contains(t));
            if conflicts {
                let removed = self.motion.graph_engine.timelines.remove(idx);
                self.motion.graph_engine.release_entry_resources(&removed);
                self.motion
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

        let id = self.motion.graph_engine.alloc_timeline_id();
        let started_ms = self.motion.clock_ms;
        let timeline = ActiveTimeline::new(id, &spec, started_ms, start_policy, frame_rate_hz);
        self.motion
            .graph_engine
            .timelines
            .push(ActiveTimelineEntry {
                timeline,
                owned_values,
                owned_bindings,
            });
        self.motion.graph_engine.programs_stale = true;
        self.scene.bump_layer_epoch();
        self.mark_paint();
        id
    }

    /// Stops an active timeline (`finished: false`, `reason: Cancelled`).
    pub fn stop_timeline(&mut self, id: TimelineId) {
        let Some(pos) = self
            .motion
            .graph_engine
            .timelines
            .iter()
            .position(|entry| entry.timeline.id == id)
        else {
            return;
        };
        let removed = self.motion.graph_engine.timelines.remove(pos);
        self.motion.graph_engine.release_entry_resources(&removed);
        self.motion
            .graph_engine
            .timeline_ends
            .push(TimelineEndEvent {
                id,
                finished: false,
                reason: MotionEndReason::Cancelled,
            });
        self.motion.graph_engine.programs_stale = true;
    }

    /// Forces a finite timeline to its end state (`finished: true`, `reason: Completed`),
    /// or stops an infinite loop cleanly (`finished: false`).
    pub fn finish_timeline(&mut self, id: TimelineId) {
        let Some(pos) = self
            .motion
            .graph_engine
            .timelines
            .iter()
            .position(|entry| entry.timeline.id == id)
        else {
            return;
        };
        let mut entry = self.motion.graph_engine.timelines.remove(pos);
        let finished = entry.timeline.finish(
            &mut self.motion.graph_engine.graph,
            MotionEndReason::Completed,
        );
        self.flush_motion_graph_bindings();
        self.motion.graph_engine.release_entry_resources(&entry);
        self.motion
            .graph_engine
            .timeline_ends
            .push(TimelineEndEvent {
                id,
                finished,
                reason: MotionEndReason::Completed,
            });
        self.motion.graph_engine.programs_stale = true;
    }

    /// Whether any timeline termination events are waiting to be drained.
    pub fn has_timeline_end_events(&self) -> bool {
        !self.motion.graph_engine.timeline_ends.is_empty()
    }

    /// Drains all completed/cancelled/interrupted/removed/reduced timeline events.
    pub fn take_timeline_end_events(&mut self) -> Vec<TimelineEndEvent> {
        std::mem::take(&mut self.motion.graph_engine.timeline_ends)
    }

    /// Earliest finite completion deadline (in motion clock ms). Returns `None` if no finite
    /// timelines or motions are active (infinite loops never arm background deadline timers).
    pub fn next_motion_deadline_ms(&self) -> Option<f64> {
        let mut earliest: Option<f64> = None;
        for entry in &self.motion.graph_engine.timelines {
            if let Some(deadline) = entry.timeline.deadline_ms() {
                earliest = Some(earliest.map_or(deadline, |cur| cur.min(deadline)));
            }
        }
        for motion in &self.motion.motions {
            if let Some(curve) = motion.simulation.compositor_curve() {
                let deadline = motion.started_ms + curve.expected_end_ms();
                if deadline.is_finite() {
                    earliest = Some(earliest.map_or(deadline, |cur| cur.min(deadline)));
                }
            }
        }
        earliest
    }

    /// Highest explicitly requested frame rate (Hz) across active timelines.
    pub fn active_timeline_frame_rate_hz(&self) -> Option<f32> {
        self.motion
            .graph_engine
            .timelines
            .iter()
            .filter_map(|entry| entry.timeline.frame_rate_hz)
            .reduce(f32::max)
    }

    pub fn live_motion_value_count(&self) -> usize {
        self.motion.graph_engine.graph.live_count()
    }

    pub fn active_timeline_count(&self) -> usize {
        self.motion.graph_engine.timelines.len()
    }

    pub(super) fn sync_scroll_value_bindings(&mut self) {
        let len = self.motion.graph_engine.scroll_values.len();
        if len == 0 {
            return;
        }
        let mut changed = false;
        for i in 0..len {
            let binding = self.motion.graph_engine.scroll_values[i];
            let Ok((x, y)) = self.scroll_offset(binding.scroll_node) else {
                continue;
            };
            let value = match binding.axis {
                ScrollAxis::Horizontal => x,
                ScrollAxis::Vertical | ScrollAxis::Both => y,
            };
            if self.motion.graph_engine.graph.set(binding.target, value) {
                changed = true;
            }
        }
        if changed {
            self.flush_motion_graph_bindings();
        }
    }

    pub(super) fn tick_motion_graph(&mut self, target_ms: f64) {
        self.sync_scroll_value_bindings();
        if self.motion.graph_engine.timelines.is_empty() {
            return;
        }
        let mut idx = 0;
        let mut finished_entries = Vec::new();
        while idx < self.motion.graph_engine.timelines.len() {
            let outcome = self.motion.graph_engine.timelines[idx]
                .timeline
                .tick(target_ms, &mut self.motion.graph_engine.graph);
            if outcome == TimelineTick::Completed {
                finished_entries.push(self.motion.graph_engine.timelines.remove(idx));
            } else {
                idx += 1;
            }
        }
        self.flush_motion_graph_bindings();
        if !finished_entries.is_empty() {
            self.motion.graph_engine.programs_stale = true;
            for entry in finished_entries {
                self.motion.graph_engine.release_entry_resources(&entry);
                self.motion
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

    pub(super) fn finish_motion_graph(&mut self, reason: MotionEndReason) {
        let entries = std::mem::take(&mut self.motion.graph_engine.timelines);
        if entries.is_empty() {
            return;
        }
        self.motion.graph_engine.programs_stale = true;
        let mut results = Vec::with_capacity(entries.len());
        for mut entry in entries {
            let finished = entry
                .timeline
                .finish(&mut self.motion.graph_engine.graph, reason);
            results.push((entry, finished));
        }
        // Apply final values to bound View/Shader targets BEFORE releasing anonymous bindings/values!
        self.flush_motion_graph_bindings();
        for (entry, finished) in results {
            self.motion.graph_engine.release_entry_resources(&entry);
            self.motion
                .graph_engine
                .timeline_ends
                .push(TimelineEndEvent {
                    id: entry.timeline.id,
                    finished,
                    reason,
                });
        }
    }

    pub(super) fn flush_motion_graph_bindings(&mut self) {
        let touched = self.motion.graph_engine.graph.evaluate_dirty();
        if touched.is_empty() {
            return;
        }
        let mut writes = Vec::new();
        for binding in &self.motion.graph_engine.bindings {
            if touched.contains(&binding.value)
                && let Some(val) = self.motion.graph_engine.graph.get(binding.value)
            {
                let MotionBindingTarget::View { node, prop } = binding.target;
                writes.push((node, prop, val));
            }
        }
        for (node, prop, val) in writes {
            self.apply_graph_binding(node, prop, val);
        }
    }

    fn apply_graph_binding(&mut self, node: NodeId, prop: AnimProp, value: f32) {
        let engine_value = match prop {
            // Public MotionGraph opacity is 0.0..=1.0; Tree::apply_motion expects 0.0..=255.0.
            AnimProp::Opacity => value.clamp(0.0, 1.0) * 255.0,
            _ => value,
        };
        let _ = self.apply_motion(node, prop, engine_value, None);
    }

    /// Marks `MotionLayers` flags so nodes bound via `bind_motion` always emit compositable
    /// transform/opacity layers (even when initial opacity is 0 or transform is identity!).
    pub(super) fn mark_motion_graph_layers(&mut self) {
        for binding in &self.motion.graph_engine.bindings {
            let MotionBindingTarget::View { node, prop } = binding.target;
            let layers = self.scene.motion_layers.entry(node).or_default();
            match prop {
                AnimProp::Opacity => layers.transition_opacity = true,
                AnimProp::TranslateX
                | AnimProp::TranslateY
                | AnimProp::Rotate
                | AnimProp::Scale
                | AnimProp::ScaleX
                | AnimProp::ScaleY => layers.linked_transform = true,
                _ => {}
            }
        }
    }

    /// Compiles eligible active [`ActiveTimeline`]s into Raster-autonomous [`CompositorProgram`]s.
    ///
    /// Pure-script timelines with zero live node bindings are skipped so they never poison
    /// unrelated off-thread tracks or scrolls.
    pub(super) fn build_compositor_programs(&mut self) -> Vec<CompositorProgram> {
        self.motion.graph_engine.programs_stale = false;
        if self.motion.graph_engine.timelines.is_empty() || self.platform_view_conflict().is_some()
        {
            return Vec::new();
        }
        let mut programs = Vec::with_capacity(self.motion.graph_engine.timelines.len());
        for entry in &self.motion.graph_engine.timelines {
            match self.compile_compositor_program(entry) {
                ProgramCompile::Compiled(program) => programs.push(*program),
                ProgramCompile::Unbound => continue,
                ProgramCompile::Blocked => return Vec::new(),
            }
        }
        programs
    }

    fn compile_compositor_program(&self, entry: &ActiveTimelineEntry) -> ProgramCompile {
        let driven = self
            .motion
            .graph_engine
            .graph
            .dependent_values(&entry.timeline.targets);
        let mut resolved = Vec::new();
        for binding in &self.motion.graph_engine.bindings {
            if !driven.contains(&binding.value) {
                continue;
            }
            let MotionBindingTarget::View { node, prop } = binding.target;
            let Some((layer, comp_prop, transform)) =
                self.resolve_program_binding_target(node, prop)
            else {
                return ProgramCompile::Blocked;
            };
            resolved.push(ProgramBinding {
                value: binding.value,
                layer,
                prop: comp_prop,
                transform,
            });
        }
        if resolved.is_empty() {
            return ProgramCompile::Unbound;
        }
        ProgramCompile::Compiled(Box::new(CompositorProgram {
            id: entry.timeline.id,
            timeline: entry.timeline.clone(),
            graph: self
                .motion
                .graph_engine
                .graph
                .extract_subgraph(&entry.timeline.targets),
            bindings: Arc::from(resolved),
            started_ms: entry.timeline.started_ms,
            expected_end_ms: entry.timeline.deadline_ms(),
        }))
    }

    fn resolve_program_binding_target(
        &self,
        node: NodeId,
        prop: AnimProp,
    ) -> Option<(
        crate::scene::LayerId,
        CompositorProp,
        Option<crate::scene::CompositorTransform>,
    )> {
        let layers = self.scene.motion_layers.get(&node)?;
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
                if self.node(node).ok()?.first_child().is_some() {
                    return None;
                }
                let picture = self.scene.pictures.get(&node)?;
                if !picture
                    .commands()
                    .iter()
                    .any(|cmd| matches!(cmd, crate::scene::Command::ShaderEffect { .. }))
                {
                    return None;
                }
                let picture_id = child_picture_id(node);
                let layer = self.scene.layers.layers.iter().position(|layer| {
                    matches!(layer.kind, LayerKind::Picture { picture } if picture == picture_id)
                })?;
                Some((
                    crate::scene::LayerId(crate::cast::u32_from_usize(layer)),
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
    pub(super) fn commit_compositor_programs(
        &mut self,
        target_ms: f64,
        samples: &[CompositorProgramSample],
    ) {
        if samples.is_empty() {
            return;
        }
        self.set_motion_clock(target_ms);
        for sample in samples {
            if let Some(entry) = self
                .motion
                .graph_engine
                .timelines
                .iter_mut()
                .find(|entry| entry.timeline.id == sample.id)
            {
                entry.timeline = sample.timeline_state.clone();
            }
            for &(value_id, value, vel_per_sec) in &sample.source_values {
                self.motion
                    .graph_engine
                    .graph
                    .set_with_velocity(value_id, value, vel_per_sec);
            }
            self.motion
                .graph_engine
                .graph
                .restore_diff_clamp_states(&sample.diff_clamp_states);
        }
        self.flush_motion_graph_bindings();
    }

    pub(in crate::tree) fn graph_bound_props(&self, node: NodeId) -> Vec<AnimProp> {
        let mut props = Vec::new();
        for binding in &self.motion.graph_engine.bindings {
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

enum ProgramCompile {
    Compiled(Box<CompositorProgram>),
    Unbound,
    Blocked,
}

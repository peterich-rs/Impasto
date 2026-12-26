//! Autonomous off-thread animation programs evaluated directly by the Raster queue.
//!
//! Unlike single-curve [`super::CompositorTrack`]s, a [`CompositorProgram`] carries a pure-data
//! snapshot of an [`ActiveTimeline`] plus its [`MotionGraph`] subgraph and [`ProgramBinding`]s,
//! allowing Raster to execute `Sequence`, `Parallel`, `Stagger`, `Loop`, `Keyframes`, and
//! derived value expressions without waking the UI thread on stage boundaries.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use crate::motion::{
    ActiveTimeline, CompiledSubgraph, TimelineId, TimelineTick, ValueId, opacity_to_alpha_u8,
};

use super::{
    CompositorProp, CompositorSample, CompositorTrackId, CompositorTransform, Layer, LayerId,
    LayerKind, ScrollValueSource, TransformAccumulator,
};

/// Binds a [`ValueId`] in a [`CompositorProgram`]'s [`MotionGraph`] to a composited layer target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProgramBinding {
    pub value: ValueId,
    pub layer: LayerId,
    pub prop: CompositorProp,
    pub transform: Option<CompositorTransform>,
}

/// Sampled values emitted by a [`CompositorProgram`] at a specific vsync timestamp.
#[derive(Clone, Debug, PartialEq)]
pub struct CompositorProgramSample {
    pub id: TimelineId,
    /// `(ValueId, scalar_value, velocity_per_sec)` for every driven source value in the program.
    pub source_values: Vec<(ValueId, f32, f32)>,
    /// Evaluated values matching `program.bindings` in order.
    pub binding_values: Vec<f32>,
    /// Updated timeline state persisted across frames and restored on UI handoff.
    pub timeline_state: ActiveTimeline,
    /// Updated `(ValueId, state, last_input)` snapshots for any `DiffClamp` nodes in the program.
    pub diff_clamp_states: Vec<(ValueId, f32, Option<f32>)>,
}

/// Stateful off-thread runner for a [`CompositorProgram`].
///
/// Mutates its internal [`ActiveTimeline`] and [`MotionGraph`] in place across vsync frames so
/// `StartPolicy::FirstDisplayFrame`, `Spring`/`Decay` completion timestamps, and `DiffClamp`
/// path history never rewind or freeze.
#[derive(Clone, Debug)]
pub struct CompositorProgramRunner {
    id: TimelineId,
    timeline: ActiveTimeline,
    subgraph: CompiledSubgraph,
    bindings: Arc<[ProgramBinding]>,
    binding_values: Vec<f32>,
}

impl CompositorProgramRunner {
    pub fn new(program: &CompositorProgram) -> Self {
        Self {
            id: program.id,
            timeline: program.timeline.clone(),
            subgraph: program.graph.clone(),
            bindings: Arc::clone(&program.bindings),
            binding_values: vec![0.0; program.bindings.len()],
        }
    }

    pub fn id(&self) -> TimelineId {
        self.id
    }

    pub fn bindings(&self) -> &[ProgramBinding] {
        &self.bindings
    }

    pub fn binding_values(&self) -> &[f32] {
        &self.binding_values
    }

    /// Steady-state zero-alloc vsync step: advances `self.timeline` (with in-place `Loop` reset)
    /// and `self.subgraph.graph_mut().evaluate_dirty_quiet()`, updating `self.binding_values` in place.
    pub fn step(&mut self, target_ms: f64) -> Option<&[f32]> {
        if !target_ms.is_finite() {
            return None;
        }
        let tick = self.timeline.tick(target_ms, self.subgraph.graph_mut());
        self.subgraph.graph_mut().evaluate_dirty_quiet();
        if tick == TimelineTick::Completed {
            return None;
        }
        for (slot, binding) in self.binding_values.iter_mut().zip(self.bindings.iter()) {
            let value = self.subgraph.graph().get(binding.value)?;
            if !value.is_finite() {
                return None;
            }
            *slot = value;
        }
        Some(&self.binding_values)
    }

    /// Writes the current runner state into a reusable handoff buffer, mapping dense `0..K` IDs
    /// back to UI [`ValueId`]s.
    pub fn export_handoff_into(&self, out: &mut CompositorProgramSample) {
        out.id = self.id;
        out.binding_values.clear();
        out.binding_values.extend_from_slice(&self.binding_values);
        out.source_values.clear();
        for &target in &self.timeline.targets {
            if let Some(val) = self.subgraph.graph().get(target)
                && val.is_finite()
            {
                out.source_values.push((
                    self.subgraph.original_id(target),
                    val,
                    self.subgraph.graph().velocity(target),
                ));
            }
        }
        out.timeline_state.clone_from(&self.timeline);
        out.timeline_state
            .remap_value_ids(|id| self.subgraph.original_id(id));
        self.subgraph
            .diff_clamp_states_original_into(&mut out.diff_clamp_states);
    }

    /// Exports the current runner state as a newly allocated [`CompositorProgramSample`].
    pub fn export_handoff(&self) -> CompositorProgramSample {
        let mut timeline_state = self.timeline.clone();
        timeline_state.remap_value_ids(|id| self.subgraph.original_id(id));
        let mut sample = CompositorProgramSample {
            id: self.id,
            source_values: Vec::with_capacity(self.timeline.targets.len()),
            binding_values: Vec::with_capacity(self.binding_values.len()),
            timeline_state,
            diff_clamp_states: Vec::new(),
        };
        sample
            .binding_values
            .extend_from_slice(&self.binding_values);
        for &target in &self.timeline.targets {
            if let Some(val) = self.subgraph.graph().get(target)
                && val.is_finite()
            {
                sample.source_values.push((
                    self.subgraph.original_id(target),
                    val,
                    self.subgraph.graph().velocity(target),
                ));
            }
        }
        self.subgraph
            .diff_clamp_states_original_into(&mut sample.diff_clamp_states);
        sample
    }

    /// Advances the runner to `target_ms`.
    ///
    /// Returns `Some(sample)` while the program remains running (including across multi-stage
    /// `Sequence` / `Stagger` / `Loop` transitions). Returns `None` when a finite program
    /// completes or encounters non-finite values, handing control back to the UI thread for
    /// final completion settlement and Promise resolution.
    pub fn sample(&mut self, target_ms: f64) -> Option<CompositorProgramSample> {
        self.step(target_ms)?;
        Some(self.export_handoff())
    }
}

/// Self-contained off-thread animation program snapshot shipped on [`super::LayerTree`].
#[derive(Clone, Debug, PartialEq)]
pub struct CompositorProgram {
    pub id: TimelineId,
    pub timeline: ActiveTimeline,
    pub graph: CompiledSubgraph,
    pub bindings: Arc<[ProgramBinding]>,
    pub started_ms: f64,
    pub expected_end_ms: Option<f64>,
}

impl CompositorProgram {
    /// Stateless single-shot evaluation helper; Raster uses [`CompositorProgramRunner`] so state
    /// advances cleanly across frames.
    pub fn sample(&self, target_ms: f64) -> Option<CompositorProgramSample> {
        CompositorProgramRunner::new(self).sample(target_ms)
    }
}

/// Routes one active scroll/overscroll [`super::CompositorTrack`] sample into a `MotionGraph`
/// mutable source slot inside a [`CompositorScrollProgram`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollProgramInput {
    pub track_id: CompositorTrackId,
    pub target_value: ValueId,
    pub source: ScrollValueSource,
    /// Static complementary component when `source` is `PaintX | PaintY`:
    /// `0.0` on a clamped scroll track (overscroll is 0) or `track.overscroll_base` on a rebound track.
    pub paint_base: f32,
}

/// Self-contained scroll-driven `MotionGraph` subgraph shipped on [`super::LayerTree`].
#[derive(Clone, Debug, PartialEq)]
pub struct CompositorScrollProgram {
    /// Stable logical identifier derived from the sorted `(scroll_node, source, target_value)` set.
    pub id: u64,
    /// Incremented whenever the underlying `MotionGraph` subgraph topology or static inputs change.
    pub topology_version: u64,
    pub inputs: Arc<[ScrollProgramInput]>,
    pub graph: CompiledSubgraph,
    pub bindings: Arc<[ProgramBinding]>,
}

/// Sampled outputs of a [`CompositorScrollProgram`] committed back to UI on handoff.
#[derive(Clone, Debug, PartialEq)]
pub struct CompositorScrollProgramSample {
    pub id: u64,
    /// `(source_value_id, base_scalar)` excluding additive `offset` so UI commit never double-adds.
    pub source_values: Vec<(ValueId, f32)>,
    pub binding_values: Vec<f32>,
    pub diff_clamp_states: Vec<(ValueId, f32, Option<f32>)>,
}

/// Stateful Raster runner for a [`CompositorScrollProgram`], preserving `DiffClamp` history across frames.
#[derive(Clone, Debug)]
pub struct CompositorScrollProgramRunner {
    id: u64,
    topology_version: u64,
    inputs: Arc<[ScrollProgramInput]>,
    subgraph: CompiledSubgraph,
    bindings: Arc<[ProgramBinding]>,
    source_values: Vec<(ValueId, f32)>,
    binding_values: Vec<f32>,
}

impl CompositorScrollProgramRunner {
    pub fn new(program: &CompositorScrollProgram) -> Self {
        Self {
            id: program.id,
            topology_version: program.topology_version,
            inputs: Arc::clone(&program.inputs),
            subgraph: program.graph.clone(),
            bindings: Arc::clone(&program.bindings),
            source_values: program
                .inputs
                .iter()
                .map(|input| (program.graph.original_id(input.target_value), 0.0))
                .collect(),
            binding_values: vec![0.0; program.bindings.len()],
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn topology_version(&self) -> u64 {
        self.topology_version
    }

    pub fn bindings(&self) -> &[ProgramBinding] {
        &self.bindings
    }

    pub fn binding_values(&self) -> &[f32] {
        &self.binding_values
    }

    pub fn diff_clamp_states(&self) -> Vec<(ValueId, f32, Option<f32>)> {
        self.subgraph.diff_clamp_states_original()
    }

    /// Rebuilds the runner for a new list window while preserving compatible `DiffClamp` history.
    pub fn transfer_history_to(&self, next: &CompositorScrollProgram) -> Self {
        let mut runner = Self::new(next);
        if self.id == next.id && self.topology_version == next.topology_version {
            let states = self.subgraph.diff_clamp_states_original();
            if !states.is_empty() {
                runner.subgraph.restore_diff_clamp_states_original(&states);
            }
        }
        runner
    }

    /// Steady-state zero-alloc step feeding the latest track samples into all inputs and
    /// evaluating the dense subgraph in place.
    pub fn step(&mut self, track_samples: &[CompositorSample]) -> Option<&[f32]> {
        for (slot, input) in self.source_values.iter_mut().zip(self.inputs.iter()) {
            let sample = track_samples.iter().find(|s| s.id == input.track_id)?;
            if !sample.value.is_finite() || !input.paint_base.is_finite() {
                return None;
            }
            let scalar = if input.source.is_paint() {
                sample.value + input.paint_base
            } else {
                sample.value
            };
            if !scalar.is_finite() || !self.subgraph.graph().is_source(input.target_value) {
                return None;
            }
            let _ = self.subgraph.graph_mut().set(input.target_value, scalar);
            slot.1 = scalar;
        }
        self.subgraph.graph_mut().evaluate_dirty_quiet();
        for (slot, binding) in self.binding_values.iter_mut().zip(self.bindings.iter()) {
            let value = self.subgraph.graph().get(binding.value)?;
            if !value.is_finite() {
                return None;
            }
            *slot = value;
        }
        Some(&self.binding_values)
    }

    /// Writes the current scroll runner state into a reusable handoff buffer.
    pub fn export_handoff_into(&self, out: &mut CompositorScrollProgramSample) {
        out.id = self.id;
        out.source_values.clear();
        out.source_values.extend_from_slice(&self.source_values);
        out.binding_values.clear();
        out.binding_values.extend_from_slice(&self.binding_values);
        self.subgraph
            .diff_clamp_states_original_into(&mut out.diff_clamp_states);
    }

    /// Exports the current scroll runner state as a newly allocated [`CompositorScrollProgramSample`].
    pub fn export_handoff(&self) -> CompositorScrollProgramSample {
        let mut out = CompositorScrollProgramSample {
            id: self.id,
            source_values: self.source_values.clone(),
            binding_values: self.binding_values.clone(),
            diff_clamp_states: Vec::new(),
        };
        self.subgraph
            .diff_clamp_states_original_into(&mut out.diff_clamp_states);
        out
    }

    /// Feeds the latest track samples into all inputs before running one topological graph pass.
    pub fn sample(
        &mut self,
        track_samples: &[CompositorSample],
    ) -> Option<CompositorScrollProgramSample> {
        self.step(track_samples)?;
        Some(self.export_handoff())
    }
}

/// Applies one slice of `(ProgramBinding, f32)` values into reusable caller scratch maps.
pub fn apply_program_bindings_into(
    layers: &[Layer],
    bindings: &[ProgramBinding],
    values: &[f32],
    overrides: &mut FxHashMap<LayerId, Layer>,
    shader_uniforms: &mut FxHashMap<LayerId, Vec<(u8, f32)>>,
    transforms: &mut TransformAccumulator,
) -> bool {
    if bindings.len() != values.len() {
        return false;
    }
    for (binding, &value) in bindings.iter().zip(values) {
        if !value.is_finite() {
            return false;
        }
        let Some(base_layer) = layers.get(binding.layer.0 as usize) else {
            return false;
        };
        if let Some(field) = binding.prop.transform_field() {
            let Some(base) = binding.transform else {
                return false;
            };
            if !transforms.apply(
                binding.layer,
                base,
                overrides.get(&binding.layer).map(|l| &l.kind),
                field,
                value,
            ) {
                return false;
            }
            continue;
        }
        match binding.prop {
            CompositorProp::Opacity => {
                let layer = overrides
                    .entry(binding.layer)
                    .or_insert_with(|| base_layer.clone());
                let LayerKind::Opacity { alpha, .. } = &mut layer.kind else {
                    return false;
                };
                *alpha = opacity_to_alpha_u8(value);
            }
            CompositorProp::ShaderUniform(slot) => {
                shader_uniforms
                    .entry(binding.layer)
                    .or_default()
                    .push((slot, value));
            }
            CompositorProp::BorderRadius => {
                let layer = overrides
                    .entry(binding.layer)
                    .or_insert_with(|| base_layer.clone());
                if !super::compositor_track::apply_radius_to_layer(&mut layer.kind, value) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// Flushes accumulated transform overrides from a reusable scratch map into `overrides`.
pub fn flush_program_transforms_into(
    layers: &[Layer],
    overrides: &mut FxHashMap<LayerId, Layer>,
    transforms: &mut TransformAccumulator,
) -> bool {
    let ok = transforms.flush(layers, overrides);
    transforms.clear();
    ok
}

/// Applies sampled [`CompositorProgram`] outputs onto `overrides` and `shader_uniforms`.
pub fn apply_compositor_programs(
    layers: &[Layer],
    programs: &[CompositorProgram],
    samples: &[CompositorProgramSample],
    overrides: &mut FxHashMap<LayerId, Layer>,
    shader_uniforms: &mut FxHashMap<LayerId, Vec<(u8, f32)>>,
) -> bool {
    if programs.len() != samples.len()
        || programs
            .iter()
            .zip(samples)
            .any(|(program, sample)| program.id != sample.id)
    {
        return false;
    }
    let mut transforms = TransformAccumulator::default();
    for (program, sample) in programs.iter().zip(samples) {
        if !apply_program_bindings_into(
            layers,
            &program.bindings,
            &sample.binding_values,
            overrides,
            shader_uniforms,
            &mut transforms,
        ) {
            return false;
        }
    }
    flush_program_transforms_into(layers, overrides, &mut transforms)
}

/// Applies sampled [`CompositorScrollProgram`] outputs onto `overrides` and `shader_uniforms`.
pub fn apply_compositor_scroll_programs(
    layers: &[Layer],
    programs: &[CompositorScrollProgram],
    samples: &[CompositorScrollProgramSample],
    overrides: &mut FxHashMap<LayerId, Layer>,
    shader_uniforms: &mut FxHashMap<LayerId, Vec<(u8, f32)>>,
) -> bool {
    if programs.len() != samples.len()
        || programs
            .iter()
            .zip(samples)
            .any(|(program, sample)| program.id != sample.id)
    {
        return false;
    }
    let mut transforms = TransformAccumulator::default();
    for (program, sample) in programs.iter().zip(samples) {
        if !apply_program_bindings_into(
            layers,
            &program.bindings,
            &sample.binding_values,
            overrides,
            shader_uniforms,
            &mut transforms,
        ) {
            return false;
        }
    }
    flush_program_transforms_into(layers, overrides, &mut transforms)
}

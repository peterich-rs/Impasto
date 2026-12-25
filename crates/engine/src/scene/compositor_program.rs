//! Autonomous off-thread animation programs evaluated directly by the Raster queue.
//!
//! Unlike single-curve [`super::CompositorTrack`]s, a [`CompositorProgram`] carries a pure-data
//! snapshot of an [`ActiveTimeline`] plus its [`MotionGraph`] subgraph and [`ProgramBinding`]s,
//! allowing Raster to execute `Sequence`, `Parallel`, `Stagger`, `Loop`, `Keyframes`, and
//! derived value expressions without waking the UI thread on stage boundaries.

use std::collections::HashMap;
use std::sync::Arc;

use crate::motion::{ActiveTimeline, MotionGraph, TimelineId, TimelineTick, ValueId};

use super::{
    CompositorProp, CompositorSample, CompositorTrackId, CompositorTransform, Layer, LayerId,
    LayerKind, ScrollValueSource, compositor_alpha,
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
    graph: MotionGraph,
    bindings: Arc<[ProgramBinding]>,
}

impl CompositorProgramRunner {
    pub fn new(program: &CompositorProgram) -> Self {
        Self {
            id: program.id,
            timeline: program.timeline.clone(),
            graph: program.graph.clone(),
            bindings: Arc::clone(&program.bindings),
        }
    }

    pub fn id(&self) -> TimelineId {
        self.id
    }

    /// Advances the runner to `target_ms`.
    ///
    /// Returns `Some(sample)` while the program remains running (including across multi-stage
    /// `Sequence` / `Stagger` / `Loop` transitions). Returns `None` when a finite program
    /// completes or encounters non-finite values, handing control back to the UI thread for
    /// final completion settlement and Promise resolution.
    pub fn sample(&mut self, target_ms: f64) -> Option<CompositorProgramSample> {
        if !target_ms.is_finite() {
            return None;
        }
        let tick = self.timeline.tick(target_ms, &mut self.graph);
        self.graph.evaluate_dirty();
        if tick == TimelineTick::Completed {
            return None;
        }
        let mut binding_values = Vec::with_capacity(self.bindings.len());
        for binding in self.bindings.iter() {
            let value = self.graph.get(binding.value)?;
            if !value.is_finite() {
                return None;
            }
            binding_values.push(value);
        }
        let mut source_values = Vec::with_capacity(self.timeline.targets.len());
        for &target in &self.timeline.targets {
            if let Some(val) = self.graph.get(target)
                && val.is_finite()
            {
                source_values.push((target, val, self.graph.velocity(target)));
            }
        }
        let diff_clamp_states = self.graph.diff_clamp_states();
        Some(CompositorProgramSample {
            id: self.id,
            source_values,
            binding_values,
            timeline_state: self.timeline.clone(),
            diff_clamp_states,
        })
    }
}

/// Self-contained off-thread animation program snapshot shipped on [`super::LayerTree`].
#[derive(Clone, Debug, PartialEq)]
pub struct CompositorProgram {
    pub id: TimelineId,
    pub timeline: ActiveTimeline,
    pub graph: MotionGraph,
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
    pub graph: MotionGraph,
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
    graph: MotionGraph,
    bindings: Arc<[ProgramBinding]>,
}

impl CompositorScrollProgramRunner {
    pub fn new(program: &CompositorScrollProgram) -> Self {
        Self {
            id: program.id,
            topology_version: program.topology_version,
            inputs: Arc::clone(&program.inputs),
            graph: program.graph.clone(),
            bindings: Arc::clone(&program.bindings),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn topology_version(&self) -> u64 {
        self.topology_version
    }

    pub fn diff_clamp_states(&self) -> Vec<(ValueId, f32, Option<f32>)> {
        self.graph.diff_clamp_states()
    }

    /// Rebuilds the runner for a new list window while preserving compatible `DiffClamp` history.
    pub fn transfer_history_to(&self, next: &CompositorScrollProgram) -> Self {
        let mut runner = Self::new(next);
        if self.id == next.id && self.topology_version == next.topology_version {
            let states = self.graph.diff_clamp_states();
            if !states.is_empty() {
                runner.graph.restore_diff_clamp_states(&states);
            }
        }
        runner
    }

    /// Feeds the latest track samples into all inputs before running one topological graph pass.
    pub fn sample(
        &mut self,
        track_samples: &[CompositorSample],
    ) -> Option<CompositorScrollProgramSample> {
        let mut source_values = Vec::with_capacity(self.inputs.len());
        for input in self.inputs.iter() {
            let sample = track_samples.iter().find(|s| s.id == input.track_id)?;
            if !sample.value.is_finite() || !input.paint_base.is_finite() {
                return None;
            }
            let scalar = if input.source.is_paint() {
                sample.value + input.paint_base
            } else {
                sample.value
            };
            if !scalar.is_finite() || !self.graph.is_source(input.target_value) {
                return None;
            }
            let _ = self.graph.set(input.target_value, scalar);
            source_values.push((input.target_value, scalar));
        }
        self.graph.evaluate_dirty();
        let mut binding_values = Vec::with_capacity(self.bindings.len());
        for binding in self.bindings.iter() {
            let value = self.graph.get(binding.value)?;
            if !value.is_finite() {
                return None;
            }
            binding_values.push(value);
        }
        let diff_clamp_states = self.graph.diff_clamp_states();
        Some(CompositorScrollProgramSample {
            id: self.id,
            source_values,
            binding_values,
            diff_clamp_states,
        })
    }
}

fn apply_program_binding_slice(
    layers: &[Layer],
    bindings: &[ProgramBinding],
    values: &[f32],
    overrides: &mut HashMap<LayerId, Layer>,
    shader_uniforms: &mut HashMap<LayerId, Vec<(u8, f32)>>,
    transforms: &mut HashMap<LayerId, CompositorTransform>,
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
        match binding.prop {
            CompositorProp::TranslateX
            | CompositorProp::TranslateY
            | CompositorProp::Rotate
            | CompositorProp::Scale
            | CompositorProp::ScaleX
            | CompositorProp::ScaleY => {
                let Some(base) = binding.transform else {
                    return false;
                };
                let transform = transforms.entry(binding.layer).or_insert_with(|| {
                    overrides
                        .get(&binding.layer)
                        .and_then(|layer| match layer.kind {
                            LayerKind::Transform {
                                translate_x,
                                translate_y,
                                rotate_rad,
                                scale_x,
                                scale_y,
                            } => Some(CompositorTransform::from_placed(
                                base.pivot,
                                [translate_x, translate_y],
                                rotate_rad,
                                [scale_x, scale_y],
                            )),
                            _ => None,
                        })
                        .unwrap_or(base)
                });
                match binding.prop {
                    CompositorProp::TranslateX => transform.translate[0] = value,
                    CompositorProp::TranslateY => transform.translate[1] = value,
                    CompositorProp::Rotate => transform.rotate_rad = value,
                    CompositorProp::Scale => transform.scale = [value, value],
                    CompositorProp::ScaleX => transform.scale[0] = value,
                    CompositorProp::ScaleY => transform.scale[1] = value,
                    _ => {}
                }
            }
            CompositorProp::Opacity => {
                let layer = overrides
                    .entry(binding.layer)
                    .or_insert_with(|| base_layer.clone());
                let LayerKind::Opacity { alpha, .. } = &mut layer.kind else {
                    return false;
                };
                *alpha = compositor_alpha(value.clamp(0.0, 1.0) * 255.0);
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

fn flush_program_transforms(
    layers: &[Layer],
    overrides: &mut HashMap<LayerId, Layer>,
    transforms: HashMap<LayerId, CompositorTransform>,
) -> bool {
    for (layer_id, transform) in transforms {
        let Some(base_layer) = layers.get(layer_id.0 as usize) else {
            return false;
        };
        let layer = overrides
            .entry(layer_id)
            .or_insert_with(|| base_layer.clone());
        let LayerKind::Transform {
            translate_x,
            translate_y,
            rotate_rad,
            scale_x,
            scale_y,
        } = &mut layer.kind
        else {
            return false;
        };
        let placed = transform.placed();
        *translate_x = placed[0];
        *translate_y = placed[1];
        *rotate_rad = transform.rotate_rad;
        *scale_x = transform.scale[0];
        *scale_y = transform.scale[1];
    }
    true
}

/// Applies sampled [`CompositorProgram`] outputs onto `overrides` and `shader_uniforms`.
pub fn apply_compositor_programs(
    layers: &[Layer],
    programs: &[CompositorProgram],
    samples: &[CompositorProgramSample],
    overrides: &mut HashMap<LayerId, Layer>,
    shader_uniforms: &mut HashMap<LayerId, Vec<(u8, f32)>>,
) -> bool {
    if programs.len() != samples.len()
        || programs
            .iter()
            .zip(samples)
            .any(|(program, sample)| program.id != sample.id)
    {
        return false;
    }
    let mut transforms: HashMap<LayerId, CompositorTransform> = HashMap::new();
    for (program, sample) in programs.iter().zip(samples) {
        if !apply_program_binding_slice(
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
    flush_program_transforms(layers, overrides, transforms)
}

/// Applies sampled [`CompositorScrollProgram`] outputs onto `overrides` and `shader_uniforms`.
pub fn apply_compositor_scroll_programs(
    layers: &[Layer],
    programs: &[CompositorScrollProgram],
    samples: &[CompositorScrollProgramSample],
    overrides: &mut HashMap<LayerId, Layer>,
    shader_uniforms: &mut HashMap<LayerId, Vec<(u8, f32)>>,
) -> bool {
    if programs.len() != samples.len()
        || programs
            .iter()
            .zip(samples)
            .any(|(program, sample)| program.id != sample.id)
    {
        return false;
    }
    let mut transforms: HashMap<LayerId, CompositorTransform> = HashMap::new();
    for (program, sample) in programs.iter().zip(samples) {
        if !apply_program_binding_slice(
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
    flush_program_transforms(layers, overrides, transforms)
}

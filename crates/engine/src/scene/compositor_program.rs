//! Autonomous off-thread animation programs evaluated directly by the Raster queue.
//!
//! Unlike single-curve [`super::CompositorTrack`]s, a [`CompositorProgram`] carries a pure-data
//! snapshot of an [`ActiveTimeline`] plus its [`MotionGraph`] subgraph and [`ProgramBinding`]s,
//! allowing Raster to execute `Sequence`, `Parallel`, `Stagger`, `Loop`, `Keyframes`, and
//! derived value expressions without waking the UI thread on stage boundaries.

use std::collections::HashMap;
use std::sync::Arc;

use crate::motion::{ActiveTimeline, MotionGraph, TimelineId, TimelineTick, ValueId};

use super::{CompositorProp, CompositorTransform, Layer, LayerId, LayerKind, compositor_alpha};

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
        if program.bindings.len() != sample.binding_values.len() {
            return false;
        }
        for (binding, &value) in program.bindings.iter().zip(&sample.binding_values) {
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
                _ => return false,
            }
        }
    }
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

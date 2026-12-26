//! Time-based layer updates and snapshots exchanged by the UI and raster queues.

use crate::motion::{AnimChannel, MotionCurve, TransformField, opacity_to_alpha_u8};

use super::{Layer, LayerId, LayerKind, ScrollBinding, ScrollValue};
use std::sync::Arc;

use rustc_hash::FxHashMap;

/// Why an active motion must be updated by the UI queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompositorBlockReason {
    ScrollCallback { node: u64 },
    GlobalFrameHook,
    CanvasVisibilityObserver { node: u64 },
    GeometryObserver { node: u64 },
    PlatformViewPresent { node: u64, motion_node: u64 },
    WindowDragRegionConflict { motion_node: u64 },
    PendingUiWork,
    ListWindowNotSettled { node: u64 },
    UnsupportedTrack { node: u64 },
    Disabled,
    SharedTopology,
}

impl CompositorBlockReason {
    pub fn name(self) -> &'static str {
        match self {
            Self::ScrollCallback { .. } => "scroll_callback",
            Self::GlobalFrameHook => "global_frame_hook",
            Self::CanvasVisibilityObserver { .. } => "canvas_visibility_observer",
            Self::GeometryObserver { .. } => "geometry_observer",
            Self::PlatformViewPresent { .. } => "platform_view_present",
            Self::WindowDragRegionConflict { .. } => "window_drag_region_conflict",
            Self::PendingUiWork => "pending_ui_work",
            Self::ListWindowNotSettled { .. } => "list_window_not_settled",
            Self::UnsupportedTrack { .. } => "unsupported_track",
            Self::Disabled => "disabled",
            Self::SharedTopology => "shared_topology",
        }
    }

    pub fn node(self) -> Option<u64> {
        match self {
            Self::ScrollCallback { node }
            | Self::CanvasVisibilityObserver { node }
            | Self::GeometryObserver { node }
            | Self::PlatformViewPresent { node, .. }
            | Self::WindowDragRegionConflict { motion_node: node }
            | Self::ListWindowNotSettled { node }
            | Self::UnsupportedTrack { node } => Some(node),
            _ => None,
        }
    }
    /// Motion whose sampled values would change the native view's placement or coverage.
    pub fn secondary_node(self) -> Option<u64> {
        match self {
            Self::PlatformViewPresent { motion_node, .. } => Some(motion_node),
            _ => None,
        }
    }
}

pub type CompositorEligibility = Result<(), CompositorBlockReason>;

/// Identity of one animation, changed when its property is retargeted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CompositorTrackId(pub u64);

/// Scalar property written by a compositor track (validated subset of [`AnimChannel`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CompositorProp {
    TranslateX,
    TranslateY,
    Rotate,
    Scale,
    Opacity,
    ScrollX,
    ScrollY,
    OverscrollX,
    OverscrollY,
    /// Packed f32 slot in the effect belonging to the target picture.
    ShaderUniform(u8),
    ScaleX,
    ScaleY,
    BackgroundColor,
    BorderColor,
    BorderRadius,
}

impl CompositorProp {
    #[inline]
    pub const fn channel(self) -> AnimChannel {
        match self {
            Self::TranslateX => AnimChannel::Transform(TransformField::TranslateX),
            Self::TranslateY => AnimChannel::Transform(TransformField::TranslateY),
            Self::Rotate => AnimChannel::Transform(TransformField::Rotate),
            Self::Scale => AnimChannel::Transform(TransformField::Scale),
            Self::ScaleX => AnimChannel::Transform(TransformField::ScaleX),
            Self::ScaleY => AnimChannel::Transform(TransformField::ScaleY),
            Self::Opacity => AnimChannel::Opacity,
            Self::ScrollX => AnimChannel::ScrollX,
            Self::ScrollY => AnimChannel::ScrollY,
            Self::OverscrollX => AnimChannel::OverscrollX,
            Self::OverscrollY => AnimChannel::OverscrollY,
            Self::ShaderUniform(slot) => AnimChannel::ShaderUniform(slot),
            Self::BackgroundColor => AnimChannel::BackgroundColor,
            Self::BorderColor => AnimChannel::BorderColor,
            Self::BorderRadius => AnimChannel::BorderRadius,
        }
    }

    #[inline]
    pub const fn transform_field(self) -> Option<TransformField> {
        self.channel().transform_field()
    }

    /// Scroll tracks carry untransformed content offsets in scene points.
    #[inline]
    pub const fn is_scroll(self) -> bool {
        self.channel().is_scroll()
    }

    #[inline]
    pub const fn conflicts(self, other: Self) -> bool {
        self.channel().conflicts(other.channel())
    }
}

/// Stored transform channels before the pivot is folded into translation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompositorTransform {
    pub translate: [f32; 2],
    pub rotate_rad: f32,
    pub scale: [f32; 2],
    pub pivot: Option<[f32; 2]>,
}

impl CompositorTransform {
    #[inline]
    pub fn set_field(&mut self, field: TransformField, value: f32) {
        match field {
            TransformField::TranslateX => self.translate[0] = value,
            TransformField::TranslateY => self.translate[1] = value,
            TransformField::Rotate => self.rotate_rad = value,
            TransformField::Scale => self.scale = [value, value],
            TransformField::ScaleX => self.scale[0] = value,
            TransformField::ScaleY => self.scale[1] = value,
        }
    }

    pub(crate) fn placed(self) -> [f32; 2] {
        let Some([px, py]) = self.pivot else {
            return self.translate;
        };
        let (sin, cos) = self.rotate_rad.sin_cos();
        let scaled_x = px * self.scale[0];
        let scaled_y = py * self.scale[1];
        [
            self.translate[0] + px - (scaled_x * cos - scaled_y * sin),
            self.translate[1] + py - (scaled_x * sin + scaled_y * cos),
        ]
    }

    pub(crate) fn from_placed(
        pivot: Option<[f32; 2]>,
        placed: [f32; 2],
        rotate_rad: f32,
        scale: [f32; 2],
    ) -> Self {
        let translate = match pivot {
            Some([px, py]) => {
                let (sin, cos) = rotate_rad.sin_cos();
                let scaled_x = px * scale[0];
                let scaled_y = py * scale[1];
                [
                    placed[0] - px + (scaled_x * cos - scaled_y * sin),
                    placed[1] - py + (scaled_x * sin + scaled_y * cos),
                ]
            }
            None => placed,
        };
        Self {
            translate,
            rotate_rad,
            scale,
            pivot,
        }
    }
}

/// Pure data required to evaluate one layer property at an absolute vsync target.
#[derive(Clone, Debug, PartialEq)]
pub struct CompositorTrack {
    pub id: CompositorTrackId,
    pub layer: LayerId,
    pub prop: CompositorProp,
    pub started_ms: f64,
    pub curve: MotionCurve,
    /// Exclusive handoff bounds for scroll; renderable channel bounds otherwise.
    pub clamp: Option<[f32; 2]>,
    pub expected_end_ms: f64,
    pub transform: Option<CompositorTransform>,
    /// Allow a raster snapshot of the subtree while this transition is active.
    pub freeze_subtree: bool,
    /// Absolute scroll base when the sampled channel is rubber-band displacement.
    pub overscroll_base: f32,
    /// Exclusive limits before the mounted list or its pinned row needs updating.
    pub scroll_window: Option<[f32; 2]>,
    /// Half-open bounds that preserve every discrete scroll observation.
    pub threshold_window: Option<[f32; 2]>,
    /// Mounted-window edges that can expand before a compositor handoff.
    pub list_prefetch_edges: [Option<f32>; 2],
    /// Visual properties that follow this scroll track.
    pub scroll_bindings: Arc<[ScrollBinding]>,
    /// Linear premultiplied RGBA endpoints when interpolating a color track (`0..=1`).
    pub color_endpoints: Option<([f32; 4], [f32; 4])>,
}

impl CompositorTrack {
    /// Creates a numeric layer track. Transform channels can be placed around the supplied pivot.
    pub fn new(
        id: CompositorTrackId,
        layer: LayerId,
        prop: CompositorProp,
        started_ms: f64,
        curve: MotionCurve,
        clamp: Option<[f32; 2]>,
        transform: Option<CompositorTransform>,
    ) -> Self {
        Self {
            id,
            layer,
            prop,
            started_ms,
            curve,
            clamp,
            expected_end_ms: started_ms + curve.expected_end_ms(),
            transform,
            freeze_subtree: false,
            overscroll_base: 0.0,
            scroll_window: None,
            threshold_window: None,
            list_prefetch_edges: [None; 2],
            scroll_bindings: Arc::default(),
            color_endpoints: None,
        }
    }

    /// Returns the current speed in the track's units per second.
    pub fn speed(&self, target_ms: f64) -> f32 {
        const SAMPLE_MS: f64 = 4.0;
        let time = (target_ms - self.started_ms).max(0.0);
        let (here, _) = self.curve.sample(time);
        let (next, _) = self.curve.sample(time + SAMPLE_MS);
        (next - here).abs() * 250.0
    }

    /// Requests a UI update while the installed window still covers this frame.
    pub fn needs_list_prefetch(&self, target_ms: f64, interval_ms: f64) -> bool {
        let [low, high] = self.list_prefetch_edges;
        if low.is_none() && high.is_none() {
            return false;
        }
        let lookahead = (2.0 * interval_ms).clamp(32.0, 48.0);
        let future = self
            .curve
            .sample((target_ms + lookahead - self.started_ms).max(0.0))
            .0;
        let future = match self.clamp {
            Some([lo, hi]) if lo <= hi => future.clamp(lo, hi),
            Some(_) => return false,
            None => future,
        };
        low.is_some_and(|edge| future < edge) || high.is_some_and(|edge| future > edge)
    }

    /// Whether this vsync would leave a previously stable threshold state.
    pub fn crosses_scroll_threshold(&self, target_ms: f64) -> bool {
        let Some([low, high]) = self.threshold_window else {
            return false;
        };
        let (value, _) = self.curve.sample((target_ms - self.started_ms).max(0.0));
        let value = match self.clamp {
            Some([min, max]) if min <= max => value.clamp(min, max),
            Some(_) => return false,
            None => value,
        };
        value < low || value >= high
    }

    /// A failed sample hands control back to UI at this timestamp.
    pub fn sample(&self, target_ms: f64) -> Option<CompositorSample> {
        if !target_ms.is_finite() || target_ms >= self.expected_end_ms {
            return None;
        }
        let (mut value, done) = self.curve.sample((target_ms - self.started_ms).max(0.0));
        if done || !value.is_finite() {
            return None;
        }
        if let Some([min, max]) = self.clamp {
            if min > max || !min.is_finite() || !max.is_finite() {
                return None;
            }
            if self.prop.is_scroll()
                && (matches!(self.curve, MotionCurve::Friction { .. })
                    && (value <= min || value >= max)
                    || value < min - 0.5
                    || value > max + 0.5)
            {
                return None;
            }
            value = value.clamp(min, max);
        }
        if let Some([min, max]) = self.scroll_window
            && !(min < value && value < max)
        {
            return None;
        }
        if let Some([min, max]) = self.threshold_window
            && !(min <= value && value < max)
        {
            return None;
        }
        if matches!(
            self.prop,
            CompositorProp::OverscrollX | CompositorProp::OverscrollY
        ) && let MotionCurve::Spring { x0, v0, .. } = self.curve
        {
            // At an edge, inertia can start the spring at zero with a nonzero derivative.
            let side = if x0 == 0.0 { v0 } else { x0 };
            if side * value < 0.0 {
                return None;
            }
        }
        Some(CompositorSample { id: self.id, value })
    }
}

pub(crate) fn list_scroll_prediction(curve: MotionCurve, started_ms: f64, target_ms: f64) -> f32 {
    // Leave about two 60 Hz frame intervals for the UI to mount and measure rows.
    const PREFETCH_MS: f64 = 32.0;
    curve
        .sample((target_ms + PREFETCH_MS - started_ms).max(0.0))
        .0
}

/// Latest presented value of a source motion, in its original scene units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompositorSample {
    pub id: CompositorTrackId,
    pub value: f32,
}

/// Values visible when an input or completion returns animation ownership to UI.
#[derive(Clone, Debug, PartialEq)]
pub struct CompositorSnapshot {
    pub target_ms: f64,
    pub samples: Vec<CompositorSample>,
    pub program_samples: Vec<super::CompositorProgramSample>,
    pub scroll_program_samples: Vec<super::CompositorScrollProgramSample>,
}

/// Writes sorted tracks grouped by target layer. The original transform state avoids
/// accumulating rounding error or losing a sibling channel on repeated vsyncs.
pub fn apply_compositor_samples(
    layers: &mut [Layer],
    tracks: &[CompositorTrack],
    samples: &[CompositorSample],
) -> bool {
    let Some(overrides) = compositor_layer_samples(layers, tracks, samples) else {
        return false;
    };
    for (id, layer) in overrides {
        layers[id.0 as usize] = layer;
    }
    true
}

/// Reusable multi-channel transform override accumulator shared by compositor tracks,
/// scroll bindings, and off-thread animation programs (zero steady-state allocations).
#[derive(Default)]
pub struct TransformAccumulator {
    layers: FxHashMap<LayerId, CompositorTransform>,
}

impl TransformAccumulator {
    #[inline]
    pub fn clear(&mut self) {
        self.layers.clear();
    }

    #[inline]
    pub fn apply(
        &mut self,
        layer_id: LayerId,
        base: CompositorTransform,
        existing_override: Option<&LayerKind>,
        field: TransformField,
        value: f32,
    ) -> bool {
        if !value.is_finite() {
            return false;
        }
        let transform = self.layers.entry(layer_id).or_insert_with(|| {
            existing_override
                .and_then(|kind| match *kind {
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
        transform.set_field(field, value);
        true
    }

    pub fn flush(
        &mut self,
        base_layers: &[Layer],
        overrides: &mut FxHashMap<LayerId, Layer>,
    ) -> bool {
        for (&layer_id, &transform) in &self.layers {
            let Some(base_layer) = base_layers.get(layer_id.0 as usize) else {
                return false;
            };
            let layer = overrides
                .entry(layer_id)
                .or_insert_with(|| base_layer.clone());
            if !write_transform(&mut layer.kind, transform) {
                return false;
            }
        }
        true
    }
}

/// Copies and samples only layers addressed by the tracks and their scroll bindings into
/// reusable caller scratch maps (zero allocations once capacities warm up).
pub fn compositor_layer_samples_into(
    layers: &[Layer],
    tracks: &[CompositorTrack],
    samples: &[CompositorSample],
    overrides: &mut FxHashMap<LayerId, Layer>,
    transforms: &mut TransformAccumulator,
) -> bool {
    fn touched<'a>(
        overrides: &'a mut FxHashMap<LayerId, Layer>,
        layers: &[Layer],
        id: LayerId,
    ) -> Option<&'a mut Layer> {
        let layer = layers.get(id.0 as usize)?;
        Some(overrides.entry(id).or_insert_with(|| layer.clone()))
    }
    overrides.clear();
    transforms.clear();
    if tracks.len() != samples.len()
        || tracks
            .iter()
            .zip(samples)
            .any(|(track, sample)| track.id != sample.id)
    {
        return false;
    }
    let mut start = 0;
    for group in tracks.chunk_by(|left, right| left.layer == right.layer) {
        let Some(layer) = touched(overrides, layers, group[0].layer) else {
            return false;
        };
        let end = start + group.len();
        if !apply_layer(&mut layer.kind, group, &samples[start..end]) {
            return false;
        }
        start = end;
    }
    for (track, sample) in tracks.iter().zip(samples) {
        for binding in track.scroll_bindings.iter() {
            let value = binding.prop.evaluate(&binding.curve, sample.value);
            if let (Some(base), Some(field), ScrollValue::Scalar(value)) =
                (binding.transform, binding.prop.transform_field(), value)
            {
                if !transforms.apply(
                    binding.layer,
                    base,
                    overrides.get(&binding.layer).map(|l| &l.kind),
                    field,
                    value,
                ) {
                    return false;
                }
            } else {
                let Some(layer) = touched(overrides, layers, binding.layer) else {
                    return false;
                };
                if !binding.apply(&mut layer.kind, value) {
                    return false;
                }
            }
        }
    }
    transforms.flush(layers, overrides)
}

/// Copies and samples only layers addressed by the tracks and their scroll bindings.
pub fn compositor_layer_samples(
    layers: &[Layer],
    tracks: &[CompositorTrack],
    samples: &[CompositorSample],
) -> Option<FxHashMap<LayerId, Layer>> {
    let mut overrides = FxHashMap::default();
    let mut transforms = TransformAccumulator::default();
    compositor_layer_samples_into(layers, tracks, samples, &mut overrides, &mut transforms)
        .then_some(overrides)
}

fn write_transform(kind: &mut LayerKind, transform: CompositorTransform) -> bool {
    let LayerKind::Transform {
        translate_x,
        translate_y,
        rotate_rad,
        scale_x,
        scale_y,
    } = kind
    else {
        return false;
    };
    let placed = transform.placed();
    if !placed.into_iter().all(f32::is_finite) {
        return false;
    }
    [*translate_x, *translate_y] = placed;
    *rotate_rad = transform.rotate_rad;
    [*scale_x, *scale_y] = transform.scale;
    true
}

pub(crate) fn apply_radius_to_layer(kind: &mut LayerKind, radius: f32) -> bool {
    if !radius.is_finite() {
        return false;
    }
    let r = radius.max(0.0);
    match kind {
        LayerKind::Paint(slot) => {
            slot.radius = r;
            if let Some(c) = &mut slot.corners {
                c.radii = [r; 4];
            }
            true
        }
        LayerKind::Clip { corner_radius, .. } => {
            *corner_radius = r;
            true
        }
        LayerKind::CornerClip { corners, .. } => {
            corners.radii = [r; 4];
            true
        }
        _ => false,
    }
}

fn apply_layer(
    kind: &mut LayerKind,
    tracks: &[CompositorTrack],
    samples: &[CompositorSample],
) -> bool {
    match kind {
        LayerKind::Transform {
            translate_x,
            translate_y,
            rotate_rad,
            scale_x,
            scale_y,
        } => {
            let mut transform = tracks[0].transform.unwrap_or(CompositorTransform {
                translate: [*translate_x, *translate_y],
                rotate_rad: *rotate_rad,
                scale: [*scale_x, *scale_y],
                pivot: None,
            });
            for (track, sample) in tracks.iter().zip(samples) {
                let Some(field) = track.prop.transform_field() else {
                    return false;
                };
                transform.set_field(field, sample.value);
            }
            return write_transform(kind, transform);
        }
        LayerKind::Opacity { alpha, .. }
            if tracks.len() == 1 && tracks[0].prop == CompositorProp::Opacity =>
        {
            *alpha = opacity_to_alpha_u8(samples[0].value);
        }
        LayerKind::Offset { x, y } => {
            for (track, sample) in tracks.iter().zip(samples) {
                match track.prop {
                    CompositorProp::ScrollX => *x = -sample.value,
                    CompositorProp::ScrollY => *y = -sample.value,
                    CompositorProp::OverscrollX => *x = -(track.overscroll_base + sample.value),
                    CompositorProp::OverscrollY => *y = -(track.overscroll_base + sample.value),
                    _ => return false,
                }
            }
        }
        LayerKind::Picture { .. }
            if tracks.iter().all(|track| {
                matches!(track.prop, CompositorProp::ShaderUniform(index)
                    if usize::from(index) < super::MAX_SHADER_UNIFORM_BYTES / size_of::<f32>())
            }) =>
        {
            // Raster applies scalar samples to the draw uniforms for this picture.
        }
        LayerKind::Paint(slot) => {
            for (track, sample) in tracks.iter().zip(samples) {
                match track.prop {
                    CompositorProp::BorderRadius => {
                        if !sample.value.is_finite() {
                            return false;
                        }
                        let r = sample.value.max(0.0);
                        slot.radius = r;
                        if let Some(c) = &mut slot.corners {
                            c.radii = [r; 4];
                        }
                    }
                    CompositorProp::BackgroundColor | CompositorProp::BorderColor => {
                        let Some((from, to)) = track.color_endpoints else {
                            return false;
                        };
                        let t = sample.value.clamp(0.0, 1.0);
                        let interpolated = [
                            from[0] + (to[0] - from[0]) * t,
                            from[1] + (to[1] - from[1]) * t,
                            from[2] + (to[2] - from[2]) * t,
                            from[3] + (to[3] - from[3]) * t,
                        ];
                        let rgba = super::linear_color_bytes(interpolated);
                        if track.prop == CompositorProp::BackgroundColor {
                            slot.color = rgba;
                        } else {
                            slot.stroke_color = rgba;
                        }
                    }
                    _ => return false,
                }
            }
        }
        LayerKind::Clip { .. } | LayerKind::CornerClip { .. }
            if tracks.len() == 1 && tracks[0].prop == CompositorProp::BorderRadius =>
        {
            return apply_radius_to_layer(kind, samples[0].value);
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{CompositorProp, CompositorTrack, CompositorTrackId, LayerId};
    use crate::motion::{Easing, MotionCurve};

    #[test]
    fn prefetch_does_not_end_sampling_until_coverage_is_exhausted() {
        let mut track = CompositorTrack::new(
            CompositorTrackId(1),
            LayerId(0),
            CompositorProp::ScrollY,
            0.0,
            MotionCurve::Tween {
                from: 0.0,
                to: 200.0,
                duration_ms: 200.0,
                easing: Easing::Linear,
            },
            None,
            None,
        );
        track.scroll_window = Some([0.0, 100.0]);
        track.list_prefetch_edges = [None, Some(75.0)];

        assert!(track.needs_list_prefetch(50.0, 8.33));
        assert!(track.sample(50.0).is_some());
        assert!(track.sample(99.0).is_some());
        assert!(track.sample(101.0).is_none());

        track.scroll_window = Some([60.0, 180.0]);
        track.list_prefetch_edges = [Some(65.0), Some(155.0)];
        assert!(track.sample(99.0).is_some());
        assert!(!track.needs_list_prefetch(99.0, 8.33));
    }
}

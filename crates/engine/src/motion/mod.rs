//! Time-based motion. Samples use milliseconds, not a frame count.

/// Scroll coast and control springs share this.
///
/// `t_ms` is milliseconds since the motion started. A 60 Hz clock and a 120 Hz
/// clock that visit the same timestamps produce the same positions.
pub trait Simulation {
    fn x(&self, t_ms: f64) -> f32;
    fn dx(&self, t_ms: f64) -> f32;
    fn done(&self, t_ms: f64) -> bool;
    /// Value the motion approaches. A spring returns its target. Friction returns
    /// `x0 + v0 * tau`.
    fn terminal(&self) -> f32;

    /// Copies the pure parameters when another queue can sample this simulation.
    fn compositor_curve(&self) -> Option<MotionCurve> {
        None
    }
}

/// Exponential decay. `tau_ms` is the time constant. Scroll uses 500.
#[derive(Clone, Copy, Debug)]
pub struct Friction {
    pub x0: f32,
    pub v0: f32,
    pub tau_ms: f32,
}

impl Simulation for Friction {
    fn x(&self, t_ms: f64) -> f32 {
        if !(self.tau_ms.is_finite() && self.tau_ms > 0.0) {
            return self.x0;
        }
        let t = crate::cast::f32_from_f64(t_ms);
        self.x0 + self.v0 * self.tau_ms * (1.0 - (-t / self.tau_ms).exp())
    }

    fn dx(&self, t_ms: f64) -> f32 {
        if !(self.tau_ms.is_finite() && self.tau_ms > 0.0) {
            return 0.0;
        }
        let t = crate::cast::f32_from_f64(t_ms);
        self.v0 * (-t / self.tau_ms).exp()
    }

    fn done(&self, t_ms: f64) -> bool {
        if !t_ms.is_finite()
            || !self.x0.is_finite()
            || !self.v0.is_finite()
            || !self.tau_ms.is_finite()
            || self.tau_ms <= 0.0
        {
            return true;
        }
        let v = self.dx(t_ms);
        !v.is_finite() || v.abs() < 0.02
    }

    fn terminal(&self) -> f32 {
        if !(self.tau_ms.is_finite() && self.tau_ms > 0.0) {
            return self.x0;
        }
        self.x0 + self.v0 * self.tau_ms
    }

    fn compositor_curve(&self) -> Option<MotionCurve> {
        (self.x0.is_finite() && self.v0.is_finite() && self.tau_ms.is_finite() && self.tau_ms > 0.0)
            .then_some(MotionCurve::Friction {
                x0: self.x0,
                v0: self.v0,
                tau_ms: self.tau_ms,
            })
    }
}

/// Convergence tolerances shared by UI [`Spring::done`] and Raster [`MotionCurve::sample`].
///
/// `velocity` is expressed in units per millisecond, matching [`Simulation::dx`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RestThreshold {
    pub displacement: f32,
    pub velocity: f32,
}

impl RestThreshold {
    /// Scroll and rubber-band overscroll tolerance (`0.5 pt`, `20 pt/s`).
    pub const SCROLL: Self = Self {
        displacement: 0.5,
        velocity: 0.02,
    };

    /// Default pixel/point tolerance (`0.25 pt`, `20 pt/s`).
    pub const POINTS: Self = Self {
        displacement: 0.25,
        velocity: 0.02,
    };

    /// Angular tolerance (`0.002 rad`, `0.5 rad/s`).
    pub const ANGLE: Self = Self {
        displacement: 0.002,
        velocity: 0.0005,
    };

    /// Normalized scalar tolerance (`0.001`, `0.5 unit/s`) for scale, 0..1 opacity, colors, uniforms.
    pub const UNIT: Self = Self {
        displacement: 0.001,
        velocity: 0.0005,
    };

    /// Default threshold for engine [`AnimProp`] values (all properties in canonical units, including `0.0..=1.0` opacity).
    pub const fn for_prop(prop: AnimProp) -> Self {
        Self::for_channel(prop.channel())
    }

    /// Default threshold for a canonical [`AnimChannel`].
    pub const fn for_channel(channel: AnimChannel) -> Self {
        match channel {
            AnimChannel::Transform(TransformField::Rotate) => Self::ANGLE,
            AnimChannel::Transform(
                TransformField::Scale | TransformField::ScaleX | TransformField::ScaleY,
            )
            | AnimChannel::Opacity
            | AnimChannel::BackgroundColor
            | AnimChannel::BorderColor
            | AnimChannel::Color
            | AnimChannel::ShaderUniform(_) => Self::UNIT,
            AnimChannel::ScrollX
            | AnimChannel::ScrollY
            | AnimChannel::OverscrollX
            | AnimChannel::OverscrollY => Self::SCROLL,
            AnimChannel::Transform(TransformField::TranslateX | TransformField::TranslateY)
            | AnimChannel::BorderRadius
            | AnimChannel::BlurSigma
            | AnimChannel::BackdropBlurSigma => Self::POINTS,
        }
    }

    /// Threshold for public API normalized units (identical to [`Self::for_prop`] now that opacity is `0.0..=1.0` everywhere).
    pub const fn for_normalized_prop(prop: AnimProp) -> Self {
        Self::for_prop(prop)
    }

    pub fn is_valid(self) -> bool {
        self.displacement.is_finite()
            && self.displacement > 0.0
            && self.velocity.is_finite()
            && self.velocity > 0.0
    }
}

impl Default for RestThreshold {
    fn default() -> Self {
        Self::POINTS
    }
}

/// Unified termination reason for every native motion and animation timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionEndReason {
    Completed,
    Cancelled,
    Interrupted,
    TargetRemoved,
    ReducedMotion,
    RuntimeDisposed,
}

impl MotionEndReason {
    /// Whether this termination represents a completed terminal state for finite animations.
    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Completed | Self::ReducedMotion)
    }

    /// Stable JS string identifier exposed on `AnimationHandle.finished`.
    pub const fn script_name(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::TargetRemoved => "targetRemoved",
            Self::ReducedMotion => "reducedMotion",
            Self::RuntimeDisposed => "runtimeDisposed",
        }
    }
}

/// Termination record emitted whenever a tree motion leaves the active set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionEndEvent {
    pub id: crate::scene::CompositorTrackId,
    pub node: crate::NodeId,
    pub prop: AnimProp,
    pub reason: MotionEndReason,
}

/// Shared rest check used by both [`Spring::done`] and [`MotionCurve::sample`].
/// Non-finite state settles immediately so NaN never causes an infinite animation loop.
pub(crate) fn spring_is_at_rest(
    x: f32,
    v_per_ms: f32,
    target: f32,
    threshold: RestThreshold,
) -> bool {
    if !x.is_finite() || !v_per_ms.is_finite() || !target.is_finite() || !threshold.is_valid() {
        return true;
    }
    (x - target).abs() < threshold.displacement && v_per_ms.abs() < threshold.velocity
}

/// Validates spring physics parameters and endpoints.
pub fn is_valid_spring_params(
    x0: f32,
    target: f32,
    stiffness: f32,
    damping: f32,
    mass: f32,
    threshold: RestThreshold,
) -> bool {
    [x0, target, stiffness, damping, mass]
        .into_iter()
        .all(f32::is_finite)
        && stiffness > 0.0
        && damping > 0.0
        && mass > 0.0
        && threshold.is_valid()
}

/// Error returned by [`Spring::try_from_params`] when spring physics parameters are invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidSpringParams;

impl std::fmt::Display for InvalidSpringParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid spring parameters: stiffness, damping, mass, and threshold must be positive finite numbers")
    }
}

impl std::error::Error for InvalidSpringParams {}

/// Damped spring toward `target`. `stiffness` is per second squared and
/// `damping` is per second (already divided by mass). `v0` and [`Simulation::dx`]
/// stay in scene units per millisecond, matching [`Friction`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub x0: f32,
    pub v0: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub threshold: RestThreshold,
}

impl Spring {
    /// Upper time bound (ms) after which any spring snaps to its target and completes.
    pub const MAX_DURATION_MS: f64 = 30_000.0;

    /// Validates finite `x0`, `velocity_per_sec`, `target`,
    /// finite `stiffness > 0.0`, `damping > 0.0`, `mass > 0.0`, and `threshold.is_valid()`.
    pub fn try_from_params(
        x0: f32,
        velocity_per_sec: f32,
        target: f32,
        stiffness: f32,
        damping: f32,
        mass: f32,
        threshold: RestThreshold,
    ) -> Result<Self, InvalidSpringParams> {
        if !velocity_per_sec.is_finite()
            || !is_valid_spring_params(x0, target, stiffness, damping, mass, threshold)
        {
            return Err(InvalidSpringParams);
        }
        let k = stiffness / mass;
        let c = damping / mass;
        let v0 = velocity_per_sec / 1000.0;
        if !k.is_finite() || k <= 0.0 || !c.is_finite() || c <= 0.0 || !v0.is_finite() {
            return Err(InvalidSpringParams);
        }
        Ok(Self {
            x0,
            v0,
            target,
            stiffness: k,
            damping: c,
            threshold,
        })
    }

    /// Normalizes public-API physics parameters (`velocity_per_sec` in units/s, `mass > 0`).
    pub fn from_params(
        x0: f32,
        velocity_per_sec: f32,
        target: f32,
        stiffness: f32,
        damping: f32,
        mass: f32,
        threshold: RestThreshold,
    ) -> Self {
        let safe_x0 = if x0.is_finite() { x0 } else { 0.0 };
        let safe_target = if target.is_finite() { target } else { safe_x0 };
        let safe_v0 = if velocity_per_sec.is_finite() {
            velocity_per_sec / 1000.0
        } else {
            0.0
        };
        let m = if mass.is_finite() && mass > 0.0 {
            mass
        } else {
            1.0
        };
        let k = if stiffness.is_finite() && stiffness > 0.0 {
            stiffness / m
        } else {
            0.0
        };
        let c = if damping.is_finite() && damping > 0.0 {
            damping / m
        } else {
            0.0
        };
        let safe_threshold = if threshold.is_valid() {
            threshold
        } else {
            RestThreshold::UNIT
        };
        Self {
            x0: safe_x0,
            v0: safe_v0,
            target: safe_target,
            stiffness: k,
            damping: c,
            threshold: safe_threshold,
        }
    }
}

impl Simulation for Spring {
    fn x(&self, t_ms: f64) -> f32 {
        let safe_target = if self.target.is_finite() {
            self.target
        } else {
            0.0
        };
        if !t_ms.is_finite() || t_ms >= Self::MAX_DURATION_MS {
            return safe_target;
        }
        let x = spring_sample(self, crate::cast::f32_from_f64(t_ms)).0;
        if x.is_finite() { x } else { safe_target }
    }

    fn dx(&self, t_ms: f64) -> f32 {
        if !t_ms.is_finite() || t_ms >= Self::MAX_DURATION_MS {
            return 0.0;
        }
        let v = spring_sample(self, crate::cast::f32_from_f64(t_ms)).1;
        if v.is_finite() { v } else { 0.0 }
    }

    fn done(&self, t_ms: f64) -> bool {
        if !t_ms.is_finite() || t_ms >= Self::MAX_DURATION_MS {
            return true;
        }
        let (x, v) = spring_sample(self, crate::cast::f32_from_f64(t_ms));
        spring_is_at_rest(x, v, self.target, self.threshold)
    }

    fn terminal(&self) -> f32 {
        self.target
    }

    fn compositor_curve(&self) -> Option<MotionCurve> {
        ([self.x0, self.v0, self.target, self.stiffness, self.damping]
            .into_iter()
            .all(f32::is_finite)
            && self.stiffness > 0.0
            && self.damping > 0.0
            && self.threshold.is_valid())
        .then_some(MotionCurve::Spring {
            x0: self.x0,
            v0: self.v0,
            target: self.target,
            stiffness: self.stiffness,
            damping: self.damping,
            threshold: self.threshold,
        })
    }
}

/// Exponential inertial decay with optional clamping and elastic boundary bounce.
///
/// `v0` is in units per millisecond; use [`DecaySimulation::from_params`] for units/second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecaySimulation {
    pub x0: f32,
    pub v0: f32,
    pub tau_ms: f32,
    pub clamp: Option<[f32; 2]>,
    pub bounce: bool,
    pub threshold: RestThreshold,
}

impl DecaySimulation {
    /// Creates a decay simulation from public-API `velocity_per_sec` (units/s) and `deceleration`
    /// rate per millisecond (default `0.998`, matching iOS normal scroll).
    pub fn from_params(
        x0: f32,
        velocity_per_sec: f32,
        deceleration: f64,
        clamp: Option<[f32; 2]>,
        bounce: bool,
        threshold: RestThreshold,
    ) -> Self {
        let tau = Decay::Rate(deceleration).tau_ms();
        Self {
            x0,
            v0: velocity_per_sec / 1000.0,
            tau_ms: crate::cast::f32_from_f64(if tau > 0.0 { tau } else { 500.0 }),
            clamp,
            bounce,
            threshold,
        }
    }

    fn raw_x(&self, t_ms: f64) -> f32 {
        if !(self.tau_ms.is_finite() && self.tau_ms > 0.0) || !t_ms.is_finite() || t_ms <= 0.0 {
            return self.x0;
        }
        let t = crate::cast::f32_from_f64(t_ms);
        self.x0 + self.v0 * self.tau_ms * (1.0 - (-t / self.tau_ms).exp())
    }

    fn raw_dx(&self, t_ms: f64) -> f32 {
        if !(self.tau_ms.is_finite() && self.tau_ms > 0.0) || !t_ms.is_finite() || t_ms < 0.0 {
            return 0.0;
        }
        let t = crate::cast::f32_from_f64(t_ms);
        self.v0 * (-t / self.tau_ms).exp()
    }

    /// Analytical boundary impact time `(t_impact_ms, boundary_val)` against `clamp = Some([min, max])`:
    /// solves `x0 + v0 * tau_ms * (1 - exp(-t / tau_ms)) == boundary`.
    pub fn impact_time_ms(&self) -> Option<(f64, f32)> {
        let [min, max] = self.clamp?;
        if !min.is_finite()
            || !max.is_finite()
            || min > max
            || !self.x0.is_finite()
            || !self.v0.is_finite()
            || !self.tau_ms.is_finite()
            || self.tau_ms <= 0.0
        {
            return None;
        }
        if self.x0 < min {
            return Some((0.0, min));
        }
        if self.x0 > max {
            return Some((0.0, max));
        }
        if self.v0 == 0.0 {
            return None;
        }
        let boundary = if self.v0 < 0.0 { min } else { max };
        let delta = f64::from(boundary) - f64::from(self.x0);
        let tau = f64::from(self.tau_ms);
        let disp = f64::from(self.v0) * tau;
        if !disp.is_finite() || disp == 0.0 {
            return None;
        }
        let ratio = delta / disp;
        let exp_term = 1.0 - ratio;
        if !exp_term.is_finite() || exp_term <= 0.0 {
            return None;
        }
        let t_impact = (-tau * exp_term.ln()).max(0.0);
        t_impact.is_finite().then_some((t_impact, boundary))
    }

    /// Evaluates pure exponential decay for `t_ms < t_impact`; at `t_ms >= t_impact`,
    /// clamps to `(boundary, 0.0, true)` when `!bounce`, or hands off at `(x0 = boundary, v0 = raw_dx(t_impact))`
    /// to a critically-damped `Spring` (`zeta = 1.0`) evaluated at `dt = t_ms - t_impact` when `bounce == true`
    /// (guaranteeing C0 position and C1 velocity continuity across `t_impact`).
    /// Any NaN/non-finite input immediately settles (`done = true`, velocity `0.0`).
    pub fn sample_all(&self, t_ms: f64) -> (f32, f32, bool) {
        if !t_ms.is_finite()
            || !self.x0.is_finite()
            || !self.v0.is_finite()
            || !self.tau_ms.is_finite()
            || self.tau_ms <= 0.0
            || !self.threshold.is_valid()
        {
            let fallback = if self.x0.is_finite() { self.x0 } else { 0.0 };
            return (fallback, 0.0, true);
        }
        if let Some((t_impact, boundary)) = self.impact_time_ms()
            && t_ms >= t_impact
        {
            if !self.bounce {
                return (boundary, 0.0, true);
            }
            const BOUNCE_STIFFNESS: f32 = 180.0;
            let bounce_damping = 2.0 * BOUNCE_STIFFNESS.sqrt();
            let start_x = if t_impact == 0.0 { self.x0 } else { boundary };
            let v_impact = self.raw_dx(t_impact);
            let spring = Spring {
                x0: start_x,
                v0: v_impact,
                target: boundary,
                stiffness: BOUNCE_STIFFNESS,
                damping: bounce_damping,
                threshold: self.threshold,
            };
            let dt = (t_ms - t_impact).max(0.0);
            if !dt.is_finite() || dt >= Spring::MAX_DURATION_MS {
                return (boundary, 0.0, true);
            }
            let (sx, sv) = spring_sample(&spring, crate::cast::f32_from_f64(dt));
            if !sx.is_finite() || !sv.is_finite() {
                return (boundary, 0.0, true);
            }
            let done = spring_is_at_rest(sx, sv, boundary, self.threshold);
            return if done {
                (boundary, 0.0, true)
            } else {
                (sx, sv, false)
            };
        }
        let raw_x = self.raw_x(t_ms);
        let raw_v = self.raw_dx(t_ms);
        if !raw_x.is_finite() || !raw_v.is_finite() {
            return (self.x0, 0.0, true);
        }
        let done = raw_v.abs() < self.threshold.velocity;
        (raw_x, raw_v, done)
    }
}

impl Simulation for DecaySimulation {
    fn x(&self, t_ms: f64) -> f32 {
        self.sample_all(t_ms).0
    }

    fn dx(&self, t_ms: f64) -> f32 {
        self.sample_all(t_ms).1
    }

    fn done(&self, t_ms: f64) -> bool {
        self.sample_all(t_ms).2
    }

    fn terminal(&self) -> f32 {
        let end = if self.tau_ms.is_finite() && self.tau_ms > 0.0 {
            self.x0 + self.v0 * self.tau_ms
        } else {
            self.x0
        };
        if let Some([min, max]) = self.clamp
            && min <= max
            && min.is_finite()
            && max.is_finite()
        {
            end.clamp(min, max)
        } else {
            end
        }
    }

    fn compositor_curve(&self) -> Option<MotionCurve> {
        (self.x0.is_finite()
            && self.v0.is_finite()
            && self.tau_ms.is_finite()
            && self.tau_ms > 0.0
            && self.threshold.is_valid())
        .then_some(MotionCurve::Decay {
            x0: self.x0,
            v0: self.v0,
            tau_ms: self.tau_ms,
            clamp: self.clamp,
            bounce: self.bounce,
            threshold: self.threshold,
        })
    }
}

mod curve;
pub mod graph;
pub mod timeline;

pub use curve::{Easing, MotionCurve, Tween};
pub use graph::{CompiledSubgraph, DerivedOp, Extrapolate, MotionGraph, ValueId};
pub use timeline::{
    ActiveTimeline, KeyframeStop, StartPolicy, TimelineId, TimelineSpec, TimelineTick,
};

fn spring_sample(spring: &Spring, t_ms: f32) -> (f32, f32) {
    if !(spring.stiffness.is_finite() && spring.stiffness > 0.0) || !t_ms.is_finite() || t_ms <= 0.0
    {
        return (spring.x0, spring.v0);
    }
    let t = t_ms / 1000.0;
    let v0 = spring.v0 * 1000.0;
    let (x, v_per_sec) = spring_sample_seconds(spring, t, v0);
    (x, v_per_sec / 1000.0)
}

fn spring_sample_seconds(spring: &Spring, t: f32, v0: f32) -> (f32, f32) {
    if !spring.x0.is_finite()
        || !spring.target.is_finite()
        || !spring.stiffness.is_finite()
        || spring.stiffness <= 0.0
        || !spring.damping.is_finite()
        || spring.damping < 0.0
        || !t.is_finite()
        || t < 0.0
        || !v0.is_finite()
    {
        return (
            if spring.target.is_finite() {
                spring.target
            } else {
                0.0
            },
            0.0,
        );
    }
    let omega = spring.stiffness.sqrt();
    let zeta = spring.damping / (2.0 * omega);
    let offset = spring.x0 - spring.target;
    if !omega.is_finite() || omega <= 0.0 || !zeta.is_finite() || !offset.is_finite() {
        return (spring.target, 0.0);
    }
    let (x, v) = if (zeta - 1.0).abs() < 1.0e-3 {
        let decay = (-omega * t).exp();
        let x = spring.target + (offset + (v0 + omega * offset) * t) * decay;
        let v =
            (v0 + omega * offset) * decay + (offset + (v0 + omega * offset) * t) * (-omega) * decay;
        (x, v)
    } else if zeta < 1.0 {
        let omega_d = omega * (1.0 - zeta * zeta).max(0.0).sqrt();
        if !omega_d.is_finite() || omega_d <= 1.0e-6 {
            let decay = (-omega * t).exp();
            let x = spring.target + (offset + (v0 + omega * offset) * t) * decay;
            let v = (v0 + omega * offset) * decay
                + (offset + (v0 + omega * offset) * t) * (-omega) * decay;
            (x, v)
        } else {
            let decay = (-zeta * omega * t).exp();
            let a = offset;
            let b = (v0 + zeta * omega * a) / omega_d;
            let cos = (omega_d * t).cos();
            let sin = (omega_d * t).sin();
            let x = spring.target + decay * (a * cos + b * sin);
            let v = -zeta * omega * decay * (a * cos + b * sin)
                + decay * (-a * omega_d * sin + b * omega_d * cos);
            (x, v)
        }
    } else {
        let disc = (zeta * zeta - 1.0).max(0.0).sqrt();
        let r1 = -omega * (zeta - disc);
        let r2 = -omega * (zeta + disc);
        let denom = r2 - r1;
        if !denom.is_finite() || denom.abs() < 1.0e-6 {
            let decay = (-omega * t).exp();
            let x = spring.target + (offset + (v0 + omega * offset) * t) * decay;
            let v = (v0 + omega * offset) * decay
                + (offset + (v0 + omega * offset) * t) * (-omega) * decay;
            (x, v)
        } else {
            let b = (v0 - r1 * offset) / denom;
            let a = offset - b;
            let e1 = (r1 * t).exp();
            let e2 = (r2 * t).exp();
            let x = spring.target + a * e1 + b * e2;
            let v = a * r1 * e1 + b * r2 * e2;
            (x, v)
        }
    };
    if x.is_finite() && v.is_finite() {
        (x, v)
    } else {
        (spring.target, 0.0)
    }
}

/// Scroll friction time constant, in milliseconds.
pub const SCROLL_TAU_MS: f32 = 500.0;

/// Canonical 2D transform scalar field shared by animations, compositor tracks, and scroll bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TransformField {
    TranslateX,
    TranslateY,
    Rotate,
    Scale,
    ScaleX,
    ScaleY,
}

impl TransformField {
    /// Returns `true` when two transform fields write overlapping components on the same layer.
    pub const fn conflicts(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::TranslateX, Self::TranslateX)
                | (Self::TranslateY, Self::TranslateY)
                | (Self::Rotate, Self::Rotate)
                | (Self::Scale, Self::Scale | Self::ScaleX | Self::ScaleY)
                | (Self::ScaleX, Self::Scale | Self::ScaleX)
                | (Self::ScaleY, Self::Scale | Self::ScaleY)
        )
    }
}

/// Canonical animation/compositor property channel across the entire engine.
///
/// `Opacity` is uniformly normalized to `0.0..=1.0` (`RestThreshold::UNIT`) everywhere;
/// conversion to `0..=255` happens solely via [`opacity_to_alpha_u8`] at paint/layer writeback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnimChannel {
    Transform(TransformField),
    Opacity,
    BorderRadius,
    BlurSigma,
    BackdropBlurSigma,
    BackgroundColor,
    BorderColor,
    Color,
    ScrollX,
    ScrollY,
    OverscrollX,
    OverscrollY,
    ShaderUniform(u8),
}

impl AnimChannel {
    #[inline]
    pub const fn transform_field(self) -> Option<TransformField> {
        match self {
            Self::Transform(field) => Some(field),
            _ => None,
        }
    }

    #[inline]
    pub const fn is_scroll(self) -> bool {
        matches!(
            self,
            Self::ScrollX | Self::ScrollY | Self::OverscrollX | Self::OverscrollY
        )
    }

    #[inline]
    pub const fn is_color(self) -> bool {
        matches!(
            self,
            Self::BackgroundColor | Self::BorderColor | Self::Color
        )
    }

    #[inline]
    pub const fn conflicts(self, other: Self) -> bool {
        match (self, other) {
            (Self::Transform(a), Self::Transform(b)) => a.conflicts(b),
            (Self::ShaderUniform(a), Self::ShaderUniform(b)) => a == b,
            (Self::Opacity, Self::Opacity)
            | (Self::BorderRadius, Self::BorderRadius)
            | (Self::BlurSigma, Self::BlurSigma)
            | (Self::BackdropBlurSigma, Self::BackdropBlurSigma)
            | (Self::BackgroundColor, Self::BackgroundColor)
            | (Self::BorderColor, Self::BorderColor)
            | (Self::Color, Self::Color)
            | (Self::ScrollX, Self::ScrollX)
            | (Self::ScrollY, Self::ScrollY)
            | (Self::OverscrollX, Self::OverscrollX)
            | (Self::OverscrollY, Self::OverscrollY) => true,
            _ => false,
        }
    }
}

/// Converts a normalized `0.0..=1.0` opacity scalar into a `0..=255` alpha byte.
///
/// This is the sole conversion boundary between normalized animation/compositor opacity
/// and `LayerKind::Opacity` / `PaintProps::alpha`.
#[inline]
pub fn opacity_to_alpha_u8(normalized: f32) -> u8 {
    if !normalized.is_finite() {
        return 0;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped normalized opacity * 255.0 fits in 0..=255"
    )]
    let alpha = (normalized.clamp(0.0, 1.0) * 255.0).round() as u8;
    alpha
}

/// Property a motion writes on each sample (validated subset of [`AnimChannel`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnimProp {
    ScrollX,
    ScrollY,
    Opacity,
    TranslateX,
    TranslateY,
    Rotate,
    Scale,
    OverscrollX,
    OverscrollY,
    /// Indexed runtime effect uniform in the shader's own units.
    ShaderUniform(u8),
    ScaleX,
    ScaleY,
    BorderRadius,
    BackgroundColor,
    BorderColor,
    Color,
}

impl AnimProp {
    #[inline]
    pub const fn channel(self) -> AnimChannel {
        match self {
            Self::ScrollX => AnimChannel::ScrollX,
            Self::ScrollY => AnimChannel::ScrollY,
            Self::Opacity => AnimChannel::Opacity,
            Self::TranslateX => AnimChannel::Transform(TransformField::TranslateX),
            Self::TranslateY => AnimChannel::Transform(TransformField::TranslateY),
            Self::Rotate => AnimChannel::Transform(TransformField::Rotate),
            Self::Scale => AnimChannel::Transform(TransformField::Scale),
            Self::ScaleX => AnimChannel::Transform(TransformField::ScaleX),
            Self::ScaleY => AnimChannel::Transform(TransformField::ScaleY),
            Self::OverscrollX => AnimChannel::OverscrollX,
            Self::OverscrollY => AnimChannel::OverscrollY,
            Self::ShaderUniform(slot) => AnimChannel::ShaderUniform(slot),
            Self::BorderRadius => AnimChannel::BorderRadius,
            Self::BackgroundColor => AnimChannel::BackgroundColor,
            Self::BorderColor => AnimChannel::BorderColor,
            Self::Color => AnimChannel::Color,
        }
    }

    #[inline]
    pub const fn transform_field(self) -> Option<TransformField> {
        self.channel().transform_field()
    }

    /// Script name used by `onMotionEnd`. Matches `guard.ts`.
    pub fn script_name(self) -> &'static str {
        match self {
            Self::ScrollX => "scrollX",
            Self::ScrollY => "scrollY",
            Self::Opacity => "opacity",
            Self::TranslateX => "translateX",
            Self::TranslateY => "translateY",
            Self::Rotate => "rotate",
            Self::Scale => "scale",
            Self::ScaleX => "scaleX",
            Self::ScaleY => "scaleY",
            Self::BorderRadius => "borderRadius",
            Self::BackgroundColor => "backgroundColor",
            Self::BorderColor => "borderColor",
            Self::Color => "color",
            Self::OverscrollX => "overscrollX",
            Self::OverscrollY => "overscrollY",
            Self::ShaderUniform(_) => "shaderUniform",
        }
    }

    pub const fn is_color(self) -> bool {
        self.channel().is_color()
    }

    pub(crate) const fn conflicts(self, other: Self) -> bool {
        self.channel().conflicts(other.channel())
    }
}

/// Default asymptotic rubber band used by touch scrolling.
pub const DEFAULT_BAND: Band = Band::Curve {
    c: 0.55,
    max_dimension: None,
};
/// Tighter asymptotic rubber band used by phased trackpad wheel input.
pub const TRACKPAD_BAND: Band = Band::Curve {
    c: 0.35,
    max_dimension: Some(260.0),
};
/// Critical damping at ω = 22 retraces 95% of a resting stretch in about 216ms.
pub const OVERSCROLL_STIFFNESS: f32 = 484.0;
pub const OVERSCROLL_DAMPING: f32 = 44.0;
/// Tighter return spring used by phased trackpad wheel input.
pub const TRACKPAD_OVERSCROLL_STIFFNESS: f32 = 576.0;
pub const TRACKPAD_OVERSCROLL_DAMPING: f32 = 48.0;
/// Paging and programmatic scroll spring, per second.
pub const SNAP_STIFFNESS: f32 = 220.0;
pub const SNAP_DAMPING: f32 = 30.0;
/// Fraction of the distance past the scroll edge that becomes overscroll.
pub const OVERSCROLL_FACTOR: f32 = 0.55;

/// How a programmatic scroll reaches its target offset.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ScrollMotion {
    Instant,
    #[default]
    DefaultSpring,
    Spring {
        stiffness: f32,
        damping: f32,
    },
}

/// Frozen spring used by JS `scrollTo(..., true)` calls.
pub const JS_PROGRAMMATIC_SCROLL_SPRING: ScrollMotion = ScrollMotion::Spring {
    stiffness: 250.0,
    damping: 30.0,
};

/// How a drag past the edge maps to overscroll.
///
/// `Linear` multiplies the overflow by a constant factor: the historical
/// behavior. For `Curve`, the stretch grows with the overflow, its slope
/// shrinks, and the stretch approaches the viewport extent or a smaller cap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Band {
    Linear { factor: f32 },
    Curve { c: f32, max_dimension: Option<f32> },
}

impl Band {
    /// Overscroll for `over` points past the edge of a `dimension`-sized scroll.
    pub fn stretch(self, over: f32, dimension: f32) -> f32 {
        // The sign travels with the overflow: pulling past the top edge
        // reports negative overscroll, past the bottom edge positive.
        let sign = if over < 0.0 { -1.0 } else { 1.0 };
        let over = over.abs();
        if over == 0.0 || !(over.is_finite() && dimension.is_finite()) {
            return 0.0;
        }
        match self {
            Self::Linear { factor } => sign * factor * over,
            Self::Curve { c, max_dimension } => {
                let dimension = dimension.min(max_dimension.unwrap_or(dimension));
                if !(c.is_finite() && c > 0.0) || dimension <= 0.0 {
                    return 0.0;
                }
                // d(x) = D (1 - 1 / (c x / D + 1)); at x = D/c the stretch is
                // half the ceiling and the slope keeps falling.
                let ratio = c * over / dimension + 1.0;
                sign * dimension * (1.0 - 1.0 / ratio)
            }
        }
    }

    /// Derivative of [`Band::stretch`] with respect to overflow.
    ///
    /// `Linear` is the constant factor. `Curve` is `c D² / (c|over| + D)²`,
    /// which is `c` at the edge and falls as the pull deepens.
    pub fn slope(self, over: f32, dimension: f32) -> f32 {
        if !over.is_finite() || !dimension.is_finite() || dimension <= 0.0 {
            return 0.0;
        }
        match self {
            Self::Linear { factor } => {
                if factor.is_finite() && factor > 0.0 {
                    factor
                } else {
                    0.0
                }
            }
            Self::Curve { c, max_dimension } => {
                let dimension = dimension.min(max_dimension.unwrap_or(dimension));
                if !(c.is_finite() && c > 0.0) || dimension <= 0.0 {
                    return 0.0;
                }
                let ratio = dimension / (c * over.abs() + dimension);
                c * ratio * ratio
            }
        }
    }

    /// Derivative evaluated at the already stretched viewport position.
    pub(crate) fn slope_at_stretch(self, stretch: f32, dimension: f32) -> f32 {
        if !stretch.is_finite() {
            return 0.0;
        }
        let edge_slope = self.slope(0.0, dimension);
        if let Self::Curve { max_dimension, .. } = self
            && edge_slope > 0.0
        {
            let dimension = dimension.min(max_dimension.unwrap_or(dimension));
            // The fraction of the viewport still covered is D / (c|over| + D).
            let remaining = (1.0 - stretch.abs() / dimension).max(0.0);
            edge_slope * remaining * remaining
        } else {
            edge_slope
        }
    }

    /// Inverse of [`Band::stretch`]: overflow past the edge for a stretched distance.
    pub fn unstretch(self, stretch: f32, dimension: f32) -> f32 {
        if !stretch.is_finite() || !dimension.is_finite() || stretch == 0.0 {
            return 0.0;
        }
        let sign = stretch.signum();
        let abs = stretch.abs();
        match self {
            Self::Linear { factor } => {
                if factor.is_finite() && factor > 0.0 {
                    sign * abs / factor
                } else {
                    0.0
                }
            }
            Self::Curve { c, max_dimension } => {
                let dimension = dimension.min(max_dimension.unwrap_or(dimension));
                if !(c.is_finite() && c > 0.0) || dimension <= 0.0 {
                    return 0.0;
                }
                let clamped = abs.min(dimension * 0.999);
                sign * dimension * clamped / (c * (dimension - clamped))
            }
        }
    }
}

/// How a coast loses speed.
///
/// `Tau` is the historical time constant. `Rate` is `decelerationRate`
/// semantics: speed multiplies by `rate` each millisecond. `Rate(0.998)` is
/// the iOS normal profile and equals a tau of about 500ms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Decay {
    Tau(f64),
    Rate(f64),
}

impl Decay {
    /// The time constant this decay is equivalent to, for `Friction`.
    pub fn tau_ms(self) -> f64 {
        match self {
            Self::Tau(tau) => tau,
            Self::Rate(rate) => {
                if rate.is_finite() && (0.0..1.0).contains(&rate) {
                    -1.0 / rate.ln()
                } else {
                    0.0
                }
            }
        }
    }
}

/// How a scroll treats a drag past its limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverscrollMode {
    /// Offset stays on the limit. The band maps the overflow to overscroll.
    RubberBand,
    /// Offset stays on the limit and overscroll stays zero.
    Clamp,
}

/// Which edge of a snap interval lines up with the viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapAlign {
    Start,
    Center,
    End,
}

/// One axis of periodic snap targets, in scene points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SnapGrid {
    pub interval: f32,
    pub align: SnapAlign,
}

/// Which axes a scroll is allowed to move.
///
/// `Both` is the historical default: the larger pointer delta picks the axis.
/// A declared axis never moves the other component.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ScrollAxis {
    Vertical,
    Horizontal,
    #[default]
    Both,
}

impl ScrollAxis {
    pub fn allows_x(self) -> bool {
        matches!(self, Self::Horizontal | Self::Both)
    }

    pub fn allows_y(self) -> bool {
        matches!(self, Self::Vertical | Self::Both)
    }

    /// Scroll and overscroll motions. Other props are not scroll axes.
    pub fn allows(self, prop: AnimProp) -> bool {
        match prop {
            AnimProp::ScrollX | AnimProp::OverscrollX => self.allows_x(),
            AnimProp::ScrollY | AnimProp::OverscrollY => self.allows_y(),
            _ => false,
        }
    }

    /// Drops the component this axis does not scroll.
    pub fn filter(self, x: f32, y: f32) -> (f32, f32) {
        (
            if self.allows_x() { x } else { 0.0 },
            if self.allows_y() { y } else { 0.0 },
        )
    }
}

macro_rules! coded_trinary {
    ($ty:ident, $default:ident, $one:ident, $two:ident) => {
        impl $ty {
            pub fn from_code(code: i32) -> Self {
                match code {
                    1 => Self::$one,
                    2 => Self::$two,
                    _ => Self::$default,
                }
            }

            pub fn code(self) -> i32 {
                match self {
                    Self::$default => 0,
                    Self::$one => 1,
                    Self::$two => 2,
                }
            }
        }
    };
}

coded_trinary!(ScrollAxis, Both, Vertical, Horizontal);

/// Whether a drag on the declared axis is claimed.
///
/// `Content` needs room in the drag direction. `Always` claims even at the
/// edge, so rubber-band and refresh can run. `Never` leaves the drag for an
/// ancestor. `Overflow` allows edge capture on axes with a scrollable range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ScrollAccept {
    #[default]
    Content,
    Always,
    Never,
    Overflow,
}

impl ScrollAccept {
    pub fn from_code(code: i32) -> Self {
        match code {
            1 => Self::Always,
            2 => Self::Never,
            3 => Self::Overflow,
            _ => Self::Content,
        }
    }

    pub fn code(self) -> i32 {
        match self {
            Self::Content => 0,
            Self::Always => 1,
            Self::Never => 2,
            Self::Overflow => 3,
        }
    }
}

/// Which distance arms a refresh. The threshold lives on the scroll node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PullMode {
    #[default]
    Off,
    /// `max(0, -overscroll.y)` while dragging. Commit when the phase returns to idle.
    Overscroll,
    /// Sum of top-edge clamp loss. Commit on drag end.
    Edge,
}

coded_trinary!(PullMode, Off, Overscroll, Edge);

/// Per-scroll motion parameters. [`Default`] is [`ScrollPhysics::BOUNCING`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollPhysics {
    /// How a coast decelerates. The default is a 500ms time constant.
    pub decay: Decay,
    /// How a drag past the edge stretches. `None` uses [`DEFAULT_BAND`] for
    /// touch and [`TRACKPAD_BAND`] for phased wheel input.
    pub band: Option<Band>,
    pub overscroll: OverscrollMode,
    /// `None` uses [`OVERSCROLL_STIFFNESS`] for touch and
    /// [`TRACKPAD_OVERSCROLL_STIFFNESS`] for phased wheel input.
    pub overscroll_stiffness: Option<f32>,
    /// `None` uses [`OVERSCROLL_DAMPING`] for touch and
    /// [`TRACKPAD_OVERSCROLL_DAMPING`] for phased wheel input.
    pub overscroll_damping: Option<f32>,
    /// Spring that pulls a snapped or programmatic scroll to rest. Separate
    /// from the overscroll spring so paging can feel firmer than the band.
    pub snap_stiffness: f32,
    pub snap_damping: f32,
    pub snap_x: Option<SnapGrid>,
    pub snap_y: Option<SnapGrid>,
    pub accept: ScrollAccept,
}

impl Default for ScrollPhysics {
    fn default() -> Self {
        Self::BOUNCING
    }
}

impl ScrollPhysics {
    /// Asymptotic rubber band, 500ms coast, and a critically damped return.
    /// A behavior preset, not a platform. `accept` stays [`ScrollAccept::Content`].
    pub const BOUNCING: Self = Self {
        decay: Decay::Tau(500.0),
        band: None,
        overscroll: OverscrollMode::RubberBand,
        overscroll_stiffness: None,
        overscroll_damping: None,
        snap_stiffness: SNAP_STIFFNESS,
        snap_damping: SNAP_DAMPING,
        snap_x: None,
        snap_y: None,
        accept: ScrollAccept::Content,
    };

    pub const fn resolved_band(self) -> Band {
        match self.band {
            Some(band) => band,
            None => DEFAULT_BAND,
        }
    }

    pub const fn resolved_overscroll_stiffness(self) -> f32 {
        match self.overscroll_stiffness {
            Some(stiffness) => stiffness,
            None => OVERSCROLL_STIFFNESS,
        }
    }

    pub const fn resolved_overscroll_damping(self) -> f32 {
        match self.overscroll_damping {
            Some(damping) => damping,
            None => OVERSCROLL_DAMPING,
        }
    }

    /// Phased wheel input uses a tighter default band and return spring.
    pub(crate) fn for_trackpad(mut self) -> Self {
        self.band.get_or_insert(TRACKPAD_BAND);
        self.overscroll_stiffness
            .get_or_insert(TRACKPAD_OVERSCROLL_STIFFNESS);
        self.overscroll_damping
            .get_or_insert(TRACKPAD_OVERSCROLL_DAMPING);
        self
    }

    /// Offset stops at the limit. Overscroll stays zero.
    pub const CLAMPING: Self = Self {
        overscroll: OverscrollMode::Clamp,
        ..Self::BOUNCING
    };

    /// The tau the coasting friction uses, whichever decay spelling chose it.
    pub fn tau_ms(self) -> f32 {
        crate::cast::f32_from_f64(self.decay.tau_ms())
    }

    /// Overscroll for `over` points past the edge of a `dimension`-sized scroll.
    pub fn stretch(self, over: f32, dimension: f32) -> f32 {
        match self.overscroll {
            OverscrollMode::Clamp => 0.0,
            OverscrollMode::RubberBand => self.resolved_band().stretch(over, dimension),
        }
    }
}

/// Coast, drag, and settle. Emitted only when the value changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ScrollPhase {
    #[default]
    Idle,
    Dragging,
    Coasting,
    Settling,
}

impl ScrollPhase {
    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Dragging => "dragging",
            Self::Coasting => "coasting",
            Self::Settling => "settling",
        }
    }

    pub fn code(self) -> i32 {
        match self {
            Self::Idle => 0,
            Self::Dragging => 1,
            Self::Coasting => 2,
            Self::Settling => 3,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_timestamps_match_at_60_and_120_hertz() {
        let motion = Friction {
            x0: 0.0,
            v0: 2.0,
            tau_ms: SCROLL_TAU_MS,
        };
        let slow = [0.0, 16.0, 32.0];
        let fast = [0.0, 8.0, 16.0, 24.0, 32.0];
        let slow_end = motion.x(*slow.last().unwrap());
        let fast_end = motion.x(*fast.last().unwrap());
        assert!((slow_end - fast_end).abs() < 1.0e-4);
        assert!((motion.x(16.0) - motion.x(fast[2])).abs() < 1.0e-4);
    }

    #[test]
    fn a_spring_settles_on_its_target() {
        let spring = Spring {
            x0: 0.0,
            v0: 0.0,
            target: 10.0,
            stiffness: OVERSCROLL_STIFFNESS,
            damping: OVERSCROLL_DAMPING,
            threshold: RestThreshold::POINTS,
        };
        assert!(
            (spring.x(16.0) - 10.0).abs() > 1.0,
            "16ms should still be in flight, got {}",
            spring.x(16.0)
        );
        assert!(spring.done(400.0));
        assert!((spring.x(400.0) - 10.0).abs() < 0.5);
    }

    #[test]
    fn small_amplitude_scale_and_opacity_springs_do_not_finish_at_t_zero() {
        let scale_spring = Spring::from_params(
            1.05,
            0.0,
            1.0,
            320.0,
            24.0,
            1.0,
            RestThreshold::for_normalized_prop(AnimProp::Scale),
        );
        assert!(
            !scale_spring.done(0.0),
            "scale 1.05->1.0 must not terminate at t=0"
        );
        assert!(!scale_spring.done(16.0));
        let curve = scale_spring.compositor_curve().expect("curve");
        assert_eq!(curve.sample(0.0).1, scale_spring.done(0.0));
        assert_eq!(curve.sample(16.0).1, scale_spring.done(16.0));
        assert!(scale_spring.done(1500.0));
        assert!(curve.sample(1500.0).1);

        let opacity_spring = Spring::from_params(
            0.0,
            0.0,
            1.0,
            260.0,
            26.0,
            1.0,
            RestThreshold::for_normalized_prop(AnimProp::Opacity),
        );
        assert!(!opacity_spring.done(0.0));
        assert!(!opacity_spring.done(16.0));
        assert!(opacity_spring.done(1500.0));
    }

    #[test]
    fn release_slope_matches_the_drag_at_its_displayed_stretch() {
        let band = ScrollPhysics::BOUNCING.resolved_band();
        let dimension = 400.0;
        for overflow in [-600.0, -40.0, 0.0, 40.0, 600.0] {
            let stretch = band.stretch(overflow, dimension);
            let drag_slope =
                band.stretch(overflow + 0.5, dimension) - band.stretch(overflow - 0.5, dimension);
            assert!(
                (band.slope_at_stretch(stretch, dimension) - drag_slope).abs() < 0.001,
                "release velocity did not match drag velocity at overflow {overflow}"
            );
        }
        let linear = Band::Linear { factor: 0.5 };
        assert_eq!(linear.slope_at_stretch(-40.0, dimension), 0.5);
    }

    #[test]
    fn unstretch_inverts_stretch() {
        let curve = ScrollPhysics::BOUNCING.resolved_band();
        let dim = 400.0;
        for overflow in [-600.0, -40.0, 0.0, 40.0, 600.0] {
            let stretch = curve.stretch(overflow, dim);
            let recovered = curve.unstretch(stretch, dim);
            assert!(
                (recovered - overflow).abs() < 1.0e-2,
                "curve overflow {overflow} -> {stretch} -> {recovered}"
            );
        }
        let linear = Band::Linear { factor: 0.55 };
        for overflow in [-120.0, 0.0, 80.0] {
            let recovered = linear.unstretch(linear.stretch(overflow, dim), dim);
            assert!((recovered - overflow).abs() < 1.0e-4);
        }
    }

    #[test]
    fn bouncing_is_the_default_and_clamping_drops_the_band() {
        assert_eq!(ScrollPhysics::default(), ScrollPhysics::BOUNCING);
        assert_eq!(ScrollPhysics::CLAMPING.overscroll, OverscrollMode::Clamp);
        assert_eq!(ScrollPhysics::CLAMPING.stretch(40.0, 80.0), 0.0);
        let band = ScrollPhysics::BOUNCING.resolved_band();
        assert!((band.slope(0.0, 80.0) - 0.55).abs() < 1.0e-4);
    }

    #[test]
    fn for_trackpad_fills_none_and_preserves_explicit_touch_defaults() {
        let default_trackpad = ScrollPhysics::BOUNCING.for_trackpad();
        assert_eq!(default_trackpad.band, Some(TRACKPAD_BAND));
        assert_eq!(
            default_trackpad.overscroll_stiffness,
            Some(TRACKPAD_OVERSCROLL_STIFFNESS)
        );
        assert_eq!(
            default_trackpad.overscroll_damping,
            Some(TRACKPAD_OVERSCROLL_DAMPING)
        );
        assert_eq!(default_trackpad.resolved_band(), TRACKPAD_BAND);
        assert_eq!(
            default_trackpad.resolved_overscroll_stiffness(),
            TRACKPAD_OVERSCROLL_STIFFNESS
        );
        assert_eq!(
            default_trackpad.resolved_overscroll_damping(),
            TRACKPAD_OVERSCROLL_DAMPING
        );
        assert_eq!(
            default_trackpad.stretch(40.0, 400.0),
            TRACKPAD_BAND.stretch(40.0, 400.0)
        );

        let explicit_touch = ScrollPhysics {
            band: Some(DEFAULT_BAND),
            overscroll_stiffness: Some(OVERSCROLL_STIFFNESS),
            overscroll_damping: Some(OVERSCROLL_DAMPING),
            ..ScrollPhysics::BOUNCING
        }
        .for_trackpad();
        assert_eq!(explicit_touch.band, Some(DEFAULT_BAND));
        assert_eq!(
            explicit_touch.overscroll_stiffness,
            Some(OVERSCROLL_STIFFNESS)
        );
        assert_eq!(explicit_touch.overscroll_damping, Some(OVERSCROLL_DAMPING));
        assert_eq!(explicit_touch.resolved_band(), DEFAULT_BAND);
        assert_eq!(
            explicit_touch.resolved_overscroll_stiffness(),
            OVERSCROLL_STIFFNESS
        );
        assert_eq!(
            explicit_touch.resolved_overscroll_damping(),
            OVERSCROLL_DAMPING
        );
        assert_eq!(
            explicit_touch.stretch(40.0, 400.0),
            DEFAULT_BAND.stretch(40.0, 400.0)
        );
    }

    #[test]
    fn script_name_matches_the_guard_keys() {
        assert_eq!(AnimProp::ScrollX.script_name(), "scrollX");
        assert_eq!(AnimProp::ScrollY.script_name(), "scrollY");
        assert_eq!(AnimProp::Opacity.script_name(), "opacity");
        assert_eq!(AnimProp::TranslateX.script_name(), "translateX");
        assert_eq!(AnimProp::TranslateY.script_name(), "translateY");
        assert_eq!(AnimProp::Rotate.script_name(), "rotate");
        assert_eq!(AnimProp::Scale.script_name(), "scale");
        assert_eq!(AnimProp::BackgroundColor.script_name(), "backgroundColor");
        assert_eq!(AnimProp::BorderColor.script_name(), "borderColor");
        assert_eq!(AnimProp::Color.script_name(), "color");
        assert_eq!(AnimProp::OverscrollX.script_name(), "overscrollX");
        assert_eq!(AnimProp::OverscrollY.script_name(), "overscrollY");
    }

    #[test]
    fn spring_try_from_params_rejects_invalid_and_max_duration_snaps() {
        assert_eq!(
            Spring::try_from_params(0.0, 0.0, 100.0, 0.0, 10.0, 1.0, RestThreshold::POINTS),
            Err(InvalidSpringParams)
        );
        assert_eq!(
            Spring::try_from_params(0.0, 0.0, 100.0, 100.0, 0.0, 1.0, RestThreshold::POINTS),
            Err(InvalidSpringParams)
        );
        assert_eq!(
            Spring::try_from_params(0.0, 0.0, 100.0, 100.0, 10.0, 0.0, RestThreshold::POINTS),
            Err(InvalidSpringParams)
        );
        assert_eq!(
            Spring::try_from_params(
                f32::NAN,
                0.0,
                100.0,
                100.0,
                10.0,
                1.0,
                RestThreshold::POINTS
            ),
            Err(InvalidSpringParams)
        );

        // Very lightly damped spring still settles deterministically at MAX_DURATION_MS.
        let low_damping =
            Spring::try_from_params(0.0, 0.0, 100.0, 200.0, 0.001, 1.0, RestThreshold::POINTS)
                .expect("valid spring");
        assert!(low_damping.done(Spring::MAX_DURATION_MS));
        assert_eq!(low_damping.x(Spring::MAX_DURATION_MS), 100.0);
        assert_eq!(low_damping.dx(Spring::MAX_DURATION_MS), 0.0);

        // ActiveTimeline also settles at MAX_DURATION_MS without extending indefinitely.
        let mut graph = MotionGraph::new();
        let target = graph.create_value(0.0);
        let spec = TimelineSpec::Spring {
            target,
            from: Some(0.0),
            to: 100.0,
            stiffness: 200.0,
            damping: 0.001,
            mass: 1.0,
            velocity: Some(0.0),
            threshold: RestThreshold::POINTS,
        };
        let mut tl =
            ActiveTimeline::new(TimelineId(1), &spec, 0.0, StartPolicy::AbsoluteTime, None);
        assert_eq!(
            tl.tick(Spring::MAX_DURATION_MS, &mut graph),
            TimelineTick::Completed
        );
        assert_eq!(graph.get(target), Some(100.0));
    }

    #[test]
    fn decay_bounce_is_c0_and_c1_continuous_across_impact_time() {
        let decay = DecaySimulation::from_params(
            0.0,
            1500.0, // +1.5 units/ms -> terminal = 0 + 1.5 * ~500 = 750 > 200
            0.998,
            Some([0.0, 200.0]),
            true,
            RestThreshold::POINTS,
        );
        let (t_impact, boundary) = decay.impact_time_ms().expect("must hit upper bound");
        assert_eq!(boundary, 200.0);
        assert!(t_impact > 10.0 && t_impact.is_finite());

        let (x_before, v_before, done_before) = decay.sample_all(t_impact - 1.0);
        let (x_at, v_at, done_at) = decay.sample_all(t_impact);
        let (x_after, v_after, _done_after) = decay.sample_all(t_impact + 1.0);

        assert!(!done_before);
        assert!(!done_at);
        // C0 position continuity across t_impact - 1ms, t_impact, t_impact + 1ms:
        assert!(
            (x_at - boundary).abs() < 1e-3,
            "position at impact must equal boundary: x_at={x_at}"
        );
        assert!(
            (x_at - x_before).abs() < v_before.abs() * 1.5 + 0.1,
            "no position jump before impact: x_before={x_before}, x_at={x_at}"
        );
        assert!(
            (x_after - x_at).abs() < v_at.abs() * 1.5 + 0.1,
            "no position jump after impact: x_at={x_at}, x_after={x_after}"
        );
        assert!(
            x_after > boundary,
            "bounce must smoothly overshoot past boundary: x_after={x_after}"
        );
        // C1 velocity continuity across t_impact:
        assert!(
            (v_at - v_before).abs() < 0.05,
            "velocity must be continuous at impact: v_before={v_before}, v_at={v_at}"
        );
        assert!(
            (v_after - v_at).abs() < 0.05,
            "velocity must be continuous right after impact: v_at={v_at}, v_after={v_after}"
        );

        // Eventually settles cleanly at boundary.
        let (x_end, v_end, done_end) = decay.sample_all(t_impact + 5_000.0);
        assert!(done_end);
        assert_eq!(x_end, boundary);
        assert_eq!(v_end, 0.0);
    }

    #[test]
    fn nan_inputs_settle_immediately_across_all_simulations() {
        let friction = Friction {
            x0: 0.0,
            v0: 1.0,
            tau_ms: 500.0,
        };
        assert!(friction.done(f64::NAN));

        let tween = Tween {
            from: 0.0,
            to: 100.0,
            duration_ms: 300.0,
            easing: Easing::Linear,
        };
        assert!(tween.done(f64::NAN));

        let spring =
            Spring::try_from_params(0.0, 0.0, 100.0, 200.0, 20.0, 1.0, RestThreshold::POINTS)
                .expect("spring");
        assert!(spring.done(f64::NAN));
        assert_eq!(spring.dx(f64::NAN), 0.0);

        let decay = DecaySimulation::from_params(
            0.0,
            1000.0,
            0.998,
            Some([0.0, 200.0]),
            true,
            RestThreshold::POINTS,
        );
        let (_, v_nan, done_nan) = decay.sample_all(f64::NAN);
        assert!(done_nan);
        assert_eq!(v_nan, 0.0);

        let mut graph = MotionGraph::new();
        let target = graph.create_value(0.0);
        let spec = TimelineSpec::Timing {
            target,
            from: Some(0.0),
            to: 50.0,
            duration_ms: 300.0,
            easing: Easing::Linear,
        };
        let mut tl =
            ActiveTimeline::new(TimelineId(2), &spec, 0.0, StartPolicy::AbsoluteTime, None);
        assert_eq!(tl.tick(f64::NAN, &mut graph), TimelineTick::Completed);
    }
}

//! Motion parameters that can cross between the UI and raster queues.

use super::{DecaySimulation, Friction, RestThreshold, Simulation, Spring, spring_is_at_rest};

/// Easing for a fixed-duration motion.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Easing {
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    CubicBezier([f32; 4]),
}

impl Easing {
    fn sample(self, t: f32) -> f32 {
        let [x1, y1, x2, y2] = match self {
            Self::Linear => return t,
            Self::EaseInOut => return t * t * (3.0 - 2.0 * t),
            Self::EaseIn => [0.42, 0.0, 1.0, 1.0],
            Self::EaseOut => [0.0, 0.0, 0.58, 1.0],
            Self::CubicBezier(points) => points,
        };
        if t <= 0.0 || t >= 1.0 {
            return t;
        }
        let point = |a: f32, b: f32, u: f32| {
            let v = 1.0 - u;
            3.0 * v * v * u * a + 3.0 * v * u * u * b + u * u * u
        };
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..20 {
            let mid = (lo + hi) * 0.5;
            if point(x1, x2, mid) < t {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        point(y1, y2, (lo + hi) * 0.5)
    }

    pub fn is_valid(self) -> bool {
        if let Self::CubicBezier([x1, y1, x2, y2]) = self {
            (0.0..=1.0).contains(&x1)
                && (0.0..=1.0).contains(&x2)
                && y1.is_finite()
                && y2.is_finite()
        } else {
            true
        }
    }
}

/// A motion with an exact end time and an explicit easing function.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tween {
    pub from: f32,
    pub to: f32,
    pub duration_ms: f64,
    pub easing: Easing,
}

impl Tween {
    fn progress(self, t_ms: f64) -> f32 {
        if self.duration_ms > 0.0 {
            crate::cast::f32_from_f64((t_ms / self.duration_ms).clamp(0.0, 1.0))
        } else {
            1.0
        }
    }
}

impl Simulation for Tween {
    fn x(&self, t_ms: f64) -> f32 {
        let t = self.progress(t_ms);
        let eased = self.easing.sample(t);
        if t == 1.0 {
            self.to
        } else {
            self.from + (self.to - self.from) * eased
        }
    }

    fn dx(&self, t_ms: f64) -> f32 {
        if t_ms < 0.0 || self.done(t_ms) {
            return 0.0;
        }
        let t = self.progress(t_ms);
        let rate = match self.easing {
            Easing::Linear => 1.0,
            Easing::EaseInOut => 6.0 * t * (1.0 - t),
            easing => {
                let left = (t - 0.001).max(0.0);
                let right = (t + 0.001).min(1.0);
                (easing.sample(right) - easing.sample(left)) / (right - left)
            }
        };
        (self.to - self.from) * rate / crate::cast::f32_from_f64(self.duration_ms)
    }

    fn done(&self, t_ms: f64) -> bool {
        if !t_ms.is_finite()
            || !self.duration_ms.is_finite()
            || !self.from.is_finite()
            || !self.to.is_finite()
        {
            return true;
        }
        t_ms >= self.duration_ms
    }

    fn terminal(&self) -> f32 {
        self.to
    }

    fn compositor_curve(&self) -> Option<MotionCurve> {
        (self.from.is_finite()
            && self.to.is_finite()
            && self.duration_ms.is_finite()
            && self.duration_ms > 0.0)
            .then_some(MotionCurve::Tween {
                from: self.from,
                to: self.to,
                duration_ms: self.duration_ms,
                easing: self.easing,
            })
    }
}

/// Pure parameters for an analytic motion sampled by either queue.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MotionCurve {
    Friction {
        x0: f32,
        v0: f32,
        tau_ms: f32,
    },
    Spring {
        x0: f32,
        v0: f32,
        target: f32,
        stiffness: f32,
        damping: f32,
        threshold: RestThreshold,
    },
    Tween {
        from: f32,
        to: f32,
        duration_ms: f64,
        easing: Easing,
    },
    Decay {
        x0: f32,
        v0: f32,
        tau_ms: f32,
        clamp: Option<[f32; 2]>,
        bounce: bool,
        threshold: RestThreshold,
    },
}

impl MotionCurve {
    /// Samples position and stop state with the same thresholds as the UI tree.
    pub fn sample(self, elapsed_ms: f64) -> (f32, bool) {
        match self {
            Self::Friction { x0, v0, tau_ms } => {
                let curve = Friction { x0, v0, tau_ms };
                (curve.x(elapsed_ms), curve.done(elapsed_ms))
            }
            Self::Spring {
                x0,
                v0,
                target,
                stiffness,
                damping,
                threshold,
            } => {
                if !elapsed_ms.is_finite() || elapsed_ms >= Spring::MAX_DURATION_MS {
                    return (if target.is_finite() { target } else { 0.0 }, true);
                }
                let spring = Spring {
                    x0,
                    v0,
                    target,
                    stiffness,
                    damping,
                    threshold,
                };
                let (x, v) = super::spring_sample(&spring, crate::cast::f32_from_f64(elapsed_ms));
                let done = spring_is_at_rest(x, v, target, threshold);
                let out_x = if done || !x.is_finite() {
                    if target.is_finite() { target } else { 0.0 }
                } else {
                    x
                };
                (out_x, done)
            }
            Self::Tween {
                from,
                to,
                duration_ms,
                easing,
            } => {
                let curve = Tween {
                    from,
                    to,
                    duration_ms,
                    easing,
                };
                (curve.x(elapsed_ms), curve.done(elapsed_ms))
            }
            Self::Decay {
                x0,
                v0,
                tau_ms,
                clamp,
                bounce,
                threshold,
            } => {
                let decay = DecaySimulation {
                    x0,
                    v0,
                    tau_ms,
                    clamp,
                    bounce,
                    threshold,
                };
                let (x, _, done) = decay.sample_all(elapsed_ms);
                (x, done)
            }
        }
    }

    /// Latest autonomous sampling time. Springs can settle earlier at a sampled vsync.
    pub(crate) fn expected_end_ms(self) -> f64 {
        match self {
            Self::Friction { v0, tau_ms, .. } => {
                // Friction's stop test is strict and operates in f32.
                f64::from(tau_ms) * f64::from(v0.abs().max(0.02) / 0.02).ln() + 1.0
            }
            Self::Spring { .. } => Spring::MAX_DURATION_MS,
            Self::Tween { duration_ms, .. } => duration_ms,
            Self::Decay {
                v0,
                tau_ms,
                threshold,
                ..
            } => {
                let v_min = threshold.velocity.max(1e-5);
                f64::from(tau_ms) * f64::from(v0.abs().max(v_min) / v_min).ln() + 1.0
            }
        }
    }
}

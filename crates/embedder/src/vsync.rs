//! Display-link / vsync trait, frame rate hints, power source, and timing helpers.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use crate::types::metrics::{FrameTime, Metrics};
use crate::types::raster::PixelSize;

/// One accepted vsync. A callback whose token is no longer armed is discarded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameToken(pub u64);

/// Whether the host device is drawing external (AC/USB) power or running on battery.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PowerSource {
    #[default]
    External,
    Battery,
}

/// Receives per-frame CPU durations and lifecycle signals for platform performance
/// schedulers such as Android ADPF (`APerformanceHintSession`).
pub trait FramePerformanceHint: Send + Sync {
    /// Reports the target frame interval and measured CPU work duration for a presented frame.
    fn report_frame(&self, target: Duration, actual_cpu: Duration);

    /// Signals the start of a user interaction burst (such as touch down).
    fn notify_interaction(&self) {}

    /// Pauses or resumes performance hint reporting on lifecycle or surface transitions.
    fn set_active(&self, _active: bool) {}
}

/// Preferred display cadence for a UI or compositor frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameRateHint {
    /// Prefer the display maximum with a high minimum for active interaction.
    Interactive,
    /// Use the platform's usual display cadence.
    #[default]
    Display,
    /// Prefer 60 frames per second.
    Hz60,
    /// Prefer 30 frames per second.
    Hz30,
    /// Request infrequent redraws at up to 24 Hz.
    Low,
}

impl FrameRateHint {
    /// Minimum, maximum and preferred rates for a variable-refresh display.
    pub fn range(self, display_maximum: f32) -> [f32; 3] {
        let display_maximum = display_maximum.max(1.0);
        let (minimum, maximum): (f32, f32) = match self {
            Self::Interactive => (80.0, display_maximum),
            Self::Display => ((display_maximum * 0.5).max(60.0), display_maximum),
            Self::Hz60 => (30.0, 60.0),
            Self::Hz30 => (24.0, 30.0),
            Self::Low => (10.0, 24.0),
        };
        let maximum = maximum.min(display_maximum);
        [minimum.min(maximum), maximum, maximum]
    }

    pub fn priority(self) -> u8 {
        match self {
            Self::Low => 0,
            Self::Hz30 => 1,
            Self::Hz60 => 2,
            Self::Display => 3,
            Self::Interactive => 4,
        }
    }
}

pub trait Vsync: Send + Sync {
    fn bind(&self, sink: Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>);
    fn request_frame(&self, token: FrameToken);
    fn request_frame_with_rate(&self, token: FrameToken, hint: FrameRateHint) {
        let _ = hint;
        self.request_frame(token);
    }
    fn cancel_if_token(&self, token: FrameToken);
}

/// Sanitizes platform display-link timestamps and snaps the frame interval to an
/// integer refresh rate (Hz) to filter hardware floating-point jitter and recover
/// from resume-tick anomalies (`timestamp == 0` or `target <= timestamp`).
pub fn sanitize_vsync_frame_time(
    timestamp_secs: f64,
    target_secs: f64,
    now_secs: f64,
    fallback_hz: f64,
) -> FrameTime {
    let fallback_hz = if fallback_hz.is_finite() && fallback_hz >= 1.0 {
        fallback_hz.clamp(1.0, 1000.0)
    } else {
        60.0
    };
    let start_secs = if timestamp_secs.is_finite() && timestamp_secs > 0.0 {
        timestamp_secs
    } else if now_secs.is_finite() && now_secs > 0.0 {
        now_secs
    } else {
        0.0
    };
    let raw_duration = if target_secs.is_finite() && target_secs > start_secs {
        let delta = target_secs - start_secs;
        if (1.0 / 1000.0..=1.0).contains(&delta) {
            delta
        } else {
            1.0 / fallback_hz
        }
    } else {
        1.0 / fallback_hz
    };
    let snapped_hz = (1.0 / raw_duration).round().clamp(1.0, 1000.0);
    let snapped_duration = 1.0 / snapped_hz;
    let vsync_ms = start_secs * 1_000.0;
    let interval_ms = snapped_duration * 1_000.0;
    FrameTime {
        vsync_ms,
        target_ms: (start_secs + snapped_duration) * 1_000.0,
        interval_ms,
        mono_ms: 0.0,
    }
}

/// Converts a positive frame interval in milliseconds to a rounded integer Hz.
pub fn snapped_refresh_rate(interval_ms: f64) -> Option<f32> {
    if !interval_ms.is_finite() || interval_ms <= 0.0 {
        return None;
    }
    let hz = (1_000.0 / interval_ms).round();
    if !(1.0..=1_000.0).contains(&hz) {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped integer refresh rate in 1..=1000 fits exactly in f32"
    )]
    Some(hz as f32)
}

pub fn mono_ns() -> u64 {
    mono_ns_at(Instant::now())
}

pub fn mono_ms() -> f64 {
    mono_ns() as f64 / 1_000_000.0
}

pub fn mono_ns_at(at: Instant) -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    u64::try_from(
        at.saturating_duration_since(*START.get_or_init(|| at))
            .as_nanos(),
    )
    .unwrap_or(u64::MAX)
}

pub fn metrics(width: f32, height: f32, device_pixel_ratio: f32) -> Metrics {
    Metrics::new(width, height, device_pixel_ratio)
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "window pixel dimensions are clamped to non-negative u32 range"
)]
pub fn pixel_size(metrics: Metrics) -> PixelSize {
    let scale = if metrics.device_pixel_ratio.is_finite() && metrics.device_pixel_ratio > 0.0 {
        metrics.device_pixel_ratio
    } else {
        1.0
    };
    let width = (metrics.width.max(0.0) * scale).round().max(0.0) as u32;
    let height = (metrics.height.max(0.0) * scale).round().max(0.0) as u32;
    PixelSize::new(width, height)
}

#[cfg(test)]
mod tests {
    use super::{FrameRateHint, sanitize_vsync_frame_time, snapped_refresh_rate};

    #[test]
    fn frame_rate_hint_display_uses_flutter_style_floor() {
        assert_eq!(FrameRateHint::Display.range(120.0), [60.0, 120.0, 120.0]);
        assert_eq!(FrameRateHint::Display.range(60.0), [60.0, 60.0, 60.0]);
        assert_eq!(FrameRateHint::Display.range(144.0), [72.0, 144.0, 144.0]);
        assert_eq!(
            FrameRateHint::Interactive.range(120.0),
            [80.0, 120.0, 120.0]
        );
        assert_eq!(FrameRateHint::Hz60.range(120.0), [30.0, 60.0, 60.0]);
        assert_eq!(FrameRateHint::Hz30.range(120.0), [24.0, 30.0, 30.0]);
        assert_eq!(FrameRateHint::Low.range(120.0), [10.0, 24.0, 24.0]);
    }

    #[test]
    fn sanitize_vsync_recovers_resume_anomalies_and_snaps_jitter() {
        let jitter = sanitize_vsync_frame_time(10.0, 10.0 + 1.0 / 59.998, 10.0, 120.0);
        assert_eq!(snapped_refresh_rate(jitter.interval_ms), Some(60.0));
        assert!((jitter.vsync_ms - 10_000.0).abs() < 1e-6);
        assert!((jitter.target_ms - (10_000.0 + 1_000.0 / 60.0)).abs() < 1e-6);

        let promo = sanitize_vsync_frame_time(5.0, 5.0 + 1.0 / 119.98, 5.0, 120.0);
        assert_eq!(snapped_refresh_rate(promo.interval_ms), Some(120.0));

        let resume = sanitize_vsync_frame_time(0.0, 0.0, 42.5, 120.0);
        assert!((resume.vsync_ms - 42_500.0).abs() < 1e-6);
        assert_eq!(snapped_refresh_rate(resume.interval_ms), Some(120.0));

        let inverted = sanitize_vsync_frame_time(100.0, 99.9, 100.0, 60.0);
        assert!((inverted.vsync_ms - 100_000.0).abs() < 1e-6);
        assert_eq!(snapped_refresh_rate(inverted.interval_ms), Some(60.0));

        let nan = sanitize_vsync_frame_time(f64::NAN, f64::NAN, 12.0, f64::NAN);
        assert!((nan.vsync_ms - 12_000.0).abs() < 1e-6);
        assert_eq!(snapped_refresh_rate(nan.interval_ms), Some(60.0));
    }
}

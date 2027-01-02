//! Frame scheduling and the process-local clock shared by the trace producers.

use std::sync::OnceLock;
use std::time::Instant;

pub use embedder::TelemetryProfile;

/// Source that scheduled the frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameTrigger {
    #[default]
    Wake,
    Vsync,
    Compositor,
    Prefetch,
}

impl FrameTrigger {
    /// Name exported to diagnostic clients.
    pub fn name(self) -> &'static str {
        match self {
            Self::Wake => "wake",
            Self::Vsync => "vsync",
            Self::Compositor => "compositor",
            Self::Prefetch => "prefetch",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScheduleTiming {
    pub trigger: FrameTrigger,
    /// Monotonic process timestamp when the earliest unpresented interactive input
    /// contributing to this frame entered the host link/poster on the platform thread.
    pub input_received_ns: Option<u64>,
    pub vsync_ns: Option<u64>,
    /// Platform presentation target expressed in the process monotonic clock.
    pub target_present_ns: Option<u64>,
    pub ui_start_ns: u64,
    pub ui_done_ns: u64,
    pub raster_start_ns: u64,
    pub submit_done_ns: Option<u64>,
    pub present_start_ns: Option<u64>,
    pub present_done_ns: u64,
    /// True only when `surfaces.present` completed without an error.
    pub present_succeeded: bool,
    pub budget_ns: u64,
    pub missed_vsync: bool,
    /// Raster submissions already pending when the UI queue admitted this frame.
    pub in_flight_depth: Option<u32>,
    /// Admission failure when this tick produced no surface submission.
    pub skip_reason: Option<&'static str>,
    pub repainted_view_count: Option<u32>,
    /// Raster received the display-link callback directly from the platform.
    pub compositor_only: bool,
    pub compositor_block: Option<crate::scene::CompositorBlockReason>,
    pub motion_digest: u64,
    pub topology: Option<&'static str>,
}

impl ScheduleTiming {
    pub fn is_split_pipeline(self) -> bool {
        self.topology != Some("shared")
    }

    pub fn ui_ms(self) -> f64 {
        duration_ms(self.ui_start_ns, self.ui_done_ns)
    }

    pub fn raster_ms(self) -> f64 {
        duration_ms(self.raster_start_ns, self.present_done_ns)
    }

    pub fn queue_ms(self) -> f64 {
        duration_ms(self.ui_done_ns, self.raster_start_ns)
    }

    pub fn input_to_ui_start_ms(self) -> Option<f64> {
        self.input_received_ns
            .map(|received| duration_ms(received, self.ui_start_ns))
    }

    pub fn input_to_present_ms(self) -> Option<f64> {
        self.input_received_ns
            .filter(|_| self.present_succeeded && self.present_done_ns > 0)
            .map(|received| duration_ms(received, self.present_done_ns))
    }

    pub fn e2e_ns(self) -> u64 {
        self.present_done_ns.saturating_sub(self.start_ns())
    }

    pub fn e2e_ms(self) -> f64 {
        self.e2e_ns() as f64 / 1_000_000.0
    }

    pub fn target_lead_ms(self) -> Option<f64> {
        self.target_present_ns
            .map(|target| duration_ms(self.start_ns(), target))
    }

    pub fn deadline_overrun_ms(self) -> Option<f64> {
        self.target_present_ns
            .filter(|_| self.present_done_ns > 0)
            .map(|target| duration_ms(target, self.present_done_ns))
    }

    #[cfg(test)]
    pub(crate) fn finish_present(&mut self, present_done_ns: u64, succeeded: bool) {
        self.present_done_ns = present_done_ns;
        self.present_succeeded = succeeded;
        let deadline_ns = self.target_present_ns.or_else(|| {
            (self.budget_ns > 0).then(|| self.start_ns().saturating_add(self.budget_ns))
        });
        self.missed_vsync = deadline_ns.is_some_and(|deadline| present_done_ns > deadline);
    }

    fn start_ns(self) -> u64 {
        self.vsync_ns.unwrap_or(self.ui_start_ns)
    }
}

fn duration_ms(start: u64, end: u64) -> f64 {
    end.saturating_sub(start) as f64 / 1_000_000.0
}

pub fn mono_ns() -> u64 {
    mono_ns_at(Instant::now())
}

pub(crate) fn mono_ns_at(at: Instant) -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    u64::try_from(
        at.saturating_duration_since(*START.get_or_init(|| at))
            .as_nanos(),
    )
    .unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::ScheduleTiming;

    #[test]
    fn input_to_present_ms_excludes_failed_presentations() {
        let mut schedule = ScheduleTiming {
            input_received_ns: Some(1_000_000),
            ui_start_ns: 2_000_000,
            ..ScheduleTiming::default()
        };
        schedule.finish_present(5_000_000, false);
        assert_eq!(schedule.present_done_ns, 5_000_000);
        assert!(!schedule.present_succeeded);
        assert_eq!(schedule.input_to_ui_start_ms(), Some(1.0));
        assert_eq!(schedule.input_to_present_ms(), None);

        schedule.finish_present(9_000_000, true);
        assert!(schedule.present_succeeded);
        assert_eq!(schedule.input_to_present_ms(), Some(8.0));
    }
}

//! One native surface. A stale id cannot replace the current one.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use engine::session::Metrics;

use crate::command::{SurfaceId, SurfaceTarget};
use crate::{Presented, Surface};

/// Failed `NotReady` opens before the shell stops arming another try.
pub(crate) const SURFACE_OPEN_ATTEMPTS: u32 = 120;

pub(crate) enum OpenRetry {
    Again,
    GaveUp,
}

pub(crate) enum PendingMetrics {
    Absent,
    Updated,
    Rearm,
}

struct PendingOpen {
    target: SurfaceTarget,
    attempts: u32,
    gave_up: bool,
}

pub enum Ready {
    Opened {
        #[allow(
            dead_code,
            reason = "the opened id is part of the Ready value hosts match on"
        )]
        id: SurfaceId,
        replaced: Option<SurfaceId>,
    },
    Failed(raster::Status),
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Changed {
    Staged { resized: bool },
    Ignored,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destroyed {
    Dropped,
    Ignored,
}

struct Open {
    id: SurfaceId,
    surface: Box<dyn Surface>,
    metrics: Metrics,
    pixels: raster::PixelSize,
}

pub struct SurfaceLifecycle {
    current: Option<Open>,
    pending: Option<PendingOpen>,
    retired: Arc<AtomicU64>,
}

impl SurfaceLifecycle {
    #[cfg(test)]
    pub fn new() -> Self {
        Self::with_gate(Arc::new(AtomicU64::new(0)))
    }

    pub(crate) fn with_gate(retired: Arc<AtomicU64>) -> Self {
        Self {
            current: None,
            pending: None,
            retired,
        }
    }

    fn admits(&self, id: SurfaceId) -> bool {
        id.0 > self.retired.load(Ordering::Acquire)
    }

    /// Attempts already spent on `id`, if a retry is still armed.
    /// A new ready replaces any other pending target.
    pub fn take_prior_attempts(&mut self, id: SurfaceId) -> u32 {
        match self.pending.take() {
            Some(pending) if pending.target.id == id && !pending.gave_up => pending.attempts,
            _ => 0,
        }
    }

    /// The next open try. A target that already gave up stays stored.
    pub fn take_attempt(&mut self) -> Option<(SurfaceTarget, u32)> {
        if self.pending.as_ref().is_some_and(|pending| pending.gave_up) {
            return None;
        }
        self.pending
            .take()
            .map(|pending| (pending.target, pending.attempts))
    }

    pub fn fail_attempt(&mut self, target: SurfaceTarget, attempts: u32) -> OpenRetry {
        let attempts = attempts.saturating_add(1);
        let gave_up = attempts >= SURFACE_OPEN_ATTEMPTS;
        self.pending = Some(PendingOpen {
            target,
            attempts,
            gave_up,
        });
        if gave_up {
            OpenRetry::GaveUp
        } else {
            OpenRetry::Again
        }
    }

    /// `Resumed` after the cap starts another round of attempts.
    pub fn rearm_pending(&mut self) -> bool {
        let Some(pending) = self.pending.as_mut() else {
            return false;
        };
        if !pending.gave_up {
            return false;
        }
        pending.attempts = 0;
        pending.gave_up = false;
        true
    }

    pub fn drop_pending(&mut self, id: SurfaceId) {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.target.id == id)
        {
            self.pending = None;
        }
    }

    /// Writes metrics and pixels onto a pending open. A gave-up target starts another round.
    pub fn retarget(
        &mut self,
        id: SurfaceId,
        metrics: Metrics,
        pixels: raster::PixelSize,
    ) -> PendingMetrics {
        let Some(pending) = self.pending.as_mut() else {
            return PendingMetrics::Absent;
        };
        if pending.target.id != id {
            return PendingMetrics::Absent;
        }
        pending.target.metrics = metrics;
        if pixels.is_usable() {
            pending.target.pixels = pixels;
        }
        if pending.gave_up {
            pending.attempts = 0;
            pending.gave_up = false;
            PendingMetrics::Rearm
        } else {
            PendingMetrics::Updated
        }
    }

    pub fn is_open(&self) -> bool {
        self.id().is_some_and(|id| self.admits(id))
    }

    #[allow(dead_code, reason = "hosts read the current surface id")]
    pub fn id(&self) -> Option<SurfaceId> {
        self.current.as_ref().map(|open| open.id)
    }

    pub fn ready(
        &mut self,
        target: SurfaceTarget,
        raster: &mut raster::Rasterizer,
        open: &mut crate::SurfaceOpener,
    ) -> Ready {
        let id = target.id;
        if !self.admits(id) || self.id().is_some_and(|current| current.0 > id.0) {
            return Ready::Stale;
        }
        let metrics = target.metrics;
        let pixels = target.pixels;
        match open(raster, target) {
            Ok(_) if !self.admits(id) => Ready::Stale,
            Ok(surface) => {
                let replaced = self.current.as_ref().map(|open| open.id);
                self.current = Some(Open {
                    id,
                    surface,
                    metrics,
                    pixels,
                });
                Ready::Opened { id, replaced }
            }
            Err(status) => Ready::Failed(status),
        }
    }

    pub fn changed(
        &mut self,
        id: SurfaceId,
        metrics: Metrics,
        pixels: raster::PixelSize,
    ) -> Changed {
        let Some(open) = self.current.as_mut() else {
            return Changed::Ignored;
        };
        if open.id != id {
            return Changed::Ignored;
        }
        open.metrics = metrics;
        let resized = open.pixels != pixels;
        if resized {
            open.pixels = pixels;
        }
        Changed::Staged { resized }
    }

    #[allow(
        dead_code,
        reason = "hosts read the metrics stored with the open surface"
    )]
    pub fn metrics(&self) -> Option<Metrics> {
        self.current.as_ref().map(|open| open.metrics)
    }

    /// Drops the surface only when `id` is current. The caller acks `id` either way.
    pub fn destroyed(&mut self, id: SurfaceId) -> Destroyed {
        if self.current.as_ref().is_some_and(|open| open.id == id) {
            self.current = None;
            Destroyed::Dropped
        } else {
            Destroyed::Ignored
        }
    }

    pub fn present(
        &mut self,
        raster: &mut raster::Rasterizer,
        views: &[engine::scene::PlatformViewPlacement],
    ) -> Result<Presented, raster::Status> {
        if !self.is_open() {
            return Err(raster::Status::NotReady);
        }
        let Some(open) = self.current.as_mut() else {
            return Err(raster::Status::NotReady);
        };
        let pixels = open.pixels;
        open.surface.present_with_views(raster, pixels, views)
    }

    pub fn recover_device(
        &mut self,
        raster: &mut raster::Rasterizer,
    ) -> Result<(), raster::Status> {
        if !self.is_open() {
            return Err(raster::Status::NotReady);
        }
        let open = self.current.as_mut().ok_or(raster::Status::NotReady)?;
        open.surface.recover_device(raster, open.pixels)
    }

    pub fn clear(&mut self) {
        self.current = None;
    }
}

/// Physical pixels for a surface. A non-positive or non-finite axis is zero,
/// so acquisition can wait for a drawable size.
pub fn pixel_size(metrics: Metrics) -> raster::PixelSize {
    raster::PixelSize {
        width: points_to_pixels(metrics.width, metrics.device_pixel_ratio),
        height: points_to_pixels(metrics.height, metrics.device_pixel_ratio),
    }
}

fn points_to_pixels(points: f32, scale: f32) -> u32 {
    if !points.is_finite() || !scale.is_finite() || points <= 0.0 || scale <= 0.0 {
        return 0;
    }
    let pixels = points * scale;
    if !pixels.is_finite() || pixels <= 1.0 {
        return 0;
    }
    if pixels >= u32::MAX as f32 {
        return u32::MAX;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the value was checked to fit in u32"
    )]
    {
        pixels.round() as u32
    }
}

#[cfg(test)]
mod tests {
    use engine::session::Metrics;

    use super::{OpenRetry, PendingMetrics, SURFACE_OPEN_ATTEMPTS, SurfaceLifecycle};
    use crate::command::{SurfaceId, SurfaceTarget};
    use crate::ptr::NativePtr;

    #[test]
    fn pixel_size_is_points_times_scale_and_rejects_a_non_positive_axis() {
        let metrics = Metrics::new(360.0, 640.0, 2.0);
        assert_eq!(
            super::pixel_size(metrics),
            raster::PixelSize::new(720, 1280)
        );
        let broken = Metrics::new(0.0, 640.0, 2.0);
        assert_eq!(super::pixel_size(broken).width, 0);
    }

    fn target(id: u64) -> SurfaceTarget {
        SurfaceTarget::new(
            SurfaceId(id),
            NativePtr(std::ptr::null_mut()),
            Metrics::new(10.0, 20.0, 2.0),
        )
    }

    #[test]
    fn a_failed_open_retries_until_the_cap_and_resume_starts_again() {
        let mut host = SurfaceLifecycle::new();
        let id = SurfaceId(7);
        let mut attempts = 0;
        for _ in 0..SURFACE_OPEN_ATTEMPTS - 1 {
            let retry = host.fail_attempt(target(id.0), attempts);
            assert!(matches!(retry, OpenRetry::Again));
            let (kept, spent) = host.take_attempt().expect("retry");
            assert_eq!(kept.id, id);
            attempts = spent;
        }
        assert!(matches!(
            host.fail_attempt(target(id.0), attempts),
            OpenRetry::GaveUp
        ));
        assert!(host.take_attempt().is_none());
        assert!(host.rearm_pending());
        assert!(host.take_attempt().is_some());
    }

    #[test]
    fn destroy_drops_a_pending_open_and_a_size_change_rearms_after_the_cap() {
        let mut host = SurfaceLifecycle::new();
        let id = SurfaceId(3);
        assert!(matches!(
            host.fail_attempt(target(id.0), SURFACE_OPEN_ATTEMPTS - 1),
            OpenRetry::GaveUp
        ));
        host.drop_pending(id);
        assert!(!host.rearm_pending());

        assert!(matches!(
            host.fail_attempt(target(id.0), SURFACE_OPEN_ATTEMPTS - 1),
            OpenRetry::GaveUp
        ));
        let metrics = Metrics::new(11.0, 20.0, 2.0);
        assert!(matches!(
            host.retarget(id, metrics, raster::PixelSize::new(22, 40)),
            PendingMetrics::Rearm
        ));
        let (kept, attempts) = host.take_attempt().expect("rearmed");
        assert_eq!(attempts, 0);
        assert_eq!(kept.metrics.width, 11.0);
        assert!(matches!(
            host.retarget(SurfaceId(9), metrics, raster::PixelSize::default()),
            PendingMetrics::Absent
        ));
    }
}

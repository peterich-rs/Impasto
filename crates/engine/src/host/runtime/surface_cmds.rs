use std::sync::Arc;

use crate::session::Metrics;

use super::raster_engine::{RasterEngine, SurfaceOpenResult};
use super::{Acks, UiEngine, arm, note_scale, refresh_wake};
use crate::host::command::{Command, SurfaceId, SurfaceTarget};
use crate::host::diagnostics::telemetry::mono_ns;
use crate::host::error::BootError;
use crate::host::surface::{Changed, OpenRetry, PendingMetrics};

pub(super) fn handle(
    runtime: &mut UiEngine,
    command: Command,
    acks: &Arc<Acks>,
) -> Result<bool, BootError> {
    match command {
        Command::SurfaceDestroyed { id } => destroyed(runtime, id, acks),
        Command::SurfaceReady(target) => ready(runtime, target, acks),
        Command::SurfaceChanged {
            id,
            metrics,
            pixels,
        } => changed(runtime, id, metrics, pixels),
        _ => Ok(false),
    }
}

fn destroyed(runtime: &mut UiEngine, id: SurfaceId, acks: &Arc<Acks>) -> Result<bool, BootError> {
    let dropped = runtime
        .graphics
        .with(move |graphics| retire(graphics, id))?;
    did_retire(runtime, id, dropped);
    acks.signal(id);
    Ok(false)
}

pub(super) fn retire(graphics: &mut RasterEngine, id: SurfaceId) -> bool {
    let _retire = tracing::info_span!(
        target: "impasto::render::surface",
        "surface_retire",
        surface = id.0,
        queue = "raster",
    )
    .entered();
    graphics.retire_surface(id)
}

pub(super) fn did_retire(runtime: &mut UiEngine, id: SurfaceId, _dropped: bool) {
    let matches_compositor = runtime.loop_state.compositor.generation.is_some()
        && runtime.loop_state.compositor.mode.active_surface() == Some(id);
    if runtime.loop_state.surface.active == Some(id) || matches_compositor {
        tracing::info!(target: "impasto::render::surface", surface = id.0, "surface destroyed");
        runtime.loop_state.surface.revision = runtime.loop_state.surface.revision.wrapping_add(1);
        if runtime.loop_state.compositor.generation.is_some() {
            runtime.loop_state.compositor.epoch =
                runtime.loop_state.compositor.epoch.wrapping_add(1);
            super::compositor_animation::stop(runtime, None);
        }
        runtime.loop_state.surface.active = None;
        runtime.loop_state.surface.present_retry_at = None;
        runtime.cancel_vsync();
    }
}

enum OpenOutcome {
    Stale,
    Opened {
        id: SurfaceId,
        metrics: Metrics,
        replaced: Option<SurfaceId>,
        open_ms: f64,
    },
    Retry {
        id: SurfaceId,
        attempts: u32,
        retry: OpenRetry,
    },
    Failed {
        id: SurfaceId,
        status: crate::raster::Status,
    },
}

fn ready(
    runtime: &mut UiEngine,
    target: SurfaceTarget,
    acks: &Arc<Acks>,
) -> Result<bool, BootError> {
    if !runtime.inbox.admits_surface(target.id) {
        return Ok(false);
    }
    let acks = Arc::clone(acks);
    runtime.update_raster_checked(
        move |graphics| {
            let attempts = graphics.take_prior_surface_attempts(target.id);
            open(graphics, target, attempts)
        },
        move |runtime, result| apply(runtime, result, &acks),
    )?;
    Ok(false)
}

pub(super) fn retry(runtime: &mut UiEngine, acks: &Arc<Acks>) -> Result<(), BootError> {
    runtime.loop_state.surface.try_open = false;
    let acks = Arc::clone(acks);
    runtime.update_raster_checked(
        |graphics| {
            graphics
                .take_pending_surface_attempt()
                .map_or(OpenOutcome::Stale, |(target, attempts)| {
                    open(graphics, target, attempts)
                })
        },
        move |runtime, result| apply(runtime, result, &acks),
    )
}

fn open(graphics: &mut RasterEngine, target: SurfaceTarget, attempts: u32) -> OpenOutcome {
    let id = target.id;
    let metrics = target.metrics;
    match graphics.open_surface_target(target, attempts) {
        SurfaceOpenResult::Opened { replaced, open_ms } => OpenOutcome::Opened {
            id,
            metrics,
            replaced,
            open_ms,
        },
        SurfaceOpenResult::Retry(retry) => OpenOutcome::Retry {
            id,
            attempts,
            retry,
        },
        SurfaceOpenResult::Failed(status) => OpenOutcome::Failed { id, status },
        SurfaceOpenResult::Stale => OpenOutcome::Stale,
    }
}

fn apply(runtime: &mut UiEngine, result: OpenOutcome, acks: &Arc<Acks>) -> Result<(), BootError> {
    let id = match result {
        OpenOutcome::Opened { id, .. }
        | OpenOutcome::Retry { id, .. }
        | OpenOutcome::Failed { id, .. } => id,
        OpenOutcome::Stale => return Ok(()),
    };
    if !runtime.inbox.admits_surface(id)
        || runtime
            .loop_state
            .surface
            .active
            .is_some_and(|active| active.0 > id.0)
    {
        return Ok(());
    }
    match result {
        OpenOutcome::Opened {
            metrics,
            replaced,
            open_ms,
            ..
        } => {
            if let Some(old) = replaced {
                acks.signal(old);
            }
            if let Some(startup) = runtime.loop_state.startup.as_mut()
                && startup.surface_open_ms.is_none()
            {
                startup.surface_open_ms = Some(open_ms);
                startup.surface_ready_at_ms = Some(mono_ns() as f64 / 1_000_000.0);
            }
            runtime.host.services.surface_attached(id);
            runtime.loop_state.surface.active = Some(id);
            runtime.loop_state.surface.try_open = false;
            runtime.loop_state.surface.raster_dirty = true;
            runtime.loop_state.surface.revision =
                runtime.loop_state.surface.revision.wrapping_add(1);
            note_scale(runtime, metrics.device_pixel_ratio);
            if let Some(devtools) = &runtime.host.diagnostics.telemetry {
                devtools.note_metrics(metrics);
            }
            runtime.host.input.set_metrics(metrics);
            arm(runtime);
            refresh_wake(runtime);
            tracing::info!(target: "impasto::render::surface", surface = id.0, "surface opened");
        }
        OpenOutcome::Retry {
            attempts, retry, ..
        } => {
            runtime.loop_state.surface.try_open = matches!(retry, OpenRetry::Again);
            if runtime.loop_state.surface.try_open {
                tracing::warn!(target: "impasto::render::surface", surface = id.0, attempts, "surface open not ready");
                arm(runtime);
            } else {
                tracing::error!(target: "impasto::render::surface", surface = id.0, "surface open failed; stopping retry");
            }
        }
        OpenOutcome::Failed { status, .. } => return Err(BootError::Engine(status)),
        OpenOutcome::Stale => {}
    }
    Ok(())
}

fn changed(
    runtime: &mut UiEngine,
    id: SurfaceId,
    metrics: Metrics,
    pixels: crate::raster::PixelSize,
) -> Result<bool, BootError> {
    runtime.update_raster(
        move |graphics| graphics.change_surface(id, metrics, pixels),
        move |runtime, (changed, pending)| match (changed, pending) {
            (Changed::Staged { resized }, _) if runtime.loop_state.surface.active == Some(id) => {
                note_scale(runtime, metrics.device_pixel_ratio);
                if let Some(devtools) = &runtime.host.diagnostics.telemetry {
                    devtools.note_metrics(metrics);
                }
                let metrics_changed = runtime.host.input.set_metrics(metrics);
                if resized || metrics_changed {
                    runtime.loop_state.surface.raster_dirty = true;
                }
                if metrics_changed || (resized && !runtime.host.input.is_paused()) {
                    arm(runtime);
                }
            }
            (_, PendingMetrics::Updated) => note_scale(runtime, metrics.device_pixel_ratio),
            (_, PendingMetrics::Rearm) => {
                runtime.loop_state.surface.try_open = true;
                note_scale(runtime, metrics.device_pixel_ratio);
                arm(runtime);
            }
            _ => {}
        },
    );
    Ok(false)
}

use std::sync::Arc;

use crate::scene::CompositorSnapshot;
use crate::session::{FrameTime, ScriptInvalidation};

use super::ui_frame::{on_frame, skipped_frame};
use super::{
    Acks, UiEngine, arm, compositor_animation, effective_frame_rate_policy, refresh_wake,
    session_call_result,
};
use crate::host::command::{Command, FrameToken};
use crate::host::error::BootError;

pub(super) fn handle(
    runtime: &mut UiEngine,
    command: Command,
    acks: &Arc<Acks>,
) -> Result<bool, BootError> {
    match command {
        Command::Wake => wake(runtime, acks),
        Command::Frame { token, time } => frame(runtime, token, time, acks),
        Command::Deadline { .. } => Ok(false),
        Command::PrefetchCompositorWindow { generation, time } => {
            prefetch_compositor_window(runtime, generation, time, acks)
        }
        Command::CommitCompositorState {
            generation,
            snapshot,
            time,
        } => commit_compositor_state(runtime, generation, snapshot, time, acks),
        _ => Ok(false),
    }
}

/// Handles a timer deadline without interrupting active compositor ownership.
///
/// Returns `None` when the caller should fall through to `Command::Wake`.
pub(super) fn deadline(
    runtime: &mut UiEngine,
    ticket: u64,
    acks: &Arc<Acks>,
) -> Option<Result<bool, BootError>> {
    let Some(present_retry) = runtime.loop_state.wake.accept(ticket) else {
        return Some(Ok(false));
    };
    if runtime.host.input.is_paused() {
        return Some(Ok(false));
    }
    if !present_retry
        && let Some(generation) = runtime.loop_state.compositor.generation
        && runtime.loop_state.compositor.mode.running()
        && let Some(session) = runtime.host.session.as_mut()
    {
        let now = runtime.loop_state.wake.runner.monotonic_ms();
        let invalidation = session_call_result(|| {
            session.advance_script_deadline(crate::host::timing::ms_i64(now))
        });
        let policy = effective_frame_rate_policy(runtime);
        runtime.loop_state.compositor.mode.set_policy(policy);
        match invalidation {
            Some(ScriptInvalidation::Unchanged) => {
                refresh_wake(runtime);
                return Some(Ok(false));
            }
            Some(ScriptInvalidation::Content)
                if runtime
                    .loop_state
                    .compositor
                    .mode
                    .prepare_content(generation) =>
            {
                let time = wake_time(now, runtime.loop_state.last_vsync);
                return Some(on_frame(runtime, time, false, Some(generation), acks));
            }
            _ => {}
        }
    }
    None
}

fn prefetch_compositor_window(
    runtime: &mut UiEngine,
    generation: u64,
    time: FrameTime,
    acks: &Arc<Acks>,
) -> Result<bool, BootError> {
    if runtime.loop_state.compositor.generation == Some(generation)
        && runtime.loop_state.compositor.mode.running()
        && !runtime.host.input.is_paused()
    {
        on_frame(runtime, time, false, Some(generation), acks)
    } else {
        Ok(false)
    }
}

fn commit_compositor_state(
    runtime: &mut UiEngine,
    generation: u64,
    snapshot: Option<Arc<CompositorSnapshot>>,
    time: Option<FrameTime>,
    acks: &Arc<Acks>,
) -> Result<bool, BootError> {
    if runtime.loop_state.compositor.generation != Some(generation) {
        return Ok(false);
    }
    compositor_animation::stop(runtime, snapshot);
    if runtime.host.input.is_paused() {
        return Ok(false);
    }
    if let Some(time) = time
        && let Some(token) = runtime.loop_state.scheduler.request()
    {
        return frame(runtime, token, time, acks);
    }
    arm(runtime);
    Ok(false)
}

fn wake(runtime: &mut UiEngine, acks: &Arc<Acks>) -> Result<bool, BootError> {
    if runtime.host.input.is_paused() {
        return Ok(false);
    }
    if runtime.loop_state.scheduler.busy() {
        skipped_frame("wake_coalesced");
        arm(runtime);
        return Ok(false);
    }
    // A posted vsync already owns the next frame. Stealing it without `accept`
    // used to cancel that callback and leave the scheduler holding a token the
    // platform can never echo, so later `arm` calls freeze until resume.
    if runtime.loop_state.scheduler.token_armed() {
        skipped_frame("wake_coalesced");
        return Ok(false);
    }
    let now = runtime.loop_state.wake.runner.monotonic_ms();
    if runtime.loop_state.surface.active.is_none()
        && runtime.loop_state.compositor.generation.is_none()
    {
        // Window is occluded/surface-less while runtime remains active: advance due script
        // timers and settle elapsed finite motions directly without firing rAF, onFrame,
        // layout, or GPU submission.
        let time = wake_time(now, runtime.loop_state.last_vsync);
        let mono_ms = crate::host::timing::ms_i64(now);
        let invalidated = runtime.host.session.as_mut().and_then(|session| {
            session_call_result(|| {
                let script = session.advance_script_deadline(mono_ms);
                let _ = session.advance_motion_deadline(time);
                script
            })
        });
        if matches!(
            invalidated,
            Some(ScriptInvalidation::Content | ScriptInvalidation::Ui)
        ) {
            runtime.loop_state.surface.raster_dirty = true;
        }
        refresh_wake(runtime);
        return Ok(false);
    }
    if (runtime.loop_state.interaction.is_some() || runtime.host.input.has_pointer_activity())
        && runtime.loop_state.surface.active.is_some()
        && runtime
            .loop_state
            .last_vsync
            .is_some_and(|last| now >= last.mono_ms && now - last.mono_ms <= last.interval_ms)
    {
        arm(runtime);
        return Ok(false);
    }
    let Some(token) = runtime.loop_state.scheduler.request() else {
        return Ok(false);
    };
    if !runtime.loop_state.scheduler.accept(token) {
        return Ok(false);
    }
    on_frame(
        runtime,
        wake_time(now, runtime.loop_state.last_vsync),
        false,
        None,
        acks,
    )
}

pub(super) fn wake_time(now: f64, last_vsync: Option<FrameTime>) -> FrameTime {
    // JavaScript deadlines use the runner's clock. Motion uses platform vsync
    // timestamps, whose origin can be the device boot rather than this process.
    let Some(last) = last_vsync else {
        return FrameTime {
            interval_ms: 16.0,
            ..FrameTime::at(now)
        };
    };
    let vsync_ms = last.vsync_ms + (now - last.mono_ms).max(0.0);
    FrameTime {
        vsync_ms,
        target_ms: vsync_ms.max(last.target_ms),
        interval_ms: last.interval_ms,
        mono_ms: now,
    }
}

fn frame(
    runtime: &mut UiEngine,
    token: FrameToken,
    time: FrameTime,
    acks: &Arc<Acks>,
) -> Result<bool, BootError> {
    if !runtime.loop_state.scheduler.accept(token) {
        skipped_frame("stale_vsync");
        return Ok(false);
    }
    runtime
        .host
        .diagnostics
        .note_actual_refresh_rate(crate::host::snapped_refresh_rate(time.interval_ms));
    runtime.loop_state.last_vsync = Some(time);
    on_frame(runtime, time, true, None, acks)
}

#[cfg(test)]
mod tests {
    use super::{FrameTime, wake_time};

    #[test]
    fn timer_keeps_display_clock_for_motions_and_process_clock_for_js() {
        let last_vsync = FrameTime {
            vsync_ms: 39_000_000.0,
            target_ms: 39_000_008.0,
            interval_ms: 8.333,
            mono_ms: 220.0,
        };
        let soon = wake_time(221.0, Some(last_vsync));
        assert_eq!(soon.mono_ms, 221.0);
        assert_eq!(soon.target_ms, last_vsync.target_ms);
        let later = wake_time(400.0, Some(last_vsync));
        assert_eq!(later.target_ms, last_vsync.vsync_ms + 180.0);
        assert_eq!(later.interval_ms, last_vsync.interval_ms);
    }
}

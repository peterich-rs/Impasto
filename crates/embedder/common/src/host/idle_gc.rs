use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{UiHost, session_call};
use crate::TaskHandle;

const QUIET_DELAY: Duration = Duration::from_millis(300);
const POST_ANIMATION_DELAY: Duration = Duration::from_millis(1_500);
const MIN_INTERVAL: Duration = Duration::from_millis(1_000);
const IDLE_CAP: Duration = Duration::from_secs(5);
const ANIMATING_CAP: Duration = Duration::from_secs(30);

/// Cooldown-based idle garbage-collection scheduler for the UI queue.
#[derive(Default)]
pub(super) struct IdleGc {
    dirty_since: Option<Instant>,
    last_gc: Option<Instant>,
    was_animating: bool,
    pending: Option<(u64, bool, TaskHandle)>,
    next_ticket: u64,
}

impl IdleGc {
    pub(super) fn next_delay(&self, now: Instant, animating: bool) -> Option<Duration> {
        let dirty_since = self.dirty_since?;
        let mut target = if animating {
            dirty_since + ANIMATING_CAP
        } else if self.was_animating {
            now + POST_ANIMATION_DELAY
        } else {
            (now + QUIET_DELAY).min(dirty_since + IDLE_CAP)
        };
        if let Some(last) = self.last_gc {
            target = target.max(last + MIN_INTERVAL);
        }
        Some(target.saturating_duration_since(now))
    }

    pub(super) fn note_gc_ran(&mut self, now: Instant) {
        self.cancel();
        self.dirty_since = None;
        self.was_animating = false;
        self.last_gc = Some(now);
    }

    pub(super) fn cancel(&mut self) {
        if let Some((_, _, handle)) = self.pending.take() {
            handle.cancel();
        }
    }
}

pub(super) fn note_frame_activity(runtime: &mut UiHost, now: Instant, animating: bool) {
    let needed = runtime
        .session
        .as_ref()
        .is_some_and(|session| session.idle_gc_needed());
    if !needed {
        runtime.idle_gc.cancel();
        runtime.idle_gc.dirty_since = None;
        runtime.idle_gc.was_animating = animating;
        return;
    }
    if runtime.idle_gc.dirty_since.is_none() {
        runtime.idle_gc.dirty_since = Some(now);
    }
    if animating {
        runtime.idle_gc.was_animating = true;
        // Avoid cancelling and re-arming delayed timers on every 120 Hz animation frame.
        if matches!(runtime.idle_gc.pending, Some((_, true, _))) {
            return;
        }
        if let Some(delay) = runtime.idle_gc.next_delay(now, true) {
            schedule_delay(runtime, delay.max(MIN_INTERVAL), true);
        }
    } else {
        let Some(delay) = runtime.idle_gc.next_delay(now, false) else {
            return;
        };
        runtime.idle_gc.was_animating = false;
        schedule_delay(runtime, delay, false);
    }
}

pub(super) fn note_input_activity(runtime: &mut UiHost, now: Instant) {
    if matches!(runtime.idle_gc.pending, Some((_, false, _)))
        && let Some(delay) = runtime.idle_gc.next_delay(now, false)
    {
        schedule_delay(runtime, delay, false);
    }
}

fn schedule_delay(runtime: &mut UiHost, delay: Duration, for_animating: bool) {
    runtime.idle_gc.cancel();
    let ticket = runtime.idle_gc.next_ticket.wrapping_add(1);
    runtime.idle_gc.next_ticket = ticket;
    let inbox = Arc::downgrade(&runtime.inbox);
    let handle = runtime.wake.runner.post_delayed(
        delay,
        Box::new(move || {
            if let Some(inbox) = inbox.upgrade() {
                inbox.complete(Box::new(move |runtime| {
                    on_timer(runtime, ticket);
                    Ok(false)
                }));
            }
        }),
    );
    runtime.idle_gc.pending = Some((ticket, for_animating, handle));
}

fn on_timer(runtime: &mut UiHost, ticket: u64) {
    let Some((pending_ticket, _, _)) = runtime.idle_gc.pending else {
        return;
    };
    if pending_ticket != ticket {
        return;
    }
    runtime.idle_gc.pending = None;
    if runtime.input.is_paused() {
        return;
    }
    let animating = runtime.compositor_generation.is_some();
    let busy = runtime.interaction.is_some()
        || runtime.input.has_pointer_activity()
        || runtime.scheduler.token_armed()
        || animating;
    let needed = runtime
        .session
        .as_ref()
        .is_some_and(|session| session.idle_gc_needed());
    if !needed {
        runtime.idle_gc.dirty_since = None;
        runtime.idle_gc.was_animating = busy && animating;
        return;
    }
    if busy {
        let delay = runtime
            .idle_gc
            .next_delay(Instant::now(), animating)
            .unwrap_or(Duration::ZERO)
            .max(if animating { MIN_INTERVAL } else { QUIET_DELAY });
        runtime.idle_gc.was_animating = animating;
        schedule_delay(runtime, delay, animating);
        return;
    }
    if let Some(session) = runtime.session.as_mut() {
        session_call(|| session.run_idle_gc());
    }
    runtime.idle_gc.note_gc_ran(Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ManualTaskRunner;

    #[test]
    fn expired_animation_cap_retries_idle_gc_at_a_bounded_rate() {
        let mut runtime = super::super::tests::runtime_with_pending_idle_gc();
        let runner = Arc::new(ManualTaskRunner::default());
        runtime.wake.runner = Arc::<ManualTaskRunner>::clone(&runner);
        runtime.compositor_generation = Some(1);
        let now = Instant::now();
        runtime.idle_gc.dirty_since = Some(now - Duration::from_secs(31));
        note_frame_activity(&mut runtime, now, true);

        runner.advance(MIN_INTERVAL);
        assert!(runner.run_next(), "idle GC timer should fire");
        let Some(crate::queue::Work::Completions(mut completions)) = runtime.inbox.take_work(8)
        else {
            panic!("expected an idle GC completion");
        };
        assert_eq!(completions.len(), 1);
        assert!(!completions.pop().unwrap()(&mut runtime).unwrap());
        assert!(runtime.inbox.take_work(8).is_none());

        runner.advance(MIN_INTERVAL - Duration::from_millis(1));
        assert!(
            !runner.run_next(),
            "retry fired before the minimum interval"
        );
        runner.advance(Duration::from_millis(1));
        assert!(runner.run_next(), "idle GC should retry after the interval");
    }

    #[test]
    fn delay_policies_respect_quiet_post_animation_min_interval_and_caps() {
        let t0 = Instant::now();
        let mut gc = IdleGc::default();
        assert_eq!(gc.next_delay(t0, false), None);

        // Quiet idle debounce is 300ms when not capped.
        gc.dirty_since = Some(t0);
        assert_eq!(gc.next_delay(t0, false), Some(QUIET_DELAY));

        // Continuous input caps out at 5s total wait since first structural mutation.
        let t_late = t0 + Duration::from_millis(4_900);
        assert_eq!(
            gc.next_delay(t_late, false),
            Some(Duration::from_millis(100))
        );

        // Animating uses the 30s cap and stopping a >5s animation waits 1500ms, never 0ms.
        gc.dirty_since = Some(t0);
        gc.was_animating = true;
        assert_eq!(gc.next_delay(t0, true), Some(ANIMATING_CAP));
        let t_stop = t0 + Duration::from_secs(6);
        assert_eq!(gc.next_delay(t_stop, false), Some(POST_ANIMATION_DELAY));

        // Reset after GC clears dirty_since/was_animating and enforces MIN_INTERVAL.
        gc.note_gc_ran(t_stop);
        assert_eq!(gc.dirty_since, None);
        assert!(!gc.was_animating);
        assert_eq!(gc.next_delay(t_stop, false), None);

        let t_next = t_stop + Duration::from_millis(200);
        gc.dirty_since = Some(t_next);
        assert_eq!(
            gc.next_delay(t_next, false),
            Some(Duration::from_millis(800))
        );
    }
}

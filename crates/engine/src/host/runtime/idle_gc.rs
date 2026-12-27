use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{UiEngine, session_call};
use crate::host::TaskHandle;

const QUIET_DELAY: Duration = Duration::from_millis(300);
const POST_ANIMATION_DELAY: Duration = Duration::from_millis(1_500);
const MIN_INTERVAL: Duration = Duration::from_millis(1_000);
const IDLE_CAP: Duration = Duration::from_secs(5);
const ANIMATING_CAP: Duration = Duration::from_secs(30);

/// Cooldown-based idle garbage-collection scheduler for the UI queue.
#[derive(Default)]
pub(super) struct IdleGc {
    dirty_since: Option<Instant>,
    last_activity: Option<Instant>,
    last_gc: Option<Instant>,
    animating: bool,
    cooldown_until: Option<Instant>,
    pending: Option<Timer>,
    next_ticket: u64,
}

struct Timer {
    ticket: u64,
    earliest_fire: Instant,
    handle: TaskHandle,
}

impl IdleGc {
    fn set_animating(&mut self, now: Instant, animating: bool) {
        if self.animating && !animating {
            self.cooldown_until = Some(now + POST_ANIMATION_DELAY);
        }
        self.animating = animating;
    }

    fn cap(&self) -> Option<Instant> {
        let since = self.dirty_since?;
        let wait = if self.animating {
            ANIMATING_CAP
        } else {
            IDLE_CAP
        };
        Some(since + wait)
    }

    fn deadline(&self, now: Instant) -> Option<Instant> {
        let cap = self.cap()?;
        let mut when = if self.animating {
            cap
        } else {
            let quiet = self.last_activity.unwrap_or(now) + QUIET_DELAY;
            let quiet = quiet.min(cap);
            self.cooldown_until
                .map_or(quiet, |cooldown| quiet.max(cooldown))
        };
        if let Some(last) = self.last_gc {
            when = when.max(last + MIN_INTERVAL);
        }
        Some(when)
    }

    pub(super) fn note_gc_ran(&mut self, now: Instant) {
        self.cancel();
        self.dirty_since = None;
        self.cooldown_until = None;
        self.last_gc = Some(now);
    }

    pub(super) fn cancel(&mut self) {
        if let Some(timer) = self.pending.take() {
            timer.handle.cancel();
        }
    }
}

pub(super) fn note_frame_activity(runtime: &mut UiEngine, now: Instant, animating: bool) {
    let needed = runtime
        .host
        .session
        .as_ref()
        .is_some_and(|session| session.idle_gc_needed());
    let gc = &mut runtime.host.idle_gc;
    gc.set_animating(now, animating);
    if !needed {
        gc.cancel();
        gc.dirty_since = None;
        return;
    }
    gc.dirty_since.get_or_insert(now);
    gc.last_activity = Some(now);
    resume(runtime, now);
}

pub(super) fn note_input_activity(runtime: &mut UiEngine, now: Instant) {
    runtime.host.idle_gc.last_activity = Some(now);
}

pub(super) fn resume(runtime: &mut UiEngine, now: Instant) {
    if !runtime.host.input.is_paused()
        && let Some(when) = runtime.host.idle_gc.deadline(now)
    {
        schedule(runtime, now, when);
    }
}

fn schedule(runtime: &mut UiEngine, now: Instant, when: Instant) {
    let gc = &mut runtime.host.idle_gc;
    if gc
        .pending
        .as_ref()
        .is_some_and(|timer| timer.earliest_fire <= when)
    {
        return;
    }
    gc.cancel();
    gc.next_ticket = gc.next_ticket.wrapping_add(1);
    let ticket = gc.next_ticket;
    let inbox = Arc::downgrade(&runtime.inbox);
    let handle = runtime.loop_state.wake.runner.post_delayed(
        when.saturating_duration_since(now),
        Box::new(move || {
            if let Some(inbox) = inbox.upgrade() {
                inbox.complete(Box::new(move |runtime| {
                    on_timer(runtime, ticket, Instant::now());
                    Ok(false)
                }));
            }
        }),
    );
    gc.pending = Some(Timer {
        ticket,
        earliest_fire: when,
        handle,
    });
}

fn on_timer(runtime: &mut UiEngine, ticket: u64, now: Instant) {
    let gc = &mut runtime.host.idle_gc;
    if gc
        .pending
        .as_ref()
        .is_none_or(|timer| timer.ticket != ticket)
    {
        return;
    }
    gc.pending = None;
    if runtime.host.input.is_paused() {
        return;
    }
    let needed = runtime
        .host
        .session
        .as_ref()
        .is_some_and(|session| session.idle_gc_needed());
    if !needed {
        gc.dirty_since = None;
        return;
    }
    let Some(when) = gc.deadline(now) else {
        return;
    };
    if now < when {
        schedule(runtime, now, when);
        return;
    }
    let busy = runtime.loop_state.interaction.is_some()
        || runtime.host.input.has_pointer_activity()
        || runtime.loop_state.scheduler.token_armed();
    if busy && let Some(cap) = gc.cap().filter(|cap| now < *cap) {
        schedule(runtime, now, (now + QUIET_DELAY).min(cap));
        return;
    }
    if let Some(session) = runtime.host.session.as_mut() {
        session_call(|| session.run_idle_gc());
    }
    gc.note_gc_ran(now);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{
        ANIMATING_CAP, POST_ANIMATION_DELAY, QUIET_DELAY, UiEngine, note_frame_activity,
        note_input_activity, on_timer, resume,
    };
    use crate::host::ManualTaskRunner;

    fn runtime() -> (UiEngine, Arc<ManualTaskRunner>) {
        let mut runtime = super::super::tests::runtime_with_pending_idle_gc();
        let runner = Arc::new(ManualTaskRunner::default());
        runtime.loop_state.wake.runner = Arc::<ManualTaskRunner>::clone(&runner);
        (runtime, runner)
    }

    #[test]
    fn input_after_animation_respects_cooldown() {
        let (mut runtime, _) = runtime();
        let start = Instant::now();
        note_frame_activity(&mut runtime, start, true);
        let stop = start + Duration::from_secs(6);
        note_frame_activity(&mut runtime, stop, false);
        let ticket = runtime.host.idle_gc.pending.as_ref().unwrap().ticket;
        note_input_activity(&mut runtime, stop + Duration::from_millis(8));
        on_timer(&mut runtime, ticket, stop + QUIET_DELAY);
        assert!(runtime.host.idle_gc.dirty_since.is_some());
        let timer = runtime.host.idle_gc.pending.as_ref().unwrap();
        assert_eq!(timer.earliest_fire, stop + POST_ANIMATION_DELAY);
        let ticket = timer.ticket;
        on_timer(&mut runtime, ticket, stop + POST_ANIMATION_DELAY);
        assert!(runtime.host.idle_gc.dirty_since.is_none());
    }

    #[test]
    fn pointer_moves_keep_one_timer_while_extending_quiet_time() {
        let (mut runtime, runner) = runtime();
        let start = Instant::now();
        note_frame_activity(&mut runtime, start, false);
        let ticket = runtime.host.idle_gc.pending.as_ref().unwrap().ticket;
        for sample in 1..=30 {
            note_input_activity(&mut runtime, start + Duration::from_millis(sample * 8));
        }
        runner.advance(QUIET_DELAY);
        assert!(runner.run_next(), "the original timer should still fire");
        assert!(!runner.run_next());
        on_timer(&mut runtime, ticket, start + QUIET_DELAY);
        assert_eq!(
            runtime.host.idle_gc.pending.as_ref().unwrap().earliest_fire,
            start + Duration::from_millis(240) + QUIET_DELAY
        );
    }

    #[test]
    fn a_paused_timer_can_be_rearmed_on_resume() {
        let (mut runtime, _) = runtime();
        let start = Instant::now();
        note_frame_activity(&mut runtime, start, false);
        let ticket = runtime.host.idle_gc.pending.as_ref().unwrap().ticket;
        runtime.host.input.pause();
        on_timer(&mut runtime, ticket, start + QUIET_DELAY);
        assert!(runtime.host.idle_gc.pending.is_none());
        assert!(runtime.host.idle_gc.dirty_since.is_some());
        runtime.host.input.resume();
        let resumed = start + Duration::from_secs(1);
        resume(&mut runtime, resumed);
        let ticket = runtime.host.idle_gc.pending.as_ref().unwrap().ticket;
        on_timer(&mut runtime, ticket, resumed);
        assert!(runtime.host.idle_gc.dirty_since.is_none());
    }

    #[test]
    fn animation_cap_collects_once_even_while_busy() {
        let (mut runtime, _) = runtime();
        let start = Instant::now();
        note_frame_activity(&mut runtime, start, true);
        runtime.loop_state.interaction = Some(1);
        let timer = runtime.host.idle_gc.pending.as_ref().unwrap();
        assert_eq!(timer.earliest_fire, start + ANIMATING_CAP);
        let ticket = timer.ticket;
        on_timer(&mut runtime, ticket, start + ANIMATING_CAP);
        assert!(runtime.host.idle_gc.dirty_since.is_none());
        assert!(runtime.host.idle_gc.pending.is_none());
    }
}

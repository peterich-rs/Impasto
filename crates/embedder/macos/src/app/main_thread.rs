use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchTime};
use embedder::{BootError, CancelHook};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType};
use objc2_foundation::NSPoint;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LoopState {
    BeforeRun,
    Running,
    Finished,
}

pub(super) struct AppExit {
    pub(super) requested: AtomicBool,
    pub(super) host_exited: AtomicBool,
    pub(super) loop_state: AtomicU8,
    pub(super) error: Mutex<Option<BootError>>,
}

impl AppExit {
    pub(super) fn new() -> Self {
        Self {
            requested: AtomicBool::new(false),
            host_exited: AtomicBool::new(false),
            loop_state: AtomicU8::new(LoopState::BeforeRun as u8),
            error: Mutex::new(None),
        }
    }

    pub(super) fn record_error(&self, error: BootError) {
        if !matches!(error, BootError::Cancelled) {
            self.error
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get_or_insert(error);
        }
    }
}

pub(super) fn stop_main(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    app.stop(None);
    if let Some(event) =
        NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
            NSEventType::ApplicationDefined,
            NSPoint::ZERO,
            NSEventModifierFlags::empty(),
            0.0,
            0,
            None,
            0,
            0,
            0,
        )
    {
        app.postEvent_atStart(&event, true);
    }
}

pub(super) fn wake_main(exit: &Arc<AppExit>) {
    if exit.requested.swap(true, Ordering::AcqRel) {
        return;
    }
    let exit = Arc::clone(exit);
    dispatch_main(Box::new(move || {
        if exit.loop_state.load(Ordering::Acquire) == LoopState::Running as u8
            && let Some(mtm) = MainThreadMarker::new()
        {
            stop_main(mtm);
        }
    }));
}

#[derive(Default)]
struct MainTimerState {
    timers: BTreeMap<(Instant, u64), embedder::Task>,
    next: u64,
    armed_gen: u64,
    armed_deadline: Option<Instant>,
}

struct MainTimerQueue {
    state: Mutex<MainTimerState>,
}

impl MainTimerQueue {
    fn shared() -> &'static Arc<Self> {
        static QUEUE: OnceLock<Arc<MainTimerQueue>> = OnceLock::new();
        QUEUE.get_or_init(|| {
            Arc::new(Self {
                state: Mutex::default(),
            })
        })
    }

    fn schedule(self: &Arc<Self>, delay: Duration, work: embedder::Task) -> Option<CancelHook> {
        let now = Instant::now();
        let deadline = now.checked_add(delay)?;
        let (key, arm_gen) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let id = state.next;
            state.next = id.wrapping_add(1);
            let key = (deadline, id);
            state.timers.insert(key, work);
            let arm_gen = if state.armed_deadline.is_none_or(|armed| deadline < armed) {
                state.armed_gen = state.armed_gen.wrapping_add(1);
                state.armed_deadline = Some(deadline);
                Some(state.armed_gen)
            } else {
                None
            };
            (key, arm_gen)
        };
        if let Some(generation) = arm_gen {
            self.arm_dispatch(delay, generation);
        }
        let queue = Arc::downgrade(self);
        Some(Box::new(move || {
            if let Some(queue) = queue.upgrade() {
                queue.cancel(key);
            }
        }))
    }

    fn cancel(&self, key: (Instant, u64)) {
        let removed = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let removed = state.timers.remove(&key);
            if state.timers.is_empty() {
                state.armed_gen = state.armed_gen.wrapping_add(1);
                state.armed_deadline = None;
            }
            removed
        };
        drop(removed);
    }

    fn arm_dispatch(self: &Arc<Self>, delay: Duration, generation: u64) {
        let when = DispatchTime::try_from(delay).unwrap_or(DispatchTime::FOREVER);
        let queue = Arc::clone(self);
        let _ = DispatchQueue::main().after(when, move || {
            queue.fire(generation);
        });
    }

    fn fire(self: &Arc<Self>, generation: u64) {
        let (due, next_arm) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.armed_gen != generation {
                return;
            }
            let now = Instant::now();
            let mut due = Vec::new();
            while state
                .timers
                .first_key_value()
                .is_some_and(|(&(when, _), _)| when <= now)
            {
                if let Some((_, task)) = state.timers.pop_first() {
                    due.push(task);
                }
            }
            let next_arm = if let Some((&(next_when, _), _)) = state.timers.first_key_value() {
                state.armed_gen = state.armed_gen.wrapping_add(1);
                state.armed_deadline = Some(next_when);
                Some((next_when.saturating_duration_since(now), state.armed_gen))
            } else {
                state.armed_deadline = None;
                None
            };
            (due, next_arm)
        };
        if let Some((delay, next_gen)) = next_arm {
            self.arm_dispatch(delay, next_gen);
        }
        for task in due {
            task();
        }
    }
}

pub(crate) fn dispatch_main(work: embedder::Task) {
    DispatchQueue::main().exec_async(work);
}

pub(super) fn dispatch_main_after_cancellable(
    delay: Duration,
    work: embedder::Task,
) -> Option<CancelHook> {
    MainTimerQueue::shared().schedule(delay, work)
}

pub(super) fn dispatch_main_after(delay: Duration, work: embedder::Task) {
    let _ = dispatch_main_after_cancellable(delay, work);
}

pub(crate) fn on_main(work: embedder::Task) {
    if MainThreadMarker::new().is_some() {
        work();
    } else {
        dispatch_main(work);
    }
}

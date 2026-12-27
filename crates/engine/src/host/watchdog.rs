//! Render-thread stall detector. It never touches the engine or the session.
//! A quiet `inbox.recv` is not a stall: `since_ms == 0` means the thread is idle.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use crate::host::diagnostics::DiagnosticsStore;

/// How long one command may run after the first successful present.
pub(crate) const STALL_MS: u64 = 5_000;
const TICK: Duration = Duration::from_millis(500);

pub(crate) struct Busy {
    since_ms: AtomicU64,
    tag: Mutex<&'static str>,
    armed: AtomicBool,
    reported: AtomicBool,
}

/// RAII guard that marks a host thread busy until dropped, even across early returns or panics.
#[must_use = "dropping BusyGuard immediately marks the thread idle"]
pub(crate) struct BusyGuard<'a> {
    busy: &'a Busy,
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.busy.leave();
    }
}

impl Busy {
    pub(crate) fn new() -> Self {
        Self {
            since_ms: AtomicU64::new(0),
            tag: Mutex::new("idle"),
            armed: AtomicBool::new(false),
            reported: AtomicBool::new(false),
        }
    }

    pub(crate) fn enter(&self, tag: &'static str) {
        *self
            .tag
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = tag;
        // `0` is the idle sentinel, so clamp active timestamps to `>= 1`.
        let since_ms = crate::host::timing::ms_i64(crate::host::timing::mono_ms()).max(1) as u64;
        self.since_ms.store(since_ms, Ordering::Release);
    }

    pub(crate) fn enter_guard(&self, tag: &'static str) -> BusyGuard<'_> {
        self.enter(tag);
        BusyGuard { busy: self }
    }

    pub(crate) fn leave(&self) {
        self.since_ms.store(0, Ordering::Release);
    }

    pub(crate) fn arm(&self) {
        self.armed.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(crate) fn is_busy(&self) -> bool {
        self.since_ms.load(Ordering::Acquire) != 0
    }
}

/// `since_ms == 0` is idle. The clock starts only after the first present.
pub(crate) fn stalled(armed: bool, since_ms: u64, now_ms: u64) -> bool {
    armed && since_ms != 0 && now_ms.saturating_sub(since_ms) >= STALL_MS
}

pub(crate) fn spawn(
    runtime: &tokio::runtime::Handle,
    role: &'static str,
    busy: Weak<Busy>,
    hub: Option<Arc<DiagnosticsStore>>,
) {
    runtime.spawn(async move {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let Some(state) = busy.upgrade() else {
                break;
            };
            let since = state.since_ms.load(Ordering::Acquire);
            let now = crate::host::timing::ms_i64(crate::host::timing::mono_ms()).max(1) as u64;
            let armed = state.armed.load(Ordering::Acquire);
            if !stalled(armed, since, now) {
                if state.reported.swap(false, Ordering::AcqRel) {
                    tracing::info!(target: "impasto::watchdog", role, "host thread recovered");
                }
                continue;
            }
            if state.reported.swap(true, Ordering::AcqRel) {
                continue;
            }
            let tag = *state
                .tag
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let stalled_ms = now.saturating_sub(since);
            tracing::error!(
                target: "impasto::watchdog",
                role,
                tag,
                stalled_ms,
                "host thread stalled"
            );
            if let Some(hub) = hub.as_ref() {
                hub.error(
                    "watchdog",
                    &format!("{role} thread stalled in {tag}"),
                    None,
                    None,
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stall_requires_the_clock_and_a_present() {
        assert!(!stalled(false, 1, 10_000));
        assert!(!stalled(true, 0, 10_000));
        assert!(!stalled(true, 1_000, 1_000 + STALL_MS - 1));
        assert!(stalled(true, 1_000, 1_000 + STALL_MS));
    }

    #[test]
    fn busy_guard_leaves_on_normal_exit_and_panic() {
        let busy = Busy::new();
        assert!(!busy.is_busy());
        {
            let _guard = busy.enter_guard("surface_open");
            assert!(busy.is_busy());
        }
        assert!(!busy.is_busy());

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = busy.enter_guard("surface_retire");
            assert!(busy.is_busy());
            panic!("simulated panic inside guarded section");
        }));
        assert!(panicked.is_err());
        assert!(
            !busy.is_busy(),
            "BusyGuard must clear busy state when unwinding from a panic"
        );
    }
}

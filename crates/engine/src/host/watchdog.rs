//! Render-thread stall detector. It never touches the engine or the session.
//! A quiet `inbox.recv` is not a stall: `since_ms == 0` means the thread is idle.

#[cfg(test)]
use std::sync::Mutex;
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};

/// How long one command may run after the first successful present.
pub(crate) const STALL_MS: u64 = 5_000;

#[cfg(test)]
pub(crate) struct Busy {
    since_ms: AtomicU64,
    tag: Mutex<&'static str>,
}

/// RAII guard that marks a host thread busy until dropped, even across early returns or panics.
#[cfg(test)]
#[must_use = "dropping BusyGuard immediately marks the thread idle"]
pub(crate) struct BusyGuard<'a> {
    busy: &'a Busy,
}

#[cfg(test)]
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.busy.leave();
    }
}

#[cfg(test)]
impl Busy {
    pub(crate) fn new() -> Self {
        Self {
            since_ms: AtomicU64::new(0),
            tag: Mutex::new("idle"),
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

    pub(crate) fn is_busy(&self) -> bool {
        self.since_ms.load(Ordering::Acquire) != 0
    }
}

/// `since_ms == 0` is idle. The clock starts only after the first present.
#[cfg(test)]
pub(crate) fn stalled(armed: bool, since_ms: u64, now_ms: u64) -> bool {
    armed && since_ms != 0 && now_ms.saturating_sub(since_ms) >= STALL_MS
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

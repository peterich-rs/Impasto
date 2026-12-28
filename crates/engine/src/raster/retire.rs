//! GPU completion-driven retirement for external texture leases.
//!
//! Retired external leases are keyed to the monotonic frame submission sequence
//! that could last have sampled them, and released as soon as the corresponding
//! GPU completion signal fires rather than waiting for future `present()` calls.

use std::any::Any;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

pub(crate) type Lease = Arc<dyn Any + Send + Sync>;
pub(crate) type Wakeup = Arc<dyn Fn() + Send + Sync>;

/// Completion contract for one submitted GPU frame.
pub(crate) enum FrameCompletion {
    /// No asynchronous GPU work is still referencing external leases, so this
    /// frame can retire once earlier in-flight fences have completed.
    #[cfg_attr(
        not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos",
            test
        )),
        expect(
            dead_code,
            reason = "immediate GPU frame completion is used by GPU backends and tests"
        )
    )]
    Immediate,
    /// GPU work finishes asynchronously; the flag becomes `true` once all
    /// commands up through this frame have completed on the GPU.
    #[cfg_attr(
        not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos",
            test
        )),
        expect(
            dead_code,
            reason = "async GPU frame completion is used by GPU backends and tests"
        )
    )]
    Async(Arc<AtomicBool>),
    /// GPU commands referencing external leases were submitted, but fence
    /// creation failed and synchronous draining could not complete. Leases
    /// remain held until [`RetirementQueue::note_device_drained`] or
    /// [`RetirementQueue::mark_all_completed`] runs.
    #[cfg_attr(
        not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos",
            test
        )),
        expect(
            dead_code,
            reason = "drain-blocked frame completion is used when GPU fence creation or sync fails"
        )
    )]
    HoldUntilDeviceDrain,
}

/// Single lazy-started background thread waiting on GPU frame completion
/// signals so retired external leases release even without future presents.
#[derive(Default)]
struct CompletionWaiter {
    tx: Option<mpsc::Sender<Box<dyn FnOnce() + Send>>>,
    thread: Option<JoinHandle<()>>,
}

impl CompletionWaiter {
    #[cfg_attr(
        not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos",
            test
        )),
        expect(
            dead_code,
            reason = "background completion waits are scheduled by GPU backends and tests"
        )
    )]
    fn schedule(&mut self, task: Box<dyn FnOnce() + Send>) {
        if self.tx.is_none() {
            let (tx, rx) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
            match thread::Builder::new()
                .name("impasto-gpu-retire".into())
                .spawn(move || {
                    while let Ok(work) = rx.recv() {
                        work();
                    }
                }) {
                Ok(handle) => {
                    self.tx = Some(tx);
                    self.thread = Some(handle);
                }
                Err(_) => {
                    task();
                    return;
                }
            }
        }
        if let Some(tx) = &self.tx
            && let Err(mpsc::SendError(work)) = tx.send(task)
        {
            work();
        }
    }

    fn shutdown(&mut self) {
        self.tx = None;
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CompletionWaiter {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Tracks retired GPU resource leases against monotonic frame submission
/// sequence numbers and real GPU completion signals.
#[derive(Default)]
pub(crate) struct RetirementQueue {
    submitted_seq: u64,
    completed_seq: u64,
    pending_fences: VecDeque<(u64, Arc<AtomicBool>)>,
    drain_blocked: Vec<Arc<AtomicBool>>,
    pending_leases: VecDeque<(u64, Lease)>,
    wakeup: Option<Wakeup>,
    waiter: CompletionWaiter,
}

impl RetirementQueue {
    pub(crate) fn new(wakeup: Option<Wakeup>) -> Self {
        Self {
            wakeup,
            ..Self::default()
        }
    }

    pub(crate) fn set_wakeup(&mut self, wakeup: Option<Wakeup>) {
        self.wakeup = wakeup;
    }

    pub(crate) fn current_submitted_seq(&self) -> u64 {
        self.submitted_seq
    }

    pub(crate) fn has_pending(&self) -> bool {
        !self.pending_leases.is_empty() || !self.pending_fences.is_empty()
    }

    /// Runs `wait_fn` on the lazy background completion thread, then marks the
    /// returned flag complete and triggers the registered raster wakeup.
    #[cfg_attr(
        not(any(
            target_os = "ios",
            target_os = "macos",
            target_os = "android",
            target_env = "ohos",
            test
        )),
        expect(
            dead_code,
            reason = "background completion waits are scheduled by GPU backends and tests"
        )
    )]
    pub(crate) fn schedule_wait(
        &mut self,
        wait_fn: impl FnOnce() + Send + 'static,
    ) -> Arc<AtomicBool> {
        let done = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&done);
        let wakeup = self.wakeup.as_ref().map(Arc::clone);
        self.waiter.schedule(Box::new(move || {
            wait_fn();
            signal.store(true, Ordering::Release);
            if let Some(wakeup) = wakeup {
                wakeup();
            }
        }));
        done
    }

    /// Runs `task` on the lazy background completion thread without tracking a
    /// lease fence. Metal timestamp readback is the only caller.
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    pub(crate) fn schedule_detached(&mut self, task: impl FnOnce() + Send + 'static) {
        self.waiter.schedule(Box::new(task));
    }

    /// Records a newly submitted frame and returns leases ready to drop now.
    pub(crate) fn on_frame_submitted(&mut self, completion: FrameCompletion) -> Vec<Lease> {
        self.submitted_seq = self.submitted_seq.saturating_add(1);
        let seq = self.submitted_seq;
        match completion {
            FrameCompletion::Immediate => {
                if self.pending_fences.is_empty() {
                    self.completed_seq = self.completed_seq.max(seq);
                } else {
                    self.pending_fences
                        .push_back((seq, Arc::new(AtomicBool::new(true))));
                }
            }
            FrameCompletion::Async(done) => {
                self.pending_fences.push_back((seq, done));
            }
            FrameCompletion::HoldUntilDeviceDrain => {
                let done = Arc::new(AtomicBool::new(false));
                self.drain_blocked.push(Arc::clone(&done));
                self.pending_fences.push_back((seq, done));
            }
        }
        self.poll()
    }

    /// Marks every drain-blocked frame complete after a successful synchronous
    /// device drain so held leases can be reclaimed on the next poll/sweep.
    pub(crate) fn note_device_drained(&mut self) {
        for flag in self.drain_blocked.drain(..) {
            flag.store(true, Ordering::Release);
        }
    }

    /// Retires an evicted lease that was installed after `installed_after_seq`.
    /// Returns any leases (possibly including `lease` itself) ready to drop now.
    pub(crate) fn retire_lease(&mut self, installed_after_seq: u64, lease: Lease) -> Vec<Lease> {
        let mut ready = self.poll();
        if installed_after_seq >= self.submitted_seq || self.completed_seq >= self.submitted_seq {
            ready.push(lease);
        } else {
            self.pending_leases.push_back((self.submitted_seq, lease));
        }
        ready
    }

    /// Advances completion across contiguous signaled fences and drains every
    /// retired lease whose GPU frame has completed.
    pub(crate) fn poll(&mut self) -> Vec<Lease> {
        while let Some(&(seq, ref done)) = self.pending_fences.front() {
            if !done.load(Ordering::Acquire) {
                break;
            }
            self.pending_fences.pop_front();
            self.completed_seq = self.completed_seq.max(seq);
        }
        let mut ready = Vec::new();
        while let Some(&(wait_seq, _)) = self.pending_leases.front() {
            if wait_seq > self.completed_seq {
                break;
            }
            if let Some((_, lease)) = self.pending_leases.pop_front() {
                ready.push(lease);
            }
        }
        ready
    }

    /// Joins the background completion waiter (after GPU idle) and drains all
    /// remaining leases so they drop before the graphics device tears down.
    pub(crate) fn mark_all_completed(&mut self) -> Vec<Lease> {
        self.waiter.shutdown();
        self.note_device_drained();
        self.pending_fences.clear();
        self.completed_seq = self.submitted_seq;
        self.pending_leases
            .drain(..)
            .map(|(_, lease)| lease)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    use super::*;

    struct SlotLease {
        slot: usize,
        free_mask: Arc<AtomicUsize>,
    }

    impl Drop for SlotLease {
        fn drop(&mut self) {
            self.free_mask.fetch_or(1 << self.slot, Ordering::AcqRel);
        }
    }

    fn acquire_slot(free_mask: &Arc<AtomicUsize>, count: usize) -> Option<(usize, Lease)> {
        let mask = free_mask.load(Ordering::Acquire);
        for slot in 0..count {
            if mask & (1 << slot) != 0 {
                free_mask.fetch_and(!(1 << slot), Ordering::AcqRel);
                return Some((
                    slot,
                    Arc::new(SlotLease {
                        slot,
                        free_mask: Arc::clone(free_mask),
                    }),
                ));
            }
        }
        None
    }

    #[test]
    fn three_slot_ring_advances_1000_frames_without_stalling() {
        let mut queue = RetirementQueue::default();
        let free_mask = Arc::new(AtomicUsize::new(0b111));
        let mut current: Option<(u64, Lease)> = None;
        let mut in_flight: VecDeque<Arc<AtomicBool>> = VecDeque::new();

        for _frame in 0..1000 {
            if free_mask.load(Ordering::Acquire) == 0 {
                // Simulate the oldest in-flight GPU frame finishing independently
                // of any new present() call.
                let oldest = in_flight.pop_front();
                assert!(
                    oldest.is_some(),
                    "all 3 slots held with no in-flight GPU work"
                );
                if let Some(done) = oldest {
                    done.store(true, Ordering::Release);
                }
                drop(queue.poll());
            }

            let acquired = acquire_slot(&free_mask, 3);
            assert!(acquired.is_some(), "3-slot ring stalled");
            if let Some((_, lease)) = acquired {
                let installed_after = queue.current_submitted_seq();
                if let Some((old_seq, old_lease)) = current.replace((installed_after, lease)) {
                    drop(queue.retire_lease(old_seq, old_lease));
                }
            }

            let done = Arc::new(AtomicBool::new(false));
            in_flight.push_back(Arc::clone(&done));
            drop(queue.on_frame_submitted(FrameCompletion::Async(done)));

            // Complete frames older than 1 frame in flight (typical double/triple buffer).
            while in_flight.len() > 2 {
                if let Some(oldest) = in_flight.pop_front() {
                    oldest.store(true, Ordering::Release);
                }
            }
            drop(queue.poll());
        }

        // Stop presenting completely: remaining retired leases must still drain
        // once in-flight GPU fences complete, with zero additional presents.
        for done in in_flight.drain(..) {
            done.store(true, Ordering::Release);
        }
        drop(queue.poll());
        assert_eq!(free_mask.load(Ordering::Acquire).count_ones(), 2);

        // Unmount the final visible texture: drops immediately since frame already completed.
        if let Some((old_seq, old_lease)) = current.take() {
            drop(queue.retire_lease(old_seq, old_lease));
        }
        assert_eq!(free_mask.load(Ordering::Acquire), 0b111);
        assert!(!queue.has_pending());
    }

    #[test]
    fn replaced_before_sampling_drops_immediately() {
        let mut queue = RetirementQueue::default();
        let free_mask = Arc::new(AtomicUsize::new(0b11));

        let (_, lease_a) = acquire_slot(&free_mask, 2).unwrap_or_else(|| panic!("slot A"));
        let seq_a = queue.current_submitted_seq();
        assert_eq!(free_mask.load(Ordering::Acquire), 0b10);

        // Replace A before any GPU frame sampled it.
        drop(queue.retire_lease(seq_a, lease_a));
        assert_eq!(free_mask.load(Ordering::Acquire), 0b11);
        assert!(!queue.has_pending());
    }

    #[test]
    fn unmounted_texture_releases_on_gpu_completion_without_present() {
        let mut queue = RetirementQueue::default();
        let free_mask = Arc::new(AtomicUsize::new(0b1));

        let (_, lease) = acquire_slot(&free_mask, 1).unwrap_or_else(|| panic!("slot 0"));
        let installed_after = queue.current_submitted_seq();

        let frame_done = Arc::new(AtomicBool::new(false));
        drop(queue.on_frame_submitted(FrameCompletion::Async(Arc::clone(&frame_done))));

        // Unmount while the frame is still executing on GPU.
        drop(queue.retire_lease(installed_after, lease));
        assert_eq!(free_mask.load(Ordering::Acquire), 0);

        // No further present() occurs; GPU signals completion.
        frame_done.store(true, Ordering::Release);
        drop(queue.poll());
        assert_eq!(free_mask.load(Ordering::Acquire), 0b1);
        assert!(!queue.has_pending());
    }

    #[test]
    fn immediate_frame_does_not_bypass_earlier_in_flight_async_fence() {
        let mut queue = RetirementQueue::default();
        let free_mask = Arc::new(AtomicUsize::new(0b1));

        let (_, lease) = acquire_slot(&free_mask, 1).unwrap_or_else(|| panic!("slot 0"));
        let installed_after = queue.current_submitted_seq();

        let async_done = Arc::new(AtomicBool::new(false));
        drop(queue.on_frame_submitted(FrameCompletion::Async(Arc::clone(&async_done))));
        drop(queue.retire_lease(installed_after, lease));

        // Submit an immediate frame (no external textures) while frame 1 is still on GPU.
        drop(queue.on_frame_submitted(FrameCompletion::Immediate));
        assert_eq!(
            free_mask.load(Ordering::Acquire),
            0,
            "lease must not drop before earlier async GPU frame completes"
        );

        async_done.store(true, Ordering::Release);
        drop(queue.poll());
        assert_eq!(free_mask.load(Ordering::Acquire), 0b1);
        assert!(!queue.has_pending());
    }

    #[test]
    fn async_waiter_wakes_and_drains_on_background_completion() {
        let wake_state = Arc::new((Mutex::new(false), Condvar::new()));
        let wake_signal = Arc::clone(&wake_state);
        let mut queue = RetirementQueue::new(Some(Arc::new(move || {
            let (lock, cvar) = &*wake_signal;
            let mut woken = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *woken = true;
            cvar.notify_all();
        })));

        let free_mask = Arc::new(AtomicUsize::new(0b1));
        let (_, lease) = acquire_slot(&free_mask, 1).unwrap_or_else(|| panic!("slot 0"));
        let installed_after = queue.current_submitted_seq();

        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let gate_worker = Arc::clone(&gate);
        let flag = queue.schedule_wait(move || {
            let (lock, cvar) = &*gate_worker;
            let mut ready = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while !*ready {
                ready = cvar
                    .wait(ready)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        });
        drop(queue.on_frame_submitted(FrameCompletion::Async(flag)));
        drop(queue.retire_lease(installed_after, lease));
        assert_eq!(free_mask.load(Ordering::Acquire), 0);

        // Release the simulated GPU fence on the background thread.
        {
            let (lock, cvar) = &*gate;
            let mut ready = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *ready = true;
            cvar.notify_all();
        }

        let (lock, cvar) = &*wake_state;
        let woken = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (woken_guard, _) = cvar
            .wait_timeout_while(woken, Duration::from_secs(2), |w| !*w)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(*woken_guard, "wakeup callback was not invoked");
        drop(woken_guard);

        drop(queue.poll());
        assert_eq!(free_mask.load(Ordering::Acquire), 0b1);
        assert!(!queue.has_pending());
    }

    #[test]
    fn mark_all_completed_drains_pending_leases_on_shutdown() {
        let mut queue = RetirementQueue::default();
        let free_mask = Arc::new(AtomicUsize::new(0b1));

        let (_, lease) = acquire_slot(&free_mask, 1).unwrap_or_else(|| panic!("slot 0"));
        let installed_after = queue.current_submitted_seq();
        let frame_done = Arc::new(AtomicBool::new(false));
        drop(queue.on_frame_submitted(FrameCompletion::Async(frame_done)));
        drop(queue.retire_lease(installed_after, lease));
        assert_eq!(free_mask.load(Ordering::Acquire), 0);

        drop(queue.mark_all_completed());
        assert_eq!(free_mask.load(Ordering::Acquire), 0b1);
        assert!(!queue.has_pending());
    }

    #[test]
    fn hold_until_device_drain_blocks_leases_until_note_device_drained() {
        let mut queue = RetirementQueue::default();
        let free_mask = Arc::new(AtomicUsize::new(0b1));

        let (_, lease) = acquire_slot(&free_mask, 1).unwrap_or_else(|| panic!("slot 0"));
        let installed_after = queue.current_submitted_seq();

        drop(queue.on_frame_submitted(FrameCompletion::HoldUntilDeviceDrain));
        drop(queue.retire_lease(installed_after, lease));
        assert_eq!(free_mask.load(Ordering::Acquire), 0);

        // Even subsequent immediate frames and polls must not release the held lease.
        drop(queue.on_frame_submitted(FrameCompletion::Immediate));
        drop(queue.poll());
        assert_eq!(
            free_mask.load(Ordering::Acquire),
            0,
            "lease must stay held across poll() until device drain succeeds"
        );
        assert!(queue.has_pending());

        // Once a synchronous device drain succeeds, the next poll releases it.
        queue.note_device_drained();
        drop(queue.poll());
        assert_eq!(free_mask.load(Ordering::Acquire), 0b1);
        assert!(!queue.has_pending());
    }

    #[test]
    fn successful_sync_drain_releases_held_and_current_leases_immediately() {
        let mut queue = RetirementQueue::default();
        let free_mask = Arc::new(AtomicUsize::new(0b11));

        let (_, lease_a) = acquire_slot(&free_mask, 2).unwrap_or_else(|| panic!("slot 0"));
        let seq_a = queue.current_submitted_seq();
        drop(queue.on_frame_submitted(FrameCompletion::HoldUntilDeviceDrain));
        drop(queue.retire_lease(seq_a, lease_a));
        assert_eq!(free_mask.load(Ordering::Acquire), 0b10);

        let (_, lease_b) = acquire_slot(&free_mask, 2).unwrap_or_else(|| panic!("slot 1"));
        let seq_b = queue.current_submitted_seq();

        // Simulate CompletionPlan::RequiresGpuDrain when try_sync_idle() returns true:
        // note_device_drained() followed by FrameCompletion::Immediate.
        queue.note_device_drained();
        drop(queue.on_frame_submitted(FrameCompletion::Immediate));
        drop(queue.retire_lease(seq_b, lease_b));
        assert_eq!(free_mask.load(Ordering::Acquire), 0b11);
        assert!(!queue.has_pending());
    }

    #[test]
    fn mark_all_completed_releases_drain_blocked_leases_on_teardown() {
        let mut queue = RetirementQueue::default();
        let free_mask = Arc::new(AtomicUsize::new(0b1));

        let (_, lease) = acquire_slot(&free_mask, 1).unwrap_or_else(|| panic!("slot 0"));
        let installed_after = queue.current_submitted_seq();
        drop(queue.on_frame_submitted(FrameCompletion::HoldUntilDeviceDrain));
        drop(queue.retire_lease(installed_after, lease));
        assert_eq!(free_mask.load(Ordering::Acquire), 0);

        drop(queue.mark_all_completed());
        assert_eq!(free_mask.load(Ordering::Acquire), 0b1);
        assert!(!queue.has_pending());
    }
}

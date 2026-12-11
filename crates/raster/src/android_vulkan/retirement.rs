//! Non-blocking retirement queue for imported external GPU buffers.

use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, PoisonError},
    thread::JoinHandle,
    time::{Duration, Instant},
};

const POLL_INTERVAL: Duration = Duration::from_millis(8);
const SHUTDOWN_BUDGET: Duration = Duration::from_millis(500);
const SHUTDOWN_WAIT_SLICE: Duration = Duration::from_millis(5);

/// Guarantees a producer lease callback fires at most once across all paths.
pub(crate) struct LeaseOnce(Option<Box<dyn FnOnce() + Send + Sync>>);

impl LeaseOnce {
    pub fn new(lease: Box<dyn FnOnce() + Send + Sync>) -> Self {
        Self(Some(lease))
    }

    pub fn fire(&mut self) {
        if let Some(lease) = self.0.take() {
            lease();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FenceOutcome {
    Signaled,
    Pending,
    DeviceLost,
    Error,
}

pub(crate) trait DirectOps: Send + 'static {
    type Transfer: Send + 'static;

    fn submit_release(&self, gate: &Mutex<()>) -> Result<Self::Transfer, FenceOutcome>;
    fn poll_transfer(&self, transfer: &Self::Transfer) -> FenceOutcome;
    fn wait_transfer_bounded(&self, transfer: &Self::Transfer, timeout: Duration) -> FenceOutcome;
    fn destroy_transfer(&self, transfer: Self::Transfer);
}

pub(crate) trait ConvertedOps: Send + 'static {
    fn poll(&self) -> FenceOutcome;
    fn wait_bounded(&self, timeout: Duration) -> FenceOutcome;
    fn finish(self);
}

pub(crate) enum PendingRetirement<D: DirectOps, C: ConvertedOps> {
    /// `import()` acquire transfer remained in flight: once signaled, ownership is on
    /// the graphics queue and must transfer back (`ReleasePending`) before release.
    AcquirePending {
        direct: D,
        transfer: D::Transfer,
        lease: LeaseOnce,
    },
    /// HAL drop callback fired: image is unused by wgpu and awaits release submission.
    ReleaseStart { direct: D, lease: LeaseOnce },
    /// Release transfer submitted: poll until signaled or device lost, then free & fire lease.
    ReleasePending {
        direct: D,
        transfer: D::Transfer,
        lease: LeaseOnce,
    },
    /// YUV conversion frame submitted: poll until signaled or device lost, then free & fire lease.
    ConvertedPending { converted: C, lease: LeaseOnce },
}

impl<D: DirectOps, C: ConvertedOps> PendingRetirement<D, C> {
    pub fn step(self, gate: &Mutex<()>, wait_slice: Option<Duration>) -> Option<Self> {
        match self {
            Self::AcquirePending {
                direct,
                transfer,
                mut lease,
            } => {
                let outcome = match wait_slice {
                    Some(timeout) => direct.wait_transfer_bounded(&transfer, timeout),
                    None => direct.poll_transfer(&transfer),
                };
                match outcome {
                    FenceOutcome::Signaled => {
                        direct.destroy_transfer(transfer);
                        match direct.submit_release(gate) {
                            Ok(release_transfer) => Some(Self::ReleasePending {
                                direct,
                                transfer: release_transfer,
                                lease,
                            }),
                            Err(FenceOutcome::DeviceLost) => {
                                drop(direct);
                                lease.fire();
                                None
                            }
                            Err(_) => Some(Self::ReleaseStart { direct, lease }),
                        }
                    }
                    FenceOutcome::DeviceLost => {
                        direct.destroy_transfer(transfer);
                        drop(direct);
                        lease.fire();
                        None
                    }
                    FenceOutcome::Pending | FenceOutcome::Error => Some(Self::AcquirePending {
                        direct,
                        transfer,
                        lease,
                    }),
                }
            }
            Self::ReleaseStart { direct, mut lease } => match direct.submit_release(gate) {
                Ok(transfer) => Some(Self::ReleasePending {
                    direct,
                    transfer,
                    lease,
                }),
                Err(FenceOutcome::DeviceLost) => {
                    drop(direct);
                    lease.fire();
                    None
                }
                Err(_) => Some(Self::ReleaseStart { direct, lease }),
            },
            Self::ReleasePending {
                direct,
                transfer,
                mut lease,
            } => {
                let outcome = match wait_slice {
                    Some(timeout) => direct.wait_transfer_bounded(&transfer, timeout),
                    None => direct.poll_transfer(&transfer),
                };
                match outcome {
                    FenceOutcome::Signaled | FenceOutcome::DeviceLost => {
                        direct.destroy_transfer(transfer);
                        drop(direct);
                        lease.fire();
                        None
                    }
                    FenceOutcome::Pending | FenceOutcome::Error => Some(Self::ReleasePending {
                        direct,
                        transfer,
                        lease,
                    }),
                }
            }
            Self::ConvertedPending {
                converted,
                mut lease,
            } => {
                let outcome = match wait_slice {
                    Some(timeout) => converted.wait_bounded(timeout),
                    None => converted.poll(),
                };
                match outcome {
                    FenceOutcome::Signaled | FenceOutcome::DeviceLost => {
                        converted.finish();
                        lease.fire();
                        None
                    }
                    FenceOutcome::Pending | FenceOutcome::Error => {
                        Some(Self::ConvertedPending { converted, lease })
                    }
                }
            }
        }
    }
}

struct QueueState<D: DirectOps, C: ConvertedOps> {
    items: VecDeque<PendingRetirement<D, C>>,
    shutdown: bool,
    worker_exited: bool,
}

impl<D: DirectOps, C: ConvertedOps> Default for QueueState<D, C> {
    fn default() -> Self {
        Self {
            items: VecDeque::new(),
            shutdown: false,
            worker_exited: false,
        }
    }
}

struct WorkerGuard<D: DirectOps, C: ConvertedOps> {
    shared: Arc<(Mutex<QueueState<D, C>>, Condvar)>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl<D: DirectOps, C: ConvertedOps> Drop for WorkerGuard<D, C> {
    fn drop(&mut self) {
        {
            let mut state = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
            state.shutdown = true;
            self.shared.1.notify_all();
        }
        if let Some(handle) = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = handle.join();
        }
    }
}

pub(crate) struct RetirementManager<D: DirectOps, C: ConvertedOps> {
    gate: Arc<Mutex<()>>,
    shared: Arc<(Mutex<QueueState<D, C>>, Condvar)>,
    _worker: Arc<WorkerGuard<D, C>>,
}

impl<D: DirectOps, C: ConvertedOps> Clone for RetirementManager<D, C> {
    fn clone(&self) -> Self {
        Self {
            gate: Arc::clone(&self.gate),
            shared: Arc::clone(&self.shared),
            _worker: Arc::clone(&self._worker),
        }
    }
}

impl<D: DirectOps, C: ConvertedOps> RetirementManager<D, C> {
    pub fn spawn(gate: Arc<Mutex<()>>, name: &str) -> Option<Self> {
        let shared = Arc::new((Mutex::new(QueueState::<D, C>::default()), Condvar::new()));
        let loop_shared = Arc::clone(&shared);
        let loop_gate = Arc::clone(&gate);
        let handle = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                worker_loop(&loop_shared, &loop_gate, SHUTDOWN_BUDGET);
            })
            .ok()?;
        let worker = Arc::new(WorkerGuard {
            shared: Arc::clone(&shared),
            thread: Mutex::new(Some(handle)),
        });
        Some(Self {
            gate,
            shared,
            _worker: worker,
        })
    }

    pub fn enqueue(&self, item: PendingRetirement<D, C>) {
        let mut state = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state.worker_exited || state.shutdown {
            // Worker already stopped: attempt immediate non-blocking step and retain ownership
            // in `items` if still in flight so resources/leases are never leaked or UAF'd.
            drop(state);
            if let Some(remaining) = item.step(&self.gate, None) {
                let mut state = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
                state.items.push_back(remaining);
            }
            return;
        }
        state.items.push_back(item);
        self.shared.1.notify_all();
    }

    #[cfg(test)]
    fn pending_len(&self) -> usize {
        self.shared
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .len()
    }
}

fn drain_queue_once<D: DirectOps, C: ConvertedOps>(
    shared: &(Mutex<QueueState<D, C>>, Condvar),
    gate: &Mutex<()>,
    wait_slice: Option<Duration>,
) -> usize {
    let batch: Vec<_> = {
        let mut state = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.items.drain(..).collect()
    };
    let mut still_pending = Vec::new();
    for item in batch {
        if let Some(next) = item.step(gate, wait_slice) {
            still_pending.push(next);
        }
    }
    let remaining = still_pending.len();
    if remaining > 0 {
        let mut state = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Preserve FIFO priority for newly enqueued items behind pre-existing ones.
        for item in still_pending.into_iter().rev() {
            state.items.push_front(item);
        }
    }
    remaining
}

fn worker_loop<D: DirectOps, C: ConvertedOps>(
    shared: &(Mutex<QueueState<D, C>>, Condvar),
    gate: &Mutex<()>,
    shutdown_budget: Duration,
) {
    loop {
        let shutdown = {
            let mut state = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
            while state.items.is_empty() && !state.shutdown {
                state = shared.1.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
            if state.shutdown {
                true
            } else {
                drop(state);
                let remaining = drain_queue_once(shared, gate, None);
                if remaining > 0 {
                    let state = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
                    if !state.shutdown {
                        let _ = shared
                            .1
                            .wait_timeout(state, POLL_INTERVAL)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                }
                continue;
            }
        };
        if shutdown {
            let deadline = Instant::now() + shutdown_budget;
            while Instant::now() < deadline {
                if drain_queue_once(shared, gate, Some(SHUTDOWN_WAIT_SLICE)) == 0 {
                    break;
                }
            }
            let mut state = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
            state.worker_exited = true;
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Clone, Default)]
    struct MockControl {
        acquire_polls: Arc<Mutex<VecDeque<FenceOutcome>>>,
        release_submits: Arc<Mutex<VecDeque<Result<u64, FenceOutcome>>>>,
        release_polls: Arc<Mutex<VecDeque<FenceOutcome>>>,
        converted_polls: Arc<Mutex<VecDeque<FenceOutcome>>>,
        release_submitted_count: Arc<AtomicUsize>,
        destroyed_transfers: Arc<Mutex<Vec<u64>>>,
        direct_drops: Arc<AtomicUsize>,
        converted_finishes: Arc<AtomicUsize>,
    }

    struct MockDirect {
        id: u64,
        ctrl: MockControl,
    }

    impl Drop for MockDirect {
        fn drop(&mut self) {
            self.ctrl.direct_drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl DirectOps for MockDirect {
        type Transfer = u64;

        fn submit_release(&self, _gate: &Mutex<()>) -> Result<Self::Transfer, FenceOutcome> {
            self.ctrl
                .release_submitted_count
                .fetch_add(1, Ordering::SeqCst);
            self.ctrl
                .release_submits
                .lock()
                .expect("lock")
                .pop_front()
                .unwrap_or(Ok(self.id * 10 + 1))
        }

        fn poll_transfer(&self, transfer: &Self::Transfer) -> FenceOutcome {
            let queue = if *transfer % 10 == 0 {
                &self.ctrl.acquire_polls
            } else {
                &self.ctrl.release_polls
            };
            queue
                .lock()
                .expect("lock")
                .pop_front()
                .unwrap_or(FenceOutcome::Pending)
        }

        fn wait_transfer_bounded(
            &self,
            transfer: &Self::Transfer,
            _timeout: Duration,
        ) -> FenceOutcome {
            self.poll_transfer(transfer)
        }

        fn destroy_transfer(&self, transfer: Self::Transfer) {
            self.ctrl
                .destroyed_transfers
                .lock()
                .expect("lock")
                .push(transfer);
        }
    }

    struct MockConverted {
        ctrl: MockControl,
    }

    impl ConvertedOps for MockConverted {
        fn poll(&self) -> FenceOutcome {
            self.ctrl
                .converted_polls
                .lock()
                .expect("lock")
                .pop_front()
                .unwrap_or(FenceOutcome::Pending)
        }

        fn wait_bounded(&self, _timeout: Duration) -> FenceOutcome {
            self.poll()
        }

        fn finish(self) {
            self.ctrl.converted_finishes.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn make_lease(counter: &Arc<AtomicUsize>) -> LeaseOnce {
        let counter = Arc::clone(counter);
        LeaseOnce::new(Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }))
    }

    #[test]
    fn acquire_pending_transitions_to_release_pending_and_fires_lease_once() {
        let gate = Mutex::new(());
        let ctrl = MockControl::default();
        ctrl.acquire_polls.lock().expect("lock").extend([
            FenceOutcome::Pending, // VK_TIMEOUT
            FenceOutcome::Error,   // transient non-device-lost error
            FenceOutcome::Signaled,
        ]);
        ctrl.release_polls
            .lock()
            .expect("lock")
            .extend([FenceOutcome::Pending, FenceOutcome::Signaled]);
        let lease_count = Arc::new(AtomicUsize::new(0));

        let item = PendingRetirement::<MockDirect, MockConverted>::AcquirePending {
            direct: MockDirect {
                id: 1,
                ctrl: ctrl.clone(),
            },
            transfer: 10,
            lease: make_lease(&lease_count),
        };

        // Step 1: Pending (timeout) -> stays AcquirePending
        let item = item.step(&gate, None).expect("stays AcquirePending");
        assert!(matches!(item, PendingRetirement::AcquirePending { .. }));
        assert_eq!(lease_count.load(Ordering::SeqCst), 0);

        // Step 2: Transient error -> stays AcquirePending (no mem::forget!)
        let item = item.step(&gate, None).expect("stays AcquirePending");
        assert!(matches!(item, PendingRetirement::AcquirePending { .. }));

        // Step 3: Acquire signaled -> destroys acquire transfer, submits release, becomes ReleasePending
        let item = item
            .step(&gate, None)
            .expect("transitions to ReleasePending");
        assert!(matches!(item, PendingRetirement::ReleasePending { .. }));
        assert_eq!(ctrl.release_submitted_count.load(Ordering::SeqCst), 1);
        assert_eq!(*ctrl.destroyed_transfers.lock().expect("lock"), vec![10]);
        assert_eq!(lease_count.load(Ordering::SeqCst), 0);

        // Step 4: Release pending -> stays ReleasePending
        let item = item.step(&gate, None).expect("stays ReleasePending");
        assert!(matches!(item, PendingRetirement::ReleasePending { .. }));

        // Step 5: Release signaled -> destroys release transfer, drops direct, fires lease ONCE
        assert!(item.step(&gate, None).is_none());
        assert_eq!(
            *ctrl.destroyed_transfers.lock().expect("lock"),
            vec![10, 11]
        );
        assert_eq!(ctrl.direct_drops.load(Ordering::SeqCst), 1);
        assert_eq!(lease_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn head_of_line_pending_item_does_not_block_later_retirement_and_device_lost_cleans_up() {
        let gate = Arc::new(Mutex::new(()));
        let manager = RetirementManager::<MockDirect, MockConverted>::spawn(
            Arc::clone(&gate),
            "test-android-vulkan-retire",
        )
        .expect("spawn");

        let ctrl_stuck = MockControl::default();
        let lease_stuck = Arc::new(AtomicUsize::new(0));
        manager.enqueue(PendingRetirement::ReleasePending {
            direct: MockDirect {
                id: 1,
                ctrl: ctrl_stuck.clone(),
            },
            transfer: 11,
            lease: make_lease(&lease_stuck),
        });

        // Second item gets ERROR_DEVICE_LOST on ConvertedPending -> retires immediately despite item #1 pending!
        let ctrl_lost = MockControl::default();
        ctrl_lost
            .converted_polls
            .lock()
            .expect("lock")
            .push_back(FenceOutcome::DeviceLost);
        let lease_lost = Arc::new(AtomicUsize::new(0));
        manager.enqueue(PendingRetirement::ConvertedPending {
            converted: MockConverted {
                ctrl: ctrl_lost.clone(),
            },
            lease: make_lease(&lease_lost),
        });

        let deadline = Instant::now() + Duration::from_secs(1);
        while lease_lost.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(lease_lost.load(Ordering::SeqCst), 1);
        assert_eq!(ctrl_lost.converted_finishes.load(Ordering::SeqCst), 1);
        assert_eq!(lease_stuck.load(Ordering::SeqCst), 0);

        // Unblock item #1 before dropping manager (simulating shutdown drain).
        ctrl_stuck
            .release_polls
            .lock()
            .expect("lock")
            .push_back(FenceOutcome::Signaled);
        drop(manager);
        assert_eq!(lease_stuck.load(Ordering::SeqCst), 1);
        assert_eq!(ctrl_stuck.direct_drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn enqueue_after_worker_exit_and_shutdown_with_hung_fence_retain_ownership_safely() {
        let gate = Arc::new(Mutex::new(()));
        let shared = Arc::new((
            Mutex::new(QueueState::<MockDirect, MockConverted>::default()),
            Condvar::new(),
        ));
        let exited = Arc::new(AtomicBool::new(false));
        let exited_ref = Arc::clone(&exited);
        let loop_shared = Arc::clone(&shared);
        let loop_gate = Arc::clone(&gate);

        // Run worker with tiny shutdown budget and a permanently hung fence.
        let ctrl = MockControl::default();
        let lease_hung = Arc::new(AtomicUsize::new(0));
        {
            let mut state = shared.0.lock().expect("lock");
            state.items.push_back(PendingRetirement::ReleasePending {
                direct: MockDirect {
                    id: 2,
                    ctrl: ctrl.clone(),
                },
                transfer: 21,
                lease: make_lease(&lease_hung),
            });
            state.shutdown = true;
        }
        let handle = std::thread::spawn(move || {
            worker_loop(&loop_shared, &loop_gate, Duration::from_millis(20));
            exited_ref.store(true, Ordering::SeqCst);
        });
        handle.join().expect("worker join");
        assert!(exited.load(Ordering::SeqCst));
        // Hung fence must NOT be destroyed or lease fired while GPU may still read it.
        assert_eq!(ctrl.direct_drops.load(Ordering::SeqCst), 0);
        assert_eq!(lease_hung.load(Ordering::SeqCst), 0);
        assert_eq!(shared.0.lock().expect("lock").items.len(), 1);

        // Simulate late callback enqueueing after worker exited: ownership stays in queue cleanly.
        let manager = RetirementManager {
            gate: Arc::clone(&gate),
            shared: Arc::clone(&shared),
            _worker: Arc::new(WorkerGuard {
                shared: Arc::clone(&shared),
                thread: Mutex::new(None),
            }),
        };
        let lease_late = Arc::new(AtomicUsize::new(0));
        manager.enqueue(PendingRetirement::ReleaseStart {
            direct: MockDirect {
                id: 3,
                ctrl: {
                    let c = MockControl::default();
                    c.release_submits
                        .lock()
                        .expect("lock")
                        .push_back(Err(FenceOutcome::Error));
                    c
                },
            },
            lease: make_lease(&lease_late),
        });
        assert_eq!(manager.pending_len(), 2);
        assert_eq!(lease_late.load(Ordering::SeqCst), 0);
    }
}

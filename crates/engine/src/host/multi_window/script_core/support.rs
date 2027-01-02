//! Synchronization primitives, weak surface endpoints, and dynamic main-thread
//! runner support types for [`super::ScriptCore`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;

use embedder::plugin::{SurfacePluginEndpoint, WindowPluginAnchor};
use embedder::types::{PlatformSettings, WindowDisplay};
use embedder::{
    AttachmentGeneration, Lifecycle, Metrics, SurfaceId, Task, TaskHandle, TaskQueueId, TaskRunner,
};

use super::super::surface_core::SurfaceCore;
use crate::session::Session;

pub(in super::super) struct SurfaceSnapshot {
    pub(in super::super) metrics: Metrics,
    pub(in super::super) settings: PlatformSettings,
    pub(in super::super) display: WindowDisplay,
    pub(in super::super) lifecycle: Lifecycle,
    pub(in super::super) focused: bool,
    pub(in super::super) window_anchor: Arc<WindowPluginAnchor>,
    pub(in super::super) surface_endpoint: Arc<SurfacePluginEndpoint>,
    pub(in super::super) platform_runner: Option<Arc<dyn TaskRunner>>,
    pub(in super::super) supports_window_drag_regions: bool,
}

#[derive(Clone)]
pub(super) struct WeakSurfaceEndpoint {
    pub(super) surface_id: SurfaceId,
    pub(super) generation: AttachmentGeneration,
    pub(super) surface: Weak<SurfaceCore>,
}

/// Wrapper allowing a prepared `Session` to cross from `ui-boot` to `platform-ui`
/// during the controlled `SwitchableTaskRunner` handoff (no concurrent access).
pub(super) struct MigratedSession(pub(super) Box<dyn Session>);

#[expect(
    unsafe_code,
    reason = "Session has been quiesced via prepare_platform_handoff and extracted exclusively from ThreadBound on ui-boot before transfer to platform-ui"
)]
// SAFETY: `prepare_platform_handoff()` quiesces thread-affine JS state, `SwitchableTaskRunner::begin_migration()`
// buffers all subsequent work, and `ThreadBound::extract` ensures unique ownership across the single handoff.
unsafe impl Send for MigratedSession {}

pub(super) struct PendingHandoff {
    pub(super) session: Option<MigratedSession>,
    pub(super) target_platform: Arc<dyn TaskRunner>,
}

pub(super) struct SessionGuard<'a>(&'a AtomicBool);

impl<'a> SessionGuard<'a> {
    pub(super) fn try_enter(flag: &'a AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(flag))
    }
}

impl Drop for SessionGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(super) const DEFAULT_CLOSE_ACK_TIMEOUT: Duration = Duration::from_secs(2);

pub(super) struct CloseReceipt {
    completed: Mutex<bool>,
    cv: Condvar,
}

impl CloseReceipt {
    pub(super) fn new() -> Self {
        Self {
            completed: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    pub(super) fn signal(&self) {
        let mut done = self
            .completed
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *done = true;
        self.cv.notify_all();
    }

    pub(super) fn wait_timeout(&self, timeout: Duration) -> bool {
        let mut done = self
            .completed
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if *done {
            return true;
        }
        let deadline = std::time::Instant::now() + timeout;
        while !*done {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return *done;
            }
            let (next, result) = self
                .cv
                .wait_timeout(done, remaining)
                .unwrap_or_else(|error| error.into_inner());
            done = next;
            if result.timed_out() {
                return *done;
            }
        }
        true
    }
}

pub(super) struct SignalOnDrop(pub(super) Arc<CloseReceipt>);

impl Drop for SignalOnDrop {
    fn drop(&mut self) {
        self.0.signal();
    }
}

/// Dynamic main-thread [`TaskRunner`] facade bound to one [`super::ScriptCore`].
///
/// Routes plugin `spawn_main` / `RtExec::main_thread` tasks to the currently
/// attached window's `platform_runner`. When detached or when the window has no
/// `platform_runner`, rejects dispatch by returning `false` (never falling back
/// to the IO worker pool).
pub(super) struct DynamicMainRunner {
    id: TaskQueueId,
    slot: Mutex<Option<Arc<dyn TaskRunner>>>,
}

impl DynamicMainRunner {
    pub(super) fn new() -> Self {
        Self {
            id: TaskQueueId::new(),
            slot: Mutex::new(None),
        }
    }

    pub(super) fn set(&self, runner: Option<Arc<dyn TaskRunner>>) {
        *self.slot.lock().unwrap_or_else(|error| error.into_inner()) = runner;
    }

    fn current(&self) -> Option<Arc<dyn TaskRunner>> {
        self.slot
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl TaskRunner for DynamicMainRunner {
    fn post(&self, task: Task) -> bool {
        let Some(runner) = self.current() else {
            return false;
        };
        runner.post(task)
    }

    fn post_delayed(&self, delay: Duration, task: Task) -> TaskHandle {
        if let Some(runner) = self.current() {
            runner.post_delayed(delay, task)
        } else {
            let handle = TaskHandle::new();
            handle.cancel();
            handle
        }
    }

    fn runs_on_current_thread(&self) -> bool {
        self.current()
            .is_some_and(|runner| runner.runs_on_current_thread())
    }

    fn queue_id(&self) -> TaskQueueId {
        self.current().map_or(self.id, |runner| runner.queue_id())
    }
}

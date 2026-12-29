//! Verifies synchronous platform-UI input arming, multi-touch batching, re-entrancy
//! guards, active compositor interruption, and `ui-boot` -> `platform-ui` migration.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use crate::host::TaskRunner;
use crate::host::command::{Command, FrameToken};
use crate::host::queue::Inbox;
use crate::host::runtime::{Acks, Poster, boot, compositor_animation, lock};
use crate::input::{Phase, PointerEvent};
use crate::session::{FrameOutput, FrameTime, Metrics};

use super::{RecVsync, TestHarness};

#[test]
fn interactive_input_arms_vsync_synchronously_on_platform_ui_without_spurious_wakeup() {
    let platform = Arc::new(crate::host::ManualTaskRunner::default());
    let inbox = Arc::new(Inbox::new());
    let acks = Arc::new(Acks::new());
    let shell = Arc::new(boot::WindowRuntime {
        inbox: Arc::clone(&inbox),
        acks: Arc::clone(&acks),
        ui: crate::host::task_runner::ThreadBound::new(Arc::clone(&platform) as Arc<dyn TaskRunner>),
        remote_raster: Mutex::default(),
        handoff: None,
        owned_threads: None,
        worker_pool: Mutex::new(None),
        cancelled: Arc::new(AtomicBool::new(false)),
        ready: AtomicBool::new(true),
        queued: AtomicBool::new(false),
        draining: AtomicBool::new(false),
        exit: Mutex::new(None),
    });

    let mut harness = TestHarness::new();
    let vsync = Arc::clone(&harness.vsync);
    harness.runtime.inbox = Arc::clone(&inbox);
    harness.runtime.loop_state.queue_placement = "platform-ui";
    shell.ui.install(harness.runtime);
    let weak = Arc::downgrade(&shell);
    inbox.bind(Arc::new(move || {
        if let Some(shell) = weak.upgrade() {
            shell.schedule();
        }
    }));

    let poster = Poster::from_shell(Arc::clone(&inbox), &shell);
    assert_eq!(vsync.token_count(), 0);

    // Single interactive pointer move must arm vsync synchronously before `post` returns,
    // without queueing an empty follow-up task on the platform runner.
    poster.post(Command::Pointer(PointerEvent::new(
        Phase::Move,
        12.0,
        24.0,
        16.0,
    )));
    assert_eq!(
        vsync.token_count(),
        1,
        "pointer move on platform-ui must arm vsync synchronously in the same runloop turn"
    );
    assert!(
        !platform.run_next(),
        "synchronous inline drain must not schedule a spurious async wakeup task"
    );
    assert!(
        inbox.take_pending_input_ns().is_some(),
        "platform-entry input timestamp must be recorded for frame telemetry"
    );

    // Non-interactive commands (such as ReloadImage) still schedule asynchronously.
    poster.post(Command::ReloadImage("asset:icon.png".to_owned()));
    assert!(
        inbox.has_pending(),
        "non-interactive command remains queued for async turn"
    );
    assert!(platform.run_next(), "async drain task was scheduled");
    assert!(!inbox.has_pending());
}

#[test]
fn multi_touch_batch_drains_once_and_reentrant_input_avoids_double_borrow() {
    struct ReentrantBackSession {
        poster: Poster,
        back_calls: Arc<AtomicUsize>,
    }

    impl crate::session::Session for ReentrantBackSession {
        fn metrics(&mut self, _: &Metrics) {}
        fn pointer(&mut self, _: PointerEvent) {}
        fn back_gesture(&mut self, _: crate::session::BackGesture) -> bool {
            if self.back_calls.fetch_add(1, Ordering::AcqRel) == 0 {
                // Re-entrantly post a pointer move while `WindowRuntime::drain` holds `UiEngine`.
                self.poster.post(Command::Pointer(PointerEvent::new(
                    Phase::Move,
                    40.0,
                    50.0,
                    20.0,
                )));
            }
            true
        }
        fn frame(&mut self, _: FrameTime) -> FrameOutput {
            FrameOutput::unchanged()
        }
    }

    let platform = Arc::new(crate::host::ManualTaskRunner::default());
    let inbox = Arc::new(Inbox::new());
    let acks = Arc::new(Acks::new());
    let shell = Arc::new(boot::WindowRuntime {
        inbox: Arc::clone(&inbox),
        acks: Arc::clone(&acks),
        ui: crate::host::task_runner::ThreadBound::new(Arc::clone(&platform) as Arc<dyn TaskRunner>),
        remote_raster: Mutex::default(),
        handoff: None,
        owned_threads: None,
        worker_pool: Mutex::new(None),
        cancelled: Arc::new(AtomicBool::new(false)),
        ready: AtomicBool::new(true),
        queued: AtomicBool::new(false),
        draining: AtomicBool::new(false),
        exit: Mutex::new(None),
    });

    let poster = Poster::from_shell(Arc::clone(&inbox), &shell);
    let back_calls = Arc::new(AtomicUsize::new(0));
    let mut harness = TestHarness::new();
    let vsync = Arc::clone(&harness.vsync);
    harness.runtime.inbox = Arc::clone(&inbox);
    harness.runtime.loop_state.queue_placement = "platform-ui";
    harness.runtime.host.session = Some(Box::new(ReentrantBackSession {
        poster: poster.clone(),
        back_calls: Arc::clone(&back_calls),
    }));
    shell.ui.install(harness.runtime);
    let weak = Arc::downgrade(&shell);
    inbox.bind(Arc::new(move || {
        if let Some(shell) = weak.upgrade() {
            shell.schedule();
        }
    }));

    // Re-entrant post inside `back_gesture` must not double-borrow `UiEngine`, and the outer
    // `drain` loop must consume the re-entrant pointer event before returning.
    poster.post(Command::BackGesture(crate::session::BackGesture::Progress(
        0.25,
    )));
    assert_eq!(back_calls.load(Ordering::Acquire), 1);
    assert!(!inbox.has_pending());
    assert_eq!(vsync.token_count(), 1);

    // Multi-finger batch coalesces into the armed frame synchronously in one drain pass.
    poster.post_batch([
        Command::Pointer(PointerEvent::new(Phase::Down, 10.0, 10.0, 24.0)),
        Command::Pointer(PointerEvent::new(Phase::Move, 14.0, 12.0, 28.0)),
    ]);
    assert!(!inbox.has_pending());
    assert_eq!(
        vsync.token_count(),
        1,
        "already-armed token reused for batch"
    );
}

#[test]
fn synchronous_input_interrupts_compositor_mode_and_arms_ui_token_in_same_turn() {
    let platform = Arc::new(crate::host::ManualTaskRunner::default());
    let inbox = Arc::new(Inbox::new());
    let acks = Arc::new(Acks::new());
    let shell = Arc::new(boot::WindowRuntime {
        inbox: Arc::clone(&inbox),
        acks: Arc::clone(&acks),
        ui: crate::host::task_runner::ThreadBound::new(Arc::clone(&platform) as Arc<dyn TaskRunner>),
        remote_raster: Mutex::default(),
        handoff: None,
        owned_threads: None,
        worker_pool: Mutex::new(None),
        cancelled: Arc::new(AtomicBool::new(false)),
        ready: AtomicBool::new(true),
        queued: AtomicBool::new(false),
        draining: AtomicBool::new(false),
        exit: Mutex::new(None),
    });

    let mut harness = TestHarness::new();
    let vsync = Arc::clone(&harness.vsync);
    harness.runtime.inbox = Arc::clone(&inbox);
    harness.runtime.loop_state.queue_placement = "platform-ui";
    // Simulate active Raster CompositorMode holding a raster vsync token.
    let raster_tok = FrameToken((1 << 62) | 1);
    harness.runtime.loop_state.compositor.generation = Some(raster_tok.0);
    shell.ui.install(harness.runtime);
    let weak = Arc::downgrade(&shell);
    inbox.bind(Arc::new(move || {
        if let Some(shell) = weak.upgrade() {
            shell.schedule();
        }
    }));

    let poster = Poster::from_shell(Arc::clone(&inbox), &shell);
    poster.post(Command::Pointer(PointerEvent::new(
        Phase::Down,
        50.0,
        60.0,
        32.0,
    )));

    // Before `post` even returns, CompositorMode generation must be cleared and a fresh UI token armed.
    let comp_gen = shell
        .ui
        .with(|ui| ui.loop_state.compositor.generation)
        .unwrap();
    assert_eq!(
        comp_gen, None,
        "touch down must synchronously stop active CompositorMode"
    );
    assert_eq!(
        vsync.token_count(),
        1,
        "touch down must synchronously arm UI vsync after stopping CompositorMode"
    );
    let armed_tok = vsync.last_token().expect("armed UI token");
    assert!(
        !compositor_animation::CompositorMode::is_raster_token(armed_tok),
        "newly armed token must belong to UI FrameScheduler"
    );
}

#[test]
fn input_queues_async_during_ui_boot_and_switches_to_sync_after_platform_migration() {
    let boot_thread = crate::host::ThreadTaskRunner::start("test-sync-handoff").unwrap();
    let platform = Arc::new(crate::host::ManualTaskRunner::default());
    let switchable = Arc::new(crate::host::SwitchableTaskRunner::new(
        Arc::clone(&boot_thread) as Arc<dyn TaskRunner>,
    ));
    let inbox = Arc::new(Inbox::new());
    let acks = Arc::new(Acks::new());
    let handoff = boot::PlatformHandoff {
        ui: Arc::clone(&switchable),
        source: Arc::clone(&boot_thread),
        platform: Arc::clone(&platform) as Arc<dyn TaskRunner>,
        pending: Mutex::new(None),
    };
    let shell = Arc::new(boot::WindowRuntime {
        inbox: Arc::clone(&inbox),
        acks: Arc::clone(&acks),
        ui: crate::host::task_runner::ThreadBound::new(
            Arc::clone(&switchable) as Arc<dyn TaskRunner>
        ),
        remote_raster: Mutex::default(),
        handoff: Some(handoff),
        owned_threads: None,
        worker_pool: Mutex::new(None),
        cancelled: Arc::new(AtomicBool::new(false)),
        ready: AtomicBool::new(false),
        queued: AtomicBool::new(false),
        draining: AtomicBool::new(false),
        exit: Mutex::new(None),
    });

    let vsync_holder = Arc::new(Mutex::new(None::<Arc<RecVsync>>));
    let (ready_tx, ready_rx) = mpsc::channel();
    let shell_boot = Arc::clone(&shell);
    let vsync_slot = Arc::clone(&vsync_holder);
    assert!(boot_thread.post(Box::new(move || {
        let mut harness = TestHarness::new();
        *lock(&vsync_slot) = Some(Arc::clone(&harness.vsync));
        harness.runtime.inbox = Arc::clone(&shell_boot.inbox);
        harness.runtime.loop_state.queue_placement = "ui-boot";
        harness.runtime.loop_state.compositor.handoff_ready = true;
        shell_boot.ui.install(harness.runtime);
        shell_boot.ready.store(true, Ordering::Release);
        let weak = Arc::downgrade(&shell_boot);
        shell_boot.inbox.bind(Arc::new(move || {
            if let Some(shell) = weak.upgrade() {
                shell.schedule();
            }
        }));
        assert!(shell_boot.migrate());
        ready_tx.send(()).unwrap();
    })));
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let vsync = lock(&vsync_holder).clone().unwrap();

    // While migration is in flight (`finish_pending_handoff` has not run on `platform` yet),
    // posting on `platform` must safely fall back to queueing in `Inbox` without panicking.
    let poster = Poster::from_shell(Arc::clone(&inbox), &shell);
    poster.post(Command::Pointer(PointerEvent::new(
        Phase::Down,
        5.0,
        5.0,
        10.0,
    )));
    assert_eq!(vsync.token_count(), 0);

    // Run `finish_pending_handoff` and its scheduled drain on `platform`.
    while platform.run_next() {}
    let first_tok = vsync
        .last_token()
        .expect("queued boot touch armed after handoff");

    // Reset armed token so scheduler is idle again on `platform-ui`.
    shell.ui.with(|ui| {
        let _ = ui.loop_state.scheduler.cancel();
    });
    let count_before = vsync.token_count();
    let _ = first_tok;

    // Now on `platform-ui`, posting from `platform` arms vsync synchronously with zero `run_next()`.
    poster.post(Command::Pointer(PointerEvent::new(
        Phase::Move,
        15.0,
        15.0,
        18.0,
    )));
    assert_eq!(vsync.token_count(), count_before + 1);
    assert!(!platform.run_next());

    shell.ui.clear();
    boot_thread.shutdown_and_join().unwrap();
}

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
    let earliest_input_ns = shell
        .ui
        .with(|ui| ui.host.input.begin_frame().earliest_input_ns)
        .flatten();
    assert!(
        earliest_input_ns.is_some(),
        "platform-entry input timestamp must be carried into Input for frame telemetry"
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

#[test]
fn older_queued_frame_does_not_clear_timestamp_of_input_behind_it_in_inbox() {
    use crate::host::diagnostics::telemetry::ScheduleTiming;
    use crate::host::timing::{FrameListener, FrameTiming};

    struct RecordSchedules(Arc<Mutex<Vec<ScheduleTiming>>>);

    impl FrameListener for RecordSchedules {
        fn on_frame(&mut self, timing: &FrameTiming, _: &crate::session::FramePhases) {
            lock(&self.0).push(timing.schedule);
        }
    }

    struct VisualSession;

    impl crate::session::Session for VisualSession {
        fn metrics(&mut self, _: &Metrics) {}
        fn pointer(&mut self, _: PointerEvent) {}
        fn frame(&mut self, _: FrameTime) -> FrameOutput {
            let mut tree = crate::scene::LayerTree::empty();
            tree.epoch = 1;
            let mut output = FrameOutput::unchanged();
            output.layers = Some(Arc::new(tree));
            output.platform_views = Some(Arc::default());
            output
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

    let recorded = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestHarness::new();
    let vsync = Arc::clone(&harness.vsync);
    harness.open_dummy();
    harness.runtime.inbox = Arc::clone(&inbox);
    harness.runtime.loop_state.queue_placement = "platform-ui";
    harness.runtime.host.session = Some(Box::new(VisualSession));
    harness
        .runtime
        .host
        .diagnostics
        .listeners
        .push(Box::new(RecordSchedules(Arc::clone(&recorded))));
    // `open_dummy()` already armed an initial frame token before queueing Frame + subsequent Pointer.
    let first_token = vsync.last_token().expect("open_dummy armed initial frame");
    shell.ui.install(harness.runtime);

    // Queue an older Frame ahead of a newer Pointer directly in Inbox.
    assert!(inbox.post(Command::Frame {
        token: first_token,
        time: FrameTime::at(16.0),
    }));
    assert!(inbox.post(Command::Pointer(PointerEvent::new(
        Phase::Down,
        10.0,
        20.0,
        18.0,
    ))));

    // Drain both: Frame 1 runs before Pointer is dequeued, so Frame 1 has no input timestamp,
    // and Pointer arms Frame 2 with its own entry timestamp intact.
    shell.drain(64);
    {
        let schedules = lock(&recorded);
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].input_received_ns, None);
        assert_eq!(schedules[0].input_to_present_ms(), None);
    }

    let second_token = vsync.last_token().expect("pointer armed frame 2");
    assert!(inbox.post(Command::Frame {
        token: second_token,
        time: FrameTime::at(32.0),
    }));
    shell.drain(64);
    let schedules = lock(&recorded);
    assert_eq!(schedules.len(), 2);
    assert!(
        schedules[1].input_received_ns.is_some(),
        "input queued behind an older Frame must preserve its entry timestamp for the frame that delivers it"
    );
    assert!(schedules[1].present_succeeded);
    assert!(schedules[1].input_to_present_ms().is_some());
}

#[test]
fn standalone_back_gesture_pointer_exit_and_semantics_action_preserve_input_timestamps() {
    use crate::host::diagnostics::telemetry::ScheduleTiming;
    use crate::host::timing::{FrameListener, FrameTiming};

    struct RecordSchedules(Arc<Mutex<Vec<ScheduleTiming>>>);

    impl FrameListener for RecordSchedules {
        fn on_frame(&mut self, timing: &FrameTiming, _: &crate::session::FramePhases) {
            lock(&self.0).push(timing.schedule);
        }
    }

    struct VisualSession {
        epoch: u64,
    }

    impl crate::session::Session for VisualSession {
        fn metrics(&mut self, _: &Metrics) {}
        fn pointer(&mut self, _: PointerEvent) {}
        fn back_gesture(&mut self, _: crate::session::BackGesture) -> bool {
            true
        }
        fn pointer_exit(&mut self, _: PointerEvent) {}
        fn semantics_action(&mut self, _: crate::semantics::SemanticsAction) {}
        fn frame(&mut self, _: FrameTime) -> FrameOutput {
            self.epoch += 1;
            let mut tree = crate::scene::LayerTree::empty();
            tree.epoch = self.epoch;
            let mut output = FrameOutput::unchanged();
            output.layers = Some(Arc::new(tree));
            output.platform_views = Some(Arc::default());
            output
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

    let recorded = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestHarness::new();
    let vsync = Arc::clone(&harness.vsync);
    harness.open_dummy();
    harness.runtime.inbox = Arc::clone(&inbox);
    harness.runtime.loop_state.queue_placement = "platform-ui";
    harness.runtime.host.session = Some(Box::new(VisualSession { epoch: 0 }));
    harness
        .runtime
        .host
        .diagnostics
        .listeners
        .push(Box::new(RecordSchedules(Arc::clone(&recorded))));
    shell.ui.install(harness.runtime);
    let poster = Poster::from_shell(Arc::clone(&inbox), &shell);

    let commands = [
        Command::BackGesture(crate::session::BackGesture::Progress(0.4)),
        Command::PointerExit(PointerEvent::new(Phase::Move, -1.0, -1.0, 40.0)),
        Command::SemanticsAction(crate::semantics::SemanticsAction::Activate(
            crate::semantics::SemanticsId(7),
        )),
    ];
    for (idx, cmd) in commands.into_iter().enumerate() {
        poster.post(cmd);
        let tok = vsync.last_token().expect("standalone command armed vsync");
        assert!(inbox.post(Command::Frame {
            token: tok,
            time: FrameTime::at((idx as f64 + 1.0) * 16.0),
        }));
        shell.drain(64);
    }

    let schedules = lock(&recorded);
    assert_eq!(schedules.len(), 3);
    for (idx, schedule) in schedules.iter().enumerate() {
        assert!(
            schedule.input_received_ns.is_some(),
            "standalone command #{idx} must retain its input_received_ns"
        );
        assert!(
            schedule.input_to_present_ms().is_some(),
            "standalone command #{idx} must report input_to_present_ms on presentation"
        );
    }
}

#[test]
fn failed_presentation_excludes_input_to_present_and_preserves_timestamp_for_retry() {
    use crate::host::diagnostics::telemetry::ScheduleTiming;
    use crate::host::timing::{FrameListener, FrameTiming};
    use crate::host::{NativePtr, Presented, Surface};

    struct RecordSchedules(Arc<Mutex<Vec<ScheduleTiming>>>);

    impl FrameListener for RecordSchedules {
        fn on_frame(&mut self, timing: &FrameTiming, _: &crate::session::FramePhases) {
            lock(&self.0).push(timing.schedule);
        }
    }

    struct FlakySurface {
        outcomes: Arc<Mutex<std::collections::VecDeque<Result<Presented, crate::raster::Status>>>>,
    }

    impl Surface for FlakySurface {
        fn present(
            &mut self,
            _: &mut dyn embedder::RasterBackendHost,
            _: crate::raster::PixelSize,
        ) -> Result<Presented, crate::raster::Status> {
            lock(&self.outcomes)
                .pop_front()
                .unwrap_or(Ok(Presented::Continue))
        }
    }

    struct VisualSession {
        epoch: u64,
    }

    impl crate::session::Session for VisualSession {
        fn metrics(&mut self, _: &Metrics) {}
        fn pointer(&mut self, _: PointerEvent) {}
        fn frame(&mut self, _: FrameTime) -> FrameOutput {
            self.epoch += 1;
            let mut tree = crate::scene::LayerTree::empty();
            tree.epoch = self.epoch;
            let mut output = FrameOutput::unchanged();
            output.layers = Some(Arc::new(tree));
            output.platform_views = Some(Arc::default());
            output
        }
    }

    let outcomes = Arc::new(Mutex::new(std::collections::VecDeque::from([
        Err(crate::raster::Status::ResourcesPending),
        Ok(Presented::Continue),
    ])));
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

    let recorded = Arc::new(Mutex::new(Vec::new()));
    let mut harness = TestHarness::new();
    let vsync = Arc::clone(&harness.vsync);
    let clock = Arc::clone(&harness.wake_runner);
    let surface_outcomes = Arc::clone(&outcomes);
    let graphics = harness.runtime.graphics.local();
    graphics.set_clock(Arc::clone(&clock) as Arc<dyn TaskRunner>);
    graphics.set_open_surface(Box::new(move |_target, _raster| {
        Ok(Box::new(FlakySurface {
            outcomes: Arc::clone(&surface_outcomes),
        }) as Box<dyn Surface>)
    }));
    let surface_id = crate::host::command::SurfaceId::fresh();
    assert!(!harness.command(Command::SurfaceReady(
        crate::host::command::SurfaceTarget::new(
            surface_id,
            NativePtr(std::ptr::null_mut()),
            Metrics::new(360.0, 640.0, 2.0),
        ),
    )));
    // Clear the surface-open vsync token so `poster.post(Pointer)` arms `first_tok` cleanly.
    harness.runtime.cancel_vsync();
    harness.runtime.inbox = Arc::clone(&inbox);
    harness.runtime.loop_state.queue_placement = "platform-ui";
    harness.runtime.host.session = Some(Box::new(VisualSession { epoch: 0 }));
    harness
        .runtime
        .host
        .diagnostics
        .listeners
        .push(Box::new(RecordSchedules(Arc::clone(&recorded))));
    shell.ui.install(harness.runtime);
    let poster = Poster::from_shell(Arc::clone(&inbox), &shell);

    // Deliver touch input and drive the first frame (which fails with ResourcesPending).
    poster.post(Command::Pointer(PointerEvent::new(
        Phase::Down,
        24.0,
        36.0,
        10.0,
    )));
    let first_tok = vsync.last_token().expect("input armed frame 1");
    assert!(inbox.post(Command::Frame {
        token: first_tok,
        time: FrameTime::at(16.0),
    }));
    shell.drain(64);

    let first_ts = {
        let schedules = lock(&recorded);
        assert_eq!(schedules.len(), 1);
        assert!(schedules[0].input_received_ns.is_some());
        assert!(!schedules[0].present_succeeded);
        assert_eq!(
            schedules[0].input_to_present_ms(),
            None,
            "failed presentation must not report input_to_present_ms"
        );
        schedules[0].input_received_ns.unwrap()
    };

    // Advance clock past ResourcesPending retry delay and past the last vsync interval,
    // then trigger the retry frame via Wake.
    clock.advance(Duration::from_millis(64));
    assert!(inbox.post(Command::Wake));
    shell.drain(64);

    let schedules = lock(&recorded);
    assert_eq!(schedules.len(), 2);
    assert_eq!(
        schedules[1].input_received_ns,
        Some(first_ts),
        "presentation retry must preserve the original input timestamp"
    );
    assert!(schedules[1].present_succeeded);
    assert!(schedules[1].input_to_present_ms().is_some());
}

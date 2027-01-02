use super::*;

#[test]
fn single_window_two_surfaces_arbitrate_focus_back_insets_and_share_raster() {
    let loader = Arc::new(FakeLoader::new());
    let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
    let runtime = factory
        .create_runtime(RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::MainInteractive,
            eviction_policy: ScriptEvictionPolicy::Never,
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("create runtime");

    let vsync = Arc::new(TestVsync::default());
    let callbacks = Arc::new(RecordingCallbacks::new());
    let window = runtime
        .create_window(test_window_spec(
            Arc::clone(&vsync) as Arc<dyn Vsync>,
            WindowSpaceInsets {
                width: 400.0,
                height: 800.0,
                device_pixel_ratio: 2.0,
                padding: Insets {
                    left: 0.0,
                    top: 44.0,
                    right: 0.0,
                    bottom: 34.0,
                },
                ..WindowSpaceInsets::default()
            },
            Arc::clone(&callbacks) as Arc<dyn WindowCallbacks>,
        ))
        .expect("create window");

    let opens = Arc::new(AtomicUsize::new(0));
    let presents = Arc::new(AtomicUsize::new(0));
    let closes = Arc::new(AtomicUsize::new(0));
    let top_surface = window
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 300.0,
            },
            Arc::clone(&opens),
            Arc::clone(&presents),
            Arc::clone(&closes),
            None,
        ))
        .expect("top surface");
    let bottom_surface = window
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 300.0,
                w: 400.0,
                h: 500.0,
            },
            Arc::clone(&opens),
            Arc::clone(&presents),
            Arc::clone(&closes),
            None,
        ))
        .expect("bottom surface");

    assert_eq!(window.surface_count(), 2);
    assert_eq!(top_surface.current_metrics().padding.top, 44.0);
    assert_eq!(top_surface.current_metrics().padding.bottom, 0.0);
    assert_eq!(bottom_surface.current_metrics().padding.top, 0.0);
    assert_eq!(bottom_surface.current_metrics().padding.bottom, 34.0);

    assert_eq!(window.focused_surface(), Some(top_surface.id()));
    top_surface.set_back_enabled(true);
    bottom_surface.set_back_enabled(true);
    assert!(callbacks.back_enabled.load(Ordering::Acquire));

    bottom_surface.request_focus();
    assert_eq!(window.focused_surface(), Some(bottom_surface.id()));

    let native_id = SurfaceId::fresh();
    top_surface.native_surface_ready(SurfaceTarget::new(
        native_id,
        NativePtr(std::ptr::null_mut()),
        top_surface.current_metrics(),
    ));
    wait_until(|| opens.load(Ordering::Acquire) == 1);
    let wait = top_surface.begin_destroy_native_surface(native_id);
    wait.wait(native_id);
    assert_eq!(closes.load(Ordering::Relaxed), 1);

    let racing_id = SurfaceId::fresh();
    top_surface.native_surface_ready(SurfaceTarget::new(
        racing_id,
        NativePtr(std::ptr::null_mut()),
        top_surface.current_metrics(),
    ));
    top_surface
        .begin_destroy_native_surface(racing_id)
        .wait(racing_id);
    assert_eq!(
        opens.load(Ordering::Acquire),
        closes.load(Ordering::Acquire)
    );

    runtime.close_and_join().expect("clean shutdown");
    assert_eq!(runtime.window_count(), 0);
    assert_eq!(runtime.script_count(), 0);
}

#[test]
fn script_context_prepares_off_window_migrates_across_windows_and_evicts_with_tiered_snapshots() {
    let loader = Arc::new(FakeLoader::new());
    let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
    let runtime = factory
        .create_runtime(RuntimeSpec {
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("create runtime");

    // 1. Pre-warm off-window; window-bound plugin calls return deterministic HostDetached.
    let script = runtime
        .create_script_context(test_script_spec("prewarm.js"))
        .expect("create script");
    assert_eq!(script.state(), ScriptState::Created);
    prepare_sync(&script).expect("prepare ok");
    assert_eq!(script.state(), ScriptState::Ready);
    let stats = loader.last_stats();

    let script_core = script
        .as_any()
        .downcast_ref::<ScriptCore>()
        .expect("ScriptCore");
    let ch = script_core.plugin_scope().native_channel();
    {
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut fut = std::pin::pin!(ch.request("@impasto/permissions/check", "{}"));
        assert_eq!(
            fut.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Err(ChannelError::HostDetached))
        );
    }

    // 2. Create two windows with distinct WindowScope NativeChannels.
    let make_window_channel = |tag: &'static str| {
        Arc::new_cyclic(|weak: &std::sync::Weak<NativeChannel>| {
            let weak = std::sync::Weak::clone(weak);
            NativeChannel::new(move |id, _, _| {
                weak.upgrade()
                    .unwrap()
                    .complete(id, Ok(Some(format!("\"{tag}\""))))
            })
        })
    };
    let win1_ch = make_window_channel("window-1");
    let win2_ch = make_window_channel("window-2");

    let vsync1 = Arc::new(TestVsync::default());
    let mut w1_spec = test_window_spec(
        Arc::clone(&vsync1) as Arc<dyn Vsync>,
        WindowSpaceInsets {
            width: 320.0,
            height: 600.0,
            device_pixel_ratio: 2.0,
            ..WindowSpaceInsets::default()
        },
        Arc::new(RecordingCallbacks::new()),
    );
    w1_spec.native_channel = Some((*win1_ch).clone());
    let win1 = runtime.create_window(w1_spec).expect("win1");

    let vsync2 = Arc::new(TestVsync::default());
    let mut w2_spec = test_window_spec(
        Arc::clone(&vsync2) as Arc<dyn Vsync>,
        WindowSpaceInsets {
            width: 720.0,
            height: 900.0,
            device_pixel_ratio: 2.0,
            ..WindowSpaceInsets::default()
        },
        Arc::new(RecordingCallbacks::new()),
    );
    w2_spec.native_channel = Some((*win2_ch).clone());
    let win2 = runtime.create_window(w2_spec).expect("win2");

    let opens = Arc::new(AtomicUsize::new(0));
    let presents = Arc::new(AtomicUsize::new(0));
    let closes = Arc::new(AtomicUsize::new(0));
    let surf1 = win1
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 320.0,
                h: 600.0,
            },
            Arc::clone(&opens),
            Arc::clone(&presents),
            Arc::clone(&closes),
            None,
        ))
        .expect("surf1");
    let saved = "1\n{\"route\":\"/detail\"}";
    let surf2 = win2
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 720.0,
                h: 900.0,
            },
            Arc::clone(&opens),
            Arc::clone(&presents),
            Arc::clone(&closes),
            Some(saved.to_owned()),
        ))
        .expect("surf2");

    // Attach to Window 1 -> plugin calls route to Window 1.
    let gen1 = surf1
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach surf1");
    assert_eq!(script.attached_surface(), Some((surf1.id(), gen1)));
    {
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut fut = std::pin::pin!(ch.request("@impasto/share/open", "{}"));
        assert_eq!(
            fut.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Ok(Some("\"window-1\"".to_owned())))
        );
    }

    // Present frame on surf1.
    open_test_surface(&surf1, &vsync1);
    assert!(vsync1.tick(16.0));
    wait_until(|| stats.frames.load(Ordering::Relaxed) >= 1);

    // 3. Migrate to Window 2 -> plugin calls seamlessly route to Window 2!
    let detached = surf1.detach_script(true).expect("detached");
    assert_eq!(detached.state(), ScriptState::Detached);
    assert!(!stats.dropped.load(Ordering::Acquire));

    let gen2 = surf2
        .attach_script(detached, AttachScriptOptions::default())
        .expect("attach surf2");
    assert_eq!(script.attached_surface(), Some((surf2.id(), gen2)));
    {
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut fut = std::pin::pin!(ch.request("@impasto/share/open", "{}"));
        assert_eq!(
            fut.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Ok(Some("\"window-2\"".to_owned())))
        );
    }

    // Present on surf2 so its RasterFrame is populated before eviction.
    open_test_surface(&surf2, &vsync2);
    assert!(vsync2.tick(32.0));
    wait_until(|| {
        stats.frames.load(Ordering::Relaxed) >= 2 && presents.load(Ordering::Relaxed) >= 2
    });

    // 4. Explicit evictScript(keep_snapshot = true): latches Tier 1 GPU snapshot,
    // preserves SurfaceStateStore, cancels ScriptScope token, destroys Session!
    let report = surf2.evict_script(true);
    assert_eq!(report.evicted_script, Some(script.id()));
    assert!(report.kept_snapshot);
    assert_eq!(script.state(), ScriptState::Disposed);
    assert!(stats.dropped.load(Ordering::Acquire));
    assert!(script_core.plugin_scope().cancel_token().is_cancelled());
    assert_eq!(surf2.export_state().as_deref(), Some(saved));
    assert_eq!(surf2.snapshot_tier(), SnapshotTierKind::GpuImage);

    // 5. Tiered trim_memory demotes SnapshotBuffer: Moderate keeps Tier 1,
    // Background demotes to Tier 2 (0.5x bitmap), Critical demotes to Tier 3 (BackdropOnly).
    runtime.trim_memory(MemoryPressureLevel::Moderate);
    assert_eq!(surf2.snapshot_tier(), SnapshotTierKind::GpuImage);

    runtime.trim_memory(MemoryPressureLevel::Background);
    assert_eq!(surf2.snapshot_tier(), SnapshotTierKind::Bitmap05x);

    runtime.trim_memory(MemoryPressureLevel::Critical);
    assert_eq!(surf2.snapshot_tier(), SnapshotTierKind::BackdropOnly);

    // 6. Re-attach a new script emitting an empty first frame -> snapshot stays active;
    // once a non-empty LayerTree commits, snapshot is atomically replaced (SnapshotTierKind::None)!
    let replacement = runtime
        .create_script_context(test_script_spec("recovery.js"))
        .expect("replacement script");
    prepare_sync(&replacement).expect("prepare replacement");
    let repl_stats = loader.last_stats();
    repl_stats.emit_empty_frames.store(true, Ordering::Release);

    let _gen3 = surf2
        .attach_script(Arc::clone(&replacement), AttachScriptOptions::default())
        .expect("attach replacement");
    assert!(vsync2.tick(48.0));
    wait_until(|| repl_stats.frames.load(Ordering::Relaxed) >= 1);
    assert_eq!(surf2.snapshot_tier(), SnapshotTierKind::BackdropOnly);

    // Now emit a real non-empty LayerTree -> atomic swap clears snapshot!
    repl_stats.emit_empty_frames.store(false, Ordering::Release);
    surf2.post_command(PlatformCommand::Invalidate);
    let mut now_ms = 64.0;
    wait_until(|| {
        if vsync2.tick(now_ms) {
            now_ms += 16.0;
        }
        surf2.snapshot_tier() == SnapshotTierKind::None
    });

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn main_interactive_hands_off_from_ui_boot_to_platform_runner_after_first_frame() {
    let loader = Arc::new(FakeLoader::new());
    let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
    let runtime = factory
        .create_runtime(RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::MainInteractive,
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("create runtime");

    let platform_runner = Arc::new(ManualTaskRunner::default());
    let vsync = Arc::new(TestVsync::default());
    let mut win_spec = test_window_spec(
        Arc::clone(&vsync) as Arc<dyn Vsync>,
        WindowSpaceInsets {
            width: 400.0,
            height: 600.0,
            device_pixel_ratio: 2.0,
            ..WindowSpaceInsets::default()
        },
        Arc::new(RecordingCallbacks::new()),
    );
    win_spec.platform_runner = Some(Arc::clone(&platform_runner) as Arc<dyn TaskRunner>);
    let window = runtime.create_window(win_spec).expect("window");

    let surface = window
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 600.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surface");

    let script = runtime
        .create_script_context(test_script_spec("handoff.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let stats = loader.last_stats();
    assert!(!script.is_running_on_platform_ui());

    let _ = surface
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach");
    open_test_surface(&surface, &vsync);
    assert!(vsync.tick(16.0));
    wait_until(|| stats.handoff_prepared.load(Ordering::Acquire));

    // Drain platform_runner on the test thread -> completes handoff to platform-ui!
    while platform_runner.run_next() {}
    assert!(stats.handoff_finished.load(Ordering::Acquire));
    assert!(script.is_running_on_platform_ui());

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn lru_eviction_policy_evicts_oldest_background_script_under_critical_pressure() {
    let loader = Arc::new(FakeLoader::new());
    let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
    let runtime = factory
        .create_runtime(RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(2).expect("non-zero"),
            },
            eviction_policy: ScriptEvictionPolicy::Lru {
                max_background_contexts: 1,
            },
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("create runtime");

    let s1 = runtime
        .create_script_context(test_script_spec("bg1.js"))
        .expect("s1");
    prepare_sync(&s1).expect("prepare s1");
    let s1_stats = loader.last_stats();

    let s2 = runtime
        .create_script_context(test_script_spec("bg2.js"))
        .expect("s2");
    prepare_sync(&s2).expect("prepare s2");
    let s2_stats = loader.last_stats();

    // Critical pressure under Lru { max_background_contexts: 1 } evicts oldest background s1, spares s2.
    runtime.trim_memory(MemoryPressureLevel::Critical);
    assert_eq!(s1.state(), ScriptState::Disposed);
    assert!(s1_stats.dropped.load(Ordering::Acquire));
    assert_eq!(s2.state(), ScriptState::Ready);
    assert!(!s2_stats.dropped.load(Ordering::Acquire));

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn ffi_error_panic_isolation_and_multi_runtime_isolation() {
    let mut loader_raw = FakeLoader::new();
    loader_raw.fail_on_name = Some("fail.js".to_owned());
    loader_raw.panic_on_name = Some("panic.js".to_owned());
    let loader = Arc::new(loader_raw);
    let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);

    let rt_a = factory
        .create_runtime(RuntimeSpec {
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("rt_a");
    let rt_b = factory
        .create_runtime(RuntimeSpec {
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("rt_b");
    assert_ne!(rt_a.id(), rt_b.id());

    // Error propagation in prepare() -> ScriptState::Failed.
    let failing = rt_a
        .create_script_context(test_script_spec("fail.js"))
        .expect("failing");
    assert!(matches!(
        prepare_sync(&failing),
        Err(BootError::Session(SessionError::Runtime))
    ));
    assert_eq!(failing.state(), ScriptState::Failed);

    // Panic isolation in prepare() -> BootError::Panicked without poisoning lane for sibling scripts!
    let panicking = rt_a
        .create_script_context(test_script_spec("panic.js"))
        .expect("panicking");
    assert!(matches!(prepare_sync(&panicking), Err(BootError::Panicked)));
    assert_eq!(panicking.state(), ScriptState::Failed);

    // Sibling script in rt_a & rt_b continues cleanly.
    let healthy = rt_b
        .create_script_context(test_script_spec("healthy.js"))
        .expect("healthy");
    prepare_sync(&healthy).expect("healthy prepare ok");
    assert_eq!(healthy.state(), ScriptState::Ready);

    rt_a.close_and_join().expect("close rt_a");
    // Closing rt_a must not disturb rt_b.
    assert_eq!(healthy.state(), ScriptState::Ready);
    rt_b.close_and_join().expect("close rt_b");
}

#[test]
fn detach_and_reattach_while_frame_in_flight_allows_new_script_to_render() {
    let loader = Arc::new(FakeLoader::new());
    let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
    let runtime = factory
        .create_runtime(RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(2).expect("non-zero"),
            },
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("create runtime");

    let vsync = Arc::new(TestVsync::default());
    let window = runtime
        .create_window(test_window_spec(
            Arc::clone(&vsync) as Arc<dyn Vsync>,
            WindowSpaceInsets {
                width: 400.0,
                height: 600.0,
                device_pixel_ratio: 1.0,
                ..WindowSpaceInsets::default()
            },
            Arc::new(RecordingCallbacks::new()),
        ))
        .expect("window");
    let surface = window
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 600.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surface");

    let script_a = runtime
        .create_script_context(test_script_spec("a.js"))
        .expect("a");
    let script_b = runtime
        .create_script_context(test_script_spec("b.js"))
        .expect("b");
    prepare_sync(&script_a).expect("prepare a");
    prepare_sync(&script_b).expect("prepare b");
    let stats_b = loader.last_stats();

    let _ = surface
        .attach_script(Arc::clone(&script_a), AttachScriptOptions::default())
        .expect("attach a");
    open_test_surface(&surface, &vsync);
    // Accept vsync so FrameScheduler enters in_flight, then immediately detach before A completes.
    assert!(vsync.tick(16.0));
    let detached = surface.detach_script(false).expect("detached a");
    assert_eq!(detached.id(), script_a.id());
    assert_eq!(script_a.state(), ScriptState::Detached);

    // Rebinding B must immediately arm vsync and render without getting wedged in busy=true.
    let _ = surface
        .attach_script(Arc::clone(&script_b), AttachScriptOptions::default())
        .expect("attach b");
    assert!(vsync.is_armed(), "new script must arm vsync immediately");
    assert!(vsync.tick(32.0));
    wait_until(|| stats_b.frames.load(Ordering::Acquire) >= 1);

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn close_on_platform_thread_during_handoff_does_not_deadlock() {
    let loader = Arc::new(FakeLoader::new());
    let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
    let runtime = factory
        .create_runtime(RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::MainInteractive,
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("create runtime");

    let platform_runner = Arc::new(ManualTaskRunner::default());
    let vsync = Arc::new(TestVsync::default());
    let mut win_spec = test_window_spec(
        Arc::clone(&vsync) as Arc<dyn Vsync>,
        WindowSpaceInsets {
            width: 400.0,
            height: 600.0,
            device_pixel_ratio: 2.0,
            ..WindowSpaceInsets::default()
        },
        Arc::new(RecordingCallbacks::new()),
    );
    win_spec.platform_runner = Some(Arc::clone(&platform_runner) as Arc<dyn TaskRunner>);
    let window = runtime.create_window(win_spec).expect("window");
    let surface = window
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 600.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surface");

    let script = runtime
        .create_script_context(test_script_spec("mid_handoff_close.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let stats = loader.last_stats();

    let _ = surface
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach");
    open_test_surface(&surface, &vsync);
    assert!(vsync.tick(16.0));
    // Wait until ui-boot has called begin_migration() and posted finish_pending_handoff
    // onto platform_runner, WITHOUT draining platform_runner yet.
    wait_until(|| stats.handoff_prepared.load(Ordering::Acquire));

    // Closing on the platform/main thread while migration is pending must NOT deadlock.
    script.close();
    assert_eq!(script.state(), ScriptState::Disposed);
    assert!(stats.handoff_finished.load(Ordering::Acquire));
    assert!(stats.dropped.load(Ordering::Acquire));
    assert_eq!(runtime.script_count(), 0);

    // Draining any stale posted handoff closure afterwards is a clean no-op.
    while platform_runner.run_next() {}
    runtime.close_and_join().expect("shutdown");
}

#[test]
fn failed_attach_replacement_preserves_existing_script_and_restoration() {
    let loader = Arc::new(FakeLoader::new());
    let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
    let runtime = factory
        .create_runtime(RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(2).expect("non-zero"),
            },
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("create runtime");

    let vsync = Arc::new(TestVsync::default());
    let window = runtime
        .create_window(test_window_spec(
            Arc::clone(&vsync) as Arc<dyn Vsync>,
            WindowSpaceInsets {
                width: 400.0,
                height: 600.0,
                device_pixel_ratio: 1.0,
                ..WindowSpaceInsets::default()
            },
            Arc::new(RecordingCallbacks::new()),
        ))
        .expect("window");
    let surf_a = window
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 600.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Some("1\n{\"route\":\"/saved-a\"}".to_owned()),
        ))
        .expect("surf_a");
    let surf_b = window
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 600.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surf_b");

    let script_a = runtime
        .create_script_context(test_script_spec("a.js"))
        .expect("a");
    prepare_sync(&script_a).expect("prepare a");
    let stats_a = loader.last_stats();

    let script_b = runtime
        .create_script_context(test_script_spec("b.js"))
        .expect("b");
    prepare_sync(&script_b).expect("prepare b");

    let gen_a = surf_a
        .attach_script(Arc::clone(&script_a), AttachScriptOptions::default())
        .expect("attach a");
    let _ = surf_b
        .attach_script(Arc::clone(&script_b), AttachScriptOptions::default())
        .expect("attach b");
    open_test_surface(&surf_a, &vsync);
    assert!(vsync.tick(16.0));
    wait_until(|| stats_a.frames.load(Ordering::Acquire) >= 1);

    // Attempting to replace A with already-attached B must fail atomically.
    let err = surf_a.attach_script(
        Arc::clone(&script_b),
        AttachScriptOptions {
            restore_from_surface_state: false,
        },
    );
    assert!(matches!(err, Err(SessionError::Runtime)));
    assert_eq!(surf_a.attached_script_id(), Some(script_a.id()));
    assert_eq!(surf_a.attachment_generation(), gen_a);
    assert_eq!(script_a.state(), ScriptState::Attached);
    assert_eq!(
        surf_a.export_state().as_deref(),
        Some("1\n{\"route\":\"/saved-a\"}")
    );

    // A continues receiving input and rendering frames cleanly.
    surf_a.post_command(PlatformCommand::Pointer(PointerEvent::new(
        Phase::Down,
        20.0,
        20.0,
        24.0,
    )));
    wait_until(|| vsync.is_armed());
    assert!(vsync.tick(32.0));
    wait_until(|| stats_a.frames.load(Ordering::Acquire) >= 2);

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn closing_script_unregisters_from_runtime_registry_and_eviction() {
    let loader = Arc::new(FakeLoader::new());
    let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
    let runtime = factory
        .create_runtime(RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(1).expect("non-zero"),
            },
            eviction_policy: ScriptEvictionPolicy::Lru {
                max_background_contexts: 1,
            },
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("create runtime");

    assert_eq!(runtime.script_count(), 0);
    for i in 0..4 {
        let script = runtime
            .create_script_context(test_script_spec(&format!("ephemeral_{i}.js")))
            .expect("script");
        assert_eq!(runtime.script_count(), 1);
        prepare_sync(&script).expect("prepare");
        script.close();
        assert_eq!(script.state(), ScriptState::Disposed);
        assert_eq!(runtime.script_count(), 0);
    }

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn prepare_before_attach_rejects_unprepared_and_attaches_on_ready_callback() {
    let loader = Arc::new(FakeLoader::new());
    let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
    let runtime = factory
        .create_runtime(RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(1).expect("non-zero"),
            },
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("create runtime");

    let vsync = Arc::new(TestVsync::default());
    let window = runtime
        .create_window(test_window_spec(
            Arc::clone(&vsync) as Arc<dyn Vsync>,
            WindowSpaceInsets {
                width: 400.0,
                height: 600.0,
                device_pixel_ratio: 1.0,
                ..WindowSpaceInsets::default()
            },
            Arc::new(RecordingCallbacks::new()),
        ))
        .expect("window");
    let surface = window
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 600.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surface");

    let script = runtime
        .create_script_context(test_script_spec("delayed_ready.js"))
        .expect("script");
    // Unprepared (`Created`) script must be rejected.
    assert!(matches!(
        surface.attach_script(Arc::clone(&script), AttachScriptOptions::default()),
        Err(SessionError::Runtime)
    ));

    // Attach inside the async prepare callback, then verify first frame renders.
    let (tx, rx) = mpsc::sync_channel(1);
    let surf_cb = Arc::clone(&surface);
    let script_cb = Arc::clone(&script);
    script.prepare(Box::new(move |res| {
        let attached = res.map(|()| {
            surf_cb
                .attach_script(script_cb, AttachScriptOptions::default())
                .expect("attach in ready callback")
        });
        let _ = tx.send(attached);
    }));
    let generation = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("ready callback")
        .expect("prepare + attach ok");
    assert!(generation.0 > 0);
    let stats = loader.last_stats();
    open_test_surface(&surface, &vsync);
    assert!(vsync.is_armed());
    assert!(vsync.tick(16.0));
    wait_until(|| stats.frames.load(Ordering::Acquire) >= 1);

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn cross_runtime_attach_script_is_rejected_without_mutating_existing_binding() {
    let loader = Arc::new(FakeLoader::new());
    let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
    let rt_a = factory
        .create_runtime(RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(1).expect("non-zero"),
            },
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("rt_a");
    let rt_b = factory
        .create_runtime(RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(1).expect("non-zero"),
            },
            local_raster: true,
            ..RuntimeSpec::default()
        })
        .expect("rt_b");

    let vsync_a = Arc::new(TestVsync::default());
    let callbacks_a = Arc::new(RecordingCallbacks::new());
    let mut win_spec_a = test_window_spec(
        Arc::clone(&vsync_a) as Arc<dyn Vsync>,
        WindowSpaceInsets {
            width: 400.0,
            height: 600.0,
            device_pixel_ratio: 1.0,
            ..WindowSpaceInsets::default()
        },
        Arc::clone(&callbacks_a) as Arc<dyn WindowCallbacks>,
    );
    let win_a_channel = Arc::new_cyclic(|weak: &std::sync::Weak<NativeChannel>| {
        let weak = std::sync::Weak::clone(weak);
        NativeChannel::new(move |id, _, _| {
            weak.upgrade()
                .unwrap()
                .complete(id, Ok(Some("\"rt-a\"".to_owned())))
        })
    });
    win_spec_a.native_channel = Some((*win_a_channel).clone());
    let win_a = rt_a.create_window(win_spec_a).expect("win_a");

    let saved = "1\n{\"rt\":\"a\"}";
    let surf_a = win_a
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 600.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Some(saved.to_owned()),
        ))
        .expect("surf_a");

    let script_a = rt_a
        .create_script_context(test_script_spec("rt_a.js"))
        .expect("script_a");
    prepare_sync(&script_a).expect("prepare a");
    let stats_a = loader.last_stats();

    let script_b = rt_b
        .create_script_context(test_script_spec("rt_b.js"))
        .expect("script_b");
    prepare_sync(&script_b).expect("prepare b");

    let gen_a = surf_a
        .attach_script(Arc::clone(&script_a), AttachScriptOptions::default())
        .expect("attach a");
    open_test_surface(&surf_a, &vsync_a);
    assert!(vsync_a.tick(16.0));
    wait_until(|| stats_a.frames.load(Ordering::Acquire) >= 1);

    let script_a_core = script_a
        .as_any()
        .downcast_ref::<ScriptCore>()
        .expect("ScriptCore A");
    let script_b_core = script_b
        .as_any()
        .downcast_ref::<ScriptCore>()
        .expect("ScriptCore B");
    assert_eq!(script_a_core.runtime_id(), rt_a.id());
    assert_eq!(script_b_core.runtime_id(), rt_b.id());

    // Cross-runtime attach MUST fail BEFORE mutating restoration, generation, anchor, or callbacks!
    let err = surf_a.attach_script(
        Arc::clone(&script_b),
        AttachScriptOptions {
            restore_from_surface_state: false,
        },
    );
    assert!(matches!(err, Err(SessionError::Runtime)));
    assert_eq!(surf_a.attached_script_id(), Some(script_a.id()));
    assert_eq!(surf_a.attachment_generation(), gen_a);
    assert_eq!(surf_a.export_state().as_deref(), Some(saved));
    assert_eq!(script_a.state(), ScriptState::Attached);
    assert_eq!(
        script_a_core.plugin_scope().attached_window_id(),
        Some(win_a.id())
    );
    assert_eq!(script_b.state(), ScriptState::Ready);
    assert_eq!(script_b.attached_surface(), None);
    assert_eq!(script_b_core.plugin_scope().attached_window_id(), None);

    // Existing script_a anchor & callbacks remain intact.
    let ch = script_a_core.plugin_scope().native_channel();
    {
        use std::future::Future;
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut fut = std::pin::pin!(ch.request("@impasto/test/ping", "{}"));
        assert_eq!(
            fut.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Ok(Some("\"rt-a\"".to_owned())))
        );
    }
    surf_a.post_command(PlatformCommand::Invalidate);
    wait_until(|| vsync_a.is_armed());
    assert!(vsync_a.tick(32.0));
    wait_until(|| stats_a.frames.load(Ordering::Acquire) >= 2);

    rt_a.close_and_join().expect("close rt_a");
    rt_b.close_and_join().expect("close rt_b");
}

#[test]
fn migrated_off_thread_close_awaits_drop_receipt_and_handles_stalled_rejected_duplicate() {
    struct ToggleRejectRunner {
        inner: Arc<ManualTaskRunner>,
        reject_posts: AtomicBool,
    }
    impl TaskRunner for ToggleRejectRunner {
        fn post(&self, task: embedder::Task) -> bool {
            if self.reject_posts.load(Ordering::Acquire) {
                return false;
            }
            self.inner.post(task)
        }
        fn post_delayed(&self, delay: Duration, task: embedder::Task) -> TaskHandle {
            self.inner.post_delayed(delay, task)
        }
        fn runs_on_current_thread(&self) -> bool {
            self.inner.runs_on_current_thread()
        }
        fn queue_id(&self) -> TaskQueueId {
            self.inner.queue_id()
        }
    }

    // 1. Normal off-thread migrated close: RuntimeCore::close_and_join waits until Session drops.
    {
        let loader = Arc::new(FakeLoader::new());
        let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
        let runtime = factory
            .create_runtime(RuntimeSpec {
                execution_policy: ScriptExecutionPolicy::MainInteractive,
                local_raster: true,
                ..RuntimeSpec::default()
            })
            .expect("runtime");

        let platform_runner = Arc::new(ManualTaskRunner::default());
        let vsync = Arc::new(TestVsync::default());
        let mut win_spec = test_window_spec(
            Arc::clone(&vsync) as Arc<dyn Vsync>,
            WindowSpaceInsets {
                width: 400.0,
                height: 600.0,
                device_pixel_ratio: 1.0,
                ..WindowSpaceInsets::default()
            },
            Arc::new(RecordingCallbacks::new()),
        );
        win_spec.platform_runner = Some(Arc::clone(&platform_runner) as Arc<dyn TaskRunner>);
        let window = runtime.create_window(win_spec).expect("window");
        let surface = window
            .create_surface(test_surface_spec(
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 400.0,
                    h: 600.0,
                },
                Arc::new(AtomicUsize::new(0)),
                Arc::new(AtomicUsize::new(0)),
                Arc::new(AtomicUsize::new(0)),
                None,
            ))
            .expect("surface");

        let script = runtime
            .create_script_context(test_script_spec("receipt.js"))
            .expect("script");
        prepare_sync(&script).expect("prepare");
        let stats = loader.last_stats();
        let _ = surface
            .attach_script(Arc::clone(&script), AttachScriptOptions::default())
            .expect("attach");
        open_test_surface(&surface, &vsync);
        assert!(vsync.tick(16.0));
        wait_until(|| stats.handoff_prepared.load(Ordering::Acquire));
        while platform_runner.run_next() {}
        assert!(script.is_running_on_platform_ui());

        let close_done = Arc::new(AtomicBool::new(false));
        let close_done_bg = Arc::clone(&close_done);
        let rt_bg = Arc::clone(&runtime);
        let bg = std::thread::spawn(move || {
            rt_bg.close_and_join().expect("close_and_join");
            close_done_bg.store(true, Ordering::Release);
        });

        // Give the background close_and_join time to post session.clear() to platform_runner.
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            !stats.dropped.load(Ordering::Acquire),
            "session should still wait for platform thread drain"
        );
        assert!(
            !close_done.load(Ordering::Acquire),
            "off-thread close_and_join must wait for migrated session drop receipt"
        );

        // Drain platform_runner on the owning thread -> session drops and close_and_join completes!
        wait_until(|| {
            while platform_runner.run_next() {}
            close_done.load(Ordering::Acquire)
        });
        assert!(stats.dropped.load(Ordering::Acquire));
        bg.join().expect("bg join");
    }

    // 2. Stalled main queue + duplicate close: exits safely after bounded timeout without hanging.
    {
        let loader = Arc::new(FakeLoader::new());
        let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
        let runtime = factory
            .create_runtime(RuntimeSpec {
                execution_policy: ScriptExecutionPolicy::MainInteractive,
                local_raster: true,
                ..RuntimeSpec::default()
            })
            .expect("runtime");

        let platform_runner = Arc::new(ManualTaskRunner::default());
        let vsync = Arc::new(TestVsync::default());
        let mut win_spec = test_window_spec(
            Arc::clone(&vsync) as Arc<dyn Vsync>,
            WindowSpaceInsets {
                width: 400.0,
                height: 600.0,
                device_pixel_ratio: 1.0,
                ..WindowSpaceInsets::default()
            },
            Arc::new(RecordingCallbacks::new()),
        );
        win_spec.platform_runner = Some(Arc::clone(&platform_runner) as Arc<dyn TaskRunner>);
        let window = runtime.create_window(win_spec).expect("window");
        let surface = window
            .create_surface(test_surface_spec(
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 400.0,
                    h: 600.0,
                },
                Arc::new(AtomicUsize::new(0)),
                Arc::new(AtomicUsize::new(0)),
                Arc::new(AtomicUsize::new(0)),
                None,
            ))
            .expect("surface");

        let script = runtime
            .create_script_context(test_script_spec("stalled.js"))
            .expect("script");
        prepare_sync(&script).expect("prepare");
        let stats = loader.last_stats();
        let _ = surface
            .attach_script(Arc::clone(&script), AttachScriptOptions::default())
            .expect("attach");
        open_test_surface(&surface, &vsync);
        assert!(vsync.tick(16.0));
        wait_until(|| stats.handoff_prepared.load(Ordering::Acquire));
        while platform_runner.run_next() {}
        assert!(script.is_running_on_platform_ui());

        let script_bg = Arc::clone(&script);
        let bg = std::thread::spawn(move || {
            let core = script_bg
                .as_any()
                .downcast_ref::<ScriptCore>()
                .expect("ScriptCore");
            core.close_inner_with_timeout(true, Duration::from_millis(40));
            // Duplicate off-thread close must also exit safely without hanging.
            core.close_inner_with_timeout(true, Duration::from_millis(20));
        });
        bg.join().expect("stalled off-thread close returned");
        // Duplicate same-thread close on owning thread completes session drop inline without deadlock.
        script.close();
        assert!(stats.dropped.load(Ordering::Acquire));
        while platform_runner.run_next() {}
        runtime.close_and_join().expect("shutdown");
    }

    // 3. Rejected main queue: off-thread close exits immediately without waiting.
    {
        let loader = Arc::new(FakeLoader::new());
        let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
        let runtime = factory
            .create_runtime(RuntimeSpec {
                execution_policy: ScriptExecutionPolicy::MainInteractive,
                local_raster: true,
                ..RuntimeSpec::default()
            })
            .expect("runtime");

        let manual = Arc::new(ManualTaskRunner::default());
        let platform_runner = Arc::new(ToggleRejectRunner {
            inner: Arc::clone(&manual),
            reject_posts: AtomicBool::new(false),
        });
        let vsync = Arc::new(TestVsync::default());
        let mut win_spec = test_window_spec(
            Arc::clone(&vsync) as Arc<dyn Vsync>,
            WindowSpaceInsets {
                width: 400.0,
                height: 600.0,
                device_pixel_ratio: 1.0,
                ..WindowSpaceInsets::default()
            },
            Arc::new(RecordingCallbacks::new()),
        );
        win_spec.platform_runner = Some(Arc::clone(&platform_runner) as Arc<dyn TaskRunner>);
        let window = runtime.create_window(win_spec).expect("window");
        let surface = window
            .create_surface(test_surface_spec(
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 400.0,
                    h: 600.0,
                },
                Arc::new(AtomicUsize::new(0)),
                Arc::new(AtomicUsize::new(0)),
                Arc::new(AtomicUsize::new(0)),
                None,
            ))
            .expect("surface");

        let script = runtime
            .create_script_context(test_script_spec("rejected.js"))
            .expect("script");
        prepare_sync(&script).expect("prepare");
        let stats = loader.last_stats();
        let _ = surface
            .attach_script(Arc::clone(&script), AttachScriptOptions::default())
            .expect("attach");
        open_test_surface(&surface, &vsync);
        assert!(vsync.tick(16.0));
        wait_until(|| stats.handoff_prepared.load(Ordering::Acquire));
        while manual.run_next() {}
        assert!(script.is_running_on_platform_ui());

        // Start rejecting posts on the platform queue; off-thread close must return immediately.
        platform_runner.reject_posts.store(true, Ordering::Release);
        let script_bg = Arc::clone(&script);
        let elapsed = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            script_bg.close();
            started.elapsed()
        })
        .join()
        .expect("join");
        assert!(
            elapsed < Duration::from_millis(500),
            "rejected queue close must exit immediately, took {elapsed:?}"
        );
        runtime.close_and_join().expect("shutdown");
    }
}

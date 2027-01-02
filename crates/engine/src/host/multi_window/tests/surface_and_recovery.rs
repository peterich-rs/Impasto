use super::*;

#[test]
fn present_acquire_miss_retries_static_frame_and_device_lost_stops() {
    struct ScriptedSurface {
        outcomes: Mutex<std::collections::VecDeque<Result<Presented, embedder::types::Status>>>,
        attempts: Arc<AtomicUsize>,
    }
    impl Surface for ScriptedSurface {
        fn present(
            &mut self,
            _raster: &mut dyn embedder::RasterBackendHost,
            _pixels: PixelSize,
        ) -> Result<Presented, embedder::types::Status> {
            self.attempts.fetch_add(1, Ordering::AcqRel);
            self.outcomes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front()
                .unwrap_or(Ok(Presented::Continue))
        }
        fn close(&mut self, _raster: &mut dyn embedder::RasterBackendHost) {}
    }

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

    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_surf = Arc::clone(&attempts);
    let services = TestServices::default();
    let exits = Arc::clone(&services.exit_requests);
    let surface = window
        .create_surface(SurfaceSpec {
            initial_bounds_in_window: Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 600.0,
            },
            initial_pixels: embedder::pixel_size(Metrics::new(400.0, 600.0, 1.0)),
            initial_backdrop_argb: 0xFF000000,
            services: Box::new(services),
            open_surface: Box::new(move |_raster, _target| {
                Ok(Box::new(ScriptedSurface {
                    outcomes: Mutex::new(std::collections::VecDeque::from([
                        Err(embedder::types::Status::AcquireMiss),
                        Ok(Presented::Continue),
                        Err(embedder::types::Status::DeviceLost),
                    ])),
                    attempts: Arc::clone(&attempts_surf),
                }))
            }),
            shared_state_group: None,
            restored_state: None,
        })
        .expect("surface");
    surface.native_surface_ready(SurfaceTarget::new(
        SurfaceId(101),
        NativePtr(std::ptr::null_mut()),
        Metrics::new(400.0, 600.0, 1.0),
    ));

    let script = runtime
        .create_script_context(test_script_spec("present_retry.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let _ = surface
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach");

    // 1st frame hits AcquireMiss -> static page must auto-rearm vsync for retry!
    wait_until(|| vsync.is_armed());
    assert!(vsync.tick(16.0));
    wait_until(|| attempts.load(Ordering::Acquire) >= 1 && vsync.is_armed());
    // 2nd frame retries and succeeds -> no further auto-retry armed.
    assert!(vsync.tick(32.0));
    wait_until(|| attempts.load(Ordering::Acquire) >= 2);

    // 3rd frame hits DeviceLost -> requests exit and stops future vsync arming.
    surface.post_command(PlatformCommand::Invalidate);
    wait_until(|| vsync.is_armed());
    assert!(vsync.tick(48.0));
    wait_until(|| exits.load(Ordering::Acquire) >= 1);
    surface.post_command(PlatformCommand::Invalidate);
    std::thread::sleep(Duration::from_millis(20));
    assert!(!vsync.is_armed(), "fatal DeviceLost must stop vsync arming");

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn surface_gating_blocks_vsync_until_open_and_cancels_on_pause_or_destroy() {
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
        .create_script_context(test_script_spec("gated.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let stats = loader.last_stats();

    // Attaching before native_surface_ready must NOT arm vsync.
    let _ = surface
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach");
    surface.post_command(PlatformCommand::Invalidate);
    std::thread::sleep(Duration::from_millis(20));
    assert!(
        !vsync.is_armed(),
        "vsync must stay disarmed while native surface is closed"
    );
    assert_eq!(stats.frames.load(Ordering::Acquire), 0);

    // Opening the native surface arms vsync; pausing immediately cancels it.
    let native_id = SurfaceId(501);
    surface.native_surface_ready(SurfaceTarget::new(
        native_id,
        NativePtr(std::ptr::null_mut()),
        surface.current_metrics(),
    ));
    wait_until(|| vsync.is_armed());

    window.set_lifecycle(WindowLifecycle::Hidden);
    assert!(
        !vsync.is_armed(),
        "Hidden lifecycle must cancel armed vsync immediately"
    );
    surface.post_command(PlatformCommand::Invalidate);
    std::thread::sleep(Duration::from_millis(20));
    assert!(
        !vsync.is_armed(),
        "paused surface must ignore frame requests"
    );

    // Resuming re-arms vsync and allows ticking.
    window.set_lifecycle(WindowLifecycle::Resumed);
    wait_until(|| vsync.is_armed());
    assert!(vsync.tick(16.0));
    wait_until(|| stats.frames.load(Ordering::Acquire) >= 1);

    // Retiring the native surface cancels armed vsync and re-blocks scheduling.
    surface.post_command(PlatformCommand::Invalidate);
    wait_until(|| vsync.is_armed());
    let wait = surface.begin_destroy_native_surface(native_id);
    assert!(
        !vsync.is_armed(),
        "retiring native surface must cancel armed vsync"
    );
    wait.wait(native_id);
    surface.post_command(PlatformCommand::Invalidate);
    std::thread::sleep(Duration::from_millis(20));
    assert!(
        !vsync.is_armed(),
        "destroyed native surface must not re-arm vsync"
    );

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn failed_native_surface_open_preserves_state_and_retries_until_open() {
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

    let open_attempts = Arc::new(AtomicUsize::new(0));
    let open_attempts_cb = Arc::clone(&open_attempts);
    let presents = Arc::new(AtomicUsize::new(0));
    let presents_cb = Arc::clone(&presents);
    let closes = Arc::new(AtomicUsize::new(0));
    let saved = "1\n{\"page\":\"kept\"}";
    let surface = window
        .create_surface(SurfaceSpec {
            initial_bounds_in_window: Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 600.0,
            },
            initial_pixels: embedder::pixel_size(Metrics::new(400.0, 600.0, 1.0)),
            initial_backdrop_argb: 0xFF000000,
            services: Box::new(TestServices::default()),
            open_surface: Box::new(move |_raster, _target| {
                let attempt = open_attempts_cb.fetch_add(1, Ordering::AcqRel) + 1;
                if attempt < 3 {
                    Err(embedder::types::Status::NotReady)
                } else {
                    Ok(Box::new(TestSurface {
                        presents: Arc::clone(&presents_cb),
                        closes: Arc::clone(&closes),
                    }))
                }
            }),
            shared_state_group: None,
            restored_state: Some(saved.to_owned()),
        })
        .expect("surface");

    let script = runtime
        .create_script_context(test_script_spec("retry_open.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let stats = loader.last_stats();
    let attached_gen = surface
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach");

    surface.native_surface_ready(SurfaceTarget::new(
        SurfaceId(601),
        NativePtr(std::ptr::null_mut()),
        surface.current_metrics(),
    ));

    // Retries automatically until the 3rd attempt opens, preserving script & restoration.
    wait_until(|| open_attempts.load(Ordering::Acquire) >= 3 && vsync.is_armed());
    assert_eq!(surface.attached_script_id(), Some(script.id()));
    assert_eq!(surface.attachment_generation(), attached_gen);
    assert_eq!(surface.export_state().as_deref(), Some(saved));

    assert!(vsync.tick(16.0));
    wait_until(|| {
        stats.frames.load(Ordering::Acquire) >= 1 && presents.load(Ordering::Acquire) >= 1
    });

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn stale_present_stop_and_fatal_cannot_clobber_new_binding() {
    struct GatedPresentSurface {
        gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
        entered_first: Arc<AtomicBool>,
        outcomes: Mutex<std::collections::VecDeque<Result<Presented, embedder::types::Status>>>,
        presents: Arc<AtomicUsize>,
    }
    impl Surface for GatedPresentSurface {
        fn present(
            &mut self,
            _raster: &mut dyn embedder::RasterBackendHost,
            _pixels: PixelSize,
        ) -> Result<Presented, embedder::types::Status> {
            let idx = self.presents.fetch_add(1, Ordering::AcqRel);
            if idx == 0 {
                self.entered_first.store(true, Ordering::Release);
                let (lock, cv) = &*self.gate;
                let mut open = lock.lock().unwrap_or_else(|e| e.into_inner());
                while !*open {
                    open = cv.wait(open).unwrap_or_else(|e| e.into_inner());
                }
            }
            self.outcomes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front()
                .unwrap_or(Ok(Presented::Continue))
        }
        fn close(&mut self, _raster: &mut dyn embedder::RasterBackendHost) {}
    }

    for stale_is_stop in [true, false] {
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

        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let gate_cb = Arc::clone(&gate);
        let entered_first = Arc::new(AtomicBool::new(false));
        let entered_cb = Arc::clone(&entered_first);
        let presents = Arc::new(AtomicUsize::new(0));
        let presents_cb = Arc::clone(&presents);
        let services = TestServices::default();
        let exits = Arc::clone(&services.exit_requests);
        let surface = window
            .create_surface(SurfaceSpec {
                initial_bounds_in_window: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 400.0,
                    h: 600.0,
                },
                initial_pixels: embedder::pixel_size(Metrics::new(400.0, 600.0, 1.0)),
                initial_backdrop_argb: 0xFF000000,
                services: Box::new(services),
                open_surface: Box::new(move |_raster, _target| {
                    let stale_outcome = if stale_is_stop {
                        Ok(Presented::Stop)
                    } else {
                        Err(embedder::types::Status::DeviceLost)
                    };
                    Ok(Box::new(GatedPresentSurface {
                        gate: Arc::clone(&gate_cb),
                        entered_first: Arc::clone(&entered_cb),
                        outcomes: Mutex::new(std::collections::VecDeque::from([
                            stale_outcome,
                            Ok(Presented::Continue),
                        ])),
                        presents: Arc::clone(&presents_cb),
                    }))
                }),
                shared_state_group: None,
                restored_state: None,
            })
            .expect("surface");

        let script_a = runtime
            .create_script_context(test_script_spec("stale_a.js"))
            .expect("a");
        let script_b = runtime
            .create_script_context(test_script_spec("fresh_b.js"))
            .expect("b");
        prepare_sync(&script_a).expect("prepare a");
        prepare_sync(&script_b).expect("prepare b");
        let stats_b = loader.last_stats();

        let _ = surface
            .attach_script(Arc::clone(&script_a), AttachScriptOptions::default())
            .expect("attach a");
        open_test_surface(&surface, &vsync);
        assert!(vsync.tick(16.0));
        wait_until(|| entered_first.load(Ordering::Acquire));

        // While generation 1's present is blocked on the raster thread, replace script_a with script_b!
        let _ = surface
            .attach_script(Arc::clone(&script_b), AttachScriptOptions::default())
            .expect("attach b");
        assert!(vsync.is_armed());
        assert!(vsync.tick(32.0));
        wait_until(|| stats_b.frames.load(Ordering::Acquire) >= 1);

        // Release generation 1's Stop/Fatal present completion -> must NOT exit or poison generation 2!
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        wait_until(|| presents.load(Ordering::Acquire) >= 2);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(
            exits.load(Ordering::Acquire),
            0,
            "stale generation Stop/Fatal must not request exit"
        );

        // Generation 2 continues scheduling and rendering cleanly.
        surface.post_command(PlatformCommand::Invalidate);
        wait_until(|| vsync.is_armed());
        assert!(vsync.tick(48.0));
        wait_until(|| stats_b.frames.load(Ordering::Acquire) >= 2);

        runtime.close_and_join().expect("shutdown");
    }
}

#[test]
fn device_lost_recovery_retries_and_continues_rendering() {
    struct RecoverableSurface {
        outcomes: Mutex<std::collections::VecDeque<Result<Presented, embedder::types::Status>>>,
        attempts: Arc<AtomicUsize>,
        recoveries: Arc<AtomicUsize>,
    }
    impl Surface for RecoverableSurface {
        fn recover_device(
            &mut self,
            _raster: &mut dyn embedder::RasterBackendHost,
            _pixels: PixelSize,
        ) -> Result<(), embedder::types::Status> {
            self.recoveries.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
        fn present(
            &mut self,
            _raster: &mut dyn embedder::RasterBackendHost,
            _pixels: PixelSize,
        ) -> Result<Presented, embedder::types::Status> {
            self.attempts.fetch_add(1, Ordering::AcqRel);
            self.outcomes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front()
                .unwrap_or(Ok(Presented::Continue))
        }
        fn close(&mut self, _raster: &mut dyn embedder::RasterBackendHost) {}
    }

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

    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_cb = Arc::clone(&attempts);
    let recoveries = Arc::new(AtomicUsize::new(0));
    let recoveries_cb = Arc::clone(&recoveries);
    let services = TestServices::default();
    let exits = Arc::clone(&services.exit_requests);
    let surface = window
        .create_surface(SurfaceSpec {
            initial_bounds_in_window: Rect {
                x: 0.0,
                y: 0.0,
                w: 400.0,
                h: 600.0,
            },
            initial_pixels: embedder::pixel_size(Metrics::new(400.0, 600.0, 1.0)),
            initial_backdrop_argb: 0xFF000000,
            services: Box::new(services),
            open_surface: Box::new(move |_raster, _target| {
                Ok(Box::new(RecoverableSurface {
                    outcomes: Mutex::new(std::collections::VecDeque::from([
                        Err(embedder::types::Status::DeviceLost),
                        Ok(Presented::Continue),
                    ])),
                    attempts: Arc::clone(&attempts_cb),
                    recoveries: Arc::clone(&recoveries_cb),
                }))
            }),
            shared_state_group: None,
            restored_state: None,
        })
        .expect("surface");

    let script = runtime
        .create_script_context(test_script_spec("recover.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let _ = surface
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach");
    open_test_surface(&surface, &vsync);

    // 1st frame hits DeviceLost -> SharedRasterEngine recovers device and retries present!
    assert!(vsync.tick(16.0));
    wait_until(|| recoveries.load(Ordering::Acquire) == 1 && vsync.is_armed());
    assert_eq!(exits.load(Ordering::Acquire), 0);

    // 2nd frame succeeds cleanly after recovery.
    assert!(vsync.tick(32.0));
    wait_until(|| attempts.load(Ordering::Acquire) >= 2);
    assert_eq!(exits.load(Ordering::Acquire), 0);

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn stale_vsync_token_is_ignored_and_buffer_resize_repaints_without_logical_metrics_change() {
    let loader = Arc::new(FakeLoader::new());
    let runtime = RuntimeCore::create(
        RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(1).expect("non-zero"),
            },
            local_raster: true,
            config: HostConfig {
                devtools: embedder::DevtoolsConfig {
                    mode: embedder::DevtoolsMode::Disabled,
                    ..Default::default()
                },
                ..HostConfig::default()
            },
            ..RuntimeSpec::default()
        },
        Arc::clone(&loader) as Arc<dyn ProgramLoader>,
    )
    .expect("runtime");
    let vsync = Arc::new(TestVsync::default());
    let window = runtime
        .create_window(test_window_spec(
            Arc::clone(&vsync) as Arc<dyn Vsync>,
            WindowSpaceInsets::default(),
            Arc::new(RecordingCallbacks::new()),
        ))
        .expect("window");
    let presents = Arc::new(AtomicUsize::new(0));
    let surface = window
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 300.0,
                h: 200.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::clone(&presents),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surface");
    let script = runtime
        .create_script_context(test_script_spec("resize.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let _ = surface
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach");
    let native_id = SurfaceId::fresh();
    surface.native_surface_ready(SurfaceTarget::new(
        native_id,
        NativePtr(std::ptr::null_mut()),
        surface.current_metrics(),
    ));
    wait_until(|| vsync.is_armed());
    let stats = loader.last_stats();

    // Inject a stale/fabricated token directly into the vsync sink; it must be ignored.
    let stale = FrameToken(999_999);
    if let Some(sink) = vsync
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sink
        .clone()
    {
        sink(stale, FrameTime::at(8.0));
    }
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(stats.frames.load(Ordering::Acquire), 0);

    // Tick the real armed token for frame 1.
    assert!(vsync.tick(16.0));
    wait_until(|| presents.load(Ordering::Acquire) == 1);
    assert!(!vsync.is_armed());

    // Resize physical buffer pixels without changing logical Metrics -> must re-arm and repaint.
    surface.native_surface_changed(native_id, PixelSize::new(600, 400));
    wait_until(|| vsync.is_armed());
    assert!(vsync.tick(32.0));
    wait_until(|| presents.load(Ordering::Acquire) == 2);

    runtime.close_and_join().expect("shutdown");
}

use super::*;

#[test]
fn pointer_tap_then_hold_and_pause_delivers_single_cancel_without_replaying_old_tap() {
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
        .create_script_context(test_script_spec("input.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let stats = loader.last_stats();
    let _ = surface
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach");
    open_test_surface(&surface, &vsync);
    assert!(vsync.tick(16.0));
    wait_until(|| stats.frames.load(Ordering::Acquire) >= 1);

    // First tap: Down + Move (with history) + Up -> drained once in next frame.
    let mut history = Box::new(PointerHistory::default());
    history.push(PointerSample {
        x: 12.0,
        y: 12.0,
        time_ms: 19.0,
    });
    surface.post_command_batch(
        &mut [
            PlatformCommand::Pointer(PointerEvent::new(Phase::Down, 10.0, 10.0, 18.0)),
            PlatformCommand::PointerMoves {
                event: PointerEvent::new(Phase::Move, 14.0, 14.0, 20.0),
                history,
            },
            PlatformCommand::Pointer(PointerEvent::new(Phase::Up, 14.0, 14.0, 22.0)),
        ]
        .into_iter(),
    );
    wait_until(|| vsync.is_armed());
    assert!(vsync.tick(32.0));
    wait_until(|| stats.frames.load(Ordering::Acquire) >= 2);
    assert_eq!(
        *stats.pointers.lock().unwrap_or_else(|e| e.into_inner()),
        vec![Phase::Down, Phase::Move, Phase::Up]
    );
    assert_eq!(
        *stats
            .move_history_lens
            .lock()
            .unwrap_or_else(|e| e.into_inner()),
        vec![1]
    );

    // Second press held across backgrounding -> pause produces ONLY the single synthetic Cancel.
    stats
        .pointers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    surface.post_command(PlatformCommand::Pointer(PointerEvent::new(
        Phase::Down,
        30.0,
        30.0,
        40.0,
    )));
    wait_until(|| vsync.is_armed());
    assert!(vsync.tick(48.0));
    wait_until(|| {
        stats
            .pointers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_slice()
            == [Phase::Down]
    });

    stats
        .pointers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    surface.post_command(PlatformCommand::Lifecycle(Lifecycle::Paused));
    wait_until(|| {
        !stats
            .pointers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    });
    assert_eq!(
        *stats.pointers.lock().unwrap_or_else(|e| e.into_inner()),
        vec![Phase::Cancel]
    );

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn migrated_main_interactive_input_arms_vsync_inline_before_return() {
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
        .create_script_context(test_script_spec("sync_input.js"))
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

    // Drain any armed vsync so the clock is completely idle.
    while vsync.is_armed() {
        assert!(vsync.tick(32.0));
        while platform_runner.run_next() {}
    }
    assert!(!vsync.is_armed());

    // Posting interactive pointer input on the platform UI thread must arm vsync
    // synchronously BEFORE `post_command` returns (without draining platform_runner).
    surface.post_command(PlatformCommand::Pointer(PointerEvent::new(
        Phase::Down,
        50.0,
        60.0,
        40.0,
    )));
    assert!(
        vsync.is_armed(),
        "interactive input on migrated platform-ui must arm vsync inline before return"
    );

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn distinct_script_decoders_isolate_same_named_packaged_assets() {
    struct TaggedDecoder {
        tag: u8,
        calls: Arc<AtomicUsize>,
    }
    impl ImageDecoder for TaggedDecoder {
        fn decode(&self, source: &str) -> Result<embedder::ImageHandle, embedder::ImageError> {
            self.decode_sized(source, 1, None)
        }
        fn decode_sized(
            &self,
            source: &str,
            _scale_bucket: u8,
            _target: Option<embedder::DecodeTarget>,
        ) -> Result<embedder::ImageHandle, embedder::ImageError> {
            if source != "icon.png" {
                return Err(embedder::ImageError::Missing);
            }
            self.calls.fetch_add(1, Ordering::AcqRel);
            let px = [self.tag, 0, 0, 255];
            Ok(embedder::ImageHandle {
                geometry: Default::default(),
                source: Arc::from(source),
                generation: 0,
                size: [1, 1],
                original_size: [1, 1],
                animated: false,
                pixels: Arc::from(px),
                gpu: None,
                hardware: None,
            })
        }
        fn decode_bytes(
            &self,
            _source: &str,
            _bytes: &[u8],
        ) -> Result<embedder::ImageHandle, embedder::ImageError> {
            Err(embedder::ImageError::Missing)
        }
    }

    let loader = Arc::new(FakeLoader::new());
    let factory = HostEngineBackendFactory::new(Arc::clone(&loader) as Arc<dyn ProgramLoader>);
    // RuntimeSpec::default() intentionally has `decoder: None` to mirror hosts
    // whose scripts bring distinct per-script asset directories.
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
                w: 200.0,
                h: 600.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surf_a");
    let surf_b = window
        .create_surface(test_surface_spec(
            Rect {
                x: 200.0,
                y: 0.0,
                w: 200.0,
                h: 600.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surf_b");

    let calls_a = Arc::new(AtomicUsize::new(0));
    let calls_b = Arc::new(AtomicUsize::new(0));
    let mut spec_a = test_script_spec("dir_a.js");
    spec_a.decoder = Arc::new(TaggedDecoder {
        tag: 10,
        calls: Arc::clone(&calls_a),
    });
    let mut spec_b = test_script_spec("dir_b.js");
    spec_b.decoder = Arc::new(TaggedDecoder {
        tag: 20,
        calls: Arc::clone(&calls_b),
    });

    let script_a = runtime.create_script_context(spec_a).expect("script_a");
    prepare_sync(&script_a).expect("prepare a");
    let stats_a = loader.last_stats();
    *stats_a
        .image_demand
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some("icon.png".to_owned());

    let script_b = runtime.create_script_context(spec_b).expect("script_b");
    prepare_sync(&script_b).expect("prepare b");
    let stats_b = loader.last_stats();
    *stats_b
        .image_demand
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some("icon.png".to_owned());

    let _ = surf_a
        .attach_script(Arc::clone(&script_a), AttachScriptOptions::default())
        .expect("attach a");
    let _ = surf_b
        .attach_script(Arc::clone(&script_b), AttachScriptOptions::default())
        .expect("attach b");
    open_test_surface_no_wait(&surf_a);
    open_test_surface(&surf_b, &vsync);

    wait_until(|| {
        if vsync.is_armed() {
            let _ = vsync.tick(16.0);
        }
        calls_a.load(Ordering::Acquire) >= 1 && calls_b.load(Ordering::Acquire) >= 1
    });
    assert_eq!(calls_a.load(Ordering::Acquire), 1);
    assert_eq!(calls_b.load(Ordering::Acquire), 1);

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn plugin_spawn_main_routes_to_attached_platform_runner_and_rejects_when_detached() {
    use embedder::plugin::{
        ImpastoPlugin, ModuleDescriptor, PluginBundle, PluginContext, PluginInitError,
        PluginRegistrar, Runtime as PluginRuntime, TaskError, abi,
    };
    use std::sync::OnceLock;

    static CAPTURED_RUNTIME: OnceLock<Mutex<Option<PluginRuntime>>> = OnceLock::new();
    struct CaptureMainPlugin;
    impl ImpastoPlugin for CaptureMainPlugin {
        fn describe(&self) -> Result<ModuleDescriptor, PluginInitError> {
            let module = abi::Module {
                name: "test_main_dispatch",
                specifier: "@test/main-dispatch",
                methods: Vec::new(),
                exports: abi::ModuleExports::default(),
            };
            ModuleDescriptor::from_module(&module)
        }
        fn build_module(&self, ctx: &PluginContext) -> Result<abi::Module, PluginInitError> {
            let slot = CAPTURED_RUNTIME.get_or_init(|| Mutex::new(None));
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(ctx.runtime().clone());
            Ok(abi::Module {
                name: "test_main_dispatch",
                specifier: "@test/main-dispatch",
                methods: Vec::new(),
                exports: abi::ModuleExports::default(),
            })
        }
    }
    fn register_capture_plugin(registrar: &mut PluginRegistrar) {
        registrar.add(CaptureMainPlugin);
    }

    let loader = Arc::new(FakeLoader::new());
    let cfg = HostConfig {
        compositor_enabled: false,
        fps_reporter: true,
        ..HostConfig::default()
    };
    let runtime = RuntimeCore::create(
        RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(1).expect("non-zero"),
            },
            plugins: Some(PluginBundle {
                register: register_capture_plugin,
                expected: None,
            }),
            app_display_name: Some("ImpastoTestApp".to_owned()),
            config: cfg.clone(),
            local_raster: true,
            ..RuntimeSpec::default()
        },
        Arc::clone(&loader) as Arc<dyn ProgramLoader>,
    )
    .expect("create runtime");
    assert_eq!(runtime.config(), &cfg);
    assert_eq!(runtime.app_display_name(), Some("ImpastoTestApp"));

    let runtime_handle: Arc<dyn RuntimeHandle> = runtime;
    let runner1 = Arc::new(ManualTaskRunner::default());
    let runner2 = Arc::new(ManualTaskRunner::default());
    let vsync1 = Arc::new(TestVsync::default());
    let vsync2 = Arc::new(TestVsync::default());

    let mut w1_spec = test_window_spec(
        Arc::clone(&vsync1) as Arc<dyn Vsync>,
        WindowSpaceInsets::default(),
        Arc::new(RecordingCallbacks::new()),
    );
    w1_spec.platform_runner = Some(Arc::clone(&runner1) as Arc<dyn TaskRunner>);
    let win1 = runtime_handle.create_window(w1_spec).expect("win1");
    let surf1 = win1
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 300.0,
                h: 300.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surf1");

    let mut w2_spec = test_window_spec(
        Arc::clone(&vsync2) as Arc<dyn Vsync>,
        WindowSpaceInsets::default(),
        Arc::new(RecordingCallbacks::new()),
    );
    w2_spec.platform_runner = Some(Arc::clone(&runner2) as Arc<dyn TaskRunner>);
    let win2 = runtime_handle.create_window(w2_spec).expect("win2");
    let surf2 = win2
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 300.0,
                h: 300.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surf2");

    let script = runtime_handle
        .create_script_context(test_script_spec("plugin_main.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let plugin_rt = CAPTURED_RUNTIME
        .get()
        .expect("plugin registered")
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .expect("captured runtime");

    // 1. Detached: spawn_main MUST reject with TaskError::Unavailable and never run on IO pool!
    let ran_on_io = Arc::new(AtomicBool::new(false));
    let ran_flag = Arc::clone(&ran_on_io);
    let detached_task = plugin_rt.spawn_main(move || {
        ran_flag.store(true, Ordering::Release);
        1u32
    });
    {
        use std::future::Future;
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut fut = std::pin::pin!(detached_task);
        assert_eq!(
            fut.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Err(TaskError::Unavailable))
        );
    }
    std::thread::sleep(Duration::from_millis(20));
    assert!(
        !ran_on_io.load(Ordering::Acquire),
        "detached spawn_main must never fall back to IO worker pool"
    );

    // 2. Attached to Window 1: spawn_main queues onto runner1 (not IO pool) and runs on runner1!
    let _ = surf1
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach surf1");
    let main_tid = std::thread::current().id();
    let task1 = plugin_rt.spawn_main(move || std::thread::current().id() == main_tid);
    assert!(runner1.run_next(), "spawn_main must queue onto win1 runner");
    assert!(!runner2.run_next());
    {
        use std::future::Future;
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut fut = std::pin::pin!(task1);
        assert_eq!(fut.as_mut().poll(&mut cx), std::task::Poll::Ready(Ok(true)));
    }

    // 3. Migrated to Window 2: spawn_main follows the script onto runner2!
    let detached = surf1.detach_script(false).expect("detach");
    let _ = surf2
        .attach_script(detached, AttachScriptOptions::default())
        .expect("attach surf2");
    let task2 = plugin_rt.spawn_main(|| 42u32);
    assert!(!runner1.run_next());
    assert!(
        runner2.run_next(),
        "spawn_main must follow migration to win2 runner"
    );
    {
        use std::future::Future;
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut fut = std::pin::pin!(task2);
        assert_eq!(fut.as_mut().poll(&mut cx), std::task::Poll::Ready(Ok(42)));
    }

    // 4. Detached again: spawn_main rejects again!
    let _ = surf2.detach_script(false).expect("detach2");
    let task3 = plugin_rt.spawn_main(|| 99u32);
    {
        use std::future::Future;
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut fut = std::pin::pin!(task3);
        assert_eq!(
            fut.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Err(TaskError::Unavailable))
        );
    }

    runtime_handle.close_and_join().expect("shutdown");
}

#[test]
fn reentrant_input_inside_back_gesture_avoids_double_borrow_and_arms_frame() {
    struct ReentrantSession {
        surface: Arc<Mutex<Option<Arc<dyn SurfaceHandle>>>>,
        back_calls: Arc<AtomicUsize>,
        pointers: Arc<Mutex<Vec<Phase>>>,
        frames: Arc<AtomicUsize>,
    }

    impl Session for ReentrantSession {
        fn prepare_platform_handoff(&mut self) -> bool {
            true
        }
        fn metrics(&mut self, _: &Metrics) {}
        fn pointer(&mut self, event: PointerEvent) {
            self.pointers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(event.phase);
        }
        fn back_gesture(&mut self, _: BackGesture) -> bool {
            if self.back_calls.fetch_add(1, Ordering::AcqRel) == 0
                && let Some(surface) = self
                    .surface
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
            {
                // Re-entrantly post interactive input while `SessionGuard` is active.
                surface.post_command(PlatformCommand::Pointer(PointerEvent::new(
                    Phase::Move,
                    40.0,
                    50.0,
                    20.0,
                )));
            }
            true
        }
        fn frame(&mut self, _: FrameTime) -> FrameOutput {
            self.frames.fetch_add(1, Ordering::AcqRel);
            FrameOutput {
                layers: Some(non_empty_layer_tree()),
                ..FrameOutput::unchanged()
            }
        }
    }

    struct Loader {
        surface: Arc<Mutex<Option<Arc<dyn SurfaceHandle>>>>,
        back_calls: Arc<AtomicUsize>,
        pointers: Arc<Mutex<Vec<Phase>>>,
        frames: Arc<AtomicUsize>,
    }

    impl ProgramLoader for Loader {
        fn open(
            &self,
            _: &ProgramRequest,
            _: SessionOpen,
            _: ModuleConfig,
        ) -> Result<Box<dyn Session>, SessionError> {
            Ok(Box::new(ReentrantSession {
                surface: Arc::clone(&self.surface),
                back_calls: Arc::clone(&self.back_calls),
                pointers: Arc::clone(&self.pointers),
                frames: Arc::clone(&self.frames),
            }))
        }
    }

    let surface_slot = Arc::new(Mutex::new(None));
    let back_calls = Arc::new(AtomicUsize::new(0));
    let pointers = Arc::new(Mutex::new(Vec::new()));
    let frames = Arc::new(AtomicUsize::new(0));
    let loader = Arc::new(Loader {
        surface: Arc::clone(&surface_slot),
        back_calls: Arc::clone(&back_calls),
        pointers: Arc::clone(&pointers),
        frames: Arc::clone(&frames),
    });
    let runtime = RuntimeCore::create(
        RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::MainInteractive,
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
        loader,
    )
    .expect("runtime");
    let platform = Arc::new(ManualTaskRunner::default());
    let vsync = Arc::new(TestVsync::default());
    let mut win_spec = test_window_spec(
        Arc::clone(&vsync) as Arc<dyn Vsync>,
        WindowSpaceInsets::default(),
        Arc::new(RecordingCallbacks::new()),
    );
    win_spec.platform_runner = Some(Arc::clone(&platform) as Arc<dyn TaskRunner>);
    let window = runtime.create_window(win_spec).expect("window");
    let presents = Arc::new(AtomicUsize::new(0));
    let surface = window
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 320.0,
                h: 240.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::clone(&presents),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surface");
    *surface_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&surface));

    let script = runtime
        .create_script_context(test_script_spec("reentrant.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let _ = surface
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach");
    open_test_surface(&surface, &vsync);

    // Tick first frame to trigger ui-boot -> platform-ui handoff.
    assert!(vsync.tick(16.0));
    wait_until(|| {
        while platform.run_next() {}
        script.is_running_on_platform_ui() && presents.load(Ordering::Acquire) == 1
    });
    while platform.run_next() {}

    // Post back gesture inline on platform-ui; re-entrant pointer must queue safely without double-borrow.
    surface.post_command(PlatformCommand::BackGesture(BackGesture::Progress(0.25)));
    assert_eq!(back_calls.load(Ordering::Acquire), 1);
    while platform.run_next() {}
    assert!(vsync.is_armed());
    assert!(vsync.tick(32.0));
    wait_until(|| {
        while platform.run_next() {}
        presents.load(Ordering::Acquire) == 2
    });
    assert_eq!(
        *pointers.lock().unwrap_or_else(|e| e.into_inner()),
        vec![Phase::Move]
    );

    // Multi-touch batch + standalone interactive commands coalesce and deliver cleanly.
    let mut batch = vec![
        PlatformCommand::Pointer(PointerEvent::new(Phase::Down, 10.0, 10.0, 40.0)),
        PlatformCommand::Pointer(PointerEvent::new(Phase::Move, 14.0, 12.0, 44.0)),
    ]
    .into_iter();
    surface.post_command_batch(&mut batch);
    while platform.run_next() {}
    assert!(vsync.is_armed());
    assert!(vsync.tick(48.0));
    wait_until(|| {
        while platform.run_next() {}
        presents.load(Ordering::Acquire) == 3
    });
    let phases = pointers.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert_eq!(phases, vec![Phase::Move, Phase::Down, Phase::Move]);

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn inbound_url_validation_rejects_empty_overlong_controls_and_dangerous_schemes() {
    use super::super::{MAX_INBOUND_URL_BYTES, validate_inbound_url};

    assert_eq!(validate_inbound_url(""), None);
    assert_eq!(validate_inbound_url("   "), None);
    assert_eq!(validate_inbound_url("not-a-url"), None);
    assert_eq!(validate_inbound_url("://missing-scheme"), None);
    assert_eq!(validate_inbound_url("123://bad-scheme"), None);

    // Hostless http/https, backslash authority, invalid port, and malformed IPv6 variants.
    for malformed_http in [
        "http://",
        "https://",
        "http:///path",
        "https:///path",
        "https:/path",
        "https://:8080/path",
        "https://user@/path",
        "https://[]/path",
        "https://\\example.com/path",
        "https://example.org:bad/",
        "https://example.org:99999/",
        "https://[not-ipv6]/",
        "https://[::1::2]/",
        "https://exa mple.com/",
    ] {
        assert_eq!(
            validate_inbound_url(malformed_http),
            None,
            "malformed http(s) URL must be rejected: {malformed_http:?}"
        );
    }

    // UTF-8 byte length boundaries: 4096, 8192 (accepted) and 8193 (rejected).
    let prefix = "https://example.com/";
    let exact_4096 = format!("{prefix}{}", "a".repeat(4096 - prefix.len()));
    assert_eq!(exact_4096.len(), 4096);
    assert_eq!(validate_inbound_url(&exact_4096), Some(exact_4096.as_str()));

    let exact_max = format!(
        "{prefix}{}",
        "a".repeat(MAX_INBOUND_URL_BYTES - prefix.len())
    );
    assert_eq!(exact_max.len(), MAX_INBOUND_URL_BYTES);
    assert_eq!(validate_inbound_url(&exact_max), Some(exact_max.as_str()));

    let overlong = format!("{exact_max}x");
    assert_eq!(overlong.len(), MAX_INBOUND_URL_BYTES + 1);
    assert_eq!(validate_inbound_url(&overlong), None);

    // Multi-byte UTF-8: byte length (not char count) governs the 8192-byte limit.
    let utf8_rem = MAX_INBOUND_URL_BYTES - prefix.len();
    let utf8_triples = utf8_rem / 3;
    let utf8_pad = utf8_rem % 3;
    let exact_max_utf8 = format!(
        "{prefix}{}{}",
        "中".repeat(utf8_triples),
        "a".repeat(utf8_pad)
    );
    assert_eq!(exact_max_utf8.len(), MAX_INBOUND_URL_BYTES);
    assert!(exact_max_utf8.chars().count() < MAX_INBOUND_URL_BYTES);
    assert_eq!(
        validate_inbound_url(&exact_max_utf8),
        Some(exact_max_utf8.as_str())
    );

    let overlong_utf8 = format!("{prefix}{}", "中".repeat(utf8_triples + 1));
    assert!(overlong_utf8.len() > MAX_INBOUND_URL_BYTES);
    assert!(overlong_utf8.chars().count() < MAX_INBOUND_URL_BYTES);
    assert_eq!(validate_inbound_url(&overlong_utf8), None);

    // Edge whitespace and ASCII/Unicode control characters must all be rejected on raw input.
    for edge_whitespace_or_control in [
        " https://example.com/path",
        "https://example.com/path ",
        "  impasto://detail/42  ",
        "\u{00A0}https://example.com/path",
        "https://example.com/a\x00b",
        "https://example.com/a\r\nb",
        "\rhttps://example.com/a",
        "\nhttps://example.com/a",
        "\thttps://example.com/a",
        "https://example.com/a\r",
        "https://example.com/a\n",
        "https://example.com/a\t",
        "https://example.com/a\x7f",
        "https://example.com/a\u{0085}b",
    ] {
        assert_eq!(
            validate_inbound_url(edge_whitespace_or_control),
            None,
            "edge whitespace or control character payload must be rejected: {edge_whitespace_or_control:?}"
        );
    }

    // All 9 forbidden schemes (case-insensitive).
    for dangerous in [
        "javascript:alert(1)",
        "JaVaScRiPt:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "DATA:text/plain,hello",
        "file:///etc/passwd",
        "FILE:///C:/Windows/win.ini",
        "vbscript:msgbox(1)",
        "blob:https://example.com/550e8400-e29b-41d4-a716-446655440000",
        "about:blank",
        "content://com.example.provider/items/1",
        "CONTENT://com.example.provider/items/1",
        "intent://scan/#Intent;scheme=zxing;end",
        "INTENT://scan/#Intent;scheme=zxing;end",
        "android-app://com.example.app/https/example.com",
        "Android-App://com.example.app/https/example.com",
    ] {
        assert_eq!(
            validate_inbound_url(dangerous),
            None,
            "dangerous scheme must be rejected: {dangerous:?}"
        );
    }

    // Valid web, Unicode, percent-encoded, and custom schemes.
    for valid in [
        "https://example.com/detail?id=42#top",
        "https://[::1]:8443/detail",
        "https://例子.测试/路径?q=%E4%B8%AD%E6%96%87",
        "myapp://open/detail?ref=a%20b",
        "impasto://detail/42",
        "my-app+v2.0://open/item",
    ] {
        assert_eq!(
            validate_inbound_url(valid),
            Some(valid),
            "valid URL must be accepted: {valid:?}"
        );
    }

    // Verify both RuntimeCore::open_url and WindowCore::open_url drop invalid URLs before callbacks/surfaces.
    let loader = Arc::new(FakeLoader::new());
    let runtime = RuntimeCore::create(
        RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(1).expect("non-zero"),
            },
            local_raster: true,
            ..RuntimeSpec::default()
        },
        Arc::clone(&loader) as Arc<dyn ProgramLoader>,
    )
    .expect("runtime");
    let vsync = Arc::new(TestVsync::default());
    let callbacks = Arc::new(RecordingCallbacks::new());
    let window = runtime
        .create_window(test_window_spec(
            Arc::clone(&vsync) as Arc<dyn Vsync>,
            WindowSpaceInsets::default(),
            Arc::clone(&callbacks) as Arc<dyn WindowCallbacks>,
        ))
        .expect("window");
    let surface = window
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 320.0,
                h: 240.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surface");
    let script = runtime
        .create_script_context(test_script_spec("url_guard.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let stats = loader.last_stats();
    let _ = surface
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach");

    for invalid in [
        "",
        "  impasto://ok/1  ",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "content://com.example.provider/1",
        "intent://scan/#Intent;scheme=zxing;end",
        "android-app://com.example.app/open",
        "https:///path",
        "https://\\example.com/path",
        "https://example.org:bad/",
        "https://example.org:99999/",
        "https://[not-ipv6]/",
        "https://[::1::2]/",
        "https://example.com/\r\n",
        overlong.as_str(),
        overlong_utf8.as_str(),
    ] {
        assert!(!runtime.open_url(invalid));
        window.open_url(invalid);
    }
    assert!(callbacks.take_opened_urls().is_empty());

    assert!(runtime.open_url("impasto://ok/1"));
    assert_eq!(callbacks.take_opened_urls(), vec!["impasto://ok/1"]);
    wait_until(|| {
        stats
            .launch_urls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_slice()
            == ["impasto://ok/1"]
    });

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn runtime_open_url_routes_focused_single_window_and_explicit_primary_without_arbitrary_fallback() {
    let loader = Arc::new(FakeLoader::new());
    let runtime = RuntimeCore::create(
        RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(2).expect("non-zero"),
            },
            local_raster: true,
            ..RuntimeSpec::default()
        },
        Arc::clone(&loader) as Arc<dyn ProgramLoader>,
    )
    .expect("runtime");

    // 0 windows -> rejected.
    assert!(!runtime.open_url("impasto://empty"));

    let make_window = |focused: bool| {
        let vsync = Arc::new(TestVsync::default());
        let callbacks = Arc::new(RecordingCallbacks::new());
        let mut spec = test_window_spec(
            Arc::clone(&vsync) as Arc<dyn Vsync>,
            WindowSpaceInsets::default(),
            Arc::clone(&callbacks) as Arc<dyn WindowCallbacks>,
        );
        spec.initial_focus = focused;
        let window = runtime.create_window(spec).expect("window");
        let surface = window
            .create_surface(test_surface_spec(
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 320.0,
                    h: 240.0,
                },
                Arc::new(AtomicUsize::new(0)),
                Arc::new(AtomicUsize::new(0)),
                Arc::new(AtomicUsize::new(0)),
                None,
            ))
            .expect("surface");
        (window, surface, callbacks)
    };

    // Single unfocused window -> routed directly to that sole window.
    let (win1, surf1, cb1) = make_window(false);
    let script1 = runtime
        .create_script_context(test_script_spec("win1.js"))
        .expect("script1");
    prepare_sync(&script1).expect("prepare1");
    let stats1 = loader.last_stats();
    let _ = surf1
        .attach_script(Arc::clone(&script1), AttachScriptOptions::default())
        .expect("attach1");

    assert!(runtime.open_url("impasto://single/unfocused"));
    assert_eq!(cb1.take_opened_urls(), vec!["impasto://single/unfocused"]);
    wait_until(|| {
        stats1
            .launch_urls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_slice()
            == ["impasto://single/unfocused"]
    });

    // Multi-window: add second unfocused window; neither is focused and no primary is set -> rejected.
    let (win2, surf2, cb2) = make_window(false);
    let script2 = runtime
        .create_script_context(test_script_spec("win2.js"))
        .expect("script2");
    prepare_sync(&script2).expect("prepare2");
    let stats2 = loader.last_stats();
    let _ = surf2
        .attach_script(Arc::clone(&script2), AttachScriptOptions::default())
        .expect("attach2");

    assert!(!runtime.open_url("impasto://multi/unfocused-no-primary"));
    assert!(cb1.take_opened_urls().is_empty());
    assert!(cb2.take_opened_urls().is_empty());

    // Multi-window with explicit focus on win2 -> routed strictly to win2.
    win2.set_focus(true);
    assert!(runtime.open_url("impasto://multi/focused-win2"));
    assert!(cb1.take_opened_urls().is_empty());
    assert_eq!(cb2.take_opened_urls(), vec!["impasto://multi/focused-win2"]);
    wait_until(|| {
        stats2
            .launch_urls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_slice()
            == ["impasto://multi/focused-win2"]
    });

    // Blur win2 and explicitly designate win2 as primary -> unfocused multi-window routes to primary.
    win2.set_focus(false);
    assert!(runtime.set_primary_window(Some(win2.id())));
    assert!(runtime.open_url("impasto://multi/primary-win2"));
    assert!(cb1.take_opened_urls().is_empty());
    assert_eq!(cb2.take_opened_urls(), vec!["impasto://multi/primary-win2"]);
    wait_until(|| {
        stats2
            .launch_urls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_slice()
            == [
                "impasto://multi/focused-win2",
                "impasto://multi/primary-win2",
            ]
    });

    // Add a third unfocused window, then close primary win2 -> primary clears, unfocused routing refuses.
    let (_win3, _surf3, cb3) = make_window(false);
    win2.close();
    assert!(!runtime.set_primary_window(Some(win2.id())));
    assert!(!runtime.open_url("impasto://multi/after-primary-closed"));
    assert!(cb1.take_opened_urls().is_empty());
    assert!(cb3.take_opened_urls().is_empty());

    // Multi-surface unfocused window: WindowHandle::open_url fires window callback,
    // but does NOT silently post LaunchUrl to an arbitrary unfocused surface.
    let surf1_extra = win1
        .create_surface(test_surface_spec(
            Rect {
                x: 0.0,
                y: 240.0,
                w: 320.0,
                h: 240.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surf1_extra");
    let script1_extra = runtime
        .create_script_context(test_script_spec("win1_extra.js"))
        .expect("script1_extra");
    prepare_sync(&script1_extra).expect("prepare1_extra");
    let stats1_extra = loader.last_stats();
    let _ = surf1_extra
        .attach_script(Arc::clone(&script1_extra), AttachScriptOptions::default())
        .expect("attach1_extra");

    win1.open_url("impasto://multi-surface/unfocused");
    assert_eq!(
        cb1.take_opened_urls(),
        vec!["impasto://multi-surface/unfocused"]
    );
    // Focus win1 + surf1_extra -> now routes specifically to surf1_extra.
    win1.set_focus(true);
    surf1_extra.request_focus();
    win1.open_url("impasto://multi-surface/focused-extra");
    assert_eq!(
        cb1.take_opened_urls(),
        vec!["impasto://multi-surface/focused-extra"]
    );
    wait_until(|| {
        stats1_extra
            .launch_urls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_slice()
            == ["impasto://multi-surface/focused-extra"]
    });
    // Earlier unfocused multi-surface URL was never leaked to either surface.
    assert_eq!(
        stats1
            .launch_urls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_slice(),
        ["impasto://single/unfocused"]
    );

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn script_cold_start_initial_url_validates_for_session_and_plugins() {
    use embedder::plugin::{
        ImpastoPlugin, ModuleDescriptor, PluginBundle, PluginContext, PluginInitError,
        PluginRegistrar, abi,
    };
    use std::sync::OnceLock;

    static CAPTURED_INITIAL_URLS: OnceLock<Mutex<Vec<Option<String>>>> = OnceLock::new();
    struct CaptureInitialUrlPlugin;
    impl ImpastoPlugin for CaptureInitialUrlPlugin {
        fn describe(&self) -> Result<ModuleDescriptor, PluginInitError> {
            let module = abi::Module {
                name: "test_initial_url",
                specifier: "@test/initial-url",
                methods: Vec::new(),
                exports: abi::ModuleExports::default(),
            };
            ModuleDescriptor::from_module(&module)
        }

        fn build_module(&self, ctx: &PluginContext) -> Result<abi::Module, PluginInitError> {
            CAPTURED_INITIAL_URLS
                .get_or_init(|| Mutex::new(Vec::new()))
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(ctx.initial_url().map(str::to_owned));
            Ok(abi::Module {
                name: "test_initial_url",
                specifier: "@test/initial-url",
                methods: Vec::new(),
                exports: abi::ModuleExports::default(),
            })
        }
    }
    fn register_initial_url_plugin(registrar: &mut PluginRegistrar) {
        registrar.add(CaptureInitialUrlPlugin);
    }

    let loader = Arc::new(FakeLoader::new());
    let runtime = RuntimeCore::create(
        RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(1).expect("non-zero"),
            },
            plugins: Some(PluginBundle {
                register: register_initial_url_plugin,
                expected: None,
            }),
            local_raster: true,
            ..RuntimeSpec::default()
        },
        Arc::clone(&loader) as Arc<dyn ProgramLoader>,
    )
    .expect("runtime");

    let take_plugin_initial_urls = || {
        std::mem::take(
            &mut *CAPTURED_INITIAL_URLS
                .get_or_init(|| Mutex::new(Vec::new()))
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    };
    let _ = take_plugin_initial_urls();

    // Invalid or dangerous cold-start initial URLs must be filtered out before both plugins and session.
    for (idx, invalid) in [
        "javascript:alert(1)",
        "https://example.org:bad/",
        "https://example.org:99999/",
        "https:///path",
        "https://\\example.com/path",
        "https://[not-ipv6]/",
        "  impasto://detail/42  ",
        "content://com.example.provider/1",
    ]
    .into_iter()
    .enumerate()
    {
        let mut spec = test_script_spec(&format!("cold_invalid_{idx}.js"));
        spec.initial_url = Some(invalid.to_owned());
        let script = runtime.create_script_context(spec).expect("script");
        prepare_sync(&script).expect("prepare");
        let stats = loader.last_stats();
        assert!(
            stats
                .launch_urls
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty(),
            "session must not receive invalid cold-start initial_url: {invalid:?}"
        );
        assert_eq!(
            take_plugin_initial_urls(),
            vec![None],
            "plugin must observe None for invalid cold-start initial_url: {invalid:?}"
        );
    }

    // Valid cold-start initial URLs (including Unicode and percent-encoded inputs) still deliver cleanly.
    for (idx, valid) in [
        "https://例子.测试/路径?q=%E4%B8%AD%E6%96%87",
        "myapp://open/detail?ref=a%20b",
    ]
    .into_iter()
    .enumerate()
    {
        let mut spec = test_script_spec(&format!("cold_valid_{idx}.js"));
        spec.initial_url = Some(valid.to_owned());
        let script = runtime.create_script_context(spec).expect("script");
        prepare_sync(&script).expect("prepare");
        let stats = loader.last_stats();
        assert_eq!(
            stats
                .launch_urls
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_slice(),
            [valid],
            "session must receive valid cold-start initial_url: {valid:?}"
        );
        assert_eq!(
            take_plugin_initial_urls(),
            vec![Some(valid.to_owned())],
            "plugin must observe valid cold-start initial_url: {valid:?}"
        );
    }

    runtime.close_and_join().expect("shutdown");
}

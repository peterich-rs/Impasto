use super::*;

fn animated_opacity_tree() -> Arc<LayerTree> {
    use crate::motion::{AnimProp, Easing, Tween};
    use crate::text::MonoShaper;
    use crate::tree::Tree;

    let mut tree = Tree::new(MonoShaper::default());
    let root = tree.column(0.0).expect("root");
    let node = tree.opacity(200).expect("opacity");
    let child = tree.decorated([200, 40, 40, 255], 0.0).expect("child");
    tree.set_size(child, 64.0, 64.0).expect("size");
    tree.add_child(node, child).expect("add child");
    tree.add_child(root, node).expect("add node");
    tree.layout().expect("layout");
    tree.animate(
        node,
        AnimProp::Opacity,
        Box::new(Tween {
            from: 0.2,
            to: 0.9,
            duration_ms: 200.0,
            easing: Easing::Linear,
        }),
    );
    tree.record_layers().expect("record");
    let scene = tree.layer_tree();
    assert!(
        !scene.tracks.is_empty(),
        "expected compositor opacity track"
    );
    Arc::new(scene)
}

#[test]
fn compositor_mode_activates_per_surface_drives_raster_ticks_and_commits_handoff_snapshot() {
    struct AnimatedSession {
        tree: Arc<LayerTree>,
        frames: Arc<AtomicUsize>,
        commits: Arc<Mutex<Vec<f64>>>,
        again: Arc<AtomicBool>,
    }

    impl Session for AnimatedSession {
        fn metrics(&mut self, _: &Metrics) {}
        fn pointer(&mut self, _: PointerEvent) {}
        fn frame(&mut self, _: FrameTime) -> FrameOutput {
            self.frames.fetch_add(1, Ordering::AcqRel);
            let mut out = FrameOutput::unchanged();
            out.layers = Some(Arc::clone(&self.tree));
            out.again = self.again.load(Ordering::Acquire);
            out
        }
        fn commit_compositor_state(&mut self, snapshot: &crate::scene::CompositorSnapshot) {
            self.commits
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(snapshot.target_ms);
        }
    }

    struct Loader {
        tree: Arc<LayerTree>,
        frames: Arc<AtomicUsize>,
        commits: Arc<Mutex<Vec<f64>>>,
        again: Arc<AtomicBool>,
    }

    impl ProgramLoader for Loader {
        fn open(
            &self,
            _: &ProgramRequest,
            _: SessionOpen,
            _: ModuleConfig,
        ) -> Result<Box<dyn Session>, SessionError> {
            Ok(Box::new(AnimatedSession {
                tree: Arc::clone(&self.tree),
                frames: Arc::clone(&self.frames),
                commits: Arc::clone(&self.commits),
                again: Arc::clone(&self.again),
            }))
        }
    }

    let tree = animated_opacity_tree();
    let frames = Arc::new(AtomicUsize::new(0));
    let commits = Arc::new(Mutex::new(Vec::new()));
    let again = Arc::new(AtomicBool::new(true));
    let loader = Arc::new(Loader {
        tree: Arc::clone(&tree),
        frames: Arc::clone(&frames),
        commits: Arc::clone(&commits),
        again: Arc::clone(&again),
    });

    let runtime = RuntimeCore::create(
        RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(1).expect("non-zero"),
            },
            local_raster: true,
            config: HostConfig {
                compositor_enabled: true,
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
                w: 200.0,
                h: 200.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::clone(&presents),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surface");
    let script = runtime
        .create_script_context(test_script_spec("anim.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let _ = surface
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach");
    open_test_surface(&surface, &vsync);

    // 1. UI frame 1 submits animated LayerTree and hands vsync off to Raster CompositorMode.
    assert!(vsync.tick(0.0));
    wait_until(|| {
        presents.load(Ordering::Acquire) == 1
            && runtime.is_surface_compositor_running(surface.id())
            && vsync.is_armed()
    });
    assert_eq!(frames.load(Ordering::Acquire), 1);

    // 2. Compositor tick at 50ms presents on Raster WITHOUT calling Session::frame()!
    let phys_tok_1 = vsync.armed_token().expect("physical token 1");
    assert!(vsync.tick(50.0));
    wait_until(|| {
        presents.load(Ordering::Acquire) == 2
            && runtime.is_surface_compositor_running(surface.id())
            && vsync.armed_token().is_some_and(|tok| tok != phys_tok_1)
    });
    assert_eq!(
        frames.load(Ordering::Acquire),
        1,
        "compositor frame must run on Raster without waking UI Session::frame"
    );

    // 3. Compositor tick past animation end (300ms > 200ms) hands off back to UI,
    // commits CompositorSnapshot to Session, and arms a UI token.
    again.store(false, Ordering::Release);
    assert!(vsync.tick(300.0));
    wait_until(|| {
        !runtime.is_surface_compositor_running(surface.id())
            && vsync.is_armed()
            && !commits.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    });
    let committed = commits.lock().unwrap_or_else(|e| e.into_inner()).clone();
    assert!(
        !committed.is_empty(),
        "handoff must commit latest compositor snapshot to ScriptCore"
    );

    runtime.close_and_join().expect("shutdown");
}

#[test]
fn compositor_mode_respects_config_disabled_and_stops_atomically_on_lifecycle_and_teardown() {
    struct AlwaysAnimSession {
        tree: Arc<LayerTree>,
    }
    impl Session for AlwaysAnimSession {
        fn metrics(&mut self, _: &Metrics) {}
        fn pointer(&mut self, _: PointerEvent) {}
        fn frame(&mut self, _: FrameTime) -> FrameOutput {
            let mut out = FrameOutput::unchanged();
            out.layers = Some(Arc::clone(&self.tree));
            out.again = true;
            out
        }
    }
    struct Loader(Arc<LayerTree>);
    impl ProgramLoader for Loader {
        fn open(
            &self,
            _: &ProgramRequest,
            _: SessionOpen,
            _: ModuleConfig,
        ) -> Result<Box<dyn Session>, SessionError> {
            Ok(Box::new(AlwaysAnimSession {
                tree: Arc::clone(&self.0),
            }))
        }
    }

    let tree = animated_opacity_tree();

    // Part A: compositor_enabled = false never arms a Raster token.
    {
        let runtime = RuntimeCore::create(
            RuntimeSpec {
                execution_policy: ScriptExecutionPolicy::BackgroundPool {
                    max_lanes: NonZeroUsize::new(1).expect("non-zero"),
                },
                local_raster: true,
                config: HostConfig {
                    compositor_enabled: false,
                    devtools: embedder::DevtoolsConfig {
                        mode: embedder::DevtoolsMode::Disabled,
                        ..Default::default()
                    },
                    ..HostConfig::default()
                },
                ..RuntimeSpec::default()
            },
            Arc::new(Loader(Arc::clone(&tree))),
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
                    w: 200.0,
                    h: 200.0,
                },
                Arc::new(AtomicUsize::new(0)),
                Arc::clone(&presents),
                Arc::new(AtomicUsize::new(0)),
                None,
            ))
            .expect("surface");
        let script = runtime
            .create_script_context(test_script_spec("disabled.js"))
            .expect("script");
        prepare_sync(&script).expect("prepare");
        let _ = surface
            .attach_script(Arc::clone(&script), AttachScriptOptions::default())
            .expect("attach");
        open_test_surface(&surface, &vsync);
        assert!(vsync.tick(0.0));
        wait_until(|| presents.load(Ordering::Acquire) == 1 && vsync.is_armed());
        assert!(
            !runtime.is_surface_compositor_running(surface.id()),
            "compositor_enabled=false must keep vsync on UI tokens"
        );
        runtime.close_and_join().expect("shutdown");
    }

    // Part B: Verify atomic stop on Interrupt, Hidden/Paused, detach_script, begin_destroy, and evict_script.
    let runtime = RuntimeCore::create(
        RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(1).expect("non-zero"),
            },
            local_raster: true,
            config: HostConfig {
                compositor_enabled: true,
                devtools: embedder::DevtoolsConfig {
                    mode: embedder::DevtoolsMode::Disabled,
                    ..Default::default()
                },
                ..HostConfig::default()
            },
            ..RuntimeSpec::default()
        },
        Arc::new(Loader(Arc::clone(&tree))),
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
                w: 200.0,
                h: 200.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::clone(&presents),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surface");
    let script = runtime
        .create_script_context(test_script_spec("stop_order.js"))
        .expect("script");
    prepare_sync(&script).expect("prepare");
    let _ = surface
        .attach_script(Arc::clone(&script), AttachScriptOptions::default())
        .expect("attach");
    let native_id_1 = SurfaceId::fresh();
    surface.native_surface_ready(SurfaceTarget::new(
        native_id_1,
        NativePtr(std::ptr::null_mut()),
        surface.current_metrics(),
    ));
    wait_until(|| vsync.is_armed());

    let enter_compositor = |expected_presents: usize| {
        assert!(vsync.tick(0.0));
        wait_until(|| {
            presents.load(Ordering::Acquire) >= expected_presents
                && runtime.is_surface_compositor_running(surface.id())
                && vsync.is_armed()
        });
    };

    // 1. Interrupting pointer input stops CompositorMode and switches to UI token.
    enter_compositor(1);
    surface.post_command(PlatformCommand::Pointer(PointerEvent::new(
        Phase::Down,
        10.0,
        10.0,
        16.0,
    )));
    wait_until(|| !runtime.is_surface_compositor_running(surface.id()) && vsync.is_armed());

    // 2. WindowLifecycle::Hidden stops CompositorMode and cancels all vsync.
    enter_compositor(2);
    window.set_lifecycle(WindowLifecycle::Hidden);
    assert!(
        !runtime.is_surface_compositor_running(surface.id()),
        "Hidden must stop CompositorMode"
    );
    assert!(!vsync.is_armed(), "Hidden must cancel Raster & UI vsync");
    window.set_lifecycle(WindowLifecycle::Resumed);
    wait_until(|| vsync.is_armed());

    // 3. detach_script stops CompositorMode and cancels all vsync.
    enter_compositor(3);
    let detached = surface.detach_script(false).expect("detach");
    assert!(
        !runtime.is_surface_compositor_running(surface.id()),
        "detach_script must stop CompositorMode"
    );
    assert!(
        !vsync.is_armed(),
        "detach_script must cancel Raster & UI vsync"
    );
    let _ = surface
        .attach_script(detached, AttachScriptOptions::default())
        .expect("reattach");
    wait_until(|| vsync.is_armed());

    // 4. begin_destroy_native_surface stops CompositorMode and cancels all vsync.
    enter_compositor(4);
    let wait = surface.begin_destroy_native_surface(native_id_1);
    assert!(
        !runtime.is_surface_compositor_running(surface.id()),
        "begin_destroy_native_surface must stop CompositorMode"
    );
    assert!(
        !vsync.is_armed(),
        "begin_destroy_native_surface must cancel Raster & UI vsync"
    );
    wait.wait(native_id_1);
    let native_id_2 = SurfaceId::fresh();
    surface.native_surface_ready(SurfaceTarget::new(
        native_id_2,
        NativePtr(std::ptr::null_mut()),
        surface.current_metrics(),
    ));
    wait_until(|| vsync.is_armed());

    // 5. evict_script stops CompositorMode and cancels all vsync.
    enter_compositor(5);
    let report = surface.evict_script(false);
    assert!(report.evicted_script.is_some());
    assert!(
        !runtime.is_surface_compositor_running(surface.id()),
        "evict_script must stop CompositorMode"
    );
    assert!(
        !vsync.is_armed(),
        "evict_script must cancel Raster & UI vsync"
    );

    runtime.close_and_join().expect("shutdown");
}

#[cfg(any(debug_assertions, feature = "devtools-server"))]
#[test]
fn devtools_v2_routes_queries_by_focused_and_explicit_surface_and_cleans_up_overlays() {
    use crate::diagnostics::devtools_protocol::{
        BinaryEnvelopeHeader, BinaryMsgType, PROTOCOL_VERSION,
    };
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio_tungstenite::{connect_async, tungstenite::Message};

    struct DevtoolsFakeSession {
        tag: String,
        overlays: Arc<Mutex<Vec<Option<u64>>>>,
    }

    impl Session for DevtoolsFakeSession {
        fn metrics(&mut self, _: &Metrics) {}
        fn pointer(&mut self, _: PointerEvent) {}
        fn frame(&mut self, _: FrameTime) -> FrameOutput {
            FrameOutput {
                layers: Some(non_empty_layer_tree()),
                ..FrameOutput::unchanged()
            }
        }
        fn inspector_snapshot_limited(&self, _max_nodes: usize) -> Option<String> {
            Some(format!(r#"{{"tag":"{}"}}"#, self.tag))
        }
        fn devtools_eval(&mut self, source: &str) -> Result<String, String> {
            Ok(format!("{}:{source}", self.tag))
        }
        fn set_remote_overlay(&mut self, config: crate::session::RemoteOverlayConfig) {
            self.overlays
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(config.highlight.map(|id| id.to_raw()));
        }
    }

    struct Loader {
        overlays_a: Arc<Mutex<Vec<Option<u64>>>>,
        overlays_b: Arc<Mutex<Vec<Option<u64>>>>,
    }

    impl ProgramLoader for Loader {
        fn open(
            &self,
            request: &ProgramRequest,
            _: SessionOpen,
            _: ModuleConfig,
        ) -> Result<Box<dyn Session>, SessionError> {
            let overlays = if request.name == "a.js" {
                Arc::clone(&self.overlays_a)
            } else {
                Arc::clone(&self.overlays_b)
            };
            Ok(Box::new(DevtoolsFakeSession {
                tag: request.name.clone(),
                overlays,
            }))
        }
    }

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";
    let discovery = tempfile::tempdir().expect("tempdir");
    let discovery_dir = discovery.path().join("devtools");
    let overlays_a = Arc::new(Mutex::new(Vec::new()));
    let overlays_b = Arc::new(Mutex::new(Vec::new()));
    let loader = Arc::new(Loader {
        overlays_a: Arc::clone(&overlays_a),
        overlays_b: Arc::clone(&overlays_b),
    });

    let config = HostConfig {
        dump_path: Some("/tmp/devtools-test-dump.png".to_owned()),
        devtools: embedder::DevtoolsConfig {
            mode: embedder::DevtoolsMode::Enabled,
            port: None,
            token: None,
            console_eval: true,
            discovery_dir: Some(discovery_dir.clone()),
            ..Default::default()
        },
        ..HostConfig::default()
    };
    let runtime = RuntimeCore::create(
        RuntimeSpec {
            execution_policy: ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new(2).expect("non-zero"),
            },
            local_raster: true,
            app_display_name: Some("MultiWinDevTools".to_owned()),
            config,
            ..RuntimeSpec::default()
        },
        loader,
    )
    .expect("runtime");

    assert!(runtime.diagnostics().is_some());
    assert_eq!(
        runtime.config().dump_path.as_deref(),
        Some("/tmp/devtools-test-dump.png")
    );
    let addr = runtime.devtools_addr().expect("devtools server listening");
    let sessions_dir = discovery_dir.join("sessions");
    let reg_entry: crate::diagnostics::devtools_protocol::LocalSessionEntry =
        std::fs::read_dir(&sessions_dir)
            .expect("sessions dir")
            .filter_map(Result::ok)
            .find_map(|entry| {
                let bytes = std::fs::read(entry.path()).ok()?;
                let parsed: crate::diagnostics::devtools_protocol::LocalSessionEntry =
                    serde_json::from_slice(&bytes).ok()?;
                (parsed.port == addr.port()).then_some(parsed)
            })
            .expect("published discovery entry");
    let token = reg_entry.token;
    assert_eq!(reg_entry.app_name, "MultiWinDevTools");
    let _ = TOKEN;

    let vsync = Arc::new(TestVsync::default());
    let window = runtime
        .create_window(test_window_spec(
            Arc::clone(&vsync) as Arc<dyn Vsync>,
            WindowSpaceInsets::default(),
            Arc::new(RecordingCallbacks::new()),
        ))
        .expect("window");
    let surf_a = window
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
        .expect("surf_a");
    let surf_b = window
        .create_surface(test_surface_spec(
            Rect {
                x: 300.0,
                y: 0.0,
                w: 300.0,
                h: 300.0,
            },
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            None,
        ))
        .expect("surf_b");

    let script_a = runtime
        .create_script_context(test_script_spec("a.js"))
        .expect("script_a");
    let script_b = runtime
        .create_script_context(test_script_spec("b.js"))
        .expect("script_b");
    prepare_sync(&script_a).expect("prepare a");
    prepare_sync(&script_b).expect("prepare b");
    let _ = surf_a
        .attach_script(Arc::clone(&script_a), AttachScriptOptions::default())
        .expect("attach a");
    let _ = surf_b
        .attach_script(Arc::clone(&script_b), AttachScriptOptions::default())
        .expect("attach b");
    surf_a.request_focus();

    let client_pool = crate::host::WorkerPool::new().expect("client pool");
    let surf_a_id = surf_a.id().0;
    let surf_b_id = surf_b.id().0;
    client_pool.handle().block_on(async move {
        let url = format!("ws://{addr}/devtools");
        let (mut socket, _) = connect_async(&url).await.expect("connect");

        async fn rpc_json(
            socket: &mut tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
            id: u64,
            method: &str,
            params: Value,
        ) -> Value {
            socket
                .send(Message::Text(
                    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
                        .to_string()
                        .into(),
                ))
                .await
                .expect("send");
            loop {
                let msg = tokio::time::timeout(Duration::from_secs(2), socket.next())
                    .await
                    .expect("timeout")
                    .expect("stream")
                    .expect("ok");
                if let Message::Text(text) = msg {
                    let val: Value = serde_json::from_str(&text).expect("json");
                    if val["id"] == id {
                        return val;
                    }
                }
            }
        }

        async fn rpc_bin(
            socket: &mut tokio_tungstenite::WebSocketStream<
                tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
            >,
            id: u64,
            method: &str,
            params: Value,
        ) -> String {
            socket
                .send(Message::Text(
                    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
                        .to_string()
                        .into(),
                ))
                .await
                .expect("send");
            loop {
                let msg = tokio::time::timeout(Duration::from_secs(2), socket.next())
                    .await
                    .expect("timeout")
                    .expect("stream")
                    .expect("ok");
                if let Message::Binary(bytes) = msg {
                    let (header, payload) = BinaryEnvelopeHeader::decode(&bytes).expect("decode");
                    if header.request_id == id {
                        assert_eq!(header.msg_type, BinaryMsgType::ViewSnapshot);
                        return String::from_utf8(payload.to_vec()).expect("utf8");
                    }
                }
            }
        }

        let auth = rpc_json(
            &mut socket,
            1,
            "authenticate",
            json!({ "version": PROTOCOL_VERSION, "token": token }),
        )
        .await;
        assert_eq!(auth["result"]["session"]["app_name"], "MultiWinDevTools");

        // Focused surface is surf_a.
        let snap_focused_a = rpc_bin(&mut socket, 2, "view.snapshot", json!({})).await;
        assert_eq!(snap_focused_a, r#"{"tag":"a.js"}"#);

        // Switch focus to surf_b -> default target follows focus.
        surf_b.request_focus();
        let snap_focused_b = rpc_bin(&mut socket, 3, "view.snapshot", json!({})).await;
        assert_eq!(snap_focused_b, r#"{"tag":"b.js"}"#);

        // Explicit surface_id overrides focus and routes directly to surf_a.
        let snap_explicit_a = rpc_bin(
            &mut socket,
            4,
            "view.snapshot",
            json!({ "surface_id": surf_a_id }),
        )
        .await;
        assert_eq!(snap_explicit_a, r#"{"tag":"a.js"}"#);

        // js.eval on explicit surf_b.
        let eval_b = rpc_json(
            &mut socket,
            5,
            "js.eval",
            json!({ "surface_id": surf_b_id, "source": "1+1" }),
        )
        .await;
        assert_eq!(eval_b["result"]["result"], "b.js:1+1");

        // Set overlay on explicit surf_a, then disconnect -> ClearOverlay must fire automatically!
        let overlay = rpc_json(
            &mut socket,
            6,
            "view.set_overlay",
            json!({ "surface_id": surf_a_id, "highlight_node": "42" }),
        )
        .await;
        assert_eq!(overlay["result"], json!(true));
        drop(socket);
    });

    wait_until(|| {
        let log = overlays_a.lock().unwrap_or_else(|e| e.into_inner());
        log.as_slice() == [Some(42), None]
    });
    assert!(
        overlays_b
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    );

    runtime.close_and_join().expect("shutdown");
}

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use embedder::plugin::os::{ChannelError, NativeChannel};
use embedder::types::{
    BackGesture, ImageDecoder, Insets, Lifecycle, Metrics, PixelSize, PlatformSettings, Rect,
};
use embedder::{
    AttachScriptOptions, BootError, EngineBackendFactory, FrameRateHint, FrameTime, FrameToken,
    ManualTaskRunner, MemoryPressureLevel, NativePtr, PlatformCommand, PluginServices, Presented,
    ProgramRequest, RuntimeSpec, ScriptEvictionPolicy, ScriptExecutionPolicy, ScriptSpec,
    ScriptState, Services, SessionError, SnapshotTierKind, Surface, SurfaceId, SurfaceSpec,
    SurfaceTarget, TaskRunner, Vsync, WindowCallbacks, WindowLifecycle, WindowSpaceInsets,
    WindowSpec,
};

use super::HostEngineBackendFactory;
use super::script_core::ScriptCore;
use crate::input::{Phase, PointerEvent, PointerHistory, PointerSample};
use crate::scene::{HiddenImageDemand, Layer, LayerId, LayerKind, LayerTree, Picture, PictureId};
use crate::session::{FrameOutput, ModuleConfig, ProgramLoader, Session, SessionOpen};

#[derive(Default)]
struct TestVsyncState {
    sink: Option<Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>>,
    armed: Option<(FrameToken, FrameRateHint)>,
}

#[derive(Default)]
struct TestVsync {
    state: Mutex<TestVsyncState>,
}

impl TestVsync {
    fn is_armed(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .armed
            .is_some()
    }

    fn tick(&self, target_ms: f64) -> bool {
        let (sink, token) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let Some((token, _)) = state.armed.take() else {
                return false;
            };
            (state.sink.clone(), token)
        };
        if let Some(sink) = sink {
            sink(token, FrameTime::at(target_ms));
            true
        } else {
            false
        }
    }
}

impl Vsync for TestVsync {
    fn bind(&self, sink: Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).sink = Some(sink);
    }

    fn request_frame(&self, token: FrameToken) {
        self.request_frame_with_rate(token, FrameRateHint::Display);
    }

    fn request_frame_with_rate(&self, token: FrameToken, hint: FrameRateHint) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).armed = Some((token, hint));
    }

    fn cancel_if_token(&self, token: FrameToken) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.armed.is_some_and(|(armed, _)| armed == token) {
            state.armed = None;
        }
    }
}

struct TestDecoder;
impl ImageDecoder for TestDecoder {
    fn decode(&self, _source: &str) -> Result<embedder::ImageHandle, embedder::ImageError> {
        Err(embedder::ImageError::Missing)
    }

    fn decode_bytes(
        &self,
        _source: &str,
        _bytes: &[u8],
    ) -> Result<embedder::ImageHandle, embedder::ImageError> {
        Err(embedder::ImageError::Missing)
    }
}

struct TestServices {
    pv_clears: Arc<AtomicUsize>,
    ime_hides: Arc<AtomicUsize>,
    exit_requests: Arc<AtomicUsize>,
}

impl Default for TestServices {
    fn default() -> Self {
        Self {
            pv_clears: Arc::new(AtomicUsize::new(0)),
            ime_hides: Arc::new(AtomicUsize::new(0)),
            exit_requests: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl Services for TestServices {
    fn font(&self, _family: &str) -> Option<&[u8]> {
        None
    }

    fn apply_ime(&self, update: &embedder::types::ImeUpdate) {
        if matches!(update, embedder::types::ImeUpdate::Hide) {
            self.ime_hides.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn platform_views(
        &self,
        _surface: SurfaceId,
        views: &[embedder::types::PlatformViewPlacement],
    ) {
        if views.is_empty() {
            self.pv_clears.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn request_exit(&self) {
        self.exit_requests.fetch_add(1, Ordering::Relaxed);
    }
}

struct RecordingCallbacks {
    back_enabled: AtomicBool,
    unhandled_backs: AtomicUsize,
}

impl RecordingCallbacks {
    fn new() -> Self {
        Self {
            back_enabled: AtomicBool::new(false),
            unhandled_backs: AtomicUsize::new(0),
        }
    }
}

impl WindowCallbacks for RecordingCallbacks {
    fn back_enabled_changed(&self, enabled: bool) {
        self.back_enabled.store(enabled, Ordering::Release);
    }

    fn unhandled_back(&self) {
        self.unhandled_backs.fetch_add(1, Ordering::Relaxed);
    }
}

struct TestSurface {
    presents: Arc<AtomicUsize>,
    closes: Arc<AtomicUsize>,
}

impl Surface for TestSurface {
    fn present(
        &mut self,
        _raster: &mut dyn embedder::RasterBackendHost,
        _pixels: PixelSize,
    ) -> Result<Presented, embedder::types::Status> {
        self.presents.fetch_add(1, Ordering::Relaxed);
        Ok(Presented::Continue)
    }

    fn close(&mut self, _raster: &mut dyn embedder::RasterBackendHost) {
        self.closes.fetch_add(1, Ordering::Relaxed);
    }
}

fn non_empty_layer_tree() -> Arc<LayerTree> {
    let mut tree = LayerTree::empty();
    tree.pictures.push(Arc::new(Picture::new(
        PictureId(1),
        1,
        (0.0, 0.0),
        Arc::from([]),
    )));
    tree.layers.push(Layer {
        kind: LayerKind::Picture {
            picture: PictureId(1),
        },
        parent: None,
        first_child: None,
        next: None,
    });
    tree.root = LayerId(0);
    Arc::new(tree)
}

struct FakeSessionStats {
    frames: AtomicUsize,
    gcs: AtomicUsize,
    backs: AtomicUsize,
    state_changes: AtomicUsize,
    handoff_prepared: AtomicBool,
    handoff_finished: AtomicBool,
    emit_empty_frames: AtomicBool,
    last_width: Mutex<f32>,
    pointers: Mutex<Vec<Phase>>,
    move_history_lens: Mutex<Vec<usize>>,
    image_demand: Mutex<Option<String>>,
    dropped: AtomicBool,
}

impl FakeSessionStats {
    fn new() -> Self {
        Self {
            frames: AtomicUsize::new(0),
            gcs: AtomicUsize::new(0),
            backs: AtomicUsize::new(0),
            state_changes: AtomicUsize::new(0),
            handoff_prepared: AtomicBool::new(false),
            handoff_finished: AtomicBool::new(false),
            emit_empty_frames: AtomicBool::new(false),
            last_width: Mutex::new(0.0),
            pointers: Mutex::new(Vec::new()),
            move_history_lens: Mutex::new(Vec::new()),
            image_demand: Mutex::new(None),
            dropped: AtomicBool::new(false),
        }
    }
}

struct FakeSession {
    stats: Arc<FakeSessionStats>,
    want_frame: bool,
}

impl Drop for FakeSession {
    fn drop(&mut self) {
        self.stats.dropped.store(true, Ordering::Release);
    }
}

impl Session for FakeSession {
    fn prepare_platform_handoff(&mut self) -> bool {
        self.stats.handoff_prepared.store(true, Ordering::Release);
        true
    }

    fn finish_platform_handoff(&mut self) {
        self.stats.handoff_finished.store(true, Ordering::Release);
    }

    fn metrics(&mut self, metrics: &Metrics) {
        *self
            .stats
            .last_width
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = metrics.width;
        self.want_frame = true;
    }

    fn pointer(&mut self, event: PointerEvent) {
        self.stats
            .pointers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(event.phase);
    }

    fn pointer_moves(&mut self, event: PointerEvent, history: &[PointerSample]) {
        self.stats
            .pointers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(event.phase);
        self.stats
            .move_history_lens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(history.len());
    }

    fn back_gesture(&mut self, _event: BackGesture) -> bool {
        self.stats.backs.fetch_add(1, Ordering::Relaxed);
        true
    }

    fn window_state_changed(&mut self, _key: String) {
        self.stats.state_changes.fetch_add(1, Ordering::Relaxed);
    }

    fn wants_frame(&mut self) -> bool {
        std::mem::take(&mut self.want_frame)
    }

    fn frame(&mut self, _time: FrameTime) -> FrameOutput {
        self.stats.frames.fetch_add(1, Ordering::Relaxed);
        let demand = self
            .stats
            .image_demand
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let layers = if self.stats.emit_empty_frames.load(Ordering::Acquire) {
            Arc::new(LayerTree::empty())
        } else if let Some(source) = demand {
            let mut tree = (*non_empty_layer_tree()).clone();
            tree.hidden_image_demands.push(HiddenImageDemand {
                source: Arc::from(source),
                required: true,
                extent: None,
            });
            Arc::new(tree)
        } else {
            non_empty_layer_tree()
        };
        FrameOutput {
            layers: Some(layers),
            ..FrameOutput::unchanged()
        }
    }

    fn run_js_gc(&mut self) -> Option<crate::session::JsGcResult> {
        self.stats.gcs.fetch_add(1, Ordering::Relaxed);
        None
    }
}

struct FakeLoader {
    stats: Mutex<Vec<Arc<FakeSessionStats>>>,
    fail_on_name: Option<String>,
    panic_on_name: Option<String>,
}

impl FakeLoader {
    fn new() -> Self {
        Self {
            stats: Mutex::new(Vec::new()),
            fail_on_name: None,
            panic_on_name: None,
        }
    }

    fn last_stats(&self) -> Arc<FakeSessionStats> {
        self.stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last()
            .cloned()
            .expect("stats recorded")
    }
}

impl ProgramLoader for FakeLoader {
    fn open(
        &self,
        request: &ProgramRequest,
        _open: SessionOpen,
        _config: ModuleConfig,
    ) -> Result<Box<dyn Session>, SessionError> {
        if self.panic_on_name.as_deref() == Some(request.name.as_str()) {
            panic!("intentional loader panic");
        }
        if self.fail_on_name.as_deref() == Some(request.name.as_str()) {
            return Err(SessionError::Runtime);
        }
        let stats = Arc::new(FakeSessionStats::new());
        self.stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::clone(&stats));
        Ok(Box::new(FakeSession {
            stats,
            want_frame: true,
        }))
    }
}

fn test_script_spec(name: &str) -> ScriptSpec {
    ScriptSpec {
        program: ProgramRequest {
            name: name.to_owned(),
            bytes: Vec::new(),
            bytecode: false,
            modules: None,
            trace: false,
        },
        decoder: Arc::new(TestDecoder),
        plugin_services: PluginServices::default(),
        initial_url: None,
        shared_state_group: None,
        enable_devtools: false,
        devtools_source_map: None,
    }
}

fn test_window_spec(
    vsync: Arc<dyn Vsync>,
    insets: WindowSpaceInsets,
    callbacks: Arc<dyn WindowCallbacks>,
) -> WindowSpec {
    WindowSpec {
        vsync,
        platform_runner: None,
        initial_lifecycle: WindowLifecycle::Resumed,
        initial_focus: true,
        initial_settings: PlatformSettings::default(),
        initial_insets: insets,
        native_channel: None,
        native_events: None,
        #[cfg(target_os = "android")]
        android: None,
        callbacks,
    }
}

fn test_surface_spec(
    bounds: Rect,
    opens: Arc<AtomicUsize>,
    presents: Arc<AtomicUsize>,
    closes: Arc<AtomicUsize>,
    restored: Option<String>,
) -> SurfaceSpec {
    SurfaceSpec {
        initial_bounds_in_window: bounds,
        initial_pixels: embedder::pixel_size(Metrics::new(bounds.w, bounds.h, 1.0)),
        initial_backdrop_argb: 0xFF181A1F,
        services: Box::new(TestServices::default()),
        open_surface: Box::new(move |_raster, _target| {
            opens.fetch_add(1, Ordering::AcqRel);
            Ok(Box::new(TestSurface {
                presents: Arc::clone(&presents),
                closes: Arc::clone(&closes),
            }))
        }),
        shared_state_group: None,
        restored_state: restored,
    }
}

fn prepare_sync(script: &Arc<dyn embedder::ScriptHandle>) -> Result<(), BootError> {
    let (tx, rx) = mpsc::sync_channel::<Result<(), BootError>>(1);
    script.prepare(Box::new(move |res| {
        let _ = tx.send(res);
    }));
    rx.recv_timeout(Duration::from_secs(5))
        .expect("prepare returned")
}

#[track_caller]
fn wait_until(mut predicate: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !predicate() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(predicate(), "condition did not become true within timeout");
}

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
    surf1.native_surface_ready(SurfaceTarget::new(
        SurfaceId::fresh(),
        NativePtr(std::ptr::null_mut()),
        surf1.current_metrics(),
    ));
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
    surf2.native_surface_ready(SurfaceTarget::new(
        SurfaceId::fresh(),
        NativePtr(std::ptr::null_mut()),
        surf2.current_metrics(),
    ));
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

    assert!(vsync.tick(16.0));
    wait_until(|| calls_a.load(Ordering::Acquire) >= 1 && calls_b.load(Ordering::Acquire) >= 1);
    assert_eq!(calls_a.load(Ordering::Acquire), 1);
    assert_eq!(calls_b.load(Ordering::Acquire), 1);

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
    assert!(vsync.is_armed());
    assert!(vsync.tick(16.0));
    wait_until(|| stats.frames.load(Ordering::Acquire) >= 1);

    runtime.close_and_join().expect("shutdown");
}

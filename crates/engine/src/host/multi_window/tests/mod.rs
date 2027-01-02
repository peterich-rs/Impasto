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
    HostConfig, ManualTaskRunner, MemoryPressureLevel, NativePtr, PlatformCommand, PluginServices,
    Presented, ProgramRequest, RuntimeHandle, RuntimeSpec, ScriptEvictionPolicy,
    ScriptExecutionPolicy, ScriptSpec, ScriptState, Services, SessionError, SnapshotTierKind,
    Surface, SurfaceHandle, SurfaceId, SurfaceSpec, SurfaceTarget, TaskHandle, TaskQueueId,
    TaskRunner, Vsync, WindowCallbacks, WindowLifecycle, WindowSpaceInsets, WindowSpec,
};

use super::HostEngineBackendFactory;
use super::runtime_core::RuntimeCore;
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

    fn armed_token(&self) -> Option<FrameToken> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .armed
            .map(|(token, _)| token)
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
    opened_urls: Mutex<Vec<String>>,
}

impl RecordingCallbacks {
    fn new() -> Self {
        Self {
            back_enabled: AtomicBool::new(false),
            unhandled_backs: AtomicUsize::new(0),
            opened_urls: Mutex::new(Vec::new()),
        }
    }

    fn take_opened_urls(&self) -> Vec<String> {
        std::mem::take(&mut *self.opened_urls.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

impl WindowCallbacks for RecordingCallbacks {
    fn back_enabled_changed(&self, enabled: bool) {
        self.back_enabled.store(enabled, Ordering::Release);
    }

    fn unhandled_back(&self) {
        self.unhandled_backs.fetch_add(1, Ordering::Relaxed);
    }

    fn open_url(&self, url: &str) {
        self.opened_urls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(url.to_owned());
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
    launch_urls: Mutex<Vec<String>>,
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
            launch_urls: Mutex::new(Vec::new()),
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

    fn set_launch_url(&mut self, url: &str) {
        self.stats
            .launch_urls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(url.to_owned());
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

fn open_test_surface(surface: &Arc<dyn SurfaceHandle>, vsync: &TestVsync) {
    surface.native_surface_ready(SurfaceTarget::new(
        SurfaceId::fresh(),
        NativePtr(std::ptr::null_mut()),
        surface.current_metrics(),
    ));
    wait_until(|| vsync.is_armed());
}

fn open_test_surface_no_wait(surface: &Arc<dyn SurfaceHandle>) {
    surface.native_surface_ready(SurfaceTarget::new(
        SurfaceId::fresh(),
        NativePtr(std::ptr::null_mut()),
        surface.current_metrics(),
    ));
}

mod compositor_and_devtools;
mod input_and_plugins;
mod lifecycle_and_handoff;
mod surface_and_recovery;

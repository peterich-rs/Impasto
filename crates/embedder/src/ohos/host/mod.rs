//! OHOS 4-object runtime handles (`OhosRuntimeObj`, `OhosSharedStateGroupObj`,
//! `OhosWindowObj`, `OhosSurfaceObj`, `OhosScriptObj`), `OH_ArkUI_SurfaceHolder`
//! and `OH_NativeXComponent` surface binding, and `OH_NativeBuffer` frame leasing.
//!
//! Zero global `HOSTS`, `WINDOW_SESSIONS`, or `SHARED_RUNTIME` tables — all N-API
//! handles are caller-owned opaque `Arc` pointers managed via [`crate::ffi_handles`].

use std::collections::HashMap;
use std::ffi::c_void;
use std::num::NonZeroUsize;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

use crate::ffi_handles::{arc_clone_i64, arc_into_i64, arc_take_i64};
use crate::plugin::os::{NativeChannel, NativeEventChannel};
use crate::types::{
    HardwareBufferHandle, Insets, Metrics, PixelSize, PlatformSettings, Rect, Status,
};
use crate::{
    AppPaths, GpuImageBox, HostConfig, NativePtr, PlatformCommand, PlatformCommandSink,
    PluginServices, Poster, ProgramRequest, RasterBackendHost, RuntimeHandle, RuntimeSpec,
    ScriptEvictionPolicy, ScriptExecutionPolicy, ScriptHandle, ScriptSpec, SessionError,
    SharedStateGroup, SurfaceHandle, SurfaceId, SurfaceSpec, SurfaceTarget, Vsync, WindowCallbacks,
    WindowHandle, WindowLifecycle, WindowSpaceInsets, WindowSpec, installed_backend_factory,
    pixel_size,
};

use super::assets::{OhosAssetDecoder, OhosAssets, load_script};
use super::bridge::{
    FONT_FAMILY, OhosBridge, OhosCallbackReceiver, OhosServices, load_default_font,
};
use super::display_mgr::{OhosDisplayObserver, query_current_display};
use super::experimental::{ExperimentalOpenGtxSession, pin_current_thread_to_little_cores};
use super::input;
use super::main_runner::{MainDispatcher, init_main_dispatcher, main_runner};
use super::media_camera::OhosMediaManager;
use super::native_plugins::try_handle_peripheral;
use super::ndk::{
    ARKUI_UIINPUTEVENT_TYPE_AXIS, ArkUiInputEvent, ArkUiNodeHandle, ArkUiSurfaceCallback,
    ArkUiSurfaceHolder, ExpectedRateRange, OhosNdkVTable,
};
use super::surface::{OhosNativeWindow, Renderer};
use super::sys;
use super::vsync::{OhosFrameClock, OhosVsyncConfig, OhosVsyncDriver};
use super::{insets_in_points, scene_point};

pub(crate) struct Viewport {
    pub(crate) x_px: f32,
    pub(crate) y_px: f32,
    pub(crate) width_px: i32,
    pub(crate) height_px: i32,
    pub(crate) density: f32,
    pub(crate) pad_left: i32,
    pub(crate) pad_top: i32,
    pub(crate) pad_right: i32,
    pub(crate) pad_bottom: i32,
    pub(crate) ime_left: i32,
    pub(crate) ime_top: i32,
    pub(crate) ime_right: i32,
    pub(crate) ime_bottom: i32,
    pub(crate) gestures: [i32; 4],
}

pub(crate) struct SurfaceWindow {
    pub(crate) native: OhosNativeWindow,
    pub(crate) id: Option<SurfaceId>,
    pub(crate) pixels: PixelSize,
}

pub(crate) struct UiState {
    pub(crate) window: Option<SurfaceWindow>,
    pub(crate) viewport: Option<Viewport>,
    pub(crate) density: f32,
    pub(crate) ime_bottom: i32,
    pub(crate) xcomponent_id: Option<String>,
}

impl UiState {
    fn new(density: f32) -> Self {
        Self {
            window: None,
            viewport: None,
            density,
            ime_bottom: 0,
            xcomponent_id: None,
        }
    }
}

struct SurfaceHolderBinding {
    holder: ArkUiSurfaceHolder,
    callback: ArkUiSurfaceCallback,
    user_data: *mut Weak<OhosSurfaceObj>,
    _node: ArkUiNodeHandle,
}

// SAFETY: Managed strictly under `OhosSurfaceObj::surface_holder` Mutex and disposed on close.
unsafe impl Send for SurfaceHolderBinding {}

impl Drop for SurfaceHolderBinding {
    fn drop(&mut self) {
        if let Some(fns) = OhosNdkVTable::get().surface_holder.as_ref() {
            // SAFETY: `holder` and `callback` were created by `SurfaceHolderFns`.
            unsafe {
                if !self.holder.is_null() && !self.callback.is_null() {
                    let _ = (fns.remove_callback)(self.holder, self.callback);
                }
                if !self.callback.is_null() {
                    (fns.callback_dispose)(self.callback);
                }
                if !self.holder.is_null() {
                    (fns.dispose)(self.holder);
                }
            }
        }
        if !self.user_data.is_null() {
            // SAFETY: `user_data` was created by `Box::into_raw` in `attach_surface_holder` and
            // `remove_callback` + `dispose` above guarantees no more callbacks will read it.
            unsafe {
                drop(Box::from_raw(self.user_data));
            }
            self.user_data = std::ptr::null_mut();
        }
    }
}

pub(crate) struct OhosRuntimeObj {
    pub(crate) runtime: Arc<dyn RuntimeHandle>,
    pub(crate) dispatcher: Arc<MainDispatcher>,
    pub(crate) assets: Arc<OhosAssets>,
    pub(crate) font: Arc<OnceLock<Arc<[u8]>>>,
    pub(crate) document_dir: Option<PathBuf>,
    pub(crate) cache_dir: Option<PathBuf>,
    pub(crate) downloads_dir: Option<PathBuf>,
    pub(crate) renderer: Renderer,
    pub(crate) image_dma: bool,
    pub(crate) vsync_config: OhosVsyncConfig,
    pub(crate) experimental_opengtx: bool,
    pub(crate) receiver: Arc<OhosCallbackReceiver>,
    pub(crate) native_channel: NativeChannel,
    pub(crate) native_events: NativeEventChannel,
}

pub(crate) struct OhosSharedStateGroupObj {
    pub(crate) group: SharedStateGroup,
}

pub(crate) struct OhosWindowObj {
    pub(crate) window: Arc<dyn WindowHandle>,
    pub(crate) dispatcher: Arc<MainDispatcher>,
    pub(crate) assets: Arc<OhosAssets>,
    pub(crate) font: Arc<OnceLock<Arc<[u8]>>>,
    pub(crate) document_dir: Option<PathBuf>,
    pub(crate) clock: Arc<OhosFrameClock>,
    pub(crate) vsync_driver: Arc<OhosVsyncDriver>,
    pub(crate) window_id: AtomicI32,
    pub(crate) receiver: Arc<OhosCallbackReceiver>,
    pub(crate) native_channel: NativeChannel,
    pub(crate) native_events: NativeEventChannel,
    pub(crate) density: Arc<Mutex<f32>>,
    pub(crate) media: Arc<OhosMediaManager>,
    pub(crate) active_poster: Arc<Mutex<Option<Poster>>>,
    _display_observer: OhosDisplayObserver,
    _experimental_opengtx: Option<ExperimentalOpenGtxSession>,
}

pub(crate) struct OhosSurfaceObj {
    pub(crate) surface: Arc<dyn SurfaceHandle>,
    pub(crate) bridge: Arc<OhosBridge>,
    pub(crate) vsync_driver: Arc<OhosVsyncDriver>,
    pub(crate) ui: Mutex<UiState>,
    modifier_tracker: Mutex<input::OhosModifierTracker>,
    surface_holder: Mutex<Option<SurfaceHolderBinding>>,
    #[cfg(debug_assertions)]
    pub(crate) development: Mutex<Option<crate::dev_channel::Server>>,
}

pub(crate) struct OhosScriptObj {
    pub(crate) script: Arc<dyn ScriptHandle>,
    pub(crate) receiver: Arc<OhosCallbackReceiver>,
}

struct SurfacePosterSink {
    surface: Weak<dyn SurfaceHandle>,
}

impl PlatformCommandSink for SurfacePosterSink {
    fn post(&self, command: PlatformCommand) {
        if let Some(surface) = self.surface.upgrade() {
            surface.post_command(command);
        }
    }

    #[cfg(debug_assertions)]
    fn post_development(&self, command: PlatformCommand) -> bool {
        self.surface
            .upgrade()
            .is_some_and(|surface| surface.post_development(command))
    }
}

impl OhosSurfaceObj {
    pub(crate) fn ui<T>(&self, body: impl FnOnce(&mut UiState) -> T) -> T {
        let mut ui = self.ui.lock().unwrap_or_else(|e| e.into_inner());
        body(&mut ui)
    }

    pub(crate) fn poster(&self) -> Poster {
        Poster::new(Arc::new(SurfacePosterSink {
            surface: Arc::downgrade(&self.surface),
        }))
    }
}

pub(crate) struct RuntimeConfig {
    pub(crate) renderer: Renderer,
    pub(crate) execution_policy: i32,
    pub(crate) max_lanes: i32,
    pub(crate) eviction_policy: i32,
    pub(crate) max_background_contexts: i32,
    pub(crate) document_dir: Option<PathBuf>,
    pub(crate) cache_dir: Option<PathBuf>,
    pub(crate) downloads_dir: Option<PathBuf>,
    pub(crate) vsync_config: OhosVsyncConfig,
    pub(crate) adaptive_direct_present: bool,
    pub(crate) incremental_present: bool,
    pub(crate) image_dma: bool,
    pub(crate) fps_reporter: bool,
    pub(crate) experimental_opengtx: bool,
    pub(crate) experimental_little_core_affinity: bool,
}

pub(crate) fn runtime_handle(handle: i64) -> Option<Arc<OhosRuntimeObj>> {
    // SAFETY: caller supplies 0 or a live handle from `create_runtime`.
    unsafe { arc_clone_i64(handle) }
}

pub(crate) fn take_runtime_handle(handle: i64) -> Option<Arc<OhosRuntimeObj>> {
    // SAFETY: caller transfers unique ownership of `handle` on close.
    unsafe { arc_take_i64(handle) }
}

pub(crate) fn state_group_handle(handle: i64) -> Option<Arc<OhosSharedStateGroupObj>> {
    // SAFETY: caller supplies 0 or a live handle from `create_shared_state_group`.
    unsafe { arc_clone_i64(handle) }
}

pub(crate) fn take_state_group_handle(handle: i64) -> Option<Arc<OhosSharedStateGroupObj>> {
    // SAFETY: caller transfers unique ownership of `handle` on close.
    unsafe { arc_take_i64(handle) }
}

pub(crate) fn window_handle(handle: i64) -> Option<Arc<OhosWindowObj>> {
    // SAFETY: caller supplies 0 or a live handle from `create_window`.
    unsafe { arc_clone_i64(handle) }
}

pub(crate) fn take_window_handle(handle: i64) -> Option<Arc<OhosWindowObj>> {
    // SAFETY: caller transfers unique ownership of `handle` on close.
    unsafe { arc_take_i64(handle) }
}

pub(crate) fn surface_handle(handle: i64) -> Option<Arc<OhosSurfaceObj>> {
    // SAFETY: caller supplies 0 or a live handle from `create_surface`.
    unsafe { arc_clone_i64(handle) }
}

pub(crate) fn take_surface_handle(handle: i64) -> Option<Arc<OhosSurfaceObj>> {
    // SAFETY: caller transfers unique ownership of `handle` on close.
    unsafe { arc_take_i64(handle) }
}

pub(crate) fn script_handle(handle: i64) -> Option<Arc<OhosScriptObj>> {
    // SAFETY: caller supplies 0 or a live handle from `create_script_context`.
    unsafe { arc_clone_i64(handle) }
}

pub(crate) fn take_script_handle(handle: i64) -> Option<Arc<OhosScriptObj>> {
    // SAFETY: caller transfers unique ownership of `handle` on close.
    unsafe { arc_take_i64(handle) }
}

struct XComponentSlot {
    binding_id: u64,
    component: usize,
    pending_window: Option<(OhosNativeWindow, PixelSize)>,
    surface: Option<Weak<OhosSurfaceObj>>,
}

static XCOMPONENTS: LazyLock<Mutex<HashMap<String, XComponentSlot>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static COMPONENT_TO_ID: LazyLock<Mutex<HashMap<usize, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_BINDING_ID: AtomicU64 = AtomicU64::new(1);

static XCOMPONENT_CALLBACK: OnceLock<sys::OH_NativeXComponent_Callback> = OnceLock::new();
static MOUSE_CALLBACK: OnceLock<sys::OH_NativeXComponent_MouseEvent_Callback> = OnceLock::new();

struct OhosWindowCallbacks {
    receiver: Arc<OhosCallbackReceiver>,
    back_enabled: Arc<AtomicBool>,
}

impl WindowCallbacks for OhosWindowCallbacks {
    fn back_enabled_changed(&self, enabled: bool) {
        self.back_enabled.store(enabled, Ordering::Release);
        self.receiver.set_back_enabled(enabled);
    }

    fn unhandled_back(&self) {
        self.receiver.dispatch_back_fallback();
    }
}

pub(crate) fn create_runtime(
    env: sys::napi_env,
    callbacks_obj: sys::napi_value,
    assets: Arc<OhosAssets>,
    config: RuntimeConfig,
) -> Result<i64, String> {
    let _ = crate::mono_ns();
    let dispatcher = init_main_dispatcher(env)?;
    let factory = installed_backend_factory()
        .ok_or_else(|| "Impasto engine backend factory is not installed".to_owned())?;
    let receiver = OhosCallbackReceiver::new(env, callbacks_obj, Arc::clone(&dispatcher))?;
    let font_cell = Arc::new(OnceLock::new());
    let primary_font = Arc::clone(font_cell.get_or_init(|| {
        let loaded = load_default_font(&assets);
        if loaded.is_empty() {
            Arc::from(factory.default_sans_font())
        } else {
            loaded
        }
    }));

    let execution = if config.execution_policy == 1 {
        ScriptExecutionPolicy::BackgroundPool {
            max_lanes: NonZeroUsize::new(usize::try_from(config.max_lanes.max(1)).unwrap_or(1))
                .unwrap_or(NonZeroUsize::MIN),
        }
    } else {
        ScriptExecutionPolicy::MainInteractive
    };
    let eviction = if config.eviction_policy == 1 {
        ScriptEvictionPolicy::Lru {
            max_background_contexts: usize::try_from(config.max_background_contexts.max(0))
                .unwrap_or(0),
        }
    } else {
        ScriptEvictionPolicy::Never
    };

    let mut raster_options = config.renderer.raster_options();
    raster_options.adaptive_direct_present = config.adaptive_direct_present;
    raster_options.incremental_present = config.incremental_present;
    let mut host_config = HostConfig::from_lookup(|key| std::env::var_os(key));
    host_config.fps_reporter |= config.fps_reporter;

    let paths = AppPaths::new(
        config.document_dir.clone(),
        config.cache_dir.clone(),
        config.cache_dir.clone(),
    )
    .with_downloads_dir(config.downloads_dir.clone());
    let pipeline_cache_dir = config
        .cache_dir
        .as_ref()
        .map(|dir| dir.join("impasto-pipeline-cache"));
    let decoder = Arc::new(OhosAssetDecoder {
        assets: Arc::clone(&assets),
        dma_enabled: config.image_dma,
    });
    let spec = RuntimeSpec {
        font_family: FONT_FAMILY.to_owned(),
        primary_font: Some(primary_font),
        execution_policy: execution,
        eviction_policy: eviction,
        raster_options,
        pipeline_cache_dir,
        cache_dir: config.cache_dir.clone(),
        paths,
        decoder: Some(decoder),
        plugins: super::installed_plugins(),
        on_raster_thread_start: config.experimental_little_core_affinity.then(|| {
            Box::new(|| {
                let _ = pin_current_thread_to_little_cores();
            }) as Box<dyn FnOnce() + Send>
        }),
        config: host_config,
        ..RuntimeSpec::default()
    };
    let runtime = factory.create_runtime(spec).map_err(|e| e.to_string())?;
    let doc_dir = config.document_dir.clone();
    let recv_for_ch = Arc::clone(&receiver);
    let native_channel = Arc::new_cyclic(|weak: &Weak<NativeChannel>| {
        let weak = Weak::clone(weak);
        NativeChannel::new(move |id, operation, payload| {
            if let Some(res) = try_handle_peripheral(operation, payload, doc_dir.as_deref()) {
                if let Some(ch) = weak.upgrade() {
                    let wire = res.map_err(crate::plugin::os::ChannelError::Platform);
                    let _ = ch.complete(id, wire);
                }
                return true;
            }
            let Ok(id_i64) = i64::try_from(id) else {
                return false;
            };
            recv_for_ch.dispatch_native_request(id_i64, operation.to_owned(), payload.to_owned())
        })
    });
    let native_events = NativeEventChannel::new((*native_channel).clone());
    Ok(arc_into_i64(Arc::new(OhosRuntimeObj {
        runtime,
        dispatcher,
        assets,
        font: font_cell,
        document_dir: config.document_dir,
        cache_dir: config.cache_dir,
        downloads_dir: config.downloads_dir,
        renderer: config.renderer,
        image_dma: config.image_dma,
        vsync_config: config.vsync_config,
        experimental_opengtx: config.experimental_opengtx,
        receiver,
        native_channel: (*native_channel).clone(),
        native_events,
    })))
}

pub(crate) fn close_runtime(handle: i64) {
    if let Some(rt) = take_runtime_handle(handle) {
        rt.native_events.close();
        rt.native_channel.close();
        let _ = rt.runtime.close_and_join();
        rt.receiver.release();
    }
}

pub(crate) fn create_shared_state_group(runtime: &OhosRuntimeObj) -> i64 {
    arc_into_i64(Arc::new(OhosSharedStateGroupObj {
        group: runtime.runtime.create_shared_state_group(),
    }))
}

pub(crate) fn close_shared_state_group(handle: i64) {
    let _ = take_state_group_handle(handle);
}

pub(crate) fn create_window(
    env: sys::napi_env,
    runtime: &OhosRuntimeObj,
    callbacks_obj: sys::napi_value,
    settings: PlatformSettings,
) -> Result<i64, String> {
    let platform_runner = main_runner(env)?;
    let receiver = OhosCallbackReceiver::new(env, callbacks_obj, Arc::clone(&runtime.dispatcher))?;
    let initial_display = query_current_display();
    let initial_hz = initial_display.map_or(60, |d| d.current_refresh_hz);
    let initial_density = initial_display.map_or(3.0, |d| d.density_pixels);
    let vsync_driver =
        OhosVsyncDriver::new(runtime.vsync_config, None, Arc::clone(&platform_runner))?;
    let driver_for_schedule = Arc::clone(&vsync_driver);
    let clock = OhosFrameClock::with_rates(
        Arc::new(move |order, request| {
            driver_for_schedule.update(order, request);
        }),
        &[],
        initial_hz,
    );
    vsync_driver.bind_clock(&clock);

    let media = Arc::new(OhosMediaManager::default());
    let active_poster: Arc<Mutex<Option<Poster>>> = Arc::new(Mutex::new(None));
    let doc_dir = runtime.document_dir.clone();
    let recv_for_ch = Arc::clone(&receiver);
    let media_for_ch = Arc::clone(&media);
    let poster_for_ch = Arc::clone(&active_poster);
    let (native_channel, native_events) = {
        let events_slot: Arc<OnceLock<NativeEventChannel>> = Arc::new(OnceLock::new());
        let events_for_ch = Arc::clone(&events_slot);
        let ch = Arc::new_cyclic(|weak: &Weak<NativeChannel>| {
            let weak = Weak::clone(weak);
            NativeChannel::new(move |id, operation, payload| {
                let poster = poster_for_ch
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(ev) = events_for_ch.get()
                    && let Some(res) =
                        media_for_ch.try_handle(operation, payload, poster.as_ref(), ev)
                {
                    if let Some(ch) = weak.upgrade() {
                        let wire = res.map_err(crate::plugin::os::ChannelError::Platform);
                        let _ = ch.complete(id, wire);
                    }
                    return true;
                }
                if let Some(res) = try_handle_peripheral(operation, payload, doc_dir.as_deref()) {
                    if let Some(ch) = weak.upgrade() {
                        let wire = res.map_err(crate::plugin::os::ChannelError::Platform);
                        let _ = ch.complete(id, wire);
                    }
                    return true;
                }
                let Ok(id_i64) = i64::try_from(id) else {
                    return false;
                };
                recv_for_ch.dispatch_native_request(
                    id_i64,
                    operation.to_owned(),
                    payload.to_owned(),
                )
            })
        });
        let ev = NativeEventChannel::new((*ch).clone());
        let _ = events_slot.set(ev.clone());
        ((*ch).clone(), ev)
    };
    let back_enabled = Arc::new(AtomicBool::new(false));
    let spec = WindowSpec {
        vsync: Arc::clone(&clock) as Arc<dyn Vsync>,
        platform_runner: Some(platform_runner),
        initial_lifecycle: WindowLifecycle::Inactive,
        initial_focus: false,
        initial_settings: settings,
        initial_insets: WindowSpaceInsets::default(),
        native_channel: Some(native_channel.clone()),
        native_events: Some(native_events.clone()),
        callbacks: Arc::new(OhosWindowCallbacks {
            receiver: Arc::clone(&receiver),
            back_enabled: Arc::clone(&back_enabled),
        }),
    };
    let window = runtime
        .runtime
        .create_window(spec)
        .map_err(|e| e.to_string())?;
    let density = Arc::new(Mutex::new(initial_density));
    let density_obs = Arc::clone(&density);
    let clock_for_display = Arc::clone(&clock);
    let display_observer = OhosDisplayObserver::subscribe(Arc::new(move |snapshot| {
        clock_for_display.update_current_refresh_rate(snapshot.current_refresh_hz);
        *density_obs.lock().unwrap_or_else(|e| e.into_inner()) = snapshot.density_pixels;
    }));
    let experimental_opengtx = if runtime.experimental_opengtx {
        ExperimentalOpenGtxSession::try_start(120, !matches!(runtime.renderer, Renderer::Gles))
    } else {
        None
    };
    Ok(arc_into_i64(Arc::new(OhosWindowObj {
        window,
        dispatcher: Arc::clone(&runtime.dispatcher),
        assets: Arc::clone(&runtime.assets),
        font: Arc::clone(&runtime.font),
        document_dir: runtime.document_dir.clone(),
        clock,
        vsync_driver,
        window_id: AtomicI32::new(0),
        receiver,
        native_channel,
        native_events,
        density,
        media,
        active_poster,
        _display_observer: display_observer,
        _experimental_opengtx: experimental_opengtx,
    })))
}

pub(crate) fn close_window(handle: i64) {
    if let Some(win) = take_window_handle(handle) {
        win.media.clear();
        win.active_poster
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        win.vsync_driver.bind_xcomponent(0, None);
        win.native_events.close();
        win.native_channel.close();
        win.window.close();
        win.receiver.release();
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal constructor forwards flat surface spec fields"
)]
pub(crate) fn create_surface(
    env: sys::napi_env,
    window: &OhosWindowObj,
    callbacks_obj: sys::napi_value,
    bounds: Rect,
    density: f32,
    backdrop_argb: u32,
    shared_state: Option<SharedStateGroup>,
    restored_state: Option<String>,
    xcomponent_id: Option<String>,
) -> Result<i64, String> {
    let bridge = OhosBridge::new(
        env,
        callbacks_obj,
        Arc::clone(&window.dispatcher),
        Arc::clone(&window.assets),
        window.document_dir.clone(),
        Arc::clone(&window.font),
    )?;
    let bridge_for_surface = Arc::clone(&bridge);
    let init_density = if density.is_finite() && density > 0.0 {
        density
    } else {
        *window.density.lock().unwrap_or_else(|e| e.into_inner())
    };
    let metrics = Metrics::new(bounds.w.max(0.0), bounds.h.max(0.0), init_density);
    let spec = SurfaceSpec {
        initial_bounds_in_window: bounds,
        initial_pixels: pixel_size(metrics),
        initial_backdrop_argb: backdrop_argb,
        services: Box::new(OhosServices(Arc::clone(&bridge))),
        open_surface: Renderer::surfaces(Arc::clone(&bridge.hardware_buffers), move |id| {
            bridge_for_surface.first_frame(id)
        }),
        shared_state_group: shared_state,
        restored_state,
    };
    let surface = window
        .window
        .create_surface(spec)
        .map_err(|e| e.to_string())?;
    let obj = Arc::new(OhosSurfaceObj {
        surface,
        bridge,
        vsync_driver: Arc::clone(&window.vsync_driver),
        ui: Mutex::new(UiState::new(init_density)),
        modifier_tracker: Mutex::default(),
        surface_holder: Mutex::default(),
        #[cfg(debug_assertions)]
        development: Mutex::default(),
    });
    let poster = obj.poster();
    *window
        .active_poster
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(poster.clone());
    obj.bridge.bind_poster(poster.clone());
    obj.bridge.ime.bind_poster(poster.clone());
    obj.bridge.a11y.bind_poster(poster);
    if let Some(xc_id) = xcomponent_id {
        bind_xcomponent_arc(&obj, &xc_id);
    }
    Ok(arc_into_i64(obj))
}

pub(crate) fn close_surface(handle: i64) {
    if let Some(surf) = take_surface_handle(handle) {
        if let Some(xc_id) = surf.ui(|ui| ui.xcomponent_id.take()) {
            let mut map = XCOMPONENTS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = map.get_mut(&xc_id) {
                slot.surface = None;
            }
        }
        surf.surface_holder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        surf.bridge.media.clear();
        surf.bridge.platform_views.clear();
        surf.bridge.ime.detach();
        destroy_surface(&surf);
        surf.surface.close();
        surf.bridge.release_callbacks();
    }
}

pub(crate) fn create_script_context(
    env: sys::napi_env,
    runtime: &OhosRuntimeObj,
    callbacks_obj: sys::napi_value,
    script: Option<String>,
    launch_url: Option<String>,
    shared_state: Option<SharedStateGroup>,
) -> Result<i64, String> {
    let receiver = OhosCallbackReceiver::new(env, callbacks_obj, Arc::clone(&runtime.dispatcher))?;
    let (name, bytes) =
        load_script(&runtime.assets, script.as_deref()).map_err(|e| e.to_string())?;
    let modules = runtime
        .assets
        .read_bytes(c"app.modules")
        .map(|raw| String::from_utf8(raw).map_err(|_| SessionError::Runtime))
        .transpose()
        .map_err(|e| e.to_string())?
        .map(|text| {
            text.split(',')
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
    let enable_devtools = modules
        .as_ref()
        .is_none_or(|enabled| enabled.iter().any(|item| item == "devtools"));
    let trace = runtime.assets.read_bytes(c"app.trace").is_some();
    let bytecode = name.ends_with(".bin");
    let paths = AppPaths::new(
        runtime.document_dir.clone(),
        runtime.cache_dir.clone(),
        runtime.cache_dir.clone(),
    )
    .with_downloads_dir(runtime.downloads_dir.clone());
    let spec = ScriptSpec {
        program: ProgramRequest {
            name,
            bytes,
            bytecode,
            modules,
            trace,
        },
        decoder: Arc::new(OhosAssetDecoder {
            assets: Arc::clone(&runtime.assets),
            dma_enabled: runtime.image_dma,
        }),
        plugin_services: PluginServices {
            paths,
            ..PluginServices::default()
        },
        initial_url: launch_url,
        shared_state_group: shared_state,
        enable_devtools,
        devtools_source_map: None,
    };
    let script = runtime
        .runtime
        .create_script_context(spec)
        .map_err(|e| e.to_string())?;
    Ok(arc_into_i64(Arc::new(OhosScriptObj { script, receiver })))
}

pub(crate) fn close_script_context(handle: i64) {
    if let Some(scr) = take_script_handle(handle) {
        scr.script.close();
        scr.receiver.release();
    }
}

pub(crate) fn destroy_surface(surf: &OhosSurfaceObj) {
    let Some(window) = surf.ui(|ui| ui.window.take()) else {
        return;
    };
    if let Some(id) = window.id {
        let _trace =
            tracing::debug_span!(target: "impasto::shell", "ohos_surface_destroy").entered();
        let wait = surf.surface.begin_destroy_native_surface(id);
        wait.wait(id);
    }
    drop(window);
}

pub(crate) fn open_surface(surf: &OhosSurfaceObj, window: OhosNativeWindow, pixels: PixelSize) {
    destroy_surface(surf);
    surf.ui(|ui| {
        ui.window = Some(SurfaceWindow {
            native: window,
            id: None,
            pixels,
        });
    });
    publish_metrics(surf);
}

fn bounds_of(viewport: &Viewport, metrics: Metrics) -> Rect {
    let (x, y) = scene_point(viewport.x_px, viewport.y_px, viewport.density).unwrap_or((0.0, 0.0));
    Rect {
        x,
        y,
        w: metrics.width,
        h: metrics.height,
    }
}

fn metrics_of(viewport: &Viewport) -> Option<Metrics> {
    let (width, height) = scene_point(
        viewport.width_px as f32,
        viewport.height_px as f32,
        viewport.density,
    )?;
    let (pad_left, pad_top, pad_right, pad_bottom) = insets_in_points(
        viewport.pad_left,
        viewport.pad_top,
        viewport.pad_right,
        viewport.pad_bottom,
        viewport.density,
    )?;
    let (ime_left, ime_top, ime_right, ime_bottom) = insets_in_points(
        viewport.ime_left,
        viewport.ime_top,
        viewport.ime_right,
        viewport.ime_bottom,
        viewport.density,
    )?;
    let mut metrics = Metrics::from_insets(
        width,
        height,
        viewport.density,
        Insets {
            left: pad_left,
            top: pad_top,
            right: pad_right,
            bottom: pad_bottom,
        },
        Insets {
            left: ime_left,
            top: ime_top,
            right: ime_right,
            bottom: ime_bottom,
        },
    );
    let [gl, gt, gr, gb] = viewport.gestures;
    let (left, top, right, bottom) = insets_in_points(gl, gt, gr, gb, viewport.density)?;
    metrics.system_gesture_insets = Insets {
        left,
        top,
        right,
        bottom,
    };
    Some(metrics)
}

fn post_ready(surf: &OhosSurfaceObj) -> bool {
    let ready = surf.ui(|ui| {
        let window = ui.window.as_mut()?;
        if window.id.is_some() || !window.pixels.is_usable() {
            return None;
        }
        let (bounds, metrics) = match ui.viewport.as_ref().and_then(|vp| {
            let m = metrics_of(vp)?;
            Some((bounds_of(vp, m), m))
        }) {
            Some(pair) => pair,
            None => {
                let (w, h) = scene_point(
                    window.pixels.width as f32,
                    window.pixels.height as f32,
                    ui.density,
                )?;
                let m =
                    Metrics::from_insets(w, h, ui.density, Insets::default(), Insets::default());
                (
                    Rect {
                        x: 0.0,
                        y: 0.0,
                        w,
                        h,
                    },
                    m,
                )
            }
        };
        let id = SurfaceId::fresh();
        window.id = Some(id);
        Some((
            bounds,
            SurfaceTarget {
                id,
                layer: NativePtr(window.native.as_ptr()),
                metrics,
                pixels: window.pixels,
            },
        ))
    });
    if let Some((bounds, target)) = ready {
        surf.surface.update_bounds_in_window(bounds, target.pixels);
        surf.surface.native_surface_ready(target);
        true
    } else {
        false
    }
}

pub(crate) fn publish_metrics(surf: &OhosSurfaceObj) {
    if post_ready(surf) {
        return;
    }
    let (id, bounds, metrics, pixels) = surf.ui(|ui| {
        let vp_pair = ui.viewport.as_ref().and_then(|vp| {
            let m = metrics_of(vp)?;
            Some((bounds_of(vp, m), m))
        });
        let Some(window) = ui.window.as_ref() else {
            return match vp_pair {
                Some((b, m)) => (None, Some(b), Some(m), None),
                None => (None, None, None, None),
            };
        };
        let (bounds, metrics) = match vp_pair {
            Some(pair) => pair,
            None => {
                let Some((w, h)) = scene_point(
                    window.pixels.width as f32,
                    window.pixels.height as f32,
                    ui.density,
                ) else {
                    return (None, None, None, None);
                };
                let m =
                    Metrics::from_insets(w, h, ui.density, Insets::default(), Insets::default());
                (
                    Rect {
                        x: 0.0,
                        y: 0.0,
                        w,
                        h,
                    },
                    m,
                )
            }
        };
        (window.id, Some(bounds), Some(metrics), Some(window.pixels))
    });
    if let (Some(bounds), Some(metrics)) = (bounds, metrics) {
        let px = pixels.unwrap_or_else(|| pixel_size(metrics));
        surf.surface.update_bounds_in_window(bounds, px);
        if let Some(id) = id {
            surf.surface.post_command(PlatformCommand::SurfaceChanged {
                id,
                metrics,
                pixels: px,
            });
        }
    }
}

mod xcomponent;

pub(crate) use xcomponent::*;

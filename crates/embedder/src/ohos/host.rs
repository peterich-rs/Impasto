//! OHOS host lifecycle, XComponent surface registry, and `OH_NativeBuffer` frame leasing.

use std::collections::HashMap;
use std::ffi::c_void;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicI32, AtomicI64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use crate::types::{HardwareBufferHandle, Insets, Metrics, PixelSize, PlatformSettings, Status};
use crate::{
    BootError, GpuImageBox, NativePtr, PlatformBoot, ProgramRequest, RasterBackendHost,
    SessionError, SurfaceId, SurfaceTarget, Vsync,
};

use super::assets::{OhosAssetDecoder, OhosAssets, load_script};
use super::bridge::{FONT_FAMILY, OhosBridge, OhosServices};
use super::display_mgr::{OhosDisplayObserver, query_current_display};
use super::experimental::{ExperimentalOpenGtxSession, pin_current_thread_to_little_cores};
use super::input;
use super::main_runner::{init_main_dispatcher, main_runner};
use super::ndk::{
    ARKUI_UIINPUTEVENT_TYPE_AXIS, ArkUiInputEvent, ArkUiNodeHandle, ArkUiSurfaceCallback,
    ArkUiSurfaceHolder, ExpectedRateRange, OhosNdkVTable,
};
use super::surface::{OhosNativeWindow, Renderer};
use super::sys;
use super::vsync::{OhosFrameClock, OhosVsyncConfig, OhosVsyncDriver};
use super::{insets_in_points, scene_point};

pub(crate) struct Viewport {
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
    pub(crate) session_ready: bool,
    pub(crate) window: Option<SurfaceWindow>,
    pub(crate) viewport: Option<Viewport>,
    pub(crate) density: f32,
    pub(crate) ime_bottom: i32,
    pub(crate) xcomponent_id: Option<String>,
}

impl UiState {
    fn new() -> Self {
        Self {
            session_ready: false,
            window: None,
            viewport: None,
            density: 3.0,
            ime_bottom: 0,
            xcomponent_id: None,
        }
    }
}

struct SurfaceHolderBinding {
    holder: ArkUiSurfaceHolder,
    callback: ArkUiSurfaceCallback,
    _node: ArkUiNodeHandle,
}

// SAFETY: Managed strictly under `OhosHost::surface_holder` Mutex and disposed on detach.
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
    }
}

pub(crate) struct OhosHost {
    pub(crate) link: crate::Link,
    pub(crate) bridge: Arc<OhosBridge>,
    pub(crate) ui: Mutex<UiState>,
    pub(crate) clock: Arc<OhosFrameClock>,
    pub(crate) vsync_driver: Arc<OhosVsyncDriver>,
    pub(crate) window_id: AtomicI32,
    modifier_tracker: Mutex<input::OhosModifierTracker>,
    surface_holder: Mutex<Option<SurfaceHolderBinding>>,
    _display_observer: OhosDisplayObserver,
    _experimental_opengtx: Option<ExperimentalOpenGtxSession>,
    #[cfg(debug_assertions)]
    pub(crate) development: Mutex<Option<crate::dev_channel::Server>>,
}

impl OhosHost {
    pub(crate) fn ui<T>(&self, body: impl FnOnce(&mut UiState) -> T) -> T {
        let mut ui = self.ui.lock().unwrap_or_else(|e| e.into_inner());
        body(&mut ui)
    }
}

pub(crate) struct AttachConfig {
    pub(crate) script: Option<String>,
    pub(crate) launch_url: Option<String>,
    pub(crate) saved_state: Option<String>,
    pub(crate) replayed_want: bool,
    pub(crate) renderer: Renderer,
    pub(crate) settings: PlatformSettings,
    pub(crate) window_session_id: i64,
    pub(crate) document_dir: Option<PathBuf>,
    pub(crate) cache_dir: Option<PathBuf>,
    pub(crate) downloads_dir: Option<PathBuf>,
    pub(crate) xcomponent_id: Option<String>,
    pub(crate) vsync_config: OhosVsyncConfig,
    pub(crate) adaptive_direct_present: bool,
    pub(crate) incremental_present: bool,
    pub(crate) image_dma: bool,
    pub(crate) fps_reporter: bool,
    pub(crate) experimental_opengtx: bool,
    pub(crate) experimental_little_core_affinity: bool,
}

struct XComponentSlot {
    binding_id: u64,
    component: usize,
    pending_window: Option<(OhosNativeWindow, PixelSize)>,
    host_handle: Option<i64>,
}

static WINDOW_SESSIONS: LazyLock<Mutex<HashMap<i64, crate::WindowSession>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static HOSTS: LazyLock<Mutex<HashMap<i64, Arc<OhosHost>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static XCOMPONENTS: LazyLock<Mutex<HashMap<String, XComponentSlot>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static COMPONENT_TO_ID: LazyLock<Mutex<HashMap<usize, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_ID: AtomicI64 = AtomicI64::new(1);

static XCOMPONENT_CALLBACK: OnceLock<sys::OH_NativeXComponent_Callback> = OnceLock::new();
static MOUSE_CALLBACK: OnceLock<sys::OH_NativeXComponent_MouseEvent_Callback> = OnceLock::new();

pub(crate) fn create_window_session() -> i64 {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    WINDOW_SESSIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, crate::WindowSession::default());
    id
}

pub(crate) fn close_window_session(id: i64) {
    WINDOW_SESSIONS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
}

pub(crate) fn host(handle: i64) -> Option<Arc<OhosHost>> {
    HOSTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&handle)
        .map(Arc::clone)
}

fn shared_worker_pool() -> Result<crate::WorkerPool, BootError> {
    static SHARED_RUNTIME: Mutex<crate::WeakWorkerPool> = Mutex::new(crate::WeakWorkerPool::new());
    let mut slot = SHARED_RUNTIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(existing) = slot.upgrade() {
        return Ok(existing);
    }
    let created = crate::WorkerPool::new()?;
    *slot = created.downgrade();
    Ok(created)
}

pub(crate) fn attach(
    env: sys::napi_env,
    callbacks_obj: sys::napi_value,
    assets: Arc<OhosAssets>,
    config: AttachConfig,
) -> Result<i64, String> {
    let _ = crate::mono_ns();
    let dispatcher = init_main_dispatcher(env)?;
    let platform_runner = main_runner(env)?;
    let initial_display = query_current_display();
    let initial_hz = initial_display.map_or(60, |d| d.current_refresh_hz);
    let vsync_driver =
        OhosVsyncDriver::new(config.vsync_config, None, Arc::clone(&platform_runner))?;

    let restoration = crate::Restoration::new(config.saved_state);
    let launch_url = config
        .launch_url
        .filter(|_| !config.replayed_want || !restoration.has_entries());
    let window_session = if config.window_session_id == 0 {
        crate::WindowSession::default()
    } else {
        WINDOW_SESSIONS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&config.window_session_id)
            .cloned()
            .ok_or_else(|| "invalid window session id".to_owned())?
    };

    let bridge = OhosBridge::new(
        env,
        callbacks_obj,
        dispatcher,
        Arc::clone(&assets),
        config.document_dir.clone(),
        config.downloads_dir.clone(),
        restoration,
        window_session,
    )?;

    // Strictly one-way ownership: `OhosFrameClock -> OhosVsyncDriver`; driver holds `Weak<OhosFrameClock>`.
    let driver_for_schedule = Arc::clone(&vsync_driver);
    let clock = OhosFrameClock::with_rates(
        Arc::new(move |order, request| {
            driver_for_schedule.update(order, request);
        }),
        &[],
        initial_hz,
    );
    vsync_driver.bind_clock(&clock);

    let worker_pool = shared_worker_pool().map_err(|e| e.to_string())?;
    let launcher = Arc::clone(
        crate::installed_engine_launcher()
            .ok_or_else(|| "Impasto engine launcher is not installed".to_owned())?,
    );

    let boot_bridge = Arc::clone(&bridge);
    let boot_clock = Arc::clone(&clock);
    let ready_bridge = Arc::clone(&bridge);
    let cache_dir = config.cache_dir;
    let renderer = config.renderer;
    let requested_script = config.script;
    let adaptive_direct_present = config.adaptive_direct_present;
    let incremental_present = config.incremental_present;
    let image_dma = config.image_dma;
    let fps_reporter = config.fps_reporter;
    let experimental_little_core_affinity = config.experimental_little_core_affinity;

    let link = launcher
        .start_async_with_exit(
            worker_pool,
            Box::new(move || {
                ohos_boot(
                    boot_bridge,
                    boot_clock,
                    requested_script,
                    launch_url,
                    cache_dir,
                    renderer,
                    adaptive_direct_present,
                    incremental_present,
                    image_dma,
                    fps_reporter,
                    experimental_little_core_affinity,
                    platform_runner,
                )
            }),
            Box::new(move |result| ready_bridge.session_started(result)),
            Box::new(|_| {}),
        )
        .map_err(|e| e.to_string())?;

    bridge.bind_poster(link.poster());
    bridge.ime.bind_poster(link.poster());
    bridge.a11y.bind_poster(link.poster());
    link.post(crate::PlatformCommand::Settings(config.settings));

    let handle = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let clock_for_display = Arc::clone(&clock);
    let display_observer = OhosDisplayObserver::subscribe(Arc::new(move |snapshot| {
        clock_for_display.update_current_refresh_rate(snapshot.current_refresh_hz);
        if let Some(host_arc) = host(handle) {
            host_arc.ui(|ui| {
                ui.density = snapshot.density_pixels;
            });
            host_arc.bridge.ime.set_density(snapshot.density_pixels);
            host_arc.bridge.a11y.set_density(snapshot.density_pixels);
            publish_metrics(&host_arc);
        }
    }));
    let experimental_opengtx = if config.experimental_opengtx {
        ExperimentalOpenGtxSession::try_start(120, !matches!(renderer, Renderer::Gles))
    } else {
        None
    };
    let mut initial_ui = UiState::new();
    if let Some(disp) = initial_display {
        initial_ui.density = disp.density_pixels;
    }
    let host_arc = Arc::new(OhosHost {
        link,
        bridge,
        ui: Mutex::new(initial_ui),
        clock,
        vsync_driver,
        window_id: AtomicI32::new(0),
        modifier_tracker: Mutex::default(),
        surface_holder: Mutex::default(),
        _display_observer: display_observer,
        _experimental_opengtx: experimental_opengtx,
        #[cfg(debug_assertions)]
        development: Mutex::default(),
    });
    HOSTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(handle, Arc::clone(&host_arc));

    if let Some(xc_id) = config.xcomponent_id {
        let _ = bind_xcomponent(handle, &xc_id);
    }

    Ok(handle)
}

#[expect(
    clippy::too_many_arguments,
    reason = "explicit boot parameters avoid implicit global state across OHOS host attach"
)]
fn ohos_boot(
    bridge: Arc<OhosBridge>,
    clock: Arc<OhosFrameClock>,
    requested: Option<String>,
    initial_url: Option<String>,
    cache_dir: Option<PathBuf>,
    renderer: Renderer,
    adaptive_direct_present: bool,
    incremental_present: bool,
    image_dma: bool,
    fps_reporter: bool,
    experimental_little_core_affinity: bool,
    platform_runner: Arc<dyn crate::TaskRunner>,
) -> Result<PlatformBoot, BootError> {
    let (name, bytes) = load_script(&bridge.assets, requested.as_deref())?;
    let modules = bridge
        .assets
        .read_bytes(c"app.modules")
        .map(|raw| String::from_utf8(raw).map_err(|_| SessionError::Runtime))
        .transpose()?
        .map(|text| {
            text.split(',')
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
    let enable_devtools = modules
        .as_ref()
        .is_none_or(|enabled| enabled.iter().any(|item| item == "devtools"));
    let trace = bridge.assets.read_bytes(c"app.trace").is_some();
    let bytecode = name.ends_with(".bin");
    let plugins = super::installed_plugins();
    let bridge_for_surface = Arc::clone(&bridge);
    let mut raster_options = renderer.raster_options();
    raster_options.adaptive_direct_present = adaptive_direct_present;
    raster_options.incremental_present = incremental_present;
    let mut host_config = crate::HostConfig::from_lookup(|key| std::env::var_os(key));
    host_config.fps_reporter |= fps_reporter;

    tracing::info!(
        target: "impasto::shell",
        adaptive_direct_present,
        incremental_present,
        image_dma,
        fps_reporter = host_config.fps_reporter,
        "configured OHOS P2 render and image pipeline"
    );

    Ok(PlatformBoot {
        font_family: FONT_FAMILY.to_owned(),
        program: ProgramRequest {
            name,
            bytes,
            bytecode,
            modules,
            trace,
        },
        dedicated_ui: false,
        services: Box::new(OhosServices(Arc::clone(&bridge))),
        vsync: clock as Arc<dyn Vsync>,
        decoder: Arc::new(OhosAssetDecoder {
            assets: Arc::clone(&bridge.assets),
            dma_enabled: image_dma,
        }),
        plugins,
        plugin_services: crate::PluginServices {
            initial_lifecycle: crate::plugin::Lifecycle::Inactive,
            native_channel: Some(bridge.native_channel.clone()),
            native_events: Some(bridge.native_events.clone()),
            paths: crate::AppPaths::new(
                bridge.document_dir.clone(),
                cache_dir.clone(),
                cache_dir.clone(),
            )
            .with_downloads_dir(bridge.downloads_dir.clone()),
        },
        platform_runner: Some(platform_runner),
        initial_url,
        raster_options,
        pipeline_cache_dir: cache_dir.map(|dir| dir.join("impasto-pipeline-cache")),
        on_raster_thread_start: experimental_little_core_affinity.then(|| {
            Box::new(|| {
                let _ = pin_current_thread_to_little_cores();
            }) as Box<dyn FnOnce() + Send>
        }),
        open_surface: Renderer::surfaces(Arc::clone(&bridge.hardware_buffers), move |id| {
            bridge_for_surface.first_frame(id)
        }),
        dump_list: false,
        inspect: std::env::var_os("IMPASTO_INSPECT").map(PathBuf::from),
        enable_devtools,
        devtools_source_map: None,
        inspect_dir: None,
        config: host_config,
    })
}

pub(crate) fn detach(handle: i64) {
    let Some(host) = HOSTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&handle)
    else {
        return;
    };
    if let Some(xc_id) = host.ui(|ui| ui.xcomponent_id.take()) {
        let mut map = XCOMPONENTS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = map.get_mut(&xc_id)
            && slot.host_handle == Some(handle)
        {
            slot.host_handle = None;
        }
    }
    host.surface_holder
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    host.vsync_driver.bind_xcomponent(0, None);
    host.bridge.media.clear();
    host.bridge.platform_views.clear();
    host.bridge.ime.detach();
    host.bridge.native_events.close();
    host.bridge.native_channel.close();
    host.link.post(crate::PlatformCommand::Lifecycle(
        crate::Lifecycle::Detached,
    ));
    destroy_surface(&host);
    host.link.request_shutdown();
    host.bridge.release_callbacks();
}

pub(crate) fn destroy_surface(host: &OhosHost) {
    let Some(window) = host.ui(|ui| ui.window.take()) else {
        return;
    };
    if let Some(id) = window.id {
        let _trace =
            tracing::debug_span!(target: "impasto::shell", "ohos_surface_destroy").entered();
        host.link.begin_destroy(id);
        // XComponent permits the native surface producer to tear down once OnSurfaceDestroyed returns.
        host.link.drop_wait().wait(id);
    }
    drop(window);
}

pub(crate) fn open_surface(host: &OhosHost, window: OhosNativeWindow, pixels: PixelSize) {
    destroy_surface(host);
    host.ui(|ui| {
        ui.window = Some(SurfaceWindow {
            native: window,
            id: None,
            pixels,
        });
    });
    publish_metrics(host);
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

fn post_ready(host: &OhosHost) -> bool {
    let ready = host.ui(|ui| {
        let window = ui.window.as_mut()?;
        if window.id.is_some() || !window.pixels.is_usable() {
            return None;
        }
        // If ArkTS has not yet pushed explicit viewport metrics, synthesize a valid initial
        // viewport from the XComponent physical buffer size and current display density so the
        // first frame is never blocked on layout races.
        let metrics = match ui.viewport.as_ref().and_then(metrics_of) {
            Some(metrics) => metrics,
            None => {
                let (w, h) = scene_point(
                    window.pixels.width as f32,
                    window.pixels.height as f32,
                    ui.density,
                )?;
                Metrics::from_insets(w, h, ui.density, Insets::default(), Insets::default())
            }
        };
        let id = SurfaceId::fresh();
        window.id = Some(id);
        Some(SurfaceTarget {
            id,
            layer: NativePtr(window.native.as_ptr()),
            metrics,
            pixels: window.pixels,
        })
    });
    if let Some(target) = ready {
        host.link.post(crate::PlatformCommand::SurfaceReady(target));
        true
    } else {
        false
    }
}

pub(crate) fn publish_metrics(host: &OhosHost) {
    if post_ready(host) {
        return;
    }
    let (id, metrics, pixels) = host.ui(|ui| {
        let Some(window) = ui.window.as_ref() else {
            return (None, None, None);
        };
        let metrics = match ui.viewport.as_ref().and_then(metrics_of) {
            Some(m) => Some(m),
            None => scene_point(
                window.pixels.width as f32,
                window.pixels.height as f32,
                ui.density,
            )
            .map(|(w, h)| {
                Metrics::from_insets(w, h, ui.density, Insets::default(), Insets::default())
            }),
        };
        (window.id, metrics, Some(window.pixels))
    });
    if let (Some(id), Some(metrics), Some(pixels)) = (id, metrics, pixels) {
        host.link.post(crate::PlatformCommand::SurfaceChanged {
            id,
            metrics,
            pixels,
        });
    }
}

// ---- XComponent registration and callbacks ----

fn read_xcomponent_id(component: *mut sys::OH_NativeXComponent) -> Option<String> {
    let mut buf = [0u8; sys::OH_XCOMPONENT_ID_LEN_MAX + 1];
    let mut len = (buf.len() - 1) as u64;
    // SAFETY: `component` is live and `buf` has capacity `len + 1`.
    let status = unsafe {
        sys::OH_NativeXComponent_GetXComponentId(component, buf.as_mut_ptr().cast(), &mut len)
    };
    if status != sys::OH_NATIVEXCOMPONENT_RESULT_SUCCESS {
        return None;
    }
    let actual = usize::try_from(len).unwrap_or(0).min(buf.len() - 1);
    let end = buf[..actual].iter().position(|&b| b == 0).unwrap_or(actual);
    std::str::from_utf8(&buf[..end]).ok().map(str::to_owned)
}

fn read_xcomponent_size(
    component: *mut sys::OH_NativeXComponent,
    window: *const c_void,
) -> PixelSize {
    let (mut w, mut h) = (0u64, 0u64);
    // SAFETY: `component` and `window` are live for the callback.
    let status =
        unsafe { sys::OH_NativeXComponent_GetXComponentSize(component, window, &mut w, &mut h) };
    if status != sys::OH_NATIVEXCOMPONENT_RESULT_SUCCESS {
        return PixelSize::new(0, 0);
    }
    PixelSize::new(u32::try_from(w).unwrap_or(0), u32::try_from(h).unwrap_or(0))
}

pub(crate) fn register_xcomponent(component: *mut sys::OH_NativeXComponent) {
    if component.is_null() {
        return;
    }
    let Some(id) = read_xcomponent_id(component) else {
        sys::early_log("OH_NativeXComponent_GetXComponentId failed");
        return;
    };
    let raw_key = component as usize;
    COMPONENT_TO_ID
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(raw_key, id.clone());
    let binding_id = NEXT_ID.fetch_add(1, Ordering::Relaxed) as u64;
    {
        let mut map = XCOMPONENTS.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(id).or_insert_with(|| XComponentSlot {
            binding_id,
            component: raw_key,
            pending_window: None,
            host_handle: None,
        });
        entry.binding_id = binding_id;
        entry.component = raw_key;
    }

    let cb = XCOMPONENT_CALLBACK.get_or_init(|| sys::OH_NativeXComponent_Callback {
        OnSurfaceCreated: Some(on_surface_created),
        OnSurfaceChanged: Some(on_surface_changed),
        OnSurfaceDestroyed: Some(on_surface_destroyed),
        DispatchTouchEvent: Some(on_touch_event),
    });
    let mouse_cb = MOUSE_CALLBACK.get_or_init(|| sys::OH_NativeXComponent_MouseEvent_Callback {
        DispatchMouseEvent: Some(on_mouse_event),
        DispatchHoverEvent: Some(on_hover_event),
    });
    // SAFETY: `component` is live and `cb`/`mouse_cb` live for `'static`.
    unsafe {
        let _ = sys::OH_NativeXComponent_RegisterCallback(
            component,
            (cb as *const sys::OH_NativeXComponent_Callback).cast_mut(),
        );
        let _ = sys::OH_NativeXComponent_RegisterMouseEventCallback(
            component,
            (mouse_cb as *const sys::OH_NativeXComponent_MouseEvent_Callback).cast_mut(),
        );
        let _ = sys::OH_NativeXComponent_RegisterFocusEventCallback(component, on_focus_event);
        let _ = sys::OH_NativeXComponent_RegisterBlurEventCallback(component, on_blur_event);
        let _ = sys::OH_NativeXComponent_RegisterKeyEventCallback(component, on_key_event);
    }
    let xc_ext = &OhosNdkVTable::get().xcomponent_ext;
    if let Some(reg_show) = xc_ext.register_surface_show {
        // SAFETY: `component` is live and `on_surface_show` is a static C callback.
        unsafe {
            let _ = reg_show(component, on_surface_show);
        }
    }
    if let Some(reg_hide) = xc_ext.register_surface_hide {
        // SAFETY: `component` is live and `on_surface_hide` is a static C callback.
        unsafe {
            let _ = reg_hide(component, on_surface_hide);
        }
    }
    if let Some(reg_axis) = xc_ext.register_ui_input_event {
        // SAFETY: `component` is live and `on_axis_event` handles `ARKUI_UIINPUTEVENT_TYPE_AXIS`.
        unsafe {
            let _ = reg_axis(component, on_axis_event, ARKUI_UIINPUTEVENT_TYPE_AXIS);
        }
    }
}

/// API 19+ `OH_ArkUI_SurfaceHolder` dual-track attachment from an ArkTS `FrameNode`.
pub(crate) fn attach_surface_holder(
    env: sys::napi_env,
    handle: i64,
    frame_node_val: sys::napi_value,
) -> bool {
    let Some(host_arc) = host(handle) else {
        return false;
    };
    let table = OhosNdkVTable::get();
    let (Some(native_node), Some(sh_fns)) =
        (table.native_node.as_ref(), table.surface_holder.as_ref())
    else {
        return false;
    };
    let mut node: ArkUiNodeHandle = std::ptr::null_mut();
    // SAFETY: called on the ArkTS UI main thread with a live `FrameNode` napi_value.
    if unsafe { (native_node.get_node_handle_from_napi)(env, frame_node_val, &mut node) } != 0
        || node.is_null()
    {
        return false;
    }
    // SAFETY: `node` is a live ArkUI XComponent `FrameNode` handle.
    let holder = unsafe { (sh_fns.create)(node) };
    if holder.is_null() {
        return false;
    }
    let callback = unsafe { (sh_fns.callback_create)() };
    if callback.is_null() {
        unsafe { (sh_fns.dispose)(holder) };
        return false;
    }
    unsafe {
        let _ = (sh_fns.set_user_data)(holder, handle as isize as *mut c_void);
        (sh_fns.set_created)(callback, sh_on_surface_created);
        (sh_fns.set_changed)(callback, sh_on_surface_changed);
        (sh_fns.set_destroyed)(callback, sh_on_surface_destroyed);
        if let Some(set_show) = sh_fns.set_show {
            set_show(callback, sh_on_surface_show);
        }
        if let Some(set_hide) = sh_fns.set_hide {
            set_hide(callback, sh_on_surface_hide);
        }
        if (sh_fns.add_callback)(holder, callback) != 0 {
            (sh_fns.callback_dispose)(callback);
            (sh_fns.dispose)(holder);
            return false;
        }
        if let Some(set_rate) = sh_fns.set_expected_rate_range {
            let peak_hz = query_current_display().map_or(120, |d| d.current_refresh_hz.max(120));
            let range = ExpectedRateRange::from_hint(crate::FrameRateHint::Interactive, peak_hz);
            let _ = set_rate(node, range);
        }
    }
    *host_arc
        .surface_holder
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(SurfaceHolderBinding {
        holder,
        callback,
        _node: node,
    });
    true
}

/// API 15+ C-API window system-bar visibility control (`OH_WindowManager_Set*`).
pub(crate) fn set_window_system_bars(handle: i64, status_bar: bool, nav_bar: bool) -> bool {
    let Some(host_arc) = host(handle) else {
        return false;
    };
    let wid = host_arc.window_id.load(Ordering::Acquire);
    let Some(wm) = OhosNdkVTable::get().window_mgr.as_ref() else {
        return false;
    };
    if wid <= 0 {
        return false;
    }
    let mut ok = true;
    if let Some(f) = wm.set_status_bar_enabled {
        // SAFETY: `wid` is a live ArkUI window id.
        ok &= unsafe { f(wid, status_bar, true) } == 0;
    }
    if let Some(f) = wm.set_navigation_bar_enabled {
        ok &= unsafe { f(wid, nav_bar, true) } == 0;
    }
    ok
}

/// API 15+ C-API keep-screen-on control (`OH_WindowManager_SetWindowKeepScreenOn`).
pub(crate) fn set_window_keep_screen_on(handle: i64, keep_on: bool) -> bool {
    let Some(host_arc) = host(handle) else {
        return false;
    };
    let wid = host_arc.window_id.load(Ordering::Acquire);
    let Some(wm) = OhosNdkVTable::get().window_mgr.as_ref() else {
        return false;
    };
    let Some(f) = wm.set_keep_screen_on else {
        return false;
    };
    if wid <= 0 {
        return false;
    }
    // SAFETY: `wid` is a live ArkUI window id.
    unsafe { f(wid, keep_on) == 0 }
}

unsafe extern "C" fn sh_on_surface_created(holder: ArkUiSurfaceHolder) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(fns) = OhosNdkVTable::get().surface_holder.as_ref() else {
            return;
        };
        let handle = unsafe { (fns.get_user_data)(holder) } as isize as i64;
        let Some(host_arc) = host(handle) else {
            return;
        };
        let raw_win = unsafe { (fns.get_native_window)(holder) };
        let Some(retained) = (unsafe { OhosNativeWindow::retain(raw_win) }) else {
            return;
        };
        let pixels = host_arc.ui(|ui| {
            ui.viewport.as_ref().map_or(PixelSize::new(0, 0), |vp| {
                PixelSize::new(
                    u32::try_from(vp.width_px).unwrap_or(0),
                    u32::try_from(vp.height_px).unwrap_or(0),
                )
            })
        });
        open_surface(&host_arc, retained, pixels);
    }));
}

unsafe extern "C" fn sh_on_surface_changed(holder: ArkUiSurfaceHolder, width: u64, height: u64) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(fns) = OhosNdkVTable::get().surface_holder.as_ref() else {
            return;
        };
        let handle = unsafe { (fns.get_user_data)(holder) } as isize as i64;
        let Some(host_arc) = host(handle) else {
            return;
        };
        let pixels = PixelSize::new(
            u32::try_from(width).unwrap_or(0),
            u32::try_from(height).unwrap_or(0),
        );
        host_arc.ui(|ui| {
            if let Some(surface) = ui.window.as_mut() {
                surface.pixels = pixels;
            }
        });
        publish_metrics(&host_arc);
    }));
}

unsafe extern "C" fn sh_on_surface_destroyed(holder: ArkUiSurfaceHolder) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(fns) = OhosNdkVTable::get().surface_holder.as_ref() else {
            return;
        };
        let handle = unsafe { (fns.get_user_data)(holder) } as isize as i64;
        if let Some(host_arc) = host(handle) {
            destroy_surface(&host_arc);
        }
    }));
}

unsafe extern "C" fn sh_on_surface_show(holder: ArkUiSurfaceHolder) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(fns) = OhosNdkVTable::get().surface_holder.as_ref() else {
            return;
        };
        let handle = unsafe { (fns.get_user_data)(holder) } as isize as i64;
        if let Some(host_arc) = host(handle) {
            host_arc
                .link
                .post(crate::PlatformCommand::Lifecycle(crate::Lifecycle::Resumed));
        }
    }));
}

unsafe extern "C" fn sh_on_surface_hide(holder: ArkUiSurfaceHolder) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(fns) = OhosNdkVTable::get().surface_holder.as_ref() else {
            return;
        };
        let handle = unsafe { (fns.get_user_data)(holder) } as isize as i64;
        if let Some(host_arc) = host(handle) {
            host_arc
                .link
                .post(crate::PlatformCommand::Lifecycle(crate::Lifecycle::Hidden));
        }
    }));
}

unsafe extern "C" fn on_surface_show(
    component: *mut sys::OH_NativeXComponent,
    _window: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(host_arc) = host_for_component(component) {
            host_arc
                .link
                .post(crate::PlatformCommand::Lifecycle(crate::Lifecycle::Resumed));
        }
    }));
}

unsafe extern "C" fn on_surface_hide(
    component: *mut sys::OH_NativeXComponent,
    _window: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(host_arc) = host_for_component(component) {
            host_arc
                .link
                .post(crate::PlatformCommand::Lifecycle(crate::Lifecycle::Hidden));
        }
    }));
}

unsafe extern "C" fn on_axis_event(
    component: *mut sys::OH_NativeXComponent,
    event: ArkUiInputEvent,
    event_type: i32,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if event.is_null() || event_type != ARKUI_UIINPUTEVENT_TYPE_AXIS {
            return;
        }
        let Some(host_arc) = host_for_component(component) else {
            return;
        };
        let Some(ui_fns) = OhosNdkVTable::get().ui_input_ext.as_ref() else {
            return;
        };
        // SAFETY: `event` is a live `ArkUI_UIInputEvent*` for this callback duration.
        let (action, x_px, y_px, dx, dy, pinch, ts_ns, modifiers) = unsafe {
            let action = (ui_fns.get_axis_action)(event);
            let x_px = (ui_fns.get_x)(event);
            let y_px = (ui_fns.get_y)(event);
            let dy = (ui_fns.get_vertical_axis)(event);
            let dx = (ui_fns.get_horizontal_axis)(event);
            let pinch = (ui_fns.get_pinch_scale)(event);
            let ts_ns = (ui_fns.get_event_time)(event);
            let mut mod_bits: u64 = 0;
            let modifiers = if let Some(get_mods) = ui_fns.get_modifier_states
                && get_mods(event, &mut mod_bits) == 0
            {
                input::modifiers_from_ohos_bits(mod_bits)
            } else {
                host_arc
                    .modifier_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .modifiers()
            };
            (action, x_px, y_px, dx, dy, pinch, ts_ns, modifiers)
        };
        let density = host_arc.ui(|ui| ui.density);
        if let Some(pointer) =
            input::build_axis_event(action, x_px, y_px, dx, dy, pinch, ts_ns, density, modifiers)
        {
            host_arc.link.post(crate::PlatformCommand::Pointer(pointer));
            host_arc.vsync_driver.prime_touch();
        }
    }));
}

pub(crate) fn bind_xcomponent(handle: i64, xcomponent_id: &str) -> bool {
    let Some(host_arc) = host(handle) else {
        return false;
    };
    host_arc.ui(|ui| {
        ui.xcomponent_id = Some(xcomponent_id.to_owned());
    });
    let (binding_id, component_ptr, pending) = {
        let mut map = XCOMPONENTS.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map
            .entry(xcomponent_id.to_owned())
            .or_insert_with(|| XComponentSlot {
                binding_id: NEXT_ID.fetch_add(1, Ordering::Relaxed) as u64,
                component: 0,
                pending_window: None,
                host_handle: None,
            });
        entry.host_handle = Some(handle);
        (
            entry.binding_id,
            entry.component,
            entry.pending_window.take(),
        )
    };
    if component_ptr != 0 {
        let raw_xc = component_ptr as *mut sys::OH_NativeXComponent;
        host_arc.bridge.a11y.attach_xcomponent(raw_xc);
        host_arc
            .vsync_driver
            .bind_xcomponent(binding_id, NonNull::new(raw_xc));
    }
    if let Some((window, pixels)) = pending {
        open_surface(&host_arc, window, pixels);
    }
    true
}

fn host_for_component(component: *mut sys::OH_NativeXComponent) -> Option<Arc<OhosHost>> {
    let id = COMPONENT_TO_ID
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(component as usize))
        .cloned()?;
    let handle = XCOMPONENTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .and_then(|slot| slot.host_handle)?;
    host(handle)
}

unsafe extern "C" fn on_surface_created(
    component: *mut sys::OH_NativeXComponent,
    window: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(id) = COMPONENT_TO_ID
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(component as usize))
            .cloned()
        else {
            return;
        };
        // SAFETY: `window` is a live `OHNativeWindow*` passed by ArkUI.
        let Some(retained) = (unsafe { OhosNativeWindow::retain(window) }) else {
            return;
        };
        let pixels = read_xcomponent_size(component, window);
        let (binding_id, bound_host) = {
            let mut map = XCOMPONENTS.lock().unwrap_or_else(|e| e.into_inner());
            let entry = map.entry(id).or_insert_with(|| XComponentSlot {
                binding_id: NEXT_ID.fetch_add(1, Ordering::Relaxed) as u64,
                component: component as usize,
                pending_window: None,
                host_handle: None,
            });
            entry.component = component as usize;
            if let Some(handle) = entry.host_handle {
                (entry.binding_id, host(handle))
            } else {
                entry.pending_window = Some((retained, pixels));
                return;
            }
        };
        if let Some(host_arc) = bound_host {
            host_arc.bridge.a11y.attach_xcomponent(component);
            host_arc
                .vsync_driver
                .bind_xcomponent(binding_id, NonNull::new(component));
            open_surface(&host_arc, retained, pixels);
        }
    }));
}

unsafe extern "C" fn on_surface_changed(
    component: *mut sys::OH_NativeXComponent,
    window: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(host_arc) = host_for_component(component) else {
            return;
        };
        let pixels = read_xcomponent_size(component, window);
        host_arc.ui(|ui| {
            if let Some(surface) = ui.window.as_mut()
                && surface.pixels != pixels
            {
                surface.pixels = pixels;
            }
        });
        publish_metrics(&host_arc);
    }));
}

unsafe extern "C" fn on_surface_destroyed(
    component: *mut sys::OH_NativeXComponent,
    _window: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(id) = COMPONENT_TO_ID
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(component as usize))
            .cloned()
        {
            let mut map = XCOMPONENTS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = map.get_mut(&id) {
                slot.pending_window = None;
            }
        }
        if let Some(host_arc) = host_for_component(component) {
            host_arc.vsync_driver.bind_xcomponent(0, None);
            destroy_surface(&host_arc);
        }
    }));
}

unsafe extern "C" fn on_touch_event(component: *mut sys::OH_NativeXComponent, window: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(host_arc) = host_for_component(component) else {
            return;
        };
        let density = host_arc.ui(|ui| ui.density);
        if input::dispatch_xcomponent_touch(component, window, density, &host_arc.link) {
            host_arc.vsync_driver.prime_touch();
        }
    }));
}

unsafe extern "C" fn on_mouse_event(component: *mut sys::OH_NativeXComponent, window: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(host_arc) = host_for_component(component) else {
            return;
        };
        let mut raw = std::mem::MaybeUninit::<sys::OH_NativeXComponent_MouseEvent>::zeroed();
        // SAFETY: `component` and `window` are live for this callback.
        if unsafe { sys::OH_NativeXComponent_GetMouseEvent(component, window, raw.as_mut_ptr()) }
            != sys::OH_NATIVEXCOMPONENT_RESULT_SUCCESS
        {
            return;
        }
        // SAFETY: `GetMouseEvent` succeeded.
        let mouse = unsafe { raw.assume_init() };
        let density = host_arc.ui(|ui| ui.density);
        if let Some(event) = input::build_mouse_event(
            mouse.action,
            mouse.button,
            mouse.x,
            mouse.y,
            mouse.timestamp,
            density,
        ) {
            host_arc.link.post(crate::PlatformCommand::Pointer(event));
            host_arc.vsync_driver.prime_touch();
        }
    }));
}

unsafe extern "C" fn on_hover_event(component: *mut sys::OH_NativeXComponent, is_hover: bool) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if is_hover {
            return;
        }
        let Some(host_arc) = host_for_component(component) else {
            return;
        };
        let exit = crate::types::PointerEvent {
            pointer: crate::types::PointerId(0),
            kind: crate::types::PointerKind::Mouse,
            phase: crate::types::Phase::Move,
            x: -1.0,
            y: -1.0,
            time_ms: 0.0,
            button: crate::types::Button::None,
            buttons: crate::types::Buttons::empty(),
            modifiers: crate::types::Modifiers::empty(),
            dx: 0.0,
            dy: 0.0,
            scroll_phase: crate::types::ScrollPhase::Discrete,
            zoom: 0.0,
            pen: None,
        };
        host_arc
            .link
            .post(crate::PlatformCommand::PointerExit(exit));
    }));
}

unsafe extern "C" fn on_focus_event(
    component: *mut sys::OH_NativeXComponent,
    _window: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(host_arc) = host_for_component(component) {
            host_arc
                .link
                .post(crate::PlatformCommand::WindowFocus(true));
        }
    }));
}

unsafe extern "C" fn on_blur_event(component: *mut sys::OH_NativeXComponent, _window: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(host_arc) = host_for_component(component) {
            host_arc
                .modifier_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            host_arc
                .link
                .post(crate::PlatformCommand::WindowFocus(false));
        }
    }));
}

unsafe extern "C" fn on_key_event(component: *mut sys::OH_NativeXComponent, _window: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(host_arc) = host_for_component(component) else {
            return;
        };
        let mut key_event: *mut sys::OH_NativeXComponent_KeyEvent = std::ptr::null_mut();
        // SAFETY: `component` is live for this callback.
        if unsafe { sys::OH_NativeXComponent_GetKeyEvent(component, &mut key_event) }
            != sys::OH_NATIVEXCOMPONENT_RESULT_SUCCESS
            || key_event.is_null()
        {
            return;
        }
        let (mut action, mut code) = (-1, -1);
        // SAFETY: `key_event` is valid for this callback.
        unsafe {
            let _ = sys::OH_NativeXComponent_GetKeyEventAction(key_event, &mut action);
            let _ = sys::OH_NativeXComponent_GetKeyEventCode(key_event, &mut code);
        }
        // System back is owned by the @Entry page's onBackPress(), matching Android's ImpastoView.
        if code == input::KEY_BACK {
            return;
        }
        let down = action == sys::OH_NATIVEXCOMPONENT_KEY_ACTION_DOWN;
        // Maintain fallback modifier state machine for API 12..=19, and prefer API 20 hardware state.
        let tracked_mods = {
            let mut tracker = host_arc
                .modifier_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.update(code, down);
            tracker.modifiers()
        };
        let modifiers =
            if let Some(get_mods) = OhosNdkVTable::get().xcomponent_ext.get_key_modifiers {
                let mut mod_bits: u64 = 0;
                // SAFETY: `key_event` is valid for this callback.
                if unsafe { get_mods(key_event, &mut mod_bits) } == 0 {
                    input::modifiers_from_ohos_bits(mod_bits)
                } else {
                    tracked_mods
                }
            } else {
                tracked_mods
            };
        if let Some(event) = input::map_key_event(down, code, modifiers) {
            host_arc.link.post(crate::PlatformCommand::Input(event));
        }
    }));
}

// ---- OH_NativeBuffer hardware texture lease (`libnative_buffer.so`) ----

type NativeBufferRefFn = unsafe extern "C" fn(*mut c_void) -> i32;

struct NativeBufferApi {
    _lib: libloading::Library,
    reference: NativeBufferRefFn,
    unreference: NativeBufferRefFn,
}

fn native_buffer_api() -> Option<&'static NativeBufferApi> {
    static API: OnceLock<Option<NativeBufferApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: `libnative_buffer.so` is an OHOS NDK API 9+ system library.
        unsafe {
            let lib = libloading::Library::new("libnative_buffer.so").ok()?;
            let reference = *lib
                .get::<NativeBufferRefFn>(b"OH_NativeBuffer_Reference\0")
                .ok()?;
            let unreference = *lib
                .get::<NativeBufferRefFn>(b"OH_NativeBuffer_Unreference\0")
                .ok()?;
            Some(NativeBufferApi {
                _lib: lib,
                reference,
                unreference,
            })
        }
    })
    .as_ref()
}

/// Retained `OH_NativeBuffer*` + optional sync fence imported on the render thread.
pub(crate) struct OhosHardwareFrame {
    buffer: NonNull<c_void>,
    fence: Mutex<Option<OwnedFd>>,
    size: PixelSize,
}

// SAFETY: `OH_NativeBuffer*` is refcounted by `OH_NativeBuffer_Reference`/`Unreference`.
unsafe impl Send for OhosHardwareFrame {}
// SAFETY: See `Send` impl above.
unsafe impl Sync for OhosHardwareFrame {}

impl OhosHardwareFrame {
    /// Retain `raw_buffer` (`OH_NativeBuffer*`) and optionally adopt `fence_fd` (>= 0).
    ///
    /// # Safety
    /// `raw_buffer` must be a live `OH_NativeBuffer*` and any non-negative `fence_fd` must
    /// transfer unique ownership of a valid sync fence fd.
    pub(crate) unsafe fn retain(
        raw_buffer: *mut c_void,
        fence_fd: i32,
        size: PixelSize,
    ) -> Option<Arc<Self>> {
        let api = native_buffer_api()?;
        let buffer = NonNull::new(raw_buffer)?;
        // SAFETY: `buffer` is a live `OH_NativeBuffer*`.
        if unsafe { (api.reference)(buffer.as_ptr()) } != 0 {
            return None;
        }
        let fence = if fence_fd >= 0 {
            // SAFETY: caller transferred ownership of `fence_fd`.
            Some(unsafe { OwnedFd::from_raw_fd(fence_fd) })
        } else {
            None
        };
        Some(Arc::new(Self {
            buffer,
            fence: Mutex::new(fence),
            size,
        }))
    }

    pub(crate) fn import_image(
        self: &Arc<Self>,
        raster: &dyn RasterBackendHost,
    ) -> Option<GpuImageBox> {
        let acquire_fence = self.fence.lock().unwrap_or_else(|e| e.into_inner()).take();
        let hold = Arc::clone(self);
        // SAFETY: `self.buffer` is retained by `hold` until the release closure runs.
        match unsafe {
            raster.import_hardware_buffer(
                HardwareBufferHandle::OhosNativeBuffer(self.buffer),
                acquire_fence,
                self.size,
                Box::new(move || drop(hold)),
            )
        } {
            Ok(image) => image,
            Err(Status::DeviceLost | Status::OutOfMemory) => None,
            Err(error) => {
                tracing::debug!(target: "impasto::gpu", %error, "OHOS NativeBuffer import failed");
                None
            }
        }
    }
}

impl Drop for OhosHardwareFrame {
    fn drop(&mut self) {
        if let Some(api) = native_buffer_api() {
            // SAFETY: `self.buffer` was retained in `retain()` and is uniquely released here.
            unsafe {
                let _ = (api.unreference)(self.buffer.as_ptr());
            }
        }
    }
}

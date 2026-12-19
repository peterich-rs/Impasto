use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock};

use dispatch2::{DispatchQueue, DispatchTime};
use embedder::{
    Boot, BootError, Command, FrameRateHint, FrameToken, Lifecycle, Link, PowerSource, Restoration,
    Services, SurfaceId, SurfaceTarget, Vsync, WindowSession, sanitize_vsync_frame_time,
};
use engine::input::{
    Button, Buttons, Modifiers, Phase, PointerEvent, PointerId, PointerKind, ScrollPhase,
};
use engine::session::{Brightness, FrameTime, Insets, Metrics, PlatformSettings, WindowDisplay};
use objc2::MainThreadMarker;
use raster::Rasterizer;

use crate::bundle;
use crate::surface::{LayerLease, MetalSurface, SurfaceGate};

#[path = "compositor.rs"]
pub(crate) mod compositor;
#[path = "input.rs"]
mod input;

#[repr(u32)]
pub(crate) enum Event {
    Ready = 1,
    Failed = 2,
    FrameRequested = 3,
    FrameCancelled = 4,
    FrameSubmitted = 5,
    FramePresented = 6,
    Closed = 7,
    Ime = 8,
    Semantics = 9,
    BackEnabled = 10,
    PlatformViews = 11,
    CompositorLayers = 12,
    ComposedFrame = 13,
    ServiceRequest = 20,
    RestorationChanged = 21,
    BackUnhandled = 22,
}

type EventFn = extern "C" fn(*mut c_void, u32, u64, *const u8, usize);
type ReleaseFn = extern "C" fn(*mut c_void);

/// The foreign caller retains its context once per host. Its callbacks accept
/// concurrent calls and marshal the borrowed event payload to UIKit themselves.
pub(crate) struct Events {
    context: usize,
    send: Option<EventFn>,
    release: Option<ReleaseFn>,
}

impl Events {
    pub(crate) fn send(&self, event: Event, value: u64, message: Option<&str>) {
        if let Some(send) = self.send {
            let (bytes, length) =
                message.map_or((ptr::null(), 0), |text| (text.as_ptr(), text.len()));
            send(
                ptr::with_exposed_provenance_mut(self.context),
                event as u32,
                value,
                bytes,
                length,
            );
        }
    }

    fn failed(&self, error: &BootError) {
        if !matches!(error, BootError::Cancelled) {
            self.send(
                Event::Failed,
                u64::from(error.code()),
                Some(&error.to_string()),
            );
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            release(ptr::with_exposed_provenance_mut(self.context));
        }
    }
}

type FrameSink = Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>;

#[derive(Default)]
struct DisplayLinkState {
    pending: Option<FrameToken>,
    order: u64,
}

struct DisplayLink {
    events: Arc<Events>,
    sink: OnceLock<FrameSink>,
    maximum_rate: AtomicU32,
    state: Mutex<DisplayLinkState>,
}

impl DisplayLink {
    fn set_maximum_rate(&self, hz: f32) {
        if hz.is_finite() && hz >= 1.0 {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "clamped positive display rate in 1..=1000 fits in u32"
            )]
            let rate = hz.round().clamp(1.0, 1_000.0) as u32;
            self.maximum_rate.store(rate, Ordering::Relaxed);
        }
    }

    fn frame(&self, token: FrameToken, seconds: f64, target_seconds: f64) {
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.pending != Some(token) {
                return;
            }
            state.pending = None;
        }
        if let Some(sink) = self.sink.get() {
            let fallback_hz = f64::from(self.maximum_rate.load(Ordering::Relaxed));
            let time = sanitize_vsync_frame_time(seconds, target_seconds, 0.0, fallback_hz);
            sink(token, time);
        }
    }
}

impl Vsync for DisplayLink {
    fn bind(&self, sink: FrameSink) {
        let _ = self.sink.set(sink);
    }

    fn request_frame(&self, token: FrameToken) {
        self.request_frame_with_rate(token, FrameRateHint::Display);
    }

    fn request_frame_with_rate(&self, token: FrameToken, hint: FrameRateHint) {
        let order = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.pending = Some(token);
            state.order = state.order.wrapping_add(1);
            state.order
        };
        let max_hz = self.maximum_rate.load(Ordering::Relaxed) as f32;
        let [minimum, maximum, preferred] = hint.range(max_hz);
        let message = format!("{order}|{minimum:.1},{maximum:.1},{preferred:.1}");
        self.events
            .send(Event::FrameRequested, token.0, Some(&message));
    }

    fn cancel_if_token(&self, token: FrameToken) {
        let order = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.pending != Some(token) {
                return;
            }
            state.pending = None;
            state.order = state.order.wrapping_add(1);
            state.order
        };
        let message = order.to_string();
        self.events
            .send(Event::FrameCancelled, token.0, Some(&message));
    }
}

struct HostServices {
    font_family: String,
    font: Arc<[u8]>,
    events: Arc<Events>,
    surface: Cell<u64>,
    ime: RefCell<Option<String>>,
    semantics: RefCell<Option<String>>,
    back_enabled: Cell<bool>,
    restoration: Restoration,
    window_group: WindowSession,
    compositor: Arc<compositor::Compositor>,
}

impl Services for HostServices {
    fn font(&self, family: &str) -> Option<&[u8]> {
        (family == self.font_family).then_some(&self.font)
    }

    fn shared_font(&self, family: &str) -> Option<Arc<[u8]>> {
        (family == self.font_family).then(|| Arc::clone(&self.font))
    }

    fn restoration(&self) -> Option<Restoration> {
        Some(self.restoration.clone())
    }

    fn window_session(&self) -> WindowSession {
        self.window_group.clone()
    }

    fn surface_attached(&self, surface: SurfaceId) {
        self.surface.set(surface.0);
        if let Some(ime) = self.ime.borrow().as_deref() {
            self.events.send(Event::Ime, surface.0, Some(ime));
        }
        if let Some(semantics) = self.semantics.borrow().as_deref() {
            self.events
                .send(Event::Semantics, surface.0, Some(semantics));
        }
        self.back_enabled(self.back_enabled.get());
    }

    fn apply_ime(&self, update: &engine::session::ImeUpdate) {
        let message = input::ime_message(update);
        self.events
            .send(Event::Ime, self.surface.get(), Some(&message));
        self.ime.replace(Some(message));
    }

    fn semantics(&self, nodes: &[embedder::ProjectedNode]) {
        let message = input::semantics_message(nodes);
        self.events
            .send(Event::Semantics, self.surface.get(), Some(&message));
        self.semantics.replace(Some(message));
    }

    fn semantics_include_platform_views(&self) -> bool {
        true
    }

    fn back_enabled(&self, enabled: bool) {
        self.back_enabled.set(enabled);
        self.events
            .send(Event::BackEnabled, u64::from(enabled), None);
    }

    fn unhandled_back(&self) {
        self.events
            .send(Event::BackUnhandled, self.surface.get(), None);
    }

    fn request_exit(&self) {
        self.unhandled_back();
    }

    fn platform_views(&self, surface: SurfaceId, views: &[engine::scene::PlatformViewPlacement]) {
        if self.compositor.configured(surface.0) {
            return;
        }
        let message = embedder::platform_views_value(views).to_string();
        self.events
            .send(Event::PlatformViews, surface.0, Some(&message));
    }
}

pub struct ImpastoIOSHost {
    link: Link,
    clock: Arc<DisplayLink>,
    gate: Arc<SurfaceGate>,
    // Only UIKit adds/removes entries. The exit callback keeps the registry
    // alive across an asynchronous close, including startup cancellation.
    layers: Arc<Mutex<HashMap<SurfaceId, LayerLease>>>,
    viewport: Mutex<Option<Metrics>>,
    restoration: Restoration,
    platform: impasto::os::NativeChannel,
    native_events: impasto::os::NativeEventChannel,
    compositor: Arc<compositor::Compositor>,
    #[cfg(debug_assertions)]
    development: Option<IosDevelopment>,
}

pub struct ImpastoIOSWindowGroup {
    session: WindowSession,
    runtime: Mutex<embedder::WeakHostRuntime>,
}

impl ImpastoIOSWindowGroup {
    fn runtime(&self) -> Result<embedder::HostRuntime, BootError> {
        let mut slot = self
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = slot.upgrade() {
            return Ok(existing);
        }
        let created = embedder::HostRuntime::new()?;
        *slot = created.downgrade();
        Ok(created)
    }
}

impl ImpastoIOSHost {
    fn start(
        root: PathBuf,
        initial_url: Option<String>,
        saved: Option<String>,
        window_group: WindowSession,
        host_runtime: embedder::HostRuntime,
        events: Arc<Events>,
    ) -> Result<Self, BootError> {
        let _ = embedder::mono_ns();
        #[cfg(debug_assertions)]
        let development =
            DevelopmentConfig::read().map_err(|error| BootError::Platform(error.to_string()))?;
        let gate = Arc::new(SurfaceGate::default());
        let layers = Arc::new(Mutex::new(HashMap::new()));
        let clock = Arc::new(DisplayLink {
            events: Arc::clone(&events),
            sink: OnceLock::new(),
            maximum_rate: AtomicU32::new(60),
            state: Mutex::new(DisplayLinkState::default()),
        });
        let launch_url = engine::session::shared(initial_url);
        let boot_gate = Arc::clone(&gate);
        let boot_events = Arc::clone(&events);
        let boot_clock = Arc::clone(&clock);
        let compositor = Arc::new(compositor::Compositor::default());
        let boot_compositor = Arc::clone(&compositor);
        let ready_events = Arc::clone(&events);
        let exit_layers = Arc::clone(&layers);
        let started = Arc::new(AtomicBool::new(false));
        let exit_started = Arc::clone(&started);
        let restore_events = Arc::clone(&events);
        let restoration = Restoration::new_notifying(saved, move || {
            restore_events.send(Event::RestorationChanged, 0, None);
        });
        let boot_restoration = restoration.clone();
        let platform_events = Arc::clone(&events);
        let platform = impasto::os::NativeChannel::new(move |id, operation, payload| {
            let request =
                serde_json::json!({ "operation": operation, "payload": payload }).to_string();
            platform_events.send(Event::ServiceRequest, id, Some(&request));
            true
        });
        let boot_platform = platform.clone();
        let exit_platform = platform.clone();
        let native_events = impasto::os::NativeEventChannel::new(platform.clone());
        let boot_native_events = native_events.clone();
        let exit_native_events = native_events.clone();
        let link = embedder::start_async_with_exit(
            host_runtime,
            move || {
                let app = bundle::prepare(root, boot_platform, boot_native_events)?;
                let pipeline_cache_dir = app
                    .plugin_services
                    .paths
                    .cache_dir()
                    .ok()
                    .map(|dir| dir.join("impasto-pipeline-cache"));
                Ok(Boot {
                    font_family: app.font_family.clone(),
                    launch: app.launch,
                    services: Box::new(HostServices {
                        font_family: app.font_family,
                        font: app.font,
                        events: Arc::clone(&boot_events),
                        surface: Cell::new(0),
                        ime: RefCell::new(None),
                        semantics: RefCell::new(None),
                        back_enabled: Cell::new(false),
                        restoration: boot_restoration,
                        window_group,
                        compositor: Arc::clone(&boot_compositor),
                    }),
                    vsync: boot_clock,
                    decoder: app.decoder,
                    modules: app.modules,
                    plugins: app.plugins,
                    plugin_services: app.plugin_services,
                    platform_runner: Some(embedder::PlatformTaskRunner::new(
                        Arc::new(|work| DispatchQueue::main().exec_async(work)),
                        |delay, work| {
                            let when =
                                DispatchTime::try_from(delay).unwrap_or(DispatchTime::FOREVER);
                            let _ = DispatchQueue::main().after(when, work);
                        },
                        || MainThreadMarker::new().is_some(),
                    )),
                    launch_url,
                    open_raster: Box::new(move |fonts| {
                        let mut raster =
                            Rasterizer::create(raster::RasterOptions::default(), fonts)?;
                        if let Some(directory) = &pipeline_cache_dir {
                            #[expect(
                                unsafe_code,
                                reason = "directory comes from iOS app sandbox CachesDirectory"
                            )]
                            // SAFETY: `pipeline_cache_dir` is an app-private subdirectory under
                            // iOS `NSSearchPathDirectory::CachesDirectory`.
                            unsafe {
                                raster.set_pipeline_cache_directory(directory.clone());
                            }
                        }
                        if let Err(status) = raster.init_gpu() {
                            tracing::warn!(target: "impasto::gpu", ?status, "eager Metal context init failed; deferring to surface attach");
                        }
                        Ok(raster)
                    }),
                    open_surface: Box::new(move |raster, target| {
                        Ok(Box::new(MetalSurface::open(
                            raster,
                            target,
                            Arc::clone(&boot_gate),
                            Arc::clone(&boot_events),
                            Arc::clone(&boot_compositor),
                        )?))
                    }),
                    dump_list: false,
                    inspect: None,
                    log_dir: None,
                    devtools: app
                        .devtools
                        .then(|| Arc::new(embedder::DiagnosticsHub::new())),
                    devtools_source_map: None,
                    inspect_dir: None,
                    config: embedder::HostConfig::from_lookup(|key| std::env::var_os(key)),
                })
            },
            move |result| match result {
                Ok(()) => {
                    started.store(true, Ordering::Release);
                    ready_events.send(Event::Ready, 0, None);
                }
                Err(error) => ready_events.failed(&error),
            },
            move |result| {
                exit_native_events.close();
                exit_platform.close();
                // The common host has stopped using all surface pointers.
                exit_layers
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .clear();
                if exit_started.load(Ordering::Acquire)
                    && let Err(error) = result
                {
                    events.failed(&error);
                }
                events.send(Event::Closed, 0, None);
            },
        )?;
        #[cfg(debug_assertions)]
        let development = development
            .map(|config| config.start(&link))
            .transpose()
            .map_err(|error| BootError::Platform(error.to_string()))?;
        Ok(Self {
            link,
            clock,
            gate,
            layers,
            viewport: Mutex::new(None),
            restoration,
            platform,
            native_events,
            compositor,
            #[cfg(debug_assertions)]
            development,
        })
    }

    fn current_surface(&self, id: u64) -> bool {
        id != 0 && self.gate.active.load(Ordering::Acquire) == id
    }

    fn update_viewport(&self, id: u64, metrics: Metrics) {
        *self
            .viewport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(metrics);
        self.link.post(Command::SurfaceChanged {
            id: SurfaceId(id),
            pixels: embedder::pixel_size(metrics),
            metrics,
        });
    }
}

static NEXT_HOST_HANDLE: AtomicUsize = AtomicUsize::new(1);
static HOSTS: LazyLock<RwLock<HashMap<usize, Arc<ImpastoIOSHost>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

pub(super) fn ffi_guard<T: Default>(work: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_default()
}

fn ffi_guard_with<T>(default: T, work: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or(default)
}

fn register_host(host: ImpastoIOSHost) -> *mut ImpastoIOSHost {
    let mut id = NEXT_HOST_HANDLE.fetch_add(1, Ordering::Relaxed);
    if id == 0 {
        id = NEXT_HOST_HANDLE.fetch_add(1, Ordering::Relaxed);
    }
    HOSTS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(id, Arc::new(host));
    ptr::with_exposed_provenance_mut(id)
}

/// Used only by synchronous C entry points. Looks up an `Arc<ImpastoIOSHost>`
/// from the handle table and releases the read lock before calling `work`, so
/// a re-entrant `impasto_ios_close` (e.g. inside `Event::PlatformViews`) removes
/// the handle without freeing `ImpastoIOSHost` while this frame is on the stack.
///
/// # Safety
/// The opaque pointer must come from `impasto_ios_start*` or be null.
unsafe fn with_host<T: Default>(
    host: *mut ImpastoIOSHost,
    work: impl FnOnce(&ImpastoIOSHost) -> T,
) -> T {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() || host.is_null() {
            return T::default();
        }
        let id = host.addr();
        let entry = HOSTS
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .cloned();
        entry.as_deref().map_or_else(T::default, work)
    })
}

/// Copy a caller-owned C string before returning to the platform.
unsafe fn string(text: *const c_char) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: the caller keeps the NUL-terminated string valid for this call.
    unsafe { CStr::from_ptr(text) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

fn metrics(width: f32, height: f32, scale: f32, padding: Insets) -> Option<Metrics> {
    if [width, height, scale]
        .into_iter()
        .any(|v| !v.is_finite() || v <= 0.0)
        || [padding.left, padding.top, padding.right, padding.bottom]
            .into_iter()
            .any(|v| !v.is_finite() || v < 0.0)
    {
        return None;
    }
    let metrics = Metrics::from_insets(width, height, scale, padding, Insets::default());
    Some(metrics)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_start(
    bundle_root: *const c_char,
    initial_url: *const c_char,
    context: *mut c_void,
    event: Option<EventFn>,
    release: Option<ReleaseFn>,
) -> *mut ImpastoIOSHost {
    // SAFETY: preserves the original no-restoration, no-group startup contract.
    unsafe {
        impasto_ios_start_restored(
            bundle_root,
            initial_url,
            ptr::null(),
            ptr::null(),
            context,
            event,
            release,
        )
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_start_restored(
    bundle_root: *const c_char,
    initial_url: *const c_char,
    restored: *const c_char,
    group: *const ImpastoIOSWindowGroup,
    context: *mut c_void,
    event: Option<EventFn>,
    release: Option<ReleaseFn>,
) -> *mut ImpastoIOSHost {
    ffi_guard_with(ptr::null_mut(), || {
        let _ = embedder::mono_ns();
        let events = Arc::new(Events {
            context: context.expose_provenance(),
            send: event,
            release,
        });
        if MainThreadMarker::new().is_none() || event.is_none() {
            return ptr::null_mut();
        }
        // SAFETY: both C strings are borrowed from the caller for this call.
        let (root, url, saved) =
            unsafe { (string(bundle_root), string(initial_url), string(restored)) };
        let Some(root) = root.filter(|root| !root.is_empty()) else {
            events.failed(&BootError::Platform(
                "missing application resource directory".into(),
            ));
            return ptr::null_mut();
        };
        // SAFETY: native host owns the optional group through this synchronous call.
        let (group, host_runtime) = match unsafe { group.as_ref() } {
            Some(group) => match group.runtime() {
                Ok(runtime) => (group.session.clone(), runtime),
                Err(error) => {
                    events.failed(&error);
                    return ptr::null_mut();
                }
            },
            None => match embedder::HostRuntime::new() {
                Ok(runtime) => (WindowSession::default(), runtime),
                Err(error) => {
                    events.failed(&error);
                    return ptr::null_mut();
                }
            },
        };
        match ImpastoIOSHost::start(
            PathBuf::from(root),
            url,
            saved,
            group,
            host_runtime,
            Arc::clone(&events),
        ) {
            Ok(host) => register_host(host),
            Err(error) => {
                events.failed(&error);
                ptr::null_mut()
            }
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_close(host: *mut ImpastoIOSHost) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_some() && !host.is_null() {
            let removed = HOSTS
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&host.addr());
            if let Some(host) = removed {
                host.native_events.close();
                host.platform.close();
                host.compositor.reset(0);
                host.gate.visible.store(false, Ordering::Release);
                host.gate.active.store(0, Ordering::Release);
                host.link.request_shutdown();
            }
        }
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_attach(
    host: *mut ImpastoIOSHost,
    metal_layer: *mut c_void,
    width: f32,
    height: f32,
    scale: f32,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
) -> u64 {
    let work = |host: &ImpastoIOSHost| {
        if host.gate.active.load(Ordering::Acquire) != 0 {
            return 0;
        }
        let Some(metrics) = metrics(
            width,
            height,
            scale,
            Insets {
                left,
                top,
                right,
                bottom,
            },
        ) else {
            return 0;
        };
        // SAFETY: the caller owns a live CAMetalLayer for the entire call.
        let Some(lease) = (unsafe { LayerLease::retain(metal_layer) }) else {
            return 0;
        };
        let id = SurfaceId::fresh();
        let target = SurfaceTarget::new(id, lease.ptr(), metrics);
        host.layers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(id, lease);
        host.gate.active.store(id.0, Ordering::Release);
        host.compositor.reset(id.0);
        *host
            .viewport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(metrics);
        host.link.post(Command::SurfaceReady(target));
        id.0
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_resize(
    host: *mut ImpastoIOSHost,
    surface: u64,
    width: f32,
    height: f32,
    scale: f32,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
) {
    let work = |host: &ImpastoIOSHost| {
        if host.current_surface(surface)
            && let Some(mut metrics) = metrics(
                width,
                height,
                scale,
                Insets {
                    left,
                    top,
                    right,
                    bottom,
                },
            )
        {
            if let Some(previous) = *host
                .viewport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
            {
                metrics.view_insets = previous.view_insets;
                metrics.inset_bottom = metrics.padding.bottom.max(metrics.view_insets.bottom);
                metrics.keyboard_occlusion = previous.keyboard_occlusion;
                metrics.keyboard_animation = previous.keyboard_animation;
            }
            host.update_viewport(surface, metrics);
        }
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_detach(host: *mut ImpastoIOSHost, surface: u64) {
    let work = |host: &ImpastoIOSHost| {
        if host.current_surface(surface) {
            host.gate.active.store(0, Ordering::Release);
            *host
                .viewport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            host.platform.cancel_pending();
            host.compositor.reset(0);
            host.link.begin_destroy(SurfaceId(surface));
        }
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_dropped(
    host: *mut ImpastoIOSHost,
    surface: u64,
) -> bool {
    let work = |host: &ImpastoIOSHost| {
        let id = SurfaceId(surface);
        let mut layers = host
            .layers
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !layers.contains_key(&id) {
            return true;
        }
        if host.link.poll_dropped(id) {
            layers.remove(&id);
            return true;
        }
        false
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_frame(
    host: *mut ImpastoIOSHost,
    token: u64,
    timestamp_seconds: f64,
    target_seconds: f64,
) {
    ffi_guard(|| {
        // SAFETY: the foreign caller supplies a live host or null.
        let clock = unsafe { with_host(host, |host| Some(Arc::clone(&host.clock))) };
        if let Some(clock) = clock {
            clock.frame(FrameToken(token), timestamp_seconds, target_seconds);
        }
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_lifecycle(host: *mut ImpastoIOSHost, state: u32) {
    let work = |host: &ImpastoIOSHost| {
        let lifecycle = match state {
            0 => Lifecycle::Detached,
            1 => Lifecycle::Resumed,
            2 => Lifecycle::Inactive,
            3 => Lifecycle::Hidden,
            4 => Lifecycle::Paused,
            _ => return,
        };
        host.gate.visible.store(
            matches!(lifecycle, Lifecycle::Resumed | Lifecycle::Inactive),
            Ordering::Release,
        );
        host.link.post(Command::Lifecycle(lifecycle));
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_focus(host: *mut ImpastoIOSHost, focused: bool) {
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, |host| host.link.post(Command::WindowFocus(focused))) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_invalidate(host: *mut ImpastoIOSHost) {
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, |host| host.link.post(Command::Invalidate)) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_memory_warning(host: *mut ImpastoIOSHost) {
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, |host| host.link.post(Command::MemoryWarning)) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_open_url(host: *mut ImpastoIOSHost, url: *const c_char) {
    let work = |host: &ImpastoIOSHost| {
        // SAFETY: url is valid for the duration of this C call.
        if let Some(url) = unsafe { string(url) } {
            host.link.post(Command::LaunchUrl(url));
        }
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_settings(
    host: *mut ImpastoIOSHost,
    locale: *const c_char,
    text_scale: f32,
    dark: bool,
    reduce_motion: bool,
    bold_text: bool,
    high_contrast: bool,
) {
    let work = |host: &ImpastoIOSHost| {
        // SAFETY: locale is valid for the duration of this C call.
        let locale = unsafe { string(locale) }.unwrap_or_default();
        let text_scale = if text_scale.is_finite() && text_scale > 0.0 {
            text_scale
        } else {
            1.0
        };
        host.link.post(Command::Settings(PlatformSettings {
            locale,
            text_scale,
            brightness: if dark {
                Brightness::Dark
            } else {
                Brightness::Light
            },
            reduce_motion,
            reduce_transparency: false,
            bold_text,
            high_contrast,
        }));
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_display(host: *mut ImpastoIOSHost, display_id: i32, hz: f32) {
    let work = |host: &ImpastoIOSHost| {
        host.clock.set_maximum_rate(hz);
        host.link.post(Command::WindowDisplay(WindowDisplay {
            display_id: (display_id >= 0).then_some(display_id),
            refresh_rate: (hz.is_finite() && hz > 0.0).then_some(hz),
            features: Vec::new(),
        }));
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_power_source(
    host: *mut ImpastoIOSHost,
    on_external_power: bool,
) {
    let work = |host: &ImpastoIOSHost| {
        let source = if on_external_power {
            PowerSource::External
        } else {
            PowerSource::Battery
        };
        host.link.post(Command::PowerSource(source));
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_pointer(
    host: *mut ImpastoIOSHost,
    pointer: u64,
    kind: u32,
    phase: u32,
    x: f32,
    y: f32,
    seconds: f64,
    button: u32,
    buttons: u32,
    modifiers: u32,
    dx: f32,
    dy: f32,
    zoom: f32,
) {
    let work = |host: &ImpastoIOSHost| {
        let Some(kind) = [
            PointerKind::Touch,
            PointerKind::Mouse,
            PointerKind::Pen,
            PointerKind::Trackpad,
        ]
        .get(kind as usize) else {
            return;
        };
        let Some(phase) = [
            Phase::Down,
            Phase::Move,
            Phase::Up,
            Phase::Cancel,
            Phase::Wheel,
            Phase::Zoom,
        ]
        .get(phase as usize) else {
            return;
        };
        let Some(button) = [
            Button::None,
            Button::Primary,
            Button::Secondary,
            Button::Auxiliary,
        ]
        .get(button as usize) else {
            return;
        };
        if !seconds.is_finite()
            || [x, y, dx, dy, zoom]
                .into_iter()
                .any(|value| !value.is_finite())
        {
            return;
        }
        host.link.post(Command::Pointer(PointerEvent {
            pointer: PointerId(pointer),
            kind: *kind,
            phase: *phase,
            x,
            y,
            time_ms: seconds * 1_000.0,
            button: *button,
            buttons: Buttons::from_bits(u8::try_from(buttons & 0b111).unwrap_or_default()),
            modifiers: Modifiers::from_bits(u8::try_from(modifiers & 0b1111).unwrap_or_default()),
            dx,
            dy,
            scroll_phase: ScrollPhase::Discrete,
            zoom,
            pen: None,
        }));
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub extern "C" fn impasto_ios_window_group_new() -> *mut ImpastoIOSWindowGroup {
    ffi_guard_with(ptr::null_mut(), || {
        Box::into_raw(Box::new(ImpastoIOSWindowGroup {
            session: WindowSession::default(),
            runtime: Mutex::new(embedder::WeakHostRuntime::new()),
        }))
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_group_free(group: *mut ImpastoIOSWindowGroup) {
    ffi_guard(|| {
        if !group.is_null() {
            // SAFETY: this consumes the caller's only ownership of the group.
            drop(unsafe { Box::from_raw(group) });
        }
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_restoration_copy(
    host: *mut ImpastoIOSHost,
    buffer: *mut u8,
    capacity: usize,
) -> usize {
    let work = |host: &ImpastoIOSHost| {
        let Some(state) = host.restoration.saved_state() else {
            return 0;
        };
        if !buffer.is_null() && capacity >= state.len() {
            // SAFETY: caller owns the writable buffer for capacity bytes.
            unsafe { ptr::copy_nonoverlapping(state.as_ptr(), buffer, state.len()) };
        }
        state.len()
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_service_pending(
    host: *mut ImpastoIOSHost,
    request: u64,
) -> bool {
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, |host| host.platform.contains(request)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_service_result(
    host: *mut ImpastoIOSHost,
    request: u64,
    status: u32,
    payload: *const c_char,
) -> bool {
    let work = |host: &ImpastoIOSHost| {
        // SAFETY: payload is borrowed from Swift for this call only.
        let payload = unsafe { string(payload) };
        let result = if status == 0 {
            Ok(payload)
        } else {
            Err(impasto::os::ChannelError::Platform(
                payload.unwrap_or_else(|| "iOS platform request failed".into()),
            ))
        };
        host.platform.complete(request, result)
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_service_event(
    host: *mut ImpastoIOSHost,
    topic: *const c_char,
    payload: *const c_char,
) -> bool {
    let work = |host: &ImpastoIOSHost| {
        // SAFETY: Swift borrows both NUL-terminated strings for the duration of this call.
        let (Some(topic), Some(payload)) = (unsafe { (string(topic), string(payload)) }) else {
            return false;
        };
        host.native_events.emit(&topic, &payload)
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) }
}

struct TextureOwner {
    value: usize,
    release: Option<ReleaseFn>,
}

impl Drop for TextureOwner {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release(ptr::with_exposed_provenance_mut(self.value));
        }
    }
}

fn external_source(name: &str) -> Option<String> {
    if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return None;
    }
    Some(format!("external:{name}"))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_texture_publish(
    host: *mut ImpastoIOSHost,
    name: *const c_char,
    frame: embedder::NativeMetalFrame,
) -> bool {
    ffi_guard(|| {
        // SAFETY: Swift transfers a retained, immutable Core Video frame on every call.
        let frame = unsafe { frame.into_import() };
        let work = |host: &ImpastoIOSHost| {
            // SAFETY: Swift borrows the name for this call.
            let Some(source) = (unsafe { string(name) })
                .as_deref()
                .and_then(external_source)
            else {
                return false;
            };
            let Some(import) = frame else {
                host.link.post(Command::ExternalTextureRejected);
                return false;
            };
            if host.gate.active.load(Ordering::Acquire) == 0 {
                return false;
            }
            host.link.post(Command::ExternalGpuTexture {
                source,
                frame: Some(import),
            });
            true
        };
        // SAFETY: the foreign caller supplies a live host or null.
        unsafe { with_host(host, work) }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_texture_geometry(
    host: *mut ImpastoIOSHost,
    name: *const c_char,
    bits: u32,
    aspect: f32,
) {
    let work = |host: &ImpastoIOSHost| {
        // SAFETY: Swift borrows the name for this call.
        let source = unsafe { string(name) };
        if let (Some(source), Some(transform)) = (
            source.as_deref().and_then(external_source),
            impasto::SurfaceTransform::from_bits(bits),
        ) {
            host.link.post(Command::ExternalTextureGeometry {
                source,
                geometry: impasto::FrameGeometry {
                    transform,
                    pixel_aspect_ratio: aspect,
                },
            });
        }
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

/// Reports a rejected external texture.
///
/// # Safety
/// The handle must be null or a live host owned by the calling UIKit thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_texture_rejected(host: *mut ImpastoIOSHost) {
    let work = |host: &ImpastoIOSHost| host.link.post(Command::ExternalTextureRejected);
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_texture_frame(
    host: *mut ImpastoIOSHost,
    name: *const c_char,
    metal_texture: *mut c_void,
    width: u32,
    height: u32,
    context: *mut c_void,
    release: Option<ReleaseFn>,
) -> bool {
    ffi_guard(|| {
        let owner = Arc::new(TextureOwner {
            value: context.expose_provenance(),
            release,
        });
        let work = |host: &ImpastoIOSHost| {
            // SAFETY: name is borrowed for this C call.
            let Some(source) = (unsafe { string(name) })
                .as_deref()
                .and_then(external_source)
            else {
                return false;
            };
            if metal_texture.is_null()
                || width == 0
                || height == 0
                || width.max(height) > 16384
                || host.gate.active.load(Ordering::Acquire) == 0
            {
                return false;
            }
            let texture = metal_texture.expose_provenance();
            host.link.post(Command::ExternalGpuTexture {
                source,
                frame: Some(Box::new(move |engine| {
                    let owner = Arc::clone(&owner);
                    // SAFETY: the retained owner keeps the ready producer texture alive.
                    unsafe {
                        engine.import_metal_texture(
                            ptr::with_exposed_provenance(texture),
                            [width, height],
                            move || drop(owner),
                        )
                    }
                })),
            });
            true
        };
        // SAFETY: the foreign caller supplies a live host or null.
        unsafe { with_host(host, work) }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_texture_unregister(
    host: *mut ImpastoIOSHost,
    name: *const c_char,
) {
    let work = |host: &ImpastoIOSHost| {
        // SAFETY: name is borrowed for this synchronous call.
        if let Some(source) = (unsafe { string(name) })
            .as_deref()
            .and_then(external_source)
        {
            host.link.post(Command::ExternalGpuTexture {
                source,
                frame: None,
            });
        }
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[cfg(debug_assertions)]
static DEVELOPMENT_WINDOW: AtomicBool = AtomicBool::new(false);

#[cfg(debug_assertions)]
struct DevelopmentWindow;

#[cfg(debug_assertions)]
impl Drop for DevelopmentWindow {
    fn drop(&mut self) {
        DEVELOPMENT_WINDOW.store(false, Ordering::Release);
    }
}

#[cfg(debug_assertions)]
struct DevelopmentConfig {
    state: Arc<embedder::dev_channel::Development>,
    directory: PathBuf,
    id: String,
    address: Option<std::net::SocketAddrV4>,
    port: Option<u16>,
    files: bool,
    window: DevelopmentWindow,
}

#[cfg(debug_assertions)]
struct IosDevelopment {
    state: Arc<embedder::dev_channel::Development>,
    directory: PathBuf,
    files: bool,
    _server: Mutex<Option<embedder::dev_channel::Server>>,
    _window: DevelopmentWindow,
}

#[cfg(debug_assertions)]
impl DevelopmentConfig {
    fn read() -> std::io::Result<Option<Self>> {
        use objc2_foundation::NSSearchPathDirectory;
        let (Ok(token), Ok(id)) = (
            std::env::var("IMPASTO_DEV_SESSION"),
            std::env::var("IMPASTO_DEV_APP_ID"),
        ) else {
            return Ok(None);
        };
        if DEVELOPMENT_WINDOW.swap(true, Ordering::AcqRel) {
            return Ok(None);
        }
        let window = DevelopmentWindow;
        let caches = PathBuf::from(
            bundle::sandbox_directory(NSSearchPathDirectory::CachesDirectory)
                .map_err(|error| std::io::Error::other(error.to_string()))?,
        );
        let state = embedder::dev_channel::prepare(
            token.clone(),
            &caches,
            embedder::dev_channel::Logging {
                terminal: false,
                verbose: std::env::var("IMPASTO_DEV_VERBOSE").as_deref() == Ok("1"),
            },
        )?;
        let root = caches.join("ImpastoUpdates");
        let directory = root.join(&token);
        std::fs::create_dir_all(&directory)?;
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                if entry.path() != directory && entry.file_name().len() == 64 {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        let address = std::env::var("IMPASTO_DEV_ADDR")
            .ok()
            .and_then(|value| value.parse().ok());
        let port = std::env::var("IMPASTO_DEV_PORT")
            .ok()
            .and_then(|value| value.parse().ok());
        let files = std::env::var("IMPASTO_DEV_FILES").as_deref() == Ok("1");
        Ok(Some(Self {
            state,
            directory,
            id,
            address,
            port,
            files,
            window,
        }))
    }

    fn start(self, link: &Link) -> std::io::Result<IosDevelopment> {
        use embedder::dev_channel::Server;

        let server = if let Some(address) = self.address {
            Some(Server::connect_tcp(
                Arc::clone(&self.state),
                link.poster(),
                self.id,
                address,
            )?)
        } else if let Some(port) = self.port {
            let listen = |port| {
                Server::listen_tcp(
                    Arc::clone(&self.state),
                    link.poster(),
                    self.id.clone(),
                    port,
                )
            };
            let (server, bound) = match listen(port) {
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => listen(0)?,
                result => result?,
            };
            std::fs::write(self.directory.join("port"), bound.to_string())?;
            Some(server)
        } else {
            None
        };
        Ok(IosDevelopment {
            state: self.state,
            directory: self.directory,
            files: self.files,
            _server: Mutex::new(server),
            _window: self.window,
        })
    }
}

/// Submits a request noticed by the Swift file watcher on a Wi-Fi development session.
///
/// # Safety
/// The handle must be null or a live host owned by the calling UIKit thread.
#[cfg(debug_assertions)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_development_file(host: *mut ImpastoIOSHost, revision: u64) {
    let work = |host: &ImpastoIOSHost| {
        if let Some(development) = &host.development
            && development.files
        {
            development.state.serve_file(
                host.link.poster(),
                development.directory.clone(),
                revision,
            );
        }
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    type EventLog = Arc<Mutex<Vec<(u32, u64, String)>>>;

    extern "C" fn capture_event(
        context: *mut c_void,
        kind: u32,
        value: u64,
        message: *const u8,
        length: usize,
    ) {
        if context.is_null() {
            return;
        }
        // SAFETY: test passes a leaked Box<EventLog> via raw pointer and frees it in release_event_log.
        let log = unsafe { &*(context.cast::<EventLog>()) };
        let text = if message.is_null() || length == 0 {
            String::new()
        } else {
            // SAFETY: Events::send passes a valid UTF-8 slice for the duration of this call.
            let slice = unsafe { std::slice::from_raw_parts(message, length) };
            String::from_utf8_lossy(slice).into_owned()
        };
        log.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((kind, value, text));
    }

    extern "C" fn release_event_log(context: *mut c_void) {
        if !context.is_null() {
            // SAFETY: matches Box::into_raw in test setup.
            unsafe { drop(Box::from_raw(context.cast::<EventLog>())) };
        }
    }

    #[test]
    fn display_link_orders_requests_and_ignores_stale_cancels_and_frames() {
        let log: EventLog = Arc::new(Mutex::new(Vec::new()));
        let context = Box::into_raw(Box::new(Arc::clone(&log))).cast::<c_void>();
        let events = Arc::new(Events {
            context: context.expose_provenance(),
            send: Some(capture_event),
            release: Some(release_event_log),
        });
        let clock = DisplayLink {
            events,
            sink: OnceLock::new(),
            maximum_rate: AtomicU32::new(60),
            state: Mutex::new(DisplayLinkState::default()),
        };
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let delivered_sink = Arc::clone(&delivered);
        clock.bind(Arc::new(move |token, _| {
            delivered_sink
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(token);
        }));

        clock.request_frame(FrameToken(1));
        clock.cancel_if_token(FrameToken(1));
        clock.request_frame(FrameToken(2));
        clock.cancel_if_token(FrameToken(1));
        clock.frame(FrameToken(1), 1.0, 1.016);
        clock.frame(FrameToken(2), 1.016, 1.032);
        clock.frame(FrameToken(2), 1.032, 1.048);

        let recorded = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(recorded.len(), 3);
        assert_eq!(recorded[0].0, Event::FrameRequested as u32);
        assert_eq!(recorded[0].1, 1);
        assert!(recorded[0].2.starts_with("1|"));
        assert_eq!(recorded[1].0, Event::FrameCancelled as u32);
        assert_eq!(recorded[1].1, 1);
        assert_eq!(recorded[1].2, "2");
        assert_eq!(recorded[2].0, Event::FrameRequested as u32);
        assert_eq!(recorded[2].1, 2);
        assert!(recorded[2].2.starts_with("3|"));

        assert_eq!(
            *delivered
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            [FrameToken(2)],
        );
    }
}

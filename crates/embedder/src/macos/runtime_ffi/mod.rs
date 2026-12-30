//! Control-inverted macOS 4-object C ABI (`ImpastoRuntime` / `ImpastoWindow` /
//! `ImpastoSurface` / `ImpastoScriptContext` / `SharedStateGroup`).
//!
//! AppKit/Swift owns `main()`, `NSApplication`, and `NSWindow` (observing via
//! `NotificationCenter`, never hijacking `NSWindowDelegate`). All handles are
//! caller-owned opaque `Arc` pointers via [`crate::ffi_handles`] with zero
//! process-global `HOSTS` tables.

use std::ffi::{CString, c_char, c_void};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::AtomicI32;
use std::sync::{Arc, Mutex, OnceLock};

use objc2::MainThreadMarker;

use crate::ffi_handles::{arc_clone_raw, arc_into_raw, arc_take_raw};
use crate::macos::app::{PngDecoder, dispatch_main, dispatch_main_after_cancellable, sandbox_dirs};
use crate::macos::compositor::Compositor;
use crate::macos::surface::MetalSurface;
use crate::macos::vsync::DisplayLink;
use crate::plugin::os::{ChannelError, NativeChannel, NativeEventChannel};
use crate::plugin::{FrameGeometry, PluginBundle, PluginServices, SurfaceTransform};
use crate::types::{
    AutoCapitalize, Brightness, Button, Buttons, Cursor, ImeUpdate, Insets, KeyboardType, Metrics,
    Modifiers, Phase, PlatformSettings, PointerEvent, PointerId, PointerKind, Rect, ScrollPhase,
    WindowDisplay,
};
use crate::{
    AttachScriptOptions, HostConfig, MemoryPressureLevel, NativeMetalFrame, NativePtr,
    PlatformCommand, PlatformTaskRunner, PowerSource, ProgramRequest, RuntimeHandle, RuntimeSpec,
    ScriptEvictionPolicy, ScriptExecutionPolicy, ScriptHandle, ScriptSpec, ScriptState, Services,
    SharedStateGroup, SnapshotTierKind, SurfaceHandle, SurfaceId, SurfaceSpec, SurfaceTarget,
    Vsync, WindowCallbacks, WindowHandle, WindowLifecycle, WindowSpaceInsets, WindowSpec,
    c_str_to_string, external_texture_source, ffi_guard, ffi_guard_with, installed_backend_factory,
    pixel_size,
};

static APP_PLUGINS: OnceLock<PluginBundle> = OnceLock::new();

pub fn install_plugins(bundle: PluginBundle) -> bool {
    let installed = APP_PLUGINS.get_or_init(|| bundle);
    ptr::fn_addr_eq(installed.register, bundle.register)
}

pub(crate) fn installed_plugins() -> Option<PluginBundle> {
    APP_PLUGINS.get().copied()
}

pub struct MacRuntimeObj {
    runtime: Arc<dyn RuntimeHandle>,
}

pub struct MacWindowObj {
    window: Arc<dyn WindowHandle>,
    vsync: Arc<DisplayLink>,
    channel: NativeChannel,
    events: NativeEventChannel,
}

pub struct MacSurfaceObj {
    surface: Arc<dyn SurfaceHandle>,
    compositor: Option<Arc<Compositor>>,
    active_layer: Mutex<Option<SurfaceId>>,
}

pub struct MacScriptObj {
    script: Arc<dyn ScriptHandle>,
}

pub struct MacStateGroupObj {
    group: SharedStateGroup,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ImpastoMacOSWindowCallbacks {
    pub context: *mut c_void,
    pub back_enabled_changed: Option<extern "C" fn(*mut c_void, bool)>,
    pub unhandled_back: Option<extern "C" fn(*mut c_void)>,
    pub open_url: Option<extern "C" fn(*mut c_void, *const c_char)>,
    pub service_request: Option<extern "C" fn(*mut c_void, u64, *const c_char, *const c_char)>,
    pub release: Option<extern "C" fn(*mut c_void)>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ImpastoMacOSSurfaceCallbacks {
    pub context: *mut c_void,
    pub ime_update: Option<extern "C" fn(*mut c_void, *const c_char)>,
    pub compositor_layers: Option<extern "C" fn(*mut c_void, usize) -> bool>,
    pub composed_frame: Option<extern "C" fn(*mut c_void, *const c_char) -> bool>,
    pub request_exit: Option<extern "C" fn(*mut c_void)>,
    pub release: Option<extern "C" fn(*mut c_void)>,
}

struct WindowCallbackBridge {
    context: usize,
    back_enabled_changed: Option<extern "C" fn(*mut c_void, bool)>,
    unhandled_back: Option<extern "C" fn(*mut c_void)>,
    open_url: Option<extern "C" fn(*mut c_void, *const c_char)>,
    release: Option<extern "C" fn(*mut c_void)>,
}

impl WindowCallbacks for WindowCallbackBridge {
    fn back_enabled_changed(&self, enabled: bool) {
        if let Some(cb) = self.back_enabled_changed {
            let ctx = self.context;
            dispatch_main(Box::new(move || {
                cb(ptr::with_exposed_provenance_mut(ctx), enabled);
            }));
        }
    }

    fn unhandled_back(&self) {
        if let Some(cb) = self.unhandled_back {
            let ctx = self.context;
            dispatch_main(Box::new(move || {
                cb(ptr::with_exposed_provenance_mut(ctx));
            }));
        }
    }

    fn open_url(&self, url: &str) {
        if let Some(cb) = self.open_url
            && let Ok(c_url) = CString::new(url)
        {
            let ctx = self.context;
            dispatch_main(Box::new(move || {
                cb(ptr::with_exposed_provenance_mut(ctx), c_url.as_ptr());
            }));
        }
    }
}

impl Drop for WindowCallbackBridge {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            let ctx = self.context;
            dispatch_main(Box::new(move || {
                release(ptr::with_exposed_provenance_mut(ctx));
            }));
        }
    }
}

struct SurfaceServicesBridge {
    context: usize,
    ime_update: Option<extern "C" fn(*mut c_void, *const c_char)>,
    request_exit: Option<extern "C" fn(*mut c_void)>,
    release: Option<extern "C" fn(*mut c_void)>,
    platform_views: bool,
    font: Arc<[u8]>,
}

impl Drop for SurfaceServicesBridge {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            let ctx = self.context;
            dispatch_main(Box::new(move || {
                release(ptr::with_exposed_provenance_mut(ctx));
            }));
        }
    }
}

impl Services for SurfaceServicesBridge {
    fn font(&self, family: &str) -> Option<&[u8]> {
        (family == "Sans").then_some(&self.font)
    }

    fn shared_font(&self, family: &str) -> Option<Arc<[u8]>> {
        (family == "Sans").then(|| Arc::clone(&self.font))
    }

    fn semantics_include_platform_views(&self) -> bool {
        self.platform_views
    }

    fn supports_window_drag_regions(&self) -> bool {
        true
    }

    fn set_cursor(&self, cursor: Cursor) {
        crate::macos::app::apply_system_cursor(cursor);
    }

    fn set_clipboard(&self, text: &str) -> bool {
        crate::macos::app::write_system_clipboard(text)
    }

    fn apply_ime(&self, update: &ImeUpdate) {
        if let Some(cb) = self.ime_update
            && let Ok(c_json) = CString::new(encode_ime_update(update))
        {
            let ctx = self.context;
            dispatch_main(Box::new(move || {
                cb(ptr::with_exposed_provenance_mut(ctx), c_json.as_ptr());
            }));
        }
    }

    fn request_exit(&self) {
        if let Some(cb) = self.request_exit {
            let ctx = self.context;
            dispatch_main(Box::new(move || {
                cb(ptr::with_exposed_provenance_mut(ctx));
            }));
        }
    }
}

fn encode_ime_update(update: &ImeUpdate) -> String {
    let state = match update {
        ImeUpdate::Show(state) | ImeUpdate::Update(state) => state,
        ImeUpdate::Hide => return "{\"shown\":false}".to_owned(),
    };
    let keyboard = match state.keyboard {
        KeyboardType::Text => "text",
        KeyboardType::Number => "number",
        KeyboardType::Decimal => "decimal",
        KeyboardType::Phone => "phone",
        KeyboardType::Email => "email",
        KeyboardType::Url => "url",
        KeyboardType::Name => "name",
        KeyboardType::Password => "password",
    };
    let auto_capitalize = match state.options.autocapitalize {
        AutoCapitalize::None => "none",
        AutoCapitalize::Sentences => "sentences",
        AutoCapitalize::Words => "words",
        AutoCapitalize::Characters => "characters",
    };
    let (compose_start, compose_end) = state.composing.as_ref().map_or((-1, -1), |r| {
        (
            i32::try_from(r.start).unwrap_or(-1),
            i32::try_from(r.end).unwrap_or(-1),
        )
    });
    serde_json::json!({
        "shown": true,
        "client": state.client,
        "ack": state.ack,
        "node": state.node,
        "text": state.text,
        "start": state.selection.start,
        "end": state.selection.end,
        "composeStart": compose_start,
        "composeEnd": compose_end,
        "action": state.action.name(),
        "multiline": state.options.multiline,
        "secure": state.options.secure,
        "autocorrect": state.options.autocorrect,
        "spellcheck": state.options.spellcheck,
        "autocapitalize": auto_capitalize,
        "keyboard": keyboard,
        "autofill": state.autofill,
        "x": state.caret.x,
        "y": state.caret.y,
        "w": state.caret.w,
        "h": state.caret.h,
    })
    .to_string()
}

fn default_font_bytes(factory_font: &'static [u8]) -> Arc<[u8]> {
    std::fs::read("/System/Library/Fonts/Supplemental/Arial.ttf")
        .map(Arc::from)
        .unwrap_or_else(|_| Arc::from(factory_font))
}

fn default_bundle_assets() -> PathBuf {
    objc2_foundation::NSBundle::mainBundle()
        .resourceURL()
        .and_then(|url| url.path())
        .map(|path| PathBuf::from(path.to_string()).join("assets"))
        .unwrap_or_default()
}

/// Creates a process-embeddable `ImpastoRuntime`.
///
/// # Safety
/// `cache_dir` must be null or a valid NUL-terminated UTF-8 C string for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_runtime_create(
    execution_policy: u32,
    max_lanes: u32,
    eviction_policy: u32,
    max_background_contexts: u32,
    cache_dir: *const c_char,
) -> *mut Arc<MacRuntimeObj> {
    ffi_guard_with(ptr::null_mut(), || {
        let _ = crate::mono_ns();
        let Some(factory) = installed_backend_factory() else {
            return ptr::null_mut();
        };
        let execution = if execution_policy == 1 {
            ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new((max_lanes as usize).max(1))
                    .unwrap_or(NonZeroUsize::MIN),
            }
        } else {
            ScriptExecutionPolicy::MainInteractive
        };
        let eviction = if eviction_policy == 1 {
            ScriptEvictionPolicy::Lru {
                max_background_contexts: max_background_contexts as usize,
            }
        } else {
            ScriptEvictionPolicy::Never
        };
        // SAFETY: `cache_dir` is either null or a valid NUL-terminated C string for this call.
        let cache = unsafe { c_str_to_string(cache_dir) }
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let paths = sandbox_dirs();
        let pipeline_cache_dir = cache
            .as_ref()
            .map(|dir| dir.join("pipeline-cache"))
            .or_else(|| {
                paths
                    .cache_dir()
                    .ok()
                    .map(|d| d.join("impasto-pipeline-cache"))
            });
        let spec = RuntimeSpec {
            font_family: "Sans".to_owned(),
            primary_font: Some(default_font_bytes(factory.default_sans_font())),
            system_font_aliases: &[
                ("SansCJK", &["Hiragino Sans GB", "PingFang SC"]),
                ("Monospace", &[".SF NS Mono", "SF Mono", "Menlo", "Courier"]),
                ("monospace", &[".SF NS Mono", "SF Mono", "Menlo", "Courier"]),
            ],
            execution_policy: execution,
            eviction_policy: eviction,
            pipeline_cache_dir,
            cache_dir: cache.or_else(|| paths.cache_dir().ok().map(PathBuf::from)),
            paths,
            app_display_name: crate::macos::window::bundled_app_name(),
            decoder: Some(Arc::new(PngDecoder {
                directory: default_bundle_assets(),
            })),
            plugins: installed_plugins(),
            config: HostConfig::from_lookup(|key| std::env::var_os(key)),
            ..RuntimeSpec::default()
        };
        match factory.create_runtime(spec) {
            Ok(runtime) => arc_into_raw(Arc::new(MacRuntimeObj { runtime })),
            Err(_) => ptr::null_mut(),
        }
    })
}

/// Trims runtime memory according to `level` (`0`=Moderate, `1`=Background, `2`=Critical).
///
/// # Safety
/// `runtime` must be null or a live handle returned by `impasto_macos_runtime_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_runtime_trim_memory(
    runtime: *mut Arc<MacRuntimeObj>,
    level: u32,
) {
    ffi_guard(|| {
        // SAFETY: caller passes a live handle from `impasto_macos_runtime_create`.
        let Some(rt) = (unsafe { arc_clone_raw(runtime) }) else {
            return;
        };
        let pressure = match level {
            0 => MemoryPressureLevel::Moderate,
            1 => MemoryPressureLevel::Background,
            _ => MemoryPressureLevel::Critical,
        };
        rt.runtime.trim_memory(pressure);
    });
}

/// Dispatches an OS deep link URL to the runtime.
///
/// # Safety
/// `runtime` must be null or a live runtime handle; `url` must be null or a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_runtime_open_url(
    runtime: *mut Arc<MacRuntimeObj>,
    url: *const c_char,
) -> bool {
    ffi_guard(|| {
        // SAFETY: `runtime` and `url` are valid for this call.
        let (Some(rt), Some(url)) = (unsafe { (arc_clone_raw(runtime), c_str_to_string(url)) })
        else {
            return false;
        };
        rt.runtime.open_url(&url)
    })
}

/// Closes and joins the runtime, consuming the caller-owned handle.
///
/// # Safety
/// `runtime` must be null or a live handle not used again after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_runtime_close(runtime: *mut Arc<MacRuntimeObj>) {
    ffi_guard(|| {
        // SAFETY: caller transfers unique ownership of `runtime`.
        if let Some(rt) = unsafe { arc_take_raw(runtime) } {
            let _ = rt.runtime.close_and_join();
        }
    });
}

/// Creates an echo-free `SharedStateGroup` scoped to `runtime`.
///
/// # Safety
/// `runtime` must be null or a live runtime handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_state_group_create(
    runtime: *mut Arc<MacRuntimeObj>,
) -> *mut Arc<MacStateGroupObj> {
    ffi_guard_with(ptr::null_mut(), || {
        // SAFETY: `runtime` is live for this call.
        let Some(rt) = (unsafe { arc_clone_raw(runtime) }) else {
            return ptr::null_mut();
        };
        let group = rt.runtime.create_shared_state_group();
        arc_into_raw(Arc::new(MacStateGroupObj { group }))
    })
}

/// Releases a `SharedStateGroup` handle.
///
/// # Safety
/// `group` must be null or a live handle not used again after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_state_group_close(group: *mut Arc<MacStateGroupObj>) {
    ffi_guard(|| {
        // SAFETY: caller transfers unique ownership of `group`.
        let _ = unsafe { arc_take_raw(group) };
    });
}

/// Creates an `ImpastoWindow` bound to `runtime` without hijacking `NSWindowDelegate`.
///
/// # Safety
/// `runtime` must be null or a live runtime handle; `callbacks` must be null or readable for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_window_create(
    runtime: *mut Arc<MacRuntimeObj>,
    callbacks: *const ImpastoMacOSWindowCallbacks,
) -> *mut Arc<MacWindowObj> {
    ffi_guard_with(ptr::null_mut(), || {
        // SAFETY: `runtime` is live for this call.
        let Some(rt) = (unsafe { arc_clone_raw(runtime) }) else {
            return ptr::null_mut();
        };
        // SAFETY: optional `callbacks` pointer is readable for this call.
        let cb = unsafe { callbacks.as_ref() }.copied();
        let Ok(vsync) = DisplayLink::new().map(Arc::new) else {
            return ptr::null_mut();
        };
        let ctx_addr = cb.map_or(0, |c| c.context.expose_provenance());
        let service_cb = cb.and_then(|c| c.service_request);
        let channel = Arc::new_cyclic(|weak: &std::sync::Weak<NativeChannel>| {
            let weak = std::sync::Weak::clone(weak);
            NativeChannel::new(move |id, op, payload| {
                let Some(service_fn) = service_cb else {
                    return false;
                };
                let (Ok(op_c), Ok(payload_c)) = (CString::new(op), CString::new(payload)) else {
                    return false;
                };
                let Some(ch) = weak.upgrade() else {
                    return false;
                };
                dispatch_main(Box::new(move || {
                    if ch.contains(id) {
                        service_fn(
                            ptr::with_exposed_provenance_mut(ctx_addr),
                            id,
                            op_c.as_ptr(),
                            payload_c.as_ptr(),
                        );
                    }
                }));
                true
            })
        });
        let events = NativeEventChannel::new((*channel).clone());
        let bridge = Arc::new(WindowCallbackBridge {
            context: ctx_addr,
            back_enabled_changed: cb.and_then(|c| c.back_enabled_changed),
            unhandled_back: cb.and_then(|c| c.unhandled_back),
            open_url: cb.and_then(|c| c.open_url),
            release: cb.and_then(|c| c.release),
        });
        let spec = WindowSpec {
            vsync: Arc::clone(&vsync) as Arc<dyn Vsync>,
            platform_runner: Some(PlatformTaskRunner::new_cancellable(
                Arc::new(dispatch_main),
                dispatch_main_after_cancellable,
                || MainThreadMarker::new().is_some(),
            )),
            initial_lifecycle: WindowLifecycle::Inactive,
            initial_focus: false,
            initial_settings: crate::macos::app::read_current_settings(),
            initial_insets: WindowSpaceInsets::default(),
            native_channel: Some((*channel).clone()),
            native_events: Some(events.clone()),
            callbacks: bridge,
        };
        match rt.runtime.create_window(spec) {
            Ok(window) => arc_into_raw(Arc::new(MacWindowObj {
                window,
                vsync,
                channel: (*channel).clone(),
                events,
            })),
            Err(_) => ptr::null_mut(),
        }
    })
}

/// Updates the window lifecycle (`0`=Hidden, `1`=Inactive, `2`=Resumed).
///
/// # Safety
/// `window` must be null or a live window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_window_set_lifecycle(
    window: *mut Arc<MacWindowObj>,
    lifecycle: u32,
) {
    ffi_guard(|| {
        // SAFETY: `window` is live for this call.
        let Some(win) = (unsafe { arc_clone_raw(window) }) else {
            return;
        };
        let state = match lifecycle {
            0 => WindowLifecycle::Hidden,
            1 => WindowLifecycle::Inactive,
            _ => WindowLifecycle::Resumed,
        };
        win.window.set_lifecycle(state);
    });
}

/// Updates window key focus state.
///
/// # Safety
/// `window` must be null or a live window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_window_set_focus(
    window: *mut Arc<MacWindowObj>,
    focused: bool,
) {
    ffi_guard(|| {
        // SAFETY: `window` is live for this call.
        if let Some(win) = unsafe { arc_clone_raw(window) } {
            win.window.set_focus(focused);
        }
    });
}

/// Updates window display ID and refresh rate.
///
/// # Safety
/// `window` must be null or a live window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_window_update_display(
    window: *mut Arc<MacWindowObj>,
    display_id: i32,
    refresh_rate: f32,
) {
    ffi_guard(|| {
        // SAFETY: `window` is live for this call.
        let Some(win) = (unsafe { arc_clone_raw(window) }) else {
            return;
        };
        let hz = if refresh_rate.is_finite() && refresh_rate > 0.0 {
            Some(refresh_rate)
        } else {
            None
        };
        let _ = &win.vsync;
        win.window.update_display(WindowDisplay {
            display_id: (display_id != 0).then_some(display_id),
            refresh_rate: hz,
            features: Vec::new(),
        });
    });
}

/// Updates window-space insets, titlebar area, and fullscreen flag.
///
/// # Safety
/// `window` must be null or a live window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_window_update_insets(
    window: *mut Arc<MacWindowObj>,
    width: f32,
    height: f32,
    scale: f32,
    pad_left: f32,
    pad_top: f32,
    pad_right: f32,
    pad_bottom: f32,
    titlebar_x: f32,
    titlebar_y: f32,
    titlebar_w: f32,
    titlebar_h: f32,
    fullscreen: bool,
) {
    ffi_guard(|| {
        // SAFETY: `window` is live for this call.
        let Some(win) = (unsafe { arc_clone_raw(window) }) else {
            return;
        };
        win.window.update_window_insets(WindowSpaceInsets {
            width,
            height,
            device_pixel_ratio: scale.max(1.0),
            padding: Insets {
                left: pad_left,
                top: pad_top,
                right: pad_right,
                bottom: pad_bottom,
            },
            titlebar_area: Rect {
                x: titlebar_x,
                y: titlebar_y,
                w: titlebar_w,
                h: titlebar_h,
            },
            fullscreen,
            ..WindowSpaceInsets::default()
        });
    });
}

/// Updates window platform settings (locale, text scale, dark mode, accessibility flags).
///
/// # Safety
/// `window` must be null or a live window handle; `locale` must be null or a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_window_update_settings(
    window: *mut Arc<MacWindowObj>,
    locale: *const c_char,
    text_scale: f32,
    dark: bool,
    reduce_motion: bool,
    bold_text: bool,
    high_contrast: bool,
) {
    ffi_guard(|| {
        // SAFETY: `window` is live for this call.
        let Some(win) = (unsafe { arc_clone_raw(window) }) else {
            return;
        };
        // SAFETY: `locale` is null or a valid C string for this call.
        let locale = unsafe { c_str_to_string(locale) }.unwrap_or_default();
        win.window.update_settings(PlatformSettings {
            locale,
            text_scale: if text_scale.is_finite() && text_scale > 0.0 {
                text_scale
            } else {
                1.0
            },
            brightness: if dark {
                Brightness::Dark
            } else {
                Brightness::Light
            },
            reduce_motion,
            reduce_transparency: false,
            bold_text,
            high_contrast,
        });
    });
}

/// Updates external vs battery power source for the window.
///
/// # Safety
/// `window` must be null or a live window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_window_update_power(
    window: *mut Arc<MacWindowObj>,
    external_power: bool,
) {
    ffi_guard(|| {
        // SAFETY: `window` is live for this call.
        if let Some(win) = unsafe { arc_clone_raw(window) } {
            win.window.update_power_source(if external_power {
                PowerSource::External
            } else {
                PowerSource::Battery
            });
        }
    });
}

/// Routes a deep link URL to `window`.
///
/// # Safety
/// `window` must be null or a live window handle; `url` must be null or a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_window_open_url(
    window: *mut Arc<MacWindowObj>,
    url: *const c_char,
) {
    ffi_guard(|| {
        // SAFETY: `window` and `url` are live for this call.
        if let (Some(win), Some(url)) = unsafe { (arc_clone_raw(window), c_str_to_string(url)) } {
            win.window.open_url(&url);
        }
    });
}

/// Checks whether a native plugin request ID is still pending on `window`.
///
/// # Safety
/// `window` must be null or a live window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_window_service_pending(
    window: *mut Arc<MacWindowObj>,
    id: u64,
) -> bool {
    ffi_guard(|| {
        // SAFETY: `window` is live for this call.
        unsafe { arc_clone_raw(window) }.is_some_and(|win| win.channel.contains(id))
    })
}

/// Completes a pending native plugin request on `window`.
///
/// # Safety
/// `window` must be null or a live window handle; `payload` must be null or a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_window_service_result(
    window: *mut Arc<MacWindowObj>,
    id: u64,
    status: u32,
    payload: *const c_char,
) -> bool {
    ffi_guard(|| {
        // SAFETY: `window` is live for this call.
        let Some(win) = (unsafe { arc_clone_raw(window) }) else {
            return false;
        };
        let payload = if payload.is_null() {
            None
        } else {
            // SAFETY: `payload` is non-null and valid for this call.
            unsafe { c_str_to_string(payload) }
        };
        let res = if status == 0 {
            Ok(payload)
        } else {
            Err(ChannelError::Platform(
                payload.unwrap_or_else(|| "the platform request failed".into()),
            ))
        };
        win.channel.complete(id, res)
    })
}

/// Emits a native plugin event on `window`.
///
/// # Safety
/// `window`, `topic`, and `payload` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_window_service_event(
    window: *mut Arc<MacWindowObj>,
    topic: *const c_char,
    payload: *const c_char,
) -> bool {
    ffi_guard(|| {
        // SAFETY: `window`, `topic`, and `payload` are live for this call.
        let (Some(win), Some(topic), Some(payload)) = (unsafe {
            (
                arc_clone_raw(window),
                c_str_to_string(topic),
                c_str_to_string(payload),
            )
        }) else {
            return false;
        };
        win.events.emit(&topic, &payload)
    })
}

/// Closes `window`, detaching all child surfaces and consuming the handle.
///
/// # Safety
/// `window` must be null or a live handle not used again after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_window_close(window: *mut Arc<MacWindowObj>) {
    ffi_guard(|| {
        // SAFETY: caller transfers unique ownership of `window`.
        if let Some(win) = unsafe { arc_take_raw(window) } {
            win.events.close();
            win.channel.close();
            win.window.close();
        }
    });
}

mod surface;

pub use surface::*;

/// Creates an independent `ImpastoScriptContext` owned by `runtime`.
///
/// # Safety
/// All non-null handles and C strings must be valid for this synchronous call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_script_create(
    runtime: *mut Arc<MacRuntimeObj>,
    script_path: *const c_char,
    assets_dir: *const c_char,
    initial_url: *const c_char,
    state_group: *const Arc<MacStateGroupObj>,
) -> *mut Arc<MacScriptObj> {
    ffi_guard_with(ptr::null_mut(), || {
        // SAFETY: `runtime` and `script_path` are valid for this synchronous call.
        let (Some(rt), Some(path_str)) =
            (unsafe { (arc_clone_raw(runtime), c_str_to_string(script_path)) })
        else {
            return ptr::null_mut();
        };
        let path = PathBuf::from(&path_str);
        let Ok(bytes) = std::fs::read(&path) else {
            return ptr::null_mut();
        };
        let bytecode = path.extension().is_some_and(|e| e == "bin");
        let modules = path
            .parent()
            .map(|dir| dir.join("app.modules"))
            .filter(|p| p.is_file())
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|text| {
                text.split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            });
        // SAFETY: optional `assets_dir` is null or a valid C string.
        let assets = unsafe { c_str_to_string(assets_dir) }
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| path.parent().map(PathBuf::from).unwrap_or_default());
        // SAFETY: optional `initial_url` is null or a valid C string.
        let url = unsafe { c_str_to_string(initial_url) }.filter(|s| !s.is_empty());
        // SAFETY: optional `state_group` is null or a live handle.
        let group = unsafe { arc_clone_raw(state_group) }.map(|g| g.group.clone());
        let spec = ScriptSpec {
            program: ProgramRequest {
                name: path_str,
                bytes,
                bytecode,
                modules,
                trace: false,
            },
            decoder: Arc::new(PngDecoder { directory: assets }),
            plugin_services: PluginServices::default(),
            initial_url: url,
            shared_state_group: group,
            enable_devtools: cfg!(debug_assertions),
            devtools_source_map: None,
        };
        match rt.runtime.create_script_context(spec) {
            Ok(script) => arc_into_raw(Arc::new(MacScriptObj { script })),
            Err(_) => ptr::null_mut(),
        }
    })
}

/// Evaluates the script off-window and invokes `on_ready` on the main queue.
///
/// # Safety
/// `script` must be live; `context` must stay valid until `on_ready` runs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_script_prepare(
    script: *mut Arc<MacScriptObj>,
    context: *mut c_void,
    on_ready: Option<extern "C" fn(*mut c_void, i32, *const c_char)>,
) {
    ffi_guard(|| {
        let ctx_addr = context.expose_provenance();
        // SAFETY: `script` is live; `context` stays valid until `on_ready` executes.
        let Some(scr) = (unsafe { arc_clone_raw(script) }) else {
            if let Some(cb) = on_ready {
                let msg = CString::new("invalid script handle").ok();
                dispatch_main(Box::new(move || {
                    let ptr = msg.as_ref().map_or(ptr::null(), |s| s.as_ptr());
                    cb(ptr::with_exposed_provenance_mut(ctx_addr), -1, ptr);
                }));
            }
            return;
        };
        scr.script.prepare(Box::new(move |result| {
            let Some(cb) = on_ready else {
                return;
            };
            let (code, msg) = match result {
                Ok(()) => (0, None),
                Err(error) => (
                    i32::from(error.code()),
                    CString::new(error.to_string()).ok(),
                ),
            };
            dispatch_main(Box::new(move || {
                let ptr = msg.as_ref().map_or(ptr::null(), |s| s.as_ptr());
                cb(ptr::with_exposed_provenance_mut(ctx_addr), code, ptr);
            }));
        }));
    });
}

/// Triggers garbage collection on `script`.
///
/// # Safety
/// `script` must be null or a live script handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_script_run_gc(script: *mut Arc<MacScriptObj>) {
    ffi_guard(|| {
        // SAFETY: `script` is live.
        if let Some(scr) = unsafe { arc_clone_raw(script) } {
            scr.script.run_gc();
        }
    });
}

/// Returns the lifecycle state of `script` (`0`=Created..`6`=Disposed).
///
/// # Safety
/// `script` must be null or a live script handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_script_state(script: *mut Arc<MacScriptObj>) -> u32 {
    ffi_guard(|| {
        // SAFETY: `script` is live.
        let Some(scr) = (unsafe { arc_clone_raw(script) }) else {
            return 6;
        };
        match scr.script.state() {
            ScriptState::Created => 0,
            ScriptState::Preparing => 1,
            ScriptState::Ready => 2,
            ScriptState::Attached => 3,
            ScriptState::Detached => 4,
            ScriptState::Failed => 5,
            ScriptState::Disposed => 6,
        }
    })
}

/// Closes `script` and consumes the caller-owned handle.
///
/// # Safety
/// `script` must be null or a live handle not used again after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_script_close(script: *mut Arc<MacScriptObj>) {
    ffi_guard(|| {
        // SAFETY: caller transfers unique ownership of `script`.
        if let Some(scr) = unsafe { arc_take_raw(script) } {
            scr.script.close();
        }
    });
}

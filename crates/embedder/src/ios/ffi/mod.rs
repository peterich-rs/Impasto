//! C ABI boundary exporting the 4-object iOS runtime API declared in `include/impasto_ios.h`.

use std::ffi::{c_char, c_void};
use std::path::PathBuf;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use objc2::MainThreadMarker;

use crate::ffi_handles::{arc_clone_raw, arc_into_raw, arc_take_raw};
use crate::types::{
    BackGesture, Brightness, Button, Buttons, Edit, InputEvent, Insets, KeyboardAnimation,
    KeyboardCurve, Modifiers, PenSample, Phase, PlatformSettings, PointerEvent, PointerHistory,
    PointerId, PointerKind, Rect, ScrollPhase, SemanticsAction, SemanticsId, TextInputAction,
    WindowDisplay,
};
use crate::{
    AttachScriptOptions, BootError, FrameToken, MemoryPressureLevel, NativeMetalFrame,
    PlatformCommand, PluginServices, PowerSource, ScriptSpec, ScriptState, SnapshotTierKind,
    SurfaceId, SurfaceTarget, WindowLifecycle, c_str_to_string as string,
    external_texture_source as external_source, ffi_guard, ffi_guard_with,
};

use crate::ios::bundle;
use crate::ios::compositor::MAX_OVERLAYS;
use crate::ios::events::{Event, EventFn, Events, ReleaseFn};
use crate::ios::host::{
    IosRuntimeObj, IosScriptObj, IosSharedStateGroupObj, IosSurfaceObj, IosWindowObj, metrics,
};
use crate::ios::input::{named_key, pointer_point, utf16_boundary};
use crate::ios::surface::retain_layer;
use crate::ios::textures::{TextureOwner, metal_texture_import};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ImpastoIOSPointerPoint {
    x: f32,
    y: f32,
    seconds: f64,
}

unsafe fn copy_text(text: *const u8, length: usize) -> Option<String> {
    if length == 0 {
        return Some(String::new());
    }
    if text.is_null() || length > 16 * 1024 * 1024 {
        return None;
    }
    // SAFETY: the foreign input stays readable for the whole C call.
    let bytes = unsafe { std::slice::from_raw_parts(text, length) };
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

/* ================================ ImpastoRuntime ================================ */

/// Creates a process-embeddable `ImpastoRuntime` on iOS.
///
/// # Safety
/// `bundle_root` must be a valid NUL-terminated UTF-8 string for this call; `context` must stay
/// valid until `release` runs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_runtime_create(
    bundle_root: *const c_char,
    execution_policy: u32,
    max_lanes: u32,
    eviction_policy: u32,
    max_background_contexts: u32,
    context: *mut c_void,
    event: Option<EventFn>,
    release: Option<ReleaseFn>,
) -> *mut Arc<IosRuntimeObj> {
    ffi_guard_with(ptr::null_mut(), || {
        let events = Arc::new(Events::new(context, event, release));
        if MainThreadMarker::new().is_none() {
            return ptr::null_mut();
        }
        // SAFETY: `bundle_root` is borrowed for this synchronous call.
        let Some(root) = (unsafe { string(bundle_root) }).filter(|s| !s.is_empty()) else {
            events.failed(&BootError::Platform(
                "missing application resource directory".into(),
            ));
            return ptr::null_mut();
        };
        match IosRuntimeObj::create(
            PathBuf::from(root),
            execution_policy,
            max_lanes,
            eviction_policy,
            max_background_contexts,
            Arc::clone(&events),
        ) {
            Ok(rt) => arc_into_raw(Arc::new(rt)),
            Err(error) => {
                events.failed(&error);
                ptr::null_mut()
            }
        }
    })
}

/// Trims runtime memory (`0`=Moderate, `1`=Background, `2`=Critical).
///
/// # Safety
/// `runtime` must be null or a live handle from `impasto_ios_runtime_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_runtime_trim_memory(
    runtime: *mut Arc<IosRuntimeObj>,
    level: u32,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `runtime` is live for this call.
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

/// Dispatches an OS deep link URL to `runtime`.
///
/// # Safety
/// `runtime` and `url` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_runtime_open_url(
    runtime: *mut Arc<IosRuntimeObj>,
    url: *const c_char,
) -> bool {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: `runtime` and `url` are valid for this call.
        let (Some(rt), Some(url)) = (unsafe { (arc_clone_raw(runtime), string(url)) }) else {
            return false;
        };
        let Some(url) = crate::ios::validated_inbound_url(Some(&url), None) else {
            return false;
        };
        rt.runtime.open_url(&url)
    })
}

/// Checks whether a runtime-level native plugin request is pending.
///
/// # Safety
/// `runtime` must be null or a live runtime handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_runtime_service_pending(
    runtime: *mut Arc<IosRuntimeObj>,
    request: u64,
) -> bool {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: `runtime` is live for this call.
        unsafe { arc_clone_raw(runtime) }.is_some_and(|rt| rt.channel.contains(request))
    })
}

/// Completes a runtime-level native plugin request.
///
/// # Safety
/// `runtime` and `payload` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_runtime_service_result(
    runtime: *mut Arc<IosRuntimeObj>,
    request: u64,
    status: u32,
    payload: *const c_char,
) -> bool {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: `runtime` is live for this call.
        let Some(rt) = (unsafe { arc_clone_raw(runtime) }) else {
            return false;
        };
        // SAFETY: `payload` is borrowed for this call.
        let payload = unsafe { string(payload) };
        let result = if status == 0 {
            Ok(payload)
        } else {
            Err(crate::plugin::os::ChannelError::Platform(
                payload.unwrap_or_else(|| "iOS platform request failed".into()),
            ))
        };
        rt.channel.complete(request, result)
    })
}

/// Emits a runtime-level native plugin event.
///
/// # Safety
/// `runtime`, `topic`, and `payload` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_runtime_service_event(
    runtime: *mut Arc<IosRuntimeObj>,
    topic: *const c_char,
    payload: *const c_char,
) -> bool {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: `runtime`, `topic`, and `payload` are valid for this call.
        let (Some(rt), Some(topic), Some(payload)) =
            (unsafe { (arc_clone_raw(runtime), string(topic), string(payload)) })
        else {
            return false;
        };
        rt.native_events.emit(&topic, &payload)
    })
}

/// Closes and joins `runtime`, consuming the caller-owned handle.
///
/// # Safety
/// `runtime` must be null or a live handle not used again after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_runtime_close(runtime: *mut Arc<IosRuntimeObj>) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: caller transfers unique ownership of `runtime`.
        if let Some(rt) = unsafe { arc_take_raw(runtime) } {
            rt.shutdown();
        }
    });
}

/* ================================ SharedStateGroup ================================ */

/// Creates an echo-free `SharedStateGroup` scoped to `runtime`.
///
/// # Safety
/// `runtime` must be null or a live runtime handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_state_group_create(
    runtime: *mut Arc<IosRuntimeObj>,
) -> *mut Arc<IosSharedStateGroupObj> {
    ffi_guard_with(ptr::null_mut(), || {
        // SAFETY: `runtime` is live for this call.
        let Some(rt) = (unsafe { arc_clone_raw(runtime) }) else {
            return ptr::null_mut();
        };
        arc_into_raw(Arc::new(IosSharedStateGroupObj {
            group: rt.runtime.create_shared_state_group(),
        }))
    })
}

/// Releases a `SharedStateGroup` handle.
///
/// # Safety
/// `group` must be null or a live handle not used again after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_state_group_close(group: *mut Arc<IosSharedStateGroupObj>) {
    ffi_guard(|| {
        // SAFETY: caller transfers unique ownership of `group`.
        let _ = unsafe { arc_take_raw(group) };
    });
}

/* ================================ ImpastoWindow ================================ */

/// Creates one `ImpastoWindow` per `UIWindowScene` / `UIWindow`.
///
/// # Safety
/// `runtime` must be live; `context` must stay valid until `release` runs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_create(
    runtime: *mut Arc<IosRuntimeObj>,
    context: *mut c_void,
    event: Option<EventFn>,
    release: Option<ReleaseFn>,
) -> *mut Arc<IosWindowObj> {
    ffi_guard_with(ptr::null_mut(), || {
        let events = Arc::new(Events::new(context, event, release));
        if MainThreadMarker::new().is_none() {
            return ptr::null_mut();
        }
        // SAFETY: `runtime` is live for this call.
        let Some(rt) = (unsafe { arc_clone_raw(runtime) }) else {
            return ptr::null_mut();
        };
        match IosWindowObj::create(&rt, Arc::clone(&events)) {
            Ok(win) => arc_into_raw(Arc::new(win)),
            Err(error) => {
                events.failed(&error);
                ptr::null_mut()
            }
        }
    })
}

/// Delivers one `CADisplayLink` tick to `window`.
///
/// # Safety
/// `window` must be null or a live window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_frame(
    window: *mut Arc<IosWindowObj>,
    token: u64,
    timestamp_seconds: f64,
    target_seconds: f64,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `window` is live for this call.
        if let Some(win) = unsafe { arc_clone_raw(window) } {
            win.clock
                .frame(FrameToken(token), timestamp_seconds, target_seconds);
        }
    });
}

/// Updates window lifecycle (`0`=Detached, `1`=Resumed, `2`=Inactive, `3`=Hidden, `4`=Paused).
///
/// # Safety
/// `window` must be null or a live window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_lifecycle(window: *mut Arc<IosWindowObj>, state: u32) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `window` is live for this call.
        let Some(win) = (unsafe { arc_clone_raw(window) }) else {
            return;
        };
        let lifecycle = match state {
            1 => WindowLifecycle::Resumed,
            2 => WindowLifecycle::Inactive,
            0 | 3 | 4 => WindowLifecycle::Hidden,
            _ => return,
        };
        win.window.set_lifecycle(lifecycle);
    });
}

/// Updates window key focus state.
///
/// # Safety
/// `window` must be null or a live window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_focus(window: *mut Arc<IosWindowObj>, focused: bool) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `window` is live for this call.
        if let Some(win) = unsafe { arc_clone_raw(window) } {
            win.window.set_focus(focused);
        }
    });
}

/// Updates window display ID and maximum refresh rate.
///
/// # Safety
/// `window` must be null or a live window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_display(
    window: *mut Arc<IosWindowObj>,
    display_id: i32,
    hz: f32,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `window` is live for this call.
        let Some(win) = (unsafe { arc_clone_raw(window) }) else {
            return;
        };
        win.clock.set_maximum_rate(hz);
        win.window.update_display(WindowDisplay {
            display_id: (display_id >= 0).then_some(display_id),
            refresh_rate: (hz.is_finite() && hz > 0.0).then_some(hz),
            features: Vec::new(),
        });
    });
}

/// Updates window platform settings.
///
/// # Safety
/// `window` and `locale` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_settings(
    window: *mut Arc<IosWindowObj>,
    locale: *const c_char,
    text_scale: f32,
    dark: bool,
    reduce_motion: bool,
    bold_text: bool,
    high_contrast: bool,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `window` is live for this call.
        let Some(win) = (unsafe { arc_clone_raw(window) }) else {
            return;
        };
        // SAFETY: `locale` is borrowed for this call.
        let locale = unsafe { string(locale) }.unwrap_or_default();
        let text_scale = if text_scale.is_finite() && text_scale > 0.0 {
            text_scale
        } else {
            1.0
        };
        win.window.update_settings(PlatformSettings {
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
        });
    });
}

/// Updates power source for `window`.
///
/// # Safety
/// `window` must be null or a live window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_power_source(
    window: *mut Arc<IosWindowObj>,
    on_external_power: bool,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `window` is live for this call.
        if let Some(win) = unsafe { arc_clone_raw(window) } {
            win.window.update_power_source(if on_external_power {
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
/// `window` and `url` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_open_url(
    window: *mut Arc<IosWindowObj>,
    url: *const c_char,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `window` and `url` are valid for this call.
        if let (Some(win), Some(url)) = unsafe { (arc_clone_raw(window), string(url)) }
            && let Some(url) = crate::ios::validated_inbound_url(Some(&url), None)
        {
            win.window.open_url(&url);
        }
    });
}

/// Checks whether a window-scoped native plugin request is still pending.
///
/// # Safety
/// `window` must be null or a live window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_service_pending(
    window: *mut Arc<IosWindowObj>,
    request: u64,
) -> bool {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: `window` is live for this call.
        unsafe { arc_clone_raw(window) }.is_some_and(|win| win.channel.contains(request))
    })
}

/// Completes a window-scoped native plugin request.
///
/// # Safety
/// `window` and `payload` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_service_result(
    window: *mut Arc<IosWindowObj>,
    request: u64,
    status: u32,
    payload: *const c_char,
) -> bool {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: `window` is live for this call.
        let Some(win) = (unsafe { arc_clone_raw(window) }) else {
            return false;
        };
        // SAFETY: `payload` is borrowed for this call.
        let payload = unsafe { string(payload) };
        let result = if status == 0 {
            Ok(payload)
        } else {
            Err(crate::plugin::os::ChannelError::Platform(
                payload.unwrap_or_else(|| "iOS platform request failed".into()),
            ))
        };
        win.channel.complete(request, result)
    })
}

/// Emits a window-scoped native plugin event.
///
/// # Safety
/// `window`, `topic`, and `payload` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_service_event(
    window: *mut Arc<IosWindowObj>,
    topic: *const c_char,
    payload: *const c_char,
) -> bool {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: `window`, `topic`, and `payload` are valid for this call.
        let (Some(win), Some(topic), Some(payload)) =
            (unsafe { (arc_clone_raw(window), string(topic), string(payload)) })
        else {
            return false;
        };
        win.native_events.emit(&topic, &payload)
    })
}

/// Closes `window`, detaching all child surfaces and consuming the handle.
///
/// # Safety
/// `window` must be null or a live handle not used again after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_window_close(window: *mut Arc<IosWindowObj>) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: caller transfers unique ownership of `window`.
        if let Some(win) = unsafe { arc_take_raw(window) } {
            win.shutdown();
        }
    });
}

mod input;
mod surface;

/* ================================ ImpastoScriptContext ================================ */

/// Creates an independent `ImpastoScriptContext` owned by `runtime`.
///
/// # Safety
/// All non-null handles and strings must be valid for this call; `context` must stay valid until
/// `release` runs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_script_create(
    runtime: *mut Arc<IosRuntimeObj>,
    entry_path: *const c_char,
    initial_url: *const c_char,
    group: *const Arc<IosSharedStateGroupObj>,
    context: *mut c_void,
    event: Option<EventFn>,
    release: Option<ReleaseFn>,
) -> *mut Arc<IosScriptObj> {
    ffi_guard_with(ptr::null_mut(), || {
        let events = Arc::new(Events::new(context, event, release));
        if MainThreadMarker::new().is_none() {
            return ptr::null_mut();
        }
        // SAFETY: `runtime` is live for this call.
        let Some(rt) = (unsafe { arc_clone_raw(runtime) }) else {
            return ptr::null_mut();
        };
        // SAFETY: optional `entry_path` is null or a valid C string for this call.
        let entry = unsafe { string(entry_path) };
        // SAFETY: optional `initial_url` is null or a valid C string for this call.
        let url =
            crate::ios::validated_inbound_url(unsafe { string(initial_url) }.as_deref(), None);
        // SAFETY: optional `group` is null or a live handle for this call.
        let shared_group = unsafe { arc_clone_raw(group) }.map(|g| g.group.clone());
        let program = match bundle::load_script_program(&rt.bundle_root, entry.as_deref()) {
            Ok(p) => p,
            Err(error) => {
                events.failed(&error);
                return ptr::null_mut();
            }
        };
        let spec = ScriptSpec {
            program,
            decoder: Arc::clone(&rt.decoder),
            plugin_services: PluginServices {
                paths: rt.paths.clone(),
                ..PluginServices::default()
            },
            initial_url: url,
            shared_state_group: shared_group,
            enable_devtools: rt.devtools,
            devtools_source_map: None,
        };
        match rt.runtime.create_script_context(spec) {
            Ok(script) => arc_into_raw(Arc::new(IosScriptObj { script, events })),
            Err(error) => {
                events.failed(&error);
                ptr::null_mut()
            }
        }
    })
}

/// Evaluates `script` off-window and fires `Event::Ready` or `Event::Failed` on its event callback.
///
/// # Safety
/// `script` must be null or a live script handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_script_prepare(script: *mut Arc<IosScriptObj>) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `script` is live for this call.
        let Some(scr) = (unsafe { arc_clone_raw(script) }) else {
            return;
        };
        let events = Arc::clone(&scr.events);
        scr.script.prepare(Box::new(move |result| match result {
            Ok(()) => events.send(Event::Ready, 0, None),
            Err(error) => events.failed(&error),
        }));
    });
}

/// Triggers garbage collection on `script`.
///
/// # Safety
/// `script` must be null or a live script handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_script_run_gc(script: *mut Arc<IosScriptObj>) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `script` is live for this call.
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
pub unsafe extern "C" fn impasto_ios_script_state(script: *mut Arc<IosScriptObj>) -> u32 {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return 6;
        }
        // SAFETY: `script` is live for this call.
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
pub unsafe extern "C" fn impasto_ios_script_close(script: *mut Arc<IosScriptObj>) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: caller transfers unique ownership of `script`.
        if let Some(scr) = unsafe { arc_take_raw(script) } {
            scr.script.close();
            scr.events.send(Event::Closed, 0, None);
        }
    });
}

//! Thin C ABI boundary exporting the 41 `impasto_ios_*` functions declared in `include/impasto_ios.h`.

use std::ffi::{c_char, c_void};
use std::path::PathBuf;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::types::{
    BackGesture, Brightness, InputEvent, KeyboardAnimation, KeyboardCurve, PlatformSettings,
    TextInputAction, WindowDisplay,
};
use crate::types::{
    Button, Buttons, Modifiers, PenSample, Phase, PointerEvent, PointerHistory, PointerId,
    PointerKind, ScrollPhase,
};
use crate::types::{Edit, Insets, Rect, SemanticsAction, SemanticsId};
use crate::{
    BootError, FrameToken, Lifecycle, PowerSource, SurfaceId, SurfaceTarget, WindowSession,
    c_str_to_string as string, external_texture_source as external_source, ffi_guard,
    ffi_guard_with,
};
use objc2::MainThreadMarker;

use crate::ios::compositor::MAX_OVERLAYS;
use crate::ios::events::{EventFn, Events, ReleaseFn};
use crate::ios::host::{
    ImpastoIOSHost, ImpastoIOSWindowGroup, metrics, register_host, remove_host, with_host,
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
        let _ = crate::mono_ns();
        let events = Arc::new(Events::new(context, event, release));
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
        let (group, worker_pool) = match unsafe { group.as_ref() } {
            Some(group) => match group.worker_pool() {
                Ok(runtime) => (group.session(), runtime),
                Err(error) => {
                    events.failed(&error);
                    return ptr::null_mut();
                }
            },
            None => match crate::WorkerPool::new() {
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
            worker_pool,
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
pub extern "C" fn impasto_ios_window_group_new() -> *mut ImpastoIOSWindowGroup {
    ffi_guard_with(ptr::null_mut(), || {
        Box::into_raw(Box::new(ImpastoIOSWindowGroup::new()))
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
pub unsafe extern "C" fn impasto_ios_texture_publish(
    host: *mut ImpastoIOSHost,
    name: *const c_char,
    frame: crate::NativeMetalFrame,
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
                host.link
                    .post(crate::PlatformCommand::ExternalTextureRejected);
                return false;
            };
            if host.status.active.load(Ordering::Acquire) == 0 {
                return false;
            }
            host.link.post(crate::PlatformCommand::ExternalGpuTexture {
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
            crate::plugin::SurfaceTransform::from_bits(bits),
        ) {
            host.link
                .post(crate::PlatformCommand::ExternalTextureGeometry {
                    source,
                    geometry: crate::plugin::FrameGeometry {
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
    let work = |host: &ImpastoIOSHost| {
        host.link
            .post(crate::PlatformCommand::ExternalTextureRejected)
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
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
            Err(crate::plugin::os::ChannelError::Platform(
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

/// Submits a request noticed by the Swift file watcher on a Wi-Fi development session.
///
/// # Safety
/// The handle must be null or a live host owned by the calling UIKit thread.
#[cfg(debug_assertions)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_development_file(host: *mut ImpastoIOSHost, revision: u64) {
    let work = |host: &ImpastoIOSHost| {
        if let Some(development) = &host.development {
            development.serve_file(&host.link, revision);
        }
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_compositor_layers(
    host: *mut ImpastoIOSHost,
    surface: u64,
    layers: *const *const c_void,
    count: usize,
) -> bool {
    let work = |host: &ImpastoIOSHost| {
        if !host.current_surface(surface) || count == 0 || count > MAX_OVERLAYS || layers.is_null()
        {
            return false;
        }
        let installed = host.compositor.install_layers(surface, count, || {
            // SAFETY: the platform owns the array and its CAMetalLayers during this call.
            let layers = unsafe { std::slice::from_raw_parts(layers, count) };
            layers
                .iter()
                .map(|layer| {
                    // SAFETY: the platform passes live layer references.
                    unsafe { retain_layer(layer.cast_mut()) }.map(Arc::new)
                })
                .collect::<Option<Vec<_>>>()
        });
        if installed {
            host.link.post(crate::PlatformCommand::Invalidate);
        }
        installed
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_compositor_finish(
    host: *mut ImpastoIOSHost,
    surface: u64,
    serial: u64,
    submitted: bool,
) {
    let work = |host: &ImpastoIOSHost| {
        host.compositor
            .finish_frame(surface, serial, submitted, host.clock.events(), &host.link);
    };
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
        let owner = Arc::new(TextureOwner::new(context, release));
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
                || host.status.active.load(Ordering::Acquire) == 0
            {
                return false;
            }
            let texture = metal_texture.expose_provenance();
            host.link.post(crate::PlatformCommand::ExternalGpuTexture {
                source,
                frame: Some(metal_texture_import(texture, width, height, owner)),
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
            host.link.post(crate::PlatformCommand::ExternalGpuTexture {
                source,
                frame: None,
            });
        }
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_close(host: *mut ImpastoIOSHost) {
    ffi_guard(|| {
        if let Some(host) = remove_host(host) {
            host.shutdown();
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
        if host.status.active.load(Ordering::Acquire) != 0 {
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
        let Some(retained) = (unsafe { retain_layer(metal_layer) }) else {
            return 0;
        };
        let id = SurfaceId::fresh();
        let target = SurfaceTarget::new(id, retained.ptr(), metrics);
        host.layers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, retained);
        host.status.active.store(id.0, Ordering::Release);
        host.compositor.reset(id.0);
        *host
            .viewport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(metrics);
        host.link.post(crate::PlatformCommand::SurfaceReady(target));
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
            host.status.active.store(0, Ordering::Release);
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
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        host.status.visible.store(
            matches!(lifecycle, Lifecycle::Resumed | Lifecycle::Inactive),
            Ordering::Release,
        );
        host.link.post(crate::PlatformCommand::Lifecycle(lifecycle));
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_focus(host: *mut ImpastoIOSHost, focused: bool) {
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe {
        with_host(host, |host| {
            host.link.post(crate::PlatformCommand::WindowFocus(focused))
        })
    };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_invalidate(host: *mut ImpastoIOSHost) {
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe {
        with_host(host, |host| {
            host.link.post(crate::PlatformCommand::Invalidate)
        })
    };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_memory_warning(host: *mut ImpastoIOSHost) {
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe {
        with_host(host, |host| {
            host.link.post(crate::PlatformCommand::MemoryWarning)
        })
    };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_open_url(host: *mut ImpastoIOSHost, url: *const c_char) {
    let work = |host: &ImpastoIOSHost| {
        // SAFETY: url is valid for the duration of this C call.
        if let Some(url) = unsafe { string(url) } {
            host.link.post(crate::PlatformCommand::LaunchUrl(url));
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
        host.link
            .post(crate::PlatformCommand::Settings(PlatformSettings {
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
        host.link
            .post(crate::PlatformCommand::WindowDisplay(WindowDisplay {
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
        host.link.post(crate::PlatformCommand::PowerSource(source));
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
/// # Safety
/// `host` must be null or a live host on its platform thread.
pub unsafe extern "C" fn impasto_ios_keyboard_geometry(
    host: *mut ImpastoIOSHost,
    surface: u64,
    bottom: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    duration_ms: u32,
    curve: i32,
) {
    let work = |host: &ImpastoIOSHost| {
        if !host.current_surface(surface)
            || [bottom, x, y, w, h].iter().any(|value| !value.is_finite())
        {
            return;
        }
        let previous = *host
            .viewport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mut metrics) = previous {
            metrics.view_insets.bottom = bottom.clamp(0.0, metrics.height);
            metrics.inset_bottom = metrics.padding.bottom.max(metrics.view_insets.bottom);
            metrics.keyboard_occlusion = (w > 0.0 && h > 0.0).then_some(Rect { x, y, w, h });
            metrics.keyboard_animation = (duration_ms > 0).then_some(KeyboardAnimation {
                duration_ms,
                curve: match curve {
                    0 => KeyboardCurve::EaseInOut,
                    1 => KeyboardCurve::EaseIn,
                    2 => KeyboardCurve::EaseOut,
                    3 => KeyboardCurve::Linear,
                    7 => KeyboardCurve::PlatformKeyboard,
                    _ => KeyboardCurve::Unknown,
                },
            });
            host.update_viewport(surface, metrics);
        }
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_ime_replace(
    host: *mut ImpastoIOSHost,
    surface: u64,
    client: u64,
    sequence: u64,
    text: *const u8,
    length: usize,
    start: u32,
    end: u32,
    compose_start: i32,
    compose_end: i32,
) {
    let work = |host: &ImpastoIOSHost| {
        if !host.current_surface(surface) || client == 0 || sequence == 0 {
            return;
        }
        // SAFETY: the caller supplies the string's byte buffer for this C call.
        let Some(text) = (unsafe { copy_text(text, length) }) else {
            return;
        };
        let compose_valid = match (u32::try_from(compose_start), u32::try_from(compose_end)) {
            (Ok(from), Ok(to)) => {
                from <= to && utf16_boundary(&text, from) && utf16_boundary(&text, to)
            }
            (Err(_), Err(_)) => compose_start == -1 && compose_end == -1,
            _ => false,
        };
        if start <= end
            && utf16_boundary(&text, start)
            && utf16_boundary(&text, end)
            && compose_valid
        {
            host.link
                .post(crate::PlatformCommand::Input(InputEvent::ReplaceIme {
                    client,
                    sequence,
                    text,
                    start,
                    end,
                    compose_start,
                    compose_end,
                }));
        }
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_ime_dismiss(
    host: *mut ImpastoIOSHost,
    surface: u64,
    client: u64,
) {
    let work = |host: &ImpastoIOSHost| {
        if host.current_surface(surface) {
            host.link
                .post(crate::PlatformCommand::Input(InputEvent::DismissIme(
                    client,
                )));
        }
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

/// # Safety
/// `host` must be null or a live host on its platform thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_ime_action(
    host: *mut ImpastoIOSHost,
    surface: u64,
    client: u64,
    action: i32,
) {
    let work = |host: &ImpastoIOSHost| {
        if host.current_surface(surface) {
            host.link
                .post(crate::PlatformCommand::Input(InputEvent::ImeAction {
                    client,
                    action: TextInputAction::from_code(action),
                }));
        }
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_key(
    host: *mut ImpastoIOSHost,
    surface: u64,
    key: *const c_char,
    modifiers: u32,
) {
    let work = |host: &ImpastoIOSHost| {
        if !host.current_surface(surface) {
            return;
        }
        // SAFETY: key is borrowed for this call.
        let Some(key) = (unsafe { string(key) }) else {
            return;
        };
        // The C key ABI reserves its top bit for hardware release.
        let released = modifiers & (1 << 31) != 0;
        let modifiers = Modifiers::from_bits(u8::try_from(modifiers & 15).unwrap_or_default());
        if released {
            if let Some(key) = named_key(&key) {
                host.link
                    .post(crate::PlatformCommand::Input(InputEvent::KeyUp(
                        crate::types::KeyPress::with_modifiers(key, modifiers),
                    )));
            }
            return;
        }
        let key = match key.as_str() {
            "Copy" => InputEvent::Copy,
            "Cut" => InputEvent::Cut,
            "SelectAll" => InputEvent::SelectAll,
            "Undo" => InputEvent::Edit(Edit::Undo),
            "Redo" => InputEvent::Edit(Edit::Redo),
            _ => {
                let Some(key) = named_key(&key) else { return };
                InputEvent::Key(crate::types::KeyPress::with_modifiers(key, modifiers))
            }
        };
        host.link.post(crate::PlatformCommand::Input(key));
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_semantics_enabled(
    host: *mut ImpastoIOSHost,
    enabled: bool,
    autofill: bool,
) {
    let work = |host: &ImpastoIOSHost| {
        host.link
            .post(crate::PlatformCommand::SemanticsEnabled(enabled));
        host.link
            .post(crate::PlatformCommand::AutofillEnabled(autofill));
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_semantics_action(
    host: *mut ImpastoIOSHost,
    surface: u64,
    id: u64,
    action: u32,
    dx: f32,
    dy: f32,
    start: u32,
    end: u32,
    text: *const u8,
    length: usize,
) {
    let work = |host: &ImpastoIOSHost| {
        if !host.current_surface(surface) {
            return;
        }
        let id = SemanticsId(id);
        let action = match action {
            0 => SemanticsAction::Activate(id),
            1 if dx.is_finite() && dy.is_finite() => SemanticsAction::Scroll { id, dx, dy },
            2 | 4 => {
                // SAFETY: the caller keeps the UTF-8 buffer alive for this call.
                let Some(text) = (unsafe { copy_text(text, length) }) else {
                    return;
                };
                if action == 2 {
                    SemanticsAction::SetText { id, text }
                } else {
                    SemanticsAction::Autofill { id, text }
                }
            }
            3 => SemanticsAction::SetSelection { id, start, end },
            5 => SemanticsAction::Focus(id),
            _ => return,
        };
        host.link
            .post(crate::PlatformCommand::SemanticsAction(action));
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_back(
    host: *mut ImpastoIOSHost,
    surface: u64,
    phase: u32,
    progress: f32,
    from_right: bool,
) {
    let work = |host: &ImpastoIOSHost| {
        if !host.current_surface(surface) {
            return;
        }
        let gesture = match phase {
            0 => BackGesture::Started { from_right },
            1 if progress.is_finite() => BackGesture::Progress(progress.clamp(0.0, 1.0)),
            2 => BackGesture::Cancelled,
            3 => BackGesture::Committed,
            _ => return,
        };
        host.link.post(crate::PlatformCommand::BackGesture(gesture));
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
        host.link
            .post(crate::PlatformCommand::Pointer(PointerEvent {
                pointer: PointerId(pointer),
                kind: *kind,
                phase: *phase,
                x,
                y,
                time_ms: seconds * 1_000.0,
                button: *button,
                buttons: Buttons::from_bits(u8::try_from(buttons & 0b111).unwrap_or_default()),
                modifiers: Modifiers::from_bits(
                    u8::try_from(modifiers & 0b1111).unwrap_or_default(),
                ),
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
pub unsafe extern "C" fn impasto_ios_pen(
    host: *mut ImpastoIOSHost,
    surface: u64,
    pointer: u64,
    phase: u32,
    x: f32,
    y: f32,
    seconds: f64,
    force: f32,
    radius: f32,
    altitude: f32,
    azimuth: f32,
    modifiers: u32,
) {
    let work = |host: &ImpastoIOSHost| {
        if !host.current_surface(surface)
            || !seconds.is_finite()
            || [x, y, force, radius, altitude, azimuth]
                .iter()
                .any(|v| !v.is_finite())
        {
            return;
        }
        let Some(phase) = [Phase::Down, Phase::Move, Phase::Up, Phase::Cancel].get(phase as usize)
        else {
            return;
        };
        let held = matches!(phase, Phase::Down | Phase::Move) && force > 0.0;
        let mut event = PointerEvent::new(*phase, x, y, seconds * 1_000.0);
        event.pointer = PointerId(pointer);
        event.kind = PointerKind::Pen;
        event.button = if *phase == Phase::Move {
            Button::None
        } else {
            Button::Primary
        };
        event.buttons = Buttons::from_bits(if held { Buttons::PRIMARY } else { 0 });
        event.modifiers = Modifiers::from_bits(u8::try_from(modifiers & 15).unwrap_or_default());
        event.pen = Some(PenSample {
            force: force.clamp(0.0, 1.0),
            radius: radius.max(0.0),
            altitude,
            azimuth,
        });
        host.link.post(crate::PlatformCommand::Pointer(event));
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

/// # Safety
/// A non-null history must contain `length` initialized points for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_pointer_move(
    host: *mut ImpastoIOSHost,
    surface: u64,
    pointer: u64,
    kind: u32,
    latest: ImpastoIOSPointerPoint,
    buttons: u32,
    modifiers: u32,
    force: f32,
    radius: f32,
    altitude: f32,
    azimuth: f32,
    history: *const ImpastoIOSPointerPoint,
    length: usize,
) {
    let work = |host: &ImpastoIOSHost| {
        if !host.current_surface(surface) {
            return;
        }
        let Some(kind) = [
            PointerKind::Touch,
            PointerKind::Mouse,
            PointerKind::Pen,
            PointerKind::Trackpad,
        ]
        .get(kind as usize) else {
            return;
        };
        let Some(latest) = pointer_point(latest.x, latest.y, latest.seconds) else {
            return;
        };
        let pen = (*kind == PointerKind::Pen
            && [force, radius, altitude, azimuth]
                .into_iter()
                .all(f32::is_finite))
        .then_some(PenSample {
            force: force.clamp(0.0, 1.0),
            radius: radius.max(0.0),
            altitude,
            azimuth,
        });
        let event = PointerEvent {
            pointer: PointerId(pointer),
            kind: *kind,
            button: Button::None,
            buttons: Buttons::from_bits(u8::try_from(buttons & 7).unwrap_or_default()),
            modifiers: Modifiers::from_bits(u8::try_from(modifiers & 15).unwrap_or_default()),
            pen,
            ..PointerEvent::new(Phase::Move, latest.x, latest.y, latest.time_ms)
        };
        if history.is_null() || !(1..=PointerHistory::CAPACITY).contains(&length) {
            host.link.post(crate::PlatformCommand::Pointer(event));
            return;
        }
        // SAFETY: Swift borrows the contiguous point array for the whole call.
        let positions = unsafe { std::slice::from_raw_parts(history, length) };
        let mut history = Box::new(PointerHistory::default());
        for &point in positions {
            if let Some(sample) = pointer_point(point.x, point.y, point.seconds)
                && sample.time_ms < latest.time_ms
            {
                history.push(sample);
            }
        }
        host.link
            .post(crate::PlatformCommand::PointerMoves { event, history });
    };
    // SAFETY: the foreign caller supplies a live host or null.
    unsafe { with_host(host, work) };
}

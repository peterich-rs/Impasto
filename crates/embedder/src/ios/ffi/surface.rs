//! iOS `ImpastoSurface` lifecycle, layer, script attachment, compositor, and texture C ABI.

use super::*;

/* ================================ ImpastoSurface ================================ */

/// Creates an `ImpastoSurface` owned by `window`.
///
/// # Safety
/// All non-null handles and strings must be valid for this call; `context` must stay valid until
/// `release` runs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_create(
    window: *mut Arc<IosWindowObj>,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    scale: f32,
    backdrop_argb: u32,
    group: *const Arc<IosSharedStateGroupObj>,
    restored: *const c_char,
    context: *mut c_void,
    event: Option<EventFn>,
    release: Option<ReleaseFn>,
) -> *mut Arc<IosSurfaceObj> {
    ffi_guard_with(ptr::null_mut(), || {
        let events = Arc::new(Events::new(context, event, release));
        if MainThreadMarker::new().is_none() {
            return ptr::null_mut();
        }
        // SAFETY: `window` is live for this call.
        let Some(win) = (unsafe { arc_clone_raw(window) }) else {
            return ptr::null_mut();
        };
        // SAFETY: optional `group` is null or live.
        let shared_group = unsafe { arc_clone_raw(group) }.map(|g| g.group.clone());
        // SAFETY: optional `restored` is null or a valid C string.
        let restored = unsafe { string(restored) }.filter(|s| !s.is_empty());
        let bounds = Rect {
            x,
            y,
            w: width.max(0.0),
            h: height.max(0.0),
        };
        match IosSurfaceObj::create(
            &win,
            bounds,
            scale,
            backdrop_argb,
            shared_group,
            restored,
            Arc::clone(&events),
        ) {
            Ok(surface) => arc_into_raw(Arc::new(surface)),
            Err(error) => {
                events.failed(&error);
                ptr::null_mut()
            }
        }
    })
}

/// Attaches a `CAMetalLayer` to `surface`, returning a non-zero layer ID.
///
/// # Safety
/// `surface` must be live; `metal_layer` must be a live `CAMetalLayer` on the UIKit main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_attach_layer(
    surface: *mut Arc<IosSurfaceObj>,
    metal_layer: *mut c_void,
    width: f32,
    height: f32,
    scale: f32,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
) -> u64 {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return 0;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return 0;
        };
        if surf.status.active.load(Ordering::Acquire) != 0 {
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
        // SAFETY: caller owns a live `CAMetalLayer` on the UIKit main thread.
        let Some(retained) = (unsafe { retain_layer(metal_layer) }) else {
            return 0;
        };
        let id = SurfaceId::fresh();
        let target = SurfaceTarget::new(id, retained.ptr(), metrics);
        surf.layers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, retained);
        surf.status.active.store(id.0, Ordering::Release);
        surf.compositor.reset(id.0);
        *surf
            .viewport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(metrics);
        surf.surface.native_surface_ready(target);
        id.0
    })
}

/// Updates `surface` bounds and layer viewport metrics.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_resize(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    scale: f32,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        if surf.current_layer(layer_id)
            && let Some(mut m) = metrics(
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
            if let Some(previous) = *surf
                .viewport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
            {
                m.view_insets = previous.view_insets;
                m.inset_bottom = m.padding.bottom.max(m.view_insets.bottom);
                m.keyboard_occlusion = previous.keyboard_occlusion;
                m.keyboard_animation = previous.keyboard_animation;
            }
            let bounds = Rect {
                x,
                y,
                w: width.max(0.0),
                h: height.max(0.0),
            };
            surf.update_viewport(layer_id, bounds, m);
        }
    });
}

/// Begins asynchronous retirement of the `CAMetalLayer` identified by `layer_id`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_detach_layer(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        if surf.current_layer(layer_id) {
            surf.status.active.store(0, Ordering::Release);
            *surf
                .viewport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            surf.compositor.reset(0);
            let _ = surf
                .surface
                .begin_destroy_native_surface(SurfaceId(layer_id));
        }
    });
}

/// Polls whether `layer_id` has been retired on the raster thread and releases its retain.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_layer_dropped(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
) -> bool {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return true;
        };
        let id = SurfaceId(layer_id);
        let mut layers = surf
            .layers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !layers.contains_key(&id) {
            return true;
        }
        if surf.surface.poll_native_surface_dropped(id) {
            layers.remove(&id);
            return true;
        }
        false
    })
}

/// Attaches `script` to `surface`, returning a non-zero attachment generation.
///
/// # Safety
/// `surface` and `script` must be null or live handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_attach_script(
    surface: *mut Arc<IosSurfaceObj>,
    script: *const Arc<IosScriptObj>,
    restore_from_surface_state: bool,
) -> u64 {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return 0;
        }
        // SAFETY: `surface` and `script` are live for this call.
        let (Some(surf), Some(scr)) = (unsafe { (arc_clone_raw(surface), arc_clone_raw(script)) })
        else {
            return 0;
        };
        surf.surface
            .attach_script(
                Arc::clone(&scr.script),
                AttachScriptOptions {
                    restore_from_surface_state,
                },
            )
            .map_or(0, |generation| generation.0)
    })
}

/// Detaches the attached script from `surface` for migration or hibernation.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_detach_script(
    surface: *mut Arc<IosSurfaceObj>,
    keep_snapshot: bool,
) -> *mut Arc<IosScriptObj> {
    ffi_guard_with(ptr::null_mut(), || {
        if MainThreadMarker::new().is_none() {
            return ptr::null_mut();
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return ptr::null_mut();
        };
        match surf.surface.detach_script(keep_snapshot) {
            Some(script) => arc_into_raw(Arc::new(IosScriptObj {
                script,
                events: Arc::clone(&surf.events),
            })),
            None => ptr::null_mut(),
        }
    })
}

/// Evicts the attached script context on `surface`, returning the revoked generation.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_evict_script(
    surface: *mut Arc<IosSurfaceObj>,
    keep_snapshot: bool,
) -> u64 {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return 0;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return 0;
        };
        surf.surface
            .evict_script(keep_snapshot)
            .revoked_generation
            .0
    })
}

/// Exports the surface restoration state UTF-8 payload. Pass NULL to query required byte count.
///
/// # Safety
/// `surface` must be live; when `buffer` is non-null it must have `capacity` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_export_state(
    surface: *mut Arc<IosSurfaceObj>,
    buffer: *mut u8,
    capacity: usize,
) -> usize {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return 0;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return 0;
        };
        let Some(state) = surf.surface.export_state() else {
            return 0;
        };
        if !buffer.is_null() && capacity >= state.len() {
            // SAFETY: caller owns writable `buffer` of at least `state.len()` bytes.
            unsafe { ptr::copy_nonoverlapping(state.as_ptr(), buffer, state.len()) };
        }
        state.len()
    })
}

/// Imports a restoration state snapshot onto `surface`.
///
/// # Safety
/// `surface` and `snapshot` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_import_state(
    surface: *mut Arc<IosSurfaceObj>,
    snapshot: *const c_char,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        // SAFETY: optional `snapshot` is null or a valid C string.
        let text = unsafe { string(snapshot) };
        surf.surface.import_state(text.as_deref());
    });
}

/// Returns the active snapshot tier (`0`=None, `1`=GpuImage, `2`=Bitmap05x, `3`=BackdropOnly).
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_snapshot_tier(
    surface: *mut Arc<IosSurfaceObj>,
) -> u32 {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return 0;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return 0;
        };
        match surf.surface.snapshot_tier() {
            SnapshotTierKind::None => 0,
            SnapshotTierKind::GpuImage => 1,
            SnapshotTierKind::Bitmap05x => 2,
            SnapshotTierKind::BackdropOnly => 3,
        }
    })
}

/// Requests focus for `surface` inside its owning window.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_request_focus(surface: *mut Arc<IosSurfaceObj>) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        if let Some(surf) = unsafe { arc_clone_raw(surface) } {
            surf.surface.request_focus();
        }
    });
}

/// Requests a redraw on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_invalidate(surface: *mut Arc<IosSurfaceObj>) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        if let Some(surf) = unsafe { arc_clone_raw(surface) } {
            surf.surface.post_command(PlatformCommand::Invalidate);
        }
    });
}

/// Submits a request noticed by the Swift file watcher on a Wi-Fi development session.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[cfg(debug_assertions)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_development_file(
    surface: *mut Arc<IosSurfaceObj>,
    revision: u64,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        if let Some(surf) = unsafe { arc_clone_raw(surface) }
            && let Some(development) = &surf.development
        {
            development.serve_file(&surf.surface, revision);
        }
    });
}

/// Installs overlay `CAMetalLayer`s for platform-view interleaving on `surface`.
///
/// # Safety
/// `surface` must be live; `layers` must contain `count` live `CAMetalLayer` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_compositor_layers(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
    layers: *const *const c_void,
    count: usize,
) -> bool {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return false;
        };
        if !surf.current_layer(layer_id) || count == 0 || count > MAX_OVERLAYS || layers.is_null() {
            return false;
        }
        let installed = surf.compositor.install_layers(layer_id, count, || {
            // SAFETY: platform owns the array and its CAMetalLayers during this call.
            let layers = unsafe { std::slice::from_raw_parts(layers, count) };
            layers
                .iter()
                .map(|layer| {
                    // SAFETY: platform passes live layer references.
                    unsafe { retain_layer(layer.cast_mut()) }.map(Arc::new)
                })
                .collect::<Option<Vec<_>>>()
        });
        if installed {
            surf.surface.post_command(PlatformCommand::Invalidate);
        }
        installed
    })
}

/// Acknowledges presentation of a composed platform-view frame on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_compositor_finish(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
    serial: u64,
    submitted: bool,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        if let Some(surf) = unsafe { arc_clone_raw(surface) } {
            surf.compositor.finish_frame(
                layer_id,
                serial,
                submitted,
                &surf.events,
                surf.surface.as_ref(),
            );
        }
    });
}

/// Publishes a Core Video Metal frame to `surface`.
///
/// # Safety
/// `surface` and `name` must be valid for this call; `frame` transfers one retain to Rust.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_texture_publish(
    surface: *mut Arc<IosSurfaceObj>,
    name: *const c_char,
    frame: NativeMetalFrame,
) -> bool {
    ffi_guard(|| {
        // SAFETY: Swift transfers a retained, immutable Core Video frame on every call.
        let frame = unsafe { frame.into_import() };
        if MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return false;
        };
        // SAFETY: Swift borrows `name` for this call.
        let Some(source) = (unsafe { string(name) })
            .as_deref()
            .and_then(external_source)
        else {
            return false;
        };
        let Some(import) = frame else {
            surf.surface
                .post_command(PlatformCommand::ExternalTextureRejected);
            return false;
        };
        if surf.status.active.load(Ordering::Acquire) == 0 {
            return false;
        }
        surf.surface
            .post_command(PlatformCommand::ExternalGpuTexture {
                source,
                frame: Some(import),
            });
        true
    })
}

/// Publishes a raw `MTLTexture` frame to `surface`.
///
/// # Safety
/// `surface`, `name`, and `metal_texture` must be valid; ownership of `context` is always transferred.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_texture_frame(
    surface: *mut Arc<IosSurfaceObj>,
    name: *const c_char,
    metal_texture: *mut c_void,
    width: u32,
    height: u32,
    context: *mut c_void,
    release: Option<ReleaseFn>,
) -> bool {
    ffi_guard(|| {
        let owner = Arc::new(TextureOwner::new(context, release));
        if MainThreadMarker::new().is_none() {
            return false;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return false;
        };
        // SAFETY: `name` is borrowed for this C call.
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
            || surf.status.active.load(Ordering::Acquire) == 0
        {
            return false;
        }
        let texture = metal_texture.expose_provenance();
        surf.surface
            .post_command(PlatformCommand::ExternalGpuTexture {
                source,
                frame: Some(metal_texture_import(texture, width, height, owner)),
            });
        true
    })
}

/// Updates external texture transform and pixel aspect ratio on `surface`.
///
/// # Safety
/// `surface` and `name` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_texture_geometry(
    surface: *mut Arc<IosSurfaceObj>,
    name: *const c_char,
    bits: u32,
    aspect: f32,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        // SAFETY: `name` is borrowed for this call.
        let source = unsafe { string(name) };
        if let (Some(source), Some(transform)) = (
            source.as_deref().and_then(external_source),
            crate::plugin::SurfaceTransform::from_bits(bits),
        ) {
            surf.surface
                .post_command(PlatformCommand::ExternalTextureGeometry {
                    source,
                    geometry: crate::plugin::FrameGeometry {
                        transform,
                        pixel_aspect_ratio: aspect,
                    },
                });
        }
    });
}

/// Reports a rejected external texture on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_texture_rejected(surface: *mut Arc<IosSurfaceObj>) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        if let Some(surf) = unsafe { arc_clone_raw(surface) } {
            surf.surface
                .post_command(PlatformCommand::ExternalTextureRejected);
        }
    });
}

/// Unregisters an external texture on `surface`.
///
/// # Safety
/// `surface` and `name` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_texture_unregister(
    surface: *mut Arc<IosSurfaceObj>,
    name: *const c_char,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        // SAFETY: `name` is borrowed for this call.
        if let Some(source) = unsafe { string(name) }.as_deref().and_then(external_source) {
            surf.surface
                .post_command(PlatformCommand::ExternalGpuTexture {
                    source,
                    frame: None,
                });
        }
    });
}

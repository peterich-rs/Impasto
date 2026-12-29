//! macOS `ImpastoSurface` lifecycle, Metal layer, script, compositor, texture, and pointer C ABI.

use super::*;

/// Creates an `ImpastoSurface` owned by `window`.
///
/// # Safety
/// All non-null handles, strings, and callback structs must be valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_create(
    window: *mut Arc<MacWindowObj>,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    scale: f32,
    backdrop_argb: u32,
    state_group: *const Arc<MacStateGroupObj>,
    restored_state: *const c_char,
    callbacks: *const ImpastoMacOSSurfaceCallbacks,
) -> *mut Arc<MacSurfaceObj> {
    ffi_guard_with(ptr::null_mut(), || {
        // SAFETY: `window` is valid for this call.
        let Some(win) = (unsafe { arc_clone_raw(window) }) else {
            return ptr::null_mut();
        };
        // SAFETY: optional `state_group` is valid for this call.
        let group = unsafe { arc_clone_raw(state_group) }.map(|g| g.group.clone());
        // SAFETY: optional `restored_state` is null or a valid C string.
        let restored = unsafe { c_str_to_string(restored_state) }.filter(|s| !s.is_empty());
        // SAFETY: optional `callbacks` is null or readable for this call.
        let cb = unsafe { callbacks.as_ref() }.copied();
        let ctx_addr = cb.map_or(0, |c| c.context.expose_provenance());
        let compositor = cb.and_then(|c| {
            Some(Compositor::new(
                ctx_addr,
                c.compositor_layers?,
                c.composed_frame?,
            ))
        });
        let font = installed_backend_factory()
            .map(|f| default_font_bytes(f.default_sans_font()))
            .unwrap_or_else(|| Arc::from([]));
        let services = Box::new(SurfaceServicesBridge {
            context: ctx_addr,
            ime_update: cb.and_then(|c| c.ime_update),
            request_exit: cb.and_then(|c| c.request_exit),
            release: cb.and_then(|c| c.release),
            platform_views: compositor.is_some(),
            font,
        });
        let render_compositor = compositor.clone();
        let exit_code = Arc::new(AtomicI32::new(0));
        let bounds = Rect {
            x,
            y,
            w: width.max(0.0),
            h: height.max(0.0),
        };
        let metrics = Metrics::new(bounds.w, bounds.h, scale.max(1.0));
        let spec = SurfaceSpec {
            initial_bounds_in_window: bounds,
            initial_pixels: pixel_size(metrics),
            initial_backdrop_argb: backdrop_argb,
            services,
            open_surface: Box::new(move |raster, target| {
                Ok(Box::new(MetalSurface::open(
                    raster,
                    target,
                    None,
                    render_compositor.clone(),
                    Arc::clone(&exit_code),
                )?))
            }),
            shared_state_group: group,
            restored_state: restored,
        };
        match win.window.create_surface(spec) {
            Ok(surface) => arc_into_raw(Arc::new(MacSurfaceObj {
                surface,
                compositor,
                active_layer: Mutex::new(None),
            })),
            Err(_) => ptr::null_mut(),
        }
    })
}

/// Attaches a `CAMetalLayer` to `surface`, returning a non-zero layer ID.
///
/// # Safety
/// `surface` must be live; `metal_layer` must stay alive until `impasto_macos_surface_detach_layer`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_attach_layer(
    surface: *mut Arc<MacSurfaceObj>,
    metal_layer: *mut c_void,
    width: f32,
    height: f32,
    scale: f32,
) -> u64 {
    ffi_guard(|| {
        // SAFETY: `surface` is live; `metal_layer` stays live until `detach_layer`.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return 0;
        };
        if metal_layer.is_null() {
            return 0;
        }
        let id = SurfaceId::fresh();
        let metrics = Metrics::new(width.max(0.0), height.max(0.0), scale.max(1.0));
        *surf.active_layer.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
        surf.surface
            .native_surface_ready(SurfaceTarget::new(id, NativePtr(metal_layer), metrics));
        id.0
    })
}

/// Updates `surface` bounds in window coordinates and notifies the active layer.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_update_bounds(
    surface: *mut Arc<MacSurfaceObj>,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    scale: f32,
) {
    ffi_guard(|| {
        // SAFETY: `surface` is live.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        let bounds = Rect {
            x,
            y,
            w: width.max(0.0),
            h: height.max(0.0),
        };
        let pixels = pixel_size(Metrics::new(bounds.w, bounds.h, scale.max(1.0)));
        surf.surface.update_bounds_in_window(bounds, pixels);
        if let Some(id) = *surf.active_layer.lock().unwrap_or_else(|e| e.into_inner()) {
            surf.surface.native_surface_changed(id, pixels);
        }
    });
}

/// Detaches the active `CAMetalLayer` and waits for raster retirement.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_detach_layer(
    surface: *mut Arc<MacSurfaceObj>,
    layer_id: u64,
) {
    ffi_guard(|| {
        // SAFETY: `surface` is live.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        let id = SurfaceId(layer_id);
        let mut active = surf.active_layer.lock().unwrap_or_else(|e| e.into_inner());
        if *active == Some(id) {
            *active = None;
        }
        drop(active);
        let wait = surf.surface.begin_destroy_native_surface(id);
        wait.wait(id);
    });
}

/// Attaches `script` to `surface`, returning a non-zero attachment generation.
///
/// # Safety
/// `surface` and `script` must be null or live handles.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_attach_script(
    surface: *mut Arc<MacSurfaceObj>,
    script: *const Arc<MacScriptObj>,
    restore_from_surface_state: bool,
) -> u64 {
    ffi_guard(|| {
        // SAFETY: `surface` and `script` are live.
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
pub unsafe extern "C" fn impasto_macos_surface_detach_script(
    surface: *mut Arc<MacSurfaceObj>,
    keep_snapshot: bool,
) -> *mut Arc<MacScriptObj> {
    ffi_guard_with(ptr::null_mut(), || {
        // SAFETY: `surface` is live.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return ptr::null_mut();
        };
        match surf.surface.detach_script(keep_snapshot) {
            Some(script) => arc_into_raw(Arc::new(MacScriptObj { script })),
            None => ptr::null_mut(),
        }
    })
}

/// Evicts and closes the attached script on `surface`, optionally keeping a snapshot.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_evict_script(
    surface: *mut Arc<MacSurfaceObj>,
    keep_snapshot: bool,
) -> u64 {
    ffi_guard(|| {
        // SAFETY: `surface` is live.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return 0;
        };
        surf.surface
            .evict_script(keep_snapshot)
            .revoked_generation
            .0
    })
}

/// Exports the surface restoration state UTF-8 payload.
///
/// # Safety
/// `surface` must be live; when `out_buf` is non-null it must have `capacity` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_export_state(
    surface: *mut Arc<MacSurfaceObj>,
    out_buf: *mut u8,
    capacity: usize,
) -> isize {
    ffi_guard_with(-1, || {
        // SAFETY: `surface` is live and `out_buf` has `capacity` writable bytes when non-null.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return -1;
        };
        let Some(state) = surf.surface.export_state() else {
            return 0;
        };
        let bytes = state.as_bytes();
        if out_buf.is_null() || bytes.len() > capacity {
            return isize::try_from(bytes.len()).unwrap_or(-1);
        }
        // SAFETY: caller provides writable `out_buf` of length `>= bytes.len()`.
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len());
        }
        isize::try_from(bytes.len()).unwrap_or(-1)
    })
}

/// Imports a restoration state snapshot onto `surface`.
///
/// # Safety
/// `surface` must be null or live; `snapshot` must be null or a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_import_state(
    surface: *mut Arc<MacSurfaceObj>,
    snapshot: *const c_char,
) {
    ffi_guard(|| {
        // SAFETY: `surface` is live.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        // SAFETY: optional `snapshot` is null or a valid C string.
        let text = unsafe { c_str_to_string(snapshot) };
        surf.surface.import_state(text.as_deref());
    });
}

/// Returns the active snapshot tier (`0`=None, `1`=GpuImage, `2`=Bitmap05x, `3`=BackdropOnly).
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_snapshot_tier(
    surface: *mut Arc<MacSurfaceObj>,
) -> u32 {
    ffi_guard(|| {
        // SAFETY: `surface` is live.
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

/// Requests input/keyboard focus for `surface` within its owning window.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_request_focus(surface: *mut Arc<MacSurfaceObj>) {
    ffi_guard(|| {
        // SAFETY: `surface` is live.
        if let Some(surf) = unsafe { arc_clone_raw(surface) } {
            surf.surface.request_focus();
        }
    });
}

/// Schedules a redraw on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_invalidate(surface: *mut Arc<MacSurfaceObj>) {
    ffi_guard(|| {
        // SAFETY: `surface` is live.
        if let Some(surf) = unsafe { arc_clone_raw(surface) } {
            surf.surface.post_command(PlatformCommand::Invalidate);
        }
    });
}

/// Installs overlay `CAMetalLayer`s for platform-view interleaving on `surface`.
///
/// # Safety
/// `surface` must be live; `layers` must contain `count` valid `CAMetalLayer` pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_compositor_layers(
    surface: *mut Arc<MacSurfaceObj>,
    layers: *const *mut c_void,
    count: usize,
) -> bool {
    ffi_guard(|| {
        // SAFETY: `surface` and `layers` are live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return false;
        };
        surf.compositor
            .as_ref()
            .is_some_and(|comp| comp.install_layers(layers, count))
    })
}

/// Acknowledges presentation of a composed platform-view frame on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_compositor_ack(
    surface: *mut Arc<MacSurfaceObj>,
    serial: u64,
    ok: bool,
) {
    ffi_guard(|| {
        // SAFETY: `surface` is live.
        if let Some(surf) = unsafe { arc_clone_raw(surface) }
            && let Some(comp) = surf.compositor.as_ref()
        {
            comp.ack(serial, ok);
        }
    });
}

/// Publishes an external Metal texture frame on `surface`.
///
/// # Safety
/// `surface` and `name` must be valid for this call; `frame` transfers one retain to Rust.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_texture_publish(
    surface: *mut Arc<MacSurfaceObj>,
    name: *const c_char,
    frame: NativeMetalFrame,
) -> bool {
    ffi_guard(|| {
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return false;
        };
        // SAFETY: Swift transfers one retain covering Core Video resources.
        let Some(import) = (unsafe { frame.into_import() }) else {
            surf.surface
                .post_command(PlatformCommand::ExternalTextureRejected);
            return false;
        };
        // SAFETY: `name` is null or a valid C string for this call.
        let Some(raw_name) = (unsafe { c_str_to_string(name) }) else {
            return false;
        };
        let Some(source) = external_texture_source(&raw_name) else {
            return false;
        };
        surf.surface
            .post_command(PlatformCommand::ExternalGpuTexture {
                source,
                frame: Some(import),
            });
        true
    })
}

/// Unregisters an external texture on `surface`.
///
/// # Safety
/// `surface` and `name` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_texture_unregister(
    surface: *mut Arc<MacSurfaceObj>,
    name: *const c_char,
) {
    ffi_guard(|| {
        // SAFETY: `surface` and `name` are live.
        let (Some(surf), Some(raw_name)) =
            (unsafe { (arc_clone_raw(surface), c_str_to_string(name)) })
        else {
            return;
        };
        if let Some(source) = external_texture_source(&raw_name) {
            surf.surface
                .post_command(PlatformCommand::ExternalGpuTexture {
                    source,
                    frame: None,
                });
        }
    });
}

/// Updates external texture transform and pixel aspect ratio on `surface`.
///
/// # Safety
/// `surface` and `name` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_texture_geometry(
    surface: *mut Arc<MacSurfaceObj>,
    name: *const c_char,
    bits: u32,
    aspect: f32,
) {
    ffi_guard(|| {
        // SAFETY: `surface` and `name` are live.
        let (Some(surf), Some(raw_name)) =
            (unsafe { (arc_clone_raw(surface), c_str_to_string(name)) })
        else {
            return;
        };
        if let (Some(source), Some(transform)) = (
            external_texture_source(&raw_name),
            SurfaceTransform::from_bits(bits),
        ) {
            surf.surface
                .post_command(PlatformCommand::ExternalTextureGeometry {
                    source,
                    geometry: FrameGeometry {
                        transform,
                        pixel_aspect_ratio: aspect,
                    },
                });
        }
    });
}

/// Reports a rejected external texture frame on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_texture_rejected(surface: *mut Arc<MacSurfaceObj>) {
    ffi_guard(|| {
        // SAFETY: `surface` is live.
        if let Some(surf) = unsafe { arc_clone_raw(surface) } {
            surf.surface
                .post_command(PlatformCommand::ExternalTextureRejected);
        }
    });
}

/// Dispatches a pointer event in surface-local logical coordinates.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_pointer(
    surface: *mut Arc<MacSurfaceObj>,
    pointer_id: u32,
    phase: u32,
    x: f32,
    y: f32,
    time_ms: f64,
    button: u32,
    buttons: u32,
    modifiers: u32,
    delta_x: f32,
    delta_y: f32,
    zoom: f32,
) {
    ffi_guard(|| {
        // SAFETY: `surface` is live.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        let phase = match phase {
            0 => Phase::Down,
            1 => Phase::Move,
            2 => Phase::Up,
            3 => Phase::Cancel,
            4 => Phase::Wheel,
            _ => Phase::Zoom,
        };
        let btn = match button {
            1 => Button::Primary,
            2 => Button::Secondary,
            3 => Button::Auxiliary,
            _ => Button::None,
        };
        let ev = PointerEvent {
            pointer: PointerId(u64::from(pointer_id)),
            kind: PointerKind::Mouse,
            phase,
            x,
            y,
            time_ms,
            button: btn,
            buttons: Buttons::from_bits(u8::try_from(buttons & 0b111).unwrap_or_default()),
            modifiers: Modifiers::from_bits(u8::try_from(modifiers & 0b1111).unwrap_or_default()),
            dx: delta_x,
            dy: delta_y,
            zoom,
            scroll_phase: ScrollPhase::Discrete,
            pen: None,
        };
        surf.surface.post_command(PlatformCommand::Pointer(ev));
    });
}

/// Closes `surface`, retiring any attached layer and consuming the handle.
///
/// # Safety
/// `surface` must be null or a live handle not used again after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_surface_close(surface: *mut Arc<MacSurfaceObj>) {
    ffi_guard(|| {
        // SAFETY: caller transfers unique ownership of `surface`.
        if let Some(surf) = unsafe { arc_take_raw(surface) } {
            if let Some(comp) = surf.compositor.as_ref() {
                comp.close();
            }
            if let Some(id) = surf
                .active_layer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let wait = surf.surface.begin_destroy_native_surface(id);
                wait.wait(id);
            }
            surf.surface.close();
        }
    });
}

//! OHOS `ImpastoSurface`, `ImpastoScriptContext`, and development N-API entrypoints.

use super::*;

/* ================================ ImpastoSurface ================================ */

pub(super) unsafe extern "C" fn napi_create_surface(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [window_val, cfg_obj, callbacks_obj] = get_args::<3>(env, info);
    let handle = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(win) = read_i64(env, window_val).and_then(window_handle) else {
            return 0;
        };
        let bounds = Rect {
            x: prop_f32(env, cfg_obj, c"x", 0.0),
            y: prop_f32(env, cfg_obj, c"y", 0.0),
            w: prop_f32(env, cfg_obj, c"width", 0.0),
            h: prop_f32(env, cfg_obj, c"height", 0.0),
        };
        let density = prop_f32(env, cfg_obj, c"density", 3.0);
        let backdrop_argb = prop_i32(env, cfg_obj, c"backdropArgb") as u32;
        let group_id = prop_i64(env, cfg_obj, c"sharedStateGroup");
        let shared_state = state_group_handle(group_id).map(|g| g.group.clone());
        let restored = prop_str(env, cfg_obj, c"restoredState").filter(|s| !s.is_empty());
        let xcomponent_id = prop_str(env, cfg_obj, c"xcomponentId").filter(|s| !s.is_empty());
        match create_surface(
            env,
            &win,
            callbacks_obj,
            bounds,
            density,
            backdrop_argb,
            shared_state,
            restored,
            xcomponent_id,
        ) {
            Ok(h) => h,
            Err(err) => {
                sys::early_log(&err);
                0
            }
        }
    }))
    .unwrap_or(0);
    bigint_val(env, handle)
}

pub(super) unsafe extern "C" fn napi_surface_attach_xcomponent(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, id_val] = get_args::<2>(env, info);
    let ok = match (
        read_i64(env, handle_val).and_then(surface_handle),
        read_string(env, id_val),
    ) {
        (Some(surf), Some(id)) => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            bind_xcomponent_arc(&surf, &id)
        }))
        .unwrap_or(false),
        _ => false,
    };
    bool_val(env, ok)
}

pub(super) unsafe extern "C" fn napi_surface_attach_surface_holder(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, node_val] = get_args::<2>(env, info);
    let ok = read_i64(env, handle_val)
        .and_then(surface_handle)
        .is_some_and(|surf| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                attach_surface_holder(env, &surf, node_val)
            }))
            .unwrap_or(false)
        });
    bool_val(env, ok)
}

pub(super) unsafe extern "C" fn napi_surface_update_metrics(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, m_obj] = get_args::<2>(env, info);
    if let Some(surf) = read_i64(env, handle_val).and_then(surface_handle) {
        let density = prop_f32(env, m_obj, c"density", 3.0);
        let ime_bottom = prop_i32(env, m_obj, c"imeBottom");
        let viewport = Viewport {
            x_px: prop_f32(env, m_obj, c"x", 0.0),
            y_px: prop_f32(env, m_obj, c"y", 0.0),
            width_px: prop_i32(env, m_obj, c"width"),
            height_px: prop_i32(env, m_obj, c"height"),
            density,
            pad_left: prop_i32(env, m_obj, c"padLeft"),
            pad_top: prop_i32(env, m_obj, c"padTop"),
            pad_right: prop_i32(env, m_obj, c"padRight"),
            pad_bottom: prop_i32(env, m_obj, c"padBottom"),
            ime_left: prop_i32(env, m_obj, c"imeLeft"),
            ime_top: prop_i32(env, m_obj, c"imeTop"),
            ime_right: prop_i32(env, m_obj, c"imeRight"),
            ime_bottom,
            gestures: [
                prop_i32(env, m_obj, c"gestureLeft"),
                prop_i32(env, m_obj, c"gestureTop"),
                prop_i32(env, m_obj, c"gestureRight"),
                prop_i32(env, m_obj, c"gestureBottom"),
            ],
        };
        let dismissed = surf.ui(|ui| {
            let dismissed = ui.ime_bottom > 0 && ime_bottom == 0;
            ui.ime_bottom = ime_bottom;
            if density.is_finite() && density > 0.0 {
                ui.density = density;
            }
            ui.viewport = Some(viewport);
            dismissed
        });
        surf.bridge.ime.set_density(density);
        surf.bridge.a11y.set_density(density);
        if dismissed {
            surf.surface.post_command(PlatformCommand::ImeDismissed);
        }
        publish_metrics(&surf);
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_surface_attach_script(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [surf_val, script_val, restore_val] = get_args::<3>(env, info);
    let generation = match (
        read_i64(env, surf_val).and_then(surface_handle),
        read_i64(env, script_val).and_then(script_handle),
    ) {
        (Some(surf), Some(scr)) => surf
            .surface
            .attach_script(
                Arc::clone(&scr.script),
                AttachScriptOptions {
                    restore_from_surface_state: read_bool(env, restore_val).unwrap_or(true),
                },
            )
            .map_or(0, |g| g.0 as i64),
        _ => 0,
    };
    bigint_val(env, generation)
}

pub(super) unsafe extern "C" fn napi_surface_detach_script(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [surf_val, keep_val] = get_args::<2>(env, info);
    let script_handle_id = read_i64(env, surf_val)
        .and_then(surface_handle)
        .and_then(|surf| {
            let script = surf
                .surface
                .detach_script(read_bool(env, keep_val).unwrap_or(true))?;
            let dispatcher = init_main_dispatcher(env).ok()?;
            let receiver = OhosCallbackReceiver::new(env, std::ptr::null_mut(), dispatcher).ok()?;
            Some(arc_into_i64(Arc::new(OhosScriptObj { script, receiver })))
        })
        .unwrap_or(0);
    bigint_val(env, script_handle_id)
}

pub(super) unsafe extern "C" fn napi_surface_evict_script(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [surf_val, keep_val] = get_args::<2>(env, info);
    let revoked = read_i64(env, surf_val)
        .and_then(surface_handle)
        .map_or(0, |surf| {
            surf.surface
                .evict_script(read_bool(env, keep_val).unwrap_or(true))
                .revoked_generation
                .0 as i64
        });
    bigint_val(env, revoked)
}

pub(super) unsafe extern "C" fn napi_surface_export_state(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(state) = read_i64(env, handle_val)
        .and_then(surface_handle)
        .and_then(|surf| surf.surface.export_state())
    {
        return string_val(env, &state);
    }
    null_val(env)
}

pub(super) unsafe extern "C" fn napi_surface_import_state(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, snap_val] = get_args::<2>(env, info);
    if let Some(surf) = read_i64(env, handle_val).and_then(surface_handle) {
        let text = read_string(env, snap_val);
        surf.surface.import_state(text.as_deref());
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_surface_snapshot_tier(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    let tier = read_i64(env, handle_val)
        .and_then(surface_handle)
        .map_or(0, |surf| match surf.surface.snapshot_tier() {
            SnapshotTierKind::None => 0,
            SnapshotTierKind::GpuImage => 1,
            SnapshotTierKind::Bitmap05x => 2,
            SnapshotTierKind::BackdropOnly => 3,
        });
    i32_val(env, tier)
}

pub(super) unsafe extern "C" fn napi_surface_request_focus(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(surf) = read_i64(env, handle_val).and_then(surface_handle) {
        surf.surface.request_focus();
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_surface_invalidate(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(surf) = read_i64(env, handle_val).and_then(surface_handle) {
        surf.surface.post_command(PlatformCommand::Invalidate);
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_surface_register_platform_view_node(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, id_val, node_val] = get_args::<3>(env, info);
    let ok = match (
        read_i64(env, handle_val).and_then(surface_handle),
        read_string(env, id_val),
    ) {
        (Some(surf), Some(id)) => surf
            .bridge
            .platform_views
            .register_node_from_napi(env, id, node_val),
        _ => false,
    };
    bool_val(env, ok)
}

pub(super) unsafe extern "C" fn napi_surface_unregister_platform_view_node(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, id_val] = get_args::<2>(env, info);
    if let (Some(surf), Some(id)) = (
        read_i64(env, handle_val).and_then(surface_handle),
        read_string(env, id_val),
    ) {
        surf.bridge.platform_views.unregister_node(&id);
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_surface_back(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(surf) = read_i64(env, handle_val).and_then(surface_handle) {
        let ime_up = surf.bridge.ime.is_active() || surf.ui(|ui| ui.ime_bottom > 0);
        if ime_up {
            surf.bridge.ime.detach();
            surf.surface.post_command(PlatformCommand::ImeDismissed);
        } else {
            surf.surface
                .post_command(PlatformCommand::Input(InputEvent::Back));
        }
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_surface_back_gesture(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, phase_val, value_val] = get_args::<3>(env, info);
    if let (Some(surf), Some(phase), Some(value)) = (
        read_i64(env, handle_val).and_then(surface_handle),
        read_i32(env, phase_val),
        read_f32(env, value_val),
    ) {
        let event = match phase {
            0 => BackGesture::Started {
                from_right: value > 0.0,
            },
            1 if value.is_finite() => BackGesture::Progress(value.clamp(0.0, 1.0)),
            2 => BackGesture::Cancelled,
            3 => BackGesture::Committed,
            _ => return undef(env),
        };
        surf.surface
            .post_command(PlatformCommand::BackGesture(event));
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_surface_supports_hardware_textures(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    let supported = read_i64(env, handle_val)
        .and_then(surface_handle)
        .is_some_and(|s| s.bridge.hardware_buffers.load(Ordering::Acquire));
    bool_val(env, supported)
}

pub(super) unsafe extern "C" fn napi_surface_publish_external_texture(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [
        handle_val,
        name_val,
        w_val,
        h_val,
        bytes_val,
        bits_val,
        aspect_val,
    ] = get_args::<7>(env, info);
    let (Some(surf), Some(name)) = (
        read_i64(env, handle_val).and_then(surface_handle),
        read_string(env, name_val),
    ) else {
        return undef(env);
    };
    if !valid_texture_name(&name) {
        return undef(env);
    }
    let mut ty: sys::napi_valuetype = sys::NAPI_UNDEFINED;
    // SAFETY: `bytes_val` is a valid JS value or null.
    let is_null_or_undef = bytes_val.is_null()
        || unsafe { sys::napi_typeof(env, bytes_val, &mut ty) } != sys::NAPI_OK
        || matches!(ty, sys::NAPI_NULL | sys::NAPI_UNDEFINED);

    let frame = if is_null_or_undef {
        None
    } else {
        let received = EXTERNAL_TEX_RECEIVED.fetch_add(1, Ordering::Relaxed) + 1;
        let (Some(w), Some(h)) = (
            read_i32(env, w_val).and_then(|v| u32::try_from(v).ok()),
            read_i32(env, h_val).and_then(|v| u32::try_from(v).ok()),
        ) else {
            log_external_texture_reject(&name, "invalid_dimensions", received, 0, 0, 0);
            return undef(env);
        };
        let count = u64::from(w) * u64::from(h);
        if !(1..=crate::types::images::IMAGE_PIXEL_LIMIT).contains(&count) {
            log_external_texture_reject(&name, "pixel_budget_exceeded", received, w, h, 0);
            return undef(env);
        }
        let Some(geometry) = texture_geometry(
            read_i32(env, bits_val).unwrap_or(0),
            read_f32(env, aspect_val).unwrap_or(1.0),
        ) else {
            log_external_texture_reject(&name, "invalid_geometry", received, w, h, 0);
            return undef(env);
        };
        let Some(pixels) = read_bytes(env, bytes_val) else {
            log_external_texture_reject(&name, "unreadable_buffer", received, w, h, 0);
            return undef(env);
        };
        if pixels.len() as u64 != count * 4 {
            log_external_texture_reject(
                &name,
                "rgba_byte_length_mismatch",
                received,
                w,
                h,
                pixels.len(),
            );
            return undef(env);
        }
        EXTERNAL_TEX_CPU_ACCEPTED.fetch_add(1, Ordering::Relaxed);
        Some(crate::ExternalFrame {
            geometry,
            cpu_readback: true,
            size: [w, h],
            pixels,
        })
    };
    surf.surface.post_command(PlatformCommand::ExternalTexture {
        source: format!("external:{name}"),
        frame,
    });
    undef(env)
}

pub(super) unsafe extern "C" fn napi_surface_publish_hardware_texture(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [
        handle_val,
        name_val,
        ptr_val,
        fence_val,
        w_val,
        h_val,
        bits_val,
        aspect_val,
    ] = get_args::<8>(env, info);
    let ok = (|| {
        let surf = read_i64(env, handle_val).and_then(surface_handle)?;
        let name = read_string(env, name_val).filter(|n| valid_texture_name(n))?;
        let raw_ptr = usize::try_from(read_i64(env, ptr_val)?).ok()? as *mut c_void;
        let fence_fd = read_i32(env, fence_val).unwrap_or(-1);
        let width = u32::try_from(read_i32(env, w_val)?).ok()?;
        let height = u32::try_from(read_i32(env, h_val)?).ok()?;
        if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
            EXTERNAL_TEX_REJECTED.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let geometry = texture_geometry(
            read_i32(env, bits_val).unwrap_or(0),
            read_f32(env, aspect_val).unwrap_or(1.0),
        )?;
        // SAFETY: caller supplies a live `OH_NativeBuffer*` and optional owned fence fd.
        let frame = unsafe {
            OhosHardwareFrame::retain(
                raw_ptr,
                fence_fd,
                crate::types::PixelSize::new(width, height),
            )
        }?;
        EXTERNAL_TEX_HW_ACCEPTED.fetch_add(1, Ordering::Relaxed);
        surf.surface
            .post_command(PlatformCommand::ExternalGpuTexture {
                source: format!("external:{name}"),
                frame: Some(Box::new(move |raster| {
                    Some(frame.import_image(raster)?.with_geometry(geometry))
                })),
            });
        Some(())
    })()
    .is_some();
    bool_val(env, ok)
}

static EXTERNAL_TEX_RECEIVED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static EXTERNAL_TEX_REJECTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static EXTERNAL_TEX_CPU_ACCEPTED: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static EXTERNAL_TEX_HW_ACCEPTED: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

fn log_external_texture_reject(
    name: &str,
    reason: &'static str,
    received: u64,
    width: u32,
    height: u32,
    byte_len: usize,
) {
    let rejected = EXTERNAL_TEX_REJECTED.fetch_add(1, Ordering::Relaxed) + 1;
    if rejected <= 5 || rejected.is_multiple_of(60) {
        tracing::warn!(
            target: "impasto::media",
            texture = name,
            reason,
            width,
            height,
            byte_len,
            received,
            rejected,
            cpu_accepted = EXTERNAL_TEX_CPU_ACCEPTED.load(Ordering::Relaxed),
            hw_accepted = EXTERNAL_TEX_HW_ACCEPTED.load(Ordering::Relaxed),
            "OHOS external texture frame rejected by format contract"
        );
    }
}

pub(super) unsafe extern "C" fn napi_surface_texture_geometry(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, name_val, bits_val, aspect_val] = get_args::<4>(env, info);
    if let (Some(surf), Some(name), Some(geometry)) = (
        read_i64(env, handle_val).and_then(surface_handle),
        read_string(env, name_val).filter(|n| valid_texture_name(n)),
        texture_geometry(
            read_i32(env, bits_val).unwrap_or(0),
            read_f32(env, aspect_val).unwrap_or(1.0),
        ),
    ) {
        surf.surface
            .post_command(PlatformCommand::ExternalTextureGeometry {
                source: format!("external:{name}"),
                geometry,
            });
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_surface_texture_rejected(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(surf) = read_i64(env, handle_val).and_then(surface_handle) {
        surf.surface
            .post_command(PlatformCommand::ExternalTextureRejected);
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_surface_semantics_enabled(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, enabled_val, autofill_val] = get_args::<3>(env, info);
    if let Some(surf) = read_i64(env, handle_val).and_then(surface_handle) {
        surf.surface.post_command(PlatformCommand::SemanticsEnabled(
            read_bool(env, enabled_val).unwrap_or(false),
        ));
        surf.surface.post_command(PlatformCommand::AutofillEnabled(
            read_bool(env, autofill_val).unwrap_or(false),
        ));
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_surface_context_action(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, kind_val, text_val] = get_args::<3>(env, info);
    if let (Some(surf), Some(kind)) = (
        read_i64(env, handle_val).and_then(surface_handle),
        read_i32(env, kind_val),
    ) {
        let event = match kind {
            1 => InputEvent::Copy,
            2 => InputEvent::Cut,
            3 => InputEvent::Paste {
                plain: read_string(env, text_val).unwrap_or_default(),
                html: None,
            },
            4 => InputEvent::SelectAll,
            _ => return undef(env),
        };
        surf.surface.post_command(PlatformCommand::Input(event));
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_close_surface(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(handle) = read_i64(env, handle_val) {
        let _ = std::panic::catch_unwind(|| close_surface(handle));
    }
    undef(env)
}

/* ================================ ImpastoScriptContext ================================ */

pub(super) unsafe extern "C" fn napi_create_script_context(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [runtime_val, cfg_obj, callbacks_obj] = get_args::<3>(env, info);
    let handle = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(rt) = read_i64(env, runtime_val).and_then(runtime_handle) else {
            return 0;
        };
        let script = prop_str(env, cfg_obj, c"script");
        let launch_url = nonempty_url(prop_str(env, cfg_obj, c"launchUrl").as_deref());
        let group_id = prop_i64(env, cfg_obj, c"sharedStateGroup");
        let shared_state = state_group_handle(group_id).map(|g| g.group.clone());
        match create_script_context(env, &rt, callbacks_obj, script, launch_url, shared_state) {
            Ok(h) => h,
            Err(err) => {
                sys::early_log(&err);
                0
            }
        }
    }))
    .unwrap_or(0);
    bigint_val(env, handle)
}

pub(super) unsafe extern "C" fn napi_prepare_script_context(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(scr) = read_i64(env, handle_val).and_then(script_handle) {
        let receiver = Arc::clone(&scr.receiver);
        scr.script.prepare(Box::new(move |result| {
            receiver.script_ready(result);
        }));
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_run_script_gc(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(scr) = read_i64(env, handle_val).and_then(script_handle) {
        scr.script.run_gc();
    }
    undef(env)
}

pub(super) unsafe extern "C" fn napi_script_state(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    let state = read_i64(env, handle_val)
        .and_then(script_handle)
        .map_or(6, |scr| match scr.script.state() {
            ScriptState::Created => 0,
            ScriptState::Preparing => 1,
            ScriptState::Ready => 2,
            ScriptState::Attached => 3,
            ScriptState::Detached => 4,
            ScriptState::Failed => 5,
            ScriptState::Disposed => 6,
        });
    i32_val(env, state)
}

pub(super) unsafe extern "C" fn napi_close_script_context(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(handle) = read_i64(env, handle_val) {
        let _ = std::panic::catch_unwind(|| close_script_context(handle));
    }
    undef(env)
}

fn read_bytes(env: sys::napi_env, value: sys::napi_value) -> Option<Vec<u8>> {
    let mut is_ab = false;
    // SAFETY: `value` is a valid JS handle.
    if unsafe { sys::napi_is_arraybuffer(env, value, &mut is_ab) } == sys::NAPI_OK && is_ab {
        let mut data: *mut c_void = std::ptr::null_mut();
        let mut len = 0usize;
        // SAFETY: `value` is an ArrayBuffer.
        if unsafe { sys::napi_get_arraybuffer_info(env, value, &mut data, &mut len) }
            == sys::NAPI_OK
            && !data.is_null()
        {
            // SAFETY: `data` points to `len` readable bytes for this callback.
            return Some(unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) }.to_vec());
        }
    }
    let mut is_ta = false;
    // SAFETY: `value` is a valid JS handle.
    if unsafe { sys::napi_is_typedarray(env, value, &mut is_ta) } == sys::NAPI_OK && is_ta {
        let mut ty = 0;
        let mut len = 0usize;
        let mut data: *mut c_void = std::ptr::null_mut();
        let mut ab = std::ptr::null_mut();
        let mut offset = 0usize;
        // SAFETY: `value` is a TypedArray (e.g. Uint8Array).
        if unsafe {
            sys::napi_get_typedarray_info(
                env,
                value,
                &mut ty,
                &mut len,
                &mut data,
                &mut ab,
                &mut offset,
            )
        } == sys::NAPI_OK
            && !data.is_null()
        {
            // SAFETY: `data` points to `len` readable bytes (for Uint8Array/Int8Array).
            return Some(unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) }.to_vec());
        }
    }
    None
}

#[cfg(debug_assertions)]
pub(super) unsafe extern "C" fn napi_prepare_development(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [token_val, caches_val, verbose_val] = get_args::<3>(env, info);
    let ok = match (read_string(env, token_val), read_string(env, caches_val)) {
        (Some(token), Some(caches)) => crate::dev_channel::prepare(
            token,
            std::path::Path::new(&caches),
            crate::dev_channel::Logging {
                terminal: false,
                verbose: read_bool(env, verbose_val).unwrap_or(false),
            },
        )
        .is_ok(),
        _ => false,
    };
    bool_val(env, ok)
}

#[cfg(debug_assertions)]
pub(super) unsafe extern "C" fn napi_start_development(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, package_val] = get_args::<2>(env, info);
    let port = match (
        read_i64(env, handle_val).and_then(surface_handle),
        crate::dev_channel::current(),
        read_string(env, package_val),
    ) {
        (Some(surf), Some(dev), Some(package)) => {
            let mut slot = surf
                .development
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.take();
            match crate::dev_channel::Server::listen_tcp(Arc::clone(dev), surf.poster(), package, 0)
            {
                Ok((server, port)) => {
                    *slot = Some(server);
                    i32::from(port)
                }
                Err(_) => 0,
            }
        }
        _ => 0,
    };
    i32_val(env, port)
}

#[cfg(debug_assertions)]
pub(super) unsafe extern "C" fn napi_stop_development(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(surf) = read_i64(env, handle_val).and_then(surface_handle) {
        surf.development
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
    undef(env)
}

#[cfg(debug_assertions)]
pub(super) unsafe extern "C" fn napi_development_file(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, rev_val] = get_args::<2>(env, info);
    if let (Some(surf), Some(rev), Some(dev)) = (
        read_i64(env, handle_val).and_then(surface_handle),
        read_i64(env, rev_val).and_then(|v| u64::try_from(v).ok()),
        crate::dev_channel::current(),
    ) && let Some(files) = &surf.bridge.document_dir
    {
        dev.serve_file(surf.poster(), files.join("impasto-debug"), rev);
    }
    undef(env)
}

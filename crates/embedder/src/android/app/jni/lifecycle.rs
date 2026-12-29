//! 4-object Android JNI lifecycle entrypoints (`ImpastoRuntime`, `SharedStateGroup`,
//! `ImpastoWindow`, `ImpastoSurface` attach/detach/evict/state, `ImpastoScriptContext`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use jni::EnvUnowned;
use jni::objects::{JObject, JString, JValue};
use jni::sys::{jboolean, jint, jlong};

use crate::android::surface::Renderer;
use crate::ffi_handles::arc_into_i64;
use crate::{
    AttachScriptOptions, BootError, MemoryPressureLevel, PlatformCommand, PowerSource, ScriptState,
    SnapshotTierKind, WindowLifecycle,
};

use super::{asset_manager, early_log, java_string, jni_guard, with_env};
use crate::android::app::{
    AndroidScriptObj, AndroidSharedStateGroupObj, RuntimeRequest, ScriptRequest, SurfaceRequest,
    Ui, WindowRequest, create_runtime, create_script, create_surface, create_window,
    destroy_surface, runtime_handle, script_handle, state_group_handle, surface_handle,
    take_runtime_handle, take_script_handle, take_state_group_handle, take_surface_handle,
    take_window_handle, window_handle,
};

fn settings_from(
    locale: String,
    text_scale: f32,
    dark: bool,
    reduce_motion: bool,
    bold_text: bool,
    high_contrast: bool,
) -> crate::types::PlatformSettings {
    crate::types::PlatformSettings {
        locale,
        text_scale: if text_scale.is_finite() && text_scale > 0.0 {
            text_scale
        } else {
            1.0
        },
        brightness: if dark {
            crate::types::Brightness::Dark
        } else {
            crate::types::Brightness::Light
        },
        reduce_motion,
        reduce_transparency: false,
        bold_text,
        high_contrast,
    }
}

/* ================================ ImpastoRuntime ================================ */

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeCreateRuntime<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    callback: JObject<'local>,
    assets: JObject<'local>,
    document_dir: JString<'local>,
    cache_dir: JString<'local>,
    downloads_dir: JString<'local>,
    renderer: JString<'local>,
    execution_policy: jint,
    max_lanes: jint,
    eviction_policy: jint,
    max_background_contexts: jint,
) -> jlong {
    with_env(&mut env, |env| {
        let renderer = match java_string(env, &renderer)?.as_deref() {
            None | Some("auto") => Renderer::Auto,
            Some("vulkan") => Renderer::Vulkan,
            Some("gles") => Renderer::Gles,
            Some(other) => {
                early_log(&format!("unknown Android renderer {other}"));
                return Ok(0);
            }
        };
        let assets = match asset_manager(env, &assets) {
            Ok(assets) => assets,
            Err(message) => {
                early_log(&message);
                return Ok(0);
            }
        };
        let document_dir = java_string(env, &document_dir)?.filter(|s| !s.is_empty());
        let cache_dir = java_string(env, &cache_dir)?
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let downloads_dir = java_string(env, &downloads_dir)?
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let callback = env.new_global_ref(&callback)?;
        let req = RuntimeRequest {
            callback,
            assets,
            document_dir,
            cache_dir,
            downloads_dir,
            renderer,
            execution_policy,
            max_lanes,
            eviction_policy,
            max_background_contexts,
        };
        match create_runtime(env, req) {
            Ok(handle) => Ok(handle),
            Err(message) => {
                early_log(&message);
                Ok(0)
            }
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeRuntimeTrimMemory(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    runtime: jlong,
    level: jint,
) {
    jni_guard(|| {
        if let Some(rt) = runtime_handle(runtime) {
            let pressure = match level {
                0 => MemoryPressureLevel::Moderate,
                1 => MemoryPressureLevel::Background,
                _ => MemoryPressureLevel::Critical,
            };
            rt.runtime.trim_memory(pressure);
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeRuntimeOpenUrl<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    runtime: jlong,
    url: JString<'local>,
) -> jboolean {
    with_env(&mut env, |env| {
        let Some(rt) = runtime_handle(runtime) else {
            return Ok(false);
        };
        let Some(url) = crate::android::nonempty_url(java_string(env, &url)?.as_deref()) else {
            return Ok(false);
        };
        Ok(rt.runtime.open_url(&url))
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeRuntimePlatformPending(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    runtime: jlong,
    request: jlong,
) -> jboolean {
    jni_guard(|| {
        runtime_handle(runtime)
            .is_some_and(|rt| u64::try_from(request).is_ok_and(|id| rt.native_channel.contains(id)))
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeRuntimePlatformResult<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    runtime: jlong,
    request: jlong,
    payload: JString<'local>,
    error: JString<'local>,
) -> jboolean {
    with_env(&mut env, |env| {
        let (Some(rt), Ok(id)) = (runtime_handle(runtime), u64::try_from(request)) else {
            return Ok(false);
        };
        let result = if let Some(error) = java_string(env, &error)? {
            Err(crate::plugin::os::ChannelError::Platform(error))
        } else {
            Ok(java_string(env, &payload)?)
        };
        Ok(rt.native_channel.complete(id, result))
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeRuntimePlatformEvent<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    runtime: jlong,
    topic: JString<'local>,
    payload: JString<'local>,
) -> jboolean {
    with_env(&mut env, |env| {
        let Some(rt) = runtime_handle(runtime) else {
            return Ok(false);
        };
        let (Some(topic), Some(payload)) = (java_string(env, &topic)?, java_string(env, &payload)?)
        else {
            return Ok(false);
        };
        Ok(rt.native_events.emit(&topic, &payload))
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeCloseRuntime(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    runtime: jlong,
) {
    jni_guard(|| {
        if let Some(rt) = take_runtime_handle(runtime) {
            rt.native_events.close();
            rt.native_channel.close();
            rt.callback.lock().unwrap_or_else(|e| e.into_inner()).take();
            let _ = rt.runtime.close_and_join();
        }
    })
}

/* ================================ SharedStateGroup ================================ */

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeCreateSharedStateGroup(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    runtime: jlong,
) -> jlong {
    jni_guard(|| {
        let Some(rt) = runtime_handle(runtime) else {
            return 0;
        };
        arc_into_i64(Arc::new(AndroidSharedStateGroupObj {
            group: rt.runtime.create_shared_state_group(),
        }))
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeCloseSharedStateGroup(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    group: jlong,
) {
    jni_guard(|| {
        let _ = take_state_group_handle(group);
    })
}

/* ================================ ImpastoWindow ================================ */

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeCreateWindow<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    runtime: jlong,
    callback: JObject<'local>,
    locale: JString<'local>,
    text_scale: f32,
    dark: jboolean,
    reduce_motion: jboolean,
    bold_text: jboolean,
    high_contrast: jboolean,
) -> jlong {
    with_env(&mut env, |env| {
        let Some(rt) = runtime_handle(runtime) else {
            return Ok(0);
        };
        let locale = java_string(env, &locale)?.unwrap_or_default();
        let callback = env.new_global_ref(&callback)?;
        let req = WindowRequest {
            callback,
            settings: settings_from(
                locale,
                text_scale,
                dark,
                reduce_motion,
                bold_text,
                high_contrast,
            ),
        };
        match create_window(&rt, req) {
            Ok(handle) => Ok(handle),
            Err(message) => {
                early_log(&message);
                Ok(0)
            }
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowAttachCallback<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    window: jlong,
    callback: JObject<'local>,
) -> jboolean {
    with_env(&mut env, |env| {
        let Some(win) = window_handle(window) else {
            return Ok(false);
        };
        let cb = Arc::new(env.new_global_ref(&callback)?);
        {
            let mut slot = win.callback.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some(Arc::clone(&cb));
        }
        let enabled = win.back_enabled.load(std::sync::atomic::Ordering::Acquire);
        env.call_method(
            cb.as_obj(),
            jni::jni_str!("setBackEnabled"),
            jni::jni_sig!("(Z)V"),
            &[JValue::Bool(enabled)],
        )?;
        Ok(true)
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowReleaseCallback(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    window: jlong,
    keep_plugin_state: jboolean,
) {
    jni_guard(|| {
        let Some(win) = window_handle(window) else {
            return;
        };
        if !keep_plugin_state {
            win.native_events.detach_window();
            win.native_channel.cancel_pending();
        }
        win.callback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        win.window.set_focus(false);
        win.window.set_lifecycle(WindowLifecycle::Hidden);
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowLifecycle(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    window: jlong,
    state: jint,
) {
    jni_guard(|| {
        let Some(win) = window_handle(window) else {
            return;
        };
        let lifecycle = match state {
            1 => WindowLifecycle::Resumed,
            2 => WindowLifecycle::Inactive,
            0 | 3 | 4 => WindowLifecycle::Hidden,
            _ => return,
        };
        win.window.set_lifecycle(lifecycle);
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowFocus(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    window: jlong,
    focused: jboolean,
) {
    jni_guard(|| {
        if let Some(win) = window_handle(window) {
            win.window.set_focus(focused);
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowSettings<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    window: jlong,
    locale: JString<'local>,
    text_scale: f32,
    dark: jboolean,
    reduce_motion: jboolean,
    bold_text: jboolean,
    high_contrast: jboolean,
) {
    with_env(&mut env, |env| {
        let Some(win) = window_handle(window) else {
            return Ok(());
        };
        let locale = java_string(env, &locale)?.unwrap_or_default();
        win.window.update_settings(settings_from(
            locale,
            text_scale,
            dark,
            reduce_motion,
            bold_text,
            high_contrast,
        ));
        Ok(())
    });
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowPowerSource(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    window: jlong,
    external_power: jboolean,
) {
    jni_guard(|| {
        if let Some(win) = window_handle(window) {
            win.window.update_power_source(if external_power {
                PowerSource::External
            } else {
                PowerSource::Battery
            });
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowOpenUrl<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    window: jlong,
    url: JString<'local>,
) {
    with_env(&mut env, |env| {
        let Some(win) = window_handle(window) else {
            return Ok(());
        };
        if let Some(url) = crate::android::nonempty_url(java_string(env, &url)?.as_deref()) {
            win.window.open_url(&url);
        }
        Ok(())
    });
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowPlatformPending(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    window: jlong,
    request: jlong,
) -> jboolean {
    jni_guard(|| {
        window_handle(window).is_some_and(|win| {
            u64::try_from(request).is_ok_and(|id| win.native_channel.contains(id))
        })
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowPlatformResult<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    window: jlong,
    request: jlong,
    payload: JString<'local>,
    error: JString<'local>,
) -> jboolean {
    with_env(&mut env, |env| {
        let (Some(win), Ok(id)) = (window_handle(window), u64::try_from(request)) else {
            return Ok(false);
        };
        let result = if let Some(error) = java_string(env, &error)? {
            Err(crate::plugin::os::ChannelError::Platform(error))
        } else {
            Ok(java_string(env, &payload)?)
        };
        Ok(win.native_channel.complete(id, result))
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowPlatformEvent<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    window: jlong,
    topic: JString<'local>,
    payload: JString<'local>,
) -> jboolean {
    with_env(&mut env, |env| {
        let Some(win) = window_handle(window) else {
            return Ok(false);
        };
        let (Some(topic), Some(payload)) = (java_string(env, &topic)?, java_string(env, &payload)?)
        else {
            return Ok(false);
        };
        Ok(win.native_events.emit(&topic, &payload))
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeCloseWindow(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    window: jlong,
) {
    jni_guard(|| {
        if let Some(win) = take_window_handle(window) {
            win.native_events.close();
            win.native_channel.close();
            win.callback
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            win.window.close();
        }
    })
}

/* ================================ ImpastoSurface ================================ */

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeCreateSurface<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    window: jlong,
    view: JObject<'local>,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    density: f32,
    backdrop_argb: jint,
    shared_state_group: jlong,
    restored_state: JString<'local>,
) -> jlong {
    with_env(&mut env, |env| {
        let Some(win) = window_handle(window) else {
            return Ok(0);
        };
        let view = if view.is_null() {
            None
        } else {
            Some(env.new_global_ref(&view)?)
        };
        let shared_state = state_group_handle(shared_state_group).map(|g| g.group.clone());
        let restored_state = java_string(env, &restored_state)?.filter(|s| !s.is_empty());
        let req = SurfaceRequest {
            view,
            bounds: crate::types::Rect {
                x,
                y,
                w: width.max(0.0),
                h: height.max(0.0),
            },
            density,
            backdrop_argb: backdrop_argb as u32,
            shared_state,
            restored_state,
        };
        match create_surface(&win, req) {
            Ok(handle) => Ok(handle),
            Err(message) => {
                early_log(&message);
                Ok(0)
            }
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceAttachView<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    surface: jlong,
    view: JObject<'local>,
) -> jboolean {
    with_env(&mut env, |env| {
        let Some(surf) = surface_handle(surface) else {
            return Ok(false);
        };
        let global = if view.is_null() {
            None
        } else {
            Some(Arc::new(env.new_global_ref(&view)?))
        };
        *surf.bridge.view.lock().unwrap_or_else(|e| e.into_inner()) = global;
        Ok(true)
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceDetachView(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
) {
    jni_guard(|| {
        let Some(surf) = surface_handle(surface) else {
            return;
        };
        surf.bridge
            .view
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        surf.surface.post_command(PlatformCommand::ImeDismissed);
        surf.surface
            .post_command(PlatformCommand::SemanticsEnabled(false));
        surf.surface
            .post_command(PlatformCommand::AutofillEnabled(false));
        destroy_surface(&surf);
        surf.ui(|ui| {
            *ui = Ui::new();
        });
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceAttachScript(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
    script: jlong,
    restore_from_surface_state: jboolean,
) -> jlong {
    jni_guard(|| {
        let (Some(surf), Some(scr)) = (surface_handle(surface), script_handle(script)) else {
            return 0;
        };
        surf.surface
            .attach_script(
                Arc::clone(&scr.script),
                AttachScriptOptions {
                    restore_from_surface_state,
                },
            )
            .map_or(0, |generation| generation.0 as jlong)
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceDetachScript(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
    keep_snapshot: jboolean,
) -> jlong {
    jni_guard(|| {
        let Some(surf) = surface_handle(surface) else {
            return 0;
        };
        match surf.surface.detach_script(keep_snapshot) {
            Some(script) => arc_into_i64(Arc::new(AndroidScriptObj {
                script,
                vm: surf.bridge.vm.clone(),
                callback: Arc::new(Mutex::new(None)),
            })),
            None => 0,
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceEvictScript(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
    keep_snapshot: jboolean,
) -> jlong {
    jni_guard(|| {
        let Some(surf) = surface_handle(surface) else {
            return 0;
        };
        surf.surface
            .evict_script(keep_snapshot)
            .revoked_generation
            .0 as jlong
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceExportState<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    surface: jlong,
) -> JString<'local> {
    with_env(&mut env, |env| {
        surface_handle(surface)
            .and_then(|surf| surf.surface.export_state())
            .map_or_else(|| Ok(JString::null()), |state| env.new_string(state))
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceImportState<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    surface: jlong,
    snapshot: JString<'local>,
) {
    with_env(&mut env, |env| {
        if let Some(surf) = surface_handle(surface) {
            let text = java_string(env, &snapshot)?;
            surf.surface.import_state(text.as_deref());
        }
        Ok(())
    });
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceSnapshotTier(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
) -> jint {
    jni_guard(|| {
        let Some(surf) = surface_handle(surface) else {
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

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceRequestFocus(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
) {
    jni_guard(|| {
        if let Some(surf) = surface_handle(surface) {
            surf.surface.request_focus();
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceInvalidate(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
) {
    jni_guard(|| {
        if let Some(surf) = surface_handle(surface) {
            surf.surface.post_command(PlatformCommand::Invalidate);
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeCloseSurface(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
) {
    jni_guard(|| {
        if let Some(surf) = take_surface_handle(surface) {
            destroy_surface(&surf);
            surf.bridge
                .view
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            surf.surface.close();
        }
    })
}

/* ================================ ImpastoScriptContext ================================ */

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeCreateScriptContext<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    runtime: jlong,
    callback: JObject<'local>,
    script: JString<'local>,
    launch_url: JString<'local>,
    shared_state_group: jlong,
) -> jlong {
    with_env(&mut env, |env| {
        let Some(rt) = runtime_handle(runtime) else {
            return Ok(0);
        };
        let script = java_string(env, &script)?;
        let launch_url = crate::android::nonempty_url(java_string(env, &launch_url)?.as_deref());
        let shared_state = state_group_handle(shared_state_group).map(|g| g.group.clone());
        let callback = env.new_global_ref(&callback)?;
        let req = ScriptRequest {
            callback,
            script,
            launch_url,
            shared_state,
        };
        match create_script(&rt, req) {
            Ok(handle) => Ok(handle),
            Err(message) => {
                early_log(&message);
                Ok(0)
            }
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativePrepareScriptContext(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    script: jlong,
) {
    jni_guard(|| {
        let Some(scr) = script_handle(script) else {
            return;
        };
        let vm = scr.vm.clone();
        let callback = Arc::clone(&scr.callback);
        scr.script.prepare(Box::new(move |result| {
            if let Err(BootError::Cancelled) = result {
                return;
            }
            let status = match result {
                Ok(()) => 0,
                Err(error) => {
                    early_log(&error.to_string());
                    i32::from(error.code())
                }
            };
            let target = callback.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(target) = target {
                let _: jni::errors::Result<()> = vm.attach_current_thread(|env| {
                    env.call_method(
                        target.as_obj(),
                        jni::jni_str!("onScriptReady"),
                        jni::jni_sig!("(I)V"),
                        &[JValue::Int(status)],
                    )?;
                    Ok(())
                });
            }
        }));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeRunScriptGc(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    script: jlong,
) {
    jni_guard(|| {
        if let Some(scr) = script_handle(script) {
            scr.script.run_gc();
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeScriptState(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    script: jlong,
) -> jint {
    jni_guard(|| {
        let Some(scr) = script_handle(script) else {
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

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeCloseScriptContext(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    script: jlong,
) {
    jni_guard(|| {
        if let Some(scr) = take_script_handle(script) {
            scr.callback
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            scr.script.close();
        }
    })
}

//! N-API module entrypoints for the HarmonyOS NEXT 4-object ArkTS runtime bridge.

mod surface;
use surface::*;

use std::ffi::{CStr, c_void};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::ffi_handles::arc_into_i64;
use crate::types::{
    BackGesture, Brightness, DisplayFeature, DisplayFeatureKind, FoldPosture, InputEvent,
    PlatformSettings, Rect, WindowDisplay,
};
use crate::{
    AttachScriptOptions, MemoryPressureLevel, PlatformCommand, PowerSource, ScriptState,
    SnapshotTierKind, WindowLifecycle,
};

use super::assets::OhosAssets;
use super::bridge::OhosCallbackReceiver;
use super::host::{
    OhosHardwareFrame, OhosScriptObj, RuntimeConfig, Viewport, attach_surface_holder,
    bind_xcomponent_arc, close_runtime, close_script_context, close_shared_state_group,
    close_surface, close_window, create_runtime, create_script_context, create_shared_state_group,
    create_surface, create_window, publish_metrics, register_xcomponent, runtime_handle,
    script_handle, set_window_keep_screen_on, set_window_system_bars, state_group_handle,
    surface_handle, window_handle,
};
use super::main_runner::init_main_dispatcher;
use super::nonempty_url;
use super::surface::Renderer;
use super::sys;
use super::vsync::{OhosClockMode, OhosVsyncConfig};

/// Register the OHOS N-API module with `libace_napi.z.so` (idempotent per process).
pub fn register_module(modname: &'static CStr) {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| {
        let module = Box::leak(Box::new(sys::napi_module {
            nm_version: sys::NAPI_MODULE_VERSION,
            nm_flags: 0,
            nm_filename: c"impasto_ohos".as_ptr(),
            nm_register_func: init_module,
            nm_modname: modname.as_ptr(),
            nm_priv: std::ptr::null_mut(),
            reserved: [std::ptr::null_mut(); 4],
        }));
        // SAFETY: `module` is leaked for `'static` lifetime as required by `napi_module_register`.
        unsafe {
            sys::napi_module_register(module);
        }
    });
}

/// Initialize the N-API exports object and capture any attached `OH_NativeXComponent`.
///
/// # Safety
/// `env` and `exports` must be valid N-API handles passed by ArkTS module loading.
pub unsafe extern "C" fn init_module(
    env: sys::napi_env,
    exports: sys::napi_value,
) -> sys::napi_value {
    if env.is_null() || exports.is_null() {
        return exports;
    }

    // Capture the `OH_NativeXComponent*` injected when loaded by `<XComponent libraryname="impasto">`.
    let mut xc_obj: sys::napi_value = std::ptr::null_mut();
    // SAFETY: `env` and `exports` are live on the main thread.
    if unsafe {
        sys::napi_get_named_property(
            env,
            exports,
            c"__NATIVE_XCOMPONENT_OBJ__".as_ptr(),
            &mut xc_obj,
        )
    } == sys::NAPI_OK
        && !xc_obj.is_null()
    {
        let mut native_xc: *mut c_void = std::ptr::null_mut();
        // SAFETY: `xc_obj` is the ArkUI XComponent wrapper object.
        if unsafe { sys::napi_unwrap(env, xc_obj, &mut native_xc) } == sys::NAPI_OK
            && !native_xc.is_null()
        {
            register_xcomponent(native_xc.cast());
        }
    }

    let props = [
        // Runtime
        prop(c"createRuntime", napi_create_runtime),
        prop(c"runtimeTrimMemory", napi_runtime_trim_memory),
        prop(c"runtimeOpenUrl", napi_runtime_open_url),
        prop(c"runtimePlatformPending", napi_runtime_platform_pending),
        prop(c"runtimePlatformResult", napi_runtime_platform_result),
        prop(c"runtimePlatformEvent", napi_runtime_platform_event),
        prop(c"closeRuntime", napi_close_runtime),
        // SharedStateGroup
        prop(c"createSharedStateGroup", napi_create_shared_state_group),
        prop(c"closeSharedStateGroup", napi_close_shared_state_group),
        // Window
        prop(c"createWindow", napi_create_window),
        prop(c"windowLifecycle", napi_window_lifecycle),
        prop(c"windowFocus", napi_window_focus),
        prop(c"windowSettings", napi_window_settings),
        prop(c"windowDisplay", napi_window_display),
        prop(c"windowPowerSource", napi_window_power_source),
        prop(c"windowOpenUrl", napi_window_open_url),
        prop(c"windowBack", napi_window_back),
        prop(c"windowBackGesture", napi_window_back_gesture),
        prop(c"windowSystemBars", napi_window_system_bars),
        prop(c"windowKeepScreenOn", napi_window_keep_screen_on),
        prop(c"windowPlatformPending", napi_window_platform_pending),
        prop(c"windowPlatformResult", napi_window_platform_result),
        prop(c"windowPlatformEvent", napi_window_platform_event),
        prop(c"closeWindow", napi_close_window),
        // Surface
        prop(c"createSurface", napi_create_surface),
        prop(c"surfaceAttachXComponent", napi_surface_attach_xcomponent),
        prop(
            c"surfaceAttachSurfaceHolder",
            napi_surface_attach_surface_holder,
        ),
        prop(c"surfaceUpdateMetrics", napi_surface_update_metrics),
        prop(c"surfaceAttachScript", napi_surface_attach_script),
        prop(c"surfaceDetachScript", napi_surface_detach_script),
        prop(c"surfaceEvictScript", napi_surface_evict_script),
        prop(c"surfaceExportState", napi_surface_export_state),
        prop(c"surfaceImportState", napi_surface_import_state),
        prop(c"surfaceSnapshotTier", napi_surface_snapshot_tier),
        prop(c"surfaceRequestFocus", napi_surface_request_focus),
        prop(c"surfaceInvalidate", napi_surface_invalidate),
        prop(
            c"surfaceRegisterPlatformViewNode",
            napi_surface_register_platform_view_node,
        ),
        prop(
            c"surfaceUnregisterPlatformViewNode",
            napi_surface_unregister_platform_view_node,
        ),
        prop(c"surfaceBack", napi_surface_back),
        prop(c"surfaceBackGesture", napi_surface_back_gesture),
        prop(
            c"surfaceSupportsHardwareTextures",
            napi_surface_supports_hardware_textures,
        ),
        prop(
            c"surfacePublishExternalTexture",
            napi_surface_publish_external_texture,
        ),
        prop(
            c"surfacePublishHardwareTexture",
            napi_surface_publish_hardware_texture,
        ),
        prop(c"surfaceTextureGeometry", napi_surface_texture_geometry),
        prop(c"surfaceTextureRejected", napi_surface_texture_rejected),
        prop(c"surfaceSemanticsEnabled", napi_surface_semantics_enabled),
        prop(c"surfaceContextAction", napi_surface_context_action),
        prop(c"closeSurface", napi_close_surface),
        // ScriptContext
        prop(c"createScriptContext", napi_create_script_context),
        prop(c"prepareScriptContext", napi_prepare_script_context),
        prop(c"runScriptGc", napi_run_script_gc),
        prop(c"scriptState", napi_script_state),
        prop(c"closeScriptContext", napi_close_script_context),
        // Development
        #[cfg(debug_assertions)]
        prop(c"prepareDevelopment", napi_prepare_development),
        #[cfg(debug_assertions)]
        prop(c"startDevelopment", napi_start_development),
        #[cfg(debug_assertions)]
        prop(c"stopDevelopment", napi_stop_development),
        #[cfg(debug_assertions)]
        prop(c"developmentFile", napi_development_file),
    ];
    // SAFETY: `props` lives through the synchronous `napi_define_properties` call.
    let _ = unsafe { sys::napi_define_properties(env, exports, props.len(), props.as_ptr()) };
    exports
}

const fn prop(name: &'static CStr, method: sys::napi_callback) -> sys::napi_property_descriptor {
    sys::napi_property_descriptor {
        utf8name: name.as_ptr(),
        name: std::ptr::null_mut(),
        method: Some(method),
        getter: None,
        setter: None,
        value: std::ptr::null_mut(),
        attributes: sys::NAPI_DEFAULT,
        data: std::ptr::null_mut(),
    }
}

// ---- N-API conversion helpers ----

fn get_args<const N: usize>(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> [sys::napi_value; N] {
    let mut argc = N;
    let mut argv = [std::ptr::null_mut(); N];
    // SAFETY: `argv` has capacity `N` and `info` is the active callback info.
    let _ = unsafe {
        sys::napi_get_cb_info(
            env,
            info,
            &mut argc,
            argv.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    argv
}

fn undef(env: sys::napi_env) -> sys::napi_value {
    let mut out = std::ptr::null_mut();
    // SAFETY: `env` is active.
    let _ = unsafe { sys::napi_get_undefined(env, &mut out) };
    out
}

fn null_val(env: sys::napi_env) -> sys::napi_value {
    let mut out = std::ptr::null_mut();
    // SAFETY: `env` is active.
    let _ = unsafe { sys::napi_get_null(env, &mut out) };
    out
}

fn bool_val(env: sys::napi_env, value: bool) -> sys::napi_value {
    let mut out = std::ptr::null_mut();
    // SAFETY: `env` is active.
    let _ = unsafe { sys::napi_get_boolean(env, value, &mut out) };
    out
}

fn i32_val(env: sys::napi_env, value: i32) -> sys::napi_value {
    let mut out = std::ptr::null_mut();
    // SAFETY: `env` is active.
    let _ = unsafe { sys::napi_create_int32(env, value, &mut out) };
    out
}

fn bigint_val(env: sys::napi_env, value: i64) -> sys::napi_value {
    let mut out = std::ptr::null_mut();
    // SAFETY: `env` is active.
    let _ = unsafe { sys::napi_create_bigint_int64(env, value, &mut out) };
    out
}

fn string_val(env: sys::napi_env, text: &str) -> sys::napi_value {
    let mut out = std::ptr::null_mut();
    let bytes = text.as_bytes();
    // SAFETY: `bytes` is valid UTF-8.
    let _ =
        unsafe { sys::napi_create_string_utf8(env, bytes.as_ptr().cast(), bytes.len(), &mut out) };
    out
}

fn read_i64(env: sys::napi_env, value: sys::napi_value) -> Option<i64> {
    if value.is_null() {
        return None;
    }
    let mut ty: sys::napi_valuetype = sys::NAPI_UNDEFINED;
    // SAFETY: `env` and `value` are valid in this callback.
    if unsafe { sys::napi_typeof(env, value, &mut ty) } != sys::NAPI_OK {
        return None;
    }
    match ty {
        sys::NAPI_BIGINT => {
            let mut out = 0i64;
            let mut lossless = false;
            // SAFETY: `value` is a bigint.
            if unsafe { sys::napi_get_value_bigint_int64(env, value, &mut out, &mut lossless) }
                == sys::NAPI_OK
            {
                Some(out)
            } else {
                None
            }
        }
        sys::NAPI_NUMBER => {
            let mut out = 0i64;
            // SAFETY: `value` is a number.
            if unsafe { sys::napi_get_value_int64(env, value, &mut out) } == sys::NAPI_OK {
                Some(out)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn read_i32(env: sys::napi_env, value: sys::napi_value) -> Option<i32> {
    if value.is_null() {
        return None;
    }
    let mut out = 0i32;
    // SAFETY: `env` and `value` are live.
    (unsafe { sys::napi_get_value_int32(env, value, &mut out) } == sys::NAPI_OK).then_some(out)
}

fn read_f32(env: sys::napi_env, value: sys::napi_value) -> Option<f32> {
    if value.is_null() {
        return None;
    }
    let mut out = 0.0f64;
    // SAFETY: `env` and `value` are live.
    let ok = unsafe { sys::napi_get_value_double(env, value, &mut out) } == sys::NAPI_OK;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "JS numbers are f64 and viewport/layout parameters are f32"
    )]
    let value = out as f32;
    ok.then_some(value)
}

fn read_bool(env: sys::napi_env, value: sys::napi_value) -> Option<bool> {
    if value.is_null() {
        return None;
    }
    let mut out = false;
    // SAFETY: `env` and `value` are live.
    (unsafe { sys::napi_get_value_bool(env, value, &mut out) } == sys::NAPI_OK).then_some(out)
}

fn read_string(env: sys::napi_env, value: sys::napi_value) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let mut ty: sys::napi_valuetype = sys::NAPI_UNDEFINED;
    // SAFETY: `env` and `value` are live.
    if unsafe { sys::napi_typeof(env, value, &mut ty) } != sys::NAPI_OK || ty != sys::NAPI_STRING {
        return None;
    }
    let mut len = 0usize;
    // SAFETY: querying UTF-8 byte length with null buffer.
    if unsafe { sys::napi_get_value_string_utf8(env, value, std::ptr::null_mut(), 0, &mut len) }
        != sys::NAPI_OK
    {
        return None;
    }
    let mut buf = vec![0u8; len + 1];
    let mut copied = 0usize;
    // SAFETY: `buf` has capacity `len + 1`.
    if unsafe {
        sys::napi_get_value_string_utf8(env, value, buf.as_mut_ptr().cast(), buf.len(), &mut copied)
    } != sys::NAPI_OK
    {
        return None;
    }
    buf.truncate(copied);
    String::from_utf8(buf).ok()
}

fn read_prop(env: sys::napi_env, obj: sys::napi_value, key: &CStr) -> Option<sys::napi_value> {
    if obj.is_null() {
        return None;
    }
    let mut has = false;
    // SAFETY: `obj` is a JS object and `key` is NUL-terminated.
    if unsafe { sys::napi_has_named_property(env, obj, key.as_ptr(), &mut has) } != sys::NAPI_OK
        || !has
    {
        return None;
    }
    let mut val = std::ptr::null_mut();
    // SAFETY: property exists on `obj`.
    (unsafe { sys::napi_get_named_property(env, obj, key.as_ptr(), &mut val) } == sys::NAPI_OK
        && !val.is_null())
    .then_some(val)
}

fn prop_str(env: sys::napi_env, obj: sys::napi_value, key: &CStr) -> Option<String> {
    read_prop(env, obj, key).and_then(|v| read_string(env, v))
}

fn prop_i32(env: sys::napi_env, obj: sys::napi_value, key: &CStr) -> i32 {
    read_prop(env, obj, key)
        .and_then(|v| read_i32(env, v))
        .unwrap_or(0)
}

fn prop_i64(env: sys::napi_env, obj: sys::napi_value, key: &CStr) -> i64 {
    read_prop(env, obj, key)
        .and_then(|v| read_i64(env, v))
        .unwrap_or(0)
}

fn prop_f32(env: sys::napi_env, obj: sys::napi_value, key: &CStr, fallback: f32) -> f32 {
    read_prop(env, obj, key)
        .and_then(|v| read_f32(env, v))
        .unwrap_or(fallback)
}

fn prop_bool(env: sys::napi_env, obj: sys::napi_value, key: &CStr) -> bool {
    read_prop(env, obj, key)
        .and_then(|v| read_bool(env, v))
        .unwrap_or(false)
}

fn prop_opt_bool(env: sys::napi_env, obj: sys::napi_value, key: &CStr) -> Option<bool> {
    read_prop(env, obj, key).and_then(|v| read_bool(env, v))
}

fn env_flag(name: &str) -> Option<bool> {
    let raw = std::env::var(name).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn read_vsync_config(env: sys::napi_env, obj: sys::napi_value) -> OhosVsyncConfig {
    let default = OhosVsyncConfig::default();
    let env_mode = std::env::var("IMPASTO_OHOS_VSYNC_MODE").ok();
    let cfg_mode = prop_str(env, obj, c"vsyncMode");
    let mode = OhosClockMode::parse(env_mode.as_deref().or(cfg_mode.as_deref()));
    let vote_xcomponent_rate = env_flag("IMPASTO_OHOS_XC_RATE_VOTE")
        .or_else(|| prop_opt_bool(env, obj, c"xcRateVote"))
        .unwrap_or(default.vote_xcomponent_rate);
    let dvsync = env_flag("IMPASTO_OHOS_DVSYNC")
        .or_else(|| prop_opt_bool(env, obj, c"dvsync"))
        .unwrap_or(default.dvsync);
    let prime_touch = env_flag("IMPASTO_OHOS_PRIME_TOUCH")
        .or_else(|| prop_opt_bool(env, obj, c"primeTouch"))
        .unwrap_or(default.prime_touch);
    OhosVsyncConfig {
        mode,
        vote_xcomponent_rate,
        dvsync,
        prime_touch,
    }
}

fn read_u32_array(env: sys::napi_env, obj: sys::napi_value, key: &CStr) -> Vec<u32> {
    let Some(arr) = read_prop(env, obj, key) else {
        return Vec::new();
    };
    let mut is_arr = false;
    // SAFETY: `arr` is a JS value on `env`.
    if unsafe { sys::napi_is_array(env, arr, &mut is_arr) } != sys::NAPI_OK || !is_arr {
        return Vec::new();
    }
    let mut len = 0u32;
    // SAFETY: `arr` is an array.
    if unsafe { sys::napi_get_array_length(env, arr, &mut len) } != sys::NAPI_OK {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(len.min(32) as usize);
    for i in 0..len.min(32) {
        let mut item = std::ptr::null_mut();
        // SAFETY: `i < len`.
        if unsafe { sys::napi_get_element(env, arr, i, &mut item) } == sys::NAPI_OK
            && let Some(v) = read_i32(env, item)
            && let Ok(rate) = u32::try_from(v)
        {
            out.push(rate);
        }
    }
    out
}

fn read_settings(env: sys::napi_env, obj: sys::napi_value) -> PlatformSettings {
    let locale = prop_str(env, obj, c"locale").unwrap_or_default();
    let text_scale = prop_f32(env, obj, c"textScale", 1.0);
    let dark = prop_bool(env, obj, c"dark");
    let reduce_motion = prop_bool(env, obj, c"reduceMotion");
    let bold_text = prop_bool(env, obj, c"boldText");
    let high_contrast = prop_bool(env, obj, c"highContrast");
    PlatformSettings {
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
    }
}

fn valid_texture_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

fn texture_geometry(bits: i32, aspect: f32) -> Option<crate::plugin::FrameGeometry> {
    let geometry = crate::plugin::FrameGeometry {
        transform: crate::plugin::SurfaceTransform::from_bits(u32::try_from(bits).ok()?)?,
        pixel_aspect_ratio: aspect,
    };
    geometry.is_valid().then_some(geometry)
}

/* ================================ ImpastoRuntime ================================ */

unsafe extern "C" fn napi_create_runtime(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [cfg_obj, callbacks_obj, res_mgr_obj] = get_args::<3>(env, info);
    let handle = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let assets = match OhosAssets::from_napi(env, res_mgr_obj) {
            Ok(assets) => assets,
            Err(err) => {
                sys::early_log(&err);
                return 0;
            }
        };
        let renderer = match prop_str(env, cfg_obj, c"renderer").as_deref() {
            None | Some("auto") => Renderer::Auto,
            Some("vulkan") => Renderer::Vulkan,
            Some("gles") => Renderer::Gles,
            Some(other) => {
                sys::early_log(&format!("unknown OHOS renderer {other}"));
                return 0;
            }
        };
        let config = RuntimeConfig {
            renderer,
            execution_policy: prop_i32(env, cfg_obj, c"executionPolicy"),
            max_lanes: prop_i32(env, cfg_obj, c"maxLanes"),
            eviction_policy: prop_i32(env, cfg_obj, c"evictionPolicy"),
            max_background_contexts: prop_i32(env, cfg_obj, c"maxBackgroundContexts"),
            document_dir: prop_str(env, cfg_obj, c"documentDir")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            cache_dir: prop_str(env, cfg_obj, c"cacheDir")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            downloads_dir: prop_str(env, cfg_obj, c"downloadsDir")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            vsync_config: read_vsync_config(env, cfg_obj),
            adaptive_direct_present: env_flag("IMPASTO_OHOS_ADAPTIVE_DIRECT")
                .or_else(|| prop_opt_bool(env, cfg_obj, c"adaptiveDirect"))
                .unwrap_or(true),
            incremental_present: env_flag("IMPASTO_OHOS_INCREMENTAL_PRESENT")
                .or_else(|| prop_opt_bool(env, cfg_obj, c"incrementalPresent"))
                .unwrap_or(true),
            image_dma: env_flag("IMPASTO_OHOS_IMAGE_DMA")
                .or_else(|| prop_opt_bool(env, cfg_obj, c"imageDma"))
                .unwrap_or(true),
            fps_reporter: env_flag("IMPASTO_FPS")
                .or_else(|| prop_opt_bool(env, cfg_obj, c"fpsReporter"))
                .unwrap_or(false),
            experimental_opengtx: env_flag("IMPASTO_OHOS_EXPERIMENTAL_OPENGTX")
                .or_else(|| prop_opt_bool(env, cfg_obj, c"experimentalOpenGtx"))
                .unwrap_or(false),
            experimental_little_core_affinity: env_flag(
                "IMPASTO_OHOS_EXPERIMENTAL_LITTLE_CORE_AFFINITY",
            )
            .or_else(|| prop_opt_bool(env, cfg_obj, c"experimentalLittleCoreAffinity"))
            .unwrap_or(false),
        };
        match create_runtime(env, callbacks_obj, assets, config) {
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

unsafe extern "C" fn napi_runtime_trim_memory(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, level_val] = get_args::<2>(env, info);
    if let Some(rt) = read_i64(env, handle_val).and_then(runtime_handle) {
        let level = match read_i32(env, level_val).unwrap_or(0) {
            0 => MemoryPressureLevel::Moderate,
            1 => MemoryPressureLevel::Background,
            _ => MemoryPressureLevel::Critical,
        };
        rt.runtime.trim_memory(level);
    }
    undef(env)
}

unsafe extern "C" fn napi_runtime_open_url(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, url_val] = get_args::<2>(env, info);
    let ok = match (
        read_i64(env, handle_val).and_then(runtime_handle),
        nonempty_url(read_string(env, url_val).as_deref()),
    ) {
        (Some(rt), Some(url)) => rt.runtime.open_url(&url),
        _ => false,
    };
    bool_val(env, ok)
}

unsafe extern "C" fn napi_runtime_platform_pending(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, req_val] = get_args::<2>(env, info);
    let pending = match (
        read_i64(env, handle_val).and_then(runtime_handle),
        read_i64(env, req_val),
    ) {
        (Some(rt), Some(req)) if req >= 0 => rt.native_channel.contains(req as u64),
        _ => false,
    };
    bool_val(env, pending)
}

unsafe extern "C" fn napi_runtime_platform_result(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, req_val, payload_val, err_val] = get_args::<4>(env, info);
    let ok = match (
        read_i64(env, handle_val).and_then(runtime_handle),
        read_i64(env, req_val),
    ) {
        (Some(rt), Some(req)) if req >= 0 => {
            let result = if let Some(err) = read_string(env, err_val) {
                Err(crate::plugin::os::ChannelError::Platform(err))
            } else {
                Ok(read_string(env, payload_val))
            };
            rt.native_channel.complete(req as u64, result)
        }
        _ => false,
    };
    bool_val(env, ok)
}

unsafe extern "C" fn napi_runtime_platform_event(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, topic_val, payload_val] = get_args::<3>(env, info);
    let ok = match (
        read_i64(env, handle_val).and_then(runtime_handle),
        read_string(env, topic_val),
        read_string(env, payload_val),
    ) {
        (Some(rt), Some(topic), Some(payload)) => rt.native_events.emit(&topic, &payload),
        _ => false,
    };
    bool_val(env, ok)
}

unsafe extern "C" fn napi_close_runtime(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(handle) = read_i64(env, handle_val) {
        let _ = std::panic::catch_unwind(|| close_runtime(handle));
    }
    undef(env)
}

/* ================================ SharedStateGroup ================================ */

unsafe extern "C" fn napi_create_shared_state_group(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [runtime_val] = get_args::<1>(env, info);
    let id = read_i64(env, runtime_val)
        .and_then(runtime_handle)
        .map_or(0, |rt| create_shared_state_group(&rt));
    bigint_val(env, id)
}

unsafe extern "C" fn napi_close_shared_state_group(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(handle) = read_i64(env, handle_val) {
        let _ = std::panic::catch_unwind(|| close_shared_state_group(handle));
    }
    undef(env)
}

/* ================================ ImpastoWindow ================================ */

unsafe extern "C" fn napi_create_window(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [runtime_val, settings_obj, callbacks_obj] = get_args::<3>(env, info);
    let handle = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(rt) = read_i64(env, runtime_val).and_then(runtime_handle) else {
            return 0;
        };
        let settings = read_settings(env, settings_obj);
        match create_window(env, &rt, callbacks_obj, settings) {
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

unsafe extern "C" fn napi_window_lifecycle(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, state_val] = get_args::<2>(env, info);
    if let (Some(win), Some(state)) = (
        read_i64(env, handle_val).and_then(window_handle),
        read_string(env, state_val),
    ) {
        let lifecycle = match state.as_str() {
            "resumed" => WindowLifecycle::Resumed,
            "inactive" => WindowLifecycle::Inactive,
            "hidden" | "paused" | "detached" => WindowLifecycle::Hidden,
            _ => return undef(env),
        };
        win.window.set_lifecycle(lifecycle);
    }
    undef(env)
}

unsafe extern "C" fn napi_window_focus(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, focused_val] = get_args::<2>(env, info);
    if let (Some(win), Some(focused)) = (
        read_i64(env, handle_val).and_then(window_handle),
        read_bool(env, focused_val),
    ) {
        win.window.set_focus(focused);
    }
    undef(env)
}

unsafe extern "C" fn napi_window_settings(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, settings_obj] = get_args::<2>(env, info);
    if let Some(win) = read_i64(env, handle_val).and_then(window_handle) {
        win.window.update_settings(read_settings(env, settings_obj));
    }
    undef(env)
}

unsafe extern "C" fn napi_window_display(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, d_obj] = get_args::<2>(env, info);
    if let Some(win) = read_i64(env, handle_val).and_then(window_handle) {
        let display_id = prop_i32(env, d_obj, c"displayId");
        let refresh_rate = prop_f32(env, d_obj, c"refreshRate", 0.0);
        let density = prop_f32(env, d_obj, c"density", 1.0);
        if let Some(wid) = read_prop(env, d_obj, c"windowId").and_then(|v| read_i64(env, v))
            && let Ok(wid_u64) = u64::try_from(wid)
            && wid_u64 > 0
        {
            win.vsync_driver.bind_window(wid_u64);
            if let Ok(wid_i32) = i32::try_from(wid) {
                win.window_id.store(wid_i32, Ordering::Release);
            }
        }
        let supported_rates = read_u32_array(env, d_obj, c"supportedRefreshRates");
        if !supported_rates.is_empty() {
            win.clock.update_supported_rates(&supported_rates);
        }
        if refresh_rate.is_finite() && refresh_rate > 0.0 {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "display refresh rate is positive and bounded in Hz"
            )]
            let hz = refresh_rate.round() as u32;
            win.clock.update_current_refresh_rate(hz);
        }
        let mut features = Vec::new();
        if let Some(arr) = read_prop(env, d_obj, c"features")
            && density.is_finite()
            && density > 0.0
        {
            let mut is_arr = false;
            // SAFETY: `arr` is a JS value on `env`.
            if unsafe { sys::napi_is_array(env, arr, &mut is_arr) } == sys::NAPI_OK && is_arr {
                let mut len = 0u32;
                // SAFETY: `arr` is an array.
                if unsafe { sys::napi_get_array_length(env, arr, &mut len) } == sys::NAPI_OK {
                    for i in 0..len.min(32) {
                        let mut item = std::ptr::null_mut();
                        // SAFETY: `i < len`.
                        if unsafe { sys::napi_get_element(env, arr, i, &mut item) } == sys::NAPI_OK
                            && !item.is_null()
                        {
                            let kind = match prop_i32(env, item, c"kind") {
                                1 => DisplayFeatureKind::Fold,
                                2 => DisplayFeatureKind::Hinge,
                                3 => DisplayFeatureKind::Cutout,
                                _ => continue,
                            };
                            let posture = match prop_i32(env, item, c"posture") {
                                1 => Some(FoldPosture::Flat),
                                2 => Some(FoldPosture::HalfOpened),
                                _ => None,
                            };
                            features.push(DisplayFeature {
                                bounds: Rect {
                                    x: prop_f32(env, item, c"x", 0.0) / density,
                                    y: prop_f32(env, item, c"y", 0.0) / density,
                                    w: prop_f32(env, item, c"w", 0.0) / density,
                                    h: prop_f32(env, item, c"h", 0.0) / density,
                                },
                                kind,
                                posture,
                                separating: prop_bool(env, item, c"separating"),
                            });
                        }
                    }
                }
            }
        }
        win.window.update_display(WindowDisplay {
            display_id: (display_id >= 0).then_some(display_id),
            refresh_rate: (refresh_rate.is_finite() && refresh_rate > 0.0).then_some(refresh_rate),
            features,
        });
    }
    undef(env)
}

unsafe extern "C" fn napi_window_power_source(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, ext_val] = get_args::<2>(env, info);
    if let Some(win) = read_i64(env, handle_val).and_then(window_handle) {
        win.window
            .update_power_source(if read_bool(env, ext_val).unwrap_or(false) {
                PowerSource::External
            } else {
                PowerSource::Battery
            });
    }
    undef(env)
}

unsafe extern "C" fn napi_window_open_url(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, url_val] = get_args::<2>(env, info);
    if let (Some(win), Some(url)) = (
        read_i64(env, handle_val).and_then(window_handle),
        nonempty_url(read_string(env, url_val).as_deref()),
    ) {
        win.window.open_url(&url);
    }
    undef(env)
}

unsafe extern "C" fn napi_window_back(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    let handled = read_i64(env, handle_val)
        .and_then(window_handle)
        .is_some_and(|win| win.window.dispatch_back(BackGesture::Committed));
    bool_val(env, handled)
}

unsafe extern "C" fn napi_window_back_gesture(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, phase_val, value_val] = get_args::<3>(env, info);
    let handled = match (
        read_i64(env, handle_val).and_then(window_handle),
        read_i32(env, phase_val),
        read_f32(env, value_val),
    ) {
        (Some(win), Some(phase), Some(value)) => {
            let event = match phase {
                0 => Some(BackGesture::Started {
                    from_right: value > 0.0,
                }),
                1 if value.is_finite() => Some(BackGesture::Progress(value.clamp(0.0, 1.0))),
                2 => Some(BackGesture::Cancelled),
                3 => Some(BackGesture::Committed),
                _ => None,
            };
            event.is_some_and(|ev| win.window.dispatch_back(ev))
        }
        _ => false,
    };
    bool_val(env, handled)
}

unsafe extern "C" fn napi_window_system_bars(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, status_val, nav_val] = get_args::<3>(env, info);
    let ok = read_i64(env, handle_val)
        .and_then(window_handle)
        .is_some_and(|win| {
            set_window_system_bars(
                &win,
                read_bool(env, status_val).unwrap_or(true),
                read_bool(env, nav_val).unwrap_or(true),
            )
        });
    bool_val(env, ok)
}

unsafe extern "C" fn napi_window_keep_screen_on(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, keep_val] = get_args::<2>(env, info);
    let ok = read_i64(env, handle_val)
        .and_then(window_handle)
        .is_some_and(|win| {
            set_window_keep_screen_on(&win, read_bool(env, keep_val).unwrap_or(false))
        });
    bool_val(env, ok)
}

unsafe extern "C" fn napi_window_platform_pending(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, req_val] = get_args::<2>(env, info);
    let pending = match (
        read_i64(env, handle_val).and_then(window_handle),
        read_i64(env, req_val),
    ) {
        (Some(win), Some(req)) if req >= 0 => win.native_channel.contains(req as u64),
        _ => false,
    };
    bool_val(env, pending)
}

unsafe extern "C" fn napi_window_platform_result(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, req_val, payload_val, err_val] = get_args::<4>(env, info);
    let ok = match (
        read_i64(env, handle_val).and_then(window_handle),
        read_i64(env, req_val),
    ) {
        (Some(win), Some(req)) if req >= 0 => {
            let result = if let Some(err) = read_string(env, err_val) {
                Err(crate::plugin::os::ChannelError::Platform(err))
            } else {
                Ok(read_string(env, payload_val))
            };
            win.native_channel.complete(req as u64, result)
        }
        _ => false,
    };
    bool_val(env, ok)
}

unsafe extern "C" fn napi_window_platform_event(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, topic_val, payload_val] = get_args::<3>(env, info);
    let ok = match (
        read_i64(env, handle_val).and_then(window_handle),
        read_string(env, topic_val),
        read_string(env, payload_val),
    ) {
        (Some(win), Some(topic), Some(payload)) => win.native_events.emit(&topic, &payload),
        _ => false,
    };
    bool_val(env, ok)
}

unsafe extern "C" fn napi_close_window(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(handle) = read_i64(env, handle_val) {
        let _ = std::panic::catch_unwind(|| close_window(handle));
    }
    undef(env)
}

#[cfg(not(feature = "app-entry"))]
#[used]
#[unsafe(link_section = ".init_array")]
static REGISTER_IMPASTO_MODULE: extern "C" fn() = {
    extern "C" fn register() {
        register_module(c"impasto");
    }
    register
};

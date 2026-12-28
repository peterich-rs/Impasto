//! N-API module entrypoints for the HarmonyOS NEXT ArkTS `ImpastoHost` bridge.

use std::ffi::{CStr, c_void};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use crate::Lifecycle;
use crate::types::{
    BackGesture, Brightness, DisplayFeature, DisplayFeatureKind, FoldPosture, InputEvent,
    PlatformSettings, Rect, WindowDisplay,
};

use super::assets::OhosAssets;
use super::host::{
    AttachConfig, OhosHardwareFrame, Viewport, attach, attach_surface_holder, bind_xcomponent,
    close_window_session, create_window_session, detach, host, publish_metrics,
    register_xcomponent, set_window_keep_screen_on, set_window_system_bars,
};
use super::nonempty_url;
use super::surface::Renderer;
use super::sys;
use super::vsync::{OhosClockMode, OhosVsyncConfig};

/// Register the OHOS N-API module with `libace_napi.z.so` (idempotent per process).
///
/// Generated `entry-ohos` cdylib crates call this from their `.init_array` constructor
/// after installing the language launcher and plugin bundle.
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
/// Kept mangled (never `#[no_mangle]`): exporting an unmangled `init_module` symbol on
/// Linux/OHOS musl collides with `ld-musl`'s global `init_module(2)` syscall wrapper
/// (`SYS_init_module` = 105), causing `SIGSYS (SYS_SECCOMP)` during module load.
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

    // Capture the `OH_NativeXComponent*` automatically injected when loaded by `<XComponent libraryname="impasto">`.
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
        prop(c"createWindowSession", napi_create_window_session),
        prop(c"closeWindowSession", napi_close_window_session),
        prop(c"attach", napi_attach),
        prop(c"detach", napi_detach),
        prop(c"attachXComponent", napi_attach_xcomponent),
        prop(c"attachSurfaceHolder", napi_attach_surface_holder),
        prop(
            c"registerPlatformViewNode",
            napi_register_platform_view_node,
        ),
        prop(
            c"unregisterPlatformViewNode",
            napi_unregister_platform_view_node,
        ),
        prop(c"setWindowSystemBars", napi_set_window_system_bars),
        prop(c"setWindowKeepScreenOn", napi_set_window_keep_screen_on),
        prop(c"sessionReady", napi_session_ready),
        prop(c"updateMetrics", napi_update_metrics),
        prop(c"updateSettings", napi_update_settings),
        prop(c"updateWindowDisplay", napi_update_window_display),
        prop(c"lifecycle", napi_lifecycle),
        prop(c"focus", napi_focus),
        prop(c"trimMemory", napi_trim_memory),
        prop(c"back", napi_back),
        prop(c"backGesture", napi_back_gesture),
        prop(c"launchUrl", napi_launch_url),
        prop(c"invalidate", napi_invalidate),
        prop(c"savedState", napi_saved_state),
        prop(c"platformResult", napi_platform_result),
        prop(c"platformPending", napi_platform_pending),
        prop(c"platformEvent", napi_platform_event),
        prop(c"supportsHardwareTextures", napi_supports_hardware_textures),
        prop(c"publishExternalTexture", napi_publish_external_texture),
        prop(c"publishHardwareTexture", napi_publish_hardware_texture),
        prop(c"textureGeometry", napi_texture_geometry),
        prop(c"textureRejected", napi_texture_rejected),
        prop(c"semanticsEnabled", napi_semantics_enabled),
        prop(c"contextAction", napi_context_action),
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

#[cfg(debug_assertions)]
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

// ---- Exported N-API callbacks ----

unsafe extern "C" fn napi_create_window_session(
    env: sys::napi_env,
    _info: sys::napi_callback_info,
) -> sys::napi_value {
    let id = std::panic::catch_unwind(create_window_session).unwrap_or(0);
    bigint_val(env, id)
}

unsafe extern "C" fn napi_close_window_session(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [id_val] = get_args::<1>(env, info);
    if let Some(id) = read_i64(env, id_val) {
        let _ = std::panic::catch_unwind(|| close_window_session(id));
    }
    undef(env)
}

unsafe extern "C" fn napi_attach(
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
        let config = AttachConfig {
            script: prop_str(env, cfg_obj, c"script"),
            launch_url: nonempty_url(prop_str(env, cfg_obj, c"launchUrl").as_deref()),
            saved_state: prop_str(env, cfg_obj, c"savedState"),
            replayed_want: prop_bool(env, cfg_obj, c"replayedWant"),
            renderer,
            settings: read_settings(env, cfg_obj),
            window_session_id: prop_i64(env, cfg_obj, c"windowSessionId"),
            document_dir: prop_str(env, cfg_obj, c"documentDir")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            cache_dir: prop_str(env, cfg_obj, c"cacheDir")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            downloads_dir: prop_str(env, cfg_obj, c"downloadsDir")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            xcomponent_id: prop_str(env, cfg_obj, c"xcomponentId").filter(|s| !s.is_empty()),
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
        match attach(env, callbacks_obj, assets, config) {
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

unsafe extern "C" fn napi_detach(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(handle) = read_i64(env, handle_val) {
        let _ = std::panic::catch_unwind(|| detach(handle));
    }
    undef(env)
}

unsafe extern "C" fn napi_attach_xcomponent(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, id_val] = get_args::<2>(env, info);
    let ok = match (read_i64(env, handle_val), read_string(env, id_val)) {
        (Some(handle), Some(id)) => {
            std::panic::catch_unwind(|| bind_xcomponent(handle, &id)).unwrap_or(false)
        }
        _ => false,
    };
    bool_val(env, ok)
}

unsafe extern "C" fn napi_attach_surface_holder(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, node_val] = get_args::<2>(env, info);
    let ok = read_i64(env, handle_val).is_some_and(|handle| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            attach_surface_holder(env, handle, node_val)
        }))
        .unwrap_or(false)
    });
    bool_val(env, ok)
}

unsafe extern "C" fn napi_register_platform_view_node(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, id_val, node_val] = get_args::<3>(env, info);
    let ok = match (
        read_i64(env, handle_val).and_then(host),
        read_string(env, id_val),
    ) {
        (Some(host_arc), Some(id)) => host_arc
            .bridge
            .platform_views
            .register_node_from_napi(env, id, node_val),
        _ => false,
    };
    bool_val(env, ok)
}

unsafe extern "C" fn napi_unregister_platform_view_node(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, id_val] = get_args::<2>(env, info);
    if let (Some(host_arc), Some(id)) = (
        read_i64(env, handle_val).and_then(host),
        read_string(env, id_val),
    ) {
        host_arc.bridge.platform_views.unregister_node(&id);
    }
    undef(env)
}

unsafe extern "C" fn napi_set_window_system_bars(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, status_val, nav_val] = get_args::<3>(env, info);
    let ok = read_i64(env, handle_val).is_some_and(|handle| {
        set_window_system_bars(
            handle,
            read_bool(env, status_val).unwrap_or(true),
            read_bool(env, nav_val).unwrap_or(true),
        )
    });
    bool_val(env, ok)
}

unsafe extern "C" fn napi_set_window_keep_screen_on(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, keep_val] = get_args::<2>(env, info);
    let ok = read_i64(env, handle_val).is_some_and(|handle| {
        set_window_keep_screen_on(handle, read_bool(env, keep_val).unwrap_or(false))
    });
    bool_val(env, ok)
}

unsafe extern "C" fn napi_session_ready(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(handle) = read_i64(env, handle_val)
        && let Some(host_arc) = host(handle)
    {
        let first = host_arc.ui(|ui| !std::mem::replace(&mut ui.session_ready, true));
        if first {
            publish_metrics(&host_arc);
        }
    }
    undef(env)
}

unsafe extern "C" fn napi_update_metrics(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, m_obj] = get_args::<2>(env, info);
    if let Some(handle) = read_i64(env, handle_val)
        && let Some(host_arc) = host(handle)
    {
        let density = prop_f32(env, m_obj, c"density", 3.0);
        let ime_bottom = prop_i32(env, m_obj, c"imeBottom");
        let viewport = Viewport {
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
        let dismissed = host_arc.ui(|ui| {
            let dismissed = ui.ime_bottom > 0 && ime_bottom == 0;
            ui.ime_bottom = ime_bottom;
            if density.is_finite() && density > 0.0 {
                ui.density = density;
            }
            ui.viewport = Some(viewport);
            dismissed
        });
        host_arc.bridge.ime.set_density(density);
        host_arc.bridge.a11y.set_density(density);
        if dismissed {
            host_arc.link.post(crate::PlatformCommand::ImeDismissed);
        }
        publish_metrics(&host_arc);
    }
    undef(env)
}

unsafe extern "C" fn napi_update_settings(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, s_obj] = get_args::<2>(env, info);
    if let Some(handle) = read_i64(env, handle_val)
        && let Some(host_arc) = host(handle)
    {
        host_arc
            .link
            .post(crate::PlatformCommand::Settings(read_settings(env, s_obj)));
    }
    undef(env)
}

unsafe extern "C" fn napi_update_window_display(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, d_obj] = get_args::<2>(env, info);
    if let Some(handle) = read_i64(env, handle_val)
        && let Some(host_arc) = host(handle)
    {
        let display_id = prop_i32(env, d_obj, c"displayId");
        let refresh_rate = prop_f32(env, d_obj, c"refreshRate", 0.0);
        let density = prop_f32(env, d_obj, c"density", 1.0);
        if let Some(wid) = read_prop(env, d_obj, c"windowId").and_then(|v| read_i64(env, v))
            && let Ok(wid_u64) = u64::try_from(wid)
            && wid_u64 > 0
        {
            host_arc.vsync_driver.bind_window(wid_u64);
            if let Ok(wid_i32) = i32::try_from(wid) {
                host_arc.window_id.store(wid_i32, Ordering::Release);
            }
        }
        let supported_rates = read_u32_array(env, d_obj, c"supportedRefreshRates");
        if !supported_rates.is_empty() {
            host_arc.clock.update_supported_rates(&supported_rates);
        }
        if refresh_rate.is_finite() && refresh_rate > 0.0 {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "display refresh rate is positive and bounded in Hz"
            )]
            let hz = refresh_rate.round() as u32;
            host_arc.clock.update_current_refresh_rate(hz);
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
        host_arc
            .link
            .post(crate::PlatformCommand::WindowDisplay(WindowDisplay {
                display_id: (display_id >= 0).then_some(display_id),
                refresh_rate: (refresh_rate.is_finite() && refresh_rate > 0.0)
                    .then_some(refresh_rate),
                features,
            }));
    }
    undef(env)
}

unsafe extern "C" fn napi_lifecycle(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, state_val] = get_args::<2>(env, info);
    if let (Some(handle), Some(state)) = (read_i64(env, handle_val), read_string(env, state_val))
        && let Some(host_arc) = host(handle)
    {
        let lifecycle = match state.as_str() {
            "resumed" => Lifecycle::Resumed,
            "inactive" => Lifecycle::Inactive,
            "hidden" => Lifecycle::Hidden,
            "detached" => Lifecycle::Detached,
            _ => return undef(env),
        };
        host_arc
            .link
            .post(crate::PlatformCommand::Lifecycle(lifecycle));
    }
    undef(env)
}

unsafe extern "C" fn napi_focus(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, focused_val] = get_args::<2>(env, info);
    if let (Some(handle), Some(focused)) = (read_i64(env, handle_val), read_bool(env, focused_val))
        && let Some(host_arc) = host(handle)
    {
        host_arc
            .link
            .post(crate::PlatformCommand::WindowFocus(focused));
    }
    undef(env)
}

unsafe extern "C" fn napi_trim_memory(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(handle) = read_i64(env, handle_val)
        && let Some(host_arc) = host(handle)
    {
        host_arc.link.post(crate::PlatformCommand::MemoryWarning);
    }
    undef(env)
}

unsafe extern "C" fn napi_back(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(handle) = read_i64(env, handle_val)
        && let Some(host_arc) = host(handle)
    {
        let ime_up = host_arc.bridge.ime.is_active() || host_arc.ui(|ui| ui.ime_bottom > 0);
        if ime_up {
            host_arc.bridge.ime.detach();
            host_arc.link.post(crate::PlatformCommand::ImeDismissed);
        } else {
            host_arc
                .link
                .post(crate::PlatformCommand::Input(InputEvent::Back));
        }
    }
    undef(env)
}

unsafe extern "C" fn napi_back_gesture(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, phase_val, value_val] = get_args::<3>(env, info);
    if let (Some(handle), Some(phase), Some(value)) = (
        read_i64(env, handle_val),
        read_i32(env, phase_val),
        read_f32(env, value_val),
    ) && let Some(host_arc) = host(handle)
    {
        let event = match phase {
            0 => BackGesture::Started {
                from_right: value > 0.0,
            },
            1 if value.is_finite() => BackGesture::Progress(value.clamp(0.0, 1.0)),
            2 => BackGesture::Cancelled,
            3 => BackGesture::Committed,
            _ => return undef(env),
        };
        host_arc
            .link
            .post(crate::PlatformCommand::BackGesture(event));
    }
    undef(env)
}

unsafe extern "C" fn napi_launch_url(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, url_val] = get_args::<2>(env, info);
    if let Some(handle) = read_i64(env, handle_val)
        && let Some(host_arc) = host(handle)
        && let Some(url) = nonempty_url(read_string(env, url_val).as_deref())
    {
        host_arc.link.post(crate::PlatformCommand::LaunchUrl(url));
    }
    undef(env)
}

unsafe extern "C" fn napi_invalidate(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(handle) = read_i64(env, handle_val)
        && let Some(host_arc) = host(handle)
    {
        host_arc.link.post(crate::PlatformCommand::Invalidate);
    }
    undef(env)
}

unsafe extern "C" fn napi_saved_state(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(handle) = read_i64(env, handle_val)
        && let Some(host_arc) = host(handle)
        && let Some(state) = host_arc.bridge.restoration.saved_state()
    {
        return string_val(env, &state);
    }
    null_val(env)
}

unsafe extern "C" fn napi_platform_result(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, req_val, payload_val, err_val] = get_args::<4>(env, info);
    let ok = match (read_i64(env, handle_val), read_i64(env, req_val)) {
        (Some(handle), Some(req)) if req >= 0 => host(handle).is_some_and(|host_arc| {
            let result = if let Some(err) = read_string(env, err_val) {
                Err(crate::plugin::os::ChannelError::Platform(err))
            } else {
                Ok(read_string(env, payload_val))
            };
            host_arc.bridge.native_channel.complete(req as u64, result)
        }),
        _ => false,
    };
    bool_val(env, ok)
}

unsafe extern "C" fn napi_platform_pending(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, req_val] = get_args::<2>(env, info);
    let pending = match (read_i64(env, handle_val), read_i64(env, req_val)) {
        (Some(handle), Some(req)) if req >= 0 => {
            host(handle).is_some_and(|host_arc| host_arc.bridge.native_channel.contains(req as u64))
        }
        _ => false,
    };
    bool_val(env, pending)
}

unsafe extern "C" fn napi_platform_event(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, topic_val, payload_val] = get_args::<3>(env, info);
    let ok = match (
        read_i64(env, handle_val),
        read_string(env, topic_val),
        read_string(env, payload_val),
    ) {
        (Some(handle), Some(topic), Some(payload)) => host(handle)
            .is_some_and(|host_arc| host_arc.bridge.native_events.emit(&topic, &payload)),
        _ => false,
    };
    bool_val(env, ok)
}

unsafe extern "C" fn napi_supports_hardware_textures(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    let supported = read_i64(env, handle_val)
        .and_then(host)
        .is_some_and(|h| h.bridge.hardware_buffers.load(Ordering::Acquire));
    bool_val(env, supported)
}

unsafe extern "C" fn napi_publish_external_texture(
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
    let (Some(handle), Some(name)) = (read_i64(env, handle_val), read_string(env, name_val)) else {
        return undef(env);
    };
    if !valid_texture_name(&name) {
        return undef(env);
    }
    let Some(host_arc) = host(handle) else {
        return undef(env);
    };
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
    host_arc.link.post(crate::PlatformCommand::ExternalTexture {
        source: format!("external:{name}"),
        frame,
    });
    undef(env)
}

unsafe extern "C" fn napi_publish_hardware_texture(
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
        let handle = read_i64(env, handle_val)?;
        let host_arc = host(handle)?;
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
        host_arc
            .link
            .post(crate::PlatformCommand::ExternalGpuTexture {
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

unsafe extern "C" fn napi_texture_geometry(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, name_val, bits_val, aspect_val] = get_args::<4>(env, info);
    if let (Some(handle), Some(name), Some(geometry)) = (
        read_i64(env, handle_val),
        read_string(env, name_val).filter(|n| valid_texture_name(n)),
        texture_geometry(
            read_i32(env, bits_val).unwrap_or(0),
            read_f32(env, aspect_val).unwrap_or(1.0),
        ),
    ) && let Some(host_arc) = host(handle)
    {
        host_arc
            .link
            .post(crate::PlatformCommand::ExternalTextureGeometry {
                source: format!("external:{name}"),
                geometry,
            });
    }
    undef(env)
}

unsafe extern "C" fn napi_texture_rejected(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(handle) = read_i64(env, handle_val)
        && let Some(host_arc) = host(handle)
    {
        host_arc
            .link
            .post(crate::PlatformCommand::ExternalTextureRejected);
    }
    undef(env)
}

unsafe extern "C" fn napi_semantics_enabled(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, enabled_val, autofill_val] = get_args::<3>(env, info);
    if let Some(handle) = read_i64(env, handle_val)
        && let Some(host_arc) = host(handle)
    {
        host_arc.link.post(crate::PlatformCommand::SemanticsEnabled(
            read_bool(env, enabled_val).unwrap_or(false),
        ));
        host_arc.link.post(crate::PlatformCommand::AutofillEnabled(
            read_bool(env, autofill_val).unwrap_or(false),
        ));
    }
    undef(env)
}

unsafe extern "C" fn napi_context_action(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, kind_val, text_val] = get_args::<3>(env, info);
    if let (Some(handle), Some(kind)) = (read_i64(env, handle_val), read_i32(env, kind_val))
        && let Some(host_arc) = host(handle)
    {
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
        host_arc.link.post(crate::PlatformCommand::Input(event));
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
unsafe extern "C" fn napi_prepare_development(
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
unsafe extern "C" fn napi_start_development(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, package_val] = get_args::<2>(env, info);
    let port = match (
        read_i64(env, handle_val).and_then(host),
        crate::dev_channel::current(),
        read_string(env, package_val),
    ) {
        (Some(host_arc), Some(dev), Some(package)) => {
            let mut slot = host_arc
                .development
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.take();
            match crate::dev_channel::Server::listen_tcp(
                std::sync::Arc::clone(dev),
                host_arc.link.poster(),
                package,
                0,
            ) {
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
unsafe extern "C" fn napi_stop_development(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val] = get_args::<1>(env, info);
    if let Some(host_arc) = read_i64(env, handle_val).and_then(host) {
        host_arc
            .development
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
    undef(env)
}

#[cfg(debug_assertions)]
unsafe extern "C" fn napi_development_file(
    env: sys::napi_env,
    info: sys::napi_callback_info,
) -> sys::napi_value {
    let [handle_val, rev_val] = get_args::<2>(env, info);
    if let (Some(host_arc), Some(rev), Some(dev)) = (
        read_i64(env, handle_val).and_then(host),
        read_i64(env, rev_val).and_then(|v| u64::try_from(v).ok()),
        crate::dev_channel::current(),
    ) && let Some(files) = &host_arc.bridge.document_dir
    {
        dev.serve_file(host_arc.link.poster(), files.join("impasto-debug"), rev);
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

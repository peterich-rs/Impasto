//! Minimal FFI bindings to OpenHarmony / HarmonyOS NEXT NDK C APIs.
//!
//! Core API-10+ libraries (`ace_napi.z`, `ace_ndk.z`, `native_window`, `native_vsync`,
//! `rawfile.z`, `hilog_ndk.z`) are linked directly; API-12+/13+/20+ symbols (image
//! decoding, input method, accessibility provider, native buffer, expected frame rate)
//! are dynamically resolved via `libloading` so the embedder degrades cleanly across API levels.

#![allow(
    non_camel_case_types,
    non_snake_case,
    dead_code,
    reason = "FFI declarations mirror OpenHarmony NDK C header names and layouts"
)]

use std::ffi::{c_char, c_double, c_int, c_long, c_longlong, c_uint, c_void};

// ---- N-API (libace_napi.z.so) ----

pub type napi_env = *mut c_void;
pub type napi_value = *mut c_void;
pub type napi_ref = *mut c_void;
pub type napi_handle_scope = *mut c_void;
pub type napi_callback_info = *mut c_void;
pub type napi_threadsafe_function = *mut c_void;

pub type napi_status = c_int;
pub const NAPI_OK: napi_status = 0;

pub type napi_valuetype = c_int;
pub const NAPI_UNDEFINED: napi_valuetype = 0;
pub const NAPI_NULL: napi_valuetype = 1;
pub const NAPI_BOOLEAN: napi_valuetype = 2;
pub const NAPI_NUMBER: napi_valuetype = 3;
pub const NAPI_STRING: napi_valuetype = 4;
pub const NAPI_OBJECT: napi_valuetype = 6;
pub const NAPI_FUNCTION: napi_valuetype = 7;
pub const NAPI_BIGINT: napi_valuetype = 9;

pub const NAPI_AUTO_LENGTH: usize = usize::MAX;
pub const NAPI_DEFAULT: c_uint = 0;
pub const NAPI_MODULE_VERSION: c_int = 1;

pub const NAPI_TSFN_NONBLOCKING: c_int = 0;
pub const NAPI_TSFN_BLOCKING: c_int = 1;
pub const NAPI_TSFN_RELEASE: c_int = 0;
pub const NAPI_TSFN_ABORT: c_int = 1;

pub type napi_callback =
    unsafe extern "C" fn(env: napi_env, info: napi_callback_info) -> napi_value;
pub type napi_finalize =
    unsafe extern "C" fn(env: napi_env, finalize_data: *mut c_void, finalize_hint: *mut c_void);
pub type napi_addon_register_func =
    unsafe extern "C" fn(env: napi_env, exports: napi_value) -> napi_value;
pub type napi_threadsafe_function_call_js = unsafe extern "C" fn(
    env: napi_env,
    js_callback: napi_value,
    context: *mut c_void,
    data: *mut c_void,
);

#[repr(C)]
pub struct napi_property_descriptor {
    pub utf8name: *const c_char,
    pub name: napi_value,
    pub method: Option<napi_callback>,
    pub getter: Option<napi_callback>,
    pub setter: Option<napi_callback>,
    pub value: napi_value,
    pub attributes: c_uint,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct napi_module {
    pub nm_version: c_int,
    pub nm_flags: c_uint,
    pub nm_filename: *const c_char,
    pub nm_register_func: napi_addon_register_func,
    pub nm_modname: *const c_char,
    pub nm_priv: *mut c_void,
    pub reserved: [*mut c_void; 4],
}

// SAFETY: `napi_module` is static module registration metadata owned by `libace_napi.z.so`.
unsafe impl Sync for napi_module {}

#[link(name = "ace_napi.z")]
unsafe extern "C" {
    pub fn napi_module_register(mod_: *mut napi_module);
    pub fn napi_define_properties(
        env: napi_env,
        object: napi_value,
        property_count: usize,
        properties: *const napi_property_descriptor,
    ) -> napi_status;
    pub fn napi_get_cb_info(
        env: napi_env,
        cbinfo: napi_callback_info,
        argc: *mut usize,
        argv: *mut napi_value,
        this_arg: *mut napi_value,
        data: *mut *mut c_void,
    ) -> napi_status;
    pub fn napi_typeof(
        env: napi_env,
        value: napi_value,
        result: *mut napi_valuetype,
    ) -> napi_status;
    pub fn napi_get_undefined(env: napi_env, result: *mut napi_value) -> napi_status;
    pub fn napi_get_null(env: napi_env, result: *mut napi_value) -> napi_status;
    pub fn napi_get_boolean(env: napi_env, value: bool, result: *mut napi_value) -> napi_status;
    pub fn napi_get_value_bool(env: napi_env, value: napi_value, result: *mut bool) -> napi_status;
    pub fn napi_get_value_int32(env: napi_env, value: napi_value, result: *mut i32) -> napi_status;
    pub fn napi_get_value_int64(env: napi_env, value: napi_value, result: *mut i64) -> napi_status;
    pub fn napi_get_value_double(
        env: napi_env,
        value: napi_value,
        result: *mut c_double,
    ) -> napi_status;
    pub fn napi_get_value_bigint_int64(
        env: napi_env,
        value: napi_value,
        result: *mut i64,
        lossless: *mut bool,
    ) -> napi_status;
    pub fn napi_get_value_bigint_uint64(
        env: napi_env,
        value: napi_value,
        result: *mut u64,
        lossless: *mut bool,
    ) -> napi_status;
    pub fn napi_get_value_string_utf8(
        env: napi_env,
        value: napi_value,
        buf: *mut c_char,
        bufsize: usize,
        result: *mut usize,
    ) -> napi_status;
    pub fn napi_create_int32(env: napi_env, value: i32, result: *mut napi_value) -> napi_status;
    pub fn napi_create_int64(env: napi_env, value: i64, result: *mut napi_value) -> napi_status;
    pub fn napi_create_double(
        env: napi_env,
        value: c_double,
        result: *mut napi_value,
    ) -> napi_status;
    pub fn napi_create_bigint_int64(
        env: napi_env,
        value: i64,
        result: *mut napi_value,
    ) -> napi_status;
    pub fn napi_create_string_utf8(
        env: napi_env,
        str_: *const c_char,
        length: usize,
        result: *mut napi_value,
    ) -> napi_status;
    pub fn napi_create_object(env: napi_env, result: *mut napi_value) -> napi_status;
    pub fn napi_get_named_property(
        env: napi_env,
        object: napi_value,
        utf8name: *const c_char,
        result: *mut napi_value,
    ) -> napi_status;
    pub fn napi_set_named_property(
        env: napi_env,
        object: napi_value,
        utf8name: *const c_char,
        value: napi_value,
    ) -> napi_status;
    pub fn napi_has_named_property(
        env: napi_env,
        object: napi_value,
        utf8name: *const c_char,
        result: *mut bool,
    ) -> napi_status;
    pub fn napi_call_function(
        env: napi_env,
        recv: napi_value,
        func: napi_value,
        argc: usize,
        argv: *const napi_value,
        result: *mut napi_value,
    ) -> napi_status;
    pub fn napi_unwrap(
        env: napi_env,
        js_object: napi_value,
        result: *mut *mut c_void,
    ) -> napi_status;
    pub fn napi_is_arraybuffer(env: napi_env, value: napi_value, result: *mut bool) -> napi_status;
    pub fn napi_get_arraybuffer_info(
        env: napi_env,
        arraybuffer: napi_value,
        data: *mut *mut c_void,
        byte_length: *mut usize,
    ) -> napi_status;
    pub fn napi_is_typedarray(env: napi_env, value: napi_value, result: *mut bool) -> napi_status;
    pub fn napi_get_typedarray_info(
        env: napi_env,
        typedarray: napi_value,
        type_: *mut c_int,
        length: *mut usize,
        data: *mut *mut c_void,
        arraybuffer: *mut napi_value,
        byte_offset: *mut usize,
    ) -> napi_status;
    pub fn napi_is_array(env: napi_env, value: napi_value, result: *mut bool) -> napi_status;
    pub fn napi_get_array_length(env: napi_env, value: napi_value, result: *mut u32)
    -> napi_status;
    pub fn napi_get_element(
        env: napi_env,
        object: napi_value,
        index: u32,
        result: *mut napi_value,
    ) -> napi_status;
    pub fn napi_open_handle_scope(env: napi_env, result: *mut napi_handle_scope) -> napi_status;
    pub fn napi_close_handle_scope(env: napi_env, scope: napi_handle_scope) -> napi_status;
    pub fn napi_create_reference(
        env: napi_env,
        value: napi_value,
        initial_refcount: u32,
        result: *mut napi_ref,
    ) -> napi_status;
    pub fn napi_delete_reference(env: napi_env, ref_: napi_ref) -> napi_status;
    pub fn napi_get_reference_value(
        env: napi_env,
        ref_: napi_ref,
        result: *mut napi_value,
    ) -> napi_status;
    pub fn napi_is_exception_pending(env: napi_env, result: *mut bool) -> napi_status;
    pub fn napi_get_and_clear_last_exception(env: napi_env, result: *mut napi_value)
    -> napi_status;
    pub fn napi_create_threadsafe_function(
        env: napi_env,
        func: napi_value,
        async_resource: napi_value,
        async_resource_name: napi_value,
        max_queue_size: usize,
        initial_thread_count: usize,
        thread_finalize_data: *mut c_void,
        thread_finalize_cb: Option<napi_finalize>,
        context: *mut c_void,
        call_js_cb: Option<napi_threadsafe_function_call_js>,
        result: *mut napi_threadsafe_function,
    ) -> napi_status;
    pub fn napi_call_threadsafe_function(
        func: napi_threadsafe_function,
        data: *mut c_void,
        is_blocking: c_int,
    ) -> napi_status;
    pub fn napi_release_threadsafe_function(
        func: napi_threadsafe_function,
        mode: c_int,
    ) -> napi_status;
    pub fn napi_unref_threadsafe_function(
        env: napi_env,
        func: napi_threadsafe_function,
    ) -> napi_status;
}

// ---- XComponent (libace_ndk.z.so) ----

pub const OH_XCOMPONENT_ID_LEN_MAX: usize = 128;
pub const OH_MAX_TOUCH_POINTS_NUMBER: usize = 10;
pub const OH_NATIVEXCOMPONENT_RESULT_SUCCESS: c_int = 0;

pub const OH_NATIVEXCOMPONENT_DOWN: c_int = 0;
pub const OH_NATIVEXCOMPONENT_UP: c_int = 1;
pub const OH_NATIVEXCOMPONENT_MOVE: c_int = 2;
pub const OH_NATIVEXCOMPONENT_CANCEL: c_int = 3;

pub const OH_NATIVEXCOMPONENT_MOUSE_PRESS: c_int = 1;
pub const OH_NATIVEXCOMPONENT_MOUSE_RELEASE: c_int = 2;
pub const OH_NATIVEXCOMPONENT_MOUSE_MOVE: c_int = 3;
pub const OH_NATIVEXCOMPONENT_MOUSE_CANCEL: c_int = 4;

pub const OH_NATIVEXCOMPONENT_LEFT_BUTTON: c_int = 0x01;
pub const OH_NATIVEXCOMPONENT_RIGHT_BUTTON: c_int = 0x02;
pub const OH_NATIVEXCOMPONENT_MIDDLE_BUTTON: c_int = 0x04;

pub const OH_NATIVEXCOMPONENT_KEY_ACTION_DOWN: c_int = 0;
pub const OH_NATIVEXCOMPONENT_KEY_ACTION_UP: c_int = 1;

pub const OH_NATIVEXCOMPONENT_SOURCETOOL_PEN: c_int = 2;
pub const OH_NATIVEXCOMPONENT_SOURCETOOL_MOUSE: c_int = 7;

#[repr(C)]
pub struct OH_NativeXComponent {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct OH_NativeXComponent_KeyEvent {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OH_NativeXComponent_TouchPoint {
    pub id: i32,
    pub screenX: f32,
    pub screenY: f32,
    pub x: f32,
    pub y: f32,
    pub type_: c_int,
    pub size: f64,
    pub force: f32,
    pub timeStamp: i64,
    pub isPressed: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OH_NativeXComponent_TouchEvent {
    pub id: i32,
    pub screenX: f32,
    pub screenY: f32,
    pub x: f32,
    pub y: f32,
    pub type_: c_int,
    pub size: f64,
    pub force: f32,
    pub deviceId: i64,
    pub timeStamp: i64,
    pub touchPoints: [OH_NativeXComponent_TouchPoint; OH_MAX_TOUCH_POINTS_NUMBER],
    pub numPoints: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OH_NativeXComponent_HistoricalPoint {
    pub id: i32,
    pub screenX: f32,
    pub screenY: f32,
    pub x: f32,
    pub y: f32,
    pub type_: c_int,
    pub size: f64,
    pub force: f32,
    pub timeStamp: i64,
    pub titlX: f32,
    pub titlY: f32,
    pub sourceTool: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OH_NativeXComponent_MouseEvent {
    pub x: f32,
    pub y: f32,
    pub screenX: f32,
    pub screenY: f32,
    pub timestamp: i64,
    pub action: c_int,
    pub button: c_int,
}

#[repr(C)]
pub struct OH_NativeXComponent_Callback {
    pub OnSurfaceCreated:
        Option<unsafe extern "C" fn(component: *mut OH_NativeXComponent, window: *mut c_void)>,
    pub OnSurfaceChanged:
        Option<unsafe extern "C" fn(component: *mut OH_NativeXComponent, window: *mut c_void)>,
    pub OnSurfaceDestroyed:
        Option<unsafe extern "C" fn(component: *mut OH_NativeXComponent, window: *mut c_void)>,
    pub DispatchTouchEvent:
        Option<unsafe extern "C" fn(component: *mut OH_NativeXComponent, window: *mut c_void)>,
}

#[repr(C)]
pub struct OH_NativeXComponent_MouseEvent_Callback {
    pub DispatchMouseEvent:
        Option<unsafe extern "C" fn(component: *mut OH_NativeXComponent, window: *mut c_void)>,
    pub DispatchHoverEvent:
        Option<unsafe extern "C" fn(component: *mut OH_NativeXComponent, is_hover: bool)>,
}

#[link(name = "ace_ndk.z")]
unsafe extern "C" {
    pub fn OH_NativeXComponent_GetXComponentId(
        component: *mut OH_NativeXComponent,
        id: *mut c_char,
        size: *mut u64,
    ) -> c_int;
    pub fn OH_NativeXComponent_GetXComponentSize(
        component: *mut OH_NativeXComponent,
        window: *const c_void,
        width: *mut u64,
        height: *mut u64,
    ) -> c_int;
    pub fn OH_NativeXComponent_GetTouchEvent(
        component: *mut OH_NativeXComponent,
        window: *const c_void,
        touch_event: *mut OH_NativeXComponent_TouchEvent,
    ) -> c_int;
    pub fn OH_NativeXComponent_GetHistoricalPoints(
        component: *mut OH_NativeXComponent,
        window: *const c_void,
        size: *mut i32,
        historical_points: *mut *mut OH_NativeXComponent_HistoricalPoint,
    ) -> c_int;
    pub fn OH_NativeXComponent_GetMouseEvent(
        component: *mut OH_NativeXComponent,
        window: *const c_void,
        mouse_event: *mut OH_NativeXComponent_MouseEvent,
    ) -> c_int;
    pub fn OH_NativeXComponent_RegisterCallback(
        component: *mut OH_NativeXComponent,
        callback: *mut OH_NativeXComponent_Callback,
    ) -> c_int;
    pub fn OH_NativeXComponent_RegisterMouseEventCallback(
        component: *mut OH_NativeXComponent,
        callback: *mut OH_NativeXComponent_MouseEvent_Callback,
    ) -> c_int;
    pub fn OH_NativeXComponent_RegisterFocusEventCallback(
        component: *mut OH_NativeXComponent,
        callback: unsafe extern "C" fn(component: *mut OH_NativeXComponent, window: *mut c_void),
    ) -> c_int;
    pub fn OH_NativeXComponent_RegisterBlurEventCallback(
        component: *mut OH_NativeXComponent,
        callback: unsafe extern "C" fn(component: *mut OH_NativeXComponent, window: *mut c_void),
    ) -> c_int;
    pub fn OH_NativeXComponent_RegisterKeyEventCallback(
        component: *mut OH_NativeXComponent,
        callback: unsafe extern "C" fn(component: *mut OH_NativeXComponent, window: *mut c_void),
    ) -> c_int;
    pub fn OH_NativeXComponent_GetKeyEvent(
        component: *mut OH_NativeXComponent,
        key_event: *mut *mut OH_NativeXComponent_KeyEvent,
    ) -> c_int;
    pub fn OH_NativeXComponent_GetKeyEventAction(
        key_event: *const OH_NativeXComponent_KeyEvent,
        action: *mut c_int,
    ) -> c_int;
    pub fn OH_NativeXComponent_GetKeyEventCode(
        key_event: *const OH_NativeXComponent_KeyEvent,
        code: *mut c_int,
    ) -> c_int;
}

// ---- NativeWindow (libnative_window.so) ----

#[link(name = "native_window")]
unsafe extern "C" {
    pub fn OH_NativeWindow_NativeObjectReference(obj: *mut c_void) -> i32;
    pub fn OH_NativeWindow_NativeObjectUnreference(obj: *mut c_void) -> i32;
}

// ---- NativeVSync (libnative_vsync.so) ----

#[repr(C)]
pub struct OH_NativeVSync {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct OH_NativeVSync_ExpectedRateRange {
    pub min: i32,
    pub max: i32,
    pub expected: i32,
}

pub type OH_NativeVSync_FrameCallback =
    unsafe extern "C" fn(timestamp: c_longlong, data: *mut c_void);

#[link(name = "native_vsync")]
unsafe extern "C" {
    pub fn OH_NativeVSync_Create(name: *const c_char, length: c_uint) -> *mut OH_NativeVSync;
    pub fn OH_NativeVSync_Destroy(native_vsync: *mut OH_NativeVSync);
    pub fn OH_NativeVSync_RequestFrame(
        native_vsync: *mut OH_NativeVSync,
        callback: OH_NativeVSync_FrameCallback,
        data: *mut c_void,
    ) -> c_int;
    pub fn OH_NativeVSync_GetPeriod(
        native_vsync: *mut OH_NativeVSync,
        period: *mut c_longlong,
    ) -> c_int;
}

// ---- RawFile (librawfile.z.so) ----

#[repr(C)]
pub struct NativeResourceManager {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct RawFile {
    _opaque: [u8; 0],
}

#[repr(C)]
pub struct RawFile64 {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RawFileDescriptor {
    pub fd: c_int,
    pub start: c_long,
    pub length: c_long,
}

#[link(name = "rawfile.z")]
unsafe extern "C" {
    pub fn OH_ResourceManager_InitNativeResourceManager(
        env: napi_env,
        js_res_mgr: napi_value,
    ) -> *mut NativeResourceManager;
    pub fn OH_ResourceManager_ReleaseNativeResourceManager(res_mgr: *mut NativeResourceManager);
    pub fn OH_ResourceManager_OpenRawFile(
        mgr: *const NativeResourceManager,
        file_name: *const c_char,
    ) -> *mut RawFile;
    pub fn OH_ResourceManager_GetRawFileSize(raw_file: *mut RawFile) -> c_long;
    pub fn OH_ResourceManager_ReadRawFile(
        raw_file: *const RawFile,
        buf: *mut c_void,
        length: usize,
    ) -> c_int;
    pub fn OH_ResourceManager_CloseRawFile(raw_file: *mut RawFile);
    pub fn OH_ResourceManager_OpenRawFile64(
        mgr: *const NativeResourceManager,
        file_name: *const c_char,
    ) -> *mut RawFile64;
    pub fn OH_ResourceManager_GetRawFileSize64(raw_file: *mut RawFile64) -> i64;
    pub fn OH_ResourceManager_CloseRawFile64(raw_file: *mut RawFile64);
    pub fn OH_ResourceManager_GetRawFileDescriptorData(
        raw_file: *const RawFile,
        descriptor: *mut RawFileDescriptor,
    ) -> bool;
    pub fn OH_ResourceManager_ReleaseRawFileDescriptorData(
        descriptor: *const RawFileDescriptor,
    ) -> bool;
}

// ---- HiLog (libhilog_ndk.z.so) ----

pub const LOG_APP: c_int = 0;
pub const LOG_ERROR: c_int = 6;
pub const IMPASTO_LOG_DOMAIN: c_uint = 0xD001;

#[link(name = "hilog_ndk.z")]
unsafe extern "C" {
    pub fn OH_LOG_Print(
        type_: c_int,
        level: c_int,
        domain: c_uint,
        tag: *const c_char,
        fmt: *const c_char,
        ...
    ) -> c_int;
}

/// Early log before `tracing` subscriber is installed.
pub fn early_log(message: &str) {
    let mut bytes = message.replace('\0', " ").into_bytes();
    bytes.push(0);
    // SAFETY: tag, format, and `bytes` are all NUL-terminated C strings.
    unsafe {
        let _ = OH_LOG_Print(
            LOG_APP,
            LOG_ERROR,
            IMPASTO_LOG_DOMAIN,
            c"Impasto".as_ptr(),
            c"%{public}s".as_ptr(),
            bytes.as_ptr().cast::<c_char>(),
        );
    }
}

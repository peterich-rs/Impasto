//! Pure C-API implementations of peripheral HarmonyOS plugins:
//! - `@impasto/haptics/*` via `libohvibrator.z.so`
//! - `@impasto/clipboard/*` via `libpasteboard.so` + `libudmf.so`
//! - `@impasto/connectivity/*` via `libnet_connection.so`
//! - `@impasto/system-info/*` (`deviceInfo`, `runtimeInfo`) via `libdeviceinfo_ndk.z.so` + POSIX
//!
//! All optional system libraries are loaded dynamically via `libloading` to keep `libimpasto.so`'s
//! ELF `DT_NEEDED` strictly inside the API 12 baseline whitelist. Any unsupported action returns
//! `None` so [`super::bridge::OhosBridge`] falls back cleanly to ArkTS.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::path::Path;
use std::sync::OnceLock;

use serde_json::{Value, json};

// ---- Haptics (`libohvibrator.z.so`) ----

#[repr(C)]
#[derive(Clone, Copy)]
struct VibratorAttribute {
    vibrator_id: i32,
    usage: i32,
}

const VIBRATOR_USAGE_TOUCH: i32 = 5;
const VIBRATOR_USAGE_NOTIFICATION: i32 = 3;

struct VibratorApi {
    _lib: libloading::Library,
    play_vibration: unsafe extern "C" fn(i32, VibratorAttribute) -> i32,
    cancel: unsafe extern "C" fn() -> i32,
}

// SAFETY: Immutable function pointers from system library kept alive for `'static`.
unsafe impl Send for VibratorApi {}
// SAFETY: See `Send` impl above.
unsafe impl Sync for VibratorApi {}

fn vibrator_api() -> Option<&'static VibratorApi> {
    static API: OnceLock<Option<VibratorApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: `libohvibrator.z.so` is an API 11+ OHOS NDK library loaded dynamically.
        unsafe {
            let lib = libloading::Library::new("libohvibrator.z.so").ok()?;
            let play_vibration = *lib
                .get::<unsafe extern "C" fn(i32, VibratorAttribute) -> i32>(
                    b"OH_Vibrator_PlayVibration\0",
                )
                .ok()?;
            let cancel = *lib
                .get::<unsafe extern "C" fn() -> i32>(b"OH_Vibrator_Cancel\0")
                .ok()?;
            Some(VibratorApi {
                _lib: lib,
                play_vibration,
                cancel,
            })
        }
    })
    .as_ref()
}

fn handle_haptics(action: &str, payload: &str) -> Option<Result<Option<String>, String>> {
    let api = vibrator_api()?;
    let req: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
    match action {
        "isSupported" => Some(Ok(Some("true".to_owned()))),
        "impact" => {
            let ms = match req.as_str() {
                Some("light" | "soft") => 10,
                Some("heavy" | "rigid") => 28,
                _ => 18,
            };
            let attr = VibratorAttribute {
                vibrator_id: 0,
                usage: VIBRATOR_USAGE_TOUCH,
            };
            // SAFETY: `attr` is a valid `Vibrator_Attribute` value.
            let _ = unsafe { (api.play_vibration)(ms, attr) };
            Some(Ok(None))
        }
        "selection" => {
            let attr = VibratorAttribute {
                vibrator_id: 0,
                usage: VIBRATOR_USAGE_TOUCH,
            };
            let _ = unsafe { (api.play_vibration)(8, attr) };
            Some(Ok(None))
        }
        "notification" => {
            let ms = match req.as_str() {
                Some("error") => 45,
                Some("warning") => 30,
                _ => 20,
            };
            let attr = VibratorAttribute {
                vibrator_id: 0,
                usage: VIBRATOR_USAGE_NOTIFICATION,
            };
            let _ = unsafe { (api.play_vibration)(ms, attr) };
            Some(Ok(None))
        }
        "vibrate" => {
            let ms = req.as_u64().unwrap_or(400).clamp(1, 10_000) as i32;
            let attr = VibratorAttribute {
                vibrator_id: 0,
                usage: VIBRATOR_USAGE_TOUCH,
            };
            let _ = unsafe { (api.play_vibration)(ms, attr) };
            Some(Ok(None))
        }
        "vibratePattern" => {
            let timings: Vec<u64> = req
                .get("timingsMs")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_u64).collect())
                .unwrap_or_default();
            if timings.is_empty() {
                return Some(Ok(None));
            }
            // Run simple timed pulse sequence on a short-lived worker thread so caller is not blocked.
            let _ = std::thread::Builder::new()
                .name("impasto-ohos-haptics".into())
                .spawn(move || {
                    let attr = VibratorAttribute {
                        vibrator_id: 0,
                        usage: VIBRATOR_USAGE_TOUCH,
                    };
                    for (idx, &ms) in timings.iter().enumerate() {
                        if ms == 0 {
                            continue;
                        }
                        let dur = ms.min(10_000);
                        if idx % 2 == 1 || timings.len() == 1 {
                            unsafe {
                                let _ = (api.play_vibration)(dur as i32, attr);
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(dur));
                    }
                });
            Some(Ok(None))
        }
        "cancel" => {
            let _ = unsafe { (api.cancel)() };
            Some(Ok(None))
        }
        _ => None,
    }
}

// ---- Clipboard (`libpasteboard.so` + `libudmf.so`) ----

struct PasteboardApi {
    _pb_lib: libloading::Library,
    _udmf_lib: libloading::Library,
    create: unsafe extern "C" fn() -> *mut c_void,
    destroy: unsafe extern "C" fn(*mut c_void),
    has_data: unsafe extern "C" fn(*mut c_void) -> bool,
    get_data: unsafe extern "C" fn(*mut c_void, *mut c_int) -> *mut c_void,
    set_data: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
    clear_data: unsafe extern "C" fn(*mut c_void) -> c_int,
    udmf_data_create: unsafe extern "C" fn() -> *mut c_void,
    udmf_data_destroy: unsafe extern "C" fn(*mut c_void),
    udmf_data_add_record: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
    udmf_data_get_records: unsafe extern "C" fn(*mut c_void, *mut c_uint) -> *mut *mut c_void,
    udmf_record_create: unsafe extern "C" fn() -> *mut c_void,
    udmf_record_destroy: unsafe extern "C" fn(*mut c_void),
    udmf_record_add_plain_text: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
    udmf_record_get_plain_text: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
    uds_plain_text_create: unsafe extern "C" fn() -> *mut c_void,
    uds_plain_text_destroy: unsafe extern "C" fn(*mut c_void),
    uds_plain_text_get_content: unsafe extern "C" fn(*mut c_void) -> *const c_char,
    uds_plain_text_set_content: unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int,
}

// SAFETY: Immutable function pointers from loaded system libraries.
unsafe impl Send for PasteboardApi {}
// SAFETY: See `Send` impl above.
unsafe impl Sync for PasteboardApi {}

fn pasteboard_api() -> Option<&'static PasteboardApi> {
    static API: OnceLock<Option<PasteboardApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: `libpasteboard.so` and `libudmf.so` are public OHOS API 13+ libraries loaded dynamically.
        unsafe {
            let pb_lib = libloading::Library::new("libpasteboard.so").ok()?;
            let udmf_lib = libloading::Library::new("libudmf.so").ok()?;
            Some(PasteboardApi {
                create: *pb_lib
                    .get::<unsafe extern "C" fn() -> *mut c_void>(b"OH_Pasteboard_Create\0")
                    .ok()?,
                destroy: *pb_lib
                    .get::<unsafe extern "C" fn(*mut c_void)>(b"OH_Pasteboard_Destroy\0")
                    .ok()?,
                has_data: *pb_lib
                    .get::<unsafe extern "C" fn(*mut c_void) -> bool>(b"OH_Pasteboard_HasData\0")
                    .ok()?,
                get_data: *pb_lib
                    .get::<unsafe extern "C" fn(*mut c_void, *mut c_int) -> *mut c_void>(
                        b"OH_Pasteboard_GetData\0",
                    )
                    .ok()?,
                set_data: *pb_lib
                    .get::<unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int>(
                        b"OH_Pasteboard_SetData\0",
                    )
                    .ok()?,
                clear_data: *pb_lib
                    .get::<unsafe extern "C" fn(*mut c_void) -> c_int>(b"OH_Pasteboard_ClearData\0")
                    .ok()?,
                udmf_data_create: *udmf_lib
                    .get::<unsafe extern "C" fn() -> *mut c_void>(b"OH_UdmfData_Create\0")
                    .ok()?,
                udmf_data_destroy: *udmf_lib
                    .get::<unsafe extern "C" fn(*mut c_void)>(b"OH_UdmfData_Destroy\0")
                    .ok()?,
                udmf_data_add_record: *udmf_lib
                    .get::<unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int>(
                        b"OH_UdmfData_AddRecord\0",
                    )
                    .ok()?,
                udmf_data_get_records: *udmf_lib
                    .get::<unsafe extern "C" fn(*mut c_void, *mut c_uint) -> *mut *mut c_void>(
                        b"OH_UdmfData_GetRecords\0",
                    )
                    .ok()?,
                udmf_record_create: *udmf_lib
                    .get::<unsafe extern "C" fn() -> *mut c_void>(b"OH_UdmfRecord_Create\0")
                    .ok()?,
                udmf_record_destroy: *udmf_lib
                    .get::<unsafe extern "C" fn(*mut c_void)>(b"OH_UdmfRecord_Destroy\0")
                    .ok()?,
                udmf_record_add_plain_text: *udmf_lib
                    .get::<unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int>(
                        b"OH_UdmfRecord_AddPlainText\0",
                    )
                    .ok()?,
                udmf_record_get_plain_text: *udmf_lib
                    .get::<unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int>(
                        b"OH_UdmfRecord_GetPlainText\0",
                    )
                    .ok()?,
                uds_plain_text_create: *udmf_lib
                    .get::<unsafe extern "C" fn() -> *mut c_void>(b"OH_UdsPlainText_Create\0")
                    .ok()?,
                uds_plain_text_destroy: *udmf_lib
                    .get::<unsafe extern "C" fn(*mut c_void)>(b"OH_UdsPlainText_Destroy\0")
                    .ok()?,
                uds_plain_text_get_content: *udmf_lib
                    .get::<unsafe extern "C" fn(*mut c_void) -> *const c_char>(
                        b"OH_UdsPlainText_GetContent\0",
                    )
                    .ok()?,
                uds_plain_text_set_content: *udmf_lib
                    .get::<unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int>(
                        b"OH_UdsPlainText_SetContent\0",
                    )
                    .ok()?,
                _pb_lib: pb_lib,
                _udmf_lib: udmf_lib,
            })
        }
    })
    .as_ref()
}

pub(crate) fn pasteboard_get_plain_text() -> Option<String> {
    let api = pasteboard_api()?;
    // SAFETY: All Pasteboard/UDMF handles are created and destroyed symmetrically.
    unsafe {
        let pb = (api.create)();
        if pb.is_null() {
            return None;
        }
        let mut status: c_int = 0;
        let data = (api.get_data)(pb, &mut status);
        let mut result = String::new();
        if status == 0 && !data.is_null() {
            let mut count: c_uint = 0;
            let records = (api.udmf_data_get_records)(data, &mut count);
            if !records.is_null() && count > 0 {
                let first = *records;
                if !first.is_null() {
                    let pt = (api.uds_plain_text_create)();
                    if !pt.is_null() {
                        if (api.udmf_record_get_plain_text)(first, pt) == 0 {
                            let c_str = (api.uds_plain_text_get_content)(pt);
                            if !c_str.is_null() {
                                result = CStr::from_ptr(c_str).to_string_lossy().into_owned();
                            }
                        }
                        (api.uds_plain_text_destroy)(pt);
                    }
                }
            }
            (api.udmf_data_destroy)(data);
        }
        (api.destroy)(pb);
        Some(result)
    }
}

pub(crate) fn pasteboard_set_plain_text(text: &str) -> bool {
    let Some(api) = pasteboard_api() else {
        return false;
    };
    let Ok(c_text) = CString::new(text) else {
        return false;
    };
    // SAFETY: All Pasteboard/UDMF handles are destroyed before returning.
    unsafe {
        let pb = (api.create)();
        if pb.is_null() {
            return false;
        }
        let data = (api.udmf_data_create)();
        let record = (api.udmf_record_create)();
        let pt = (api.uds_plain_text_create)();
        let mut ok = false;
        if !data.is_null() && !record.is_null() && !pt.is_null() {
            if (api.uds_plain_text_set_content)(pt, c_text.as_ptr()) == 0
                && (api.udmf_record_add_plain_text)(record, pt) == 0
                && (api.udmf_data_add_record)(data, record) == 0
            {
                ok = (api.set_data)(pb, data) == 0;
            }
        }
        if !pt.is_null() {
            (api.uds_plain_text_destroy)(pt);
        }
        if !record.is_null() {
            (api.udmf_record_destroy)(record);
        }
        if !data.is_null() {
            (api.udmf_data_destroy)(data);
        }
        (api.destroy)(pb);
        ok
    }
}

fn handle_clipboard(action: &str, payload: &str) -> Option<Result<Option<String>, String>> {
    let api = pasteboard_api()?;
    let req: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
    match action {
        "clear" => {
            unsafe {
                let pb = (api.create)();
                if !pb.is_null() {
                    let _ = (api.clear_data)(pb);
                    (api.destroy)(pb);
                }
            }
            Some(Ok(None))
        }
        "hasText" | "hasStrings" => {
            let has = unsafe {
                let pb = (api.create)();
                let v = !pb.is_null() && (api.has_data)(pb);
                if !pb.is_null() {
                    (api.destroy)(pb);
                }
                v
            };
            Some(Ok(Some(if has { "true" } else { "false" }.to_owned())))
        }
        "set" | "write" => {
            // Fall back to ArkTS for rich HTML/image payloads; handle plain text purely in C-API.
            if req.get("imagePng").is_some_and(|v| !v.is_null())
                || req.get("html").is_some_and(|v| !v.is_null())
            {
                return None;
            }
            let text = req
                .get("text")
                .and_then(Value::as_str)
                .or_else(|| req.get("uri").and_then(Value::as_str))
                .unwrap_or("");
            if pasteboard_set_plain_text(text) {
                Some(Ok(None))
            } else {
                None
            }
        }
        "get" | "read" => {
            let text = pasteboard_get_plain_text()?;
            let text_val = if text.is_empty() {
                Value::Null
            } else {
                Value::String(text)
            };
            Some(Ok(Some(
                json!({
                    "text": text_val,
                    "html": Value::Null,
                    "uri": Value::Null,
                    "imagePng": Value::Null,
                })
                .to_string(),
            )))
        }
        "formats" | "availableFormats" => {
            let text = pasteboard_get_plain_text()?;
            let formats = if text.is_empty() {
                json!([])
            } else {
                json!(["text"])
            };
            Some(Ok(Some(formats.to_string())))
        }
        _ => None,
    }
}

// ---- Connectivity (`libnet_connection.so`) ----

const NETCONN_MAX_CAP_SIZE: usize = 32;
const NETCONN_MAX_BEARER_TYPE_SIZE: usize = 32;
const NETCONN_NET_CAPABILITY_NOT_METERED: i32 = 11;

#[repr(C)]
#[derive(Default)]
struct NetConnNetHandle {
    net_id: i32,
}

#[repr(C)]
struct NetConnNetCapabilities {
    link_up_bandwidth_kbps: u32,
    link_down_bandwidth_kbps: u32,
    net_caps: [i32; NETCONN_MAX_CAP_SIZE],
    net_caps_size: i32,
    bearer_types: [i32; NETCONN_MAX_BEARER_TYPE_SIZE],
    bearer_types_size: i32,
}

impl Default for NetConnNetCapabilities {
    fn default() -> Self {
        Self {
            link_up_bandwidth_kbps: 0,
            link_down_bandwidth_kbps: 0,
            net_caps: [0; NETCONN_MAX_CAP_SIZE],
            net_caps_size: 0,
            bearer_types: [0; NETCONN_MAX_BEARER_TYPE_SIZE],
            bearer_types_size: 0,
        }
    }
}

struct NetConnApi {
    _lib: libloading::Library,
    has_default_net: unsafe extern "C" fn(*mut i32) -> i32,
    get_default_net: unsafe extern "C" fn(*mut NetConnNetHandle) -> i32,
    get_net_capabilities:
        unsafe extern "C" fn(*mut NetConnNetHandle, *mut NetConnNetCapabilities) -> i32,
}

// SAFETY: Immutable function pointers from loaded system `libnet_connection.so`.
unsafe impl Send for NetConnApi {}
// SAFETY: See `Send` impl above.
unsafe impl Sync for NetConnApi {}

fn net_conn_api() -> Option<&'static NetConnApi> {
    static API: OnceLock<Option<NetConnApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: `libnet_connection.so` is an API 11+ OHOS NDK library loaded dynamically.
        unsafe {
            let lib = libloading::Library::new("libnet_connection.so").ok()?;
            Some(NetConnApi {
                has_default_net: *lib
                    .get::<unsafe extern "C" fn(*mut i32) -> i32>(b"OH_NetConn_HasDefaultNet\0")
                    .ok()?,
                get_default_net: *lib
                    .get::<unsafe extern "C" fn(*mut NetConnNetHandle) -> i32>(
                        b"OH_NetConn_GetDefaultNet\0",
                    )
                    .ok()?,
                get_net_capabilities:
                    *lib.get::<unsafe extern "C" fn(
                        *mut NetConnNetHandle,
                        *mut NetConnNetCapabilities,
                    ) -> i32>(b"OH_NetConn_GetNetCapabilities\0")
                        .ok()?,
                _lib: lib,
            })
        }
    })
    .as_ref()
}

fn handle_connectivity(action: &str) -> Option<Result<Option<String>, String>> {
    if action != "status" {
        return None;
    }
    let api = net_conn_api()?;
    let mut has_net: i32 = 0;
    // SAFETY: stack out-parameter is valid.
    if unsafe { (api.has_default_net)(&mut has_net) } != 0 || has_net == 0 {
        return Some(Ok(Some(
            json!({
                "types": ["none"],
                "isConnected": false,
                "isExpensive": false,
                "isConstrained": false,
            })
            .to_string(),
        )));
    }
    let mut handle = NetConnNetHandle::default();
    let mut caps = NetConnNetCapabilities::default();
    let ok = unsafe {
        (api.get_default_net)(&mut handle) == 0
            && (api.get_net_capabilities)(&mut handle, &mut caps) == 0
    };
    if !ok {
        return Some(Ok(Some(
            json!({
                "types": ["other"],
                "isConnected": true,
                "isExpensive": false,
                "isConstrained": false,
            })
            .to_string(),
        )));
    }
    let bearer_len = usize::try_from(caps.bearer_types_size)
        .unwrap_or(0)
        .min(NETCONN_MAX_BEARER_TYPE_SIZE);
    let mut types: Vec<&'static str> = Vec::with_capacity(bearer_len.max(1));
    let mut has_cellular = false;
    for &b in &caps.bearer_types[..bearer_len] {
        let name = match b {
            0 => {
                has_cellular = true;
                "cellular"
            }
            1 => "wifi",
            2 => "bluetooth",
            3 => "ethernet",
            4 => "vpn",
            _ => "other",
        };
        if !types.contains(&name) {
            types.push(name);
        }
    }
    if types.is_empty() {
        types.push("other");
    }
    let cap_len = usize::try_from(caps.net_caps_size)
        .unwrap_or(0)
        .min(NETCONN_MAX_CAP_SIZE);
    let not_metered = caps.net_caps[..cap_len]
        .iter()
        .any(|&c| c == NETCONN_NET_CAPABILITY_NOT_METERED);
    let is_expensive = has_cellular && !not_metered;

    Some(Ok(Some(
        json!({
            "types": types,
            "isConnected": true,
            "isExpensive": is_expensive,
            "isConstrained": false,
        })
        .to_string(),
    )))
}

// ---- SystemInfo (`libdeviceinfo_ndk.z.so` + POSIX) ----

struct DeviceInfoApi {
    _lib: libloading::Library,
    os_full_name: Option<unsafe extern "C" fn() -> *const c_char>,
    display_version: Option<unsafe extern "C" fn() -> *const c_char>,
    product_model: Option<unsafe extern "C" fn() -> *const c_char>,
    brand: Option<unsafe extern "C" fn() -> *const c_char>,
    manufacture: Option<unsafe extern "C" fn() -> *const c_char>,
    abi_list: Option<unsafe extern "C" fn() -> *const c_char>,
    sdk_api_version: Option<unsafe extern "C" fn() -> c_int>,
}

// SAFETY: Immutable function pointers from baseline system library `libdeviceinfo_ndk.z.so`.
unsafe impl Send for DeviceInfoApi {}
// SAFETY: See `Send` impl above.
unsafe impl Sync for DeviceInfoApi {}

fn device_info_api() -> Option<&'static DeviceInfoApi> {
    static API: OnceLock<Option<DeviceInfoApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: `libdeviceinfo_ndk.z.so` is an API 10+ baseline library.
        unsafe {
            let lib = libloading::Library::new("libdeviceinfo_ndk.z.so").ok()?;
            Some(DeviceInfoApi {
                os_full_name: lib
                    .get::<unsafe extern "C" fn() -> *const c_char>(b"OH_GetOSFullName\0")
                    .ok()
                    .map(|s| *s),
                display_version: lib
                    .get::<unsafe extern "C" fn() -> *const c_char>(b"OH_GetDisplayVersion\0")
                    .ok()
                    .map(|s| *s),
                product_model: lib
                    .get::<unsafe extern "C" fn() -> *const c_char>(b"OH_GetProductModel\0")
                    .ok()
                    .map(|s| *s),
                brand: lib
                    .get::<unsafe extern "C" fn() -> *const c_char>(b"OH_GetBrand\0")
                    .ok()
                    .map(|s| *s),
                manufacture: lib
                    .get::<unsafe extern "C" fn() -> *const c_char>(b"OH_GetManufacture\0")
                    .ok()
                    .map(|s| *s),
                abi_list: lib
                    .get::<unsafe extern "C" fn() -> *const c_char>(b"OH_GetAbiList\0")
                    .ok()
                    .map(|s| *s),
                sdk_api_version: lib
                    .get::<unsafe extern "C" fn() -> c_int>(b"OH_GetSdkApiVersion\0")
                    .ok()
                    .map(|s| *s),
                _lib: lib,
            })
        }
    })
    .as_ref()
}

fn read_device_cstr(f: Option<unsafe extern "C" fn() -> *const c_char>) -> String {
    let Some(func) = f else {
        return String::new();
    };
    // SAFETY: `OH_Get*` returns a static NUL-terminated C string or null.
    let ptr = unsafe { func() };
    if ptr.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

fn handle_system_info(
    action: &str,
    data_dir: Option<&Path>,
) -> Option<Result<Option<String>, String>> {
    match action {
        "deviceInfo" => {
            let api = device_info_api()?;
            let os_version = read_device_cstr(api.os_full_name);
            let os_build = read_device_cstr(api.display_version);
            let model = read_device_cstr(api.product_model);
            let brand = read_device_cstr(api.brand);
            let manufacturer = read_device_cstr(api.manufacture);
            let arch = {
                let raw = read_device_cstr(api.abi_list);
                if raw.is_empty() {
                    std::env::consts::ARCH.to_owned()
                } else {
                    raw
                }
            };
            let sdk_int = api
                .sdk_api_version
                .map(|f| unsafe { f() })
                .filter(|&v| v > 0)
                .map(|v| v as u32);
            let processor_count = std::thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(1);
            let total_memory_bytes = {
                // SAFETY: standard POSIX `sysconf`.
                let pages = unsafe { libc::sysconf(libc::_SC_PHYS_PAGES) };
                let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
                if pages > 0 && page_size > 0 {
                    (pages as f64) * (page_size as f64)
                } else {
                    0.0
                }
            };
            let is_physical_device = !model.to_ascii_lowercase().contains("emulator");
            let locale = std::env::var("LC_ALL")
                .or_else(|_| std::env::var("LANG"))
                .unwrap_or_else(|_| "zh-Hans-CN".to_owned());
            let time_zone = std::env::var("TZ").unwrap_or_else(|_| "UTC".to_owned());

            Some(Ok(Some(
                json!({
                    "platform": "ohos",
                    "osVersion": os_version,
                    "osBuild": os_build,
                    "sdkInt": sdk_int,
                    "model": model,
                    "brand": brand,
                    "manufacturer": manufacturer,
                    "architecture": arch,
                    "isPhysicalDevice": is_physical_device,
                    "processorCount": processor_count,
                    "totalMemoryBytes": total_memory_bytes,
                    "locale": locale,
                    "timeZone": time_zone,
                })
                .to_string(),
            )))
        }
        "runtimeInfo" => {
            let path = data_dir.unwrap_or_else(|| Path::new("/data"));
            let (free_disk_bytes, total_disk_bytes) = statvfs_bytes(path);
            Some(Ok(Some(
                json!({
                    "freeDiskBytes": free_disk_bytes,
                    "totalDiskBytes": total_disk_bytes,
                    "isLowPowerMode": false,
                })
                .to_string(),
            )))
        }
        // `appInfo` reads bundle metadata from ArkTS `bundleManager`.
        _ => None,
    }
}

fn statvfs_bytes(path: &Path) -> (f64, f64) {
    let Ok(c_path) = CString::new(path.as_os_str().as_encoded_bytes()) else {
        return (0.0, 0.0);
    };
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` is a valid NUL-terminated path and `st` is stack-allocated.
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut st) } != 0 {
        return (0.0, 0.0);
    }
    let block = st.f_frsize as f64;
    (st.f_bavail as f64 * block, st.f_blocks as f64 * block)
}

/// Dispatches peripheral plugin operations directly to HarmonyOS C-API implementations.
/// Returns `None` if the operation should fall back to ArkTS.
pub(crate) fn try_handle_peripheral(
    operation: &str,
    payload: &str,
    data_dir: Option<&Path>,
) -> Option<Result<Option<String>, String>> {
    if let Some(action) = operation.strip_prefix("@impasto/haptics/") {
        return handle_haptics(action, payload);
    }
    if let Some(action) = operation.strip_prefix("@impasto/clipboard/") {
        return handle_clipboard(action, payload);
    }
    if let Some(action) = operation.strip_prefix("@impasto/connectivity/") {
        return handle_connectivity(action);
    }
    if let Some(action) = operation.strip_prefix("@impasto/system-info/") {
        return handle_system_info(action, data_dir);
    }
    None
}

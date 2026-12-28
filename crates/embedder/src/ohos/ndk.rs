//! Unified OpenHarmony / HarmonyOS NEXT runtime API level probe and C-API symbol VTable.
//!
//! Static linkage is restricted to API 12 baseline libraries; API 12 optional capabilities
//! (`OH_DisplaySoloist`, `OH_NativeDisplayManager`) and API 13..=21 extensions are resolved
//! dynamically once into [`OhosNdkVTable`] so `libimpasto.so` degrades cleanly down to API 12.

#[cfg(target_env = "ohos")]
use std::ffi::{c_char, c_int, c_longlong, c_uint, c_void};
#[cfg(target_env = "ohos")]
use std::sync::OnceLock;

#[cfg(target_env = "ohos")]
use super::sys;

/// Runtime OpenHarmony / HarmonyOS NEXT SDK API level queried via `OH_GetSdkApiVersion()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ApiLevel(pub i32);

#[allow(
    dead_code,
    reason = "API level constants are shared across staged OHOS optimization phases"
)]
impl ApiLevel {
    pub const API_12: Self = Self(12);
    pub const API_13: Self = Self(13);
    pub const API_14: Self = Self(14);
    pub const API_15: Self = Self(15);
    pub const API_18: Self = Self(18);
    pub const API_19: Self = Self(19);
    pub const API_20: Self = Self(20);
    pub const API_21: Self = Self(21);

    /// Returns the detected runtime API level (clamped to >= 12 on HarmonyOS NEXT).
    #[cfg(target_env = "ohos")]
    pub fn current() -> Self {
        OhosNdkVTable::get().api_level
    }

    #[cfg(not(target_env = "ohos"))]
    pub const fn current() -> Self {
        Self::API_12
    }
}

/// Expected frame-rate triple shared by `OH_DisplaySoloist`, `OH_NativeXComponent`, and
/// `OH_NativeVSync` (all three NDK structs share identical `#[repr(C)] { i32, i32, i32 }` layout).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExpectedRateRange {
    pub min: i32,
    pub max: i32,
    pub expected: i32,
}

impl ExpectedRateRange {
    /// Computes an OHOS HGM `(min, max, expected)` triple from Impasto's [`crate::FrameRateHint`]
    /// and the display's peak supported refresh rate (not the instantaneous LTPO idle rate).
    pub fn from_hint(hint: crate::FrameRateHint, peak_supported_hz: u32) -> Self {
        let ceiling = i32::try_from(peak_supported_hz.clamp(60, 240)).unwrap_or(120);
        match hint {
            crate::FrameRateHint::Interactive | crate::FrameRateHint::Display => Self {
                min: 60.min(ceiling),
                max: ceiling,
                expected: ceiling,
            },
            crate::FrameRateHint::Hz60 => Self {
                min: 30,
                max: 60.min(ceiling),
                expected: 60.min(ceiling),
            },
            crate::FrameRateHint::Hz30 => Self {
                min: 24,
                max: 30,
                expected: 30,
            },
            crate::FrameRateHint::Low => Self {
                min: 10,
                max: 24,
                expected: 24,
            },
        }
    }
}

#[cfg(target_env = "ohos")]
#[repr(C)]
pub struct OH_DisplaySoloist {
    _opaque: [u8; 0],
}

#[cfg(target_env = "ohos")]
pub type OhDisplaySoloistFrameCallback =
    unsafe extern "C" fn(timestamp: c_longlong, target_timestamp: c_longlong, data: *mut c_void);

#[cfg(target_env = "ohos")]
pub(crate) struct DisplaySoloistFns {
    _lib: libloading::Library,
    pub create: unsafe extern "C" fn(bool) -> *mut OH_DisplaySoloist,
    pub destroy: unsafe extern "C" fn(*mut OH_DisplaySoloist) -> i32,
    pub start: unsafe extern "C" fn(
        *mut OH_DisplaySoloist,
        OhDisplaySoloistFrameCallback,
        *mut c_void,
    ) -> i32,
    pub stop: unsafe extern "C" fn(*mut OH_DisplaySoloist) -> i32,
    pub set_expected_rate_range:
        unsafe extern "C" fn(*mut OH_DisplaySoloist, *mut ExpectedRateRange) -> i32,
}

#[cfg(target_env = "ohos")]
pub(crate) struct NativeVsyncExtFns {
    _lib: Option<libloading::Library>,
    /// `@since 14`: `OH_NativeVSync_Create_ForAssociatedWindow(uint64_t, const char*, unsigned int)`
    pub create_for_window:
        Option<unsafe extern "C" fn(u64, *const c_char, c_uint) -> *mut sys::OH_NativeVSync>,
    /// `@since 14`: `OH_NativeVSync_DVSyncSwitch(OH_NativeVSync*, bool)`
    pub dvsync_switch: Option<unsafe extern "C" fn(*mut sys::OH_NativeVSync, bool) -> c_int>,
    /// `@since 20`: `OH_NativeVSync_SetExpectedFrameRateRange(OH_NativeVSync*, ExpectedRateRange*)`
    pub set_expected_rate_range:
        Option<unsafe extern "C" fn(*mut sys::OH_NativeVSync, *mut ExpectedRateRange) -> c_int>,
}

#[cfg(target_env = "ohos")]
pub(crate) type ArkUiNodeHandle = *mut c_void;
#[cfg(target_env = "ohos")]
pub(crate) type ArkUiSurfaceHolder = *mut c_void;
#[cfg(target_env = "ohos")]
pub(crate) type ArkUiSurfaceCallback = *mut c_void;
#[cfg(target_env = "ohos")]
pub(crate) type ArkUiInputEvent = *mut c_void;

#[cfg(target_env = "ohos")]
pub(crate) const ARKUI_UIINPUTEVENT_TYPE_AXIS: i32 = 2;

#[cfg(target_env = "ohos")]
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) union ArkUiNumberValue {
    pub f32: f32,
    pub i32: i32,
    pub u32: u32,
}

#[cfg(target_env = "ohos")]
#[repr(C)]
pub(crate) struct ArkUiAttributeItem {
    pub value: *const ArkUiNumberValue,
    pub size: i32,
    pub string: *const c_char,
    pub object: *mut c_void,
}

#[cfg(target_env = "ohos")]
#[repr(C)]
pub(crate) struct ArkUiNativeNodeApi1 {
    pub version: i32,
    pub create_node: Option<unsafe extern "C" fn(i32) -> ArkUiNodeHandle>,
    pub dispose_node: Option<unsafe extern "C" fn(ArkUiNodeHandle)>,
    pub add_child: Option<unsafe extern "C" fn(ArkUiNodeHandle, ArkUiNodeHandle) -> i32>,
    pub remove_child: Option<unsafe extern "C" fn(ArkUiNodeHandle, ArkUiNodeHandle) -> i32>,
    pub insert_child_after:
        Option<unsafe extern "C" fn(ArkUiNodeHandle, ArkUiNodeHandle, ArkUiNodeHandle) -> i32>,
    pub insert_child_before:
        Option<unsafe extern "C" fn(ArkUiNodeHandle, ArkUiNodeHandle, ArkUiNodeHandle) -> i32>,
    pub insert_child_at: Option<unsafe extern "C" fn(ArkUiNodeHandle, ArkUiNodeHandle, i32) -> i32>,
    pub set_attribute:
        Option<unsafe extern "C" fn(ArkUiNodeHandle, i32, *const ArkUiAttributeItem) -> i32>,
}

#[cfg(target_env = "ohos")]
#[allow(
    dead_code,
    reason = "staged XComponent API 12/19/20 callbacks used across lifecycle, input, and SurfaceHolder"
)]
pub(crate) struct XComponentExtFns {
    _lib: Option<libloading::Library>,
    /// `@since 11`: `OH_NativeXComponent_SetExpectedFrameRateRange(component, range)`
    pub set_expected_rate_range:
        Option<unsafe extern "C" fn(*mut sys::OH_NativeXComponent, *mut ExpectedRateRange) -> i32>,
    /// `@since 12`: `OH_NativeXComponent_RegisterSurfaceShowCallback(component, cb)`
    pub register_surface_show: Option<
        unsafe extern "C" fn(
            *mut sys::OH_NativeXComponent,
            unsafe extern "C" fn(*mut sys::OH_NativeXComponent, *mut c_void),
        ) -> i32,
    >,
    /// `@since 12`: `OH_NativeXComponent_RegisterSurfaceHideCallback(component, cb)`
    pub register_surface_hide: Option<
        unsafe extern "C" fn(
            *mut sys::OH_NativeXComponent,
            unsafe extern "C" fn(*mut sys::OH_NativeXComponent, *mut c_void),
        ) -> i32,
    >,
    /// `@since 12`: `OH_NativeXComponent_RegisterUIInputEventCallback(component, cb, type)`
    pub register_ui_input_event: Option<
        unsafe extern "C" fn(
            *mut sys::OH_NativeXComponent,
            unsafe extern "C" fn(*mut sys::OH_NativeXComponent, ArkUiInputEvent, i32),
            i32,
        ) -> i32,
    >,
    /// `@since 20`: `OH_NativeXComponent_GetKeyEventModifierKeyStates(keyEvent, keys)`
    pub get_key_modifiers:
        Option<unsafe extern "C" fn(*mut sys::OH_NativeXComponent_KeyEvent, *mut u64) -> i32>,
}

#[cfg(target_env = "ohos")]
#[allow(dead_code, reason = "API 19+ SurfaceHolder symbols probed dynamically")]
pub(crate) struct SurfaceHolderFns {
    pub create: unsafe extern "C" fn(ArkUiNodeHandle) -> ArkUiSurfaceHolder,
    pub dispose: unsafe extern "C" fn(ArkUiSurfaceHolder),
    pub set_user_data: unsafe extern "C" fn(ArkUiSurfaceHolder, *mut c_void) -> i32,
    pub get_user_data: unsafe extern "C" fn(ArkUiSurfaceHolder) -> *mut c_void,
    pub callback_create: unsafe extern "C" fn() -> ArkUiSurfaceCallback,
    pub callback_dispose: unsafe extern "C" fn(ArkUiSurfaceCallback),
    pub set_created:
        unsafe extern "C" fn(ArkUiSurfaceCallback, unsafe extern "C" fn(ArkUiSurfaceHolder)),
    pub set_changed: unsafe extern "C" fn(
        ArkUiSurfaceCallback,
        unsafe extern "C" fn(ArkUiSurfaceHolder, u64, u64),
    ),
    pub set_destroyed:
        unsafe extern "C" fn(ArkUiSurfaceCallback, unsafe extern "C" fn(ArkUiSurfaceHolder)),
    pub set_show: Option<
        unsafe extern "C" fn(ArkUiSurfaceCallback, unsafe extern "C" fn(ArkUiSurfaceHolder)),
    >,
    pub set_hide: Option<
        unsafe extern "C" fn(ArkUiSurfaceCallback, unsafe extern "C" fn(ArkUiSurfaceHolder)),
    >,
    pub add_callback: unsafe extern "C" fn(ArkUiSurfaceHolder, ArkUiSurfaceCallback) -> i32,
    pub remove_callback: unsafe extern "C" fn(ArkUiSurfaceHolder, ArkUiSurfaceCallback) -> i32,
    pub get_native_window: unsafe extern "C" fn(ArkUiSurfaceHolder) -> *mut c_void,
    pub set_expected_rate_range:
        Option<unsafe extern "C" fn(ArkUiNodeHandle, ExpectedRateRange) -> i32>,
}

#[cfg(target_env = "ohos")]
#[allow(
    dead_code,
    reason = "API 12+ ArkUI UIInputEvent Axis & Modifier getters"
)]
pub(crate) struct UiInputEventFns {
    pub get_event_time: unsafe extern "C" fn(ArkUiInputEvent) -> i64,
    pub get_x: unsafe extern "C" fn(ArkUiInputEvent) -> f32,
    pub get_y: unsafe extern "C" fn(ArkUiInputEvent) -> f32,
    pub get_axis_action: unsafe extern "C" fn(ArkUiInputEvent) -> i32,
    pub get_vertical_axis: unsafe extern "C" fn(ArkUiInputEvent) -> f64,
    pub get_horizontal_axis: unsafe extern "C" fn(ArkUiInputEvent) -> f64,
    pub get_pinch_scale: unsafe extern "C" fn(ArkUiInputEvent) -> f64,
    pub get_modifier_states: Option<unsafe extern "C" fn(ArkUiInputEvent, *mut u64) -> i32>,
}

#[cfg(target_env = "ohos")]
#[allow(dead_code, reason = "API 12+ ArkUI_NativeNodeAPI_1 NAPI interop")]
pub(crate) struct ArkUiNativeNodeFns {
    pub query_module_interface: unsafe extern "C" fn(i32, *const c_char) -> *mut c_void,
    pub get_node_handle_from_napi:
        unsafe extern "C" fn(sys::napi_env, sys::napi_value, *mut ArkUiNodeHandle) -> i32,
}

#[cfg(target_env = "ohos")]
#[allow(dead_code, reason = "API 15+ WindowManager active C-API commands")]
pub(crate) struct WindowManagerFns {
    _lib: libloading::Library,
    pub set_status_bar_enabled: Option<unsafe extern "C" fn(i32, bool, bool) -> i32>,
    pub set_navigation_bar_enabled: Option<unsafe extern "C" fn(i32, bool, bool) -> i32>,
    pub set_keep_screen_on: Option<unsafe extern "C" fn(i32, bool) -> i32>,
    pub set_background_color: Option<unsafe extern "C" fn(i32, *const c_char) -> i32>,
    pub set_brightness: Option<unsafe extern "C" fn(i32, f32) -> i32>,
}

#[cfg(target_env = "ohos")]
pub(crate) struct DisplayManagerFns {
    _lib: libloading::Library,
    pub get_default_display_id: unsafe extern "C" fn(*mut u64) -> i32,
    pub get_default_density_pixels: unsafe extern "C" fn(*mut f32) -> i32,
    pub get_default_refresh_rate: unsafe extern "C" fn(*mut u32) -> i32,
    pub get_fold_display_mode: Option<unsafe extern "C" fn(*mut u32) -> i32>,
    pub register_display_change:
        Option<unsafe extern "C" fn(unsafe extern "C" fn(u64), *mut u32) -> i32>,
    pub unregister_display_change: Option<unsafe extern "C" fn(u32) -> i32>,
    pub register_fold_change:
        Option<unsafe extern "C" fn(unsafe extern "C" fn(u32), *mut u32) -> i32>,
    pub unregister_fold_change: Option<unsafe extern "C" fn(u32) -> i32>,
}

#[cfg(target_env = "ohos")]
#[allow(
    dead_code,
    reason = "staged NativeWindow and PurgeableMemory VTable entries used in P2/P3"
)]
pub(crate) struct NativeWindowExtFns {
    _lib: Option<libloading::Library>,
    /// `OH_NativeWindow_NativeWindowHandleOpt(window, code, ...)`
    pub handle_opt_u64: Option<unsafe extern "C" fn(*mut c_void, c_int, ...) -> i32>,
}

#[cfg(target_env = "ohos")]
#[allow(
    dead_code,
    reason = "staged PurgeableMemory VTable entries used in P2 image cache integration"
)]
pub(crate) struct PurgeableMemFns {
    _lib: libloading::Library,
    pub create: unsafe extern "C" fn(
        usize,
        unsafe extern "C" fn(*mut c_void, usize, *mut c_void) -> bool,
        *mut c_void,
    ) -> *mut c_void,
    pub destroy: unsafe extern "C" fn(*mut c_void) -> bool,
    pub begin_read: unsafe extern "C" fn(*mut c_void) -> bool,
    pub end_read: unsafe extern "C" fn(*mut c_void),
    pub get_content: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    /// Verified symbol name from `<purgeable_memory/purgeable_memory.h>` (`@since 10`).
    pub content_size: unsafe extern "C" fn(*mut c_void) -> usize,
}

#[cfg(target_env = "ohos")]
#[allow(
    dead_code,
    reason = "staged VTable fields are probed once at startup and consumed across P1..P3"
)]
pub(crate) struct OhosNdkVTable {
    pub api_level: ApiLevel,
    pub soloist: Option<DisplaySoloistFns>,
    pub vsync_ext: NativeVsyncExtFns,
    pub xcomponent_ext: XComponentExtFns,
    pub surface_holder: Option<SurfaceHolderFns>,
    pub ui_input_ext: Option<UiInputEventFns>,
    pub native_node: Option<ArkUiNativeNodeFns>,
    pub window_mgr: Option<WindowManagerFns>,
    pub display_mgr: Option<DisplayManagerFns>,
    pub native_window_ext: NativeWindowExtFns,
    pub purgeable_mem: Option<PurgeableMemFns>,
}

#[cfg(target_env = "ohos")]
// SAFETY: Function pointers loaded from immutable system `.so` libraries kept alive for `'static`.
unsafe impl Send for OhosNdkVTable {}
#[cfg(target_env = "ohos")]
// SAFETY: See `Send` impl above.
unsafe impl Sync for OhosNdkVTable {}

#[cfg(target_env = "ohos")]
impl OhosNdkVTable {
    pub(crate) fn get() -> &'static Self {
        static TABLE: OnceLock<OhosNdkVTable> = OnceLock::new();
        TABLE.get_or_init(Self::probe)
    }

    fn probe() -> Self {
        let api_level = probe_api_level();
        let soloist = probe_soloist();
        let vsync_ext = probe_vsync_ext();
        let (xcomponent_ext, surface_holder, ui_input_ext, native_node) =
            probe_xcomponent_and_arkui();
        let window_mgr = probe_window_manager();
        let display_mgr = probe_display_manager();
        let native_window_ext = probe_native_window_ext();
        let purgeable_mem = probe_purgeable_mem();

        tracing::info!(
            target: "impasto::shell",
            api = api_level.0,
            has_soloist = soloist.is_some(),
            has_vsync_window = vsync_ext.create_for_window.is_some(),
            has_dvsync = vsync_ext.dvsync_switch.is_some(),
            has_vsync_rate = vsync_ext.set_expected_rate_range.is_some(),
            has_xc_rate = xcomponent_ext.set_expected_rate_range.is_some(),
            has_surface_holder = surface_holder.is_some(),
            has_ui_input = ui_input_ext.is_some(),
            has_native_node = native_node.is_some(),
            has_window_mgr = window_mgr.is_some(),
            has_display_mgr = display_mgr.is_some(),
            "initialized OHOS NDK capability VTable"
        );

        Self {
            api_level,
            soloist,
            vsync_ext,
            xcomponent_ext,
            surface_holder,
            ui_input_ext,
            native_node,
            window_mgr,
            display_mgr,
            native_window_ext,
            purgeable_mem,
        }
    }
}

#[cfg(target_env = "ohos")]
fn probe_api_level() -> ApiLevel {
    type GetSdkApiVersionFn = unsafe extern "C" fn() -> c_int;
    // SAFETY: `libdeviceinfo_ndk.z.so` exports `OH_GetSdkApiVersion()` since API 10.
    let raw = unsafe {
        libloading::Library::new("libdeviceinfo_ndk.z.so")
            .ok()
            .and_then(|lib| {
                let sym = *lib
                    .get::<GetSdkApiVersionFn>(b"OH_GetSdkApiVersion\0")
                    .ok()?;
                Some(sym())
            })
            .unwrap_or(12)
    };
    ApiLevel(raw.max(12))
}

#[cfg(target_env = "ohos")]
fn probe_soloist() -> Option<DisplaySoloistFns> {
    // SAFETY: `libnative_display_soloist.so` is a public ArkGraphics2D NDK library (@since 12).
    unsafe {
        let lib = libloading::Library::new("libnative_display_soloist.so").ok()?;
        let create = *lib
            .get::<unsafe extern "C" fn(bool) -> *mut OH_DisplaySoloist>(
                b"OH_DisplaySoloist_Create\0",
            )
            .ok()?;
        let destroy = *lib
            .get::<unsafe extern "C" fn(*mut OH_DisplaySoloist) -> i32>(
                b"OH_DisplaySoloist_Destroy\0",
            )
            .ok()?;
        let start = *lib
            .get::<unsafe extern "C" fn(
                *mut OH_DisplaySoloist,
                OhDisplaySoloistFrameCallback,
                *mut c_void,
            ) -> i32>(b"OH_DisplaySoloist_Start\0")
            .ok()?;
        let stop = *lib
            .get::<unsafe extern "C" fn(*mut OH_DisplaySoloist) -> i32>(b"OH_DisplaySoloist_Stop\0")
            .ok()?;
        let set_expected_rate_range = *lib
            .get::<unsafe extern "C" fn(*mut OH_DisplaySoloist, *mut ExpectedRateRange) -> i32>(
                b"OH_DisplaySoloist_SetExpectedFrameRateRange\0",
            )
            .ok()?;
        Some(DisplaySoloistFns {
            _lib: lib,
            create,
            destroy,
            start,
            stop,
            set_expected_rate_range,
        })
    }
}

#[cfg(target_env = "ohos")]
fn probe_vsync_ext() -> NativeVsyncExtFns {
    // SAFETY: `libnative_vsync.so` is an API 9+ system library; newer symbols return `Err` on older OSes.
    unsafe {
        let Ok(lib) = libloading::Library::new("libnative_vsync.so") else {
            return NativeVsyncExtFns {
                _lib: None,
                create_for_window: None,
                dvsync_switch: None,
                set_expected_rate_range: None,
            };
        };
        let create_for_window = lib
            .get::<unsafe extern "C" fn(u64, *const c_char, c_uint) -> *mut sys::OH_NativeVSync>(
                b"OH_NativeVSync_Create_ForAssociatedWindow\0",
            )
            .ok()
            .map(|s| *s);
        let dvsync_switch = lib
            .get::<unsafe extern "C" fn(*mut sys::OH_NativeVSync, bool) -> c_int>(
                b"OH_NativeVSync_DVSyncSwitch\0",
            )
            .ok()
            .map(|s| *s);
        let set_expected_rate_range = lib
            .get::<unsafe extern "C" fn(*mut sys::OH_NativeVSync, *mut ExpectedRateRange) -> c_int>(
                b"OH_NativeVSync_SetExpectedFrameRateRange\0",
            )
            .ok()
            .map(|s| *s);
        NativeVsyncExtFns {
            _lib: Some(lib),
            create_for_window,
            dvsync_switch,
            set_expected_rate_range,
        }
    }
}

#[cfg(target_env = "ohos")]
fn probe_xcomponent_and_arkui() -> (
    XComponentExtFns,
    Option<SurfaceHolderFns>,
    Option<UiInputEventFns>,
    Option<ArkUiNativeNodeFns>,
) {
    // SAFETY: `libace_ndk.z.so` is an API 10+ system library; API 11/12/19/20 symbols degrade gracefully.
    unsafe {
        let Ok(lib) = libloading::Library::new("libace_ndk.z.so") else {
            return (
                XComponentExtFns {
                    _lib: None,
                    set_expected_rate_range: None,
                    register_surface_show: None,
                    register_surface_hide: None,
                    register_ui_input_event: None,
                    get_key_modifiers: None,
                },
                None,
                None,
                None,
            );
        };
        let set_expected_rate_range = lib
            .get::<unsafe extern "C" fn(*mut sys::OH_NativeXComponent, *mut ExpectedRateRange) -> i32>(
                b"OH_NativeXComponent_SetExpectedFrameRateRange\0",
            )
            .ok()
            .map(|s| *s);
        let register_surface_show = lib
            .get::<unsafe extern "C" fn(
                *mut sys::OH_NativeXComponent,
                unsafe extern "C" fn(*mut sys::OH_NativeXComponent, *mut c_void),
            ) -> i32>(b"OH_NativeXComponent_RegisterSurfaceShowCallback\0")
            .ok()
            .map(|s| *s);
        let register_surface_hide = lib
            .get::<unsafe extern "C" fn(
                *mut sys::OH_NativeXComponent,
                unsafe extern "C" fn(*mut sys::OH_NativeXComponent, *mut c_void),
            ) -> i32>(b"OH_NativeXComponent_RegisterSurfaceHideCallback\0")
            .ok()
            .map(|s| *s);
        let register_ui_input_event = lib
            .get::<unsafe extern "C" fn(
                *mut sys::OH_NativeXComponent,
                unsafe extern "C" fn(*mut sys::OH_NativeXComponent, ArkUiInputEvent, i32),
                i32,
            ) -> i32>(b"OH_NativeXComponent_RegisterUIInputEventCallback\0")
            .ok()
            .map(|s| *s);
        let get_key_modifiers = lib
            .get::<unsafe extern "C" fn(*mut sys::OH_NativeXComponent_KeyEvent, *mut u64) -> i32>(
                b"OH_NativeXComponent_GetKeyEventModifierKeyStates\0",
            )
            .ok()
            .map(|s| *s);

        let surface_holder = (|| -> Option<SurfaceHolderFns> {
            Some(SurfaceHolderFns {
                create: *lib
                    .get::<unsafe extern "C" fn(ArkUiNodeHandle) -> ArkUiSurfaceHolder>(
                        b"OH_ArkUI_SurfaceHolder_Create\0",
                    )
                    .ok()?,
                dispose: *lib
                    .get::<unsafe extern "C" fn(ArkUiSurfaceHolder)>(
                        b"OH_ArkUI_SurfaceHolder_Dispose\0",
                    )
                    .ok()?,
                set_user_data: *lib
                    .get::<unsafe extern "C" fn(ArkUiSurfaceHolder, *mut c_void) -> i32>(
                        b"OH_ArkUI_SurfaceHolder_SetUserData\0",
                    )
                    .ok()?,
                get_user_data: *lib
                    .get::<unsafe extern "C" fn(ArkUiSurfaceHolder) -> *mut c_void>(
                        b"OH_ArkUI_SurfaceHolder_GetUserData\0",
                    )
                    .ok()?,
                callback_create: *lib
                    .get::<unsafe extern "C" fn() -> ArkUiSurfaceCallback>(
                        b"OH_ArkUI_SurfaceCallback_Create\0",
                    )
                    .ok()?,
                callback_dispose: *lib
                    .get::<unsafe extern "C" fn(ArkUiSurfaceCallback)>(
                        b"OH_ArkUI_SurfaceCallback_Dispose\0",
                    )
                    .ok()?,
                set_created: *lib
                    .get::<unsafe extern "C" fn(
                        ArkUiSurfaceCallback,
                        unsafe extern "C" fn(ArkUiSurfaceHolder),
                    )>(b"OH_ArkUI_SurfaceCallback_SetSurfaceCreatedEvent\0")
                    .ok()?,
                set_changed: *lib
                    .get::<unsafe extern "C" fn(
                        ArkUiSurfaceCallback,
                        unsafe extern "C" fn(ArkUiSurfaceHolder, u64, u64),
                    )>(b"OH_ArkUI_SurfaceCallback_SetSurfaceChangedEvent\0")
                    .ok()?,
                set_destroyed: *lib
                    .get::<unsafe extern "C" fn(
                        ArkUiSurfaceCallback,
                        unsafe extern "C" fn(ArkUiSurfaceHolder),
                    )>(b"OH_ArkUI_SurfaceCallback_SetSurfaceDestroyedEvent\0")
                    .ok()?,
                set_show: lib
                    .get::<unsafe extern "C" fn(
                        ArkUiSurfaceCallback,
                        unsafe extern "C" fn(ArkUiSurfaceHolder),
                    )>(b"OH_ArkUI_SurfaceCallback_SetSurfaceShowEvent\0")
                    .ok()
                    .map(|s| *s),
                set_hide: lib
                    .get::<unsafe extern "C" fn(
                        ArkUiSurfaceCallback,
                        unsafe extern "C" fn(ArkUiSurfaceHolder),
                    )>(b"OH_ArkUI_SurfaceCallback_SetSurfaceHideEvent\0")
                    .ok()
                    .map(|s| *s),
                add_callback: *lib
                    .get::<unsafe extern "C" fn(ArkUiSurfaceHolder, ArkUiSurfaceCallback) -> i32>(
                        b"OH_ArkUI_SurfaceHolder_AddSurfaceCallback\0",
                    )
                    .ok()?,
                remove_callback: *lib
                    .get::<unsafe extern "C" fn(ArkUiSurfaceHolder, ArkUiSurfaceCallback) -> i32>(
                        b"OH_ArkUI_SurfaceHolder_RemoveSurfaceCallback\0",
                    )
                    .ok()?,
                get_native_window: *lib
                    .get::<unsafe extern "C" fn(ArkUiSurfaceHolder) -> *mut c_void>(
                        b"OH_ArkUI_XComponent_GetNativeWindow\0",
                    )
                    .ok()?,
                set_expected_rate_range: lib
                    .get::<unsafe extern "C" fn(ArkUiNodeHandle, ExpectedRateRange) -> i32>(
                        b"OH_ArkUI_XComponent_SetExpectedFrameRateRange\0",
                    )
                    .ok()
                    .map(|s| *s),
            })
        })();

        let ui_input_ext = (|| -> Option<UiInputEventFns> {
            Some(UiInputEventFns {
                get_event_time: *lib
                    .get::<unsafe extern "C" fn(ArkUiInputEvent) -> i64>(
                        b"OH_ArkUI_UIInputEvent_GetEventTime\0",
                    )
                    .ok()?,
                get_x: *lib
                    .get::<unsafe extern "C" fn(ArkUiInputEvent) -> f32>(
                        b"OH_ArkUI_PointerEvent_GetX\0",
                    )
                    .ok()?,
                get_y: *lib
                    .get::<unsafe extern "C" fn(ArkUiInputEvent) -> f32>(
                        b"OH_ArkUI_PointerEvent_GetY\0",
                    )
                    .ok()?,
                get_axis_action: *lib
                    .get::<unsafe extern "C" fn(ArkUiInputEvent) -> i32>(
                        b"OH_ArkUI_AxisEvent_GetAxisAction\0",
                    )
                    .ok()?,
                get_vertical_axis: *lib
                    .get::<unsafe extern "C" fn(ArkUiInputEvent) -> f64>(
                        b"OH_ArkUI_AxisEvent_GetVerticalAxisValue\0",
                    )
                    .ok()?,
                get_horizontal_axis: *lib
                    .get::<unsafe extern "C" fn(ArkUiInputEvent) -> f64>(
                        b"OH_ArkUI_AxisEvent_GetHorizontalAxisValue\0",
                    )
                    .ok()?,
                get_pinch_scale: *lib
                    .get::<unsafe extern "C" fn(ArkUiInputEvent) -> f64>(
                        b"OH_ArkUI_AxisEvent_GetPinchAxisScaleValue\0",
                    )
                    .ok()?,
                get_modifier_states: lib
                    .get::<unsafe extern "C" fn(ArkUiInputEvent, *mut u64) -> i32>(
                        b"OH_ArkUI_UIInputEvent_GetModifierKeyStates\0",
                    )
                    .ok()
                    .map(|s| *s),
            })
        })();

        let native_node = (|| -> Option<ArkUiNativeNodeFns> {
            Some(ArkUiNativeNodeFns {
                query_module_interface: *lib
                    .get::<unsafe extern "C" fn(i32, *const c_char) -> *mut c_void>(
                        b"OH_ArkUI_QueryModuleInterfaceByName\0",
                    )
                    .ok()?,
                get_node_handle_from_napi: *lib
                    .get::<unsafe extern "C" fn(
                        sys::napi_env,
                        sys::napi_value,
                        *mut ArkUiNodeHandle,
                    ) -> i32>(b"OH_ArkUI_GetNodeHandleFromNapiValue\0")
                    .ok()?,
            })
        })();

        (
            XComponentExtFns {
                _lib: Some(lib),
                set_expected_rate_range,
                register_surface_show,
                register_surface_hide,
                register_ui_input_event,
                get_key_modifiers,
            },
            surface_holder,
            ui_input_ext,
            native_node,
        )
    }
}

#[cfg(target_env = "ohos")]
fn probe_window_manager() -> Option<WindowManagerFns> {
    // SAFETY: `libnative_window_manager.so` is an API 15+ optional OHOS system library.
    unsafe {
        let lib = libloading::Library::new("libnative_window_manager.so").ok()?;
        let set_status_bar_enabled = lib
            .get::<unsafe extern "C" fn(i32, bool, bool) -> i32>(
                b"OH_WindowManager_SetWindowStatusBarEnabled\0",
            )
            .ok()
            .map(|s| *s);
        let set_navigation_bar_enabled = lib
            .get::<unsafe extern "C" fn(i32, bool, bool) -> i32>(
                b"OH_WindowManager_SetWindowNavigationBarEnabled\0",
            )
            .ok()
            .map(|s| *s);
        let set_keep_screen_on = lib
            .get::<unsafe extern "C" fn(i32, bool) -> i32>(
                b"OH_WindowManager_SetWindowKeepScreenOn\0",
            )
            .ok()
            .map(|s| *s);
        let set_background_color = lib
            .get::<unsafe extern "C" fn(i32, *const c_char) -> i32>(
                b"OH_WindowManager_SetWindowBackgroundColor\0",
            )
            .ok()
            .map(|s| *s);
        let set_brightness = lib
            .get::<unsafe extern "C" fn(i32, f32) -> i32>(b"OH_WindowManager_SetWindowBrightness\0")
            .ok()
            .map(|s| *s);
        Some(WindowManagerFns {
            _lib: lib,
            set_status_bar_enabled,
            set_navigation_bar_enabled,
            set_keep_screen_on,
            set_background_color,
            set_brightness,
        })
    }
}

#[cfg(target_env = "ohos")]
fn probe_display_manager() -> Option<DisplayManagerFns> {
    // SAFETY: `libnative_display_manager.so` is an API 12+ system library.
    unsafe {
        let lib = libloading::Library::new("libnative_display_manager.so").ok()?;
        let get_default_display_id = *lib
            .get::<unsafe extern "C" fn(*mut u64) -> i32>(
                b"OH_NativeDisplayManager_GetDefaultDisplayId\0",
            )
            .ok()?;
        let get_default_density_pixels = *lib
            .get::<unsafe extern "C" fn(*mut f32) -> i32>(
                b"OH_NativeDisplayManager_GetDefaultDisplayDensityPixels\0",
            )
            .ok()?;
        let get_default_refresh_rate = *lib
            .get::<unsafe extern "C" fn(*mut u32) -> i32>(
                b"OH_NativeDisplayManager_GetDefaultDisplayRefreshRate\0",
            )
            .ok()?;
        let get_fold_display_mode = lib
            .get::<unsafe extern "C" fn(*mut u32) -> i32>(
                b"OH_NativeDisplayManager_GetFoldDisplayMode\0",
            )
            .ok()
            .map(|s| *s);
        let register_display_change = lib
            .get::<unsafe extern "C" fn(unsafe extern "C" fn(u64), *mut u32) -> i32>(
                b"OH_NativeDisplayManager_RegisterDisplayChangeListener\0",
            )
            .ok()
            .map(|s| *s);
        let unregister_display_change = lib
            .get::<unsafe extern "C" fn(u32) -> i32>(
                b"OH_NativeDisplayManager_UnregisterDisplayChangeListener\0",
            )
            .ok()
            .map(|s| *s);
        let register_fold_change = lib
            .get::<unsafe extern "C" fn(unsafe extern "C" fn(u32), *mut u32) -> i32>(
                b"OH_NativeDisplayManager_RegisterFoldDisplayModeChangeListener\0",
            )
            .ok()
            .map(|s| *s);
        let unregister_fold_change = lib
            .get::<unsafe extern "C" fn(u32) -> i32>(
                b"OH_NativeDisplayManager_UnregisterFoldDisplayModeChangeListener\0",
            )
            .ok()
            .map(|s| *s);
        Some(DisplayManagerFns {
            _lib: lib,
            get_default_display_id,
            get_default_density_pixels,
            get_default_refresh_rate,
            get_fold_display_mode,
            register_display_change,
            unregister_display_change,
            register_fold_change,
            unregister_fold_change,
        })
    }
}

#[cfg(target_env = "ohos")]
fn probe_native_window_ext() -> NativeWindowExtFns {
    // SAFETY: `libnative_window.so` exports `OH_NativeWindow_NativeWindowHandleOpt` since API 8.
    unsafe {
        let Ok(lib) = libloading::Library::new("libnative_window.so") else {
            return NativeWindowExtFns {
                _lib: None,
                handle_opt_u64: None,
            };
        };
        let handle_opt_u64 = lib
            .get::<unsafe extern "C" fn(*mut c_void, c_int, ...) -> i32>(
                b"OH_NativeWindow_NativeWindowHandleOpt\0",
            )
            .ok()
            .map(|s| *s);
        NativeWindowExtFns {
            _lib: Some(lib),
            handle_opt_u64,
        }
    }
}

#[cfg(target_env = "ohos")]
fn probe_purgeable_mem() -> Option<PurgeableMemFns> {
    // SAFETY: `libpurgeable_memory_ndk.z.so` exports purgeable memory C-APIs since API 10.
    unsafe {
        let lib = libloading::Library::new("libpurgeable_memory_ndk.z.so").ok()?;
        let create = *lib
            .get::<unsafe extern "C" fn(
                usize,
                unsafe extern "C" fn(*mut c_void, usize, *mut c_void) -> bool,
                *mut c_void,
            ) -> *mut c_void>(b"OH_PurgeableMemory_Create\0")
            .ok()?;
        let destroy = *lib
            .get::<unsafe extern "C" fn(*mut c_void) -> bool>(b"OH_PurgeableMemory_Destroy\0")
            .ok()?;
        let begin_read = *lib
            .get::<unsafe extern "C" fn(*mut c_void) -> bool>(b"OH_PurgeableMemory_BeginRead\0")
            .ok()?;
        let end_read = *lib
            .get::<unsafe extern "C" fn(*mut c_void)>(b"OH_PurgeableMemory_EndRead\0")
            .ok()?;
        let get_content = *lib
            .get::<unsafe extern "C" fn(*mut c_void) -> *mut c_void>(
                b"OH_PurgeableMemory_GetContent\0",
            )
            .ok()?;
        let content_size = *lib
            .get::<unsafe extern "C" fn(*mut c_void) -> usize>(b"OH_PurgeableMemory_ContentSize\0")
            .ok()?;
        Some(PurgeableMemFns {
            _lib: lib,
            create,
            destroy,
            begin_read,
            end_read,
            get_content,
            content_size,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{ApiLevel, ExpectedRateRange};
    use crate::FrameRateHint;

    #[test]
    fn rate_range_scales_with_peak_supported_hz() {
        assert_eq!(
            ExpectedRateRange::from_hint(FrameRateHint::Interactive, 120),
            ExpectedRateRange {
                min: 60,
                max: 120,
                expected: 120,
            }
        );
        assert_eq!(
            ExpectedRateRange::from_hint(FrameRateHint::Display, 144),
            ExpectedRateRange {
                min: 60,
                max: 144,
                expected: 144,
            }
        );
        assert_eq!(
            ExpectedRateRange::from_hint(FrameRateHint::Display, 60),
            ExpectedRateRange {
                min: 60,
                max: 60,
                expected: 60,
            }
        );
        assert_eq!(
            ExpectedRateRange::from_hint(FrameRateHint::Hz60, 120),
            ExpectedRateRange {
                min: 30,
                max: 60,
                expected: 60,
            }
        );
        assert_eq!(
            ExpectedRateRange::from_hint(FrameRateHint::Hz30, 120),
            ExpectedRateRange {
                min: 24,
                max: 30,
                expected: 30,
            }
        );
        assert_eq!(
            ExpectedRateRange::from_hint(FrameRateHint::Low, 120),
            ExpectedRateRange {
                min: 10,
                max: 24,
                expected: 24,
            }
        );
        assert!(ApiLevel::API_20 > ApiLevel::API_12);
    }
}

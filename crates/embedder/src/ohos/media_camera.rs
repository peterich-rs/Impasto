//! Pure C-API HarmonyOS `OH_AVPlayer` (video & audio) and `OH_Camera` plugins backed by
//! [`super::consumer_texture::ConsumerSurfaceHandle`] for zero application-side CPU pixel copies.
//!
//! Both `libavplayer.so` + `libnative_media_core.so` and `libohcamera.so` are loaded dynamically
//! via `libloading` so `libimpasto.so`'s ELF `DT_NEEDED` remains strictly within API 12 baseline.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{Value, json};

use crate::types::PixelSize;

use super::consumer_texture::{
    ConsumerSurfaceHandle, create_consumer_slot, map_camera_preview_transform,
};

// ---- OH_AVPlayer (`libavplayer.so` + `libnative_media_core.so`) ----

#[repr(C)]
struct OH_AVPlayer {
    _opaque: [u8; 0],
}

#[repr(C)]
struct OH_AVFormat {
    _opaque: [u8; 0],
}

const AV_INFO_TYPE_EOS: i32 = 3;
const AV_INFO_TYPE_STATE_CHANGE: i32 = 4;
const AV_INFO_TYPE_POSITION_UPDATE: i32 = 5;
const AV_INFO_TYPE_RESOLUTION_CHANGE: i32 = 8;
const AV_INFO_TYPE_BUFFERING_UPDATE: i32 = 9;
const AV_INFO_TYPE_DURATION_UPDATE: i32 = 12;

const AV_SEEK_CLOSEST: i32 = 2;

type AvPlayerOnInfoCallback =
    unsafe extern "C" fn(*mut OH_AVPlayer, i32, *mut OH_AVFormat, *mut c_void);
type AvPlayerOnErrorCallback =
    unsafe extern "C" fn(*mut OH_AVPlayer, i32, *const c_char, *mut c_void);

struct AvPlayerApi {
    _av_lib: libloading::Library,
    _core_lib: libloading::Library,
    create: unsafe extern "C" fn() -> *mut OH_AVPlayer,
    set_url_source: unsafe extern "C" fn(*mut OH_AVPlayer, *const c_char) -> i32,
    set_fd_source: unsafe extern "C" fn(*mut OH_AVPlayer, i32, i64, i64) -> i32,
    set_video_surface: unsafe extern "C" fn(*mut OH_AVPlayer, *mut c_void) -> i32,
    prepare: unsafe extern "C" fn(*mut OH_AVPlayer) -> i32,
    play: unsafe extern "C" fn(*mut OH_AVPlayer) -> i32,
    pause: unsafe extern "C" fn(*mut OH_AVPlayer) -> i32,
    stop: unsafe extern "C" fn(*mut OH_AVPlayer) -> i32,
    reset: unsafe extern "C" fn(*mut OH_AVPlayer) -> i32,
    release: unsafe extern "C" fn(*mut OH_AVPlayer) -> i32,
    seek: unsafe extern "C" fn(*mut OH_AVPlayer, i32, i32) -> i32,
    set_volume: unsafe extern "C" fn(*mut OH_AVPlayer, f32, f32) -> i32,
    set_speed: unsafe extern "C" fn(*mut OH_AVPlayer, i32) -> i32,
    set_looping: unsafe extern "C" fn(*mut OH_AVPlayer, bool) -> i32,
    get_current_time: unsafe extern "C" fn(*mut OH_AVPlayer, *mut i32) -> i32,
    get_duration: unsafe extern "C" fn(*mut OH_AVPlayer, *mut i32) -> i32,
    set_on_info_callback:
        Option<unsafe extern "C" fn(*mut OH_AVPlayer, AvPlayerOnInfoCallback, *mut c_void) -> i32>,
    set_on_error_callback:
        Option<unsafe extern "C" fn(*mut OH_AVPlayer, AvPlayerOnErrorCallback, *mut c_void) -> i32>,
    avformat_get_int: unsafe extern "C" fn(*mut OH_AVFormat, *const c_char, *mut i32) -> bool,
    key_state: *const c_char,
    key_position: *const c_char,
    key_duration: *const c_char,
    key_video_width: *const c_char,
    key_video_height: *const c_char,
}

// SAFETY: Function pointers and immutable symbol pointers from loaded system libraries.
unsafe impl Send for AvPlayerApi {}
// SAFETY: See `Send` impl above.
unsafe impl Sync for AvPlayerApi {}

fn avplayer_api() -> Option<&'static AvPlayerApi> {
    static API: OnceLock<Option<AvPlayerApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: `libavplayer.so` and `libnative_media_core.so` are public OHOS API 11/12 libraries.
        unsafe {
            let av_lib = libloading::Library::new("libavplayer.so").ok()?;
            let core_lib = libloading::Library::new("libnative_media_core.so").ok()?;
            let create = *av_lib
                .get::<unsafe extern "C" fn() -> *mut OH_AVPlayer>(b"OH_AVPlayer_Create\0")
                .ok()?;
            let set_url_source = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer, *const c_char) -> i32>(
                    b"OH_AVPlayer_SetURLSource\0",
                )
                .ok()?;
            let set_fd_source = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer, i32, i64, i64) -> i32>(
                    b"OH_AVPlayer_SetFDSource\0",
                )
                .ok()?;
            let set_video_surface = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer, *mut c_void) -> i32>(
                    b"OH_AVPlayer_SetVideoSurface\0",
                )
                .ok()?;
            let prepare = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer) -> i32>(b"OH_AVPlayer_Prepare\0")
                .ok()?;
            let play = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer) -> i32>(b"OH_AVPlayer_Play\0")
                .ok()?;
            let pause = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer) -> i32>(b"OH_AVPlayer_Pause\0")
                .ok()?;
            let stop = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer) -> i32>(b"OH_AVPlayer_Stop\0")
                .ok()?;
            let reset = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer) -> i32>(b"OH_AVPlayer_Reset\0")
                .ok()?;
            let release = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer) -> i32>(b"OH_AVPlayer_Release\0")
                .ok()?;
            let seek = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer, i32, i32) -> i32>(
                    b"OH_AVPlayer_Seek\0",
                )
                .ok()?;
            let set_volume = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer, f32, f32) -> i32>(
                    b"OH_AVPlayer_SetVolume\0",
                )
                .ok()?;
            let set_speed = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer, i32) -> i32>(
                    b"OH_AVPlayer_SetPlaybackSpeed\0",
                )
                .ok()?;
            let set_looping = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer, bool) -> i32>(
                    b"OH_AVPlayer_SetLooping\0",
                )
                .ok()?;
            let get_current_time = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer, *mut i32) -> i32>(
                    b"OH_AVPlayer_GetCurrentTime\0",
                )
                .ok()?;
            let get_duration = *av_lib
                .get::<unsafe extern "C" fn(*mut OH_AVPlayer, *mut i32) -> i32>(
                    b"OH_AVPlayer_GetDuration\0",
                )
                .ok()?;
            let set_on_info_callback =
                av_lib
                    .get::<unsafe extern "C" fn(
                        *mut OH_AVPlayer,
                        AvPlayerOnInfoCallback,
                        *mut c_void,
                    ) -> i32>(b"OH_AVPlayer_SetOnInfoCallback\0")
                    .ok()
                    .map(|s| *s);
            let set_on_error_callback =
                av_lib
                    .get::<unsafe extern "C" fn(
                        *mut OH_AVPlayer,
                        AvPlayerOnErrorCallback,
                        *mut c_void,
                    ) -> i32>(b"OH_AVPlayer_SetOnErrorCallback\0")
                    .ok()
                    .map(|s| *s);
            let avformat_get_int = *core_lib
                .get::<unsafe extern "C" fn(*mut OH_AVFormat, *const c_char, *mut i32) -> bool>(
                    b"OH_AVFormat_GetIntValue\0",
                )
                .ok()?;

            let load_key = |sym: &[u8], fallback: &'static CStr| -> *const c_char {
                av_lib
                    .get::<*const *const c_char>(sym)
                    .ok()
                    .and_then(|s| {
                        let ptr = **s;
                        (!ptr.is_null()).then_some(ptr)
                    })
                    .unwrap_or_else(|| fallback.as_ptr())
            };
            let key_state = load_key(b"OH_PLAYER_STATE\0", c"state");
            let key_position = load_key(b"OH_PLAYER_CURRENT_POSITION\0", c"current_position");
            let key_duration = load_key(b"OH_PLAYER_DURATION\0", c"duration");
            let key_video_width = load_key(b"OH_PLAYER_VIDEO_WIDTH\0", c"video_width");
            let key_video_height = load_key(b"OH_PLAYER_VIDEO_HEIGHT\0", c"video_height");

            Some(AvPlayerApi {
                _av_lib: av_lib,
                _core_lib: core_lib,
                create,
                set_url_source,
                set_fd_source,
                set_video_surface,
                prepare,
                play,
                pause,
                stop,
                reset,
                release,
                seek,
                set_volume,
                set_speed,
                set_looping,
                get_current_time,
                get_duration,
                set_on_info_callback,
                set_on_error_callback,
                avformat_get_int,
                key_state,
                key_position,
                key_duration,
                key_video_width,
                key_video_height,
            })
        }
    })
    .as_ref()
}

fn map_av_state_name(raw_state: i32) -> &'static str {
    match raw_state {
        0 => "idle",
        1 => "loading",
        2 => "ready",
        3 => "playing",
        4 => "paused",
        5 => "idle",
        6 => "ended",
        8 => "error",
        _ => "idle",
    }
}

fn map_rate_to_av_speed(rate: f32) -> i32 {
    // Matches `AVPlaybackSpeed` in `<multimedia/player_framework/avplayer_base.h>`.
    const TABLE: &[(f32, i32)] = &[
        (0.125, 9),
        (0.25, 8),
        (0.5, 5),
        (0.75, 0),
        (1.0, 1),
        (1.25, 2),
        (1.5, 6),
        (1.75, 3),
        (2.0, 4),
        (3.0, 7),
    ];
    TABLE
        .iter()
        .min_by(|a, b| (a.0 - rate).abs().total_cmp(&(b.0 - rate).abs()))
        .map_or(1, |entry| entry.1)
}

struct AvCallbackState {
    topic: String,
    events: crate::plugin::os::NativeEventChannel,
    consumer: Option<ConsumerSurfaceHandle>,
    last_state: Mutex<(&'static str, u64, Option<u64>, Option<u32>, Option<u32>)>,
}

impl AvCallbackState {
    fn emit_event(
        &self,
        state: &'static str,
        pos_ms: u64,
        dur_ms: Option<u64>,
        error: Option<String>,
    ) {
        let payload = json!({
            "state": state,
            "positionMs": pos_ms,
            "durationMs": dur_ms,
            "error": error,
        });
        let _ = self.events.emit(&self.topic, &payload.to_string());
    }
}

unsafe extern "C" fn avplayer_on_info_cb(
    player: *mut OH_AVPlayer,
    info_type: i32,
    info_body: *mut OH_AVFormat,
    user_data: *mut c_void,
) {
    if user_data.is_null() {
        return;
    }
    let Some(api) = avplayer_api() else {
        return;
    };
    // SAFETY: `user_data` is a raw `Arc<AvCallbackState>` kept alive by `AvPlayerSlot` until
    // `OH_AVPlayer_Release` finishes.
    let cb_state = unsafe { &*(user_data as *const AvCallbackState) };
    let mut guard = cb_state
        .last_state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    match info_type {
        AV_INFO_TYPE_STATE_CHANGE => {
            if !info_body.is_null() {
                let mut raw_state: i32 = 0;
                // SAFETY: `info_body` is valid for this callback invocation.
                if unsafe { (api.avformat_get_int)(info_body, api.key_state, &mut raw_state) } {
                    guard.0 = map_av_state_name(raw_state);
                }
            }
            if !player.is_null() {
                let mut pos: i32 = 0;
                let mut dur: i32 = 0;
                unsafe {
                    if (api.get_current_time)(player, &mut pos) == 0 && pos >= 0 {
                        guard.1 = pos as u64;
                    }
                    if (api.get_duration)(player, &mut dur) == 0 && dur > 0 {
                        guard.2 = Some(dur as u64);
                    }
                }
            }
            let (st, pos, dur) = (guard.0, guard.1, guard.2);
            drop(guard);
            cb_state.emit_event(st, pos, dur, None);
        }
        AV_INFO_TYPE_POSITION_UPDATE => {
            if !info_body.is_null() {
                let mut pos: i32 = 0;
                if unsafe { (api.avformat_get_int)(info_body, api.key_position, &mut pos) }
                    && pos >= 0
                {
                    guard.1 = pos as u64;
                    let (st, p, d) = (guard.0, guard.1, guard.2);
                    drop(guard);
                    cb_state.emit_event(st, p, d, None);
                }
            }
        }
        AV_INFO_TYPE_DURATION_UPDATE => {
            if !info_body.is_null() {
                let mut dur: i32 = 0;
                if unsafe { (api.avformat_get_int)(info_body, api.key_duration, &mut dur) }
                    && dur > 0
                {
                    guard.2 = Some(dur as u64);
                }
            }
        }
        AV_INFO_TYPE_RESOLUTION_CHANGE => {
            if !info_body.is_null() {
                let (mut w, mut h) = (0i32, 0i32);
                let ok_w =
                    unsafe { (api.avformat_get_int)(info_body, api.key_video_width, &mut w) };
                let ok_h =
                    unsafe { (api.avformat_get_int)(info_body, api.key_video_height, &mut h) };
                if ok_w && ok_h && w > 0 && h > 0 {
                    let uw = w as u32;
                    let uh = h as u32;
                    guard.3 = Some(uw);
                    guard.4 = Some(uh);
                    if let Some(consumer) = cb_state.consumer.as_ref() {
                        consumer.update_producer_format(
                            Some(PixelSize {
                                width: uw,
                                height: uh,
                            }),
                            None,
                            1.0,
                        );
                    }
                }
            }
        }
        AV_INFO_TYPE_EOS => {
            guard.0 = "ended";
            let (st, p, d) = (guard.0, guard.1, guard.2);
            drop(guard);
            cb_state.emit_event(st, p, d, None);
        }
        AV_INFO_TYPE_BUFFERING_UPDATE => {
            let (p, d) = (guard.1, guard.2);
            drop(guard);
            cb_state.emit_event("buffering", p, d, None);
        }
        _ => {}
    }
}

unsafe extern "C" fn avplayer_on_error_cb(
    _player: *mut OH_AVPlayer,
    error_code: i32,
    error_msg: *const c_char,
    user_data: *mut c_void,
) {
    if user_data.is_null() {
        return;
    }
    let cb_state = unsafe { &*(user_data as *const AvCallbackState) };
    let msg = if error_msg.is_null() {
        format!("OH_AVPlayer error {error_code}")
    } else {
        unsafe { CStr::from_ptr(error_msg) }
            .to_string_lossy()
            .into_owned()
    };
    let (pos, dur) = {
        let mut g = cb_state
            .last_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.0 = "error";
        (g.1, g.2)
    };
    cb_state.emit_event("error", pos, dur, Some(msg));
}

struct AvPlayerSlot {
    player: *mut OH_AVPlayer,
    consumer: Option<ConsumerSurfaceHandle>,
    cb_raw: *const AvCallbackState,
    _open_fd: Option<File>,
    was_playing_before_suspend: bool,
}

// SAFETY: Access to `AvPlayerSlot` is serialized under `OhosMediaManager::players` Mutex.
unsafe impl Send for AvPlayerSlot {}

impl Drop for AvPlayerSlot {
    fn drop(&mut self) {
        if let Some(api) = avplayer_api()
            && !self.player.is_null()
        {
            // SAFETY: stop & release player before destroying consumer surface and callback state.
            unsafe {
                let _ = (api.stop)(self.player);
                let _ = (api.release)(self.player);
            }
            self.player = std::ptr::null_mut();
        }
        if let Some(consumer) = self.consumer.take() {
            consumer.destroy();
        }
        if !self.cb_raw.is_null() {
            // SAFETY: `OH_AVPlayer_Release` completed above so no callbacks can fire.
            unsafe {
                drop(Arc::from_raw(self.cb_raw));
            }
            self.cb_raw = std::ptr::null();
        }
    }
}

// ---- OH_Camera (`libohcamera.so`) ----

#[repr(C)]
struct Camera_Manager {
    _opaque: [u8; 0],
}
#[repr(C)]
struct Camera_Input {
    _opaque: [u8; 0],
}
#[repr(C)]
struct Camera_PreviewOutput {
    _opaque: [u8; 0],
}
#[repr(C)]
struct Camera_CaptureSession {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Camera_Size {
    width: u32,
    height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Camera_Profile {
    format: i32,
    size: Camera_Size,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Camera_Device {
    camera_id: *mut c_char,
    camera_position: i32,
    camera_type: i32,
    connection_type: i32,
}

#[repr(C)]
struct Camera_OutputCapability {
    preview_profiles: *mut *mut Camera_Profile,
    preview_profiles_size: u32,
    photo_profiles: *mut *mut Camera_Profile,
    photo_profiles_size: u32,
    video_profiles: *mut *mut c_void,
    video_profiles_size: u32,
    metadata_types: *mut *mut i32,
    metadata_profiles_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Camera_Point {
    x: f64,
    y: f64,
}

const CAMERA_POSITION_BACK: i32 = 1;
const CAMERA_POSITION_FRONT: i32 = 2;
const CAMERA_SCENE_NORMAL_PHOTO: i32 = 1;

struct CameraApi {
    _lib: libloading::Library,
    get_manager: unsafe extern "C" fn(*mut *mut Camera_Manager) -> i32,
    delete_manager: unsafe extern "C" fn(*mut Camera_Manager) -> i32,
    get_supported_cameras:
        unsafe extern "C" fn(*mut Camera_Manager, *mut *mut Camera_Device, *mut u32) -> i32,
    delete_supported_cameras:
        unsafe extern "C" fn(*mut Camera_Manager, *mut Camera_Device, u32) -> i32,
    get_output_capability: unsafe extern "C" fn(
        *mut Camera_Manager,
        *const Camera_Device,
        *mut *mut Camera_OutputCapability,
    ) -> i32,
    delete_output_capability:
        unsafe extern "C" fn(*mut Camera_Manager, *mut Camera_OutputCapability) -> i32,
    create_input: unsafe extern "C" fn(
        *mut Camera_Manager,
        *const Camera_Device,
        *mut *mut Camera_Input,
    ) -> i32,
    input_open: unsafe extern "C" fn(*mut Camera_Input) -> i32,
    input_close: unsafe extern "C" fn(*mut Camera_Input) -> i32,
    input_release: unsafe extern "C" fn(*mut Camera_Input) -> i32,
    create_preview_output: unsafe extern "C" fn(
        *mut Camera_Manager,
        *const Camera_Profile,
        *const c_char,
        *mut *mut Camera_PreviewOutput,
    ) -> i32,
    preview_get_rotation:
        Option<unsafe extern "C" fn(*mut Camera_PreviewOutput, c_int, *mut i32) -> i32>,
    preview_release: unsafe extern "C" fn(*mut Camera_PreviewOutput) -> i32,
    create_session:
        unsafe extern "C" fn(*mut Camera_Manager, *mut *mut Camera_CaptureSession) -> i32,
    session_set_mode: Option<unsafe extern "C" fn(*mut Camera_CaptureSession, i32) -> i32>,
    session_begin_config: unsafe extern "C" fn(*mut Camera_CaptureSession) -> i32,
    session_add_input: unsafe extern "C" fn(*mut Camera_CaptureSession, *mut Camera_Input) -> i32,
    session_add_preview:
        unsafe extern "C" fn(*mut Camera_CaptureSession, *mut Camera_PreviewOutput) -> i32,
    session_commit_config: unsafe extern "C" fn(*mut Camera_CaptureSession) -> i32,
    session_start: unsafe extern "C" fn(*mut Camera_CaptureSession) -> i32,
    session_stop: unsafe extern "C" fn(*mut Camera_CaptureSession) -> i32,
    session_release: unsafe extern "C" fn(*mut Camera_CaptureSession) -> i32,
    session_get_zoom_range:
        Option<unsafe extern "C" fn(*mut Camera_CaptureSession, *mut f32, *mut f32) -> i32>,
    session_set_zoom: Option<unsafe extern "C" fn(*mut Camera_CaptureSession, f32) -> i32>,
    session_set_flash: Option<unsafe extern "C" fn(*mut Camera_CaptureSession, i32) -> i32>,
    session_set_focus_point:
        Option<unsafe extern "C" fn(*mut Camera_CaptureSession, Camera_Point) -> i32>,
}

// SAFETY: Function pointers from immutable system `libohcamera.so`.
unsafe impl Send for CameraApi {}
// SAFETY: See `Send` impl above.
unsafe impl Sync for CameraApi {}

fn camera_api() -> Option<&'static CameraApi> {
    static API: OnceLock<Option<CameraApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: `libohcamera.so` is a public OHOS API 11/12 NDK library loaded dynamically.
        unsafe {
            let lib = libloading::Library::new("libohcamera.so").ok()?;
            Some(CameraApi {
                get_manager: *lib
                    .get::<unsafe extern "C" fn(*mut *mut Camera_Manager) -> i32>(
                        b"OH_Camera_GetCameraManager\0",
                    )
                    .ok()?,
                delete_manager: *lib
                    .get::<unsafe extern "C" fn(*mut Camera_Manager) -> i32>(
                        b"OH_Camera_DeleteCameraManager\0",
                    )
                    .ok()?,
                get_supported_cameras: *lib
                    .get::<unsafe extern "C" fn(
                        *mut Camera_Manager,
                        *mut *mut Camera_Device,
                        *mut u32,
                    ) -> i32>(b"OH_CameraManager_GetSupportedCameras\0")
                    .ok()?,
                delete_supported_cameras: *lib
                    .get::<unsafe extern "C" fn(*mut Camera_Manager, *mut Camera_Device, u32) -> i32>(
                        b"OH_CameraManager_DeleteSupportedCameras\0",
                    )
                    .ok()?,
                get_output_capability: *lib
                    .get::<unsafe extern "C" fn(
                        *mut Camera_Manager,
                        *const Camera_Device,
                        *mut *mut Camera_OutputCapability,
                    ) -> i32>(b"OH_CameraManager_GetSupportedOutputCapability\0")
                    .ok()?,
                delete_output_capability: *lib
                    .get::<unsafe extern "C" fn(
                        *mut Camera_Manager,
                        *mut Camera_OutputCapability,
                    ) -> i32>(
                        b"OH_CameraManager_DeleteSupportedCameraOutputCapability\0",
                    )
                    .ok()?,
                create_input: *lib
                    .get::<unsafe extern "C" fn(
                        *mut Camera_Manager,
                        *const Camera_Device,
                        *mut *mut Camera_Input,
                    ) -> i32>(b"OH_CameraManager_CreateCameraInput\0")
                    .ok()?,
                input_open: *lib
                    .get::<unsafe extern "C" fn(*mut Camera_Input) -> i32>(
                        b"OH_CameraInput_Open\0",
                    )
                    .ok()?,
                input_close: *lib
                    .get::<unsafe extern "C" fn(*mut Camera_Input) -> i32>(
                        b"OH_CameraInput_Close\0",
                    )
                    .ok()?,
                input_release: *lib
                    .get::<unsafe extern "C" fn(*mut Camera_Input) -> i32>(
                        b"OH_CameraInput_Release\0",
                    )
                    .ok()?,
                create_preview_output: *lib
                    .get::<unsafe extern "C" fn(
                        *mut Camera_Manager,
                        *const Camera_Profile,
                        *const c_char,
                        *mut *mut Camera_PreviewOutput,
                    ) -> i32>(b"OH_CameraManager_CreatePreviewOutput\0")
                    .ok()?,
                preview_get_rotation: lib
                    .get::<unsafe extern "C" fn(*mut Camera_PreviewOutput, c_int, *mut i32) -> i32>(
                        b"OH_PreviewOutput_GetPreviewRotation\0",
                    )
                    .ok()
                    .map(|s| *s),
                preview_release: *lib
                    .get::<unsafe extern "C" fn(*mut Camera_PreviewOutput) -> i32>(
                        b"OH_PreviewOutput_Release\0",
                    )
                    .ok()?,
                create_session: *lib
                    .get::<unsafe extern "C" fn(
                        *mut Camera_Manager,
                        *mut *mut Camera_CaptureSession,
                    ) -> i32>(b"OH_CameraManager_CreateCaptureSession\0")
                    .ok()?,
                session_set_mode: lib
                    .get::<unsafe extern "C" fn(*mut Camera_CaptureSession, i32) -> i32>(
                        b"OH_CaptureSession_SetSessionMode\0",
                    )
                    .ok()
                    .map(|s| *s),
                session_begin_config: *lib
                    .get::<unsafe extern "C" fn(*mut Camera_CaptureSession) -> i32>(
                        b"OH_CaptureSession_BeginConfig\0",
                    )
                    .ok()?,
                session_add_input: *lib
                    .get::<unsafe extern "C" fn(*mut Camera_CaptureSession, *mut Camera_Input) -> i32>(
                        b"OH_CaptureSession_AddInput\0",
                    )
                    .ok()?,
                session_add_preview: *lib
                    .get::<unsafe extern "C" fn(
                        *mut Camera_CaptureSession,
                        *mut Camera_PreviewOutput,
                    ) -> i32>(b"OH_CaptureSession_AddPreviewOutput\0")
                    .ok()?,
                session_commit_config: *lib
                    .get::<unsafe extern "C" fn(*mut Camera_CaptureSession) -> i32>(
                        b"OH_CaptureSession_CommitConfig\0",
                    )
                    .ok()?,
                session_start: *lib
                    .get::<unsafe extern "C" fn(*mut Camera_CaptureSession) -> i32>(
                        b"OH_CaptureSession_Start\0",
                    )
                    .ok()?,
                session_stop: *lib
                    .get::<unsafe extern "C" fn(*mut Camera_CaptureSession) -> i32>(
                        b"OH_CaptureSession_Stop\0",
                    )
                    .ok()?,
                session_release: *lib
                    .get::<unsafe extern "C" fn(*mut Camera_CaptureSession) -> i32>(
                        b"OH_CaptureSession_Release\0",
                    )
                    .ok()?,
                session_get_zoom_range: lib
                    .get::<unsafe extern "C" fn(*mut Camera_CaptureSession, *mut f32, *mut f32) -> i32>(
                        b"OH_CaptureSession_GetZoomRatioRange\0",
                    )
                    .ok()
                    .map(|s| *s),
                session_set_zoom: lib
                    .get::<unsafe extern "C" fn(*mut Camera_CaptureSession, f32) -> i32>(
                        b"OH_CaptureSession_SetZoomRatio\0",
                    )
                    .ok()
                    .map(|s| *s),
                session_set_flash: lib
                    .get::<unsafe extern "C" fn(*mut Camera_CaptureSession, i32) -> i32>(
                        b"OH_CaptureSession_SetFlashMode\0",
                    )
                    .ok()
                    .map(|s| *s),
                session_set_focus_point: lib
                    .get::<unsafe extern "C" fn(*mut Camera_CaptureSession, Camera_Point) -> i32>(
                        b"OH_CaptureSession_SetFocusPoint\0",
                    )
                    .ok()
                    .map(|s| *s),
                _lib: lib,
            })
        }
    })
    .as_ref()
}

struct CameraSlot {
    manager: *mut Camera_Manager,
    input: *mut Camera_Input,
    preview: *mut Camera_PreviewOutput,
    session: *mut Camera_CaptureSession,
    consumer: ConsumerSurfaceHandle,
    resolution: Option<String>,
}

// SAFETY: Serialized under `OhosMediaManager::cameras` Mutex.
unsafe impl Send for CameraSlot {}

impl CameraSlot {
    fn teardown_pipeline(&mut self) {
        if let Some(api) = camera_api() {
            // SAFETY: tear down session -> preview -> input -> manager in reverse creation order.
            unsafe {
                if !self.session.is_null() {
                    let _ = (api.session_stop)(self.session);
                    let _ = (api.session_release)(self.session);
                    self.session = std::ptr::null_mut();
                }
                if !self.preview.is_null() {
                    let _ = (api.preview_release)(self.preview);
                    self.preview = std::ptr::null_mut();
                }
                if !self.input.is_null() {
                    let _ = (api.input_close)(self.input);
                    let _ = (api.input_release)(self.input);
                    self.input = std::ptr::null_mut();
                }
                if !self.manager.is_null() {
                    let _ = (api.delete_manager)(self.manager);
                    self.manager = std::ptr::null_mut();
                }
            }
        }
    }
}

impl Drop for CameraSlot {
    fn drop(&mut self) {
        self.teardown_pipeline();
        self.consumer.destroy();
    }
}

fn pick_camera_profile(
    profiles: &[*mut Camera_Profile],
    preset: Option<&str>,
) -> Option<Camera_Profile> {
    let target_pixels: u64 = match preset.unwrap_or("high") {
        "low" => 640 * 480,
        "medium" => 1280 * 720,
        "max" => u64::MAX,
        _ => 1920 * 1080,
    };
    let mut best: Option<(u64, Camera_Profile)> = None;
    for &ptr in profiles {
        if ptr.is_null() {
            continue;
        }
        // SAFETY: `ptr` belongs to the live `Camera_OutputCapability` slice.
        let prof = unsafe { *ptr };
        if prof.size.width == 0 || prof.size.height == 0 {
            continue;
        }
        let area = u64::from(prof.size.width) * u64::from(prof.size.height);
        let dist = area.abs_diff(target_pixels);
        match best {
            Some((best_dist, _)) if dist >= best_dist => {}
            _ => best = Some((dist, prof)),
        }
    }
    best.map(|(_, p)| p)
}

fn open_camera_pipeline(
    api: &'static CameraApi,
    consumer: &ConsumerSurfaceHandle,
    front: bool,
    resolution: Option<&str>,
) -> Result<
    (
        *mut Camera_Manager,
        *mut Camera_Input,
        *mut Camera_PreviewOutput,
        *mut Camera_CaptureSession,
    ),
    String,
> {
    let mut manager: *mut Camera_Manager = std::ptr::null_mut();
    // SAFETY: `manager` out-pointer is valid.
    let st = unsafe { (api.get_manager)(&mut manager) };
    if st != 0 || manager.is_null() {
        return Err(format!("OH_Camera_GetCameraManager failed: {st}"));
    }

    let mut devices: *mut Camera_Device = std::ptr::null_mut();
    let mut count: u32 = 0;
    let st = unsafe { (api.get_supported_cameras)(manager, &mut devices, &mut count) };
    if st != 0 || devices.is_null() || count == 0 {
        unsafe {
            let _ = (api.delete_manager)(manager);
        }
        return Err(format!("no supported cameras available (status={st})"));
    }
    let slice = unsafe { std::slice::from_raw_parts(devices, count as usize) };
    let want_pos = if front {
        CAMERA_POSITION_FRONT
    } else {
        CAMERA_POSITION_BACK
    };
    let chosen = slice
        .iter()
        .copied()
        .find(|d| d.camera_position == want_pos)
        .unwrap_or(slice[0]);
    let is_front = chosen.camera_position == CAMERA_POSITION_FRONT;

    let mut cap: *mut Camera_OutputCapability = std::ptr::null_mut();
    let st = unsafe { (api.get_output_capability)(manager, &chosen, &mut cap) };
    if st != 0 || cap.is_null() {
        unsafe {
            let _ = (api.delete_supported_cameras)(manager, devices, count);
            let _ = (api.delete_manager)(manager);
        }
        return Err(format!("GetSupportedOutputCapability failed: {st}"));
    }
    let profile = {
        let cap_ref = unsafe { &*cap };
        let profiles = if !cap_ref.preview_profiles.is_null() && cap_ref.preview_profiles_size > 0 {
            unsafe {
                std::slice::from_raw_parts(
                    cap_ref.preview_profiles,
                    cap_ref.preview_profiles_size as usize,
                )
            }
        } else {
            &[]
        };
        pick_camera_profile(profiles, resolution)
    };
    unsafe {
        let _ = (api.delete_output_capability)(manager, cap);
    }
    let Some(profile) = profile else {
        unsafe {
            let _ = (api.delete_supported_cameras)(manager, devices, count);
            let _ = (api.delete_manager)(manager);
        }
        return Err("camera exposed no preview profiles".to_owned());
    };

    let mut input: *mut Camera_Input = std::ptr::null_mut();
    let st = unsafe { (api.create_input)(manager, &chosen, &mut input) };
    unsafe {
        let _ = (api.delete_supported_cameras)(manager, devices, count);
    }
    if st != 0 || input.is_null() {
        unsafe {
            let _ = (api.delete_manager)(manager);
        }
        return Err(format!("CreateCameraInput failed: {st}"));
    }
    let st = unsafe { (api.input_open)(input) };
    if st != 0 {
        unsafe {
            let _ = (api.input_release)(input);
            let _ = (api.delete_manager)(manager);
        }
        return Err(format!("CameraInput_Open failed: {st}"));
    }

    let mut preview: *mut Camera_PreviewOutput = std::ptr::null_mut();
    let st = unsafe {
        (api.create_preview_output)(
            manager,
            &profile,
            consumer.surface_id_cstr.as_ptr(),
            &mut preview,
        )
    };
    if st != 0 || preview.is_null() {
        unsafe {
            let _ = (api.input_close)(input);
            let _ = (api.input_release)(input);
            let _ = (api.delete_manager)(manager);
        }
        return Err(format!("CreatePreviewOutput failed: {st}"));
    }

    let mut cam_rot: i32 = 0;
    if let Some(get_rot) = api.preview_get_rotation {
        let _ = unsafe { get_rot(preview, 0, &mut cam_rot) };
    }
    consumer.update_producer_format(
        Some(PixelSize {
            width: profile.size.width,
            height: profile.size.height,
        }),
        Some(map_camera_preview_transform(cam_rot, is_front)),
        1.0,
    );

    let mut session: *mut Camera_CaptureSession = std::ptr::null_mut();
    let st = unsafe { (api.create_session)(manager, &mut session) };
    if st != 0 || session.is_null() {
        unsafe {
            let _ = (api.preview_release)(preview);
            let _ = (api.input_close)(input);
            let _ = (api.input_release)(input);
            let _ = (api.delete_manager)(manager);
        }
        return Err(format!("CreateCaptureSession failed: {st}"));
    }
    if let Some(set_mode) = api.session_set_mode {
        let _ = unsafe { set_mode(session, CAMERA_SCENE_NORMAL_PHOTO) };
    }
    let ok = unsafe {
        (api.session_begin_config)(session) == 0
            && (api.session_add_input)(session, input) == 0
            && (api.session_add_preview)(session, preview) == 0
            && (api.session_commit_config)(session) == 0
            && (api.session_start)(session) == 0
    };
    if !ok {
        unsafe {
            let _ = (api.session_release)(session);
            let _ = (api.preview_release)(preview);
            let _ = (api.input_close)(input);
            let _ = (api.input_release)(input);
            let _ = (api.delete_manager)(manager);
        }
        return Err("CaptureSession configure/start failed".to_owned());
    }

    Ok((manager, input, preview, session))
}

/// Owns all active pure-C `OH_AVPlayer` (video/audio) and `OH_Camera` sessions for one host.
#[derive(Default)]
pub(crate) struct OhosMediaManager {
    players: Mutex<HashMap<(bool, u64), AvPlayerSlot>>,
    cameras: Mutex<HashMap<u64, CameraSlot>>,
}

impl OhosMediaManager {
    pub(crate) fn clear(&self) {
        self.players
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.cameras
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Attempts to handle `@impasto/video/*`, `@impasto/audio/*`, or `@impasto/camera/*` via C-API.
    /// Returns `None` if the operation should fall back to ArkTS.
    pub(crate) fn try_handle(
        &self,
        operation: &str,
        payload: &str,
        poster: Option<&crate::Poster>,
        events: &crate::plugin::os::NativeEventChannel,
    ) -> Option<Result<Option<String>, String>> {
        if let Some(action) = operation.strip_prefix("@impasto/video/") {
            return self.handle_media(true, action, payload, poster, events);
        }
        if let Some(action) = operation.strip_prefix("@impasto/audio/") {
            if action == "configure" {
                return Some(Ok(None));
            }
            return self.handle_media(false, action, payload, poster, events);
        }
        if let Some(action) = operation.strip_prefix("@impasto/camera/") {
            return self.handle_camera(action, payload, poster);
        }
        None
    }

    fn handle_media(
        &self,
        is_video: bool,
        action: &str,
        payload: &str,
        poster: Option<&crate::Poster>,
        events: &crate::plugin::os::NativeEventChannel,
    ) -> Option<Result<Option<String>, String>> {
        let api = avplayer_api()?;
        let req: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
        let id = req.get("id").and_then(Value::as_u64).unwrap_or(0);
        let key = (is_video, id);

        match action {
            "create" => {
                let consumer = if is_video {
                    let tex_name = req
                        .get("texture")
                        .and_then(Value::as_str)
                        .unwrap_or("video_0")
                        .to_owned();
                    let poster = match poster {
                        Some(p) => p.clone(),
                        None => return Some(Err("engine poster not bound".to_owned())),
                    };
                    match create_consumer_slot(tex_name, None, poster) {
                        Ok(h) => Some(h),
                        Err(e) => return Some(Err(e)),
                    }
                } else {
                    None
                };

                // SAFETY: `api.create` returns a new `OH_AVPlayer*`.
                let player = unsafe { (api.create)() };
                if player.is_null() {
                    if let Some(c) = consumer {
                        c.destroy();
                    }
                    return Some(Err("OH_AVPlayer_Create returned null".to_owned()));
                }

                let namespace = if is_video {
                    "@impasto/video"
                } else {
                    "@impasto/audio"
                };
                let cb_state = Arc::new(AvCallbackState {
                    topic: format!("{namespace}/events-{id}"),
                    events: events.clone(),
                    consumer: consumer.clone(),
                    last_state: Mutex::new(("idle", 0, None, None, None)),
                });
                let cb_raw = Arc::into_raw(cb_state);
                if let Some(set_info) = api.set_on_info_callback {
                    let _ = unsafe { set_info(player, avplayer_on_info_cb, cb_raw as *mut c_void) };
                }
                if let Some(set_err) = api.set_on_error_callback {
                    let _ = unsafe { set_err(player, avplayer_on_error_cb, cb_raw as *mut c_void) };
                }

                self.players
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(
                        key,
                        AvPlayerSlot {
                            player,
                            consumer,
                            cb_raw,
                            _open_fd: None,
                            was_playing_before_suspend: false,
                        },
                    );
                Some(Ok(None))
            }
            "source" => {
                let uri = req
                    .get("value")
                    .and_then(|v| v.get("uri"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if uri.is_empty() {
                    return Some(Err(
                        r#"{"code":"invalid-source","message":"empty media uri"}"#.to_owned(),
                    ));
                }
                let mut map = self
                    .players
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(slot) = map.get_mut(&key) else {
                    return Some(Err(
                        r#"{"code":"closed","message":"player session not found"}"#.to_owned(),
                    ));
                };
                unsafe {
                    let _ = (api.reset)(slot.player);
                }
                slot._open_fd = None;

                let local_path = uri
                    .strip_prefix("file://")
                    .or_else(|| uri.starts_with('/').then_some(uri));
                let set_status = if let Some(path) = local_path {
                    let file = match File::open(path) {
                        Ok(f) => f,
                        Err(err) => {
                            return Some(Err(format!(
                                "{{\"code\":\"invalid-source\",\"message\":\"failed to open {path}: {err}\"}}"
                            )));
                        }
                    };
                    let size = file.metadata().map(|m| m.len() as i64).unwrap_or(-1);
                    let st = unsafe { (api.set_fd_source)(slot.player, file.as_raw_fd(), 0, size) };
                    slot._open_fd = Some(file);
                    st
                } else {
                    let Ok(c_url) = CString::new(uri) else {
                        return Some(Err(
                            r#"{"code":"invalid-source","message":"uri contains NUL"}"#.to_owned(),
                        ));
                    };
                    unsafe { (api.set_url_source)(slot.player, c_url.as_ptr()) }
                };
                if set_status != 0 {
                    return Some(Err(format!(
                        "{{\"code\":\"invalid-source\",\"message\":\"OH_AVPlayer set source failed: {set_status}\"}}"
                    )));
                }
                if let Some(consumer) = slot.consumer.as_ref() {
                    let st = unsafe {
                        (api.set_video_surface)(slot.player, consumer.producer_window.as_ptr())
                    };
                    if st != 0 {
                        tracing::warn!(
                            target: "impasto::shell",
                            status = st,
                            "OH_AVPlayer_SetVideoSurface returned non-zero"
                        );
                    }
                }
                let prep = unsafe { (api.prepare)(slot.player) };
                if prep != 0 {
                    return Some(Err(format!("OH_AVPlayer_Prepare failed: {prep}")));
                }
                let mut dur: i32 = 0;
                let duration_ms =
                    if unsafe { (api.get_duration)(slot.player, &mut dur) } == 0 && dur > 0 {
                        Some(dur as u64)
                    } else {
                        None
                    };
                let (w, h) = if !slot.cb_raw.is_null() {
                    let g = unsafe { &*slot.cb_raw }
                        .last_state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    (g.3, g.4)
                } else {
                    (None, None)
                };
                Some(Ok(Some(
                    json!({
                        "durationMs": duration_ms,
                        "width": w,
                        "height": h,
                    })
                    .to_string(),
                )))
            }
            "play" => {
                let map = self
                    .players
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(slot) = map.get(&key) else {
                    return Some(Err(
                        r#"{"code":"closed","message":"player closed"}"#.to_owned()
                    ));
                };
                let st = unsafe { (api.play)(slot.player) };
                if st == 0 {
                    Some(Ok(None))
                } else {
                    Some(Err(format!("OH_AVPlayer_Play failed: {st}")))
                }
            }
            "pause" => {
                let map = self
                    .players
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(slot) = map.get(&key) else {
                    return Some(Ok(None));
                };
                let _ = unsafe { (api.pause)(slot.player) };
                Some(Ok(None))
            }
            "seek" => {
                let pos_ms = req
                    .get("value")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .min(i32::MAX as u64) as i32;
                let map = self
                    .players
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(slot) = map.get(&key) else {
                    return Some(Ok(None));
                };
                let _ = unsafe { (api.seek)(slot.player, pos_ms, AV_SEEK_CLOSEST) };
                Some(Ok(None))
            }
            "volume" => {
                let vol = req
                    .get("value")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0)
                    .clamp(0.0, 1.0) as f32;
                let map = self
                    .players
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(slot) = map.get(&key) {
                    let _ = unsafe { (api.set_volume)(slot.player, vol, vol) };
                }
                Some(Ok(None))
            }
            "rate" => {
                let rate = req.get("value").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                let speed = map_rate_to_av_speed(rate);
                let map = self
                    .players
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(slot) = map.get(&key) {
                    let _ = unsafe { (api.set_speed)(slot.player, speed) };
                }
                Some(Ok(None))
            }
            "loop" => {
                let looping = req.get("value").and_then(Value::as_bool).unwrap_or(false);
                let map = self
                    .players
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(slot) = map.get(&key) {
                    let _ = unsafe { (api.set_looping)(slot.player, looping) };
                }
                Some(Ok(None))
            }
            "suspend" => {
                let suspended = req.get("value").and_then(Value::as_bool).unwrap_or(false);
                let mut map = self
                    .players
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(slot) = map.get_mut(&key) {
                    if suspended {
                        let was_playing = !slot.cb_raw.is_null()
                            && unsafe { &*slot.cb_raw }
                                .last_state
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .0
                                == "playing";
                        slot.was_playing_before_suspend = was_playing;
                        if was_playing {
                            let _ = unsafe { (api.pause)(slot.player) };
                        }
                    } else if slot.was_playing_before_suspend {
                        slot.was_playing_before_suspend = false;
                        let _ = unsafe { (api.play)(slot.player) };
                    }
                }
                Some(Ok(None))
            }
            "close" | "dispose" => {
                self.players
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&key);
                Some(Ok(None))
            }
            _ => None,
        }
    }

    fn handle_camera(
        &self,
        action: &str,
        payload: &str,
        poster: Option<&crate::Poster>,
    ) -> Option<Result<Option<String>, String>> {
        let api = camera_api()?;
        let req: Value = serde_json::from_str(payload).unwrap_or(Value::Null);
        let id = req.get("id").and_then(Value::as_u64).unwrap_or(0);

        match action {
            "open" => {
                let poster = match poster {
                    Some(p) => p.clone(),
                    None => return Some(Err("engine poster not bound".to_owned())),
                };
                let tex_name = req
                    .get("texture")
                    .and_then(Value::as_str)
                    .unwrap_or("camera_0")
                    .to_owned();
                let front = req
                    .get("options")
                    .and_then(|o| o.get("facing"))
                    .and_then(Value::as_str)
                    == Some("front");
                let resolution = req
                    .get("options")
                    .and_then(|o| o.get("resolution"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let consumer = match create_consumer_slot(tex_name, None, poster) {
                    Ok(c) => c,
                    Err(e) => return Some(Err(e)),
                };
                match open_camera_pipeline(api, &consumer, front, resolution.as_deref()) {
                    Ok((manager, input, preview, session)) => {
                        self.cameras
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .insert(
                                id,
                                CameraSlot {
                                    manager,
                                    input,
                                    preview,
                                    session,
                                    consumer,
                                    resolution,
                                },
                            );
                        Some(Ok(None))
                    }
                    Err(err) => {
                        consumer.destroy();
                        Some(Err(err))
                    }
                }
            }
            "facing" => {
                let front = req.get("value").and_then(Value::as_str) == Some("front");
                let mut map = self
                    .cameras
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(slot) = map.get_mut(&id) else {
                    return Some(Err(
                        r#"{"code":"closed","message":"camera closed"}"#.to_owned()
                    ));
                };
                slot.teardown_pipeline();
                match open_camera_pipeline(api, &slot.consumer, front, slot.resolution.as_deref()) {
                    Ok((manager, input, preview, session)) => {
                        slot.manager = manager;
                        slot.input = input;
                        slot.preview = preview;
                        slot.session = session;
                        Some(Ok(None))
                    }
                    Err(err) => Some(Err(err)),
                }
            }
            "zoom" => {
                let requested = req.get("value").and_then(Value::as_f64).unwrap_or(1.0) as f32;
                let map = self
                    .cameras
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(slot) = map.get(&id) else {
                    return Some(Err(
                        r#"{"code":"closed","message":"camera closed"}"#.to_owned()
                    ));
                };
                let mut clamped = requested;
                if let Some(get_range) = api.session_get_zoom_range {
                    let (mut min_z, mut max_z) = (1.0f32, 1.0f32);
                    if unsafe { get_range(slot.session, &mut min_z, &mut max_z) } == 0
                        && max_z >= min_z
                    {
                        clamped = requested.clamp(min_z, max_z);
                    }
                }
                if let Some(set_zoom) = api.session_set_zoom {
                    let _ = unsafe { set_zoom(slot.session, clamped) };
                }
                Some(Ok(Some(json!(clamped).to_string())))
            }
            "flash" => {
                let mode = match req.get("value").and_then(Value::as_str) {
                    Some("on") => 1,
                    Some("auto") => 2,
                    Some("torch") => 3,
                    _ => 0,
                };
                let map = self
                    .cameras
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(slot) = map.get(&id)
                    && let Some(set_flash) = api.session_set_flash
                {
                    let _ = unsafe { set_flash(slot.session, mode) };
                }
                Some(Ok(None))
            }
            "focus" => {
                let u = req.get("u").and_then(Value::as_f64).unwrap_or(0.5);
                let v = req.get("v").and_then(Value::as_f64).unwrap_or(0.5);
                let map = self
                    .cameras
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(slot) = map.get(&id)
                    && let Some(set_focus) = api.session_set_focus_point
                {
                    let _ = unsafe { set_focus(slot.session, Camera_Point { x: u, y: v }) };
                }
                Some(Ok(None))
            }
            "suspend" => {
                let suspended = req.get("value").and_then(Value::as_bool).unwrap_or(false);
                let map = self
                    .cameras
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(slot) = map.get(&id) {
                    unsafe {
                        if suspended {
                            let _ = (api.session_stop)(slot.session);
                        } else {
                            let _ = (api.session_start)(slot.session);
                        }
                    }
                }
                Some(Ok(None))
            }
            "close" | "dispose" => {
                self.cameras
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id);
                Some(Ok(None))
            }
            // Still-photo capture or unknown actions fall back to ArkTS plugin if registered.
            _ => None,
        }
    }
}

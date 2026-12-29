//! Android 4-object JNI adapter (`ImpastoRuntime` / `ImpastoWindow` /
//! `ImpastoSurface` / `ImpastoScriptContext` / `SharedStateGroup`).
//!
//! All handles are caller-owned opaque `jlong` pointers managed via
//! [`crate::ffi_handles`] with zero process-global `HOSTS`, `WINDOW_SESSIONS`,
//! or `SHARED_RUNTIME` tables.

use std::ffi::CStr;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use ::jni::objects::{Global, JObject};
use ::jni::sys::jlong;

use crate::android::adpf::AdpfHint;
use crate::android::vsync::FrameClock;
use crate::ffi_handles::{arc_clone_i64, arc_take_i64};
use crate::plugin::os::{NativeChannel, NativeEventChannel};
use crate::{
    PlatformCommand, PlatformCommandSink, Poster, RuntimeHandle, ScriptHandle, SharedStateGroup,
    SurfaceHandle, WindowHandle,
};

const FONT_FAMILY: &str = "Sans";
const FONT_PATH: &CStr = c"fonts/Sans.ttf";
const IME_SHOW: i32 = 1;
const IME_UPDATE: i32 = 2;
const IME_HIDE: i32 = 3;

mod assets;
mod bridge;
mod hardware_frame;
mod ime;
pub(crate) mod jni;
mod lifecycle;
mod services;
mod surface_state;

use assets::{AndroidAssets, AssetDecoder, load_script};
use bridge::Bridge;
use ime::{ImeCall, ImeSession, edit_event};
use lifecycle::{
    RuntimeRequest, ScriptRequest, SurfaceRequest, WindowRequest, create_runtime, create_script,
    create_surface, create_window,
};
use services::Shared;
use surface_state::{
    SurfaceState, Viewport, destroy_surface, open_surface, pixel_size, publish_metrics,
};

struct Ui {
    surface: SurfaceState,
    ime: ImeSession,
}

impl Ui {
    fn new() -> Self {
        Self {
            surface: SurfaceState::new(),
            ime: ImeSession::new(),
        }
    }
}

struct AndroidRuntimeObj {
    runtime: Arc<dyn RuntimeHandle>,
    vm: ::jni::JavaVM,
    assets: Arc<AndroidAssets>,
    document_dir: Option<String>,
    downloads_dir: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    font: Arc<OnceLock<Arc<[u8]>>>,
    adpf: Arc<AdpfHint>,
    callback: Arc<Mutex<Option<Arc<Global<JObject<'static>>>>>>,
    native_channel: NativeChannel,
    native_events: NativeEventChannel,
}

struct AndroidSharedStateGroupObj {
    group: SharedStateGroup,
}

struct AndroidWindowObj {
    window: Arc<dyn WindowHandle>,
    vm: ::jni::JavaVM,
    assets: Arc<AndroidAssets>,
    font: Arc<OnceLock<Arc<[u8]>>>,
    document_dir: Option<String>,
    adpf: Arc<AdpfHint>,
    clock: Arc<FrameClock>,
    callback: Arc<Mutex<Option<Arc<Global<JObject<'static>>>>>>,
    native_channel: NativeChannel,
    native_events: NativeEventChannel,
    back_enabled: Arc<AtomicBool>,
}

struct AndroidSurfaceObj {
    surface: Arc<dyn SurfaceHandle>,
    bridge: Arc<Bridge>,
    ui: Mutex<Ui>,
    #[cfg(debug_assertions)]
    development: Mutex<Option<crate::dev_channel::Server>>,
}

struct AndroidScriptObj {
    script: Arc<dyn ScriptHandle>,
    vm: ::jni::JavaVM,
    callback: Arc<Mutex<Option<Arc<Global<JObject<'static>>>>>>,
}

fn runtime_handle(handle: jlong) -> Option<Arc<AndroidRuntimeObj>> {
    // SAFETY: JNI caller supplies 0 or a live handle created by `nativeCreateRuntime`.
    unsafe { arc_clone_i64(handle) }
}

fn take_runtime_handle(handle: jlong) -> Option<Arc<AndroidRuntimeObj>> {
    // SAFETY: JNI caller transfers unique ownership of `runtime` handle on close.
    unsafe { arc_take_i64(handle) }
}

fn state_group_handle(handle: jlong) -> Option<Arc<AndroidSharedStateGroupObj>> {
    // SAFETY: JNI caller supplies 0 or a live handle created by `nativeCreateSharedStateGroup`.
    unsafe { arc_clone_i64(handle) }
}

fn take_state_group_handle(handle: jlong) -> Option<Arc<AndroidSharedStateGroupObj>> {
    // SAFETY: JNI caller transfers unique ownership of `group` handle on close.
    unsafe { arc_take_i64(handle) }
}

fn window_handle(handle: jlong) -> Option<Arc<AndroidWindowObj>> {
    // SAFETY: JNI caller supplies 0 or a live handle created by `nativeCreateWindow`.
    unsafe { arc_clone_i64(handle) }
}

fn take_window_handle(handle: jlong) -> Option<Arc<AndroidWindowObj>> {
    // SAFETY: JNI caller transfers unique ownership of `window` handle on close.
    unsafe { arc_take_i64(handle) }
}

fn surface_handle(handle: jlong) -> Option<Arc<AndroidSurfaceObj>> {
    // SAFETY: JNI caller supplies 0 or a live handle created by `nativeCreateSurface`.
    unsafe { arc_clone_i64(handle) }
}

fn take_surface_handle(handle: jlong) -> Option<Arc<AndroidSurfaceObj>> {
    // SAFETY: JNI caller transfers unique ownership of `surface` handle on close.
    unsafe { arc_take_i64(handle) }
}

fn script_handle(handle: jlong) -> Option<Arc<AndroidScriptObj>> {
    // SAFETY: JNI caller supplies 0 or a live handle created by `nativeCreateScriptContext`.
    unsafe { arc_clone_i64(handle) }
}

fn take_script_handle(handle: jlong) -> Option<Arc<AndroidScriptObj>> {
    // SAFETY: JNI caller transfers unique ownership of `script` handle on close.
    unsafe { arc_take_i64(handle) }
}

#[cfg(debug_assertions)]
struct SurfacePosterSink {
    surface: Weak<dyn SurfaceHandle>,
}

#[cfg(debug_assertions)]
impl PlatformCommandSink for SurfacePosterSink {
    fn post(&self, command: PlatformCommand) {
        if let Some(surface) = self.surface.upgrade() {
            surface.post_command(command);
        }
    }

    fn post_development(&self, command: PlatformCommand) -> bool {
        self.surface
            .upgrade()
            .is_some_and(|surface| surface.post_development(command))
    }
}

impl AndroidSurfaceObj {
    pub(super) fn ui<T>(&self, body: impl FnOnce(&mut Ui) -> T) -> T {
        let mut ui = self.ui.lock().unwrap_or_else(|error| error.into_inner());
        body(&mut ui)
    }

    pub(super) fn clear_pending(&self) {
        self.ui(|ui| ui.ime.pending_user = None);
    }
    #[cfg(debug_assertions)]
    pub(super) fn poster(&self) -> Poster {
        Poster::new(Arc::new(SurfacePosterSink {
            surface: Arc::downgrade(&self.surface),
        }))
    }
}

//! Android JNI adapter. `ImpastoActivity` and `ImpastoView` own the window, the surface,
//! and the input connection. The render thread owns the engine. The Android
//! surface-destroy callback waits for that thread to stop using `ANativeWindow`.

use std::collections::HashMap;
use std::ffi::CStr;
use std::sync::atomic::AtomicI64;
use std::sync::{Arc, LazyLock, Mutex};

use ::jni::sys::jlong;

use crate::android::textinput::Edit;
use crate::android::vsync::FrameClock;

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
use lifecycle::{Attach, attach, detach, release_window};
use services::Shared;
use surface_state::{
    SurfaceState, Viewport, destroy_surface, open_surface, pixel_size, publish_metrics,
};

struct Ui {
    session_ready: bool,
    surface: SurfaceState,
    ime: ImeSession,
}

impl Ui {
    fn new() -> Self {
        Self {
            session_ready: false,
            surface: SurfaceState::new(),
            ime: ImeSession::new(),
        }
    }
}

struct Host {
    link: crate::Link,
    clock: Arc<FrameClock>,
    bridge: Arc<Bridge>,
    ui: Mutex<Ui>,
    #[cfg(debug_assertions)]
    development: Mutex<Option<crate::dev_channel::Server>>,
}

static WINDOW_SESSIONS: LazyLock<Mutex<HashMap<jlong, crate::WindowSession>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static HOSTS: LazyLock<Mutex<HashMap<jlong, Arc<Host>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_HOST: AtomicI64 = AtomicI64::new(1);

fn host(handle: jlong) -> Option<Arc<Host>> {
    HOSTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&handle)
        .map(Arc::clone)
}

impl Host {
    fn ui<T>(&self, body: impl FnOnce(&mut Ui) -> T) -> T {
        let mut ui = self.ui.lock().unwrap_or_else(|error| error.into_inner());
        body(&mut ui)
    }

    fn clear_pending(&self) {
        self.ui(|ui| ui.ime.pending_user = None);
    }

    fn post_edits(&self, edits: Vec<Edit>) {
        if edits.is_empty() {
            return;
        }
        self.ui(|ui| {
            ui.ime.pending_user = Some(ui.ime.client.text());
        });
        self.link.post_batch(
            edits
                .into_iter()
                .filter_map(|edit| edit_event(edit, false).map(crate::PlatformCommand::Input)),
        );
    }
}

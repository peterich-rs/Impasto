//! N-API callback bridge from Rust engine threads to ArkTS objects, plus per-surface `Services`.

use std::ffi::{CStr, CString};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};

use crate::types::{ImeUpdate, PathVerb, PlatformViewPlacement};
use crate::{BootError, ProjectedNode, Services, SurfaceId};

use super::a11y::OhosAccessibility;
use super::assets::OhosAssets;
use super::ime::OhosImeController;
use super::main_runner::MainDispatcher;
use super::media_camera::OhosMediaManager;
use super::platform_view_sync::PlatformViewSync;
use super::sys;

pub(crate) const FONT_FAMILY: &str = "Sans";
const FONT_PATH: &CStr = c"fonts/Sans.ttf";
const SYSTEM_FONT_FALLBACKS: &[&str] = &[
    "/system/fonts/HarmonyOS_Sans.ttf",
    "/system/fonts/NotoSans[wdth,wght].ttf",
    "/system/fonts/HarmonyOS_Sans_SC.ttf",
    "/system/fonts/Roboto-Regular.ttf",
];

/// ArkTS callback object retained as a `napi_ref` and only dereferenced on the main thread.
struct JsCallbacks {
    ref_: usize,
}

impl JsCallbacks {
    fn new(env: sys::napi_env, value: sys::napi_value) -> Result<Self, String> {
        if value.is_null() {
            return Err("callbacks object was null".to_owned());
        }
        let mut ref_: sys::napi_ref = std::ptr::null_mut();
        // SAFETY: `env` and `value` are live on the ArkTS main thread.
        let status = unsafe { sys::napi_create_reference(env, value, 1, &mut ref_) };
        if status != sys::NAPI_OK || ref_.is_null() {
            return Err(format!("napi_create_reference failed: {status}"));
        }
        Ok(Self {
            ref_: ref_ as usize,
        })
    }

    fn raw(&self) -> sys::napi_ref {
        self.ref_ as sys::napi_ref
    }
}

/// Reusable thread-safe wrapper around one ArkTS callback receiver (`napi_ref`).
pub(crate) struct OhosCallbackReceiver {
    dispatcher: Arc<MainDispatcher>,
    callbacks: Mutex<Option<JsCallbacks>>,
}

impl OhosCallbackReceiver {
    pub(crate) fn new(
        env: sys::napi_env,
        callbacks_obj: sys::napi_value,
        dispatcher: Arc<MainDispatcher>,
    ) -> Result<Arc<Self>, String> {
        let callbacks = if callbacks_obj.is_null() {
            None
        } else {
            let mut ty: sys::napi_valuetype = sys::NAPI_UNDEFINED;
            // SAFETY: `env` and `callbacks_obj` are live on the main thread.
            if unsafe { sys::napi_typeof(env, callbacks_obj, &mut ty) } == sys::NAPI_OK
                && !matches!(ty, sys::NAPI_NULL | sys::NAPI_UNDEFINED)
            {
                Some(JsCallbacks::new(env, callbacks_obj)?)
            } else {
                None
            }
        };
        Ok(Arc::new(Self {
            dispatcher,
            callbacks: Mutex::new(callbacks),
        }))
    }

    pub(crate) fn release(&self) {
        let taken = self
            .callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(cb) = taken {
            let raw = cb.ref_;
            self.dispatcher.post_env(Box::new(move |env| {
                // SAFETY: `raw` is a live `napi_ref` deleted on the ArkTS main thread.
                unsafe {
                    let _ = sys::napi_delete_reference(env, raw as sys::napi_ref);
                }
            }));
        }
    }

    fn current_ref(&self) -> Option<usize> {
        self.callbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|cb| cb.raw() as usize)
    }

    pub(crate) fn invoke_on_main(
        &self,
        env: sys::napi_env,
        method: &'static CStr,
        build_args: impl FnOnce(sys::napi_env) -> Vec<sys::napi_value>,
    ) {
        let Some(cb_ref) = self.current_ref() else {
            return;
        };
        let mut receiver: sys::napi_value = std::ptr::null_mut();
        // SAFETY: `cb_ref` is checked live and we are on the ArkTS main thread.
        if unsafe { sys::napi_get_reference_value(env, cb_ref as sys::napi_ref, &mut receiver) }
            != sys::NAPI_OK
            || receiver.is_null()
        {
            return;
        }
        let mut func: sys::napi_value = std::ptr::null_mut();
        // SAFETY: `receiver` is a live JS object and `method` is a static C string.
        if unsafe { sys::napi_get_named_property(env, receiver, method.as_ptr(), &mut func) }
            != sys::NAPI_OK
            || func.is_null()
        {
            return;
        }
        let mut value_type: sys::napi_valuetype = sys::NAPI_UNDEFINED;
        // SAFETY: `func` is valid in the active handle scope.
        if unsafe { sys::napi_typeof(env, func, &mut value_type) } != sys::NAPI_OK
            || value_type != sys::NAPI_FUNCTION
        {
            return;
        }
        let args = build_args(env);
        let mut result: sys::napi_value = std::ptr::null_mut();
        // SAFETY: `receiver`, `func`, and `args` belong to `env`'s active handle scope.
        let _ = unsafe {
            sys::napi_call_function(env, receiver, func, args.len(), args.as_ptr(), &mut result)
        };
        clear_pending_exception(env);
    }

    pub(crate) fn invoke(
        self: &Arc<Self>,
        method: &'static CStr,
        build_args: impl FnOnce(sys::napi_env) -> Vec<sys::napi_value> + Send + 'static,
    ) -> bool {
        if self.current_ref().is_none() {
            return false;
        }
        let receiver = Arc::clone(self);
        self.dispatcher.post_env(Box::new(move |env| {
            receiver.invoke_on_main(env, method, build_args);
        }));
        true
    }

    pub(crate) fn dispatch_native_request(
        self: &Arc<Self>,
        id: i64,
        operation: String,
        payload: String,
    ) -> bool {
        self.invoke(c"dispatchNativeRequest", move |env| {
            vec![
                napi_bigint_i64(env, id),
                napi_string(env, &operation),
                napi_string(env, &payload),
            ]
        })
    }

    pub(crate) fn script_ready(self: &Arc<Self>, result: Result<(), BootError>) {
        if let Err(BootError::Cancelled) = result {
            return;
        }
        let status = match result {
            Ok(()) => 0,
            Err(error) => {
                sys::early_log(&format!("script boot failed: {error}"));
                i32::from(error.code())
            }
        };
        let _ = self.invoke(c"onScriptReady", move |env| vec![napi_i32(env, status)]);
    }

    pub(crate) fn set_back_enabled(self: &Arc<Self>, enabled: bool) {
        let _ = self.invoke(c"setBackEnabled", move |env| vec![napi_bool(env, enabled)]);
    }

    pub(crate) fn dispatch_back_fallback(self: &Arc<Self>) {
        let _ = self.invoke(c"dispatchBackFallback", |_| Vec::new());
    }
}

pub(crate) fn load_default_font(assets: &OhosAssets) -> Arc<[u8]> {
    if let Some(bytes) = assets.read_bytes(FONT_PATH)
        && !bytes.is_empty()
    {
        return Arc::from(bytes);
    }
    for path in SYSTEM_FONT_FALLBACKS {
        if let Ok(bytes) = std::fs::read(path)
            && !bytes.is_empty()
        {
            return Arc::from(bytes);
        }
    }
    Arc::from([])
}

/// Per-surface bridge for platform views, IME, accessibility, and first-frame callbacks.
pub(crate) struct OhosBridge {
    dispatcher: Arc<MainDispatcher>,
    receiver: Arc<OhosCallbackReceiver>,
    pub(crate) assets: Arc<OhosAssets>,
    pub(crate) document_dir: Option<PathBuf>,
    font: Arc<OnceLock<Arc<[u8]>>>,
    pub(crate) hardware_buffers: Arc<AtomicBool>,
    pub(crate) ime: Arc<OhosImeController>,
    pub(crate) a11y: Arc<OhosAccessibility>,
    pub(crate) platform_views: Arc<PlatformViewSync>,
    pub(crate) media: OhosMediaManager,
    poster: OnceLock<crate::Poster>,
}

impl OhosBridge {
    pub(crate) fn new(
        env: sys::napi_env,
        callbacks_obj: sys::napi_value,
        dispatcher: Arc<MainDispatcher>,
        assets: Arc<OhosAssets>,
        document_dir: Option<PathBuf>,
        font: Arc<OnceLock<Arc<[u8]>>>,
    ) -> Result<Arc<Self>, String> {
        let receiver = OhosCallbackReceiver::new(env, callbacks_obj, Arc::clone(&dispatcher))?;
        let ime = Arc::new(OhosImeController::new());
        let a11y = Arc::new(OhosAccessibility::new());
        let platform_views = PlatformViewSync::new();
        Ok(Arc::new(Self {
            dispatcher,
            receiver,
            assets,
            document_dir,
            font,
            hardware_buffers: Arc::default(),
            ime,
            a11y,
            platform_views,
            media: OhosMediaManager::default(),
            poster: OnceLock::new(),
        }))
    }

    pub(crate) fn bind_poster(&self, poster: crate::Poster) {
        let _ = self.poster.set(poster);
    }

    pub(crate) fn release_callbacks(&self) {
        self.receiver.release();
    }

    pub(crate) fn first_frame(self: &Arc<Self>, id: SurfaceId) {
        let raw_id = id.0 as i64;
        let _ = self.receiver.invoke(c"onFirstFrameSubmitted", move |env| {
            vec![napi_bigint_i64(env, raw_id)]
        });
    }

    pub(crate) fn finish(self: &Arc<Self>) {
        let _ = self.receiver.invoke(c"finishHost", |_| Vec::new());
    }

    pub(crate) fn place_platform_views(
        self: &Arc<Self>,
        surface: SurfaceId,
        placements: &[PlatformViewPlacement],
    ) {
        let receiver = Arc::clone(&self.receiver);
        self.platform_views.submit(
            surface,
            placements,
            &self.dispatcher,
            move |env, surf, latest| {
                receiver.invoke_on_main(env, c"placePlatformViews", |env| {
                    let json = encode_platform_views_json(latest);
                    vec![napi_bigint_i64(env, surf.0 as i64), napi_string(env, &json)]
                });
            },
        );
    }

    pub(crate) fn font_shared(&self) -> Option<Arc<[u8]>> {
        let bytes = self.font.get_or_init(|| load_default_font(&self.assets));
        if bytes.is_empty() {
            None
        } else {
            Some(Arc::clone(bytes))
        }
    }

    pub(crate) fn font_bytes(&self) -> Option<&[u8]> {
        let bytes = self.font.get_or_init(|| load_default_font(&self.assets));
        if bytes.is_empty() {
            None
        } else {
            Some(bytes.as_ref())
        }
    }
}

pub(crate) struct OhosServices(pub(crate) Arc<OhosBridge>);

impl Services for OhosServices {
    fn font(&self, family: &str) -> Option<&[u8]> {
        if family != FONT_FAMILY {
            return None;
        }
        self.0.font_bytes()
    }

    fn shared_font(&self, family: &str) -> Option<Arc<[u8]>> {
        if family != FONT_FAMILY {
            return None;
        }
        self.0.font_shared()
    }

    fn semantics(&self, update: &[ProjectedNode]) {
        self.0.a11y.update(update);
    }

    fn platform_views(&self, surface: SurfaceId, placements: &[PlatformViewPlacement]) {
        self.0.place_platform_views(surface, placements);
    }

    fn platform_view_capabilities_fn(&self) -> Option<crate::types::PlatformViewCapabilitiesFn> {
        Some(Arc::new(|_kind| crate::types::PlatformViewCapabilities {
            rect_overlay: true,
            scene_composited: false,
            accessible: true,
            interactive: true,
        }))
    }

    fn request_exit(&self) {
        self.0.finish();
    }

    fn system_font_aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[
            (
                "SansCJK",
                &[
                    "HarmonyOS Sans SC",
                    "HarmonyOS Sans TC",
                    "Noto Sans CJK SC",
                    "HYQiHei",
                ],
            ),
            (
                "sans-serif",
                &["HarmonyOS Sans", "HarmonyOS Sans SC", "Noto Sans"],
            ),
            ("system-ui", &["HarmonyOS Sans", "HarmonyOS Sans SC"]),
            (
                "Monospace",
                &[
                    "Droid Sans Mono",
                    "Noto Sans Mono",
                    "HarmonyOS Sans",
                    "monospace",
                ],
            ),
            (
                "monospace",
                &[
                    "Droid Sans Mono",
                    "Noto Sans Mono",
                    "HarmonyOS Sans",
                    "monospace",
                ],
            ),
        ]
    }

    fn apply_ime(&self, update: &ImeUpdate) {
        self.0.ime.apply(update);
    }
}

fn encode_platform_views_json(placements: &[PlatformViewPlacement]) -> String {
    let entries: Vec<serde_json::Value> = placements
        .iter()
        .map(|slot| {
            let clips: Vec<serde_json::Value> = slot
                .geometry
                .clips
                .iter()
                .map(|clip| {
                    let verbs: Vec<serde_json::Value> = clip
                        .path
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .map(|verb| match *verb {
                            PathVerb::Move(x, y) => serde_json::json!(["M", x, y]),
                            PathVerb::Line(x, y) => serde_json::json!(["L", x, y]),
                            PathVerb::Quad(ax, ay, bx, by) => {
                                serde_json::json!(["Q", ax, ay, bx, by])
                            }
                            PathVerb::Cubic(ax, ay, bx, by, cx, cy) => {
                                serde_json::json!(["C", ax, ay, bx, by, cx, cy])
                            }
                            PathVerb::Close => serde_json::json!(["Z"]),
                        })
                        .collect();
                    serde_json::json!({
                        "width": clip.width,
                        "height": clip.height,
                        "radius": clip.radius,
                        "transform": clip.transform,
                        "path": verbs,
                    })
                })
                .collect();
            let occluders: Vec<[f32; 4]> = slot
                .input_occluders
                .iter()
                .map(|r| [r.x, r.y, r.w, r.h])
                .collect();
            serde_json::json!({
                "id": slot.node.to_raw().to_string(),
                "kind": slot.kind.as_ref(),
                "rect": [slot.rect.x, slot.rect.y, slot.rect.w, slot.rect.h],
                "clip": [slot.clip.x, slot.clip.y, slot.clip.w, slot.clip.h],
                "width": slot.geometry.width,
                "height": slot.geometry.height,
                "transform": slot.geometry.transform,
                "rounded": slot.supports_rounded_overlay(),
                "interactive": slot.interactive,
                "clips": clips,
                "occluders": occluders,
            })
        })
        .collect();
    serde_json::to_string(&entries).unwrap_or_else(|_| "[]".to_owned())
}

fn clear_pending_exception(env: sys::napi_env) {
    let mut pending = false;
    // SAFETY: `env` is the active main-thread N-API environment.
    if unsafe { sys::napi_is_exception_pending(env, &mut pending) } == sys::NAPI_OK && pending {
        let mut ignored: sys::napi_value = std::ptr::null_mut();
        // SAFETY: clears pending JS exception so subsequent N-API calls remain valid.
        let _ = unsafe { sys::napi_get_and_clear_last_exception(env, &mut ignored) };
    }
}

fn napi_i32(env: sys::napi_env, value: i32) -> sys::napi_value {
    let mut out: sys::napi_value = std::ptr::null_mut();
    // SAFETY: `env` is live on the main thread.
    let _ = unsafe { sys::napi_create_int32(env, value, &mut out) };
    out
}

fn napi_bool(env: sys::napi_env, value: bool) -> sys::napi_value {
    let mut out: sys::napi_value = std::ptr::null_mut();
    // SAFETY: `env` is live on the main thread.
    let _ = unsafe { sys::napi_get_boolean(env, value, &mut out) };
    out
}

fn napi_bigint_i64(env: sys::napi_env, value: i64) -> sys::napi_value {
    let mut out: sys::napi_value = std::ptr::null_mut();
    // SAFETY: `env` is live on the main thread.
    let _ = unsafe { sys::napi_create_bigint_int64(env, value, &mut out) };
    out
}

fn napi_string(env: sys::napi_env, value: &str) -> sys::napi_value {
    let mut out: sys::napi_value = std::ptr::null_mut();
    let bytes = value.as_bytes();
    // SAFETY: `env` is live and `bytes` is valid UTF-8 of length `bytes.len()`.
    let _ =
        unsafe { sys::napi_create_string_utf8(env, bytes.as_ptr().cast(), bytes.len(), &mut out) };
    if out.is_null() {
        let empty = CString::default();
        // SAFETY: fallback empty string.
        let _ = unsafe { sys::napi_create_string_utf8(env, empty.as_ptr(), 0, &mut out) };
    }
    out
}

//! Pure C-API `OH_NativeDisplayManager` observer for live refresh rate, density, and foldable changes.

use std::sync::{Arc, LazyLock, Mutex};

/// Live display snapshot queried via `<window_manager/oh_display_manager.h>` (`@since 12`).
///
/// Note: `current_refresh_hz` reflects the *instantaneous* active refresh rate (which may drop to
/// 60Hz when LTPO idles) and must never overwrite the physical `peak_supported_hz` ceiling.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplaySnapshot {
    pub display_id: u64,
    pub density_pixels: f32,
    pub current_refresh_hz: u32,
    pub fold_mode: Option<u32>,
}

type ChangeCallback = Arc<dyn Fn(DisplaySnapshot) + Send + Sync>;

static DISPLAY_LISTENERS: LazyLock<Mutex<Vec<(u64, ChangeCallback)>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));
static NEXT_OBSERVER_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[cfg(target_env = "ohos")]
static NATIVE_HOOKS: LazyLock<Mutex<Option<NativeDisplayHooks>>> =
    LazyLock::new(|| Mutex::new(None));

#[cfg(target_env = "ohos")]
struct NativeDisplayHooks {
    display_idx: Option<u32>,
    fold_idx: Option<u32>,
}

/// Queries the current default display snapshot directly via `OH_NativeDisplayManager` C-APIs.
#[cfg(target_env = "ohos")]
pub fn query_current_display() -> Option<DisplaySnapshot> {
    let api = super::ndk::OhosNdkVTable::get().display_mgr.as_ref()?;
    let mut display_id: u64 = 0;
    let mut density_pixels: f32 = 0.0;
    let mut current_refresh_hz: u32 = 0;
    // SAFETY: stack pointers are valid writable targets for `libnative_display_manager.so`.
    unsafe {
        if (api.get_default_display_id)(&mut display_id) != 0 {
            return None;
        }
        let _ = (api.get_default_density_pixels)(&mut density_pixels);
        let _ = (api.get_default_refresh_rate)(&mut current_refresh_hz);
    }
    let fold_mode = api.get_fold_display_mode.and_then(|get_fold| {
        let mut mode: u32 = 0;
        // SAFETY: `mode` is a valid writable local.
        (unsafe { get_fold(&mut mode) } == 0).then_some(mode)
    });
    Some(DisplaySnapshot {
        display_id,
        density_pixels: if density_pixels.is_finite() && density_pixels > 0.0 {
            density_pixels
        } else {
            3.0
        },
        current_refresh_hz: if current_refresh_hz > 0 {
            current_refresh_hz
        } else {
            60
        },
        fold_mode,
    })
}

#[cfg(not(target_env = "ohos"))]
pub fn query_current_display() -> Option<DisplaySnapshot> {
    None
}

#[cfg(target_env = "ohos")]
fn broadcast_display_change() {
    let Some(snapshot) = query_current_display() else {
        return;
    };
    let callbacks: Vec<ChangeCallback> = DISPLAY_LISTENERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(_, cb)| Arc::clone(cb))
        .collect();
    for cb in callbacks {
        cb(snapshot);
    }
}

#[cfg(target_env = "ohos")]
unsafe extern "C" fn on_display_change(_display_id: u64) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(broadcast_display_change));
}

#[cfg(target_env = "ohos")]
unsafe extern "C" fn on_fold_mode_change(_fold_mode: u32) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(broadcast_display_change));
}

#[cfg(target_env = "ohos")]
fn ensure_native_hooks_registered() {
    let mut slot = NATIVE_HOOKS.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_some() {
        return;
    }
    let Some(api) = super::ndk::OhosNdkVTable::get().display_mgr.as_ref() else {
        return;
    };
    let display_idx = api.register_display_change.and_then(|register| {
        let mut idx: u32 = 0;
        // SAFETY: `on_display_change` is a static `extern "C"` callback.
        (unsafe { register(on_display_change, &mut idx) } == 0).then_some(idx)
    });
    let fold_idx = api.register_fold_change.and_then(|register| {
        let mut idx: u32 = 0;
        // SAFETY: `on_fold_mode_change` is a static `extern "C"` callback.
        (unsafe { register(on_fold_mode_change, &mut idx) } == 0).then_some(idx)
    });
    if display_idx.is_some() || fold_idx.is_some() {
        *slot = Some(NativeDisplayHooks {
            display_idx,
            fold_idx,
        });
    }
}

#[cfg(target_env = "ohos")]
fn maybe_unregister_native_hooks() {
    let empty = DISPLAY_LISTENERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty();
    if !empty {
        return;
    }
    let hooks = NATIVE_HOOKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let (Some(hooks), Some(api)) = (hooks, super::ndk::OhosNdkVTable::get().display_mgr.as_ref())
    {
        if let (Some(idx), Some(unreg)) = (hooks.display_idx, api.unregister_display_change) {
            // SAFETY: `idx` was registered by `register_display_change`.
            let _ = unsafe { unreg(idx) };
        }
        if let (Some(idx), Some(unreg)) = (hooks.fold_idx, api.unregister_fold_change) {
            // SAFETY: `idx` was registered by `register_fold_change`.
            let _ = unsafe { unreg(idx) };
        }
    }
}

/// RAII registration guard for display / fold-mode change callbacks.
pub(crate) struct OhosDisplayObserver {
    id: u64,
}

impl OhosDisplayObserver {
    pub(crate) fn subscribe(callback: ChangeCallback) -> Self {
        let id = NEXT_OBSERVER_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        DISPLAY_LISTENERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, callback));
        #[cfg(target_env = "ohos")]
        ensure_native_hooks_registered();
        Self { id }
    }
}

impl Drop for OhosDisplayObserver {
    fn drop(&mut self) {
        DISPLAY_LISTENERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _)| *id != self.id);
        #[cfg(target_env = "ohos")]
        maybe_unregister_native_hooks();
    }
}

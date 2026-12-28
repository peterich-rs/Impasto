//! Main-thread coalesced `ArkUI_NativeNodeAPI_1` PlatformView geometry synchronization.
//!
//! Strictly honors ArkUI's main-thread affinity constraint:
//! - Engine/Raster threads NEVER invoke `ArkUI_NativeNodeAPI_1::setAttribute`.
//! - Instead, [`PlatformViewSync::submit`] stores the latest `Vec<PlatformViewPlacement>` in a
//!   single-slot coalescing mailbox and schedules a deduplicated wakeup on `MainDispatcher`.
//! - On the ArkTS UI main thread, if the active PlatformView ID set matches the registered
//!   `ArkUI_NodeHandle` map, changed geometry attributes (`NODE_POSITION`, `NODE_WIDTH`,
//!   `NODE_HEIGHT`, `NODE_HIT_TEST_BEHAVIOR`, `NODE_TRANSFORM`) are applied directly via C-API
//!   with **zero JSON serialization, zero N-API JS allocations, and zero ArkTS `@State` rebuilds**.
//! - Only structural mount/unmount transitions fall back to the ArkTS `placePlatformViews` hook.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::SurfaceId;
use crate::types::PlatformViewPlacement;

/// Last-applied geometry cached per registered `ArkUI_NodeHandle` for field-level diffing.
#[derive(Clone, Copy, Debug, PartialEq)]
struct AppliedGeometry {
    rect: [f32; 4],
    interactive: bool,
    transform: [f32; 6],
}

#[cfg(target_env = "ohos")]
mod runtime {
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use super::*;
    use crate::ohos::main_runner::MainDispatcher;
    use crate::ohos::ndk::{
        ArkUiAttributeItem, ArkUiNativeNodeApi1, ArkUiNodeHandle, ArkUiNumberValue, OhosNdkVTable,
    };
    use crate::ohos::sys;

    // `<arkui/native_interface.h>` `ArkUI_NativeAPIVariantKind::ARKUI_NATIVE_NODE = 0`.
    const ARKUI_NATIVE_NODE: i32 = 0;
    // `<arkui/native_node.h>` `ArkUI_NodeAttributeType` constants verified against SDK sysroot.
    const NODE_WIDTH: i32 = 0;
    const NODE_HEIGHT: i32 = 1;
    const NODE_TRANSFORM: i32 = 25;
    const NODE_HIT_TEST_BEHAVIOR: i32 = 26;
    const NODE_POSITION: i32 = 27;
    // `<arkui/native_type.h>` `ArkUI_HitTestMode`.
    const ARKUI_HIT_TEST_MODE_DEFAULT: i32 = 0;
    const ARKUI_HIT_TEST_MODE_NONE: i32 = 3;

    struct RegisteredNode {
        handle: usize,
        last: Option<AppliedGeometry>,
    }

    pub(crate) struct PlatformViewSync {
        pending: Mutex<Option<(SurfaceId, Vec<PlatformViewPlacement>)>>,
        scheduled: AtomicBool,
        nodes: Mutex<HashMap<String, RegisteredNode>>,
    }

    impl PlatformViewSync {
        pub(crate) fn new() -> Arc<Self> {
            Arc::new(Self {
                pending: Mutex::new(None),
                scheduled: AtomicBool::new(false),
                nodes: Mutex::new(HashMap::new()),
            })
        }

        /// Registers a mounted ArkTS `FrameNode`'s native handle (called on the ArkTS main thread).
        pub(crate) fn register_node_from_napi(
            &self,
            env: sys::napi_env,
            id: String,
            frame_node_val: sys::napi_value,
        ) -> bool {
            let Some(native_node) = OhosNdkVTable::get().native_node.as_ref() else {
                return false;
            };
            let mut handle: ArkUiNodeHandle = std::ptr::null_mut();
            // SAFETY: called on the ArkTS UI main thread with a live `FrameNode` napi_value.
            let status = unsafe {
                (native_node.get_node_handle_from_napi)(env, frame_node_val, &mut handle)
            };
            let Some(nn) = (status == 0).then(|| NonNull::new(handle)).flatten() else {
                return false;
            };
            self.nodes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    id,
                    RegisteredNode {
                        handle: nn.as_ptr() as usize,
                        last: None,
                    },
                );
            true
        }

        /// Unregisters a disposed `FrameNode` handle (called on the ArkTS main thread).
        pub(crate) fn unregister_node(&self, id: &str) {
            self.nodes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(id);
        }

        pub(crate) fn clear(&self) {
            self.nodes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            *self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }

        /// Coalesces `placements` into the single-slot mailbox and posts at most one main-thread drain.
        pub(crate) fn submit<F>(
            self: &Arc<Self>,
            surface: SurfaceId,
            placements: &[PlatformViewPlacement],
            dispatcher: &Arc<MainDispatcher>,
            fallback_js: F,
        ) where
            F: FnOnce(sys::napi_env, SurfaceId, &[PlatformViewPlacement]) + Send + 'static,
        {
            {
                let mut slot = self
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *slot = Some((surface, placements.to_vec()));
            }
            if self.scheduled.swap(true, Ordering::AcqRel) {
                return;
            }
            let sync = Arc::clone(self);
            dispatcher.post_env(Box::new(move |env| {
                sync.scheduled.store(false, Ordering::Release);
                let Some((surf, latest)) = sync
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                else {
                    return;
                };
                if !sync.try_apply_native_on_main(&latest) {
                    fallback_js(env, surf, &latest);
                }
            }));
        }

        /// Applies field-level geometry diffs directly via `ArkUI_NativeNodeAPI_1::setAttribute`
        /// on the ArkTS UI main thread. Returns `false` if structural mount/unmount needs ArkTS.
        fn try_apply_native_on_main(&self, placements: &[PlatformViewPlacement]) -> bool {
            let Some(native_node) = OhosNdkVTable::get().native_node.as_ref() else {
                return false;
            };
            let mut nodes = self
                .nodes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if placements.len() != nodes.len()
                || !placements
                    .iter()
                    .all(|p| nodes.contains_key(&p.node.to_raw().to_string()))
            {
                return false;
            }
            if placements.is_empty() {
                return true;
            }
            // SAFETY: querying `ArkUI_NativeNodeAPI_1` on the ArkTS UI main thread.
            let raw_api = unsafe {
                (native_node.query_module_interface)(
                    ARKUI_NATIVE_NODE,
                    c"ArkUI_NativeNodeAPI_1".as_ptr(),
                )
            };
            if raw_api.is_null() {
                return false;
            }
            // SAFETY: `ArkUI_NativeNodeAPI_1` layout matches `<arkui/native_node.h>`.
            let api = unsafe { &*(raw_api as *const ArkUiNativeNodeApi1) };
            let Some(set_attr) = api.set_attribute else {
                return false;
            };

            for p in placements {
                let id = p.node.to_raw().to_string();
                let Some(entry) = nodes.get_mut(&id) else {
                    return false;
                };
                let next = AppliedGeometry {
                    rect: [p.rect.x, p.rect.y, p.rect.w, p.rect.h],
                    interactive: p.interactive,
                    transform: p.geometry.transform,
                };
                let prev = entry.last;
                let node = entry.handle as *mut c_void;

                if prev.is_none_or(|g| g.rect[0] != next.rect[0] || g.rect[1] != next.rect[1]) {
                    let vals = [
                        ArkUiNumberValue { f32: next.rect[0] },
                        ArkUiNumberValue { f32: next.rect[1] },
                    ];
                    let item = ArkUiAttributeItem {
                        value: vals.as_ptr(),
                        size: 2,
                        string: std::ptr::null(),
                        object: std::ptr::null_mut(),
                    };
                    // SAFETY: running on ArkTS main thread with registered `ArkUI_NodeHandle`.
                    unsafe {
                        let _ = set_attr(node, NODE_POSITION, &item);
                    }
                }
                if prev.is_none_or(|g| g.rect[2] != next.rect[2]) {
                    let val = ArkUiNumberValue {
                        f32: next.rect[2].max(0.0),
                    };
                    let item = ArkUiAttributeItem {
                        value: &val,
                        size: 1,
                        string: std::ptr::null(),
                        object: std::ptr::null_mut(),
                    };
                    unsafe {
                        let _ = set_attr(node, NODE_WIDTH, &item);
                    }
                }
                if prev.is_none_or(|g| g.rect[3] != next.rect[3]) {
                    let val = ArkUiNumberValue {
                        f32: next.rect[3].max(0.0),
                    };
                    let item = ArkUiAttributeItem {
                        value: &val,
                        size: 1,
                        string: std::ptr::null(),
                        object: std::ptr::null_mut(),
                    };
                    unsafe {
                        let _ = set_attr(node, NODE_HEIGHT, &item);
                    }
                }
                if prev.is_none_or(|g| g.interactive != next.interactive) {
                    let val = ArkUiNumberValue {
                        i32: if next.interactive {
                            ARKUI_HIT_TEST_MODE_DEFAULT
                        } else {
                            ARKUI_HIT_TEST_MODE_NONE
                        },
                    };
                    let item = ArkUiAttributeItem {
                        value: &val,
                        size: 1,
                        string: std::ptr::null(),
                        object: std::ptr::null_mut(),
                    };
                    unsafe {
                        let _ = set_attr(node, NODE_HIT_TEST_BEHAVIOR, &item);
                    }
                }
                if prev.is_none_or(|g| g.transform != next.transform) {
                    // Column-major 4x4 matrix from 2D affine `[a, b, c, d, tx, ty]`.
                    let t = next.transform;
                    let m = [
                        ArkUiNumberValue { f32: t[0] },
                        ArkUiNumberValue { f32: t[1] },
                        ArkUiNumberValue { f32: 0.0 },
                        ArkUiNumberValue { f32: 0.0 },
                        ArkUiNumberValue { f32: t[2] },
                        ArkUiNumberValue { f32: t[3] },
                        ArkUiNumberValue { f32: 0.0 },
                        ArkUiNumberValue { f32: 0.0 },
                        ArkUiNumberValue { f32: 0.0 },
                        ArkUiNumberValue { f32: 0.0 },
                        ArkUiNumberValue { f32: 1.0 },
                        ArkUiNumberValue { f32: 0.0 },
                        ArkUiNumberValue { f32: t[4] },
                        ArkUiNumberValue { f32: t[5] },
                        ArkUiNumberValue { f32: 0.0 },
                        ArkUiNumberValue { f32: 1.0 },
                    ];
                    let item = ArkUiAttributeItem {
                        value: m.as_ptr(),
                        size: 16,
                        string: std::ptr::null(),
                        object: std::ptr::null_mut(),
                    };
                    unsafe {
                        let _ = set_attr(node, NODE_TRANSFORM, &item);
                    }
                }
                entry.last = Some(next);
            }
            true
        }
    }
}

#[cfg(target_env = "ohos")]
pub(crate) use runtime::PlatformViewSync;

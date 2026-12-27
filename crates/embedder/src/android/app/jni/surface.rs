//! Surface, display, viewport metrics, and vsync JNI entrypoints.

use std::ptr::NonNull;

use crate::FrameToken;
use jni::EnvUnowned;
use jni::objects::{JIntArray, JObject};
use jni::sys::{jboolean, jint, jlong};
use ndk::native_window::NativeWindow;

use super::{jni_guard, with_env};
use crate::android::app::{
    Viewport, destroy_surface, host, open_surface, pixel_size, publish_metrics,
};

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeIsCurrentSurface(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    surface: jlong,
) -> jboolean {
    jni_guard(|| {
        host(handle).is_some_and(|host| {
            host.ui(|ui| {
                ui.surface.window.as_ref().and_then(|window| window.id)
                    == Some(crate::SurfaceId(surface as u64))
            })
        })
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowDisplay<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
    display_id: jint,
    refresh_rate: f32,
    density: f32,
    features: JIntArray<'local>,
) {
    use crate::types::{DisplayFeature, DisplayFeatureKind, FoldPosture, WindowDisplay};
    let Some(host) = host(handle) else { return };
    let features = with_env(&mut env, |env| {
        if features.is_null() {
            return Ok(Vec::new());
        }
        let length = features.len(env)?;
        if length > 224 || length % 7 != 0 || !density.is_finite() || density <= 0.0 {
            return Ok(Vec::new());
        }
        let mut values = vec![0; length];
        features.get_region(env, 0, &mut values)?;
        Ok(values
            .chunks_exact(7)
            .filter_map(|feature| {
                let [x, y, w, h, kind, posture, separating] = *feature else {
                    return None;
                };
                if x < 0 || y < 0 || w < 0 || h < 0 || (w == 0 && h == 0) {
                    return None;
                }
                Some(DisplayFeature {
                    bounds: crate::types::Rect {
                        x: x as f32 / density,
                        y: y as f32 / density,
                        w: w as f32 / density,
                        h: h as f32 / density,
                    },
                    kind: match kind {
                        1 => DisplayFeatureKind::Fold,
                        2 => DisplayFeatureKind::Hinge,
                        3 => DisplayFeatureKind::Cutout,
                        _ => return None,
                    },
                    posture: match posture {
                        1 => Some(FoldPosture::Flat),
                        2 => Some(FoldPosture::HalfOpened),
                        _ => None,
                    },
                    separating: separating != 0,
                })
            })
            .collect())
    });
    host.link
        .post(crate::PlatformCommand::WindowDisplay(WindowDisplay {
            display_id: (display_id >= 0).then_some(display_id),
            refresh_rate: (refresh_rate.is_finite() && refresh_rate > 0.0).then_some(refresh_rate),
            features,
        }));
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceCreated<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
    surface: JObject<'local>,
) -> jboolean {
    with_env(&mut env, |env| {
        let Some(host) = host(handle) else {
            return Ok(false);
        };
        // SAFETY: The Kotlin holder supplies a live Surface. Android returns an acquired reference.
        let raw =
            unsafe { ndk_sys::ANativeWindow_fromSurface(env.get_raw().cast(), surface.as_raw()) };
        let Some(ptr) = NonNull::new(raw) else {
            tracing::error!(target: "impasto::shell", "surface produced no native window");
            return Ok(false);
        };
        // SAFETY: The acquired reference is owned by this wrapper until the renderer releases it.
        let window = unsafe { NativeWindow::from_ptr(ptr) };
        open_surface(&host, window);
        Ok(true)
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceChanged(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    width: jint,
    height: jint,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        host.ui(|ui| {
            let pixels = pixel_size(width, height);
            if let Some(window) = ui.surface.window.as_mut()
                && pixels != window.pixels
            {
                window.pixels = pixels;
            }
        });
        publish_metrics(&host);
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSurfaceDestroyed(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        destroy_surface(&host);
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeMetrics(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    width: jint,
    height: jint,
    density: f32,
    pad_left: jint,
    pad_top: jint,
    pad_right: jint,
    pad_bottom: jint,
    ime_left: jint,
    ime_top: jint,
    ime_right: jint,
    ime_bottom: jint,
    gesture_left: jint,
    gesture_top: jint,
    gesture_right: jint,
    gesture_bottom: jint,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        let dismissed = host.ui(|ui| {
            let dismissed = ui.ime.ime_bottom > 0 && ime_bottom == 0;
            ui.ime.ime_bottom = ime_bottom;
            ui.surface.viewport = Some(Viewport {
                width_px: width,
                height_px: height,
                density,
                pad_left,
                pad_top,
                pad_right,
                pad_bottom,
                ime_left,
                ime_top,
                ime_right,
                ime_bottom,
                gestures: [gesture_left, gesture_top, gesture_right, gesture_bottom],
            });
            dismissed
        });
        if dismissed {
            host.link.post(crate::PlatformCommand::ImeDismissed);
        }
        publish_metrics(&host);
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeOnVsync(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    token: jlong,
    frame_time_nanos: jlong,
    target_nanos: jlong,
    interval_nanos: jlong,
) -> jlong {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return 0;
        };
        host.clock.on_vsync(
            FrameToken(token as u64),
            frame_time_nanos,
            target_nanos,
            interval_nanos,
        ) as jlong
    })
}

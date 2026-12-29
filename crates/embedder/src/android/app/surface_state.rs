//! Android native window, viewport metrics, and surface lifecycle coordination.

use crate::types::{Metrics, Rect};
use crate::{FramePerformanceHint, NativePtr, PlatformCommand, SurfaceId, SurfaceTarget};
use ndk::native_window::NativeWindow;

use super::AndroidSurfaceObj;
use crate::android::insets::{insets_in_points, scene_point};

pub(super) struct Viewport {
    pub(super) x_px: f32,
    pub(super) y_px: f32,
    pub(super) width_px: i32,
    pub(super) height_px: i32,
    pub(super) density: f32,
    pub(super) pad_left: i32,
    pub(super) pad_top: i32,
    pub(super) pad_right: i32,
    pub(super) pad_bottom: i32,
    pub(super) ime_left: i32,
    pub(super) ime_top: i32,
    pub(super) ime_right: i32,
    pub(super) ime_bottom: i32,
    pub(super) gestures: [i32; 4],
}

pub(super) struct Window {
    pub(super) native: NativeWindow,
    pub(super) id: Option<SurfaceId>,
    pub(super) pixels: crate::types::PixelSize,
}

pub(super) struct SurfaceState {
    pub(super) window: Option<Window>,
    pub(super) viewport: Option<Viewport>,
}

impl SurfaceState {
    pub(super) fn new() -> Self {
        Self {
            window: None,
            viewport: None,
        }
    }
}

pub(super) fn destroy_surface(surface: &AndroidSurfaceObj) {
    surface.bridge.adpf.set_active(false);
    let Some(window) = surface.ui(|ui| ui.surface.window.take()) else {
        return;
    };
    if let Some(id) = window.id {
        let _trace =
            tracing::debug_span!(target: "impasto::shell", "android_surface_destroy").entered();
        let wait = surface.surface.begin_destroy_native_surface(id);
        // SurfaceHolder permits the producer to be torn down once its callback returns.
        wait.wait(id);
    }
}

pub(super) fn open_surface(surface: &AndroidSurfaceObj, window: NativeWindow) {
    destroy_surface(surface);
    surface.bridge.adpf.set_active(true);
    let width = window.width();
    let height = window.height();
    surface.ui(|ui| {
        ui.surface.window = Some(Window {
            native: window,
            id: None,
            pixels: pixel_size(width, height),
        });
    });
    publish_metrics(surface);
}

/// Opens a drawable as soon as both its native window and logical viewport are ready.
fn post_ready(surface: &AndroidSurfaceObj) -> bool {
    let ready = surface.ui(|ui| {
        let window = ui.surface.window.as_mut()?;
        if window.id.is_some() || !window.pixels.is_usable() {
            return None;
        }
        let viewport = ui.surface.viewport.as_ref()?;
        let metrics = metrics_of(viewport)?;
        let bounds = bounds_of(viewport, metrics);
        let id = SurfaceId::fresh();
        window.id = Some(id);
        Some((
            bounds,
            SurfaceTarget {
                id,
                layer: NativePtr(window.native.ptr().as_ptr().cast()),
                metrics,
                pixels: window.pixels,
            },
        ))
    });
    if let Some((bounds, target)) = ready {
        surface
            .surface
            .update_bounds_in_window(bounds, target.pixels);
        surface.surface.native_surface_ready(target);
        true
    } else {
        false
    }
}

fn bounds_of(viewport: &Viewport, metrics: Metrics) -> Rect {
    let (x, y) = scene_point(viewport.x_px, viewport.y_px, viewport.density).unwrap_or((0.0, 0.0));
    Rect {
        x,
        y,
        w: metrics.width,
        h: metrics.height,
    }
}

fn metrics_of(viewport: &Viewport) -> Option<Metrics> {
    let (width, height) = scene_point(
        viewport.width_px as f32,
        viewport.height_px as f32,
        viewport.density,
    )?;
    let (pad_left, pad_top, pad_right, pad_bottom) = insets_in_points(
        viewport.pad_left,
        viewport.pad_top,
        viewport.pad_right,
        viewport.pad_bottom,
        viewport.density,
    )?;
    let (ime_left, ime_top, ime_right, ime_bottom) = insets_in_points(
        viewport.ime_left,
        viewport.ime_top,
        viewport.ime_right,
        viewport.ime_bottom,
        viewport.density,
    )?;
    let mut metrics = Metrics::from_insets(
        width,
        height,
        viewport.density,
        crate::types::Insets {
            left: pad_left,
            top: pad_top,
            right: pad_right,
            bottom: pad_bottom,
        },
        crate::types::Insets {
            left: ime_left,
            top: ime_top,
            right: ime_right,
            bottom: ime_bottom,
        },
    );
    let [left, top, right, bottom] = viewport.gestures;
    let (left, top, right, bottom) = insets_in_points(left, top, right, bottom, viewport.density)?;
    metrics.system_gesture_insets = crate::types::Insets {
        left,
        top,
        right,
        bottom,
    };
    Some(metrics)
}

pub(super) fn publish_metrics(surface: &AndroidSurfaceObj) {
    if post_ready(surface) {
        return;
    }
    let (id, bounds, metrics, pixels) = surface.ui(|ui| {
        let Some(viewport) = ui.surface.viewport.as_ref() else {
            return (None, None, None, None);
        };
        let Some(metrics) = metrics_of(viewport) else {
            return (None, None, None, None);
        };
        let bounds = bounds_of(viewport, metrics);
        let Some(window) = ui.surface.window.as_ref() else {
            return (None, Some(bounds), Some(metrics), None);
        };
        (window.id, Some(bounds), Some(metrics), Some(window.pixels))
    });
    if let (Some(bounds), Some(metrics)) = (bounds, metrics) {
        let px = pixels.unwrap_or_else(|| crate::pixel_size(metrics));
        surface.surface.update_bounds_in_window(bounds, px);
        if let Some(id) = id {
            surface
                .surface
                .post_command(PlatformCommand::SurfaceChanged {
                    id,
                    metrics,
                    pixels: px,
                });
        }
    }
}

pub(super) fn pixel_size(width: i32, height: i32) -> crate::types::PixelSize {
    crate::types::PixelSize {
        width: u32::try_from(width).unwrap_or(0),
        height: u32::try_from(height).unwrap_or(0),
    }
}

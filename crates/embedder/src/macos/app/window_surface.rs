use crate::PlatformCommand as Command;
use crate::types::Rect;
use crate::types::{Insets, Metrics};
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSScreen, NSView, NSWindow, NSWindowButton, NSWindowStyleMask};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_quartz_core::CAMetalLayer;

use super::AppDelegate;
use crate::macos::pointer::scene_f32;

fn measure_window_chrome(window: &NSWindow, view: &NSView) -> (Insets, Rect, bool) {
    let fullscreen = window.styleMask().contains(NSWindowStyleMask::FullScreen);
    let raw = view.safeAreaInsets();
    let bounds = view.bounds();
    let mut padding = Insets {
        top: scene_f32(raw.top),
        right: scene_f32(raw.right),
        bottom: scene_f32(raw.bottom),
        left: scene_f32(raw.left),
    };
    if fullscreen {
        return (padding, Rect::ZERO, true);
    }
    let layout_h = window.contentLayoutRect().size.height;
    let bar_h = scene_f32(raw.top.max((bounds.size.height - layout_h).max(0.0)));
    padding.top = bar_h;
    if bar_h <= 0.0 || bounds.size.width <= 0.0 {
        return (padding, Rect::ZERO, false);
    }

    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        let Some(button) = window.standardWindowButton(kind) else {
            continue;
        };
        if button.isHidden() {
            continue;
        }
        // SAFETY: Called on the main thread while `window` and its standard titlebar buttons are live.
        let superview = unsafe { button.superview() };
        let rect = view.convertRect_fromView(button.frame(), superview.as_deref());
        if rect.size.width > 0.0 && rect.size.height > 0.0 {
            min_x = min_x.min(rect.origin.x);
            max_x = max_x.max(rect.origin.x + rect.size.width);
        }
    }

    let width = bounds.size.width;
    let (x, w) = if min_x.is_finite() && max_x.is_finite() && max_x > min_x {
        if min_x < width * 0.5 {
            let start = max_x.clamp(0.0, width);
            (scene_f32(start), scene_f32((width - start).max(0.0)))
        } else {
            (0.0, scene_f32(min_x.clamp(0.0, width)))
        }
    } else {
        (0.0, scene_f32(width))
    };
    let titlebar_area = if w > 0.0 {
        Rect {
            x,
            y: 0.0,
            w,
            h: bar_h,
        }
    } else {
        Rect::ZERO
    };
    (padding, titlebar_area, false)
}

pub(super) fn window_metrics(window: &NSWindow, size: CGSize, scale: f64) -> Metrics {
    let (padding, titlebar_area, fullscreen) = window
        .contentView()
        .map_or((Insets::default(), Rect::ZERO, false), |view| {
            measure_window_chrome(window, &view)
        });
    Metrics::from_insets(
        scene_f32(size.width),
        scene_f32(size.height),
        scene_f32(scale),
        padding,
        Insets::default(),
    )
    .with_titlebar(titlebar_area, fullscreen)
}

fn resize_command(surface: Option<crate::SurfaceId>, metrics: Metrics) -> Command {
    if let Some(id) = surface {
        crate::PlatformCommand::SurfaceChanged {
            id,
            metrics,
            pixels: crate::pixel_size(metrics),
        }
    } else {
        crate::PlatformCommand::Metrics(metrics)
    }
}

pub(super) fn point_scale(window: &NSWindow, mtm: MainThreadMarker) -> f64 {
    let screen = window.screen().or_else(|| NSScreen::mainScreen(mtm));
    let factor = screen
        .map(|screen| screen.backingScaleFactor())
        .unwrap_or(0.0);
    if factor > 0.0 { factor } else { 2.0 }
}

pub(super) fn metal_layer(frame: CGRect, scale: f64) -> Retained<CAMetalLayer> {
    let layer = CAMetalLayer::layer();
    layer.setContentsScale(scale);
    layer.setFrame(frame);
    layer.setDrawableSize(CGSize::new(
        frame.size.width * scale,
        frame.size.height * scale,
    ));
    layer
}

impl AppDelegate {
    pub(super) fn update_drawable(&self, scale: f64) -> CGSize {
        let window = &self.ivars().window;
        let mut size = window
            .contentView()
            .map_or(window.contentMinSize(), |view| view.bounds().size);
        size.width = if size.width.is_finite() {
            size.width.max(0.0)
        } else {
            0.0
        };
        size.height = if size.height.is_finite() {
            size.height.max(0.0)
        } else {
            0.0
        };
        let layer = &self.ivars().layer;
        layer.setContentsScale(scale);
        layer.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), size));
        layer.setDrawableSize(CGSize::new(size.width * scale, size.height * scale));
        if let Some(native) = self.ivars().native.borrow().as_ref() {
            native.drawable_resized();
        }
        size
    }

    pub(super) fn measure_and_update_metrics(&self, scale: f64) -> Metrics {
        let window = &self.ivars().window;
        let size = self.update_drawable(scale);
        let metrics = window_metrics(window, size, scale);
        self.ivars()
            .content_view
            .set_default_titlebar_rect(metrics.titlebar_area);
        metrics
    }

    pub(super) fn post_metrics(&self) {
        let scale = point_scale(&self.ivars().window, self.mtm());
        let metrics = self.measure_and_update_metrics(scale);
        let command = resize_command(self.ivars().surface.get(), metrics);
        self.ivars().link.post(command);
    }
}

#[cfg(test)]
#[test]
fn resize_with_surface_posts_surface_changed_with_scaled_pixels() {
    let id = crate::SurfaceId::fresh();
    let command = resize_command(Some(id), Metrics::new(800.0, 600.0, 2.0));
    assert!(matches!(
        command,
        crate::PlatformCommand::SurfaceChanged {
            id: changed_id,
            pixels,
            ..
        } if changed_id == id && pixels.width == 1600 && pixels.height == 1200
    ));
    assert!(matches!(
        resize_command(None, Metrics::new(800.0, 600.0, 2.0)),
        crate::PlatformCommand::Metrics(_)
    ));
}

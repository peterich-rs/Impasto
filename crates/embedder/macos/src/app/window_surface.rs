use embedder::Command;
use engine::session::{Insets, Metrics};
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSScreen, NSWindow};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_quartz_core::CAMetalLayer;

use super::Host;
use crate::pointer::scene_f32;

pub(super) fn window_metrics(window: &NSWindow, size: CGSize, scale: f64) -> Metrics {
    let padding = window.contentView().map_or_else(Insets::default, |view| {
        let insets = view.safeAreaInsets();
        Insets {
            top: scene_f32(insets.top),
            right: scene_f32(insets.right),
            bottom: scene_f32(insets.bottom),
            left: scene_f32(insets.left),
        }
    });
    Metrics::from_insets(
        scene_f32(size.width),
        scene_f32(size.height),
        scene_f32(scale),
        padding,
        Insets::default(),
    )
}

fn resize_command(surface: Option<embedder::SurfaceId>, metrics: Metrics) -> Command {
    if let Some(id) = surface {
        Command::SurfaceChanged {
            id,
            metrics,
            pixels: embedder::pixel_size(metrics),
        }
    } else {
        Command::Metrics(metrics)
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

impl Host {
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

    pub(super) fn post_metrics(&self) {
        let window = &self.ivars().window;
        let scale = point_scale(window, self.mtm());
        let size = self.update_drawable(scale);
        let command = resize_command(
            self.ivars().surface.get(),
            window_metrics(window, size, scale),
        );
        self.ivars().link.post(command);
    }
}

#[cfg(test)]
#[test]
fn resize_with_surface_posts_surface_changed_with_scaled_pixels() {
    let id = embedder::SurfaceId::fresh();
    let command = resize_command(Some(id), Metrics::new(800.0, 600.0, 2.0));
    assert!(matches!(
        command,
        Command::SurfaceChanged {
            id: changed_id,
            pixels,
            ..
        } if changed_id == id && pixels.width == 1600 && pixels.height == 1200
    ));
    assert!(matches!(
        resize_command(None, Metrics::new(800.0, 600.0, 2.0)),
        Command::Metrics(_)
    ));
}

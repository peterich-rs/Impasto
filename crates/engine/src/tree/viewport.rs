use crate::style::tailwind::deps;
use taffy::prelude::{AvailableSpace, Size, TaffyMaxContent};

use super::constraints::AnchorBoundary;
use crate::geometry::Rect;

/// Always-on safe area insets in scene points (excluding keyboard insets).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SafeArea {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) right: f32,
    pub(super) bottom: f32,
}

impl SafeArea {
    pub(super) const ZERO: Self = Self::new(0.0, 0.0, 0.0, 0.0);

    pub(super) const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
}

/// Configured viewport, window dimensions, safe area, and display scales for a [`super::Tree`].
pub(super) struct ViewportState {
    /// Multiplier applied when measuring and recording text. `1.0` leaves sizes alone.
    text_scale: f32,
    pixel_scale: f32,
    /// Content origin in scene points. Insets shift the root; `(0, 0)` is the surface origin.
    origin: (f32, f32),
    viewport: Option<(f32, f32)>,
    /// Full window size in scene points. `None` until the session applies non-zero metrics.
    window: Option<(f32, f32)>,
    /// Always-on safe area. Keyboard insets stay out of this rect.
    safe: SafeArea,
    /// Usable titlebar area excluding system window controls, in scene points.
    titlebar_area: Rect,
}

impl ViewportState {
    pub(super) fn new(text_scale: f32, pixel_scale: f32) -> Self {
        Self {
            text_scale,
            pixel_scale,
            origin: (0.0, 0.0),
            viewport: None,
            window: None,
            safe: SafeArea::ZERO,
            titlebar_area: Rect::ZERO,
        }
    }

    pub(super) fn set_viewport(&mut self, x: f32, y: f32, width: f32, height: f32) -> u16 {
        self.origin = (x, y);
        let previous = self.viewport.unwrap_or_default();
        let next = (width.max(0.0), height.max(0.0));
        self.viewport = Some(next);
        (u16::from(previous.0 != next.0) * deps::WIDTH)
            | (u16::from(previous.1 != next.1) * deps::HEIGHT)
    }

    pub(super) fn set_safe_area(&mut self, window_w: f32, window_h: f32, safe: SafeArea) -> bool {
        let w = window_w.max(0.0);
        let h = window_h.max(0.0);
        let window = (w > 0.0 || h > 0.0).then_some((w, h));
        let safe = SafeArea::new(
            safe.left.max(0.0),
            safe.top.max(0.0),
            safe.right.max(0.0),
            safe.bottom.max(0.0),
        );
        if self.window == window && self.safe == safe {
            return false;
        }
        self.safe = safe;
        self.window = window;
        true
    }

    pub(super) fn set_titlebar_area(&mut self, area: Rect) -> bool {
        let clamped = Rect {
            x: area.x.max(0.0),
            y: area.y.max(0.0),
            w: area.w.max(0.0),
            h: area.h.max(0.0),
        };
        let next = if clamped.is_empty() {
            Rect::ZERO
        } else {
            clamped
        };
        if self.titlebar_area == next {
            return false;
        }
        self.titlebar_area = next;
        true
    }

    pub(super) fn set_text_scale(&mut self, scale: f32) -> bool {
        if (self.text_scale - scale).abs() <= f32::EPSILON {
            return false;
        }
        self.text_scale = scale;
        true
    }

    pub(super) fn set_pixel_scale(&mut self, scale: f32) -> bool {
        if self.pixel_scale == scale {
            return false;
        }
        self.pixel_scale = scale;
        true
    }

    pub(super) fn text_scale(&self) -> f32 {
        self.text_scale
    }

    pub(super) fn pixel_scale(&self) -> f32 {
        self.pixel_scale
    }

    pub(super) fn snap_to_pixel(&self, value: f32) -> f32 {
        (value * self.pixel_scale).round() / self.pixel_scale
    }

    pub(super) fn origin(&self) -> (f32, f32) {
        self.origin
    }

    pub(super) fn viewport(&self) -> Option<(f32, f32)> {
        self.viewport
    }

    pub(super) fn viewport_size(&self) -> (f32, f32) {
        self.viewport.unwrap_or((0.0, 0.0))
    }

    pub(super) fn safe_area(&self) -> SafeArea {
        self.safe
    }

    pub(super) fn titlebar_area(&self) -> Rect {
        self.titlebar_area
    }

    pub(super) fn available_space(&self) -> Size<AvailableSpace> {
        match self.viewport {
            Some((width, height)) => Size {
                width: AvailableSpace::Definite(width),
                height: AvailableSpace::Definite(height),
            },
            None => Size::MAX_CONTENT,
        }
    }

    pub(super) fn anchor_boundary_rect(&self, boundary: AnchorBoundary) -> Rect {
        let (x, y, w, h) = if boundary == AnchorBoundary::SafeArea
            && let Some((win_w, win_h)) = self.window
            && win_w > 0.0
        {
            (
                self.safe.left,
                self.safe.top,
                win_w - self.safe.left - self.safe.right,
                win_h - self.safe.top - self.safe.bottom,
            )
        } else {
            let (vw, vh) = self.viewport.or(self.window).unwrap_or((0.0, 0.0));
            (self.origin.0, self.origin.1, vw, vh)
        };
        Rect {
            x,
            y,
            w: w.max(0.0),
            h: h.max(0.0),
        }
    }

    pub(super) fn panel_window_size(&self) -> (f32, f32) {
        if let Some((w, h)) = self.window
            && w > 0.0
            && h > 0.0
        {
            return (w, h);
        }
        let (vw, vh) = self.viewport.unwrap_or((0.0, 0.0));
        (self.origin.0 + vw, self.origin.1 + vh)
    }

    pub(super) fn root_clip_rect(&self) -> Option<(f32, f32, f32, f32)> {
        if let Some((w, h)) = self.window
            && w > 0.0
            && h > 0.0
        {
            return Some((0.0, 0.0, w, h));
        }
        self.viewport
            .map(|(w, h)| (self.origin.0, self.origin.1, w, h))
    }
}

#[cfg(test)]
mod tests {
    use super::{AnchorBoundary, Rect, SafeArea, ViewportState};

    #[test]
    fn unconfigured_state_exposes_explicit_none_and_zero_fallback_queries() {
        let state = ViewportState::new(1.0, 1.0);
        assert_eq!(state.viewport(), None);
        assert_eq!(state.viewport_size(), (0.0, 0.0));
        assert_eq!(state.root_clip_rect(), None);
        assert_eq!(state.panel_window_size(), (0.0, 0.0));
        assert_eq!(
            state.anchor_boundary_rect(AnchorBoundary::SafeArea),
            Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            }
        );
    }

    #[test]
    fn configured_window_and_viewport_resolve_safe_area_panels_and_clips() {
        let mut state = ViewportState::new(1.0, 2.0);
        assert!(state.set_viewport(10.0, 20.0, 300.0, 500.0) != 0);
        assert_eq!(state.root_clip_rect(), Some((10.0, 20.0, 300.0, 500.0)));
        assert_eq!(state.panel_window_size(), (310.0, 520.0));

        assert!(state.set_safe_area(400.0, 800.0, SafeArea::new(8.0, 12.0, 8.0, 24.0)));
        assert!(!state.set_safe_area(400.0, 800.0, SafeArea::new(8.0, 12.0, 8.0, 24.0)));
        assert_eq!(state.root_clip_rect(), Some((0.0, 0.0, 400.0, 800.0)));
        assert_eq!(state.panel_window_size(), (400.0, 800.0));
        assert_eq!(
            state.anchor_boundary_rect(AnchorBoundary::SafeArea),
            Rect {
                x: 8.0,
                y: 12.0,
                w: 384.0,
                h: 764.0,
            }
        );
        assert_eq!(
            state.anchor_boundary_rect(AnchorBoundary::Viewport),
            Rect {
                x: 10.0,
                y: 20.0,
                w: 300.0,
                h: 500.0,
            }
        );
        assert_eq!(state.snap_to_pixel(10.26), 10.5);
    }

    #[test]
    fn scale_setters_report_changes_only_when_values_differ() {
        let mut state = ViewportState::new(1.0, 1.0);
        assert!(!state.set_text_scale(1.0));
        assert!(state.set_text_scale(1.5));
        assert_eq!(state.text_scale(), 1.5);
        assert!(!state.set_pixel_scale(1.0));
        assert!(state.set_pixel_scale(3.0));
        assert_eq!(state.pixel_scale(), 3.0);
    }
}

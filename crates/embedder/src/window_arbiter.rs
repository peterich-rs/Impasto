//! Pure single-window multi-surface arbitration: inset projection, focus/IME
//! exclusivity, and locked predictive-back gesture routing.

use std::collections::HashMap;

use crate::bridge::SurfaceId;
use crate::types::geometry::Rect;
use crate::types::metrics::{Insets, KeyboardAnimation, Metrics};
use crate::types::session_input::BackGesture;
use crate::types::window_region::WindowDragRegion;

/// Window-coordinate geometry and system insets broadcast by an OS window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowSpaceInsets {
    pub width: f32,
    pub height: f32,
    pub device_pixel_ratio: f32,
    pub padding: Insets,
    pub view_insets: Insets,
    pub system_gesture_insets: Insets,
    pub keyboard_occlusion: Option<Rect>,
    pub keyboard_animation: Option<KeyboardAnimation>,
    pub titlebar_area: Rect,
    pub fullscreen: bool,
}

impl Default for WindowSpaceInsets {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            device_pixel_ratio: 1.0,
            padding: Insets::default(),
            view_insets: Insets::default(),
            system_gesture_insets: Insets::default(),
            keyboard_occlusion: None,
            keyboard_animation: None,
            titlebar_area: Rect::ZERO,
            fullscreen: false,
        }
    }
}

impl WindowSpaceInsets {
    pub fn from_metrics(metrics: Metrics) -> Self {
        Self {
            width: metrics.width,
            height: metrics.height,
            device_pixel_ratio: metrics.device_pixel_ratio,
            padding: metrics.padding,
            view_insets: metrics.view_insets,
            system_gesture_insets: metrics.system_gesture_insets,
            keyboard_occlusion: metrics.keyboard_occlusion,
            keyboard_animation: metrics.keyboard_animation,
            titlebar_area: metrics.titlebar_area,
            fullscreen: metrics.fullscreen,
        }
    }
}

/// Projects window-space system insets into surface-local [`Metrics`] and maps
/// surface-local [`WindowDragRegion`]s back into window coordinates.
pub struct InsetProjector;

impl InsetProjector {
    /// Computes surface-local [`Metrics`] by intersecting `window` insets and
    /// occlusions against `surface_frame_in_window` (in window scene points).
    pub fn project_surface_metrics(
        window: &WindowSpaceInsets,
        surface_frame_in_window: Rect,
    ) -> Metrics {
        let frame_w = surface_frame_in_window.w.max(0.0);
        let frame_h = surface_frame_in_window.h.max(0.0);
        let frame = Rect {
            x: surface_frame_in_window.x,
            y: surface_frame_in_window.y,
            w: frame_w,
            h: frame_h,
        };
        let win_w = window.width.max(frame.x + frame.w).max(0.0);
        let win_h = window.height.max(frame.y + frame.h).max(0.0);

        let padding = clip_insets(window.padding, win_w, win_h, frame);
        let view_insets = clip_insets(window.view_insets, win_w, win_h, frame);
        let system_gesture_insets = clip_insets(window.system_gesture_insets, win_w, win_h, frame);

        let keyboard_occlusion = window
            .keyboard_occlusion
            .and_then(|rect| intersect_to_local(rect, frame));
        let titlebar_area = intersect_to_local(window.titlebar_area, frame).unwrap_or(Rect::ZERO);

        let mut projected = Metrics::from_insets(
            frame.w,
            frame.h,
            window.device_pixel_ratio,
            padding,
            view_insets,
        );
        projected.system_gesture_insets = system_gesture_insets;
        projected.keyboard_occlusion = keyboard_occlusion;
        projected.keyboard_animation = window.keyboard_animation;
        projected.titlebar_area = titlebar_area;
        projected.fullscreen = window.fullscreen;
        projected
    }

    /// Clamps surface-local drag regions to the surface bounds and offsets them
    /// into the enclosing window's coordinate space.
    pub fn project_drag_regions_to_window(
        surface_frame_in_window: Rect,
        local_regions: &[WindowDragRegion],
    ) -> Vec<WindowDragRegion> {
        let local_bounds = Rect {
            x: 0.0,
            y: 0.0,
            w: surface_frame_in_window.w.max(0.0),
            h: surface_frame_in_window.h.max(0.0),
        };
        local_regions
            .iter()
            .filter_map(|region| {
                let clipped = intersect_rects(region.bounds, local_bounds)?;
                Some(WindowDragRegion {
                    bounds: Rect {
                        x: clipped.x + surface_frame_in_window.x,
                        y: clipped.y + surface_frame_in_window.y,
                        w: clipped.w,
                        h: clipped.h,
                    },
                    kind: region.kind,
                })
            })
            .collect()
    }
}

fn clip_insets(insets: Insets, window_w: f32, window_h: f32, frame: Rect) -> Insets {
    let dist_left = frame.x.max(0.0);
    let dist_top = frame.y.max(0.0);
    let dist_right = (window_w - (frame.x + frame.w)).max(0.0);
    let dist_bottom = (window_h - (frame.y + frame.h)).max(0.0);
    Insets {
        left: (insets.left - dist_left).clamp(0.0, frame.w),
        top: (insets.top - dist_top).clamp(0.0, frame.h),
        right: (insets.right - dist_right).clamp(0.0, frame.w),
        bottom: (insets.bottom - dist_bottom).clamp(0.0, frame.h),
    }
}

fn intersect_rects(a: Rect, b: Rect) -> Option<Rect> {
    if a.w <= 0.0 || a.h <= 0.0 || b.w <= 0.0 || b.h <= 0.0 {
        return None;
    }
    let left = a.x.max(b.x);
    let top = a.y.max(b.y);
    let right = (a.x + a.w).min(b.x + b.w);
    let bottom = (a.y + a.h).min(b.y + b.h);
    let w = right - left;
    let h = bottom - top;
    if w > 0.0 && h > 0.0 {
        Some(Rect {
            x: left,
            y: top,
            w,
            h,
        })
    } else {
        None
    }
}

fn intersect_to_local(window_rect: Rect, frame: Rect) -> Option<Rect> {
    let clipped = intersect_rects(window_rect, frame)?;
    Some(Rect {
        x: clipped.x - frame.x,
        y: clipped.y - frame.y,
        w: clipped.w,
        h: clipped.h,
    })
}

/// Focus change emitted by [`FocusArbiter`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusTransition {
    /// Surface that lost effective focus (should receive `WindowFocus(false)` + `ImeDismissed`).
    pub blurred: Option<SurfaceId>,
    /// Surface that gained effective focus (should receive `WindowFocus(true)`).
    pub focused: Option<SurfaceId>,
}

/// Enforces mutually exclusive keyboard/IME focus across surfaces in one window.
#[derive(Default)]
pub struct FocusArbiter {
    window_focused: bool,
    surfaces: Vec<SurfaceId>,
    selected_surface: Option<SurfaceId>,
    effective_focused: Option<SurfaceId>,
}

impl FocusArbiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn window_focused(&self) -> bool {
        self.window_focused
    }

    pub fn effective_focused_surface(&self) -> Option<SurfaceId> {
        self.effective_focused
    }

    pub fn register_surface(&mut self, id: SurfaceId) -> FocusTransition {
        if !self.surfaces.contains(&id) {
            self.surfaces.push(id);
        }
        if self.selected_surface.is_none() {
            self.selected_surface = Some(id);
        }
        self.reconcile()
    }

    pub fn unregister_surface(&mut self, id: SurfaceId) -> FocusTransition {
        self.surfaces.retain(|&existing| existing != id);
        if self.selected_surface == Some(id) {
            self.selected_surface = self.surfaces.last().copied();
        }
        self.reconcile()
    }

    pub fn set_window_focus(&mut self, focused: bool) -> FocusTransition {
        self.window_focused = focused;
        self.reconcile()
    }

    pub fn request_surface_focus(&mut self, id: SurfaceId) -> FocusTransition {
        if !self.surfaces.contains(&id) {
            return FocusTransition::default();
        }
        self.surfaces.retain(|&existing| existing != id);
        self.surfaces.push(id);
        self.selected_surface = Some(id);
        self.reconcile()
    }

    fn reconcile(&mut self) -> FocusTransition {
        let next = if self.window_focused {
            self.selected_surface
        } else {
            None
        };
        if next == self.effective_focused {
            return FocusTransition::default();
        }
        let blurred = self.effective_focused;
        self.effective_focused = next;
        FocusTransition {
            blurred,
            focused: next,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BackCapability {
    back_enabled: bool,
    ime_active: bool,
}

impl BackCapability {
    fn wants_back(self) -> bool {
        self.back_enabled || self.ime_active
    }
}

/// Arbitrates window-level back availability and locks predictive-back gestures
/// to one target surface for the full `Started -> Progress -> Committed/Cancelled` sequence.
#[derive(Default)]
pub struct BackArbiter {
    /// Ordered oldest -> most-recently-focused.
    mru: Vec<SurfaceId>,
    capabilities: HashMap<SurfaceId, BackCapability>,
    locked_gesture_surface: Option<SurfaceId>,
}

impl BackArbiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_surface(&mut self, id: SurfaceId) -> bool {
        if !self.mru.contains(&id) {
            self.mru.push(id);
        }
        self.capabilities.entry(id).or_default();
        self.window_back_enabled()
    }

    pub fn unregister_surface(&mut self, id: SurfaceId) -> bool {
        self.mru.retain(|&existing| existing != id);
        self.capabilities.remove(&id);
        if self.locked_gesture_surface == Some(id) {
            self.locked_gesture_surface = None;
        }
        self.window_back_enabled()
    }

    pub fn note_surface_focused(&mut self, id: SurfaceId) -> bool {
        if self.capabilities.contains_key(&id) {
            self.mru.retain(|&existing| existing != id);
            self.mru.push(id);
        }
        self.window_back_enabled()
    }

    pub fn set_surface_back_enabled(&mut self, id: SurfaceId, enabled: bool) -> bool {
        if let Some(cap) = self.capabilities.get_mut(&id) {
            cap.back_enabled = enabled;
        }
        self.window_back_enabled()
    }

    pub fn set_surface_ime_active(&mut self, id: SurfaceId, active: bool) -> bool {
        if let Some(cap) = self.capabilities.get_mut(&id) {
            cap.ime_active = active;
        }
        self.window_back_enabled()
    }

    pub fn locked_gesture_surface(&self) -> Option<SurfaceId> {
        self.locked_gesture_surface
    }

    /// True when the OS window should intercept back gestures.
    pub fn window_back_enabled(&self) -> bool {
        self.locked_gesture_surface.is_some() || self.select_target().is_some()
    }

    /// Routes one [`BackGesture`] to the owning surface.
    pub fn route_gesture(&mut self, gesture: BackGesture) -> Option<SurfaceId> {
        match gesture {
            BackGesture::Started { .. } => {
                let target = self.select_target()?;
                self.locked_gesture_surface = Some(target);
                Some(target)
            }
            BackGesture::Progress(_) => self.locked_gesture_surface,
            BackGesture::Cancelled => self.locked_gesture_surface.take(),
            BackGesture::Committed => self
                .locked_gesture_surface
                .take()
                .or_else(|| self.select_target()),
        }
    }

    fn select_target(&self) -> Option<SurfaceId> {
        self.mru.iter().rev().copied().find(|id| {
            self.capabilities
                .get(id)
                .is_some_and(|cap| cap.wants_back())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::window_region::DragRegionKind;

    #[test]
    fn inset_projector_clips_safe_area_and_keyboard_to_embedded_card() {
        let window = WindowSpaceInsets {
            width: 400.0,
            height: 800.0,
            device_pixel_ratio: 3.0,
            padding: Insets {
                left: 16.0,
                top: 48.0,
                right: 16.0,
                bottom: 34.0,
            },
            view_insets: Insets {
                left: 0.0,
                top: 0.0,
                right: 0.0,
                bottom: 300.0,
            },
            system_gesture_insets: Insets {
                left: 24.0,
                top: 0.0,
                right: 24.0,
                bottom: 34.0,
            },
            keyboard_occlusion: Some(Rect {
                x: 0.0,
                y: 500.0,
                w: 400.0,
                h: 300.0,
            }),
            keyboard_animation: None,
            titlebar_area: Rect {
                x: 80.0,
                y: 0.0,
                w: 320.0,
                h: 38.0,
            },
            fullscreen: false,
        };

        // Embedded card placed below the status bar and overlapping only 100pt of keyboard.
        let card = Rect {
            x: 20.0,
            y: 200.0,
            w: 360.0,
            h: 400.0,
        };
        let metrics = InsetProjector::project_surface_metrics(&window, card);
        assert_eq!(metrics.width, 360.0);
        assert_eq!(metrics.height, 400.0);
        assert_eq!(metrics.padding.top, 0.0);
        assert_eq!(metrics.padding.left, 0.0);
        assert_eq!(metrics.padding.right, 0.0);
        assert_eq!(metrics.padding.bottom, 0.0);
        // Card ends at y=600, window ends at y=800 -> 200pt from bottom, so 300 - 200 = 100pt.
        assert_eq!(metrics.view_insets.bottom, 100.0);
        assert_eq!(metrics.system_gesture_insets.left, 4.0);
        assert_eq!(metrics.system_gesture_insets.right, 4.0);
        assert_eq!(
            metrics.keyboard_occlusion,
            Some(Rect {
                x: 0.0,
                y: 300.0,
                w: 360.0,
                h: 100.0,
            })
        );
        assert_eq!(metrics.titlebar_area, Rect::ZERO);

        // Drag region offset back into window space and clipped to card bounds.
        let projected_drag = InsetProjector::project_drag_regions_to_window(
            card,
            &[WindowDragRegion {
                bounds: Rect {
                    x: -10.0,
                    y: 10.0,
                    w: 100.0,
                    h: 32.0,
                },
                kind: DragRegionKind::Drag,
            }],
        );
        assert_eq!(
            projected_drag,
            vec![WindowDragRegion {
                bounds: Rect {
                    x: 20.0,
                    y: 210.0,
                    w: 90.0,
                    h: 32.0,
                },
                kind: DragRegionKind::Drag,
            }]
        );
    }

    #[test]
    fn focus_arbiter_enforces_single_focused_surface_and_window_focus_gating() {
        let s1 = SurfaceId(1);
        let s2 = SurfaceId(2);
        let mut arbiter = FocusArbiter::new();

        // No focus until window itself is focused.
        assert_eq!(arbiter.register_surface(s1), FocusTransition::default());
        assert_eq!(arbiter.register_surface(s2), FocusTransition::default());
        assert_eq!(arbiter.effective_focused_surface(), None);

        assert_eq!(
            arbiter.set_window_focus(true),
            FocusTransition {
                blurred: None,
                focused: Some(s1),
            }
        );
        assert_eq!(
            arbiter.request_surface_focus(s2),
            FocusTransition {
                blurred: Some(s1),
                focused: Some(s2),
            }
        );
        // Closing focused surface hands focus cleanly back to remaining surface.
        assert_eq!(
            arbiter.unregister_surface(s2),
            FocusTransition {
                blurred: Some(s2),
                focused: Some(s1),
            }
        );
        assert_eq!(
            arbiter.set_window_focus(false),
            FocusTransition {
                blurred: Some(s1),
                focused: None,
            }
        );
    }

    #[test]
    fn back_arbiter_locks_active_gesture_against_mid_gesture_focus_change() {
        let s1 = SurfaceId(1);
        let s2 = SurfaceId(2);
        let mut arbiter = BackArbiter::new();
        assert!(!arbiter.register_surface(s1));
        assert!(!arbiter.register_surface(s2));

        assert!(arbiter.set_surface_back_enabled(s1, true));
        assert!(arbiter.set_surface_back_enabled(s2, true));
        assert!(arbiter.note_surface_focused(s1));

        // Start predictive back gesture on focused s1.
        assert_eq!(
            arbiter.route_gesture(BackGesture::Started { from_right: false }),
            Some(s1)
        );
        // Even if s2 becomes focused mid-gesture, progress & cancel stay locked to s1!
        assert!(arbiter.note_surface_focused(s2));
        assert_eq!(arbiter.route_gesture(BackGesture::Progress(0.45)), Some(s1));
        assert_eq!(arbiter.route_gesture(BackGesture::Cancelled), Some(s1));
        assert_eq!(arbiter.locked_gesture_surface(), None);

        // Next hardware back press routes to newly focused s2.
        assert_eq!(arbiter.route_gesture(BackGesture::Committed), Some(s2));
    }
}

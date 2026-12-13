//! Geometry helpers: rectangles, rounded corners, superellipses, and affines.

use engine::scene::CornerShape;
use skia_safe::{Canvas, ClipOp, Matrix, Paint, Path, PathBuilder, Point, RRect, Rect};

/// Converts `[x, y, w, h]` into a validated non-empty [`Rect`].
pub(crate) fn rect_from_array([x, y, w, h]: [f32; 4]) -> Option<Rect> {
    if [x, y, w, h].into_iter().all(f32::is_finite) && w > 0.0 && h > 0.0 {
        Some(Rect::from_xywh(x, y, w, h))
    } else {
        None
    }
}

/// Clamps uniform corner radius to half the shortest edge.
pub(crate) fn clamped_radius(radius: f32, w: f32, h: f32) -> f32 {
    if !radius.is_finite() || radius <= 0.0 {
        0.0
    } else {
        radius.min(w.min(h) * 0.5)
    }
}

/// Unified rectangle / rounded-rect / continuous superellipse shape shared identically
/// between painting and clipping so both match pixel-for-pixel.
pub(crate) enum RectShape {
    Rect(Rect),
    RRect(RRect),
    Path(Path),
}

impl RectShape {
    pub(crate) fn from_corner_shape(
        rect: Rect,
        corner_radius: f32,
        corners: Option<CornerShape>,
    ) -> Self {
        let w = rect.width();
        let h = rect.height();
        if let Some(corners) = corners {
            let fitted = corners.fitted(w, h);
            if fitted.radii.iter().all(|&r| r <= 0.0) {
                return Self::Rect(rect);
            }
            if fitted.curve <= 2.0 + 1e-3 || !fitted.curve.is_finite() {
                let radii = fitted.radii.map(|r| Point::new(r, r));
                return Self::RRect(RRect::new_rect_radii(rect, &radii));
            }
            return Self::Path(superellipse_path(rect, fitted.radii, fitted.curve));
        }
        let r = clamped_radius(corner_radius, w, h);
        if r <= 0.0 {
            Self::Rect(rect)
        } else {
            Self::RRect(RRect::new_rect_xy(rect, r, r))
        }
    }

    pub(crate) fn inset(
        &self,
        insets: [f32; 4],
        corner_radius: f32,
        corners: Option<CornerShape>,
    ) -> Option<Self> {
        let bounds = self.bounds();
        let [top, right, bottom, left] = insets;
        let in_x = bounds.left + left;
        let in_y = bounds.top + top;
        let in_w = bounds.width() - left - right;
        let in_h = bounds.height() - top - bottom;
        let in_rect = rect_from_array([in_x, in_y, in_w, in_h])?;
        if let Some(shape) = corners {
            let fitted = shape.fitted(bounds.width(), bounds.height());
            let mut in_radii = [
                fitted.radii[0] - left.max(top),
                fitted.radii[1] - right.max(top),
                fitted.radii[2] - right.max(bottom),
                fitted.radii[3] - left.max(bottom),
            ];
            for r in &mut in_radii {
                *r = r.max(0.0);
            }
            return Some(Self::from_corner_shape(
                in_rect,
                0.0,
                Some(CornerShape {
                    radii: in_radii,
                    curve: fitted.curve,
                }),
            ));
        }
        let max_inset = top.max(right).max(bottom).max(left);
        let r =
            (clamped_radius(corner_radius, bounds.width(), bounds.height()) - max_inset).max(0.0);
        Some(Self::from_corner_shape(in_rect, r, None))
    }

    pub(crate) fn bounds(&self) -> Rect {
        match self {
            Self::Rect(r) => *r,
            Self::RRect(rr) => *rr.rect(),
            Self::Path(p) => *p.bounds(),
        }
    }

    pub(crate) fn clip(&self, canvas: &Canvas, op: ClipOp, antialias: bool) {
        match self {
            Self::Rect(r) => {
                canvas.clip_rect(*r, op, antialias);
            }
            Self::RRect(rr) => {
                canvas.clip_rrect(*rr, op, antialias);
            }
            Self::Path(p) => {
                canvas.clip_path(p, op, antialias);
            }
        }
    }

    pub(crate) fn draw(&self, canvas: &Canvas, paint: &Paint) {
        match self {
            Self::Rect(r) => {
                canvas.draw_rect(*r, paint);
            }
            Self::RRect(rr) => {
                canvas.draw_rrect(*rr, paint);
            }
            Self::Path(p) => {
                canvas.draw_path(p, paint);
            }
        }
    }

    pub(crate) fn add_to_path_builder(&self, pb: &mut PathBuilder) {
        match self {
            Self::Rect(r) => {
                pb.add_rect(*r, None, None);
            }
            Self::RRect(rr) => {
                pb.add_rrect(*rr, None, None);
            }
            Self::Path(p) => {
                pb.add_path(p, skia_safe::path::AddPathMode::Append);
            }
        }
    }
}

/// Constructs a closed superellipse path matching Impasto's `sd_shaped_box` contour:
/// for each corner with radius `r` and exponent `n = curve`, the corner follows
/// `|x / r|^n + |y / r|^n = 1` from edge tangency to edge tangency.
fn superellipse_path(rect: Rect, radii: [f32; 4], curve: f32) -> Path {
    const STEPS: usize = 16;
    let exp = 2.0 / curve.max(1.0);
    let mut pb = PathBuilder::new();
    let [r_tl, r_tr, r_br, r_bl] = radii;
    let (l, t, r, b) = (rect.left, rect.top, rect.right, rect.bottom);

    let push_arc = |pb: &mut PathBuilder,
                    cx: f32,
                    cy: f32,
                    sx: f32,
                    sy: f32,
                    rad: f32,
                    start_x_angle: bool| {
        if rad <= 0.0 {
            pb.line_to((cx, cy));
            return;
        }
        for step in 0..=STEPS {
            let frac = step as f32 / STEPS as f32;
            let theta = if start_x_angle {
                frac * std::f32::consts::FRAC_PI_2
            } else {
                (1.0 - frac) * std::f32::consts::FRAC_PI_2
            };
            let (s, c) = theta.sin_cos();
            let dx = sx * rad * c.abs().powf(exp);
            let dy = sy * rad * s.abs().powf(exp);
            let pt = (cx + dx, cy + dy);
            pb.line_to(pt);
        }
    };

    // Start at top edge after TL corner.
    pb.move_to((l + r_tl, t));
    // Top-right corner: center at (r - r_tr, t + r_tr), from (0, -r_tr) -> (+r_tr, 0) (theta pi/2 -> 0).
    pb.line_to((r - r_tr, t));
    push_arc(&mut pb, r - r_tr, t + r_tr, 1.0, -1.0, r_tr, false);
    // Bottom-right corner: center at (r - r_br, b - r_br), from (+r_br, 0) -> (0, +r_br) (theta 0 -> pi/2).
    pb.line_to((r, b - r_br));
    push_arc(&mut pb, r - r_br, b - r_br, 1.0, 1.0, r_br, true);
    // Bottom-left corner: center at (l + r_bl, b - r_bl), from (0, +r_bl) -> (-r_bl, 0) (theta pi/2 -> 0).
    pb.line_to((l + r_bl, b));
    push_arc(&mut pb, l + r_bl, b - r_bl, -1.0, 1.0, r_bl, false);
    // Top-left corner: center at (l + r_tl, t + r_tl), from (-r_tl, 0) -> (0, -r_tl) (theta 0 -> pi/2).
    pb.line_to((l, t + r_tl));
    push_arc(&mut pb, l + r_tl, t + r_tl, -1.0, -1.0, r_tl, true);
    pb.close();
    pb.detach()
}

/// Converts an Impasto 6-element column-major 2D affine `[a, b, c, d, e, f]`
/// (`x' = a*x + c*y + e`, `y' = b*x + d*y + f`) to a Skia `Matrix`.
pub(crate) fn matrix_from_affine([a, b, c, d, e, f]: [f32; 6]) -> Matrix {
    Matrix::new_all(a, c, e, b, d, f, 0.0, 0.0, 1.0)
}

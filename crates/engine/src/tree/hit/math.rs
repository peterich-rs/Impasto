use crate::tree::node::{NodeRef, TransformGeom};

pub(super) const SCALE_EPSILON: f32 = 1.0e-4;

pub(super) enum PaintStep {
    Transform(TransformGeom),
    TransformMatrix([f32; 16], bool),
    Scroll(f32, f32),
}

/// Steps are collected from the target towards the root.
pub(super) struct AncestorPaint {
    pub(super) steps: Vec<PaintStep>,
}

impl AncestorPaint {
    pub(super) fn scene_to_layout(&self, mut x: f32, mut y: f32) -> Option<(f32, f32)> {
        let mut flipped = false;
        for step in self.steps.iter().rev() {
            match step {
                PaintStep::Scroll(sx, sy) => {
                    x += sx;
                    y += sy;
                }
                PaintStep::Transform(geom) => {
                    flipped ^= geom.scale_x * geom.scale_y < 0.0;
                    if geom.backface_hidden && flipped {
                        return None;
                    }
                    (x, y) = inverse_transform(
                        x,
                        y,
                        geom.translate_x,
                        geom.translate_y,
                        geom.rotate_rad,
                        geom.scale_x,
                        geom.scale_y,
                    )?;
                }
                PaintStep::TransformMatrix(matrix, backface_hidden) => {
                    (x, y) = unproject_point_4x4(matrix, x, y)?;
                    flipped ^= matrix4_flips_orientation(matrix, x, y);
                    if *backface_hidden && flipped {
                        return None;
                    }
                }
            }
        }
        Some((x, y))
    }

    pub(super) fn layout_to_scene(&self, mut x: f32, mut y: f32) -> (f32, f32) {
        for step in &self.steps {
            match step {
                PaintStep::Scroll(sx, sy) => {
                    x -= sx;
                    y -= sy;
                }
                PaintStep::Transform(geom) => {
                    (x, y) = forward_transform(
                        x,
                        y,
                        geom.translate_x,
                        geom.translate_y,
                        geom.rotate_rad,
                        geom.scale_x,
                        geom.scale_y,
                    );
                }
                PaintStep::TransformMatrix(matrix, _) => {
                    (x, y) = project_point_4x4_clamped(matrix, x, y);
                }
            }
        }
        (x, y)
    }
}

#[derive(Clone, Copy)]
pub(super) struct HitQuery {
    pub(super) x: f32,
    pub(super) y: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Affine {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Affine {
    #[cfg(test)]
    pub(crate) fn identity() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 0.0,
            e: 1.0,
            f: 0.0,
        }
    }

    #[cfg(test)]
    pub(crate) fn translate(x: f32, y: f32) -> Self {
        Self::paint(x, y, 0.0, 1.0, 1.0)
    }

    pub(crate) fn paint(
        translate_x: f32,
        translate_y: f32,
        rotate_rad: f32,
        scale_x: f32,
        scale_y: f32,
    ) -> Self {
        let (sin, cos) = rotate_rad.sin_cos();
        Self {
            a: scale_x * cos,
            b: -scale_y * sin,
            c: translate_x,
            d: scale_x * sin,
            e: scale_y * cos,
            f: translate_y,
        }
    }

    pub(crate) fn apply(self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.b * y + self.c,
            self.d * x + self.e * y + self.f,
        )
    }

    /// `self` applied after `inner`.
    pub(crate) fn around(self, inner: Self) -> Self {
        Self {
            a: self.a * inner.a + self.b * inner.d,
            b: self.a * inner.b + self.b * inner.e,
            c: self.a * inner.c + self.b * inner.f + self.c,
            d: self.d * inner.a + self.e * inner.d,
            e: self.d * inner.b + self.e * inner.e,
            f: self.d * inner.c + self.e * inner.f + self.f,
        }
    }
}

pub(in crate::tree) enum SubtreeHitPolicy {
    SkipSubtree,
    SelfAndChildren(bool),
    SelfOnly,
}

pub(super) fn radius_shapes_hit(node: NodeRef<'_>) -> bool {
    node.paint_flags()
        .contains(crate::tree::node::PaintFlags::CLIP)
        || node.is_scroll()
        || node.is_text()
        || node.is_image()
        || node.is_pointer()
}

pub(super) fn rounded_contains(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    px: f32,
    py: f32,
) -> bool {
    let radius = radius.max(0.0).min(w.min(h) * 0.5);
    if radius <= 0.0 {
        return true;
    }
    let left = x;
    let top = y;
    let right = x + w;
    let bottom = y + h;
    if px >= left + radius && px < right - radius {
        return py >= top && py < bottom;
    }
    if py >= top + radius && py < bottom - radius {
        return px >= left && px < right;
    }
    let cx = if px < left + radius {
        left + radius
    } else {
        right - radius
    };
    let cy = if py < top + radius {
        top + radius
    } else {
        bottom - radius
    };
    let dx = px - cx;
    let dy = py - cy;
    dx * dx + dy * dy <= radius * radius
}

/// Scale, then clockwise rotation, then translation. Y grows downward.
pub(in crate::tree) fn forward_transform(
    x: f32,
    y: f32,
    translate_x: f32,
    translate_y: f32,
    rotate_rad: f32,
    scale_x: f32,
    scale_y: f32,
) -> (f32, f32) {
    let (sin, cos) = rotate_rad.sin_cos();
    let x = x * scale_x;
    let y = y * scale_y;
    (
        x * cos - y * sin + translate_x,
        x * sin + y * cos + translate_y,
    )
}

pub(in crate::tree) fn inverse_transform(
    x: f32,
    y: f32,
    translate_x: f32,
    translate_y: f32,
    rotate_rad: f32,
    scale_x: f32,
    scale_y: f32,
) -> Option<(f32, f32)> {
    if scale_x.abs() < SCALE_EPSILON || scale_y.abs() < SCALE_EPSILON {
        return None;
    }
    let x = x - translate_x;
    let y = y - translate_y;
    let (sin, cos) = rotate_rad.sin_cos();
    let unrotated_x = x * cos + y * sin;
    let unrotated_y = -x * sin + y * cos;
    Some((unrotated_x / scale_x, unrotated_y / scale_y))
}

pub(super) fn project_point_4x4_clamped(m: &[f32; 16], x: f32, y: f32) -> (f32, f32) {
    let xc = x * m[0] + y * m[4] + m[12];
    let yc = x * m[1] + y * m[5] + m[13];
    let wc = (x * m[3] + y * m[7] + m[15]).max(1.0e-3);
    (xc / wc, yc / wc)
}

pub(super) fn unproject_point_4x4(m: &[f32; 16], sx: f32, sy: f32) -> Option<(f32, f32)> {
    // 3x3 planar homography mapping row vector [lx, ly, 1] -> [xc, yc, wc].
    let (a, b, c) = (f64::from(m[0]), f64::from(m[1]), f64::from(m[3]));
    let (d, e, f) = (f64::from(m[4]), f64::from(m[5]), f64::from(m[7]));
    let (g, h, i) = (f64::from(m[12]), f64::from(m[13]), f64::from(m[15]));

    // Cofactors for row-vector inversion ([sx, sy, 1] * adj(H) / det(H)).
    let c00 = e * i - f * h;
    let c01 = -(d * i - f * g);
    let c02 = d * h - e * g;
    let c10 = -(b * i - c * h);
    let c11 = a * i - c * g;
    let c12 = -(a * h - b * g);
    let c20 = b * f - c * e;
    let c21 = -(a * f - c * d);
    let c22 = a * e - b * d;

    let det = a * c00 + b * c01 + c * c02;
    if !det.is_finite() || det.abs() < 1.0e-12 {
        return None;
    }
    let (sx, sy) = (f64::from(sx), f64::from(sy));
    let lxq = sx * c00 + sy * c01 + c02;
    let lyq = sx * c10 + sy * c11 + c12;
    let q = sx * c20 + sy * c21 + c22;
    if !q.is_finite() || q.abs() < 1.0e-12 {
        return None;
    }
    let lx = crate::cast::f32_from_f64(lxq / q);
    let ly = crate::cast::f32_from_f64(lyq / q);
    let wc = lx * m[3] + ly * m[7] + m[15];
    if !lx.is_finite() || !ly.is_finite() || !wc.is_finite() || wc <= 1.0e-6 {
        return None;
    }
    Some((lx, ly))
}

pub(super) fn matrix4_flips_orientation(m: &[f32; 16], lx: f32, ly: f32) -> bool {
    let xc = lx * m[0] + ly * m[4] + m[12];
    let yc = lx * m[1] + ly * m[5] + m[13];
    let wc = lx * m[3] + ly * m[7] + m[15];
    if !wc.is_finite() || wc <= 1.0e-6 {
        return true;
    }
    let cx = m[0] * wc - xc * m[3];
    let cy = m[1] * wc - yc * m[3];
    let rx = m[4] * wc - xc * m[7];
    let ry = m[5] * wc - yc * m[7];
    (cx * ry - cy * rx) <= 0.0
}

fn resolve_hit_len(len: style::geometry::DefiniteLength, base: f32) -> f32 {
    len.to_points(
        style::geometry::AbsoluteLength::Points(style::geometry::px(base)),
        style::geometry::REM_SIZE,
    )
    .0
}

/// Direct zero-allocation ray-casting / winding-number polygon hit-test.
fn point_in_polygon(
    points: &[(
        style::geometry::DefiniteLength,
        style::geometry::DefiniteLength,
    )],
    w: f32,
    h: f32,
    even_odd: bool,
    lx: f32,
    ly: f32,
) -> bool {
    let n = points.len();
    if n < 3 {
        return false;
    }
    let px = f64::from(lx);
    let py = f64::from(ly);
    let last = points[n - 1];
    let mut prev_x = f64::from(resolve_hit_len(last.0, w));
    let mut prev_y = f64::from(resolve_hit_len(last.1, h));
    if even_odd {
        let mut inside = false;
        for &(nx, ny) in points {
            let cur_x = f64::from(resolve_hit_len(nx, w));
            let cur_y = f64::from(resolve_hit_len(ny, h));
            if (prev_y > py) != (cur_y > py) {
                let x_hit = prev_x + (py - prev_y) * (cur_x - prev_x) / (cur_y - prev_y);
                if px < x_hit {
                    inside = !inside;
                }
            }
            prev_x = cur_x;
            prev_y = cur_y;
        }
        inside
    } else {
        let mut winding = 0i32;
        for &(nx, ny) in points {
            let cur_x = f64::from(resolve_hit_len(nx, w));
            let cur_y = f64::from(resolve_hit_len(ny, h));
            if prev_y <= py {
                if cur_y > py
                    && (cur_x - prev_x) * (py - prev_y) - (px - prev_x) * (cur_y - prev_y) > 0.0
                {
                    winding += 1;
                }
            } else if cur_y <= py
                && (cur_x - prev_x) * (py - prev_y) - (px - prev_x) * (cur_y - prev_y) < 0.0
            {
                winding -= 1;
            }
            prev_x = cur_x;
            prev_y = cur_y;
        }
        winding != 0
    }
}

pub(super) fn point_in_clip_shape(
    compiled: &crate::tree::node::CompiledClipPath,
    abs_x: f32,
    abs_y: f32,
    w: f32,
    h: f32,
    px: f32,
    py: f32,
) -> bool {
    use style::effects::{ClipRadius, ClipShape};
    let lx = px - abs_x;
    let ly = py - abs_y;
    match &compiled.shape {
        ClipShape::Inset(inset) => inset.contains(
            style::geometry::size(style::geometry::px(w), style::geometry::px(h)),
            style::geometry::point(style::geometry::px(lx), style::geometry::px(ly)),
        ),
        ClipShape::Circle { radius, center } => {
            let cx = resolve_hit_len(center[0], w);
            let cy = resolve_hit_len(center[1], h);
            let r = match *radius {
                ClipRadius::ClosestSide => cx
                    .abs()
                    .min((w - cx).abs())
                    .min(cy.abs())
                    .min((h - cy).abs()),
                ClipRadius::FarthestSide => cx
                    .abs()
                    .max((w - cx).abs())
                    .max(cy.abs())
                    .max((h - cy).abs()),
                ClipRadius::Length(l) => {
                    resolve_hit_len(l, w.hypot(h) * std::f32::consts::FRAC_1_SQRT_2)
                }
            };
            if r <= 0.0 {
                return false;
            }
            let (dx, dy) = (lx - cx, ly - cy);
            dx * dx + dy * dy <= r * r
        }
        ClipShape::Ellipse { rx, ry, center } => {
            let cx = resolve_hit_len(center[0], w);
            let cy = resolve_hit_len(center[1], h);
            let rx_pts = match *rx {
                ClipRadius::ClosestSide => cx.abs().min((w - cx).abs()),
                ClipRadius::FarthestSide => cx.abs().max((w - cx).abs()),
                ClipRadius::Length(l) => resolve_hit_len(l, w),
            };
            let ry_pts = match *ry {
                ClipRadius::ClosestSide => cy.abs().min((h - cy).abs()),
                ClipRadius::FarthestSide => cy.abs().max((h - cy).abs()),
                ClipRadius::Length(l) => resolve_hit_len(l, h),
            };
            if rx_pts <= 0.0 || ry_pts <= 0.0 {
                return false;
            }
            let (nx, ny) = ((lx - cx) / rx_pts, (ly - cy) / ry_pts);
            nx * nx + ny * ny <= 1.0
        }
        ClipShape::Polygon { even_odd, points } => {
            point_in_polygon(points, w, h, *even_odd, lx, ly)
        }
        ClipShape::Path { even_odd, .. } => {
            let rule = if *even_odd {
                crate::canvas::FillRule::EvenOdd
            } else {
                crate::canvas::FillRule::NonZero
            };
            compiled
                .parsed_svg
                .as_deref()
                .is_some_and(|path| path.contains_point(f64::from(lx), f64::from(ly), rule))
        }
    }
}

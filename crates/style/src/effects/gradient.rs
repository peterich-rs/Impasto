//! Linear, radial, and conic gradient types and stop resolution.

use super::*;

/// How far a radial gradient reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GradientSize {
    /// To the nearest side.
    ClosestSide,
    /// To the nearest corner.
    ClosestCorner,
    /// To the farthest side.
    FarthestSide,
    /// To the farthest corner (CSS default).
    FarthestCorner,
}

/// The geometry of a gradient.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GradientKind {
    /// Along a line at `angle` (CSS: 0 points up, a quarter turn right).
    Linear {
        /// Direction.
        angle: Radians,
    },
    /// Toward a corner (`to top right`): the angle follows the box's
    /// shape (see [`GradientKind::linear_angle`]).
    LinearCorner {
        /// The right corners (else the left ones).
        right: bool,
        /// The bottom corners (else the top ones).
        bottom: bool,
    },
    /// Out from a center.
    Radial {
        /// A circle (else an ellipse matching the box).
        circle: bool,
        /// Ending shape size.
        size: GradientSize,
        /// Center, as a fraction of the width.
        x: Percentage,
        /// Center, as a fraction of the height.
        y: Percentage,
    },
    /// Around a center, starting at `from`.
    Conic {
        /// Start angle (0 is up, clockwise).
        from: Radians,
        /// Center, as a fraction of the width.
        x: Percentage,
        /// Center, as a fraction of the height.
        y: Percentage,
    },
}

impl GradientKind {
    /// The CSS angle of a linear gradient over a box of `size`.
    pub fn linear_angle(&self, size: Size<Points>) -> Option<Radians> {
        match *self {
            GradientKind::Linear { angle } => Some(angle),
            GradientKind::LinearCorner { right, bottom } => {
                // Perpendicular to the diagonal between the other two
                // corners (CSS Images 3).
                let a = (size.height.0.max(f32::EPSILON) / size.width.0.max(f32::EPSILON))
                    .atan()
                    .to_degrees();
                Some(deg(match (right, bottom) {
                    (true, false) => 90.0 - a,
                    (true, true) => 90.0 + a,
                    (false, true) => 270.0 - a,
                    (false, false) => 270.0 + a,
                }))
            }
            _ => None,
        }
    }
}

/// A stop's position as a fraction of a `line` long: a fraction as it
/// is, a length (rems at [`REM_SIZE`]) against the line.
fn stop_fraction(position: DefiniteLength, line: Points) -> f32 {
    match position {
        DefiniteLength::Fraction(f) => f.0,
        DefiniteLength::Absolute(a) => {
            let p = a.to_points(REM_SIZE);
            if line.0 > 0.0 {
                p / line
            } else if p.0 > 0.0 {
                // A line of no length (an empty box) draws nothing:
                // lengths only need to stay in order and finite.
                1.0
            } else {
                0.0
            }
        }
    }
}

/// A color at a point of a gradient.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorStop {
    /// Color.
    pub color: Color,
    /// Position along the gradient line: a fraction of it (`50%`; a
    /// conic gradient's angles as fractions of a turn: `90deg` is 0.25),
    /// or a length from its start (`10px`), resolved against its length
    /// ([`Gradient::line_length`]) where the box is known. `None` is
    /// spread evenly between its neighbors.
    pub position: Option<DefiniteLength>,
}

/// A gradient image (`backgroundImage`, `maskImage`).
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    /// Geometry.
    pub kind: GradientKind,
    /// At least two stops.
    pub stops: Vec<ColorStop>,
    /// Repeats past the last stop.
    pub repeating: bool,
}

/// A stop at no position of its own: spread evenly between its neighbors.
impl From<Hsla> for ColorStop {
    fn from(color: Hsla) -> Self {
        ColorStop {
            color: color.into(),
            position: None,
        }
    }
}

/// A stop at a fraction of the gradient line (`percentage(0.2)`) or a
/// length from its start (`px(12.0)`).
impl<P: Into<DefiniteLength>> From<(Hsla, P)> for ColorStop {
    fn from((color, position): (Hsla, P)) -> Self {
        ColorStop {
            color: color.into(),
            position: Some(position.into()),
        }
    }
}

impl Gradient {
    /// The gradient `t` of the way to `to` (`t` beyond 0..1 overshoots):
    /// each stop's color (in premultiplied RGBA, as CSS mixes them) and
    /// position, and the geometry's angle and center. `None` when the two
    /// do not interpolate and `to` applies at once, as CSS's discrete
    /// interpolation does: different kinds, sizes or repeating, a different
    /// number of stops, a linear gradient toward a different corner, or a
    /// stop placed in one and not the other, or as a fraction in one and a
    /// length in the other.
    pub fn lerp(&self, to: &Self, t: f32) -> Option<Self> {
        if self.repeating != to.repeating || self.stops.len() != to.stops.len() {
            return None;
        }
        let l = |a: f32, b: f32| a + (b - a) * t;
        let kind = match (self.kind, to.kind) {
            (GradientKind::Linear { angle: a }, GradientKind::Linear { angle: b }) => {
                GradientKind::Linear {
                    angle: Radians(l(a.0, b.0)),
                }
            }
            (a @ GradientKind::LinearCorner { .. }, b) if a == b => a,
            (
                GradientKind::Radial {
                    circle,
                    size,
                    x: ax,
                    y: ay,
                },
                GradientKind::Radial {
                    circle: bc,
                    size: bs,
                    x: bx,
                    y: by,
                },
            ) if circle == bc && size == bs => GradientKind::Radial {
                circle,
                size,
                x: Percentage(l(ax.0, bx.0)),
                y: Percentage(l(ay.0, by.0)),
            },
            (
                GradientKind::Conic {
                    from: af,
                    x: ax,
                    y: ay,
                },
                GradientKind::Conic {
                    from: bf,
                    x: bx,
                    y: by,
                },
            ) => GradientKind::Conic {
                from: Radians(l(af.0, bf.0)),
                x: Percentage(l(ax.0, bx.0)),
                y: Percentage(l(ay.0, by.0)),
            },
            _ => return None,
        };
        let stops = self
            .stops
            .iter()
            .zip(&to.stops)
            .map(|(a, b)| {
                let position = match (a.position, b.position) {
                    (None, None) => None,
                    (Some(DefiniteLength::Fraction(pa)), Some(DefiniteLength::Fraction(pb))) => {
                        Some(DefiniteLength::Fraction(Percentage(l(pa.0, pb.0))))
                    }
                    (Some(DefiniteLength::Absolute(pa)), Some(DefiniteLength::Absolute(pb))) => {
                        let (pa, pb) = (pa.to_points(REM_SIZE), pb.to_points(REM_SIZE));
                        Some(DefiniteLength::Absolute(AbsoluteLength::Points(Points(l(
                            pa.0, pb.0,
                        )))))
                    }
                    _ => return None,
                };
                Some(ColorStop {
                    color: lerp_color(a.color, b.color, t),
                    position,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Gradient {
            kind,
            stops,
            repeating: self.repeating,
        })
    }

    /// Whether a stop is placed in points, so the stops depend on the
    /// size of the box ([`Gradient::resolved_stops`]).
    pub fn has_lengths(&self) -> bool {
        self.stops
            .iter()
            .any(|s| matches!(s.position, Some(DefiniteLength::Absolute(_))))
    }

    /// The length of the gradient line over a box of `size`, what
    /// lengths of stops are fractions of (CSS Images 3): a linear
    /// gradient's line through the center, long enough that the corners
    /// get the end colors; a radial gradient's ray to the right, from the
    /// center to the ending shape; 0 for a conic gradient, whose stops
    /// are angles.
    pub fn line_length(&self, size: Size<Points>) -> Points {
        let (w, h) = (size.width.0, size.height.0);
        Points(match self.kind {
            GradientKind::Radial {
                circle,
                size: shape,
                x,
                y,
            } => radial_radii(circle, shape, x.0 * w, y.0 * h, w, h).0,
            GradientKind::Conic { .. } => 0.0,
            kind => {
                let angle = kind.linear_angle(size).unwrap_or(deg(180.0));
                let (s, c) = angle.sin_cos();
                (w * s).abs() + (h * c).abs()
            }
        })
    }

    /// Stop positions over a box of `size` as fractions of the gradient
    /// line, resolved as CSS does: lengths against the line's length,
    /// missing ones spread evenly, each at least the one before it.
    pub fn resolved_stops(&self, size: Size<Points>) -> Vec<(Color, Percentage)> {
        let mut out = Vec::with_capacity(self.stops.len());
        self.resolve_stops(size, &mut out);
        out
    }

    /// [`Gradient::resolved_stops`] into a reused buffer.
    pub fn resolve_stops(&self, size: Size<Points>, out: &mut Vec<(Color, Percentage)>) {
        let line = if self.has_lengths() {
            self.line_length(size)
        } else {
            Points::ZERO
        };
        out.clear();
        out.extend(self.stops.iter().map(|s| {
            let at = s.position.map_or(f32::NAN, |p| stop_fraction(p, line));
            (s.color, Percentage(at))
        }));
        let n = out.len();
        if n == 0 {
            return;
        }
        if out[0].1.is_nan() {
            out[0].1 = Percentage(0.0);
        }
        if out[n - 1].1.is_nan() {
            out[n - 1].1 = Percentage(1.0);
        }
        // From 0, not -∞: released apps' negative stops resolve to 0, as
        // they always have (docs/dev/compatibility.md, rule 4).
        let mut max = Percentage(0.0);
        for s in out.iter_mut().filter(|s| !s.1.is_nan()) {
            max = max.max(s.1);
            s.1 = max;
        }
        let mut i = 1;
        while i < n {
            if !out[i].1.is_nan() {
                i += 1;
                continue;
            }
            let start = i - 1;
            let mut end = i;
            while out[end].1.is_nan() {
                end += 1;
            }
            let (a, b) = (out[start].1, out[end].1);
            for (k, s) in out[i..end].iter_mut().enumerate() {
                s.1 = Percentage(a.0 + (b.0 - a.0) * (k + 1) as f32 / (end - start) as f32);
            }
            i = end;
        }
    }

    /// The stops over a box of `size` as a toolkit gradient that repeats
    /// nothing and takes stops within `0..=1` (Core Animation's, Android's
    /// shaders) draws them over `0..reach` of the gradient line (1: the
    /// whole line of a linear or conic gradient; a radial gradient's rings
    /// go on past its ending shape, to the box's farthest corner): the
    /// positions as fractions of `reach`. A repeating gradient's stops are
    /// repeated over all of it, with period last − first, both ways (CSS
    /// Images 3), and cut at both ends with the colors there. A
    /// non-repeating gradient's, or one whose period is too short to
    /// repeat, are [`Gradient::resolved_stops`].
    pub fn unrolled_stops(
        &self,
        size: Size<Points>,
        reach: Percentage,
    ) -> Vec<(Color, Percentage)> {
        let stops = self.resolved_stops(size);
        let reach = reach.0.max(f32::EPSILON);
        let mut out = match self
            .repeating
            .then(|| repeat_stops(&stops, reach))
            .flatten()
        {
            Some(tiled) => cut_stops(&tiled, Percentage(reach)),
            None => stops,
        };
        if reach != 1.0 {
            for s in &mut out {
                s.1 = Percentage(s.1.0 / reach);
            }
        }
        out
    }
}

/// Most stops [`Gradient::unrolled_stops`] repeats a gradient's into: a
/// period of 1pt along a long line fits, a vanishing one is drawn once.
const MAX_UNROLLED_STOPS: usize = 16_384;

/// The copies of `stops` (ascending fractions of the line), one period
/// (last − first) apart, that reach into `0..reach`: from the one ending
/// before it to the one starting after it. `None` for a period too short
/// to repeat, or more copies than [`MAX_UNROLLED_STOPS`] holds.
#[expect(
    clippy::cast_possible_truncation,
    reason = "Converts computed positions to bounded repeat indices or rounded color bytes."
)]
pub(super) fn repeat_stops(
    stops: &[(Color, Percentage)],
    reach: f32,
) -> Option<Vec<(Color, Percentage)>> {
    let (first, last) = (stops.first()?.1.0, stops.last()?.1.0);
    let period = last - first;
    if !period.is_finite() || period <= 1e-4 {
        return None;
    }
    let start = ((0.0 - last) / period).floor();
    let end = ((reach - first) / period).ceil();
    // i32::MAX rounds up in f32, so the upper bound is exclusive.
    let index_range = i32::MIN as f32..-(i32::MIN as f32);
    if !index_range.contains(&start) || !index_range.contains(&end) || start > end {
        return None;
    }
    let copies = i64::from(end as i32) - i64::from(start as i32) + 1;
    if usize::try_from(copies).ok()? > MAX_UNROLLED_STOPS / stops.len() {
        return None;
    }
    let mut out: Vec<(Color, Percentage)> = (start as i32..=end as i32)
        .flat_map(|k| {
            let shift = k as f32 * period;
            stops
                .iter()
                .map(move |&(c, p)| (c, Percentage(p.0 + shift)))
        })
        .collect();
    // A copy's first stop may round to a hair before the last one's.
    let mut max = Percentage(f32::NEG_INFINITY);
    for s in &mut out {
        max = max.max(s.1);
        s.1 = max;
    }
    Some(out)
}

/// `stops` (ascending positions) cut to `0..=reach`: those inside as they
/// are, and at each end the color there (at a hard edge at `0`, the later
/// stop; at a hard edge at `reach`, the earlier incoming stop).
pub(crate) fn cut_stops(
    stops: &[(Color, Percentage)],
    reach: Percentage,
) -> Vec<(Color, Percentage)> {
    let color_at_start = |t: f32| {
        let Some(i) = stops.iter().rposition(|s| s.1.0 <= t) else {
            return stops.first().map_or(Color::TRANSPARENT, |s| s.0);
        };
        match stops.get(i + 1) {
            Some(&(c, p)) if p.0 > stops[i].1.0 => {
                lerp_color(stops[i].0, c, (t - stops[i].1.0) / (p.0 - stops[i].1.0))
            }
            _ => stops[i].0,
        }
    };
    let color_at_end = |t: f32| {
        let Some(i) = stops.iter().position(|s| s.1.0 >= t) else {
            return stops.last().map_or(Color::TRANSPARENT, |s| s.0);
        };
        match i.checked_sub(1).and_then(|prev| stops.get(prev)) {
            Some(&(c, p)) if stops[i].1.0 > t && p.0 < stops[i].1.0 => {
                lerp_color(c, stops[i].0, (t - p.0) / (stops[i].1.0 - p.0))
            }
            _ => stops[i].0,
        }
    };
    let mut out = Vec::with_capacity(stops.len() + 2);
    out.push((color_at_start(0.0), Percentage(0.0)));
    out.extend(stops.iter().copied().filter(|s| s.1.0 > 0.0 && s.1 < reach));
    out.push((color_at_end(reach.0), reach));
    out
}

/// The radii of a radial gradient's ending shape centered at `cx`, `cy`
/// in a `w` × `h` box.
pub fn radial_radii(
    circle: bool,
    size: GradientSize,
    cx: f32,
    cy: f32,
    w: f32,
    h: f32,
) -> (f32, f32) {
    let near = (cx.min(w - cx).abs(), cy.min(h - cy).abs());
    let far = (cx.max(w - cx).abs(), cy.max(h - cy).abs());
    if circle {
        let r = match size {
            GradientSize::ClosestSide => near.0.min(near.1),
            GradientSize::FarthestSide => far.0.max(far.1),
            GradientSize::ClosestCorner => near.0.hypot(near.1),
            GradientSize::FarthestCorner => far.0.hypot(far.1),
        };
        return (r, r);
    }
    // An ellipse to a corner keeps the side ellipse's aspect ratio.
    let s = std::f32::consts::SQRT_2;
    match size {
        GradientSize::ClosestSide => near,
        GradientSize::FarthestSide => far,
        GradientSize::ClosestCorner => (near.0 * s, near.1 * s),
        GradientSize::FarthestCorner => (far.0 * s, far.1 * s),
    }
}

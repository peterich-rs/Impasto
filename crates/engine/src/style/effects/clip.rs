//! Clip shapes, insets, and box shadows.

use super::*;

/// Radius specification for `clip-path: circle(...)` and `ellipse(...)`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum ClipRadius {
    Length(DefiniteLength),
    #[default]
    ClosestSide,
    FarthestSide,
}

/// Supported CSS `clip-path` shapes (`inset()`, `circle()`, `ellipse()`, `polygon()`, `path()`).
#[derive(Debug, Clone, PartialEq)]
pub enum ClipShape {
    Inset(ClipInset),
    Circle {
        radius: ClipRadius,
        center: [DefiniteLength; 2],
    },
    Ellipse {
        rx: ClipRadius,
        ry: ClipRadius,
        center: [DefiniteLength; 2],
    },
    Polygon {
        even_odd: bool,
        points: Arc<[(DefiniteLength, DefiniteLength)]>,
    },
    Path {
        even_odd: bool,
        data: Arc<str>,
    },
}

/// `clipPath`: CSS's `inset()` shape, a rectangle inset from the view's
/// border box, its corners rounded (`inset(8px 0 0 50% round 12px)`).
/// Everything the view draws shows only inside it (its background, borders,
/// shadows and the views in it), and only there is the view, or anything in
/// it, hit. It transitions (`transitionProperty: "clip-path"`), each edge and
/// radius on its own, so a panel can open out of a corner.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub struct ClipInset {
    /// How far each edge moves in, in points (negative: out), besides
    /// [`Self::fractions`].
    pub offsets: Edges<Points>,
    /// How far each edge moves in as a fraction of the box's width (left and
    /// right) or height (top and bottom): CSS's percentages. An edge is at
    /// its offset plus its fraction of the size, as CSS's `calc()`, which is
    /// what an inset between a length and a percentage interpolates to.
    pub fractions: Edges<Percentage>,
    /// The corners' radii (`round`): circular, scaled down as a border's are
    /// where they do not fit.
    pub radii: Corners<Points>,
}

impl ClipInset {
    /// No inset and square corners: the border box.
    pub const fn new() -> Self {
        Self {
            offsets: Edges {
                top: Points::ZERO,
                right: Points::ZERO,
                bottom: Points::ZERO,
                left: Points::ZERO,
            },
            fractions: Edges {
                top: Percentage(0.0),
                right: Percentage(0.0),
                bottom: Percentage(0.0),
                left: Percentage(0.0),
            },
            radii: Corners {
                top_left: Points::ZERO,
                top_right: Points::ZERO,
                bottom_right: Points::ZERO,
                bottom_left: Points::ZERO,
            },
        }
    }

    /// Moves every edge in by `length`.
    pub fn inset(self, length: impl Into<DefiniteLength>) -> Self {
        let length = length.into();
        self.top(length).right(length).bottom(length).left(length)
    }

    /// Moves the top edge down by `length` (a fraction: of the height).
    pub fn top(mut self, length: impl Into<DefiniteLength>) -> Self {
        (self.offsets.top, self.fractions.top) = edge(length.into());
        self
    }

    /// Moves the right edge left by `length` (a fraction: of the width).
    pub fn right(mut self, length: impl Into<DefiniteLength>) -> Self {
        (self.offsets.right, self.fractions.right) = edge(length.into());
        self
    }

    /// Moves the bottom edge up by `length` (a fraction: of the height).
    pub fn bottom(mut self, length: impl Into<DefiniteLength>) -> Self {
        (self.offsets.bottom, self.fractions.bottom) = edge(length.into());
        self
    }

    /// Moves the left edge right by `length` (a fraction: of the width).
    pub fn left(mut self, length: impl Into<DefiniteLength>) -> Self {
        (self.offsets.left, self.fractions.left) = edge(length.into());
        self
    }

    /// Rounds every corner by `radius`.
    pub fn rounded(mut self, radius: impl Into<Points>) -> Self {
        self.radii = Corners::all(radius.into());
        self
    }

    /// Rounds each corner by its own radius.
    pub fn corner_radii(mut self, radii: Corners<Points>) -> Self {
        self.radii = radii;
        self
    }

    /// The rectangle it clips a box of `size` to, in the box's coordinates,
    /// and its radii fitted to it. As CSS: two opposite edges that would
    /// pass each other are moved in proportion until they meet, and radii
    /// that do not fit are scaled down together.
    pub fn resolve(&self, size: Size<Points>) -> (Bounds<Points>, CornerRadii) {
        let (w, h) = (size.width.0.max(0.0), size.height.0.max(0.0));
        let at = |o: Points, f: Percentage, len: f32| o.0 + f.0 * len;
        let (mut top, mut bottom) = (
            at(self.offsets.top, self.fractions.top, h),
            at(self.offsets.bottom, self.fractions.bottom, h),
        );
        let (mut left, mut right) = (
            at(self.offsets.left, self.fractions.left, w),
            at(self.offsets.right, self.fractions.right, w),
        );
        let meet = |a: &mut f32, b: &mut f32, len: f32| {
            let sum = *a + *b;
            if sum > len && sum > 0.0 {
                let k = len / sum;
                *a *= k;
                *b *= k;
            }
        };
        meet(&mut top, &mut bottom, h);
        meet(&mut left, &mut right, w);
        let rect = Bounds::new(
            point(Points(left), Points(top)),
            size_of((w - left - right).max(0.0), (h - top - bottom).max(0.0)),
        );
        let radii = CornerRadii::circular(self.radii.map(|r| r.max(Points::ZERO))).fit(rect.size);
        (rect, radii)
    }

    /// The outline of the shape in a box of `size`, clockwise on screen
    /// from the top edge, its corners circular arcs. Always the same
    /// segments (a corner of radius 0 is a curve of length 0), so two
    /// outlines interpolate segment by segment, as Core Animation animates
    /// a path.
    pub fn outline(&self, size: Size<Points>, out: &mut impl FnMut(crate::style::shape::Segment)) {
        use crate::style::shape::Segment;
        // A quarter circle's control points: `4/3 · (√2 − 1)` of the radius
        // along each tangent.
        const K: f32 = 0.552_284_8;
        let (rect, radii) = self.resolve(size);
        let (x0, y0) = (rect.origin.x.0, rect.origin.y.0);
        let (x1, y1) = (x0 + rect.size.width.0, y0 + rect.size.height.0);
        let (tl, tr, br, bl) = (
            radii.top_left.0,
            radii.top_right.0,
            radii.bottom_right.0,
            radii.bottom_left.0,
        );
        let p = |x: f32, y: f32| point(Points(x), Points(y));
        let c =
            |c1: Point<Points>, c2: Point<Points>, to: Point<Points>| Segment::Cubic([c1, c2, to]);
        out(Segment::Move(p(x0 + tl, y0)));
        out(Segment::Line(p(x1 - tr, y0)));
        out(c(
            p(x1 - tr + K * tr, y0),
            p(x1, y0 + tr - K * tr),
            p(x1, y0 + tr),
        ));
        out(Segment::Line(p(x1, y1 - br)));
        out(c(
            p(x1, y1 - br + K * br),
            p(x1 - br + K * br, y1),
            p(x1 - br, y1),
        ));
        out(Segment::Line(p(x0 + bl, y1)));
        out(c(
            p(x0 + bl - K * bl, y1),
            p(x0, y1 - bl + K * bl),
            p(x0, y1 - bl),
        ));
        out(Segment::Line(p(x0, y0 + tl)));
        out(c(
            p(x0, y0 + tl - K * tl),
            p(x0 + tl - K * tl, y0),
            p(x0 + tl, y0),
        ));
        out(Segment::Close);
    }

    /// Whether `p` (in the coordinates of a box of `size`) is inside it.
    pub fn contains(&self, size: Size<Points>, p: Point<Points>) -> bool {
        let (rect, radii) = self.resolve(size);
        let (x0, y0) = (rect.origin.x.0, rect.origin.y.0);
        let (x1, y1) = (x0 + rect.size.width.0, y0 + rect.size.height.0);
        let (x, y) = (p.x.0, p.y.0);
        if !(x >= x0 && y >= y0 && x < x1 && y < y1) {
            return false;
        }
        // In a corner's square, the point must be within its circle.
        let outside = |r: Points, cx: f32, cy: f32, beyond_x: bool, beyond_y: bool| {
            let r = r.0;
            r > 0.0 && beyond_x && beyond_y && {
                let (dx, dy) = (x - cx, y - cy);
                dx * dx + dy * dy > r * r
            }
        };
        let (tl, tr, br, bl) = (
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        );
        !(outside(tl, x0 + tl.0, y0 + tl.0, x < x0 + tl.0, y < y0 + tl.0)
            || outside(tr, x1 - tr.0, y0 + tr.0, x > x1 - tr.0, y < y0 + tr.0)
            || outside(br, x1 - br.0, y1 - br.0, x > x1 - br.0, y > y1 - br.0)
            || outside(bl, x0 + bl.0, y1 - bl.0, x < x0 + bl.0, y > y1 - bl.0))
    }

    /// The inset `t` of the way from `self` to `to`, edge by edge and
    /// corner by corner (`t` beyond 0..1 overshoots, radii stay at 0 or
    /// more).
    pub fn lerp(&self, to: &Self, t: f32) -> Self {
        let l = |a: f32, b: f32| a + (b - a) * t;
        let lp = |a: Points, b: Points| Points(l(a.0, b.0));
        let lf = |a: Percentage, b: Percentage| Percentage(l(a.0, b.0));
        Self {
            offsets: Edges {
                top: lp(self.offsets.top, to.offsets.top),
                right: lp(self.offsets.right, to.offsets.right),
                bottom: lp(self.offsets.bottom, to.offsets.bottom),
                left: lp(self.offsets.left, to.offsets.left),
            },
            fractions: Edges {
                top: lf(self.fractions.top, to.fractions.top),
                right: lf(self.fractions.right, to.fractions.right),
                bottom: lf(self.fractions.bottom, to.fractions.bottom),
                left: lf(self.fractions.left, to.fractions.left),
            },
            radii: Corners {
                top_left: lp(self.radii.top_left, to.radii.top_left).max(Points::ZERO),
                top_right: lp(self.radii.top_right, to.radii.top_right).max(Points::ZERO),
                bottom_right: lp(self.radii.bottom_right, to.radii.bottom_right).max(Points::ZERO),
                bottom_left: lp(self.radii.bottom_left, to.radii.bottom_left).max(Points::ZERO),
            },
        }
    }
}

/// An edge's length as an offset in points and a fraction.
fn edge(length: DefiniteLength) -> (Points, Percentage) {
    match length {
        DefiniteLength::Absolute(a) => (a.to_points(REM_SIZE), Percentage(0.0)),
        DefiniteLength::Fraction(f) => (Points::ZERO, f),
    }
}

fn size_of(width: f32, height: f32) -> Size<Points> {
    size(Points(width), Points(height))
}

/// One layer of `boxShadow` (CSS `box-shadow`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BoxShadow {
    /// Horizontal offset.
    pub offset_x: Points,
    /// Vertical offset.
    pub offset_y: Points,
    /// Blur radius (CSS: twice the Gaussian's standard deviation).
    pub blur: Points,
    /// How far the shadow's shape grows (negative: shrinks).
    pub spread: Points,
    /// Color.
    pub color: Color,
    /// Drawn inside the box, over the background.
    pub inset: bool,
}

impl BoxShadow {
    /// True if the layer draws anything.
    pub fn is_visible(&self) -> bool {
        !self.color.is_transparent()
    }
}

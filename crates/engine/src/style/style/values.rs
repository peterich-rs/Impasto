use std::hash::Hash;

use super::{
    AbsoluteLength, AlignContent, AlignItems, AppRegion, Arc, BlendMode, BoxShadow, ClipRadius,
    ClipShape, Color, Corners, Cursor, DecorationStyle, DefiniteLength, Dimension, Display, Edges,
    EllipsizeMode, EnvVar, Filter, FlexDirection, FlexWrap, FontFamily, FontVariant, GlassEffect,
    Gradient, Keyframes, LengthPercentage, LengthPercentageAuto, ObjectPosition, OrderedFloat,
    Percentage, Points, Position, REM_SIZE, Rc, Size, SvgPaint, TextAlign, TextDecoration,
    TextShadow, TextTransform, TransformKind, TransformOrigin, TransitionProps, VerticalAlign,
    grid,
};

/// [`Corners<Points>`] with the curve they are drawn with.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CornerRadii {
    /// Top left.
    pub top_left: Points,
    /// Top right.
    pub top_right: Points,
    /// Bottom right.
    pub bottom_right: Points,
    /// Bottom left.
    pub bottom_left: Points,
    /// `borderCurve: "continuous"`: corners whose curvature grows from the
    /// edges (iOS app icons) instead of circular arcs; see [`crate::style::shape`].
    pub continuous: bool,
}

impl CornerRadii {
    /// The same circular radius on every corner.
    pub const fn all(r: Points) -> Self {
        Self {
            top_left: r,
            top_right: r,
            bottom_right: r,
            bottom_left: r,
            continuous: false,
        }
    }

    /// Circular corners with these radii.
    pub const fn circular(corners: Corners<Points>) -> Self {
        Self {
            top_left: corners.top_left,
            top_right: corners.top_right,
            bottom_right: corners.bottom_right,
            bottom_left: corners.bottom_left,
            continuous: false,
        }
    }

    /// The radii, without the curve.
    #[inline]
    pub const fn corners(self) -> Corners<Points> {
        Corners {
            top_left: self.top_left,
            top_right: self.top_right,
            bottom_right: self.bottom_right,
            bottom_left: self.bottom_left,
        }
    }

    /// `[top_left, top_right, bottom_right, bottom_left]`.
    #[inline]
    pub const fn to_array(self) -> [Points; 4] {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
    }

    /// True if no corner is rounded.
    #[inline]
    pub fn is_zero(&self) -> bool {
        self.to_array().iter().all(|&r| r <= Points::ZERO)
    }

    /// The radius shared by every rounded corner, if they all share one.
    /// Platforms render such shapes with a single radius plus a mask of
    /// the rounded corners (no paths).
    pub fn shared(&self) -> Option<Points> {
        let mut shared = Points::ZERO;
        for r in self.to_array() {
            if r > Points::ZERO {
                if shared > Points::ZERO && r != shared {
                    return None;
                }
                shared = r;
            }
        }
        Some(shared)
    }

    /// Scales the radii down so adjacent corners do not overlap on a box
    /// of `size` (CSS rule).
    pub fn fit(self, size: Size<Points>) -> Self {
        let ratio = |side: Points, a: Points, b: Points| {
            if a + b > side { side / (a + b) } else { 1.0 }
        };
        let (width, height) = (size.width, size.height);
        let f = ratio(width, self.top_left, self.top_right)
            .min(ratio(width, self.bottom_left, self.bottom_right))
            .min(ratio(height, self.top_left, self.bottom_left))
            .min(ratio(height, self.top_right, self.bottom_right))
            .max(0.0);
        if f >= 1.0 {
            return self;
        }
        Self {
            top_left: self.top_left * f,
            top_right: self.top_right * f,
            bottom_right: self.bottom_right * f,
            bottom_left: self.bottom_left * f,
            ..self
        }
    }

    /// The radii of a curve `d` inside this one (e.g. the inner edge of a
    /// border).
    pub fn inset(self, d: Points) -> Self {
        Self {
            top_left: (self.top_left - d).max(Points::ZERO),
            top_right: (self.top_right - d).max(Points::ZERO),
            bottom_right: (self.bottom_right - d).max(Points::ZERO),
            bottom_left: (self.bottom_left - d).max(Points::ZERO),
            ..self
        }
    }
}

impl From<CornerRadii> for Corners<Points> {
    fn from(radii: CornerRadii) -> Self {
        radii.corners()
    }
}

/// How borders are drawn (`borderStyle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderStyle {
    /// A solid line (default).
    #[default]
    Solid,
    /// Dashes.
    Dashed,
    /// Dots.
    Dotted,
}

/// Border widths and colors, per side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Borders {
    /// Widths.
    pub widths: Edges<Points>,
    /// Colors: top, right, bottom, left.
    pub colors: [Color; 4],
    /// Line style.
    pub style: BorderStyle,
}

impl Borders {
    /// No border.
    pub const NONE: Borders = Borders {
        widths: Edges {
            top: Points::ZERO,
            right: Points::ZERO,
            bottom: Points::ZERO,
            left: Points::ZERO,
        },
        colors: [Color::BLACK; 4],
        style: BorderStyle::Solid,
    };

    /// True if some side draws something.
    pub fn is_visible(&self) -> bool {
        let widths = self.widths.to_array();
        (0..4).any(|i| widths[i] > Points::ZERO && !self.colors[i].is_transparent())
    }

    /// `(width, color)` when every side is the same.
    pub fn uniform(&self) -> Option<(Points, Color)> {
        let widths = self.widths.to_array();
        let [w, ..] = widths;
        let [c, ..] = self.colors;
        (widths.iter().all(|&x| x == w) && self.colors.iter().all(|&x| x == c)).then_some((w, c))
    }

    /// The width of side `side`: 0 top, 1 right, 2 bottom, 3 left (the
    /// order of `colors`).
    pub fn width(&self, side: usize) -> Points {
        match side {
            0 => self.widths.top,
            1 => self.widths.right,
            2 => self.widths.bottom,
            _ => self.widths.left,
        }
    }

    pub(super) fn width_mut(&mut self, side: usize) -> &mut Points {
        match side {
            0 => &mut self.widths.top,
            1 => &mut self.widths.right,
            2 => &mut self.widths.bottom,
            _ => &mut self.widths.left,
        }
    }
}

impl Default for Borders {
    fn default() -> Self {
        Self::NONE
    }
}

/// An authored style property value.
#[derive(Debug, Clone, Copy)]
pub enum StyleValue<'a> {
    /// A boolean flag.
    Bool(bool),
    /// A number.
    Number(f32),
    /// A string.
    Str(&'a str),
    /// `null` / `undefined`: resets the property to its default.
    Null,
}

/// CSS's `line-height` (`lineHeight`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum LineHeight {
    /// The font's own (`normal`).
    #[default]
    Normal,
    /// Points (`"20px"`).
    Points(Points),
    /// A multiple of the font size, which nested texts take with their own
    /// size (a number: `1.5`).
    Multiple(f32),
    /// A multiple of the element's own font size, which nested texts take
    /// as points (`"1.5em"`, `"150%"`).
    Em(f32),
}

impl From<Points> for LineHeight {
    fn from(points: Points) -> Self {
        LineHeight::Points(points)
    }
}

impl From<crate::style::geometry::Rems> for LineHeight {
    fn from(rems: crate::style::geometry::Rems) -> Self {
        LineHeight::Points(rems.to_points(REM_SIZE))
    }
}

impl From<AbsoluteLength> for LineHeight {
    fn from(length: AbsoluteLength) -> Self {
        LineHeight::Points(length.to_points(REM_SIZE))
    }
}

/// A grid template as a style holds it (`gridTemplateColumns`).
#[derive(Debug, Clone, PartialEq)]
pub struct GridTemplateValue(pub(super) Rc<grid::Template>);

/// A value for [`Style::apply_value`](super::Style::apply_value).
/// [`StyleKey::parse_value`](super::StyleKey::parse_value) parses TSX styles once.
/// Classes and Rust's typed styles construct values directly.
#[derive(Debug, Clone, PartialEq)]
pub enum PropertyValue {
    /// The property's default (`null`).
    Default,
    /// `display`.
    Display(Display),
    /// `boxSizing`.
    BoxSizing(taffy::BoxSizing),
    /// `position`: Taffy's, then whether it is `fixed` and `sticky`.
    Position(Position, bool, bool),
    /// `flexDirection`.
    FlexDirection(FlexDirection),
    /// `flexWrap`.
    FlexWrap(FlexWrap),
    /// `flex`: grow, shrink and basis.
    Flex(OrderedFloat<f32>, OrderedFloat<f32>, Dimension),
    /// A number (`flexGrow`, `zIndex`, `opacity`).
    Number(OrderedFloat<f32>),
    /// A number or none (`aspectRatio`).
    OptNumber(Option<OrderedFloat<f32>>),
    /// A size (`width`, `flexBasis`).
    Dimension(Dimension),
    /// A length, a percentage or `auto` (`margin`, `top`, `minWidth`).
    Lpa(LengthPercentageAuto),
    /// A length or a percentage (`padding`, `gap`).
    Lp(LengthPercentage),
    /// [`PropertyValue::Lpa`] or unset (`marginStart`).
    OptLpa(Option<LengthPercentageAuto>),
    /// [`PropertyValue::Lp`] or unset (`paddingStart`).
    OptLp(Option<LengthPercentage>),
    /// Points (`borderWidth`, `borderRadius`, `outlineWidth`).
    Points(Points),
    /// Points or unset (`fontSize`, a corner's radius).
    OptPoints(Option<Points>),
    /// `alignContent`, `justifyContent`.
    AlignContent(AlignContent),
    /// `alignItems`, `alignSelf` (`None`: `auto`), `justifyItems`.
    AlignItems(Option<AlignItems>),
    /// `verticalAlign`.
    VerticalAlign(VerticalAlign),
    /// Right to left (`Some(true)`), left to right, or unset (`direction`,
    /// `writingDirection`, `fontStyle`'s italic).
    OptBool(Option<bool>),
    /// A flag (`overflow: hidden`, `visibility: hidden`, `borderCurve:
    /// continuous`, `backfaceVisibility: hidden`).
    Bool(bool),
    /// A color or unset.
    Color(Option<Color>),
    /// CSS's `currentColor`, written out: the node's text color.
    CurrentColor,
    /// A value that writes `currentColor` inside it, parsed with a
    /// stand-in color, and its text, parsed again with the node's color.
    Deferred(Box<str>, Box<PropertyValue>),
    /// `borderStyle`, `outlineStyle`: the style and whether it hides the
    /// line (`none`).
    BorderStyle(BorderStyle, bool),
    /// `objectFit` (`None`: the element's default).
    ObjectFit(Option<crate::style::ResizeMode>),
    /// `objectPosition`.
    ObjectPosition(ObjectPosition),
    /// A transform property's steps.
    Transform(Box<[(TransformKind, f32)]>),
    /// `transformOrigin`.
    TransformOrigin(TransformOrigin),
    /// `fontWeight`.
    FontWeight(Option<u16>),
    /// `lineHeight`.
    LineHeight(LineHeight),
    /// `fontFamily`.
    FontFamily(Option<FontFamily>),
    /// `letterSpacing`: points, or ems of the font size.
    LetterSpacing(Option<Points>, Option<OrderedFloat<f32>>),
    /// `textIndent`: points, or ems of the font size.
    TextIndent(Option<Points>, Option<OrderedFloat<f32>>),
    /// `fontSize`: points, or a multiple of the inherited font size.
    FontSize(Option<Points>, Option<OrderedFloat<f32>>),
    /// `textDecorationLine`.
    TextDecoration(Option<TextDecoration>),
    /// `fontVariant`.
    FontVariant(Option<FontVariant>),
    /// `textShadow`: the widest layer and whether it names its color.
    TextShadow(Option<(TextShadow, bool)>),
    /// `textTransform`.
    TextTransform(Option<TextTransform>),
    /// `textAlign`, and whether it is physical (`left` / `right`).
    TextAlign(Option<TextAlign>, bool),
    /// `boxShadow`'s layers, each with whether it names its color.
    Shadows(Rc<[(BoxShadow, bool)]>),
    /// `backgroundImage`, `maskImage`.
    Gradients(Rc<[Gradient]>),
    /// `clipPath` (`None`: `none`).
    ClipPath(Option<ClipShape>),
    /// `filter`, `backdropFilter`, each with whether a `drop-shadow()`
    /// names its color.
    Filters(Rc<[(Filter, bool)]>),
    /// `glassEffect`.
    GlassEffect(GlassEffect),
    /// `mixBlendMode`.
    BlendMode(BlendMode),
    /// `cursor`.
    Cursor(Cursor),
    /// `appRegion`.
    AppRegion(AppRegion),
    /// `transitionProperty`.
    TransitionProps(TransitionProps),
    /// Milliseconds (durations, delays).
    Ms(OrderedFloat<f32>),
    /// A timing function's cubic Bézier control points.
    Easing([OrderedFloat<f32>; 4]),
    /// `transitionTimingFunction`'s `spring(stiffness, damping, mass)`.
    Spring(crate::style::effects::Spring),
    /// `animationName`.
    Keyframes(Option<Keyframes>),
    /// `animationIterationCount` (`None`: forever).
    Iterations(Option<u32>),
    /// `fill`, `stroke` (`None`: unset, inherited).
    Paint(Option<SvgPaint>),
    /// `strokeDasharray` (empty: `none`).
    Dashes(Option<Arc<[Points]>>),
    /// A margin or padding of a length (points) plus an environment
    /// variable (`calc(env(safe-area-inset-top) + 8px)`).
    EnvLength(Points, EnvVar),
    /// `textAlignVertical`: 0% the top, 50% the middle, 100% the bottom.
    AlignVertical(Option<Percentage>),
    /// `numberOfLines` (`Some(0)`: no clamp).
    NumberOfLines(Option<u32>),
    /// `textOverflow`.
    TextOverflow(Option<EllipsizeMode>),
    /// Replacement glyphs for the last visible line.
    Ellipsis(Option<Arc<str>>),
    /// `pointerEvents`.
    PointerEvents(Option<crate::style::PointerEvents>),
    /// `textDecorationStyle`.
    DecorationStyle(Option<DecorationStyle>),
    /// `gridTemplateColumns`, `gridTemplateRows`.
    GridTemplate(GridTemplateValue),
    /// `gridAutoColumns`, `gridAutoRows`.
    GridTracks(Rc<[taffy::TrackSizingFunction]>),
    /// `gridAutoFlow`.
    GridAutoFlow(taffy::GridAutoFlow),
    /// `gridColumn`, `gridRow`.
    GridLine(taffy::Line<taffy::GridPlacement<String>>),
    /// `gridColumnStart` and the other lines.
    GridPlacement(taffy::GridPlacement<String>),
}

impl PropertyValue {
    /// A grid template's value.
    pub(crate) fn grid_template(template: grid::Template) -> Self {
        PropertyValue::GridTemplate(GridTemplateValue(Rc::new(template)))
    }
}

impl Eq for PropertyValue {}

impl Hash for PropertyValue {
    /// The variant and its payload: values that compare equal hash alike,
    /// and values that differ (a width's points, a padding's) hash apart,
    /// as the styles of Rust elements key their lowered rules by their
    /// declarations, which differ in little else. Floats hash as
    /// `OrderedFloat`s (`f32`'s `==` has `0.0 == -0.0`), taffy's lengths by
    /// the bits they compare by, lists by their length (their items are
    /// only compared). Every variant is matched, so a new one says how it
    /// hashes.
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        use std::mem::discriminant;

        use PropertyValue as V;
        /// A taffy length as it compares: its tag and its value's bits.
        fn raw(length: taffy::CompactLength) -> (usize, u32) {
            (length.tag(), length.value().to_bits())
        }
        discriminant(self).hash(state);
        match self {
            V::Default | V::CurrentColor => {}
            V::Display(d) => discriminant(d).hash(state),
            V::BoxSizing(b) => discriminant(b).hash(state),
            V::Position(p, a, b) => (discriminant(p), a, b).hash(state),
            V::FlexDirection(d) => discriminant(d).hash(state),
            V::FlexWrap(w) => discriminant(w).hash(state),
            V::Flex(grow, shrink, basis) => (grow, shrink, raw(basis.into_raw())).hash(state),
            V::Number(n) | V::Ms(n) => n.hash(state),
            V::OptNumber(n) => n.hash(state),
            V::Dimension(d) => raw(d.into_raw()).hash(state),
            V::Lpa(l) => raw(l.into_raw()).hash(state),
            V::Lp(l) => raw(l.into_raw()).hash(state),
            V::OptLpa(l) => l.map(|l| raw(l.into_raw())).hash(state),
            V::OptLp(l) => l.map(|l| raw(l.into_raw())).hash(state),
            V::Points(p) => p.hash(state),
            V::OptPoints(p) => p.hash(state),
            V::AlignContent(a) => (discriminant(&a.keyword), discriminant(&a.safety)).hash(state),
            V::AlignItems(a) => a
                .map(|a| (discriminant(&a.keyword), discriminant(&a.safety)))
                .hash(state),
            V::VerticalAlign(v) => v.hash(state),
            V::OptBool(b) => b.hash(state),
            V::Bool(b) => b.hash(state),
            V::Color(c) => c.hash(state),
            V::Deferred(s, _) => s.hash(state),
            V::BorderStyle(s, b) => (discriminant(s), b).hash(state),
            V::ObjectFit(f) => f.as_ref().map(discriminant).hash(state),
            V::ObjectPosition(p) => {
                (p.x.from_end, p.x.offset, p.y.from_end, p.y.offset).hash(state)
            }
            V::Transform(steps) => steps.len().hash(state),
            V::TransformOrigin(o) => (o.x, o.y, o.z).hash(state),
            V::FontWeight(w) => w.hash(state),
            V::LineHeight(l) => {
                discriminant(l).hash(state);
                if let LineHeight::Points(Points(v)) | LineHeight::Multiple(v) | LineHeight::Em(v) =
                    l
                {
                    OrderedFloat(*v).hash(state);
                }
            }
            V::FontFamily(f) => f.hash(state),
            V::LetterSpacing(p, n) | V::FontSize(p, n) | V::TextIndent(p, n) => (p, n).hash(state),
            V::TextDecoration(d) => d.hash(state),
            V::FontVariant(v) => v.hash(state),
            V::TextShadow(s) => s
                .map(|(s, b)| (s.color, s.offset_x, s.offset_y, s.radius, b))
                .hash(state),
            V::TextTransform(t) => t.hash(state),
            V::TextAlign(a, b) => (a.as_ref().map(discriminant), b).hash(state),
            V::Shadows(l) => l.len().hash(state),
            V::Gradients(l) => l.len().hash(state),
            V::ClipPath(c) => match c {
                None => 0u8.hash(state),
                Some(ClipShape::Inset(c)) => {
                    1u8.hash(state);
                    (c.offsets, c.fractions, c.radii).hash(state);
                }
                Some(ClipShape::Circle { radius, center }) => {
                    2u8.hash(state);
                    hash_clip_radius(*radius, state);
                    hash_definite_length(center[0], state);
                    hash_definite_length(center[1], state);
                }
                Some(ClipShape::Ellipse { rx, ry, center }) => {
                    3u8.hash(state);
                    hash_clip_radius(*rx, state);
                    hash_clip_radius(*ry, state);
                    hash_definite_length(center[0], state);
                    hash_definite_length(center[1], state);
                }
                Some(ClipShape::Polygon { even_odd, points }) => {
                    4u8.hash(state);
                    even_odd.hash(state);
                    points.len().hash(state);
                }
                Some(ClipShape::Path { even_odd, data }) => {
                    5u8.hash(state);
                    even_odd.hash(state);
                    data.hash(state);
                }
            },
            V::Filters(l) => l.len().hash(state),
            V::GlassEffect(g) => discriminant(g).hash(state),
            V::BlendMode(m) => discriminant(m).hash(state),
            V::Cursor(c) => discriminant(c).hash(state),
            V::AppRegion(r) => discriminant(r).hash(state),
            V::TransitionProps(p) => p.0.hash(state),
            V::Easing(e) => e.hash(state),
            V::Spring(s) => [s.stiffness, s.damping, s.mass]
                .map(OrderedFloat)
                .hash(state),
            V::Keyframes(k) => k.as_ref().map(discriminant).hash(state),
            V::Iterations(n) | V::NumberOfLines(n) => n.hash(state),
            V::Paint(p) => {
                p.as_ref().map(discriminant).hash(state);
                if let Some(SvgPaint::Color(c)) = p {
                    c.hash(state);
                }
            }
            V::Dashes(d) => d.as_deref().hash(state),
            V::EnvLength(p, var) => (p, discriminant(var)).hash(state),
            V::AlignVertical(p) => p.hash(state),
            V::TextOverflow(m) => m.hash(state),
            V::Ellipsis(v) => v.hash(state),
            V::PointerEvents(p) => p.as_ref().map(discriminant).hash(state),
            V::DecorationStyle(s) => s.hash(state),
            V::GridTemplate(t) => t.0.0.len().hash(state),
            V::GridTracks(l) => l.len().hash(state),
            V::GridAutoFlow(f) => discriminant(f).hash(state),
            V::GridLine(l) => (discriminant(&l.start), discriminant(&l.end)).hash(state),
            V::GridPlacement(p) => discriminant(p).hash(state),
        }
    }
}

fn hash_definite_length<H: std::hash::Hasher>(len: DefiniteLength, state: &mut H) {
    match len {
        DefiniteLength::Absolute(a) => {
            0u8.hash(state);
            OrderedFloat(a.to_points(REM_SIZE).0).hash(state);
        }
        DefiniteLength::Fraction(p) => {
            1u8.hash(state);
            OrderedFloat(p.0).hash(state);
        }
    }
}

fn hash_clip_radius<H: std::hash::Hasher>(radius: ClipRadius, state: &mut H) {
    match radius {
        ClipRadius::ClosestSide => 0u8.hash(state),
        ClipRadius::FarthestSide => 1u8.hash(state),
        ClipRadius::Length(len) => {
            2u8.hash(state);
            hash_definite_length(len, state);
        }
    }
}

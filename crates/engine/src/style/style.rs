use std::{rc::Rc, sync::Arc};

use ordered_float::OrderedFloat;
use taffy::{
    AlignContent, AlignItems, Dimension, Display, FlexDirection, FlexWrap, LengthPercentage,
    LengthPercentageAuto, Position,
};

use crate::style::{
    css,
    effects::{
        AppRegion, BackdropMaterial, BlendMode, BoxShadow, ClipInset, ClipRadius, ClipShape,
        Cursor, Effects, Filter, GlassEffect, Gradient, KeyframeAnimation, Keyframes,
        MacOsBackdrop, Outline, Transition, TransitionProps,
    },
    geometry::{
        AbsoluteLength, Corners, DefiniteLength, Edges, Percentage, Point, Points, REM_SIZE, Size,
        percentage, point, px,
    },
    grid,
    transform::{Transform, TransformKind},
};

mod edges;
mod keys;
mod parse;
mod patch;
mod text;
mod values;

use edges::edge_indices;
pub(crate) use edges::{EnvEdges, apply_direction, env_length};
pub use edges::{EnvVar, Logical, unstyled_layout};
pub use keys::StyleKey;
pub(crate) use keys::{STYLE_TYPES, StyleGroup, StyleType};
pub use parse::StyleError;
pub(crate) use parse::spring_of;
pub use patch::{StyleDecl, StylePatch};
pub use text::{
    DecorationStyle, EllipsizeMode, FamilyName, FontFamily, FontVariant, TextAlign, TextDecoration,
    TextShadow, TextStyle, TextTransform, VerticalAlign, css_font_families, font_families,
    for_each_font_family,
};
pub use values::{BorderStyle, Borders, CornerRadii, LineHeight, PropertyValue, StyleValue};

/// An sRGB color packed as `0xRRGGBBAA`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Color(pub u32);

impl Color {
    /// Fully transparent.
    pub const TRANSPARENT: Color = Color(0);
    /// Opaque black.
    pub const BLACK: Color = Color(0x0000_00ff);

    /// Creates a color from 8-bit components.
    #[inline]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color((r as u32) << 24 | (g as u32) << 16 | (b as u32) << 8 | a as u32)
    }

    /// Returns `(r, g, b, a)` in `0.0..=1.0`.
    #[inline]
    pub fn to_f64(self) -> (f64, f64, f64, f64) {
        let c = self.0;
        (
            (c >> 24) as f64 / 255.0,
            ((c >> 16) & 0xff) as f64 / 255.0,
            ((c >> 8) & 0xff) as f64 / 255.0,
            (c & 0xff) as f64 / 255.0,
        )
    }

    /// Returns true if the alpha component is zero.
    #[inline]
    pub const fn is_transparent(self) -> bool {
        self.0 & 0xff == 0
    }

    /// Parses a CSS color: hex, `rgb()` / `rgba()`, `hsl()` / `hsla()`,
    /// `oklch()`, `oklab()` or a CSS named color.
    pub fn parse(s: &str) -> Option<Color> {
        css::color(s)
    }
}

/// Visual (non-layout) properties of a native view.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewStyle {
    /// Background fill.
    pub background_color: Color,
    /// `borderRadius`: the radius of corners without their own.
    pub border_radius: Points,
    /// `borderTopLeftRadius` etc.; they override `border_radius`.
    pub corner_radius: Corners<Option<Points>>,
    /// `borderCurve: "continuous"`.
    pub continuous_corners: bool,
    /// Corner exponent. An unset exponent uses the smoothing setting.
    pub corner_curve: Option<f32>,
    /// Borders (their widths also affect layout).
    pub borders: Borders,
    /// Opacity in `0.0..=1.0`.
    pub opacity: f32,
    /// Clip children to the (rounded) bounds.
    pub overflow_hidden: bool,
    /// Exposes the content width to descendant container queries.
    pub inline_size_container: bool,
    /// Static transform, around the view's center.
    pub transform: Transform,
    /// `tintColor`: recolors an image's opaque pixels.
    pub tint_color: Option<Color>,
    /// `accentColor`: the color a system control shows its state in, which
    /// a native component gets as its `accentColor` prop (a system switch's
    /// track when on, for example); the control's own when `None`.
    pub accent_color: Option<Color>,
    /// Android's material shadow: the node's `android={{ elevation }}` prop,
    /// not a style.
    pub elevation: Points,
    /// `transformOrigin`: the point transforms act around.
    pub transform_origin: TransformOrigin,
    /// `objectPosition`: where an image sits in its box.
    pub object_position: ObjectPosition,
    /// `backfaceVisibility: "hidden"`: invisible when turned away.
    pub backface_hidden: bool,
    /// Layered / inset shadows, gradients and filters.
    pub effects: Option<Arc<Effects>>,
    /// `mixBlendMode`.
    pub blend_mode: BlendMode,
    /// The iOS material from `ios={{ backdropMaterial }}`, projected at mount time.
    pub backdrop_material: BackdropMaterial,
    /// `glassEffect`.
    pub glass_effect: GlassEffect,
    /// `glassTintColor`: the tint of `glassEffect`'s native material.
    pub glass_tint_color: Option<Color>,
    /// The macOS backdrop from `macos={{ backdrop }}`, projected at mount time.
    pub macos_backdrop: Option<MacOsBackdrop>,
    /// `outline*`.
    pub outline: Outline,
    /// `visibility: "hidden"`: not drawn and not touchable, still laid out.
    pub hidden: bool,
    /// `cursor`.
    pub cursor: Cursor,
    /// `appRegion`.
    pub app_region: AppRegion,
    /// `transition*`: style changes animate.
    pub transition: Option<Transition>,
    /// `animation*`: a keyframe animation runs.
    pub animation: Option<KeyframeAnimation>,
    /// In a terminal, the layout gave the view one row of its
    /// accessibility label in place of its content (an icon button whose
    /// icon a terminal leaves out): the platform draws the label there, and
    /// on no other view. Not a style: the core sets it at mount time,
    /// always `false` off a terminal.
    pub shows_label: bool,
    /// In a terminal, the label the layout gave the view
    /// ([`Self::shows_label`]) is a popup trigger's arrow alone (`▾`): the
    /// words it is flush against (a split button's main action) say what
    /// it opens. Another popup trigger's label is its name and the arrow.
    /// Not a style: the core sets it at mount time, always `false` off a
    /// terminal.
    pub label_arrow_only: bool,
}

/// `transformOrigin`: the point transforms rotate and scale around.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformOrigin {
    /// Horizontal position: from the left edge, or a fraction of the width.
    pub x: DefiniteLength,
    /// Vertical position: from the top edge, or a fraction of the height.
    pub y: DefiniteLength,
    /// Depth.
    pub z: Points,
}

impl Default for TransformOrigin {
    fn default() -> Self {
        Self::CENTER
    }
}

impl TransformOrigin {
    /// The center (the default).
    pub const CENTER: Self = Self {
        x: DefiniteLength::Fraction(Percentage(0.5)),
        y: DefiniteLength::Fraction(Percentage(0.5)),
        z: Points::ZERO,
    };

    /// Offset of the origin from the center of a box of `size`, in the
    /// plane, and its depth.
    pub fn offset(&self, size: Size<Points>) -> (Point<Points>, Points) {
        let at = |len: DefiniteLength, side: Points| {
            len.to_points(AbsoluteLength::Points(side), REM_SIZE) - side / 2.0
        };
        (
            point(at(self.x, size.width), at(self.y, size.height)),
            self.z,
        )
    }

    /// Parses CSS's syntax: one to three of keywords (`left`, `center`,
    /// `right`, `top`, `bottom`), percentages and lengths (`10px` or a
    /// bare number), the third being a depth.
    pub fn parse(s: &str) -> Option<Self> {
        let parts: Vec<&str> = s.split_whitespace().collect();
        if parts.is_empty() || parts.len() > 3 {
            return None;
        }
        let fraction = |f: f32| DefiniteLength::Fraction(percentage(f));
        let len = |p: &str| -> Option<DefiniteLength> {
            if let Some(pct) = p.strip_suffix('%') {
                return pct.trim().parse::<f32>().ok().map(|v| fraction(v / 100.0));
            }
            p.strip_suffix("px")
                .unwrap_or(p)
                .parse::<f32>()
                .ok()
                .map(|v| px(v).into())
        };
        let mut x = None;
        let mut y = None;
        let mut free = Vec::new();
        for &p in parts.iter().take(2) {
            match p {
                "left" => x = Some(fraction(0.0)),
                "right" => x = Some(fraction(1.0)),
                "top" => y = Some(fraction(0.0)),
                "bottom" => y = Some(fraction(1.0)),
                "center" => free.push(fraction(0.5)),
                p => free.push(len(p)?),
            }
        }
        // Unnamed values fill x, then y.
        for v in free {
            if x.is_none() {
                x = Some(v);
            } else if y.is_none() {
                y = Some(v);
            } else {
                return None;
            }
        }
        let z = match parts.get(2) {
            Some(p) => px(p.strip_suffix("px").unwrap_or(p).parse::<f32>().ok()?),
            None => Points::ZERO,
        };
        Some(Self {
            x: x.unwrap_or(fraction(0.5)),
            y: y.unwrap_or(fraction(0.5)),
            z,
        })
    }
}

/// One axis of a CSS `<position>`: a distance from the start edge (left,
/// top) or the end edge (right, bottom). Percentages are fractions of the
/// free space: the box's size less the content's (negative when the
/// content overflows), as CSS's `object-position` resolves them.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct PositionAxis {
    /// Measured from the end edge (right, bottom) instead of the start.
    pub from_end: bool,
    /// The distance from that edge.
    pub offset: DefiniteLength,
}

impl Default for PositionAxis {
    /// The center.
    fn default() -> Self {
        Self::CENTER
    }
}

impl PositionAxis {
    /// The start edge (`left`, `top`, `0%`).
    pub const START: Self = Self::start(DefiniteLength::Fraction(Percentage(0.0)));
    /// The center (`center`, `50%`).
    pub const CENTER: Self = Self::start(DefiniteLength::Fraction(Percentage(0.5)));
    /// The end edge (`right`, `bottom`, `100%`).
    pub const END: Self = Self::start(DefiniteLength::Fraction(Percentage(1.0)));

    /// `offset` from the start edge.
    pub const fn start(offset: DefiniteLength) -> Self {
        Self {
            from_end: false,
            offset,
        }
    }

    /// `offset` from the end edge.
    pub const fn end(offset: DefiniteLength) -> Self {
        Self {
            from_end: true,
            offset,
        }
    }

    /// Where content starts along this axis, from the box's start edge,
    /// given the `free` space (the box's size less the content's).
    pub fn resolve(&self, free: Points) -> Points {
        let d = self
            .offset
            .to_points(AbsoluteLength::Points(free), REM_SIZE);
        if self.from_end { free - d } else { d }
    }
}

/// `objectPosition`: where an image sits in its box once
/// `objectFit` / `object-*` has sized it, as CSS's `object-position`
/// places it (the center by default). The parts of a covering image
/// outside the box are cropped.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[non_exhaustive]
pub struct ObjectPosition {
    /// Horizontal.
    pub x: PositionAxis,
    /// Vertical.
    pub y: PositionAxis,
}

impl ObjectPosition {
    /// The center (the default).
    pub const CENTER: Self = Self {
        x: PositionAxis::CENTER,
        y: PositionAxis::CENTER,
    };

    /// A position of two axes.
    pub const fn new(x: PositionAxis, y: PositionAxis) -> Self {
        Self { x, y }
    }

    /// Parses CSS's `<position>` as `object-position` takes it: one or two
    /// keywords, percentages or lengths (`top`, `left bottom`, `25% 75%`,
    /// `10px 0`), or edges with offsets (`right 10px bottom 20%`).
    pub fn parse(s: &str) -> Option<Self> {
        css::object_position(s)
    }

    /// The top left corner of content of `content` size placed in a box of
    /// `size`.
    pub fn place(&self, size: Size<Points>, content: Size<Points>) -> Point<Points> {
        point(
            self.x.resolve(size.width - content.width),
            self.y.resolve(size.height - content.height),
        )
    }
}

impl std::fmt::Display for ObjectPosition {
    /// CSS's four-value form (`left 50% top 10px`), which every position
    /// can be written in.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let length = |l: DefiniteLength| match l {
            DefiniteLength::Absolute(a) => format!("{}px", a.to_points(REM_SIZE).0),
            DefiniteLength::Fraction(p) => format!("{}%", p.0 * 100.0),
        };
        write!(
            f,
            "{} {} {} {}",
            if self.x.from_end { "right" } else { "left" },
            length(self.x.offset),
            if self.y.from_end { "bottom" } else { "top" },
            length(self.y.offset),
        )
    }
}

impl ViewStyle {
    /// Drops the gradient backgrounds, so the background color shows: what
    /// press feedback and animated background colors do (a gradient is
    /// drawn over the color and would hide them).
    pub(crate) fn clear_background_images(&mut self) {
        if let Some(e) = self
            .effects
            .as_deref()
            .filter(|e| !e.background_images.is_empty())
        {
            let mut effects = e.clone();
            effects.background_images.clear();
            self.effects = crate::style::effects::shared(effects);
        }
    }

    /// `clipPath`: the shape everything the view draws is clipped to.
    #[inline]
    pub fn clip_path(&self) -> Option<&ClipShape> {
        self.effects.as_deref().and_then(|e| e.clip_path.as_ref())
    }

    /// `clipPath` when it is an `inset()` shape.
    #[inline]
    pub fn clip_inset(&self) -> Option<&ClipInset> {
        match self.clip_path()? {
            ClipShape::Inset(inset) => Some(inset),
            _ => None,
        }
    }

    /// The radius of each corner (before fitting them to a size with
    /// [`CornerRadii::fit`]).
    pub fn radii(&self) -> CornerRadii {
        let radii = self
            .corner_radius
            .map(|r| r.unwrap_or(self.border_radius).max(Points::ZERO));
        CornerRadii {
            continuous: self
                .corner_curve
                .map_or(self.continuous_corners, |curve| curve > 2.0),
            ..CornerRadii::circular(radii)
        }
    }
}

impl Default for ViewStyle {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl ViewStyle {
    /// [`Default::default`], as a constant.
    pub(crate) const DEFAULT: Self = Self {
        background_color: Color::TRANSPARENT,
        border_radius: Points::ZERO,
        corner_radius: Corners {
            top_left: None,
            top_right: None,
            bottom_right: None,
            bottom_left: None,
        },
        continuous_corners: false,
        corner_curve: None,
        borders: Borders::NONE,
        opacity: 1.0,
        overflow_hidden: false,
        inline_size_container: false,
        transform: Transform::IDENTITY,
        tint_color: None,
        accent_color: None,
        elevation: Points::ZERO,
        transform_origin: TransformOrigin::CENTER,
        object_position: ObjectPosition::CENTER,
        backface_hidden: false,
        effects: None,
        blend_mode: BlendMode::Normal,
        backdrop_material: BackdropMaterial::UltraThin,
        glass_effect: GlassEffect::None,
        glass_tint_color: None,
        macos_backdrop: None,
        outline: Outline::NONE,
        hidden: false,
        cursor: Cursor::Auto,
        app_region: AppRegion::None,
        transition: None,
        animation: None,
        shows_label: false,
        label_arrow_only: false,
    };
}

/// What `fill` or `stroke` paints with (CSS's and SVG's `<paint>`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SvgPaint {
    /// `none`: nothing.
    None,
    /// `currentColor`: the element's text color (`color`, inherited).
    CurrentColor,
    /// A color.
    Color(Color),
}

/// SVG paint properties for drawing shapes (`fill`, `stroke`, `strokeWidth`,
/// and `strokeDasharray`). Unset values inherit, with CSS initial values
/// at the root.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct PaintStyle {
    /// `fill`.
    pub fill: Option<SvgPaint>,
    /// `stroke`.
    pub stroke: Option<SvgPaint>,
    /// `strokeWidth`.
    pub stroke_width: Option<Points>,
    /// `strokeDasharray`: the dashes and gaps, empty for `none`.
    pub stroke_dasharray: Option<Arc<[Points]>>,
}

impl PaintStyle {
    /// These properties where set, `parent`'s (the inherited ones) where
    /// not.
    pub fn inherit(&self, parent: &PaintStyle) -> PaintStyle {
        PaintStyle {
            fill: self.fill.or(parent.fill),
            stroke: self.stroke.or(parent.stroke),
            stroke_width: self.stroke_width.or(parent.stroke_width),
            stroke_dasharray: self
                .stroke_dasharray
                .clone()
                .or_else(|| parent.stroke_dasharray.clone()),
        }
    }
}

/// A complete node style, split by consumer.
#[derive(Debug, Clone)]
pub struct Style {
    /// Layout properties, consumed by taffy.
    pub layout: taffy::Style,
    /// Visual properties of the native view.
    pub view: ViewStyle,
    /// Text properties.
    pub text: TextStyle,
    /// SVG's paint properties (inherited, as text properties are).
    pub paint: PaintStyle,
    /// `zIndex`: stacking order among siblings (higher on top).
    pub z_index: i32,
    /// `verticalAlign`: where the element sits in its line when it is
    /// inside a `<Text>`.
    pub vertical_align: VerticalAlign,
    /// `direction`: right to left (`Some(true)`), left to right, or
    /// inherited (`None`).
    pub direction: Option<bool>,
    /// Start / end properties, placed by the resolved direction.
    pub logical: Logical,
    /// Values that only show together with another property.
    pub(crate) pending: Pending,
    /// CSS's `perspective` (`perspective-*`, `Styled::perspective`): the
    /// depth the view gives its children's 3D transforms, seen from its
    /// center; the core composes it into their transforms.
    pub perspective: Option<Points>,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct AuthoredProperties {
    bits: [u64; STYLE_TYPES.len().div_ceil(64)],
    perspective: bool,
}

impl AuthoredProperties {
    pub(crate) fn contains(self, key: StyleKey) -> bool {
        let index = key as usize;
        self.bits[index / 64] & (1 << (index % 64)) != 0
    }

    pub(crate) fn perspective(self) -> bool {
        self.perspective
    }

    fn insert(&mut self, key: StyleKey) {
        let index = key as usize;
        self.bits[index / 64] |= 1 << (index % 64);
    }

    fn insert_perspective(&mut self) {
        self.perspective = true;
    }
}

/// Values of properties that take effect only together with another one,
/// kept so that the result does not depend on the order they are set in:
/// `outlineWidth` under `outlineStyle: "none"` and the border widths under
/// `borderStyle: "none"` (no outline, no border, as in CSS),
/// `animationDuration` and the other `animation*` keys before
/// `animationName`.
#[derive(Clone, Default)]
pub(crate) struct Pending {
    pub(crate) authored: AuthoredProperties,
    /// `outlineWidth` as set.
    outline_width: Points,
    /// `outlineStyle: "none"` / `"hidden"`.
    pub(crate) outline_hidden: bool,
    /// The border widths as set: top, right, bottom, left.
    border_widths: [Points; 4],
    /// `borderStartWidth`, `borderEndWidth` as set.
    border_logical: [Option<Points>; 2],
    /// `borderStyle: "none"` / `"hidden"`: every used width is 0.
    pub(crate) border_hidden: bool,
    /// `position: "fixed"`: laid out and mounted in its root view's box.
    pub(crate) fixed_position: bool,
    /// `position: "sticky"`: laid out as `relative`, its insets where it
    /// sticks in the viewport of the scroll view around it.
    pub(crate) sticky_position: bool,
    /// `animationDuration`.
    animation_duration: Option<f32>,
    /// `animationDelay`.
    animation_delay: Option<f32>,
    /// `animationTimingFunction`.
    animation_easing: Option<[f32; 4]>,
    /// `animationIterationCount` (`None` inside: forever).
    animation_iterations: Option<Option<u32>>,
    /// `animationFrameRate` (`None` inside: the screen's highest).
    animation_frame_rate: Option<Option<f32>>,
    /// The `env()` terms of the padding and margin, added by the core to
    /// the lengths their declarations set.
    pub(crate) env: EnvEdges,
    /// `objectFit`: how an image or a video fits its box (`None`: the
    /// element's default).
    pub(crate) object_fit: Option<crate::style::ResizeMode>,
    /// `numberOfLines`: the most lines of a text (`Some(0)`, `none`: no clamp
    /// over a class's).
    pub(crate) number_of_lines: Option<u32>,
    /// `textOverflow`: where a clamped text is cut.
    pub(crate) text_overflow: Option<EllipsizeMode>,
    ellipsis: Option<Arc<str>>,
    soft_wrap: Option<bool>,
    /// `userSelect`: whether a text can be selected (`None`, `auto`: the
    /// view's around it, else the platform's).
    pub(crate) user_select: Option<bool>,
    /// `pointerEvents`: which touches the view and the views in it take.
    pub(crate) pointer_events: Option<crate::style::PointerEvents>,
    /// The `boxShadow` layers (by index) that name no color: CSS's
    /// `currentColor`, filled in by [`Style::apply_current_color`].
    current_shadows: u64,
    /// The `textShadow` names no color.
    current_text_shadow: bool,
    /// The color properties set to `currentColor` last ([`current_bits`]),
    /// filled in by [`Style::apply_current_color`].
    current_colors: u16,
    /// The `filter` list's `drop-shadow()`s (by index) that name no color:
    /// CSS's `currentColor`.
    current_drop_shadows: u64,
    /// Values that write `currentColor` inside them (a gradient's stop, a
    /// `color-mix()`, a shadow's color), by property: parsed again with
    /// the color by [`Style::apply_current_color`].
    current_values: Vec<(StyleKey, Box<str>)>,
    /// How many entries of the transform list each [`TransformProperty`]
    /// holds, in their order, then the steps Rust components bind after
    /// them ([`StyleDecl::Transform`]).
    transform_counts: [u8; TRANSFORM_PARTS],
}

/// [`TransformProperty`]'s parts of a transform list, and the bound steps
/// after them.
const TRANSFORM_PARTS: usize = 5;

/// The properties a view's transform is made of, in the order CSS
/// composes them: `translate`, `rotate`, `scale`, then `transform` (CSS's
/// string, or a list of steps whose amounts may be animated values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransformProperty {
    /// `translate`.
    Translate,
    /// `rotate`.
    Rotate,
    /// `scale`.
    Scale,
    /// `transform`.
    Transform,
}

/// Bookkeeping, not what the style shows: styles that look the same print
/// the same (tests compare typed styles and classes so).
impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pending")
    }
}

impl Pending {
    /// `animation` with the `animation*` values set.
    fn animation(&self, mut animation: KeyframeAnimation) -> KeyframeAnimation {
        if let Some(ms) = self.animation_duration {
            animation.duration = ms;
        }
        if let Some(ms) = self.animation_delay {
            animation.delay = ms;
        }
        if let Some(easing) = self.animation_easing {
            animation.easing = easing;
        }
        if let Some(count) = self.animation_iterations {
            animation.iterations = count;
        }
        if let Some(hz) = self.animation_frame_rate {
            animation.frame_rate = hz;
        }
        animation
    }
}

impl Default for Style {
    /// React Native defaults, which differ from CSS (and taffy) defaults.
    fn default() -> Self {
        let layout = taffy::Style {
            display: Display::Flex,
            position: Position::Relative,
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            // Unset: `flex-start` (React Native) outside grids, CSS's
            // `normal` in grids (`resolve_normal_alignment`).
            align_content: AlignContent::NORMAL,
            // Unset: 0, as in Yoga (`min_len`).
            min_size: taffy::Size {
                width: LengthPercentageAuto::length(0.0),
                height: LengthPercentageAuto::length(0.0),
            },
            ..taffy::Style::DEFAULT
        };
        Self {
            layout,
            view: ViewStyle::default(),
            text: TextStyle::default(),
            paint: PaintStyle::default(),

            z_index: 0,
            vertical_align: VerticalAlign::Baseline,
            direction: None,
            logical: Logical::default(),
            pending: Pending::default(),
            perspective: None,
        }
    }
}

/// The color properties `currentColor` fills, by bit of
/// `Pending::current_colors` ([`current_bits`]).
const CURRENT_KEYS: [StyleKey; 10] = [
    StyleKey::BorderTopColor,
    StyleKey::BorderRightColor,
    StyleKey::BorderBottomColor,
    StyleKey::BorderLeftColor,
    StyleKey::BorderStartColor,
    StyleKey::BorderEndColor,
    StyleKey::OutlineColor,
    StyleKey::BackgroundColor,
    StyleKey::TextDecorationColor,
    StyleKey::CaretColor,
];

/// The bits of [`CURRENT_KEYS`] color property `key` sets (`borderColor`:
/// every side's), if it takes `currentColor`.
fn current_bits(key: StyleKey) -> Option<u16> {
    if key == StyleKey::BorderColor {
        return Some(0b1111);
    }
    let bit = CURRENT_KEYS.iter().position(|k| *k == key)?;
    Some(1 << bit)
}

impl Style {
    /// Gives the shadow layers a style wrote without a color the node's
    /// text color, `current` (CSS's `currentColor`).
    pub(crate) fn apply_current_color(&mut self, current: Color) {
        if !self.pending.current_values.is_empty() {
            // Taken out while they apply: setting a key drops its entry.
            let values = std::mem::take(&mut self.pending.current_values);
            for (key, value) in &values {
                let value = css::with_current_color(value, current);
                let _ = self.set_key(*key, StyleValue::Str(&value));
            }
            self.pending.current_values = values;
        }
        let mask = self.pending.current_drop_shadows;
        if mask != 0 {
            self.edit_effects(|e| {
                for (i, filter) in e.filters.iter_mut().enumerate().take(64) {
                    if mask & 1 << i != 0
                        && let Filter::DropShadow { color, .. } = filter
                    {
                        *color = current;
                    }
                }
            });
        }
        let mask = self.pending.current_shadows;
        if mask != 0 {
            self.edit_effects(|e| {
                for (i, layer) in e.box_shadows.iter_mut().enumerate().take(64) {
                    if mask & 1 << i != 0 {
                        layer.color = current;
                    }
                }
            });
        }
        if self.pending.current_text_shadow {
            self.text.shadow_color = Some(current);
        }
        let colors = self.pending.current_colors;
        if colors != 0 {
            for (bit, key) in CURRENT_KEYS.iter().enumerate() {
                if colors & 1 << bit != 0 {
                    self.put_color(*key, current);
                }
            }
        }
    }

    /// What the style says of the node's own props: `numberOfLines`,
    /// `textOverflow`, `userSelect` and `pointerEvents`, into `props`.
    pub(crate) fn node_props(&self, props: &mut crate::style::tailwind::ClassProps) {
        let p = &self.pending;
        props.number_of_lines = p.number_of_lines.or(props.number_of_lines);
        props.ellipsize = p.text_overflow.or(props.ellipsize);
        props.ellipsis.clone_from(&p.ellipsis);
        props.no_wrap = p.soft_wrap.map(|wrap| !wrap).or(props.no_wrap);
        props.selectable = p.user_select.or(props.selectable);
        props.pointer_events = p.pointer_events.or(props.pointer_events);
    }

    /// `objectFit` (the `object-*` classes set it too): how an image or a
    /// video fits its box; `None` leaves the element's default.
    pub fn object_fit(&self) -> Option<crate::style::ResizeMode> {
        self.pending.object_fit
    }

    /// Replaces one property's steps in the combined transform list.
    pub fn set_transform(
        &mut self,
        property: TransformProperty,
        steps: &[(TransformKind, f32)],
    ) -> Result<(), StyleError> {
        let part = property as usize;
        let counts = self.pending.transform_counts;
        let start: usize = counts[..part].iter().map(|&c| usize::from(c)).sum();
        let old = usize::from(counts[part]);
        let ops = self.view.transform.ops();
        if ops.len() - old + steps.len() > crate::style::MAX_TRANSFORMS {
            return Err(StyleError::InvalidValue);
        }
        let mut list = Transform::IDENTITY;
        let kept = ops[..start].iter().map(|op| (op.kind, op.value));
        let after = ops[start + old..].iter().map(|op| (op.kind, op.value));
        for (kind, value) in kept.chain(steps.iter().copied()).chain(after) {
            let _ = list.push(kind, value);
        }
        self.view.transform = list;
        self.pending.authored.insert(match property {
            TransformProperty::Translate => StyleKey::Translate,
            TransformProperty::Rotate => StyleKey::Rotate,
            TransformProperty::Scale => StyleKey::Scale,
            TransformProperty::Transform => StyleKey::Transform,
        });
        self.pending.transform_counts[part] =
            u8::try_from(steps.len()).map_err(|_| StyleError::InvalidValue)?;
        Ok(())
    }

    /// Appends a bound transform step after the authored transform properties
    /// and marks `transform` authored.
    pub(crate) fn push_transform(
        &mut self,
        kind: TransformKind,
        amount: f32,
    ) -> Result<(), StyleError> {
        self.view
            .transform
            .push(kind, amount)
            .ok_or(StyleError::InvalidValue)?;
        self.pending.transform_counts[TRANSFORM_PARTS - 1] += 1;
        self.pending.authored.insert(StyleKey::Transform);
        Ok(())
    }

    /// Sets CSS's `perspective` property and marks it authored.
    pub fn set_perspective(&mut self, value: Option<Points>) {
        self.perspective = value;
        self.pending.authored.insert_perspective();
    }

    /// Drops the gradient backgrounds and marks `backgroundImage` authored.
    pub(crate) fn clear_background_images(&mut self) {
        self.pending.authored.insert(StyleKey::BackgroundImage);
        self.view.clear_background_images();
    }

    /// Changes the effects lists (copying them if shared).
    pub fn edit_effects(&mut self, f: impl FnOnce(&mut Effects)) {
        let mut effects = self
            .view
            .effects
            .take()
            .map(|e| (*e).clone())
            .unwrap_or_default();
        f(&mut effects);
        self.view.effects = crate::style::effects::shared(effects);
    }

    /// Sets the box shadows (top layer first).
    pub fn set_box_shadows(&mut self, shadows: Vec<BoxShadow>) {
        self.pending.authored.insert(StyleKey::BoxShadow);
        self.edit_effects(|e| e.box_shadows = shadows);
    }

    /// Sets the gradient backgrounds (top layer first).
    pub fn set_background_images(&mut self, images: Vec<Gradient>) {
        self.pending.authored.insert(StyleKey::BackgroundImage);
        self.edit_effects(|e| e.background_images = images);
    }

    /// Sets the filters.
    pub fn set_filters(&mut self, filters: Vec<Filter>, backdrop: bool) {
        self.pending.authored.insert(if backdrop {
            StyleKey::BackdropFilter
        } else {
            StyleKey::Filter
        });
        self.edit_effects(|e| {
            if backdrop {
                e.backdrop_filters = filters;
            } else {
                e.filters = filters;
            }
        });
    }

    fn transition_mut(&mut self) -> &mut Transition {
        self.view.transition.get_or_insert(Transition {
            properties: TransitionProps(TransitionProps::ALL),
            duration: 0.0,
            delay: 0.0,
            easing: Transition::EASE,
            spring: None,
        })
    }

    fn set_border_width(&mut self, sides: &[usize], w: Points) {
        for &side in sides {
            self.pending.border_widths[side] = w;
            if !self.pending.border_hidden {
                self.set_used_border_width(side, w);
            }
        }
    }

    /// The width side `side` lays out and draws with.
    fn set_used_border_width(&mut self, side: usize, w: Points) {
        *self.view.borders.width_mut(side) = w;
        let v = LengthPercentage::length(w.0);
        let b = &mut self.layout.border;
        match side {
            0 => b.top = v,
            1 => b.right = v,
            2 => b.bottom = v,
            _ => b.left = v,
        }
    }

    fn set_logical_border_width(&mut self, i: usize, w: Option<Points>) {
        self.pending.border_logical[i] = w;
        if !self.pending.border_hidden {
            self.logical.border_width[i] = w;
        }
    }

    fn set_border_color(&mut self, sides: &[usize], c: Option<Color>) {
        let c = c.unwrap_or(Color::BLACK);
        for &side in sides {
            self.view.borders.colors[side] = c;
        }
    }

    /// Sets color property `key` (`borderColor`, `outlineColor`) to `color`;
    /// other keys are left as they are.
    pub(crate) fn set_color(&mut self, key: StyleKey, color: Color) {
        self.pending.authored.insert(key);
        if let Some(bits) = current_bits(key) {
            self.pending.current_colors &= !bits;
        }
        self.put_color(key, color);
    }

    /// [`Style::set_color`], leaving what `currentColor` fills alone.
    fn put_color(&mut self, key: StyleKey, color: Color) {
        match key {
            StyleKey::BorderColor => self.view.borders.colors = [color; 4],
            StyleKey::OutlineColor => self.view.outline.color = color,
            StyleKey::BackgroundColor => self.view.background_color = color,
            StyleKey::BorderTopColor => self.view.borders.colors[0] = color,
            StyleKey::BorderRightColor => self.view.borders.colors[1] = color,
            StyleKey::BorderBottomColor => self.view.borders.colors[2] = color,
            StyleKey::BorderLeftColor => self.view.borders.colors[3] = color,
            StyleKey::BorderStartColor => self.logical.border_color[0] = Some(color),
            StyleKey::BorderEndColor => self.logical.border_color[1] = Some(color),
            StyleKey::TextDecorationColor => self.text.decoration_color = Some(color),
            StyleKey::CaretColor => self.text.caret_color = Some(color),
            _ => debug_assert!(false, "set_color({key:?})"),
        }
    }

    /// Sets one property using its React Native name.
    pub fn set(&mut self, key: &str, value: StyleValue<'_>) -> Result<(), StyleError> {
        self.set_key(
            StyleKey::parse(key).ok_or(StyleError::UnknownProperty)?,
            value,
        )
    }

    /// Sets one property.
    pub fn set_key(&mut self, key: StyleKey, value: StyleValue<'_>) -> Result<(), StyleError> {
        let value = key.parse_value(value)?;
        self.apply_value(key, &value)
    }

    /// Sets property `key` to `value`, parsed before ([`StyleKey::parse_value`])
    /// or made typed (classes, Rust's styles). A value of another property's
    /// kind is rejected.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "CSS quantizes this value to the range and precision of the target property."
    )]
    pub fn apply_value(&mut self, key: StyleKey, value: &PropertyValue) -> Result<(), StyleError> {
        use PropertyValue as V;
        use StyleKey as K;
        if !self.pending.current_values.is_empty() {
            self.pending.current_values.retain(|(k, _)| *k != key);
        }
        match value {
            V::Default => return self.apply_value(key, &key.parse_inner(StyleValue::Null)?),
            V::Deferred(text, probe) => {
                self.apply_value(key, probe)?;
                self.pending.current_values.push((key, text.clone()));
                return Ok(());
            }
            _ => {}
        }
        let current = matches!(value, V::CurrentColor);
        if let Some(bits) = current_bits(key) {
            // The last value wins: `currentColor` is filled in once the
            // style is in place, another value takes its place.
            if current {
                self.pending.current_colors |= bits;
                self.pending.authored.insert(key);
                return Ok(());
            }
            self.pending.current_colors &= !bits;
        } else if current {
            if key != K::Color {
                return Err(StyleError::InvalidValue);
            }
            // CSS: `color: currentColor` is the inherited color.
            self.text.color = None;
            self.pending.authored.insert(K::Color);
            return Ok(());
        }
        let l = &mut self.layout;
        match (key, value) {
            // Layout
            (K::Display, V::Display(v)) => l.display = *v,
            (K::ContainerType, V::Bool(v)) => self.view.inline_size_container = *v,
            (K::BoxSizing, V::BoxSizing(v)) => l.box_sizing = *v,
            (K::Position, V::Position(position, fixed, sticky)) => {
                l.position = *position;
                self.pending.fixed_position = *fixed;
                self.pending.sticky_position = *sticky;
            }
            (K::FlexDirection, V::FlexDirection(v)) => l.flex_direction = *v,
            (K::FlexWrap, V::FlexWrap(v)) => l.flex_wrap = *v,
            (K::Flex, V::Flex(grow, shrink, basis)) => {
                (l.flex_grow, l.flex_shrink, l.flex_basis) = (grow.0, shrink.0, *basis);
            }
            (K::FlexGrow, V::Number(n)) => l.flex_grow = n.0,
            (K::FlexShrink, V::Number(n)) => l.flex_shrink = n.0,
            (K::FlexBasis, V::Dimension(v)) => l.flex_basis = *v,
            (K::JustifyContent, V::AlignContent(v)) => l.justify_content = *v,
            (K::AlignItems, V::AlignItems(v)) => l.align_items = v.unwrap_or(AlignItems::STRETCH),
            (K::AlignSelf, V::AlignItems(v)) => l.align_self = *v,
            (K::AlignContent, V::AlignContent(v)) => l.align_content = *v,
            (K::Width | K::Height, v) => {
                let (dim, var) = match v {
                    V::Dimension(v) => (*v, None),
                    V::EnvLength(p, var) => (Dimension::length(p.0), Some(*var)),
                    _ => return Err(StyleError::InvalidValue),
                };
                if key == K::Width {
                    l.size.width = dim;
                    self.pending.env.size[0] = var;
                } else {
                    l.size.height = dim;
                    self.pending.env.size[1] = var;
                }
            }
            (K::MinWidth | K::MinHeight, v) => {
                let (len, var) = match v {
                    V::Lpa(v) => (*v, None),
                    V::EnvLength(p, var) => (LengthPercentageAuto::length(p.0), Some(*var)),
                    _ => return Err(StyleError::InvalidValue),
                };
                if key == K::MinWidth {
                    l.min_size.width = len;
                    self.pending.env.min_size[0] = var;
                } else {
                    l.min_size.height = len;
                    self.pending.env.min_size[1] = var;
                }
            }
            (K::MaxWidth, V::Lpa(v)) => l.max_size.width = *v,
            (K::MaxHeight, V::Lpa(v)) => l.max_size.height = *v,
            (K::AspectRatio, V::OptNumber(v)) => l.aspect_ratio = v.map(|n| n.0),
            (K::Top | K::Right | K::Bottom | K::Left, v) => {
                let (length, var) = match v {
                    V::Lpa(v) => (*v, None),
                    V::EnvLength(p, var) => (LengthPercentageAuto::length(p.0), Some(*var)),
                    _ => return Err(StyleError::InvalidValue),
                };
                let (side, slot) = match key {
                    K::Top => (0, &mut l.inset.top),
                    K::Right => (1, &mut l.inset.right),
                    K::Bottom => (2, &mut l.inset.bottom),
                    _ => (3, &mut l.inset.left),
                };
                *slot = length;
                self.pending.env.inset[side] = var;
            }
            (
                K::Margin
                | K::MarginHorizontal
                | K::MarginVertical
                | K::MarginTop
                | K::MarginRight
                | K::MarginBottom
                | K::MarginLeft,
                v,
            ) => {
                let (length, var) = match v {
                    V::Lpa(v) => (*v, None),
                    V::EnvLength(p, var) => (LengthPercentageAuto::length(p.0), Some(*var)),
                    _ => return Err(StyleError::InvalidValue),
                };
                let m = &mut l.margin;
                for &side in edge_indices(key) {
                    *[&mut m.top, &mut m.right, &mut m.bottom, &mut m.left][side] = length;
                    self.pending.env.margin[side] = var;
                }
                if matches!(key, K::Margin | K::MarginHorizontal) {
                    self.logical.margin = [None; 2];
                }
            }
            (
                K::Padding
                | K::PaddingHorizontal
                | K::PaddingVertical
                | K::PaddingTop
                | K::PaddingRight
                | K::PaddingBottom
                | K::PaddingLeft,
                v,
            ) => {
                let (length, var) = match v {
                    V::Lp(v) => (*v, None),
                    V::EnvLength(p, var) => (LengthPercentage::length(p.0), Some(*var)),
                    _ => return Err(StyleError::InvalidValue),
                };
                let p = &mut l.padding;
                for &side in edge_indices(key) {
                    *[&mut p.top, &mut p.right, &mut p.bottom, &mut p.left][side] = length;
                    self.pending.env.padding[side] = var;
                }
                if matches!(key, K::Padding | K::PaddingHorizontal) {
                    self.logical.padding = [None; 2];
                }
            }
            (K::Gap, V::Lp(v)) => {
                l.gap = taffy::Size {
                    width: *v,
                    height: *v,
                };
            }
            (K::RowGap, V::Lp(v)) => l.gap.height = *v,
            (K::ColumnGap, V::Lp(v)) => l.gap.width = *v,
            (K::BorderWidth, V::Points(w)) => {
                self.logical.border_width = [None; 2];
                self.pending.border_logical = [None; 2];
                self.set_border_width(&[0, 1, 2, 3], *w);
            }
            (K::BorderTopWidth, V::Points(w)) => self.set_border_width(&[0], *w),
            (K::BorderRightWidth, V::Points(w)) => self.set_border_width(&[1], *w),
            (K::BorderBottomWidth, V::Points(w)) => self.set_border_width(&[2], *w),
            (K::BorderLeftWidth, V::Points(w)) => self.set_border_width(&[3], *w),
            (K::ZIndex, V::Number(n)) => self.z_index = n.0 as i32,
            (K::VerticalAlign, V::VerticalAlign(v)) => self.vertical_align = *v,
            (K::Direction, V::OptBool(v)) => self.direction = *v,
            (K::MarginStart, V::OptLpa(v)) => self.logical.margin[0] = *v,
            (K::MarginEnd, V::OptLpa(v)) => self.logical.margin[1] = *v,
            (K::PaddingStart, V::OptLp(v)) => self.logical.padding[0] = *v,
            (K::PaddingEnd, V::OptLp(v)) => self.logical.padding[1] = *v,
            (K::Start, V::OptLpa(v)) => self.logical.inset[0] = *v,
            (K::End, V::OptLpa(v)) => self.logical.inset[1] = *v,
            (K::BorderStartWidth, V::OptPoints(w)) => self.set_logical_border_width(0, *w),
            (K::BorderEndWidth, V::OptPoints(w)) => self.set_logical_border_width(1, *w),
            (K::BorderStartColor, V::Color(c)) => self.logical.border_color[0] = *c,
            (K::BorderEndColor, V::Color(c)) => self.logical.border_color[1] = *c,
            (K::BorderTopStartRadius, V::OptPoints(r)) => self.logical.radius[0] = *r,
            (K::BorderTopEndRadius, V::OptPoints(r)) => self.logical.radius[1] = *r,
            (K::BorderBottomEndRadius, V::OptPoints(r)) => self.logical.radius[2] = *r,
            (K::BorderBottomStartRadius, V::OptPoints(r)) => self.logical.radius[3] = *r,

            // View
            (K::BackgroundColor, V::Color(c)) => {
                self.view.background_color = c.unwrap_or(Color::TRANSPARENT)
            }
            (K::BorderRadius, V::Points(r)) => {
                self.view.corner_radius = Default::default();
                self.logical.radius = [None; 4];
                self.view.border_radius = *r;
            }
            (K::BorderTopLeftRadius, V::OptPoints(r)) => self.view.corner_radius.top_left = *r,
            (K::BorderTopRightRadius, V::OptPoints(r)) => self.view.corner_radius.top_right = *r,
            (K::BorderBottomRightRadius, V::OptPoints(r)) => {
                self.view.corner_radius.bottom_right = *r
            }
            (K::BorderBottomLeftRadius, V::OptPoints(r)) => {
                self.view.corner_radius.bottom_left = *r
            }
            (K::BorderColor, V::Color(c)) => {
                self.logical.border_color = [None; 2];
                self.set_border_color(&[0, 1, 2, 3], *c);
            }
            (K::BorderTopColor, V::Color(c)) => self.set_border_color(&[0], *c),
            (K::BorderRightColor, V::Color(c)) => self.set_border_color(&[1], *c),
            (K::BorderBottomColor, V::Color(c)) => self.set_border_color(&[2], *c),
            (K::BorderLeftColor, V::Color(c)) => self.set_border_color(&[3], *c),
            (K::BorderStyle, V::BorderStyle(style, hidden)) => {
                // `none` (and `hidden`, the same outside tables) draws and
                // lays out no border whatever the widths, set before or
                // after it (CSS).
                let hidden = *hidden;
                self.view.borders.style = *style;
                if hidden != self.pending.border_hidden {
                    self.pending.border_hidden = hidden;
                    for side in 0..4 {
                        let w = if hidden {
                            Points::ZERO
                        } else {
                            self.pending.border_widths[side]
                        };
                        self.set_used_border_width(side, w);
                    }
                    self.logical.border_width = if hidden {
                        [None; 2]
                    } else {
                        self.pending.border_logical
                    };
                }
            }
            (K::CornerSmoothing, V::Bool(v)) => self.view.continuous_corners = *v,
            (K::BorderCurve, V::Bool(v)) => {
                self.view.corner_curve = Some(if *v { 5.0 } else { 2.0 })
            }
            (K::BorderCurve, V::OptPoints(v)) => self.view.corner_curve = v.map(|v| v.0),
            (K::TintColor, V::Color(c)) => self.view.tint_color = *c,
            (K::AccentColor, V::Color(c)) => self.view.accent_color = *c,
            (K::GlassTintColor, V::Color(c)) => self.view.glass_tint_color = *c,
            (K::ObjectFit, V::ObjectFit(v)) => self.pending.object_fit = *v,
            (K::ObjectPosition, V::ObjectPosition(v)) => self.view.object_position = *v,
            (K::BackfaceVisibility, V::Bool(v)) => self.view.backface_hidden = *v,
            (K::Transform, V::Transform(steps)) => {
                self.set_transform(TransformProperty::Transform, steps)?
            }
            (K::Translate, V::Transform(steps)) => {
                self.set_transform(TransformProperty::Translate, steps)?
            }
            (K::Rotate, V::Transform(steps)) => {
                self.set_transform(TransformProperty::Rotate, steps)?
            }
            (K::Scale, V::Transform(steps)) => {
                self.set_transform(TransformProperty::Scale, steps)?
            }
            (K::TransformOrigin, V::TransformOrigin(v)) => self.view.transform_origin = *v,
            (K::Opacity, V::Number(n)) => self.view.opacity = n.0.clamp(0.0, 1.0),
            (K::Overflow, V::Bool(v)) => self.view.overflow_hidden = *v,

            // Text
            (K::Color, V::Color(c)) => self.text.color = *c,
            (K::Fill, V::Paint(v)) => self.paint.fill = *v,
            (K::Stroke, V::Paint(v)) => self.paint.stroke = *v,
            (K::StrokeWidth, V::OptPoints(v)) => self.paint.stroke_width = *v,
            (K::StrokeDasharray, V::Dashes(v)) => self.paint.stroke_dasharray = v.clone(),
            (K::FontSize, V::FontSize(points, em)) => {
                self.text.font_size = *points;
                self.text.font_size_em = em.map(|n| n.0);
            }
            (K::FontWeight, V::FontWeight(v)) => self.text.font_weight = *v,
            (K::LineHeight, V::LineHeight(v)) => {
                let t = &mut self.text;
                (t.line_height, t.line_height_multiple, t.line_height_em) = match *v {
                    LineHeight::Normal => (None, None, None),
                    LineHeight::Points(p) => (Some(p), None, None),
                    LineHeight::Multiple(n) => (None, Some(n), None),
                    LineHeight::Em(n) => (None, None, Some(n)),
                };
            }
            (K::FontFamily, V::FontFamily(v)) => self.text.font_family = *v,
            (K::FontStyle, V::OptBool(v)) => self.text.italic = *v,
            (K::LetterSpacing, V::LetterSpacing(points, em)) => {
                self.text.letter_spacing = *points;
                self.text.letter_spacing_em = em.map(|n| n.0);
            }
            (K::TextDecorationLine, V::TextDecoration(v)) => self.text.decoration = *v,
            (K::TextDecorationColor, V::Color(c)) => self.text.decoration_color = *c,
            (K::PlaceholderColor, V::Color(c)) => self.text.placeholder_color = *c,
            (K::SelectionColor, V::Color(c)) => self.text.selection_color = *c,
            (K::CaretColor, V::Color(c)) => self.text.caret_color = *c,
            (K::WritingDirection, V::OptBool(v)) => self.text.writing_direction = *v,
            (K::TextAlignVertical, V::AlignVertical(v)) => self.text.align_vertical = *v,
            (K::NumberOfLines, V::NumberOfLines(v)) => self.pending.number_of_lines = *v,
            (K::TextOverflow, V::TextOverflow(v)) => self.pending.text_overflow = *v,
            (K::Ellipsis, V::Ellipsis(v)) => self.pending.ellipsis.clone_from(v),
            (K::SoftWrap, V::OptBool(v)) => self.pending.soft_wrap = *v,
            (K::UserSelect, V::OptBool(v)) => self.pending.user_select = *v,
            (K::PointerEvents, V::PointerEvents(v)) => self.pending.pointer_events = *v,
            (K::FontVariant, V::FontVariant(v)) => self.text.font_variant = *v,
            (K::TextShadow, V::TextShadow(v)) => {
                self.pending.current_text_shadow = v.is_some_and(|(_, colored)| !colored);
                let widest = v.map(|(s, _)| s);
                self.text.shadow_color = widest.map(|s| s.color);
                self.text.shadow_offset = widest.map(|s| point(s.offset_x, s.offset_y));
                self.text.shadow_radius = widest.map(|s| s.radius);
            }
            (K::TextTransform, V::TextTransform(v)) => self.text.transform = *v,
            (K::TextAlign, V::TextAlign(align, physical)) => {
                self.text.text_align = *align;
                self.text.text_align_physical = *physical;
            }
            (K::TextIndent, V::TextIndent(points, em)) => {
                self.text.text_indent = *points;
                self.text.text_indent_em = em.map(|n| n.0);
            }

            // Effects
            (K::BoxShadow, V::Shadows(layers)) => {
                self.pending.current_shadows = layers
                    .iter()
                    .enumerate()
                    .filter(|(i, (_, colored))| *i < 64 && !colored)
                    .fold(0, |mask, (i, _)| mask | 1 << i);
                let list = layers.iter().map(|(l, _)| *l).collect();
                self.edit_effects(|e| e.box_shadows = list);
            }
            (K::BackgroundImage, V::Gradients(list)) => {
                let list = list.to_vec();
                self.edit_effects(|e| e.background_images = list);
            }
            (K::MaskImage, V::Gradients(list)) => {
                let list = list.to_vec();
                self.edit_effects(|e| e.mask_images = list);
            }
            (K::ClipPath, V::ClipPath(clip)) => {
                let clip = clip.clone();
                self.edit_effects(|e| e.clip_path = clip);
            }
            (K::Filter, V::Filters(list)) => {
                // A `drop-shadow()` without a color is the text color's.
                self.pending.current_drop_shadows = list
                    .iter()
                    .take(64)
                    .enumerate()
                    .filter(|(_, (_, named))| !named)
                    .fold(0, |m, (i, _)| m | 1 << i);
                let list = list.iter().map(|(f, _)| *f).collect();
                self.edit_effects(|e| e.filters = list);
            }
            (K::BackdropFilter, V::Filters(list)) => {
                let list = list.iter().map(|(f, _)| *f).collect();
                self.edit_effects(|e| e.backdrop_filters = list);
            }
            (K::GlassEffect, V::GlassEffect(v)) => self.view.glass_effect = *v,
            (K::MixBlendMode, V::BlendMode(v)) => self.view.blend_mode = *v,
            (K::OutlineWidth, V::Points(width)) => {
                self.pending.outline_width = *width;
                if !self.pending.outline_hidden {
                    self.view.outline.width = *width;
                }
            }
            (K::OutlineColor, V::Color(c)) => {
                self.view.outline.color = c.unwrap_or(Outline::NONE.color)
            }
            (K::OutlineOffset, V::Points(v)) => self.view.outline.offset = *v,
            (K::OutlineStyle, V::BorderStyle(style, hidden)) => {
                // `none` draws no outline whatever the width, set before
                // or after it (CSS).
                self.view.outline.style = *style;
                self.pending.outline_hidden = *hidden;
                self.view.outline.width = if *hidden {
                    Points::ZERO
                } else {
                    self.pending.outline_width
                };
            }
            (K::Visibility, V::Bool(v)) => self.view.hidden = *v,
            (K::Cursor, V::Cursor(v)) => self.view.cursor = *v,
            (K::AppRegion, V::AppRegion(v)) => self.view.app_region = *v,
            (K::TransitionProperty, V::TransitionProps(v)) => self.transition_mut().properties = *v,
            (K::TransitionDuration, V::Ms(ms)) => self.transition_mut().duration = ms.0,
            (K::TransitionDelay, V::Ms(ms)) => self.transition_mut().delay = ms.0,
            (K::TransitionTimingFunction, V::Easing(e)) => {
                let t = self.transition_mut();
                t.easing = e.map(|n| n.0);
                t.spring = None;
            }
            (K::TransitionTimingFunction, V::Spring(spring)) => {
                self.transition_mut().spring = Some(*spring)
            }
            (K::AnimationName, V::Keyframes(keyframes)) => {
                // An animation already running (a class's) keeps its
                // values; a new one takes those set before its name.
                let pending = &self.pending;
                self.view.animation = keyframes.map(|keyframes| {
                    let base = self
                        .view
                        .animation
                        .unwrap_or_else(|| pending.animation(KeyframeAnimation::new(keyframes)));
                    KeyframeAnimation { keyframes, ..base }
                });
            }
            (K::AnimationDuration, V::Ms(ms)) => {
                self.pending.animation_duration = Some(ms.0);
                if let Some(a) = self.view.animation.as_mut() {
                    a.duration = ms.0;
                }
            }
            (K::AnimationDelay, V::Ms(ms)) => {
                self.pending.animation_delay = Some(ms.0);
                if let Some(a) = self.view.animation.as_mut() {
                    a.delay = ms.0;
                }
            }
            (K::AnimationTimingFunction, V::Easing(e)) => {
                let easing = e.map(|n| n.0);
                self.pending.animation_easing = Some(easing);
                if let Some(a) = self.view.animation.as_mut() {
                    a.easing = easing;
                }
            }
            (K::AnimationIterationCount, V::Iterations(count)) => {
                self.pending.animation_iterations = Some(*count);
                if let Some(a) = self.view.animation.as_mut() {
                    a.iterations = *count;
                }
            }
            (K::AnimationFrameRate, V::OptNumber(hz)) => {
                let hz = hz.map(|n| n.0);
                self.pending.animation_frame_rate = Some(hz);
                if let Some(a) = self.view.animation.as_mut() {
                    a.frame_rate = hz;
                }
            }
            (K::TextDecorationStyle, V::DecorationStyle(v)) => self.text.decoration_style = *v,
            (K::TextDecorationThickness, V::OptPoints(v)) => self.text.decoration_thickness = *v,
            (K::TextUnderlineOffset, V::OptPoints(v)) => self.text.underline_offset = *v,

            // Grid
            (K::GridTemplateColumns, V::GridTemplate(t)) => {
                (l.grid_template_columns, l.grid_template_column_names) = (*t.0).clone();
            }
            (K::GridTemplateRows, V::GridTemplate(t)) => {
                (l.grid_template_rows, l.grid_template_row_names) = (*t.0).clone();
            }
            (K::GridAutoColumns, V::GridTracks(v)) => l.grid_auto_columns = v.to_vec(),
            (K::GridAutoRows, V::GridTracks(v)) => l.grid_auto_rows = v.to_vec(),
            (K::GridAutoFlow, V::GridAutoFlow(v)) => l.grid_auto_flow = *v,
            (K::GridColumn, V::GridLine(v)) => l.grid_column = v.clone(),
            (K::GridRow, V::GridLine(v)) => l.grid_row = v.clone(),
            (K::GridColumnStart, V::GridPlacement(v)) => l.grid_column.start = v.clone(),
            (K::GridColumnEnd, V::GridPlacement(v)) => l.grid_column.end = v.clone(),
            (K::GridRowStart, V::GridPlacement(v)) => l.grid_row.start = v.clone(),
            (K::GridRowEnd, V::GridPlacement(v)) => l.grid_row.end = v.clone(),
            (K::JustifyItems, V::AlignItems(v)) => {
                l.justify_items = v.unwrap_or(AlignItems::STRETCH)
            }
            (K::JustifySelf, V::AlignItems(v)) => l.justify_self = *v,
            _ => return Err(StyleError::InvalidValue),
        }
        self.pending.authored.insert(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests;

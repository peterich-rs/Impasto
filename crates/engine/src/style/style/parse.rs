use super::{
    AlignContent, AlignItems, AppRegion, Arc, BlendMode, BorderStyle, Color, Cursor,
    DecorationStyle, DefiniteLength, Dimension, Display, EllipsizeMode, EnvVar, FlexDirection,
    FlexWrap, FontFamily, FontVariant, GlassEffect, Keyframes, LengthPercentage,
    LengthPercentageAuto, LineHeight, ObjectPosition, OrderedFloat, Points, Position,
    PropertyValue, REM_SIZE, Rc, StyleKey, StyleValue, SvgPaint, TextAlign, TextDecoration,
    TextTransform, TransformKind, TransformOrigin, Transition, TransitionProps, VerticalAlign, css,
    current_bits, env_length, grid, percentage, px,
};

/// Why a style property was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleError {
    /// The property name is not supported.
    UnknownProperty,
    /// The value has the wrong type or format.
    InvalidValue,
}

fn finite(n: f32) -> Result<f32, StyleError> {
    n.is_finite().then_some(n).ok_or(StyleError::InvalidValue)
}

enum Len {
    Px(f32),
    Pct(f32),
    Auto,
}

impl Len {
    fn parse(v: StyleValue<'_>) -> Result<Len, StyleError> {
        match v {
            StyleValue::Bool(_) => Err(StyleError::InvalidValue),
            StyleValue::Number(n) => finite(n).map(Len::Px),
            StyleValue::Str("auto") => Ok(Len::Auto),
            StyleValue::Str(s) => s
                .strip_suffix('%')
                .and_then(css::number)
                .map(|p| Len::Pct(p / 100.0))
                .ok_or(StyleError::InvalidValue),
            StyleValue::Null => Ok(Len::Auto),
        }
    }

    fn dim(self) -> Dimension {
        match self {
            Len::Px(v) => Dimension::length(v),
            Len::Pct(v) => Dimension::percent(v),
            Len::Auto => Dimension::auto(),
        }
    }

    fn lpa(self) -> LengthPercentageAuto {
        match self {
            Len::Px(v) => LengthPercentageAuto::length(v),
            Len::Pct(v) => LengthPercentageAuto::percent(v),
            Len::Auto => LengthPercentageAuto::auto(),
        }
    }

    fn lp(self) -> Result<LengthPercentage, StyleError> {
        match self {
            Len::Px(v) => Ok(LengthPercentage::length(v)),
            Len::Pct(v) => Ok(LengthPercentage::percent(v)),
            Len::Auto => Err(StyleError::InvalidValue),
        }
    }
}

/// Intrinsic sizes are delegated to Taffy's sizing algorithms.
fn dimension(value: StyleValue<'_>) -> Result<Dimension, StyleError> {
    Ok(match value {
        StyleValue::Str("min-content") => Dimension::min_content(),
        StyleValue::Str("max-content") => Dimension::max_content(),
        StyleValue::Str("fit-content") => Dimension::fit_content(),
        value => Len::parse(value)?.dim(),
    })
}

/// A zero-default length: `null` resets to 0 rather than `auto`.
/// The length part of an `env()` value, in points ([`env_length`]).
fn env_points(v: StyleValue<'_>) -> Points {
    match v {
        StyleValue::Str(s) => px(env_length(s).and_then(Result::ok).map_or(0.0, |(l, _)| l)),
        _ => Points::ZERO,
    }
}

/// A padding edge: its length and its `env()` term.
fn padding_edge(v: StyleValue<'_>) -> Result<(LengthPercentage, Option<EnvVar>), StyleError> {
    if let StyleValue::Str(s) = v
        && let Some(env) = env_length(s)
    {
        let (length, var) = env?;
        // Padding is never negative.
        if length < 0.0 {
            return Err(StyleError::InvalidValue);
        }
        return Ok((LengthPercentage::length(length), var));
    }
    Ok((lp_or_zero(v)?, None))
}

/// A margin edge: its length and its `env()` term.
fn margin_edge(v: StyleValue<'_>) -> Result<(LengthPercentageAuto, Option<EnvVar>), StyleError> {
    if let StyleValue::Str(s) = v
        && let Some(env) = env_length(s)
    {
        let (length, var) = env?;
        return Ok((LengthPercentageAuto::length(length), var));
    }
    Ok((lpa_or_zero(v)?, None))
}

/// A dimension (`width` / `height`): its value and its `env()` term.
fn dimension_edge(v: StyleValue<'_>) -> Result<(Dimension, Option<EnvVar>), StyleError> {
    if let StyleValue::Str(s) = v
        && let Some(env) = env_length(s)
    {
        let (length, var) = env?;
        if length < 0.0 {
            return Err(StyleError::InvalidValue);
        }
        return Ok((Dimension::length(length), var));
    }
    Ok((dimension(v)?, None))
}

/// A minimum dimension (`minWidth` / `minHeight`): its value and its `env()` term.
fn min_len_edge(v: StyleValue<'_>) -> Result<(LengthPercentageAuto, Option<EnvVar>), StyleError> {
    if let StyleValue::Str(s) = v
        && let Some(env) = env_length(s)
    {
        let (length, var) = env?;
        if length < 0.0 {
            return Err(StyleError::InvalidValue);
        }
        return Ok((LengthPercentageAuto::length(length), var));
    }
    Ok((min_len(v)?, None))
}

/// A physical inset (`top` / `right` / `bottom` / `left`): its value and its `env()` term.
fn inset_edge(v: StyleValue<'_>) -> Result<(LengthPercentageAuto, Option<EnvVar>), StyleError> {
    if let StyleValue::Str(s) = v
        && let Some(env) = env_length(s)
    {
        let (length, var) = env?;
        return Ok((LengthPercentageAuto::length(length), var));
    }
    Ok((Len::parse(v)?.lpa(), None))
}

fn lp_or_zero(v: StyleValue<'_>) -> Result<LengthPercentage, StyleError> {
    match v {
        StyleValue::Null => Ok(LengthPercentage::length(0.0)),
        v => Len::parse(v)?.lp(),
    }
}

fn opt_lpa(v: StyleValue<'_>) -> Result<Option<LengthPercentageAuto>, StyleError> {
    match v {
        StyleValue::Null => Ok(None),
        v => Ok(Some(Len::parse(v)?.lpa())),
    }
}

fn opt_lp(v: StyleValue<'_>) -> Result<Option<LengthPercentage>, StyleError> {
    match v {
        StyleValue::Null => Ok(None),
        v => Ok(Some(Len::parse(v)?.lp()?)),
    }
}

/// Whether a value of `key` may write `currentColor` inside it (CSS's
/// properties that take a color, alone or in a gradient, a shadow or a
/// filter; `color` itself takes it alone: the inherited color).
fn defers_current_color(key: StyleKey) -> bool {
    matches!(
        key,
        StyleKey::BackgroundImage
            | StyleKey::MaskImage
            | StyleKey::Filter
            | StyleKey::BackdropFilter
            | StyleKey::BoxShadow
            | StyleKey::TextShadow
    ) || current_bits(key).is_some()
}

/// A minimum size: unset is 0, as in Yoga, so that flex items shrink
/// without measuring their content (React Native's layout, Impasto's
/// default); `auto` is CSS's automatic minimum, which keeps a flex item
/// from shrinking below its content's min-content size.
fn min_len(v: StyleValue<'_>) -> Result<LengthPercentageAuto, StyleError> {
    match v {
        StyleValue::Null => Ok(LengthPercentageAuto::length(0.0)),
        v => Ok(Len::parse(v)?.lpa()),
    }
}

fn lpa_or_zero(v: StyleValue<'_>) -> Result<LengthPercentageAuto, StyleError> {
    match v {
        StyleValue::Null => Ok(LengthPercentageAuto::length(0.0)),
        v => Ok(Len::parse(v)?.lpa()),
    }
}

fn number(v: StyleValue<'_>, default: f32) -> Result<f32, StyleError> {
    match v {
        StyleValue::Bool(_) => Err(StyleError::InvalidValue),
        StyleValue::Number(n) => finite(n),
        StyleValue::Null => Ok(default),
        StyleValue::Str(_) => Err(StyleError::InvalidValue),
    }
}

/// A frame rate in Hz as an animation asks for one: a positive, finite
/// number (anything else asks for none: the screen's highest).
fn frame_rate(hz: Option<f32>) -> Option<f32> {
    hz.filter(|hz| hz.is_finite() && *hz > 0.0)
}

fn opt_number(v: StyleValue<'_>) -> Result<Option<f32>, StyleError> {
    match v {
        StyleValue::Bool(_) => Err(StyleError::InvalidValue),
        StyleValue::Number(n) => finite(n).map(Some),
        StyleValue::Null => Ok(None),
        StyleValue::Str(_) => Err(StyleError::InvalidValue),
    }
}

fn opt_points(v: StyleValue<'_>) -> Result<Option<Points>, StyleError> {
    Ok(opt_number(v)?.map(px))
}

fn color(v: StyleValue<'_>) -> Result<Option<Color>, StyleError> {
    match v {
        StyleValue::Bool(_) => Err(StyleError::InvalidValue),
        StyleValue::Str(s) => Color::parse(s).map(Some).ok_or(StyleError::InvalidValue),
        StyleValue::Null => Ok(None),
        StyleValue::Number(_) => Err(StyleError::InvalidValue),
    }
}

/// A `fill` / `stroke` value; `inherit` is unset, since they inherit.
fn svg_paint(v: StyleValue<'_>) -> Result<Option<SvgPaint>, StyleError> {
    let StyleValue::Str(s) = v else {
        return match v {
            StyleValue::Null => Ok(None),
            _ => Err(StyleError::InvalidValue),
        };
    };
    let s = s.trim();
    Ok(if s.eq_ignore_ascii_case("none") {
        Some(SvgPaint::None)
    } else if s.eq_ignore_ascii_case("currentcolor") {
        Some(SvgPaint::CurrentColor)
    } else if s.eq_ignore_ascii_case("inherit") {
        None
    } else {
        Some(SvgPaint::Color(
            Color::parse(s).ok_or(StyleError::InvalidValue)?,
        ))
    })
}

/// A `strokeDasharray` value: lengths (no negatives) separated by commas
/// and / or spaces, or `none` (empty); one whose lengths add up to zero is
/// a solid line, as in SVG.
fn dasharray(v: StyleValue<'_>) -> Result<Option<Arc<[Points]>>, StyleError> {
    let lengths: Vec<Points> = match v {
        StyleValue::Bool(_) => return Err(StyleError::InvalidValue),
        StyleValue::Null => return Ok(None),
        StyleValue::Number(n) if n >= 0.0 => vec![px(n)],
        StyleValue::Number(_) => return Err(StyleError::InvalidValue),
        StyleValue::Str(s) if s.trim().eq_ignore_ascii_case("none") => Vec::new(),
        StyleValue::Str(s) => s
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|part| !part.is_empty())
            .map(|part| match css::length(part) {
                Some(n) if n >= 0.0 => Ok(px(n)),
                _ => Err(StyleError::InvalidValue),
            })
            .collect::<Result<_, _>>()?,
    };
    if lengths.iter().all(|l| l.0 == 0.0) {
        return Ok(Some(Arc::from([])));
    }
    Ok(Some(lengths.into()))
}

fn keyword<'a>(v: StyleValue<'a>) -> Result<Option<&'a str>, StyleError> {
    match v {
        StyleValue::Bool(_) => Err(StyleError::InvalidValue),
        StyleValue::Str(s) => Ok(Some(s)),
        StyleValue::Null => Ok(None),
        StyleValue::Number(_) => Err(StyleError::InvalidValue),
    }
}

fn align_items(v: StyleValue<'_>) -> Result<Option<AlignItems>, StyleError> {
    Ok(match keyword(v)? {
        None => None,
        Some("flex-start") => Some(AlignItems::FLEX_START),
        Some("flex-end") => Some(AlignItems::FLEX_END),
        // CSS's logical keywords: the writing direction's start and end
        // (right to left, `start` is the right), not the flex direction's.
        Some("start") => Some(AlignItems::START),
        Some("end") => Some(AlignItems::END),
        Some("self-start") => Some(AlignItems::SELF_START),
        Some("self-end") => Some(AlignItems::SELF_END),
        Some("center") => Some(AlignItems::CENTER),
        Some("stretch") => Some(AlignItems::STRETCH),
        Some("baseline") => Some(AlignItems::BASELINE),
        // CSS's `normal`: `stretch` for items without an aspect ratio.
        Some("normal") => Some(AlignItems::NORMAL),
        Some(_) => return Err(StyleError::InvalidValue),
    })
}

/// `alignContent` / `justifyContent`; unset (null, `normal`) is CSS's
/// `normal`, which [`resolve_normal_alignment`] makes React Native's
/// `flex-start` outside grids.
fn align_content(v: StyleValue<'_>) -> Result<AlignContent, StyleError> {
    Ok(match keyword(v)? {
        None | Some("normal") => AlignContent::NORMAL,
        Some("flex-start") => AlignContent::FLEX_START,
        Some("flex-end") => AlignContent::FLEX_END,
        Some("start") => AlignContent::START,
        Some("end") => AlignContent::END,
        Some("center") => AlignContent::CENTER,
        Some("stretch") => AlignContent::STRETCH,
        Some("space-between") => AlignContent::SPACE_BETWEEN,
        Some("space-around") => AlignContent::SPACE_AROUND,
        Some("space-evenly") => AlignContent::SPACE_EVENLY,
        Some(_) => return Err(StyleError::InvalidValue),
    })
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "CSS quantizes this value to the range and precision of the target property."
)]
fn font_weight(v: StyleValue<'_>) -> Result<Option<u16>, StyleError> {
    Ok(match v {
        StyleValue::Bool(_) => return Err(StyleError::InvalidValue),
        StyleValue::Null => None,
        StyleValue::Number(n) => Some((finite(n)? as u16).clamp(100, 900)),
        StyleValue::Str("normal") => Some(400),
        StyleValue::Str("bold") => Some(700),
        StyleValue::Str(s) => Some(
            s.parse::<u16>()
                .map_err(|_| StyleError::InvalidValue)?
                .clamp(100, 900),
        ),
    })
}

/// A length in points from a number or a string (`"2px"`, `"0.5rem"`).
fn length_value(v: StyleValue<'_>, default: f32) -> Result<f32, StyleError> {
    match v {
        StyleValue::Bool(_) => Err(StyleError::InvalidValue),
        StyleValue::Number(n) => finite(n),
        StyleValue::Str(s) => css::length(s).ok_or(StyleError::InvalidValue),
        StyleValue::Null => Ok(default),
    }
}

/// Milliseconds from a number or `"150ms"` / `"0.2s"`.
fn duration(v: StyleValue<'_>) -> Result<f32, StyleError> {
    match v {
        StyleValue::Bool(_) => Err(StyleError::InvalidValue),
        StyleValue::Number(n) => Ok(finite(n)?.max(0.0)),
        StyleValue::Null => Ok(0.0),
        StyleValue::Str(s) => {
            let s = s.trim();
            let ms = if let Some(n) = s.strip_suffix("ms") {
                css::number(n)
            } else if let Some(n) = s.strip_suffix('s') {
                css::number(n).map(|n| n * 1000.0)
            } else {
                css::number(s)
            };
            Ok(finite(ms.ok_or(StyleError::InvalidValue)?)?.max(0.0))
        }
    }
}

/// A CSS timing function as cubic Bézier control points.
fn timing_function(v: StyleValue<'_>) -> Result<[f32; 4], StyleError> {
    let Some(s) = keyword(v)? else {
        return Ok(Transition::EASE);
    };
    Ok(match s.trim() {
        "linear" => [0.0, 0.0, 1.0, 1.0],
        "ease" => Transition::EASE,
        "ease-in" => [0.42, 0.0, 1.0, 1.0],
        "ease-out" => [0.0, 0.0, 0.58, 1.0],
        "ease-in-out" => [0.42, 0.0, 0.58, 1.0],
        s => css::cubic_bezier(s).ok_or(StyleError::InvalidValue)?,
    })
}

/// `spring(stiffness, damping)` or `spring(stiffness, damping, mass)`, Impasto's
/// timing function past CSS's: `None` for any other value, an error for a
/// spring that cannot settle (a stiffness, damping or mass that is not
/// positive).
fn spring_function(s: &str) -> Option<Result<crate::style::effects::Spring, StyleError>> {
    let args = s.trim().strip_prefix("spring(")?.strip_suffix(')')?;
    let n: Option<Vec<f32>> = args.split(',').map(css::number).collect();
    let spring = match n.as_deref() {
        Some(&[stiffness, damping]) => (stiffness, damping, 1.0),
        Some(&[stiffness, damping, mass]) => (stiffness, damping, mass),
        _ => return Some(Err(StyleError::InvalidValue)),
    };
    Some(spring_of(spring).ok_or(StyleError::InvalidValue))
}

/// A spring of `(stiffness, damping, mass)` that settles: each positive
/// and finite.
pub(crate) fn spring_of(
    (stiffness, damping, mass): (f32, f32, f32),
) -> Option<crate::style::effects::Spring> {
    [stiffness, damping, mass]
        .iter()
        .all(|v| v.is_finite() && *v > 0.0)
        .then(|| crate::style::effects::Spring {
            stiffness,
            damping,
            mass,
            ..crate::style::effects::Spring::default()
        })
}

/// `transitionProperty`: CSS property names, mapped to the groups that
/// transition natively.
fn transition_properties(s: &str) -> Option<TransitionProps> {
    let mut bits = 0;
    for name in s.split(',').map(str::trim) {
        bits |= match name {
            "all" => TransitionProps::ALL,
            "none" => 0,
            "color"
            | "colors"
            | "background-color"
            | "backgroundColor"
            | "border-color"
            | "borderColor"
            | "outline-color"
            | "text-decoration-color"
            | "fill"
            | "stroke"
            | "--tw-gradient-from"
            | "--tw-gradient-via"
            | "--tw-gradient-to" => TransitionProps::COLORS,
            "opacity" => TransitionProps::OPACITY,
            "transform" | "translate" | "scale" | "rotate" => TransitionProps::TRANSFORM,
            "box-shadow" | "boxShadow" | "shadow" => TransitionProps::SHADOW,
            "border-radius" | "borderRadius" | "border-width" | "borderWidth" => {
                TransitionProps::SHAPE
            }
            "clip-path" | "clipPath" => TransitionProps::CLIP_PATH,
            "mask-image" | "maskImage" | "-webkit-mask-image" | "mask" => TransitionProps::MASK,
            // Properties that do not animate natively.
            "filter" | "backdrop-filter" | "display" | "visibility" | "content-visibility"
            | "overlay" | "pointer-events" => 0,
            _ => return None,
        };
    }
    Some(TransitionProps(bits))
}

fn grid_value<T>(
    v: StyleValue<'_>,
    parse: impl Fn(&str) -> Option<Vec<T>>,
) -> Result<Vec<T>, StyleError> {
    match keyword(v)? {
        None => Ok(Vec::new()),
        Some(s) => parse(s).ok_or(StyleError::InvalidValue),
    }
}

fn grid_template(v: StyleValue<'_>) -> Result<grid::Template, StyleError> {
    match keyword(v)? {
        None => Ok((Vec::new(), Vec::new())),
        Some(s) => grid::template(s).ok_or(StyleError::InvalidValue),
    }
}

fn grid_placement(v: StyleValue<'_>) -> Result<taffy::GridPlacement<String>, StyleError> {
    match v {
        StyleValue::Bool(_) => Err(StyleError::InvalidValue),
        StyleValue::Null => Ok(taffy::GridPlacement::Auto),
        StyleValue::Number(n) => line_index(n),
        StyleValue::Str(s) => grid::placement(s).ok_or(StyleError::InvalidValue),
    }
}

/// CSS's `aspect-ratio`: `16 / 9`, `1.5`, `auto` (none).
fn aspect_ratio(s: &str) -> Result<Option<f32>, StyleError> {
    let s = s.trim();
    if s == "auto" {
        return Ok(None);
    }
    let ratio = match s.split_once('/') {
        Some((w, h)) => css::number(w.trim())
            .zip(css::number(h.trim()))
            .map(|(w, h)| w / h),
        None => css::number(s),
    };
    match ratio {
        Some(r) if r.is_finite() && r > 0.0 => Ok(Some(r)),
        _ => Err(StyleError::InvalidValue),
    }
}

/// A grid line by its number (CSS has no line 0).
#[expect(
    clippy::cast_possible_truncation,
    reason = "CSS quantizes this value to the range and precision of the target property."
)]
fn line_index(n: f32) -> Result<taffy::GridPlacement<String>, StyleError> {
    if n == 0.0 || n.fract() != 0.0 || !(f32::from(i16::MIN)..=f32::from(i16::MAX)).contains(&n) {
        return Err(StyleError::InvalidValue);
    }
    Ok(grid::line_number(n as i16))
}

fn grid_line(v: StyleValue<'_>) -> Result<taffy::Line<taffy::GridPlacement<String>>, StyleError> {
    match v {
        StyleValue::Bool(_) => Err(StyleError::InvalidValue),
        StyleValue::Null => Ok(taffy::Line {
            start: taffy::GridPlacement::Auto,
            end: taffy::GridPlacement::Auto,
        }),
        StyleValue::Number(n) => Ok(grid::line_from(line_index(n)?)),
        StyleValue::Str(s) => grid::line(s).ok_or(StyleError::InvalidValue),
    }
}

impl StyleKey {
    /// Parses `value` for this property for [`Style::apply_value`](super::Style::apply_value).
    /// Only a TSX style's values (and class strings, once) come here.
    pub fn parse_value(self, value: StyleValue<'_>) -> Result<PropertyValue, StyleError> {
        if let StyleValue::Str(s) = value {
            if css::is_current_color(s) && (current_bits(self).is_some() || self == StyleKey::Color)
            {
                return Ok(PropertyValue::CurrentColor);
            }
            if defers_current_color(self) && css::mentions_current_color(s) {
                // Checked now with a stand-in color, parsed again with the
                // node's once the style is in place.
                let probe = css::with_current_color(s, Color::BLACK);
                let probe = self.parse_inner(StyleValue::Str(&probe))?;
                return Ok(PropertyValue::Deferred(s.into(), Box::new(probe)));
            }
        }
        match value {
            StyleValue::Null => Ok(PropertyValue::Default),
            value => self.parse_inner(value),
        }
    }

    /// `n` as this property's value, as a number in a TSX style is
    /// (points for lengths, a multiple for `lineHeight`).
    pub fn number_value(self, n: f32) -> Result<PropertyValue, StyleError> {
        self.parse_inner(StyleValue::Number(n))
    }

    /// `length` as this property's value: points, a fraction of the
    /// containing block or `auto`, where the property takes them.
    pub fn length_value(
        self,
        length: crate::style::geometry::Length,
    ) -> Result<PropertyValue, StyleError> {
        use StyleKey as K;

        use crate::style::geometry::Length;
        let len = match length {
            Length::Definite(DefiniteLength::Absolute(a)) => {
                Len::Px(finite(a.to_points(REM_SIZE).0)?)
            }
            Length::Definite(DefiniteLength::Fraction(f)) => Len::Pct(finite(f.0)?),
            Length::Auto => Len::Auto,
        };
        Ok(match (self, len) {
            (K::FlexBasis | K::Width | K::Height, len) => PropertyValue::Dimension(len.dim()),
            (
                K::MinWidth
                | K::MinHeight
                | K::MaxWidth
                | K::MaxHeight
                | K::Top
                | K::Right
                | K::Bottom
                | K::Left
                | K::Margin
                | K::MarginHorizontal
                | K::MarginVertical
                | K::MarginTop
                | K::MarginRight
                | K::MarginBottom
                | K::MarginLeft,
                len,
            ) => PropertyValue::Lpa(len.lpa()),
            (
                K::Padding
                | K::PaddingHorizontal
                | K::PaddingVertical
                | K::PaddingTop
                | K::PaddingRight
                | K::PaddingBottom
                | K::PaddingLeft
                | K::Gap
                | K::RowGap
                | K::ColumnGap,
                len,
            ) => PropertyValue::Lp(len.lp()?),
            (K::MarginStart | K::MarginEnd | K::Start | K::End, len) => {
                PropertyValue::OptLpa(Some(len.lpa()))
            }
            (K::PaddingStart | K::PaddingEnd, len) => PropertyValue::OptLp(Some(len.lp()?)),
            (K::LineHeight, Len::Px(n)) => PropertyValue::LineHeight(LineHeight::Points(px(n))),
            (K::LineHeight, Len::Pct(f)) => PropertyValue::LineHeight(LineHeight::Em(f)),
            (K::FontSize, Len::Px(n)) => PropertyValue::FontSize(Some(px(n)), None),
            (K::FontSize, Len::Pct(f)) if f >= 0.0 => {
                PropertyValue::FontSize(None, Some(OrderedFloat(f)))
            }
            (key, Len::Px(n)) => key.number_value(n)?,
            _ => return Err(StyleError::InvalidValue),
        })
    }

    pub(super) fn parse_inner(self, value: StyleValue<'_>) -> Result<PropertyValue, StyleError> {
        if let StyleValue::Number(n) = value {
            finite(n)?;
        }
        if let Some(parsed) = self.parse_layout(value)? {
            return Ok(parsed);
        }
        if let Some(parsed) = self.parse_visual_and_transform(value)? {
            return Ok(parsed);
        }
        if let Some(parsed) = self.parse_text(value)? {
            return Ok(parsed);
        }
        self.parse_effects_and_grid(value)
    }

    fn parse_em_or_points(
        value: StyleValue<'_>,
    ) -> Result<(Option<Points>, Option<OrderedFloat<f32>>), StyleError> {
        match value {
            StyleValue::Str(s) if s.ends_with("em") && !s.ends_with("rem") => {
                let n = css::number(&s[..s.len() - 2]).ok_or(StyleError::InvalidValue)?;
                Ok((None, Some(OrderedFloat(n))))
            }
            StyleValue::Str(s) => Ok((
                Some(px(css::length(s).ok_or(StyleError::InvalidValue)?)),
                None,
            )),
            v => Ok((opt_points(v)?, None)),
        }
    }

    fn parse_layout(self, value: StyleValue<'_>) -> Result<Option<PropertyValue>, StyleError> {
        use StyleKey as K;
        let of = OrderedFloat;
        let parsed = match self {
            K::Display => PropertyValue::Display(match keyword(value)? {
                None | Some("flex") => Display::Flex,
                Some("grid") => Display::Grid,
                Some("block") => Display::Block,
                Some("flow-root") => Display::FlowRoot,
                Some("none") => Display::None,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::ContainerType => PropertyValue::Bool(match keyword(value)? {
                None | Some("normal") => false,
                Some("inline-size") => true,
                _ => return Err(StyleError::InvalidValue),
            }),
            K::BoxSizing => PropertyValue::BoxSizing(match keyword(value)? {
                None | Some("border-box") => taffy::BoxSizing::BorderBox,
                Some("content-box") => taffy::BoxSizing::ContentBox,
                _ => return Err(StyleError::InvalidValue),
            }),
            K::Position => {
                let (position, fixed, sticky) = match keyword(value)? {
                    None | Some("relative") => (Position::Relative, false, false),
                    Some("absolute") => (Position::Absolute, false, false),
                    Some("fixed") => (Position::Fixed, true, false),
                    Some("static") => (Position::Static, false, false),
                    Some("sticky") => (Position::Relative, false, true),
                    Some(_) => return Err(StyleError::InvalidValue),
                };
                PropertyValue::Position(position, fixed, sticky)
            }
            K::FlexDirection => PropertyValue::FlexDirection(match keyword(value)? {
                None | Some("column") => FlexDirection::Column,
                Some("row") => FlexDirection::Row,
                Some("column-reverse") => FlexDirection::ColumnReverse,
                Some("row-reverse") => FlexDirection::RowReverse,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::FlexWrap => PropertyValue::FlexWrap(match keyword(value)? {
                None | Some("nowrap") => FlexWrap::NoWrap,
                Some("wrap") => FlexWrap::Wrap,
                Some("wrap-reverse") => FlexWrap::WrapReverse,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::Flex => {
                // CSS's shorthand. Unset: the defaults (React Native's
                // `flexShrink: 0`).
                let (grow, shrink, basis) = match value {
                    StyleValue::Bool(_) => return Err(StyleError::InvalidValue),
                    StyleValue::Null => (0.0, 0.0, Dimension::auto()),
                    StyleValue::Number(n) if n >= 0.0 => (n, 1.0, Dimension::length(0.0)),
                    StyleValue::Number(_) => return Err(StyleError::InvalidValue),
                    StyleValue::Str(s) => {
                        let (grow, shrink, basis) = css::flex(s).ok_or(StyleError::InvalidValue)?;
                        let basis = match basis.map(|b| (b, css::length_or_percent(b))) {
                            None => Dimension::length(0.0),
                            // A CSS length (`30px`, `2rem`) or a percentage.
                            Some((_, Some(DefiniteLength::Absolute(a)))) => {
                                Dimension::length(a.to_points(REM_SIZE).0)
                            }
                            Some((_, Some(DefiniteLength::Fraction(f)))) => Dimension::percent(f.0),
                            // `auto`, `min-content`, ...
                            Some((b, None)) => dimension(StyleValue::Str(b))?,
                        };
                        (grow, shrink, basis)
                    }
                };
                PropertyValue::Flex(of(grow), of(shrink), basis)
            }
            K::FlexGrow | K::FlexShrink | K::ZIndex => {
                PropertyValue::Number(of(number(value, 0.0)?))
            }
            K::FlexBasis => PropertyValue::Dimension(dimension(value)?),
            K::Width | K::Height => match dimension_edge(value)? {
                (_, Some(var)) => PropertyValue::EnvLength(env_points(value), var),
                (v, None) => PropertyValue::Dimension(v),
            },
            K::JustifyContent | K::AlignContent => {
                PropertyValue::AlignContent(align_content(value)?)
            }
            K::AlignItems | K::JustifyItems => PropertyValue::AlignItems(align_items(value)?),
            K::AlignSelf | K::JustifySelf => PropertyValue::AlignItems(match value {
                StyleValue::Str("auto") => None,
                v => align_items(v)?,
            }),
            K::MinWidth | K::MinHeight => match min_len_edge(value)? {
                (_, Some(var)) => PropertyValue::EnvLength(env_points(value), var),
                (v, None) => PropertyValue::Lpa(v),
            },
            K::MaxWidth | K::MaxHeight => PropertyValue::Lpa(Len::parse(value)?.lpa()),
            K::Top | K::Right | K::Bottom | K::Left => match inset_edge(value)? {
                (_, Some(var)) => PropertyValue::EnvLength(env_points(value), var),
                (v, None) => PropertyValue::Lpa(v),
            },
            K::AspectRatio => PropertyValue::OptNumber(match value {
                StyleValue::Str(s) => aspect_ratio(s)?.map(of),
                v => opt_number(v)?.map(of),
            }),
            K::Margin
            | K::MarginHorizontal
            | K::MarginVertical
            | K::MarginTop
            | K::MarginRight
            | K::MarginBottom
            | K::MarginLeft => match margin_edge(value)? {
                (_, Some(var)) => PropertyValue::EnvLength(env_points(value), var),
                (v, None) => PropertyValue::Lpa(v),
            },
            K::Padding
            | K::PaddingHorizontal
            | K::PaddingVertical
            | K::PaddingTop
            | K::PaddingRight
            | K::PaddingBottom
            | K::PaddingLeft => match padding_edge(value)? {
                (_, Some(var)) => PropertyValue::EnvLength(env_points(value), var),
                (v, None) => PropertyValue::Lp(v),
            },
            K::Gap | K::RowGap | K::ColumnGap => PropertyValue::Lp(lp_or_zero(value)?),
            K::BorderWidth
            | K::BorderTopWidth
            | K::BorderRightWidth
            | K::BorderBottomWidth
            | K::BorderLeftWidth => PropertyValue::Points(px(number(value, 0.0)?.max(0.0))),
            K::VerticalAlign => PropertyValue::VerticalAlign(match keyword(value)? {
                None => VerticalAlign::Baseline,
                Some(k) => VerticalAlign::parse(k).ok_or(StyleError::InvalidValue)?,
            }),
            K::Direction => PropertyValue::OptBool(match keyword(value)? {
                None | Some("inherit") => None,
                Some("ltr") => Some(false),
                Some("rtl") => Some(true),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::MarginStart | K::MarginEnd | K::Start | K::End => {
                PropertyValue::OptLpa(opt_lpa(value)?)
            }
            K::PaddingStart | K::PaddingEnd => PropertyValue::OptLp(opt_lp(value)?),
            K::BorderStartWidth | K::BorderEndWidth => {
                PropertyValue::OptPoints(opt_points(value)?.map(|w| w.max(Points::ZERO)))
            }
            _ => return Ok(None),
        };
        Ok(Some(parsed))
    }

    fn parse_visual_and_transform(
        self,
        value: StyleValue<'_>,
    ) -> Result<Option<PropertyValue>, StyleError> {
        use StyleKey as K;
        let parsed = match self {
            K::Opacity => PropertyValue::Number(OrderedFloat(number(value, 1.0)?.clamp(0.0, 1.0))),
            K::BorderStartColor
            | K::BorderEndColor
            | K::BackgroundColor
            | K::BorderColor
            | K::BorderTopColor
            | K::BorderRightColor
            | K::BorderBottomColor
            | K::BorderLeftColor
            | K::TintColor
            | K::AccentColor
            | K::GlassTintColor
            | K::OutlineColor
            | K::Color
            | K::TextDecorationColor
            | K::PlaceholderColor
            | K::SelectionColor
            | K::CaretColor => PropertyValue::Color(color(value)?),
            K::BorderTopStartRadius
            | K::BorderTopEndRadius
            | K::BorderBottomEndRadius
            | K::BorderBottomStartRadius
            | K::BorderTopLeftRadius
            | K::BorderTopRightRadius
            | K::BorderBottomRightRadius
            | K::BorderBottomLeftRadius => PropertyValue::OptPoints(opt_points(value)?),
            K::BorderRadius => PropertyValue::Points(px(number(value, 0.0)?)),
            K::BorderStyle | K::OutlineStyle => {
                // `none` (and `hidden`) draws and lays out no line whatever
                // the width, set before or after it (CSS).
                let (style, hidden) = match keyword(value)? {
                    None | Some("solid") => (BorderStyle::Solid, false),
                    Some("dashed") => (BorderStyle::Dashed, false),
                    Some("dotted") => (BorderStyle::Dotted, false),
                    Some("none") | Some("hidden") => (BorderStyle::Solid, true),
                    Some(_) => return Err(StyleError::InvalidValue),
                };
                PropertyValue::BorderStyle(style, hidden)
            }
            K::CornerSmoothing => PropertyValue::Bool(match value {
                StyleValue::Bool(v) => v,
                StyleValue::Null => false,
                _ => return Err(StyleError::InvalidValue),
            }),
            K::BorderCurve if matches!(value, StyleValue::Number(_) | StyleValue::Null) => {
                let curve = opt_points(value)?.map(|v| v.0);
                if curve.is_some_and(|v| v < 1.0) {
                    return Err(StyleError::InvalidValue);
                }
                PropertyValue::OptPoints(curve.map(px))
            }
            K::BorderCurve => PropertyValue::Bool(match keyword(value)? {
                None | Some("circular") => false,
                Some("continuous") => true,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::BackfaceVisibility | K::Overflow => PropertyValue::Bool(match keyword(value)? {
                None | Some("visible") => false,
                Some("hidden") => true,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::Visibility => PropertyValue::Bool(match keyword(value)? {
                None | Some("visible") => false,
                Some("hidden") | Some("collapse") => true,
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::ObjectFit => PropertyValue::ObjectFit(match keyword(value)? {
                None => None,
                Some("fill") => Some(crate::style::ResizeMode::Stretch),
                Some("contain") => Some(crate::style::ResizeMode::Contain),
                Some("cover") => Some(crate::style::ResizeMode::Cover),
                Some("none") => Some(crate::style::ResizeMode::Center),
                Some("scale-down") => Some(crate::style::ResizeMode::ScaleDown),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::ObjectPosition => PropertyValue::ObjectPosition(match keyword(value)? {
                None => ObjectPosition::CENTER,
                Some(s) => ObjectPosition::parse(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::Transform => transform_value(value, crate::style::transform::parse_css, None)?,
            K::Translate => transform_value(
                value,
                crate::style::transform::parse_translate,
                Some(TransformKind::TranslateX),
            )?,
            K::Rotate => transform_value(
                value,
                crate::style::transform::parse_rotate,
                Some(TransformKind::Rotate),
            )?,
            K::Scale => transform_value(
                value,
                crate::style::transform::parse_scale,
                Some(TransformKind::Scale),
            )?,
            K::TransformOrigin => PropertyValue::TransformOrigin(match keyword(value)? {
                None => TransformOrigin::CENTER,
                Some(s) => TransformOrigin::parse(s).ok_or(StyleError::InvalidValue)?,
            }),
            _ => return Ok(None),
        };
        Ok(Some(parsed))
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "CSS quantizes line count to an unsigned integer"
    )]
    fn parse_text(self, value: StyleValue<'_>) -> Result<Option<PropertyValue>, StyleError> {
        use StyleKey as K;
        let parsed = match self {
            K::Fill | K::Stroke => PropertyValue::Paint(svg_paint(value)?),
            K::StrokeWidth => PropertyValue::OptPoints(match value {
                StyleValue::Bool(_) => return Err(StyleError::InvalidValue),
                StyleValue::Null => None,
                StyleValue::Number(n) if n >= 0.0 => Some(px(n)),
                StyleValue::Str(s) => match css::length(s) {
                    Some(n) if n >= 0.0 => Some(px(n)),
                    _ => return Err(StyleError::InvalidValue),
                },
                StyleValue::Number(_) => return Err(StyleError::InvalidValue),
            }),
            K::StrokeDasharray => PropertyValue::Dashes(dasharray(value)?),
            K::FontSize => {
                let (points, em) = font_size(value)?;
                PropertyValue::FontSize(points, em.map(OrderedFloat))
            }
            K::FontWeight => PropertyValue::FontWeight(font_weight(value)?),
            K::LineHeight => PropertyValue::LineHeight(line_height(value)?),
            K::FontFamily => {
                PropertyValue::FontFamily(keyword(value)?.map(|name| FontFamily::new(name.trim())))
            }
            K::FontStyle => PropertyValue::OptBool(match keyword(value)? {
                None => None,
                Some("normal") => Some(false),
                Some("italic") => Some(true),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::LetterSpacing => {
                let (points, em) = Self::parse_em_or_points(value)?;
                PropertyValue::LetterSpacing(points, em)
            }
            K::TextIndent => {
                let (points, em) = Self::parse_em_or_points(value)?;
                PropertyValue::TextIndent(points, em)
            }
            K::TextDecorationLine => PropertyValue::TextDecoration(match keyword(value)? {
                None => None,
                Some(words) => {
                    let mut d = TextDecoration::default();
                    for word in words.split_whitespace() {
                        match word {
                            "none" => {}
                            "underline" => d.underline = true,
                            "line-through" => d.line_through = true,
                            _ => return Err(StyleError::InvalidValue),
                        }
                    }
                    Some(d)
                }
            }),
            K::WritingDirection => PropertyValue::OptBool(match keyword(value)? {
                None | Some("auto") => None,
                Some("ltr") => Some(false),
                Some("rtl") => Some(true),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::FontVariant => PropertyValue::FontVariant(match keyword(value)? {
                None => None,
                Some(s) => Some(FontVariant::parse(s).ok_or(StyleError::InvalidValue)?),
            }),
            K::TextShadow => {
                let layers = match keyword(value)? {
                    None => Vec::new(),
                    Some(s) => css::text_shadows(s).ok_or(StyleError::InvalidValue)?,
                };
                // One text shadow natively: the widest layer stands for all,
                // as the classes' does.
                PropertyValue::TextShadow(
                    layers
                        .into_iter()
                        .max_by(|a, b| a.0.radius.0.total_cmp(&b.0.radius.0)),
                )
            }
            K::NumberOfLines => PropertyValue::NumberOfLines(match value {
                StyleValue::Null => None,
                StyleValue::Number(n) if n >= 0.0 => Some(n as u32),
                _ => return Err(StyleError::InvalidValue),
            }),
            K::SoftWrap => PropertyValue::OptBool(match value {
                StyleValue::Bool(on) => Some(on),
                StyleValue::Null => None,
                _ => return Err(StyleError::InvalidValue),
            }),
            K::Ellipsis => PropertyValue::Ellipsis(keyword(value)?.map(Arc::from)),
            K::TextOverflow => PropertyValue::TextOverflow(match keyword(value)? {
                None => None,
                Some("ellipsis") => Some(EllipsizeMode::Tail),
                Some("clip") => Some(EllipsizeMode::Clip),
                Some("visible") => Some(EllipsizeMode::Visible),
                Some("ellipsis-start") => Some(EllipsizeMode::Head),
                Some("ellipsis-middle") => Some(EllipsizeMode::Middle),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::UserSelect => PropertyValue::OptBool(match keyword(value)? {
                None | Some("auto") => None,
                Some("none") => Some(false),
                Some("text") => Some(true),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::PointerEvents => {
                use crate::style::PointerEvents as P;
                PropertyValue::PointerEvents(match keyword(value)? {
                    None => None,
                    Some("auto") => Some(P::Auto),
                    Some("none") => Some(P::None),
                    Some("box-none") => Some(P::BoxNone),
                    Some("box-only") => Some(P::BoxOnly),
                    Some("opaque") => Some(P::Opaque),
                    Some(_) => return Err(StyleError::InvalidValue),
                })
            }
            K::TextAlignVertical => PropertyValue::AlignVertical(match keyword(value)? {
                None => None,
                Some("auto" | "top") => Some(percentage(0.0)),
                Some("center") => Some(percentage(0.5)),
                Some("bottom") => Some(percentage(1.0)),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::TextTransform => PropertyValue::TextTransform(match keyword(value)? {
                None => None,
                Some("none") => Some(TextTransform::None),
                Some("uppercase") => Some(TextTransform::Uppercase),
                Some("lowercase") => Some(TextTransform::Lowercase),
                Some("capitalize") => Some(TextTransform::Capitalize),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::TextAlign => {
                // `left` and `right` keep their sides right to left, as in
                // CSS; `start` and `end` are left and right there.
                let (align, physical) = match keyword(value)? {
                    None => (None, false),
                    Some("auto") => (Some(TextAlign::Auto), false),
                    Some("left") => (Some(TextAlign::Left), true),
                    Some("center") => (Some(TextAlign::Center), false),
                    Some("right") => (Some(TextAlign::Right), true),
                    Some("justify") => (Some(TextAlign::Justify), false),
                    Some("start") => (Some(TextAlign::Left), false),
                    Some("end") => (Some(TextAlign::Right), false),
                    Some(_) => return Err(StyleError::InvalidValue),
                };
                PropertyValue::TextAlign(align, physical)
            }
            K::TextDecorationStyle => PropertyValue::DecorationStyle(match keyword(value)? {
                None => None,
                Some("solid") => Some(DecorationStyle::Solid),
                Some("double") => Some(DecorationStyle::Double),
                Some("dotted") => Some(DecorationStyle::Dotted),
                Some("dashed") => Some(DecorationStyle::Dashed),
                Some("wavy") => Some(DecorationStyle::Wavy),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::TextDecorationThickness => PropertyValue::OptPoints(match value {
                StyleValue::Null | StyleValue::Str("auto") | StyleValue::Str("from-font") => None,
                v => Some(px(length_value(v, 1.0)?.max(0.0))),
            }),
            K::TextUnderlineOffset => PropertyValue::OptPoints(match value {
                StyleValue::Null | StyleValue::Str("auto") => None,
                v => Some(px(length_value(v, 0.0)?)),
            }),
            _ => return Ok(None),
        };
        Ok(Some(parsed))
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "CSS quantizes animation iteration counts to the target integer range"
    )]
    fn parse_effects_and_grid(self, value: StyleValue<'_>) -> Result<PropertyValue, StyleError> {
        use StyleKey as K;
        let of = OrderedFloat;
        Ok(match self {
            K::BoxShadow => PropertyValue::Shadows(match keyword(value)? {
                None => Rc::from([]),
                Some(s) => css::shadow_layers(s)
                    .ok_or(StyleError::InvalidValue)?
                    .into(),
            }),
            K::BackgroundImage => PropertyValue::Gradients(match keyword(value)? {
                None => Rc::from([]),
                Some(s) => css::gradients(s).ok_or(StyleError::InvalidValue)?.into(),
            }),
            K::MaskImage => PropertyValue::Gradients(match keyword(value)? {
                None | Some("none") => Rc::from([]),
                Some(s) => css::gradients(s).ok_or(StyleError::InvalidValue)?.into(),
            }),
            K::ClipPath => PropertyValue::ClipPath(match keyword(value)? {
                None | Some("none") => None,
                Some(s) => Some(css::clip_shape(s).ok_or(StyleError::InvalidValue)?),
            }),
            K::Filter => PropertyValue::Filters(match keyword(value)? {
                None => Rc::from([]),
                Some(s) => css::filter_list(s).ok_or(StyleError::InvalidValue)?.into(),
            }),
            K::BackdropFilter => PropertyValue::Filters(match keyword(value)? {
                None => Rc::from([]),
                Some(s) => css::filters(s)
                    .ok_or(StyleError::InvalidValue)?
                    .into_iter()
                    .map(|f| (f, true))
                    .collect(),
            }),
            K::GlassEffect => PropertyValue::GlassEffect(match keyword(value)? {
                None => GlassEffect::None,
                Some(s) => GlassEffect::parse(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::MixBlendMode => PropertyValue::BlendMode(match keyword(value)? {
                None => BlendMode::Normal,
                Some(s) => BlendMode::parse(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::OutlineWidth => PropertyValue::Points(px(length_value(value, 0.0)?.max(0.0))),
            K::OutlineOffset => PropertyValue::Points(px(length_value(value, 0.0)?)),
            K::Cursor => PropertyValue::Cursor(match keyword(value)? {
                None => Cursor::Auto,
                Some(s) => Cursor::parse(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::AppRegion => PropertyValue::AppRegion(match keyword(value)? {
                None => AppRegion::None,
                Some(s) => AppRegion::parse(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::TransitionProperty => PropertyValue::TransitionProps(match keyword(value)? {
                None => TransitionProps(TransitionProps::ALL),
                Some(s) => transition_properties(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::TransitionDuration
            | K::TransitionDelay
            | K::AnimationDuration
            | K::AnimationDelay => PropertyValue::Ms(of(duration(value)?)),
            K::TransitionTimingFunction => match keyword(value)?.and_then(spring_function) {
                Some(spring) => PropertyValue::Spring(spring?),
                None => PropertyValue::Easing(timing_function(value)?.map(of)),
            },
            K::AnimationTimingFunction => PropertyValue::Easing(timing_function(value)?.map(of)),
            K::AnimationName => PropertyValue::Keyframes(match keyword(value)? {
                None | Some("none") => None,
                Some("spin") => Some(Keyframes::Spin),
                Some("ping") => Some(Keyframes::Ping),
                Some("pulse") => Some(Keyframes::Pulse),
                Some("bounce") => Some(Keyframes::Bounce),
                Some(_) => return Err(StyleError::InvalidValue),
            }),
            K::AnimationIterationCount => PropertyValue::Iterations(match value {
                StyleValue::Str("infinite") | StyleValue::Null => None,
                v => Some(number(v, 1.0)?.max(0.0) as u32),
            }),
            K::AnimationFrameRate => {
                PropertyValue::OptNumber(frame_rate(opt_number(value)?).map(of))
            }
            K::GridTemplateColumns | K::GridTemplateRows => {
                PropertyValue::grid_template(grid_template(value)?)
            }
            K::GridAutoColumns | K::GridAutoRows => {
                PropertyValue::GridTracks(grid_value(value, grid::auto_tracks)?.into())
            }
            K::GridAutoFlow => PropertyValue::GridAutoFlow(match keyword(value)? {
                None => taffy::GridAutoFlow::Row,
                Some(s) => grid::auto_flow(s).ok_or(StyleError::InvalidValue)?,
            }),
            K::GridColumn | K::GridRow => PropertyValue::GridLine(grid_line(value)?),
            K::GridColumnStart | K::GridColumnEnd | K::GridRowStart | K::GridRowEnd => {
                PropertyValue::GridPlacement(grid_placement(value)?)
            }
            _ => unreachable!("handled by specialized parser helpers"),
        })
    }
}

/// A transform property's value: CSS's syntax as `parse` reads it, a
/// number as one `number` step, `null` as none.
fn transform_value(
    value: StyleValue<'_>,
    parse: fn(&str) -> Option<Vec<crate::style::TransformOp>>,
    number: Option<TransformKind>,
) -> Result<PropertyValue, StyleError> {
    let ops = match value {
        StyleValue::Bool(_) => return Err(StyleError::InvalidValue),
        StyleValue::Null => Vec::new(),
        StyleValue::Number(n) => {
            let kind = number.ok_or(StyleError::InvalidValue)?;
            vec![crate::style::TransformOp { kind, value: n }]
        }
        StyleValue::Str(s) => parse(s).ok_or(StyleError::InvalidValue)?,
    };
    Ok(PropertyValue::Transform(
        ops.iter().map(|op| (op.kind, op.value)).collect(),
    ))
}

/// `lineHeight`: a number is points (React Native); strings, which
/// classes write, are a multiple of the font size (`"1.5"`), a multiple
/// of the element's own font size (`"1.5em"`, `"150%"`), points
/// (`"20px"`) or the font's own (`"normal"`).
/// `fontSize`: points (a number or a length), or ems / a percentage of
/// the inherited font size.
fn font_size(value: StyleValue<'_>) -> Result<(Option<Points>, Option<f32>), StyleError> {
    Ok(match value {
        StyleValue::Str(s) if s.ends_with('%') || (s.ends_with("em") && !s.ends_with("rem")) => {
            let n = if let Some(n) = s.strip_suffix('%') {
                css::number(n).map(|n| n / 100.0)
            } else {
                css::number(&s[..s.len() - 2])
            }
            .filter(|n| *n >= 0.0)
            .ok_or(StyleError::InvalidValue)?;
            (None, Some(n))
        }
        StyleValue::Str(s) => (
            Some(px(css::length(s).ok_or(StyleError::InvalidValue)?)),
            None,
        ),
        v => (opt_points(v)?, None),
    })
}

fn line_height(value: StyleValue<'_>) -> Result<LineHeight, StyleError> {
    Ok(match value {
        StyleValue::Bool(_) => return Err(StyleError::InvalidValue),
        StyleValue::Null | StyleValue::Str("normal") => LineHeight::Normal,
        StyleValue::Number(n) => LineHeight::Points(px(n)),
        StyleValue::Str(s) if s.ends_with("px") || s.ends_with("pt") || s.ends_with("rem") => {
            LineHeight::Points(px(css::length(s).ok_or(StyleError::InvalidValue)?))
        }
        StyleValue::Str(s) if s.ends_with('%') || s.ends_with("em") => {
            let n = if let Some(n) = s.strip_suffix('%') {
                css::number(n).map(|n| n / 100.0)
            } else {
                css::number(s.strip_suffix("em").unwrap_or(s))
            }
            .filter(|n| *n >= 0.0)
            .ok_or(StyleError::InvalidValue)?;
            LineHeight::Em(n)
        }
        StyleValue::Str(s) => LineHeight::Multiple(
            css::number(s)
                .filter(|n| *n >= 0.0)
                .ok_or(StyleError::InvalidValue)?,
        ),
    })
}

impl std::fmt::Display for StyleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownProperty => "unknown style property",
            Self::InvalidValue => "invalid style value",
        })
    }
}

impl std::error::Error for StyleError {}

#[cfg(test)]
mod tests;

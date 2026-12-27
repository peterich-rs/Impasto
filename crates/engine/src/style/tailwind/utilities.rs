//! Tailwind utilities (without variants) to style declarations, and the
//! properties several utilities build together (transforms, box shadows
//! and rings, gradients, filters, transitions).

use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

use rustc_hash::FxHashMap;

use super::{ClassProps, Theme, deps};
use crate::style::{
    PointerEvents, css,
    effects::{
        BoxShadow, ColorStop, Filter, Gradient, GradientKind, GradientSize, KeyframeAnimation,
        Keyframes, Transition, TransitionProps,
    },
    geometry::{DefiniteLength, Length, Points, REM_SIZE, Size, deg, percentage, point, px},
    style::{
        Color, EllipsizeMode, FontVariant, LineHeight, PropertyValue, Style, StyleDecl, StyleKey,
        StyleValue, TextShadow, TransformProperty,
    },
    transform::TransformKind,
};

mod keywords;
mod parts;
mod prefixes;

use keywords::keyword;
pub(crate) use parts::{Parts, touched};
use prefixes::PREFIXES;

/// A length that may be a fraction of the view's own size (translations).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Len {
    Points(f32),
    Fraction(f32),
}

/// One contribution to a property several utilities build together.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Part {
    TranslateX(Len),
    TranslateY(Len),
    /// The `rotate` property (`rotate-*`).
    Rotate(f32),
    /// `rotateX()` in the `transform` property (`rotate-x-*`).
    RotateX(f32),
    RotateY(f32),
    RotateZ(f32),
    ScaleX(f32),
    ScaleY(f32),
    SkewX(f32),
    SkewY(f32),
    /// The children's depth (`perspective-*`); `None`: `perspective-none`.
    Perspective(Option<f32>),
    /// `transform: none`: the 3D rotations and the skews.
    TransformNone,
    /// `translate: none`.
    TranslateNone,
    /// `scale: none`.
    ScaleNone,
    /// `rotate: none`.
    RotateNone,
    Shadow(Arc<[BoxShadow]>),
    /// A color for the shadow layers (`shadow-red-500`), mixed with the
    /// shadow's alpha.
    ShadowColor(Color),
    /// The alpha a size's modifier gives the shadow colors (`shadow-xl/20`,
    /// Tailwind's `--tw-shadow-alpha`).
    ShadowAlpha(f32),
    InsetShadow(Arc<[BoxShadow]>),
    InsetShadowColor(Color),
    InsetShadowAlpha(f32),
    Ring(f32),
    RingInset,
    RingColor(Color),
    RingOffset(f32),
    RingOffsetColor(Color),
    InsetRing(f32),
    InsetRingColor(Color),
    /// A gradient of a utility that mixes `in oklab` (`bg-linear-to-r`,
    /// `bg-radial`).
    Gradient(GradientKind),
    /// A gradient at an arbitrary position (`bg-linear-[25deg]`), where
    /// Tailwind writes no interpolation: CSS's default, Oklab unless every
    /// stop is a legacy sRGB color.
    ArbitraryGradient(GradientKind),
    GradientNone,
    /// A stop's color, and whether it is a legacy sRGB color (hex,
    /// `rgb()`, `hsl()`, a name; the palette's are OKLCH).
    From(Color, bool),
    Via(Color, bool),
    To(Color, bool),
    FromPos(f32),
    ViaPos(f32),
    ToPos(f32),
    /// A filter in its CSS slot; `None` clears the slot.
    Filter {
        backdrop: bool,
        slot: u8,
        filter: Option<Filter>,
    },
    FilterNone {
        backdrop: bool,
    },
    /// `drop-shadow-*`: a `drop-shadow()` per layer, last in the filter
    /// chain (Tailwind's `--tw-drop-shadow`).
    DropShadows(Arc<[Filter]>),
    /// A color for the drop shadows (`drop-shadow-red-500`).
    DropShadowColor(Color),
    DropShadowAlpha(f32),
    FontVariant {
        set: u8,
        clear: u8,
    },
    TransitionProps(u8),
    Duration(f32),
    Ease([f32; 4]),
    /// Impasto's `ease-spring-[…]`: the transition runs on a spring.
    Spring(crate::style::effects::Spring),
    Delay(f32),
    TransitionNone,
    Animate(Option<Keyframes>),
    TextShadow(Arc<[TextShadow]>),
    TextShadowColor(Color),
    TextShadowAlpha(f32),
}

/// A color of a part, which currentColor can give (`ring-current`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ColorSlot {
    Shadow,
    InsetShadow,
    TextShadow,
    DropShadow,
    Ring,
    InsetRing,
    RingOffset,
    From,
    Via,
    To,
    Caret,
}

/// A node property set by a class.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PropDecl {
    NoWrap(bool),
    /// `text-pretty`: wraps, without a lone last word.
    Pretty,
    Caret(Color),
    /// `space-x-*` (`false`) / `space-y-*` (`true`).
    Space(bool, PropertyValue),
    /// `space-x-reverse` / `space-y-reverse`.
    SpaceReverse(bool),
}

/// What one utility declares.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Decl {
    Set(StyleKey, PropertyValue),
    /// A value the utility implies for another property, applied before
    /// every other rule so any utility of that property wins wherever it is
    /// in the string (`flex` is a row as in CSS, `flex-col flex` a column).
    Default(StyleKey, PropertyValue),
    Style(StyleDecl),
    Part(Part),
    Prop(PropDecl),
    /// A length relative to the window (`w-screen`): `(key, fraction of
    /// width, fraction of height)`.
    Screen(StyleKey, f32, f32),
    /// CSS's `currentColor` for a color property, implied as
    /// [`Decl::Default`] is (a border width's color): the node's text
    /// color, its own or the one it inherits.
    CurrentColor(StyleKey),
    /// An explicit currentColor declaration, in normal cascade order, at
    /// an alpha (`bg-current/50`).
    SetCurrentColor(StyleKey, f32),
    /// A part's color in currentColor (`ring-current`, `shadow-current`),
    /// at an alpha.
    CurrentPart(ColorSlot, f32),
    /// A length in CSS's `ch` (the advance of the font's `0`):
    /// `max-w-prose`, `65ch`.
    Ch(StyleKey, f32),
}

impl Decl {
    #[inline]
    pub(crate) fn is_default(&self) -> bool {
        matches!(self, Decl::Default(..) | Decl::CurrentColor(_))
    }

    #[inline]
    pub(crate) fn needs_parts(&self) -> bool {
        matches!(self, Decl::Part(_) | Decl::Screen(..))
            || matches!(self, Decl::CurrentPart(slot, _) if !matches!(slot, ColorSlot::Caret))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the extracted parser and value APIs"
    )]
    pub(crate) fn apply(
        &self,
        _dark: bool,
        important: bool,
        current: Color,
        ch: f32,
        style: &mut Style,
        props: &mut ClassProps,
        parts: Option<&mut Parts>,
    ) {
        match self {
            Decl::Set(key, value) => {
                let _ = style.apply_value(*key, value);
            }
            // Applied by `ClassList::apply` before the rules.
            Decl::Default(..) | Decl::CurrentColor(_) => {}
            Decl::SetCurrentColor(key, alpha) => {
                style.set_color(*key, mixed(current, *alpha));
            }
            Decl::CurrentPart(slot, alpha) => {
                let c = mixed(current, *alpha);
                match slot {
                    ColorSlot::Caret => props.caret_color = Some(c),
                    slot => {
                        if let Some(parts) = parts {
                            parts.push(match slot {
                                ColorSlot::Shadow => Part::ShadowColor(c),
                                ColorSlot::InsetShadow => Part::InsetShadowColor(c),
                                ColorSlot::TextShadow => Part::TextShadowColor(c),
                                ColorSlot::DropShadow => Part::DropShadowColor(c),
                                ColorSlot::Ring => Part::RingColor(c),
                                ColorSlot::InsetRing => Part::InsetRingColor(c),
                                ColorSlot::RingOffset => Part::RingOffsetColor(c),
                                ColorSlot::From => Part::From(c, true),
                                ColorSlot::Via => Part::Via(c, true),
                                _ => Part::To(c, true),
                            });
                        }
                    }
                }
            }
            Decl::Style(decl) => {
                let _ = decl.apply(style);
            }
            Decl::Part(part) => {
                if let Some(parts) = parts {
                    parts.push(part.clone());
                }
            }
            Decl::Prop(p) => match p {
                PropDecl::NoWrap(b) => {
                    props.no_wrap = Some(*b);
                    props.pretty = false;
                }
                PropDecl::Pretty => {
                    props.no_wrap = Some(false);
                    props.pretty = true;
                }
                PropDecl::Caret(c) => props.caret_color = Some(*c),
                PropDecl::Space(y, v) => {
                    let space = props.space.get_or_insert_default();
                    if *y {
                        space.y = Some(v.clone());
                        space.important_y = important;
                    } else {
                        space.x = Some(v.clone());
                        space.important_x = important;
                    }
                }
                PropDecl::SpaceReverse(y) => {
                    let space = props.space.get_or_insert_default();
                    if *y {
                        space.reverse_y = true;
                    } else {
                        space.reverse_x = true;
                    }
                }
            },
            Decl::Screen(key, fw, fh) => {
                if let Some(parts) = parts {
                    parts.screen.push((*key, *fw, *fh));
                    parts.touched |= touched::SCREEN;
                }
            }
            Decl::Ch(key, n) => {
                let _ = style.set_key(*key, StyleValue::Number(n * ch));
            }
        }
    }

    /// Sets the background color.
    pub(crate) fn sets_background_color(&self) -> bool {
        matches!(
            self,
            Decl::Set(StyleKey::BackgroundColor, _)
                | Decl::SetCurrentColor(StyleKey::BackgroundColor, _)
                | Decl::Style(StyleDecl::Set(StyleKey::BackgroundColor, _))
        )
    }

    /// Sets (or removes) a gradient background, or a part of one.
    pub(crate) fn sets_background_image(&self) -> bool {
        let gradient = |p: &Part| {
            matches!(
                p,
                Part::Gradient(_)
                    | Part::ArbitraryGradient(_)
                    | Part::GradientNone
                    | Part::From(..)
                    | Part::Via(..)
                    | Part::To(..)
                    | Part::FromPos(_)
                    | Part::ViaPos(_)
                    | Part::ToPos(_)
            )
        };
        match self {
            Decl::Style(StyleDecl::Set(StyleKey::BackgroundImage, _)) => true,
            Decl::Part(p) => gradient(p),

            _ => false,
        }
    }

    pub(crate) fn text_color(&self) -> Option<Color> {
        match self {
            Decl::Set(StyleKey::Color, PropertyValue::Color(c)) => *c,
            // `placeholder:` rules are Tailwind's: never adaptive.
            _ => None,
        }
    }

    /// The text color this sets, if it sets one (`Some(None)`: the default).
    pub(crate) fn sets_text_color(&self, _dark: bool) -> Option<Option<Color>> {
        let value = match self {
            Decl::Set(StyleKey::Color, v) | Decl::Style(StyleDecl::Set(StyleKey::Color, v)) => v,

            _ => return None,
        };
        Some(match value {
            PropertyValue::Color(c) => *c,
            _ => None,
        })
    }

    /// The background color this declares, for `selection:` rules.
    pub(crate) fn background_color(&self) -> Option<Color> {
        match self {
            Decl::Set(StyleKey::BackgroundColor, PropertyValue::Color(c)) => *c,
            _ => None,
        }
    }

    pub(crate) fn deps(&self) -> u16 {
        match self {
            Decl::Screen(_, w, h) => {
                (if *w != 0.0 { deps::WIDTH } else { 0 })
                    | (if *h != 0.0 { deps::HEIGHT } else { 0 })
            }

            Decl::CurrentColor(_)
            | Decl::CurrentPart(..)
            | Decl::SetCurrentColor(..)
            | Decl::Part(Part::Ring(_) | Part::InsetRing(_)) => deps::CURRENT_COLOR,
            // A value that writes `currentColor` inside it (a gradient's
            // stop, a `color-mix()`): the style fills it in.
            Decl::Set(_, PropertyValue::Deferred(..) | PropertyValue::CurrentColor)
            | Decl::Style(StyleDecl::Set(
                _,
                PropertyValue::Deferred(..) | PropertyValue::CurrentColor,
            )) => deps::CURRENT_COLOR,
            Decl::Ch(..) => deps::CH,
            _ => 0,
        }
    }
}

// --- Values -----------------------------------------------------------------

/// `[...]` contents with `_` as spaces (`\_` stays an underscore).
fn arbitrary(v: &str) -> Option<Cow<'_, str>> {
    let inner = v.strip_prefix('[')?.strip_suffix(']')?;
    if inner.is_empty() {
        return None;
    }
    if !inner.contains('_') {
        return Some(Cow::Borrowed(inner));
    }
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'_') => {
                out.push('_');
                chars.next();
            }
            '_' => out.push(' '),
            c => out.push(c),
        }
    }
    Some(Cow::Owned(out))
}

/// An arbitrary value without a type hint (`[length:2px]` -> `2px`).
fn arbitrary_hinted<'a>(v: &'a str, hint: &str) -> Option<&'a str> {
    v.strip_prefix(hint).and_then(|v| v.strip_prefix(':'))
}

/// A bare number as Tailwind takes one: written as JavaScript prints it
/// (`2.5`, not `+2.5`, `.5`, `2.50` or `1e1`), not negative.
#[expect(
    clippy::cast_possible_truncation,
    reason = "The normalized class value is quantized to the target property type."
)]
fn num(v: &str) -> Option<f32> {
    let n: f64 = v.parse().ok()?;
    (n >= 0.0 && !v.starts_with('-') && format!("{n}") == v).then_some(n as f32)
}

/// A bare whole number (`2`, not `2.5`): border widths, filters,
/// durations and the other utilities Tailwind takes integers for.
fn int(v: &str) -> Option<f32> {
    num(v).filter(|n| n.fract() == 0.0)
}

/// A number in brackets (`flex-[2]`, `duration-[0.3s]`): CSS's syntax.
fn arbitrary_num(v: &str) -> Option<f32> {
    css::number(v).filter(|n| *n >= 0.0)
}

/// A length in brackets only (`outline-offset-[3px]`): for utilities whose
/// bare values are integers of pixels.
fn arbitrary_points(theme: &Theme, v: &str) -> Option<f32> {
    v.starts_with('[').then(|| points(theme, v))?
}

/// A spacing step count (`4`, `1.5`; quarter steps as in v4).
fn steps(v: &str) -> Option<f32> {
    let n = num(v)?;
    ((n * 4.0).fract() == 0.0).then_some(n)
}

/// `a/b` as a fraction.
fn fraction(v: &str) -> Option<f32> {
    let (a, b) = v.split_once('/')?;
    let (a, b) = (int(a)?, int(b)?);
    (b > 0.0).then_some(a / b)
}

/// A ring's width or offset in brackets, with or without its hint
/// (`[3px]`, `[length:3px]`).
fn ring_length(theme: &Theme, value: &str) -> Option<f32> {
    class_length(theme, arbitrary_hinted(value, "length").unwrap_or(value))
}

fn class_length(theme: &Theme, value: &str) -> Option<f32> {
    let value = value.trim();
    if css::number(value).is_some_and(|n| n != 0.0) {
        return None;
    }
    if let Some(n) = value.strip_suffix("rem") {
        return css::number(n).map(|n| n * theme.rem);
    }
    css::length(value)
}

/// A length value of a spacing-like utility: steps, `px`, fractions,
/// `full`, `auto` (when allowed), or arbitrary lengths / percentages.
fn length_value(theme: &Theme, v: &str, neg: bool, auto: bool) -> Option<Length> {
    let sign = if neg { -1.0 } else { 1.0 };
    if let Some(n) = steps(v) {
        return Some(px(sign * n * theme.spacing).into());
    }
    Some(match v {
        "px" => px(sign).into(),
        "0" => px(0.0).into(),
        "full" => percentage(sign).into(),
        "auto" if auto && !neg => Length::Auto,
        v if v.contains('/') && !v.starts_with('[') => percentage(sign * fraction(v)?).into(),
        v => {
            let a = arbitrary(v)?;
            let a = arbitrary_hinted(&a, "length").unwrap_or(&a);
            let length = if let Some(percent) = a.strip_suffix('%') {
                percentage(css::number(percent)? / 100.0).into()
            } else {
                px(class_length(theme, a)?).into()
            };
            match length {
                DefiniteLength::Absolute(l) => px(sign * l.to_points(REM_SIZE).0).into(),
                DefiniteLength::Fraction(f) => percentage(sign * f.0).into(),
            }
        }
    })
}

/// [`length_value`] of a utility Tailwind CSS takes no fractions or
/// `full` for (padding, margin, gaps).
fn spacing_value(theme: &Theme, v: &str, neg: bool, auto: bool) -> Option<Length> {
    if v == "full" || v.contains('/') && !v.starts_with('[') {
        return None;
    }
    length_value(theme, v, neg, auto)
}

/// An arbitrary spacing value that uses `env()` (`pt-[env(safe-area-inset-top)]`,
/// `pb-[calc(env(keyboard-inset-height)+1rem)]`), the `+` spaced as CSS's
/// `calc()` requires (Tailwind's class names cannot hold a space); `Some(None)`
/// when it uses `env()` in a form Impasto does not take.
fn env_value(v: &str) -> Option<Option<String>> {
    let a = arbitrary(v).filter(|a| a.contains("env("))?;
    let mut out = String::with_capacity(a.len() + 4);
    let mut chars = a.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '+' {
            out.truncate(out.trim_end().len());
            out.push_str(" + ");
            while chars.next_if(|c| c.is_whitespace()).is_some() {}
        } else {
            out.push(c);
        }
    }
    Some(match crate::style::style::env_length(&out) {
        Some(Ok(_)) => Some(out),
        _ => None,
    })
}

/// A padding or margin utility's declaration: its length, or a length with
/// an `env()` term (the physical keys only; Tailwind's negation is a
/// `calc(... * -1)`, which Impasto does not take with `env()`).
fn spacing(key: StyleKey, theme: &Theme, v: &str, neg: bool, auto: bool) -> Option<Decl> {
    if let Some(env) = env_value(v) {
        return if neg { None } else { arb(key, &env?) };
    }
    Some(set(key, spacing_value(theme, v, neg, auto)?))
}

/// A length in points (no percentages).
fn points(theme: &Theme, v: &str) -> Option<f32> {
    match length_value(theme, v, false, false)? {
        Length::Definite(DefiniteLength::Absolute(a)) => Some(a.to_points(REM_SIZE).0),
        _ => None,
    }
}

/// A color with an optional opacity modifier (`red-500/50`), and whether
/// the modifier (or an arbitrary color) set its alpha.
fn color_value(theme: &Theme, v: &str) -> Option<(Color, bool)> {
    // `[rgb(0_0_0)]/50` or `red-500/50`: the modifier follows the base.
    let (base, modifier) = if v.starts_with('[') {
        let end = v.find(']')?;
        (&v[..=end], v[end + 1..].strip_prefix('/'))
    } else {
        match v.rsplit_once('/') {
            Some((b, m)) => (b, Some(m)),
            None => (v, None),
        }
    };
    let (color, own_alpha) = if base.starts_with('[') {
        let a = arbitrary(base)?;
        let a = arbitrary_hinted(&a, "color").unwrap_or(&a);
        let c = css::color(a)?;
        (c, (c.0 & 0xff) != 0xff)
    } else {
        (theme.color(base)?, false)
    };
    match modifier {
        None => Some((color, own_alpha)),
        Some(m) => Some((mixed(color, alpha_modifier(m)?), true)),
    }
}

/// Whether the color value `v` is a legacy sRGB color in CSS (an arbitrary
/// hex, `rgb()`, `hsl()`, `hwb()` or named color), which a gradient without
/// an interpolation method mixes in sRGB; the palette's colors are OKLCH.
fn legacy_color(v: &str) -> bool {
    let base = match v.find(']') {
        Some(end) if v.starts_with('[') => &v[1..end],
        _ => return false,
    };
    css::is_legacy_color(arbitrary_hinted(base, "color").unwrap_or(base))
}

fn color(theme: &Theme, v: &str) -> Option<Color> {
    color_value(theme, v).map(|(c, _)| c)
}

/// `c` at `alpha` of its own alpha (CSS's `color-mix(in oklab, c alpha,
/// transparent)`).
fn mixed(c: Color, alpha: f32) -> Color {
    c.with_alpha(alpha)
}

/// `c` with alpha `alpha` (CSS's `oklab(from c l a b / alpha)`).
#[expect(
    clippy::cast_possible_truncation,
    reason = "The normalized class value is quantized to the target property type."
)]
fn alpha_of(c: Color, alpha: f32) -> Color {
    Color(c.0 & 0xffff_ff00 | (alpha.clamp(0.0, 1.0) * 255.0).round() as u32)
}

/// An alpha modifier (`/50`, `/2.5`, `/[0.3]`, `/[30%]`).
fn alpha_modifier(m: &str) -> Option<f32> {
    match arbitrary(m) {
        Some(a) => css::amount(&a),
        None => num(m).map(|n| n / 100.0),
    }
}

/// `current`, `current/50`, `[currentColor]` or `[currentColor]/50`:
/// currentColor at an alpha.
fn current(v: &str) -> Option<f32> {
    let (base, modifier) = if v.starts_with('[') {
        let end = v.find(']')?;
        let rest = &v[end + 1..];
        let modifier = match rest.strip_prefix('/') {
            Some(m) => Some(m),
            None if rest.is_empty() => None,
            None => return None,
        };
        let a = arbitrary(&v[..=end])?;
        let a = arbitrary_hinted(&a, "color").unwrap_or(&a);
        (css::is_current_color(a).then_some("current")?, modifier)
    } else {
        match v.split_once('/') {
            None => (v, None),
            Some((b, m)) => (b, Some(m)),
        }
    };
    if base != "current" {
        return None;
    }
    match modifier {
        None => Some(1.0),
        Some(m) => alpha_modifier(m),
    }
}

/// An arbitrary color that writes `currentColor` inside it
/// (`[color-mix(in_srgb,currentColor_50%,transparent)]`): the value as
/// written, which the style fills in with the node's text color.
fn mixes_current(v: &str) -> Option<Box<str>> {
    let a = arbitrary(v)?;
    let a = arbitrary_hinted(&a, "color").unwrap_or(&a);
    if !css::mentions_current_color(a) {
        return None;
    }
    css::color(&css::with_current_color(a, Color::BLACK))?;
    Some(a.into())
}

/// `name/50` of a theme's shadow sizes: the layers, and the modifier's
/// alpha, which replaces the alpha of the layers' own colors.
fn sized<T: Copy>(
    sizes: &FxHashMap<Box<str>, Vec<T>>,
    v: &str,
    recolor: impl Fn(T, f32) -> T,
) -> Option<(Vec<T>, Option<f32>)> {
    let (base, alpha) = match v.split_once('/') {
        Some((b, m)) => (b, Some(alpha_modifier(m)?)),
        None => (v, None),
    };
    let layers = sizes.get(base)?;
    Some(match alpha {
        Some(a) => (layers.iter().map(|&l| recolor(l, a)).collect(), Some(a)),
        None => (layers.clone(), None),
    })
}

/// A `fill-*` / `stroke-*` paint: `none`, `current` (`currentColor`),
/// `inherit` or a color.
fn svg_paint(theme: &Theme, v: &str) -> Option<PropertyValue> {
    use crate::style::style::SvgPaint;
    Some(PropertyValue::Paint(match v {
        "none" => Some(SvgPaint::None),
        "current" => Some(SvgPaint::CurrentColor),
        "inherit" => None,
        v => Some(SvgPaint::Color(color(theme, v)?)),
    }))
}

/// A value the utility table writes: valid by construction.
fn checked(key: StyleKey, value: Result<PropertyValue, crate::style::StyleError>) -> Decl {
    Decl::Set(
        key,
        value.unwrap_or_else(|_| {
            debug_assert!(false, "a utility's value of `{}` is invalid", key.name());
            PropertyValue::Default
        }),
    )
}

/// A length (`w-4`, `p-[10px]`, `top-1/2`).
fn set(key: StyleKey, length: Length) -> Decl {
    checked(key, key.length_value(length))
}

/// A color.
fn setc(key: StyleKey, c: Color) -> Decl {
    Decl::Set(key, PropertyValue::Color(Some(c)))
}

/// A number, as a TSX style's (points for lengths).
fn setn(key: StyleKey, n: f32) -> Decl {
    checked(key, key.number_value(n))
}

/// A keyword of the utility table (`flex-start`), parsed once when the
/// class compiles.
fn sets(key: StyleKey, s: &str) -> Decl {
    checked(key, key.parse_value(StyleValue::Str(s)))
}

/// An arbitrary value (`[…]`), parsed once when the class compiles: a
/// value the property rejects makes the class unknown.
fn arb(key: StyleKey, s: &str) -> Option<Decl> {
    Some(Decl::Set(key, key.parse_value(StyleValue::Str(s)).ok()?))
}

/// `line-clamp-*` (0: none).
fn clamp(lines: u32) -> Decl {
    Decl::Set(K::NumberOfLines, PropertyValue::NumberOfLines(Some(lines)))
}

/// `text-ellipsis`, `text-clip`.
fn overflow(mode: EllipsizeMode) -> Decl {
    Decl::Set(K::TextOverflow, PropertyValue::TextOverflow(Some(mode)))
}

fn one(d: Decl) -> Option<Vec<Decl>> {
    Some(vec![d])
}

fn part(p: Part) -> Option<Vec<Decl>> {
    Some(vec![Decl::Part(p)])
}

/// An angle in degrees: a number (`45`) or arbitrary (`[0.5turn]`).
fn degrees(v: &str) -> Option<f32> {
    match arbitrary(v) {
        Some(a) => css::angle(&a),
        None => int(v),
    }
}

/// Milliseconds: `300` or `[0.3s]`.
fn millis(v: &str) -> Option<f32> {
    match arbitrary(v) {
        Some(a) => {
            let a = a.trim();
            if let Some(n) = a.strip_suffix("ms") {
                arbitrary_num(n)
            } else if let Some(n) = a.strip_suffix('s') {
                arbitrary_num(n).map(|s| s * 1000.0)
            } else {
                arbitrary_num(a)
            }
        }
        None => int(v),
    }
}

/// A factor from a percentage step (`scale-150` = 1.5) or arbitrary.
fn percent_factor(v: &str) -> Option<f32> {
    match arbitrary(v) {
        Some(a) => css::amount(&a),
        None => int(v).map(|n| n / 100.0),
    }
}

/// An opacity from a percentage (`opacity-50`, `opacity-2.5`) or
/// arbitrary.
fn opacity_factor(v: &str) -> Option<f32> {
    match arbitrary(v) {
        Some(a) => css::amount(&a),
        None => num(v).map(|n| n / 100.0),
    }
}

/// A scale factor: a percentage step (`scale-95`) or arbitrary, with or
/// without the `number:` hint (`[0.97]`, `[number:0.97]`).
fn scale_factor(v: &str) -> Option<f32> {
    if let Some(a) = arbitrary(v) {
        css::amount(arbitrary_hinted(&a, "number").unwrap_or(&a))
    } else {
        int(v).map(|n| n / 100.0)
    }
}

// --- Utilities --------------------------------------------------------------

/// Parses one utility.
pub(crate) fn parse(theme: &Theme, utility: &str) -> Option<Vec<Decl>> {
    if theme.rem != REM_SIZE.0 && utility.contains('[') && utility.contains("rem") {
        let normalized = rem_lengths(utility, theme.rem);
        if normalized != utility {
            return parse(theme, &normalized);
        }
    }
    if let Some(d) = keyword(utility) {
        return Some(d);
    }
    let (neg, u) = match utility.strip_prefix('-') {
        Some(u) => (true, u),
        None => (false, utility),
    };
    // The longest matching prefix decides (`inset-x-` before `inset-`).
    // A matching one-byte prefix is always followed by `-`; longer ones
    // determine the second byte, so entries outside this bucket cannot match.
    if u.len() >= 3
        && let Some(candidates) =
            prefix_buckets().get(&prefix_key(u.as_bytes()[0], u.as_bytes()[1]))
    {
        for &(prefix, handler) in candidates {
            if neg && !NEGATIVE.contains(&prefix) {
                continue;
            }
            if let Some(value) = u.strip_prefix(prefix)
                && let Some(value) = value.strip_prefix('-')
                && !value.is_empty()
                && let Some(d) = handler(theme, value, neg)
            {
                return valid(d);
            }
        }
    }
    // Bare forms that also take a value (`shadow`, `ring`, `border`, ...).
    bare(theme, u, neg)
}

/// `decls`, unless one is a negative value of a property CSS takes none
/// for (`p-[-4px]`, `w-[-10px]`): a browser drops that declaration.
fn valid(decls: Vec<Decl>) -> Option<Vec<Decl>> {
    let negative = |v: &PropertyValue| match v {
        PropertyValue::Number(n) => n.0 < 0.0,
        PropertyValue::Points(p) => p.0 < 0.0,
        PropertyValue::OptPoints(p) => p.is_some_and(|p| p.0 < 0.0),
        PropertyValue::FontSize(p, em) => {
            p.is_some_and(|p| p.0 < 0.0) || em.is_some_and(|e| e.0 < 0.0)
        }
        PropertyValue::Dimension(d) => d.into_raw().value() < 0.0,
        PropertyValue::Lpa(d) => d.into_raw().value() < 0.0,
        PropertyValue::Lp(d) => d.into_raw().value() < 0.0,
        PropertyValue::OptLp(d) => d.is_some_and(|d| d.into_raw().value() < 0.0),
        PropertyValue::LineHeight(
            LineHeight::Points(Points(n)) | LineHeight::Multiple(n) | LineHeight::Em(n),
        ) => *n < 0.0,
        _ => false,
    };
    let invalid = decls.iter().any(|d| match d {
        Decl::Set(key, v) => {
            matches!(
                key,
                K::Width
                    | K::Height
                    | K::MinWidth
                    | K::MinHeight
                    | K::MaxWidth
                    | K::MaxHeight
                    | K::FlexBasis
                    | K::Padding
                    | K::PaddingHorizontal
                    | K::PaddingVertical
                    | K::PaddingTop
                    | K::PaddingRight
                    | K::PaddingBottom
                    | K::PaddingLeft
                    | K::PaddingStart
                    | K::PaddingEnd
                    | K::Gap
                    | K::RowGap
                    | K::ColumnGap
                    | K::BorderWidth
                    | K::BorderTopWidth
                    | K::BorderRightWidth
                    | K::BorderBottomWidth
                    | K::BorderLeftWidth
                    | K::BorderStartWidth
                    | K::BorderEndWidth
                    | K::BorderRadius
                    | K::BorderTopLeftRadius
                    | K::BorderTopRightRadius
                    | K::BorderBottomRightRadius
                    | K::BorderBottomLeftRadius
                    | K::BorderTopStartRadius
                    | K::BorderTopEndRadius
                    | K::BorderBottomEndRadius
                    | K::BorderBottomStartRadius
                    | K::OutlineWidth
                    | K::FontSize
                    | K::LineHeight
            ) && negative(v)
        }
        _ => false,
    });
    (!invalid).then_some(decls)
}

/// Normalize arbitrary CSS lengths before shared CSS parsers consume them.
/// Quoted font names and strings retain their literal contents.
fn rem_lengths(value: &str, rem: f32) -> String {
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut at = 0;
    let mut copied = 0;
    let mut quote = None;
    while at < bytes.len() {
        let ch = bytes[at];
        if ch == b'\\' {
            at = (at + 2).min(bytes.len());
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            at += 1;
            continue;
        }
        if ch == b'\'' || ch == b'"' {
            quote = Some(ch);
            at += 1;
            continue;
        }
        if ch.is_ascii_digit() || ch == b'.' {
            let start = at;
            while at < bytes.len()
                && (bytes[at].is_ascii_digit()
                    || matches!(bytes[at], b'.' | b'e' | b'E' | b'+' | b'-'))
            {
                at += 1;
            }
            if value[at..].starts_with("rem")
                && !bytes.get(at + 3).is_some_and(u8::is_ascii_alphabetic)
                && let Some(n) = css::number(&value[start..at])
            {
                out.push_str(&value[copied..start]);
                out.push_str(&format!("{}px", n * rem));
                at += 3;
                copied = at;
            }
        } else {
            at += 1;
        }
    }
    out.push_str(&value[copied..]);
    out
}

type Handler = fn(&Theme, &str, bool) -> Option<Vec<Decl>>;

type PrefixBuckets = FxHashMap<u16, Vec<(&'static str, Handler)>>;

static PREFIX_BUCKETS: OnceLock<PrefixBuckets> = OnceLock::new();

fn prefix_key(first: u8, second: u8) -> u16 {
    u16::from(first) << 8 | u16::from(second)
}

/// The prefix table by its first two significant bytes. A one-byte prefix's
/// significant second byte is the `-` after it, which parsing requires;
/// a longer prefix's is its own. Entries keep their order in [`PREFIXES`],
/// so overlapping prefixes resolve exactly as the table's linear scan did.
fn prefix_buckets() -> &'static PrefixBuckets {
    PREFIX_BUCKETS.get_or_init(|| {
        let mut buckets = PrefixBuckets::default();
        for &(prefix, handler) in PREFIXES {
            let bytes = prefix.as_bytes();
            let second = if bytes.len() == 1 { b'-' } else { bytes[1] };
            buckets
                .entry(prefix_key(bytes[0], second))
                .or_default()
                .push((prefix, handler));
        }
        buckets
    })
}

/// The prefixes Tailwind CSS has a negative form of (`-mt-2`); a leading
/// `-` on any other is no class.
static NEGATIVE: &[&str] = &[
    "mx",
    "my",
    "mt",
    "mr",
    "mb",
    "ml",
    "ms",
    "me",
    "m",
    "space-x",
    "space-y",
    "inset-s",
    "inset-e",
    "inset-x",
    "inset-y",
    "inset",
    "top",
    "right",
    "bottom",
    "left",
    "start",
    "end",
    "z",
    "col-start",
    "col-end",
    "row-start",
    "row-end",
    "col",
    "row",
    "tracking",
    "indent",
    "underline-offset",
    "outline-offset",
    "bg-linear",
    "bg-conic",
    "hue-rotate",
    "backdrop-hue-rotate",
    "translate-x",
    "translate-y",
    "translate",
    "rotate-x",
    "rotate-y",
    "rotate-z",
    "rotate",
    "scale-x",
    "scale-y",
    "scale",
    "skew-x",
    "skew-y",
    "skew",
];

use StyleKey as K;

/// `outline-<width>`: the width, solid unless a style utility says
/// otherwise wherever it is (`outline-style: var(--tw-outline-style)`).
fn outline_width(width: f32) -> Vec<Decl> {
    vec![
        setn(K::OutlineWidth, width),
        Decl::Default(
            K::OutlineStyle,
            PropertyValue::BorderStyle(crate::style::BorderStyle::Solid, false),
        ),
        Decl::CurrentColor(K::OutlineColor),
    ]
}

/// A shadow size of the theme or arbitrary layers (`shadow-xl`,
/// `shadow-[0_35px_35px_red]`), with an alpha modifier (`/20`) replacing
/// the alpha of their colors; `inset` for an inset shadow's arbitrary
/// layers.
fn shadow_layers(
    sizes: &FxHashMap<Box<str>, Vec<BoxShadow>>,
    v: &str,
    inset: bool,
) -> Option<(Vec<BoxShadow>, Option<f32>)> {
    let with_alpha = |l: BoxShadow, a: f32| BoxShadow {
        color: alpha_of(l.color, a),
        ..l
    };
    if let Some(found) = sized(sizes, v, with_alpha) {
        return Some(found);
    }
    let (base, modifier) = match v.find(']') {
        Some(end) if v.starts_with('[') => (&v[..=end], v[end + 1..].strip_prefix('/')),
        _ => return None,
    };
    let layers = css::box_shadows(&arbitrary(base)?)?
        .into_iter()
        .map(|s| BoxShadow {
            inset: inset || s.inset,
            ..s
        });
    Some(match modifier {
        Some(m) => {
            let a = alpha_modifier(m)?;
            (layers.map(|l| with_alpha(l, a)).collect(), Some(a))
        }
        None => (layers.collect(), None),
    })
}

/// A `drop-shadow()` per layer, in their order (CSS's chain: each one
/// shadows what the ones before it drew too).
fn drop_shadows(layers: &[BoxShadow]) -> Part {
    Part::DropShadows(
        layers
            .iter()
            .map(|l| Filter::DropShadow {
                offset_x: l.offset_x,
                offset_y: l.offset_y,
                blur: l.blur,
                color: l.color,
            })
            .collect(),
    )
}

fn filter(backdrop: bool, slot: u8, f: Filter) -> Decl {
    Decl::Part(Part::Filter {
        backdrop,
        slot,
        filter: Some(f),
    })
}

/// Forms without a value: `shadow`, `ring`, `border`, `rounded`, ...
fn bare(theme: &Theme, u: &str, neg: bool) -> Option<Vec<Decl>> {
    if neg {
        return None;
    }
    Some(match u {
        "shadow" => return part(Part::Shadow(Arc::from(theme.shadows.get("")?.as_slice()))),
        "inset-shadow" => {
            return part(Part::InsetShadow(Arc::from(
                theme.inset_shadows.get("")?.as_slice(),
            )));
        }
        "drop-shadow" => return part(drop_shadows(theme.drop_shadows.get("")?)),
        "ring" => return part(Part::Ring(1.0)),
        "inset-ring" => return part(Part::InsetRing(1.0)),
        "border" => border_widths(&[K::BorderWidth], 1.0),
        "border-x" => border_widths(&[K::BorderLeftWidth, K::BorderRightWidth], 1.0),
        "border-y" => border_widths(&[K::BorderTopWidth, K::BorderBottomWidth], 1.0),
        "border-t" => border_widths(&[K::BorderTopWidth], 1.0),
        "border-r" => border_widths(&[K::BorderRightWidth], 1.0),
        "border-b" => border_widths(&[K::BorderBottomWidth], 1.0),
        "border-l" => border_widths(&[K::BorderLeftWidth], 1.0),
        "border-s" => border_widths(&[K::BorderStartWidth], 1.0),
        "border-e" => border_widths(&[K::BorderEndWidth], 1.0),
        "outline" => outline_width(1.0),
        "rounded" => return radius(theme, "sm", &[K::BorderRadius]),
        "rounded-t" | "rounded-r" | "rounded-b" | "rounded-l" | "rounded-tl" | "rounded-tr"
        | "rounded-br" | "rounded-bl" | "rounded-s" | "rounded-e" | "rounded-ss" | "rounded-se"
        | "rounded-ee" | "rounded-es" => {
            return parse(theme, &format!("{u}-sm"));
        }
        "blur" => return blur(theme, "", false),
        "backdrop-blur" => return blur(theme, "", true),
        "grow" => vec![setn(K::FlexGrow, 1.0)],
        "shrink" => vec![setn(K::FlexShrink, 1.0)],
        "transition" => return keyword("transition"),
        _ => return None,
    })
}

fn signed(v: f32, neg: bool) -> f32 {
    if neg { -v } else { v }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "The normalized class value is quantized to the target property type."
)]
fn count(v: &str, neg: bool) -> Option<u16> {
    if neg {
        return None;
    }
    match arbitrary(v) {
        Some(a) => unhinted(&a).trim().parse().ok().filter(|&n| n > 0),
        None => int(v).map(|n| n as u16).filter(|&n| n > 0),
    }
}

fn line_index(v: &str, neg: bool) -> Option<taffy::GridPlacement<String>> {
    if v == "auto" {
        return (!neg).then_some(taffy::GridPlacement::Auto);
    }
    let n: i16 = match arbitrary(v) {
        Some(a) => match unhinted(&a).trim().parse() {
            Ok(n) => n,
            // A named line (`col-start-[content-start]`).
            Err(_) if !neg => return crate::style::grid::placement(unhinted(&a)),
            Err(_) => return None,
        },
        None => v
            .parse::<i16>()
            .ok()
            .filter(|n| *n > 0 && n.to_string() == v)?,
    };
    let n = if neg { n.checked_neg()? } else { n };
    // CSS has no line 0.
    (n != 0).then(|| crate::style::grid::line_number(n))
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "The normalized class value is quantized to the target property type."
)]
fn grid_template(v: &str, neg: bool) -> Option<PropertyValue> {
    if neg {
        return None;
    }
    if let Some(n) = int(v) {
        return (n > 0.0)
            .then(|| PropertyValue::grid_template(crate::style::grid::equal_tracks(n as u16)));
    }
    let a = arbitrary(v)?;
    Some(PropertyValue::grid_template(crate::style::grid::template(
        track_list(&a)?,
    )?))
}

/// `auto-cols-[…]` / `auto-rows-[…]`: an invalid value is the style's to
/// log, and sets nothing, as a browser drops the declaration.
fn auto_tracks(key: StyleKey, v: &str, neg: bool) -> Option<Vec<Decl>> {
    let a = arbitrary(v).filter(|_| !neg)?;
    Some(
        track_list(&a)
            .and_then(|a| arb(key, a))
            .into_iter()
            .collect(),
    )
}

/// An arbitrary track list without its type hint; `None` when the hint
/// makes it a bare number, which CSS has no track size for (unlike a
/// bare number without a hint, Impasto's length in points).
fn track_list(a: &str) -> Option<&str> {
    match hint(a) {
        (Some("number" | "integer"), _) => None,
        (_, a) => Some(a),
    }
}

/// An arbitrary value's type hint and the value without it (`[number:2]`
/// -> `2`), as Tailwind CSS writes the value into the declaration
/// whatever the hint.
fn hint(a: &str) -> (Option<&str>, &str) {
    match a.split_once(':') {
        Some((h, v)) if !h.is_empty() && h.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') => {
            (Some(h), v)
        }
        _ => (None, a),
    }
}

fn unhinted(a: &str) -> &str {
    hint(a).1
}

fn stop_position(v: &str) -> Option<f32> {
    if let Some(p) = v.strip_suffix('%') {
        return int(p).map(|p| p / 100.0);
    }
    let a = arbitrary(v)?;
    a.strip_suffix('%')
        .and_then(arbitrary_num)
        .map(|p| p / 100.0)
}

fn size(theme: &Theme, v: &str, key: StyleKey, width: bool) -> Option<Vec<Decl>> {
    if matches!(key, K::Width | K::Height) {
        let intrinsic = match v {
            "fit" => Some("fit-content"),
            "min" => Some("min-content"),
            "max" => Some("max-content"),
            _ => None,
        };
        if let Some(value) = intrinsic {
            return one(sets(key, value));
        }
    }
    // Window-relative: `w-screen` (`100vw`), `h-dvh`, `w-dvh`, `min-h-svh`...
    let screen = match v {
        "screen" if width => Some((1.0, 0.0)),
        "screen" => Some((0.0, 1.0)),
        "dvw" | "svw" | "lvw" => Some((1.0, 0.0)),
        "dvh" | "svh" | "lvh" => Some((0.0, 1.0)),
        _ => None,
    };
    if let Some((fw, fh)) = screen {
        return one(Decl::Screen(key, fw, fh));
    }
    if v == "none" && matches!(key, K::MaxWidth | K::MaxHeight) {
        return one(Decl::Set(key, PropertyValue::Default));
    }
    if matches!(key, K::MaxWidth | K::Width | K::MinWidth) {
        if let Some(w) = theme.containers.get(v) {
            return one(setn(key, *w));
        }
        // Tailwind's `--max-width-prose: 65ch`, of the node's font.
        if v == "prose" && key == K::MaxWidth {
            return one(Decl::Ch(key, 65.0));
        }
    }
    if let Some(value) = arbitrary(v)
        && let Some(ch) = value.strip_suffix("ch").and_then(css::number)
        && ch >= 0.0
    {
        return one(Decl::Ch(key, ch));
    }
    if matches!(key, K::Width | K::Height | K::MinWidth | K::MinHeight)
        && let Some(env) = env_value(v)
    {
        return one(arb(key, &env?)?);
    }
    let auto = matches!(key, K::Width | K::Height | K::MinWidth | K::MinHeight);
    one(set(key, length_value(theme, v, false, auto)?))
}

fn radius(theme: &Theme, v: &str, keys: &[StyleKey]) -> Option<Vec<Decl>> {
    let r = match v {
        "none" => 0.0,
        "full" => 9999.0,
        v => match theme.radius.get(v) {
            Some(r) => *r,
            None => class_length(theme, &arbitrary(v)?)?,
        },
    };
    Some(keys.iter().map(|k| setn(*k, r)).collect())
}

fn border(theme: &Theme, v: &str, widths: &[StyleKey], colors: &[StyleKey]) -> Option<Vec<Decl>> {
    if let Some(a) = current(v) {
        return Some(
            colors
                .iter()
                .map(|&key| Decl::SetCurrentColor(key, a))
                .collect(),
        );
    }
    if let Some(n) = int(v) {
        return Some(border_widths(widths, n));
    }
    if let Some(a) = arbitrary(v)
        && let Some(w) = arbitrary_hinted(&a, "length")
            .and_then(|s| class_length(theme, s))
            .or_else(|| class_length(theme, &a))
    {
        return Some(border_widths(widths, w));
    }
    if let Some(mix) = mixes_current(v) {
        return colors.iter().map(|k| arb(*k, &mix)).collect();
    }
    let c = color(theme, v)?;
    Some(colors.iter().map(|k| setc(*k, c)).collect())
}

/// Border widths, in `currentColor` unless a color utility says otherwise
/// (preflight's `border: 0 solid`, whose color is `currentColor`).
fn border_widths(keys: &[StyleKey], width: f32) -> Vec<Decl> {
    let mut out: Vec<Decl> = keys.iter().map(|k| setn(*k, width)).collect();
    out.push(Decl::CurrentColor(K::BorderColor));
    out
}

fn blur(theme: &Theme, v: &str, backdrop: bool) -> Option<Vec<Decl>> {
    let r = match v {
        "none" => 0.0,
        v => match theme.blur.get(v) {
            Some(r) => *r,
            None => class_length(theme, &arbitrary(v)?)?,
        },
    };
    one(filter(backdrop, 0, Filter::Blur(px(r))))
}

fn translate(theme: &Theme, v: &str, neg: bool) -> Option<Len> {
    let sign = if neg { -1.0 } else { 1.0 };
    if v == "full" {
        return Some(Len::Fraction(sign));
    }
    if v.contains('/') && !v.starts_with('[') {
        return Some(Len::Fraction(sign * fraction(v)?));
    }
    match length_value(theme, v, neg, false)? {
        Length::Definite(DefiniteLength::Absolute(a)) => Some(Len::Points(a.to_points(REM_SIZE).0)),
        Length::Definite(DefiniteLength::Fraction(f)) => Some(Len::Fraction(f.0)),
        Length::Auto => None,
    }
}

/// `text-*`: sizes (with an optional line height, `text-sm/6`), colors,
/// arbitrary sizes or colors.
fn text(theme: &Theme, v: &str, _neg: bool) -> Option<Vec<Decl>> {
    let (base, line) = match v.split_once('/') {
        Some((b, l)) if theme.text.contains_key(b) || b.starts_with('[') && !b.contains('#') => {
            (b, Some(l))
        }
        _ => (v, None),
    };
    let line_height = || line_height(theme, line?);
    if let Some(&(size, multiple)) = theme.text.get(base) {
        let mut out = vec![setn(K::FontSize, size)];
        match line {
            Some(_) => out.push(line_height()?),
            // `line-height: var(--tw-leading, var(--text-lg--line-height))`:
            // any `leading-*` wins, wherever it is and whatever its variant.
            None => {
                if let Some(m) = multiple {
                    out.push(Decl::Default(
                        K::LineHeight,
                        PropertyValue::LineHeight(LineHeight::Multiple(m)),
                    ));
                }
            }
        }
        return Some(out);
    }
    // A color with an opacity (`[#ff0000]/50`, `[color:rgb(0_0_255)]/25`)
    // is no size: it is read as a color below, modifier and all.
    if let Some(a) = arbitrary(base) {
        if let Some(l) = arbitrary_hinted(&a, "length").and_then(|s| class_length(theme, s)) {
            return one(setn(K::FontSize, l));
        }
        if line.is_none()
            && let Some(c) = arbitrary_hinted(&a, "color").and_then(css::color)
        {
            return one(setc(K::Color, c));
        }
        if let Some(l) = class_length(theme, &a) {
            let mut out = vec![setn(K::FontSize, l)];
            if line.is_some() {
                out.push(line_height()?);
            }
            return Some(out);
        }
    }
    one(setc(K::Color, color(theme, v)?))
}

/// A line height (`leading-*`, `text-sm/<line>`): a theme multiple
/// (`tight`), spacing steps (`6`, 24 points), or arbitrary: a number
/// without a unit, `em` or a percentage is a multiple of the font size
/// (`[1.5]`), a length is points (`[22px]`).
fn line_height(theme: &Theme, v: &str) -> Option<Decl> {
    if let Some(m) = theme.leading.get(v) {
        return Some(Decl::Set(
            K::LineHeight,
            PropertyValue::LineHeight(LineHeight::Multiple(*m)),
        ));
    }
    if let Some(a) = arbitrary(v) {
        let a = a.trim();
        if a.ends_with('%') || a.ends_with("em") && !a.ends_with("rem") {
            return arb(K::LineHeight, a);
        }
        let multiple = css::number(a);
        if let Some(m) = multiple.filter(|m| *m >= 0.0) {
            return Some(Decl::Set(
                K::LineHeight,
                PropertyValue::LineHeight(LineHeight::Multiple(m)),
            ));
        }
    }
    match length_value(theme, v, false, false)? {
        l @ Length::Definite(DefiniteLength::Absolute(_)) => Some(set(K::LineHeight, l)),
        _ => None,
    }
}

/// Tailwind's timing of `animate-*`.
fn preset(keyframes: Keyframes) -> KeyframeAnimation {
    match keyframes {
        Keyframes::Spin => KeyframeAnimation {
            keyframes,
            duration: 1000.0,
            delay: 0.0,
            easing: [0.0, 0.0, 1.0, 1.0],
            iterations: None,
            frame_rate: None,
        },
        Keyframes::Ping => KeyframeAnimation {
            keyframes,
            duration: 1000.0,
            delay: 0.0,
            easing: [0.0, 0.0, 0.2, 1.0],
            iterations: None,
            frame_rate: None,
        },
        Keyframes::Pulse => KeyframeAnimation {
            keyframes,
            duration: 2000.0,
            delay: 0.0,
            easing: [0.4, 0.0, 0.6, 1.0],
            iterations: None,
            frame_rate: None,
        },
        Keyframes::Bounce => KeyframeAnimation {
            keyframes,
            duration: 1000.0,
            delay: 0.0,
            easing: [0.8, 0.0, 1.0, 1.0],
            iterations: None,
            frame_rate: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The linear prefix scan the bucketed dispatch replaces.
    fn reference(theme: &Theme, utility: &str) -> Option<Vec<Decl>> {
        if theme.rem != REM_SIZE.0 && utility.contains('[') && utility.contains("rem") {
            let normalized = rem_lengths(utility, theme.rem);
            if normalized != utility {
                return reference(theme, &normalized);
            }
        }
        if let Some(d) = keyword(utility) {
            return Some(d);
        }
        let (neg, u) = match utility.strip_prefix('-') {
            Some(u) => (true, u),
            None => (false, utility),
        };
        for &(prefix, handler) in PREFIXES {
            if neg && !NEGATIVE.contains(&prefix) {
                continue;
            }
            if let Some(value) = u.strip_prefix(prefix)
                && let Some(value) = value.strip_prefix('-')
                && !value.is_empty()
                && let Some(d) = handler(theme, value, neg)
            {
                return valid(d);
            }
        }
        bare(theme, u, neg)
    }

    #[test]
    fn bucketed_prefixes_match_the_linear_scan() {
        let theme = Theme::default();
        let mut cases = Vec::new();
        for &(prefix, _) in PREFIXES {
            cases.push(prefix.to_string());
            for value in ["4", "[4px]", "red-500", "x"] {
                cases.push(format!("{prefix}-{value}"));
                cases.push(format!("-{prefix}-{value}"));
            }
        }
        cases.extend(
            [
                "inset-x-4",
                "inset-ring-2",
                "border-x-2",
                "border-x-red-500",
                "rounded-tl-lg",
                "outline-offset-2",
                "ring-offset-2",
                "bg-linear-45",
                "text-shadow-md",
                "row-span-2",
                "col-start-2",
                "scale-x-50",
                "translate-x-4",
            ]
            .into_iter()
            .map(str::to_string),
        );
        for utility in cases {
            assert_eq!(
                parse(&theme, &utility),
                reference(&theme, &utility),
                "{utility}"
            );
        }
    }
}

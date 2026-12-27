//! CSS value syntax shared by style strings and Tailwind classes: colors
//! (hex, `rgb()`, `hsl()`, `oklch()`, `oklab()`, named, and `color-mix()`
//! of any of them in `srgb`, `srgb-linear`, `xyz`, `oklab`, `oklch` or
//! `hsl`, as CSS Color 5 mixes), lengths, angles,
//! and the lists of `box-shadow`, `filter` and gradients. Lengths are
//! points: `px` and bare numbers are points, `rem` is 16 points.

use std::borrow::Cow;

use crate::style::style::Color;
use crate::style::{
    effects::{BoxShadow, ColorStop, Filter, Gradient, GradientKind, GradientSize},
    geometry::{DefiniteLength, Percentage, deg, percentage, px},
    style::ObjectPosition,
};

/// Points per `rem` in style strings.
pub(crate) const REM: f32 = 16.0;

/// Splits `s` at `sep` outside parentheses and brackets.
pub(crate) fn split_top(s: &str, sep: char) -> Vec<&str> {
    top_parts(s, sep).collect()
}

fn top_parts(s: &str, sep: char) -> impl Iterator<Item = &str> {
    let mut chars = s.char_indices();
    let mut start = Some(0);
    std::iter::from_fn(move || {
        let from = start.take()?;
        let mut depth = 0i32;
        for (i, c) in chars.by_ref() {
            match c {
                '(' | '[' => depth += 1,
                ')' | ']' => depth -= 1,
                c if c == sep && depth == 0 => {
                    start = Some(i + c.len_utf8());
                    return Some(s[from..i].trim());
                }
                _ => {}
            }
        }
        Some(s[from..].trim())
    })
}

/// The whitespace-separated words of `s`, keeping functions (`rgb(0 0 0)`)
/// whole.
pub(crate) fn words(s: &str) -> Vec<&str> {
    top_words(s).collect()
}

fn top_words(s: &str) -> impl Iterator<Item = &str> {
    let mut chars = s.char_indices();
    let mut depth = 0i32;
    std::iter::from_fn(move || {
        let mut start = None;
        for (i, c) in chars.by_ref() {
            match c {
                '(' | '[' => {
                    depth += 1;
                    start.get_or_insert(i);
                }
                ')' | ']' => depth -= 1,
                c if c.is_whitespace() && depth == 0 => {
                    if let Some(from) = start {
                        return Some(&s[from..i]);
                    }
                }
                _ => {
                    start.get_or_insert(i);
                }
            }
        }
        start.map(|from| &s[from..])
    })
}

/// A number, with an optional `%` (as a fraction when `percent` is set).
pub(crate) fn number(s: &str) -> Option<f32> {
    s.trim().parse::<f32>().ok().filter(|n| n.is_finite())
}

pub(crate) fn cubic_bezier(s: &str) -> Option<[f32; 4]> {
    let args = s.strip_prefix("cubic-bezier(")?.strip_suffix(')')?;
    let values: Option<Vec<f32>> = args.split(',').map(number).collect();
    let points: [f32; 4] = values?.try_into().ok()?;
    valid_cubic_bezier(points).then_some(points)
}

pub(crate) fn valid_cubic_bezier(points: [f32; 4]) -> bool {
    let unit = 0.0..=1.0;
    unit.contains(&points[0]) && unit.contains(&points[2]) && points.iter().all(|n| n.is_finite())
}

/// A length in points: `4`, `4px`, `0.5rem`, `1pt` (CSS's point, 4/3 of
/// a pixel).
pub(crate) fn length(s: &str) -> Option<f32> {
    let s = s.trim();
    if let Some(n) = s.strip_suffix("px") {
        return number(n);
    }
    if let Some(n) = s.strip_suffix("pt") {
        return number(n).map(|n| n * (4.0 / 3.0)).filter(|n| n.is_finite());
    }
    if let Some(n) = s.strip_suffix("rem") {
        return number(n).map(|n| n * REM).filter(|n| n.is_finite());
    }
    number(s)
}

/// A length (in points) or a percentage (a fraction).
pub(crate) fn length_or_percent(s: &str) -> Option<DefiniteLength> {
    match s.trim().strip_suffix('%') {
        Some(p) => number(p).map(|p| percentage(p / 100.0).into()),
        None => length(s).map(|l| px(l).into()),
    }
}

/// An angle in degrees: `45deg`, `0.5turn`, `1rad`, `100grad`, `0`.
pub(crate) fn angle(s: &str) -> Option<f32> {
    let s = s.trim();
    if let Some(n) = s.strip_suffix("deg") {
        return number(n);
    }
    if let Some(n) = s.strip_suffix("grad") {
        return number(n).map(|n| n * 0.9);
    }
    if let Some(n) = s.strip_suffix("rad") {
        return number(n).map(f32::to_degrees);
    }
    if let Some(n) = s.strip_suffix("turn") {
        return number(n).map(|n| n * 360.0);
    }
    number(s).filter(|&n| n == 0.0)
}

/// A number or a percentage, as a factor: `1.2`, `120%`.
pub(crate) fn amount(s: &str) -> Option<f32> {
    match s.trim().strip_suffix('%') {
        Some(p) => number(p).map(|p| p / 100.0),
        None => number(s),
    }
}

// --- Flex -----------------------------------------------------------------

/// CSS's `flex` shorthand, `none | <grow> <shrink>? || <basis>` and the
/// keywords: its grow and shrink factors and its basis as written (`None`:
/// 0, which a shorthand without one sets). Factors are unitless numbers of
/// at least 0; a unitless 0 is a factor unless two came before it.
pub(crate) fn flex(s: &str) -> Option<(f32, f32, Option<&str>)> {
    let factor = |w: &str| number(w).filter(|n| *n >= 0.0);
    let w = words(s);
    Some(match w.as_slice() {
        ["none"] => (0.0, 0.0, Some("auto")),
        ["auto"] => (1.0, 1.0, Some("auto")),
        ["initial"] => (0.0, 1.0, Some("auto")),
        [a] => match factor(a) {
            Some(g) => (g, 1.0, None),
            None => (1.0, 1.0, Some(basis(a)?)),
        },
        [a, b] => match (factor(a), factor(b)) {
            (Some(g), Some(sh)) => (g, sh, None),
            (Some(g), None) => (g, 1.0, Some(basis(b)?)),
            (None, Some(g)) => (g, 1.0, Some(basis(a)?)),
            (None, None) => return None,
        },
        [a, b, c] => match (factor(a), factor(b), factor(c)) {
            // After two factors, a unitless 0 is the basis.
            (Some(g), Some(sh), Some(0.0)) => (g, sh, None),
            (Some(g), Some(sh), _) => (g, sh, Some(basis(c)?)),
            (None, Some(g), Some(sh)) => (g, sh, Some(basis(a)?)),
            _ => return None,
        },
        _ => return None,
    })
}

/// A `flex` word that can only be its basis: not a number (a unitless
/// one is a factor) and not a negative length.
fn basis(w: &str) -> Option<&str> {
    (number(w).is_none() && !w.starts_with('-')).then_some(w)
}

mod clip_filter;
mod color;
mod gradient;
#[cfg(test)]
mod tests;

pub(crate) use clip_filter::{clip_shape, filter_list, filters, object_position};
use color::{ColorPair, HueMethod, MixSpace, ParsedColor, from_mix_space, mix_method};
pub(crate) use color::{color, is_current_color, mentions_current_color, with_current_color};
use gradient::shadow_layer;
pub use gradient::{Interpolation, interpolate_stops};
pub(crate) use gradient::{
    box_shadows, gradient, gradients, is_legacy_color, shadow_layers, text_shadows,
};

/// Parses a CSS color into packed sRGB.
pub fn parse_color(value: &str) -> Option<Color> {
    color(value)
}

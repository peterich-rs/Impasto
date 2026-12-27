//! CSS color syntax (`currentColor`, hex, rgb, hsl, oklab/oklch, and `color-mix`).

use super::*;

// --- Colors ---------------------------------------------------------------

/// Whether `s` is CSS's `currentColor` keyword (ASCII case insensitive, as
/// CSS keywords are).
pub(crate) fn is_current_color(s: &str) -> bool {
    s.trim().eq_ignore_ascii_case("currentcolor")
}

/// The spans of `s` that are the word `currentColor` (in any case), not
/// part of a longer name.
pub(super) fn current_color_spans(s: &str) -> impl Iterator<Item = usize> + '_ {
    const WORD: &[u8] = b"currentcolor";
    let bytes = s.as_bytes();
    let name = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    (0..bytes.len().saturating_sub(WORD.len() - 1)).filter(move |&i| {
        bytes[i..i + WORD.len()].eq_ignore_ascii_case(WORD)
            && (i == 0 || !name(bytes[i - 1]))
            && bytes.get(i + WORD.len()).is_none_or(|&b| !name(b))
    })
}

/// Whether the value `s` writes `currentColor` somewhere in it (a
/// gradient's stop, a `color-mix()`, a shadow's color).
pub(crate) fn mentions_current_color(s: &str) -> bool {
    current_color_spans(s).next().is_some()
}

/// `s` with every `currentColor` in it written as `color`, to parse once
/// the color is known.
pub(crate) fn with_current_color(s: &str, color: Color) -> String {
    let hex = format!("#{:08x}", color.0);
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    for i in current_color_spans(s) {
        out.push_str(&s[at..i]);
        out.push_str(&hex);
        at = i + "currentcolor".len();
    }
    out.push_str(&s[at..]);
    out
}

#[derive(Clone, Copy)]
pub(super) struct ParsedColor {
    color: Color,
    oklch_missing_hue: Option<(f32, f32, f32)>,
}

impl ParsedColor {
    pub(super) const fn solid(color: Color) -> Self {
        Self {
            color,
            oklch_missing_hue: None,
        }
    }
}

/// Parses a CSS color.
pub(crate) fn color(s: &str) -> Option<Color> {
    color_with_depth(s, 32).map(|parsed| parsed.color)
}

pub(super) fn color_with_depth(s: &str, remaining_mixes: u8) -> Option<ParsedColor> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex(hex.as_bytes()).map(ParsedColor::solid);
    }
    if let Some(open) = s.find('(') {
        let name = s[..open].trim().to_ascii_lowercase();
        let args = s[open + 1..].strip_suffix(')')?;
        return match name.as_str() {
            "rgb" | "rgba" => rgb(args).map(ParsedColor::solid),
            "hsl" | "hsla" => hsl(args).map(ParsedColor::solid),
            "oklch" => oklab(args, true),
            "oklab" => oklab(args, false),
            "color-mix" => color_mix(args, remaining_mixes.checked_sub(1)?).map(ParsedColor::solid),
            _ => None,
        };
    }
    let lower;
    let name = if s.bytes().any(|b| b.is_ascii_uppercase()) {
        lower = s.to_ascii_lowercase();
        lower.as_str()
    } else {
        s
    };
    if name == "transparent" {
        return Some(ParsedColor::solid(Color::TRANSPARENT));
    }
    crate::style::css_named::NAMED
        .binary_search_by(|(n, _)| (*n).cmp(name))
        .ok()
        .map(|i| ParsedColor::solid(Color(crate::style::css_named::NAMED[i].1)))
}

#[inline]
pub(super) fn hex_digit(b: u8) -> Option<u32> {
    match b {
        b'0'..=b'9' => Some((b - b'0') as u32),
        b'a'..=b'f' => Some((b - b'a' + 10) as u32),
        b'A'..=b'F' => Some((b - b'A' + 10) as u32),
        _ => None,
    }
}

pub(super) fn parse_hex(hex: &[u8]) -> Option<Color> {
    let mut v = 0u32;
    for &b in hex {
        v = v << 4 | hex_digit(b)?;
    }
    Some(match hex.len() {
        3 | 4 => {
            // Expand each nibble: 0xabc -> 0xaabbcc.
            let (rgb, a) = if hex.len() == 3 {
                (v, 0xf)
            } else {
                (v >> 4, v & 0xf)
            };
            let r = (rgb >> 8) & 0xf;
            let g = (rgb >> 4) & 0xf;
            let b = rgb & 0xf;
            Color((r * 0x11) << 24 | (g * 0x11) << 16 | (b * 0x11) << 8 | (a * 0x11))
        }
        6 => Color(v << 8 | 0xff),
        8 => Color(v),
        _ => return None,
    })
}

/// The channels of a color function, either legacy (`1, 2, 3, 0.5`) or
/// modern (`1 2 3 / 50%`), and the alpha (1 when absent).
pub(super) fn channels(args: &str) -> Option<([&str; 3], f32)> {
    let (main, alpha) = match args.split_once('/') {
        Some((m, a)) => (m, Some(a.trim())),
        None => (args, None),
    };
    let legacy = main.contains(',');
    let parts: Vec<&str> = if legacy {
        main.split(',').map(str::trim).collect()
    } else {
        main.split_whitespace().collect()
    };
    let (c, alpha) = match (parts.as_slice(), alpha) {
        ([a, b, c], alpha) => ([*a, *b, *c], alpha),
        ([a, b, c, d], None) => ([*a, *b, *c], Some(*d)),
        _ => return None,
    };
    let alpha = match alpha {
        Some("none") if !legacy => 0.0,
        Some(a) => amount(a)?.clamp(0.0, 1.0),
        None => 1.0,
    };
    Some((c, alpha))
}

pub(super) fn rgb(args: &str) -> Option<Color> {
    let (c, a) = channels(args)?;
    let channel = |s: &str| -> Option<f32> {
        match s.strip_suffix('%') {
            Some(p) => number(p).map(|p| p / 100.0),
            None => number(s).map(|n| n / 255.0),
        }
    };
    Some(from_unit(channel(c[0])?, channel(c[1])?, channel(c[2])?, a))
}

pub(super) fn hsl(args: &str) -> Option<Color> {
    let (c, a) = channels(args)?;
    let h = angle(c[0]).or_else(|| number(c[0]))?.rem_euclid(360.0);
    let pct = |s: &str| -> Option<f32> {
        number(s.strip_suffix('%').unwrap_or(s)).map(|v| (v / 100.0).clamp(0.0, 1.0))
    };
    let (s, l) = (pct(c[1])?, pct(c[2])?);
    let (r, g, b) = crate::style::color::hsl_to_rgb(h, s, l);
    Some(from_unit(r, g, b, a))
}

/// `oklch(L C H)` (`polar`) or `oklab(L a b)`, to sRGB with clamped
/// channels.
pub(super) fn oklab(args: &str, polar: bool) -> Option<ParsedColor> {
    let (c, alpha) = channels(args)?;
    let l = if c[0] == "none" {
        0.0
    } else if let Some(p) = c[0].strip_suffix('%') {
        number(p)? / 100.0
    } else {
        number(c[0])?
    };
    let mut oklch_missing_hue = None;
    let (a, b) = if polar {
        let chroma = if c[1] == "none" {
            0.0
        } else if let Some(p) = c[1].strip_suffix('%') {
            number(p)? / 100.0 * 0.4
        } else {
            number(c[1])?
        };
        let missing_hue = c[2] == "none";
        if missing_hue {
            oklch_missing_hue = Some((l, chroma, alpha));
        }
        let h = if missing_hue {
            0.0
        } else {
            angle(c[2]).or_else(|| number(c[2]))?
        }
        .to_radians();
        (chroma * h.cos(), chroma * h.sin())
    } else {
        let axis = |s: &str| -> Option<f32> {
            if s == "none" {
                return Some(0.0);
            }
            match s.strip_suffix('%') {
                Some(p) => number(p).map(|p| p / 100.0 * 0.4),
                None => number(s),
            }
        };
        (axis(c[1])?, axis(c[2])?)
    };
    Some(ParsedColor {
        color: oklab_to_color(l, a, b, alpha),
        oklch_missing_hue,
    })
}

/// OKLab to sRGB (Björn Ottosson's matrices).
pub(crate) fn oklab_to_color(l: f32, a: f32, b: f32, alpha: f32) -> Color {
    let (r, g, b) = crate::style::color::oklab_to_rgb(l, a, b);
    from_unit(r, g, b, alpha)
}

pub(super) fn from_unit(r: f32, g: f32, b: f32, a: f32) -> Color {
    use crate::style::color::byte;
    Color::rgba(byte(r), byte(g), byte(b), byte(a))
}

/// The color space `color-mix()` interpolates in.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum MixSpace {
    Srgb,
    /// Also `xyz`, `xyz-d65` and `xyz-d50`: they are linear transforms of
    /// linear sRGB, and a linear transform commutes with the (premultiplied)
    /// interpolation, so mixing in them gives the same color.
    SrgbLinear,
    Oklab,
    Oklch,
    Hsl,
}

/// How `color-mix()` interpolates a hue (CSS Color 4 "hue-interpolation").
#[derive(Clone, Copy, PartialEq)]
pub(super) enum HueMethod {
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

/// A chroma (OKLCh) or saturation (HSL) below which the hue is powerless:
/// colors arrive packed to 8 bits, so a grey's chroma is float noise, not 0.
pub(super) const ACHROMATIC: f32 = 1e-4;

/// `color-mix(in <space> [<hue-method> hue]?, <color> <pct>?, <color>
/// <pct>?)`, as CSS Color 5 defines it: percentages normalized (both
/// omitted 50 / 50, one omitted the rest of 100%, a sum other than 100%
/// scaled to it and a sum below 100% kept as an alpha factor), channels
/// interpolated with premultiplied alpha, a powerless hue taking the other
/// color's.
pub(super) fn color_mix(args: &str, remaining_mixes: u8) -> Option<Color> {
    let [method, first, second] = split_top(args, ',')[..] else {
        return None;
    };
    let (space, hue) = mix_method(method)?;
    let (c1, p1) = mix_color(first, remaining_mixes)?;
    let (c2, p2) = mix_color(second, remaining_mixes)?;
    let (p1, p2) = match (p1, p2) {
        (None, None) => (0.5, 0.5),
        (Some(p1), None) => (p1, 1.0 - p1),
        (None, Some(p2)) => (1.0 - p2, p2),
        (Some(p1), Some(p2)) => (p1, p2),
    };
    let sum = p1 + p2;
    if sum <= 0.0 {
        return None;
    }
    let w1 = p1 / sum;
    let (out, alpha) = mix_coords(c1, c2, w1, space, hue);
    // A sum below 100% leaves the rest transparent.
    let alpha = alpha * sum.min(1.0);
    Some(from_mix_space(out, alpha, space))
}

/// `c1` and `c2` mixed in `space`, `w1` of `c1`: the coordinates and the
/// alpha, channels interpolated with premultiplied alpha, a powerless
/// hue taking the other color's.
pub(super) fn mix_coords(
    c1: ParsedColor,
    c2: ParsedColor,
    w1: f32,
    space: MixSpace,
    hue: Option<HueMethod>,
) -> ([f32; 3], f32) {
    ColorPair::new(c1, c2, space, hue).mix(w1)
}

pub(super) struct ColorPair {
    first: [f32; 3],
    second: [f32; 3],
    alpha_first: f32,
    alpha_second: f32,
    hue_axis: Option<usize>,
}

impl ColorPair {
    pub(super) fn new(
        c1: ParsedColor,
        c2: ParsedColor,
        space: MixSpace,
        hue: Option<HueMethod>,
    ) -> Self {
        let resolve = |parsed: ParsedColor| match (space, parsed.oklch_missing_hue) {
            (MixSpace::Oklch, Some((l, c, a))) => ([l, c, 0.0], a, true),
            _ => to_mix_space(parsed.color, space),
        };
        let (mut first, alpha_first, missing_first) = resolve(c1);
        let (mut second, alpha_second, missing_second) = resolve(c2);
        let hue_axis = match space {
            MixSpace::Oklch => Some(2),
            MixSpace::Hsl => Some(0),
            _ => None,
        };
        if let Some(axis) = hue_axis {
            // An achromatic stop takes the other stop's hue.
            match (missing_first, missing_second) {
                (true, false) => first[axis] = second[axis],
                (false, true) => second[axis] = first[axis],
                _ => {}
            }
            (first[axis], second[axis]) =
                fix_hues(first[axis], second[axis], hue.unwrap_or(HueMethod::Shorter));
        }
        Self {
            first,
            second,
            alpha_first,
            alpha_second,
            hue_axis,
        }
    }

    pub(super) fn mix(&self, first_weight: f32) -> ([f32; 3], f32) {
        let second_weight = 1.0 - first_weight;
        let alpha = self.alpha_first * first_weight + self.alpha_second * second_weight;
        let out = std::array::from_fn(|i| {
            let first = self.first[i];
            let second = self.second[i];
            if self.hue_axis == Some(i) {
                (first * first_weight + second * second_weight).rem_euclid(360.0)
            } else if alpha > 0.0 {
                (first * self.alpha_first * first_weight
                    + second * self.alpha_second * second_weight)
                    / alpha
            } else {
                first * first_weight + second * second_weight
            }
        });
        (out, alpha)
    }
}

/// `in <space> [<hue-method> hue]?`; a hue method only for polar spaces.
pub(super) fn mix_method(s: &str) -> Option<(MixSpace, Option<HueMethod>)> {
    let lower = s.to_ascii_lowercase();
    let w: Vec<&str> = lower.split_whitespace().collect();
    let (space, rest) = match w.as_slice() {
        ["in", space, rest @ ..] => (*space, rest),
        _ => return None,
    };
    let space = match space {
        "srgb" => MixSpace::Srgb,
        "srgb-linear" | "xyz" | "xyz-d65" | "xyz-d50" => MixSpace::SrgbLinear,
        "oklab" => MixSpace::Oklab,
        "oklch" => MixSpace::Oklch,
        "hsl" => MixSpace::Hsl,
        _ => return None,
    };
    let hue = match rest {
        [] => None,
        [method, "hue"] if matches!(space, MixSpace::Oklch | MixSpace::Hsl) => {
            Some(match *method {
                "shorter" => HueMethod::Shorter,
                "longer" => HueMethod::Longer,
                "increasing" => HueMethod::Increasing,
                "decreasing" => HueMethod::Decreasing,
                _ => return None,
            })
        }
        _ => return None,
    };
    Some((space, hue))
}

/// `<color> <percentage>?` in either order; the percentage as a fraction,
/// only within `0%..=100%`.
pub(super) fn mix_color(s: &str, remaining_mixes: u8) -> Option<(ParsedColor, Option<f32>)> {
    let percent = |w: &str| -> Option<f32> {
        let p = number(w.strip_suffix('%')?)?;
        (0.0..=100.0).contains(&p).then_some(p / 100.0)
    };
    match words(s).as_slice() {
        [c] => Some((color_with_depth(c, remaining_mixes)?, None)),
        [a, b] if a.ends_with('%') => {
            Some((color_with_depth(b, remaining_mixes)?, Some(percent(a)?)))
        }
        [a, b] => Some((color_with_depth(a, remaining_mixes)?, Some(percent(b)?))),
        _ => None,
    }
}

/// A color's coordinates in `space` (the hue in degrees), its alpha, and
/// whether its hue is powerless (missing, in CSS's terms).
pub(super) fn to_mix_space(c: Color, space: MixSpace) -> ([f32; 3], f32, bool) {
    use crate::style::color::{Rgba, rgb_to_oklab, srgb_to_linear};
    let rgba = Rgba::from(c);
    let v = match space {
        MixSpace::Srgb => [rgba.r, rgba.g, rgba.b],
        MixSpace::SrgbLinear => [
            srgb_to_linear(rgba.r),
            srgb_to_linear(rgba.g),
            srgb_to_linear(rgba.b),
        ],
        MixSpace::Oklab | MixSpace::Oklch => {
            let (l, a, b) = rgb_to_oklab(rgba);
            if space == MixSpace::Oklab {
                [l, a, b]
            } else {
                let chroma = a.hypot(b);
                let hue = b.atan2(a).to_degrees().rem_euclid(360.0);
                return ([l, chroma, hue], rgba.a, chroma < ACHROMATIC);
            }
        }
        MixSpace::Hsl => {
            let hsla = rgba.to_hsla();
            return (
                [hsla.h * 360.0, hsla.s, hsla.l],
                rgba.a,
                hsla.s < ACHROMATIC,
            );
        }
    };
    (v, rgba.a, false)
}

/// The mixed coordinates back to a packed sRGB color, channels clamped.
pub(super) fn from_mix_space(v: [f32; 3], alpha: f32, space: MixSpace) -> Color {
    use crate::style::color::linear_to_srgb;
    match space {
        MixSpace::Srgb => from_unit(v[0], v[1], v[2], alpha),
        MixSpace::SrgbLinear => from_unit(
            linear_to_srgb(v[0]),
            linear_to_srgb(v[1]),
            linear_to_srgb(v[2]),
            alpha,
        ),
        MixSpace::Oklab => oklab_to_color(v[0], v[1], v[2], alpha),
        MixSpace::Oklch => {
            let h = v[2].to_radians();
            oklab_to_color(v[0], v[1] * h.cos(), v[1] * h.sin(), alpha)
        }
        MixSpace::Hsl => {
            let (r, g, b) = crate::style::color::hsl_to_rgb(v[0], v[1], v[2]);
            from_unit(r, g, b, alpha)
        }
    }
}

/// Two hues (degrees in `0..360`) adjusted so a straight interpolation
/// between them goes the way `method` asks (CSS Color 4 "hue-interpolation").
pub(super) fn fix_hues(mut h1: f32, mut h2: f32, method: HueMethod) -> (f32, f32) {
    let d = h2 - h1;
    match method {
        HueMethod::Shorter if d > 180.0 => h1 += 360.0,
        HueMethod::Shorter if d < -180.0 => h2 += 360.0,
        HueMethod::Longer if 0.0 < d && d < 180.0 => h1 += 360.0,
        HueMethod::Longer if -180.0 < d && d <= 0.0 => h2 += 360.0,
        HueMethod::Increasing if h2 < h1 => h2 += 360.0,
        HueMethod::Decreasing if h1 < h2 => h1 += 360.0,
        _ => {}
    }
    (h1, h2)
}

impl Color {
    /// The color with its alpha multiplied by `factor`.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "CSS converts the parsed value to rounded, bounded color channels or direction signs."
    )]
    pub fn with_alpha(self, factor: f32) -> Color {
        let a = ((self.0 & 0xff) as f32 * factor.clamp(0.0, 1.0)).round() as u32;
        Color(self.0 & 0xffff_ff00 | a)
    }
}

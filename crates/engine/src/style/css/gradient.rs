//! CSS shadows, linear/radial/conic gradients, color-stop interpolation, and positions.

use super::*;

// --- Shadows, gradients, filters --------------------------------------------

/// A `box-shadow` list (`none` is empty).
pub(crate) fn box_shadows(s: &str) -> Option<Vec<BoxShadow>> {
    Some(shadow_layers(s)?.into_iter().map(|(l, _)| l).collect())
}

/// A shadow list's layers, each with whether it names its color (else it
/// is black here, CSS's `currentColor` for a style to fill in).
pub(crate) fn shadow_layers(s: &str) -> Option<Vec<(BoxShadow, bool)>> {
    let s = s.trim();
    if s.is_empty() || s == "none" {
        return Some(Vec::new());
    }
    split_top(s, ',')
        .into_iter()
        .map(|layer| shadow_layer(layer, true))
        .collect()
}

/// A `text-shadow` list (`none` is empty): offsets, blur and color.
pub(crate) fn text_shadows(s: &str) -> Option<Vec<(crate::style::style::TextShadow, bool)>> {
    shadow_layers(s)?
        .into_iter()
        .map(|(l, colored)| {
            (!l.inset && l.spread.0 == 0.0).then_some((
                crate::style::style::TextShadow {
                    color: l.color,
                    offset_x: l.offset_x,
                    offset_y: l.offset_y,
                    radius: l.blur,
                },
                colored,
            ))
        })
        .collect()
}

/// One shadow, `[inset] <x> <y> [<blur> [<spread>]] [<color>]` (words in
/// any order around the lengths), and whether it names its color.
pub(super) fn shadow_layer(s: &str, box_shadow: bool) -> Option<(BoxShadow, bool)> {
    let mut shadow = BoxShadow {
        color: Color(0x0000_00ff),
        ..BoxShadow::default()
    };
    let mut lengths = Vec::with_capacity(4);
    let mut color_seen = false;
    for word in words(s) {
        if word == "inset" && box_shadow && !shadow.inset {
            shadow.inset = true;
        } else if let Some(l) = length(word) {
            lengths.push(l);
        } else if !color_seen && let Some(c) = color(word) {
            shadow.color = c;
            color_seen = true;
        } else {
            return None;
        }
    }
    match lengths.as_slice() {
        [x, y] => (shadow.offset_x, shadow.offset_y) = (px(*x), px(*y)),
        [x, y, blur] => {
            (shadow.offset_x, shadow.offset_y, shadow.blur) = (px(*x), px(*y), px(blur.max(0.0)))
        }
        [x, y, blur, spread] if box_shadow => {
            (shadow.offset_x, shadow.offset_y, shadow.blur, shadow.spread) =
                (px(*x), px(*y), px(blur.max(0.0)), px(*spread))
        }
        _ => return None,
    }
    Some((shadow, color_seen))
}

/// A `background-image` list of gradients (`none` is empty).
pub(crate) fn gradients(s: &str) -> Option<Vec<Gradient>> {
    let s = s.trim();
    if s.is_empty() || s == "none" {
        return Some(Vec::new());
    }
    top_parts(s, ',').map(gradient).collect()
}

/// `linear-gradient(...)`, `radial-gradient(...)`, `conic-gradient(...)`
/// (and their `repeating-` forms).
pub(crate) fn gradient(s: &str) -> Option<Gradient> {
    let s = s.trim();
    let open = s.find('(')?;
    let name = s[..open].trim();
    let args = s[open + 1..].strip_suffix(')')?;
    let (repeating, base) = match name.strip_prefix("repeating-") {
        Some(b) => (true, b),
        None => (false, name),
    };
    let mut parts = top_parts(args, ',').peekable();
    let mut kind = match base {
        "linear-gradient" => GradientKind::Linear { angle: deg(180.0) },
        "radial-gradient" => GradientKind::Radial {
            circle: false,
            size: GradientSize::FarthestCorner,
            x: percentage(0.5),
            y: percentage(0.5),
        },
        "conic-gradient" => GradientKind::Conic {
            from: deg(0.0),
            x: percentage(0.5),
            y: percentage(0.5),
        },
        _ => return None,
    };
    // The first argument configures the gradient when it is not a stop:
    // its geometry and how its colors mix (`in oklab`).
    let mut interpolation = Interpolation::SRGB;
    let mut explicit = false;
    if let Some(first) = parts.peek() {
        let first = first.trim();
        // `to right in oklab` or `in oklab to right`: CSS takes both orders.
        let (geometry, method) = match interpolation_at(first) {
            Some(i) => {
                let end = method_end(&first[i..]) + i;
                let before = first[..i].trim_end();
                let after = first[end..].trim_start();
                let geometry = match (before.is_empty(), after.is_empty()) {
                    (true, _) => Cow::Borrowed(after),
                    (_, true) => Cow::Borrowed(before),
                    _ => Cow::Owned(format!("{before} {after}")),
                };
                (geometry, Some(&first[i..end]))
            }
            None => (Cow::Borrowed(first), None),
        };
        if let Some(method) = method {
            let (space, hue) = mix_method(method)?;
            interpolation = Interpolation { space, hue };
            explicit = true;
        }
        let configured = configure(&mut kind, geometry.trim());
        if method.is_some() && !configured {
            return None;
        }
        if configured {
            parts.next();
        }
    }
    let conic = matches!(kind, GradientKind::Conic { .. });
    let mut stops = Vec::with_capacity(4);
    let mut modern = false;
    for part in parts {
        let mut words = top_words(part);
        let c = words.next()?;
        let color = color(c)?;
        modern |= !is_legacy_color(c);
        let position = words.next().map(|p| stop_position(p, conic));
        stops.push(ColorStop {
            color,
            position: match position {
                Some(position) => Some(position?),
                None => None,
            },
        });
        // Two positions form a solid band.
        if let Some(p) = words.next() {
            stops.push(ColorStop {
                color,
                position: Some(stop_position(p, conic)?),
            });
        }
        if words.next().is_some() {
            return None;
        }
    }
    if stops.is_empty() {
        return None;
    }
    if stops.len() == 1 {
        let only = stops[0];
        stops.push(only);
    }
    // Without a method, CSS mixes in Oklab unless every color is a legacy
    // sRGB one.
    if !explicit && modern {
        interpolation = Interpolation::OKLAB;
    }
    Some(Gradient {
        kind,
        stops: interpolate_stops(stops, interpolation),
        repeating,
    })
}

/// Whether the CSS color `s` is a legacy sRGB color (hex, `rgb()`,
/// `hsl()`, `hwb()`, a name), which CSS mixes in sRGB where no
/// interpolation method is given, and in Oklab otherwise.
pub(crate) fn is_legacy_color(s: &str) -> bool {
    let s = s.trim().as_bytes();
    !["oklch(", "oklab(", "lab(", "lch(", "color(", "color-mix("]
        .iter()
        .any(|p| {
            s.get(..p.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(p.as_bytes()))
        })
}

/// Where `arg` (a gradient's first argument) says `in <space>`, outside
/// parentheses (keywords in any case, as CSS's).
pub(super) fn interpolation_at(arg: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in arg.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ if depth == 0
                && arg.as_bytes()[i..]
                    .get(..2)
                    .is_some_and(|b| b.eq_ignore_ascii_case(b"in"))
                && arg[i + 2..].starts_with(char::is_whitespace)
                && (i == 0 || arg[..i].ends_with(char::is_whitespace)) =>
            {
                return Some(i);
            }
            _ => {}
        }
    }
    None
}

/// The length of the `<color-interpolation-method>` `s` starts with: `in`,
/// the space, and `<method> hue` when it follows.
pub(super) fn method_end(s: &str) -> usize {
    let mut words = s.split_whitespace();
    let _intro = words.next();
    let Some(space) = words.next() else {
        return s.len();
    };
    let hue_method = words.next().is_some_and(|word| {
        ["shorter", "longer", "increasing", "decreasing"]
            .iter()
            .any(|method| word.eq_ignore_ascii_case(method))
    });
    let end = if hue_method {
        words
            .next()
            .filter(|word| word.eq_ignore_ascii_case("hue"))
            .unwrap_or(space)
    } else {
        space
    };
    end.as_ptr().addr() + end.len() - s.as_ptr().addr()
}

/// How a gradient's colors mix between its stops (CSS's
/// `<color-interpolation-method>`).
#[derive(Clone, Copy, PartialEq)]
pub struct Interpolation {
    space: MixSpace,
    hue: Option<HueMethod>,
}

impl Interpolation {
    /// In sRGB, what the platforms draw: CSS's for legacy colors.
    pub(crate) const SRGB: Interpolation = Interpolation {
        space: MixSpace::Srgb,
        hue: None,
    };
    /// In Oklab, Tailwind's for every gradient utility (`in oklab`).
    pub(crate) const OKLAB: Interpolation = Interpolation {
        space: MixSpace::Oklab,
        hue: None,
    };
}

/// `stops` mixed in `method`, as the platforms draw: they interpolate in
/// sRGB, so between each two stops placed in the same unit (two fractions
/// of the line, two lengths; unplaced ones are spread as CSS spreads them
/// first, when every placed one is a fraction) stops sampled in `method`
/// are inserted where the sRGB segments would leave the curve by more than
/// about one 8-bit step, at most 32 segments per pair.
pub fn interpolate_stops(mut stops: Vec<ColorStop>, method: Interpolation) -> Vec<ColorStop> {
    if method == Interpolation::SRGB || stops.windows(2).all(|w| w[0].color == w[1].color) {
        return stops;
    }
    spread_positions(&mut stops);
    let mut out = Vec::with_capacity(stops.len() * 4);
    for (i, &stop) in stops.iter().enumerate() {
        out.push(stop);
        let Some(&next) = stops.get(i + 1) else {
            break;
        };
        let place = match (stop.position, next.position) {
            (Some(DefiniteLength::Fraction(a)), Some(DefiniteLength::Fraction(b))) if b.0 > a.0 => {
                Some((a.0, b.0, true))
            }
            (Some(DefiniteLength::Absolute(a)), Some(DefiniteLength::Absolute(b))) => {
                let rem = crate::style::geometry::REM_SIZE;
                let (a, b) = (a.to_points(rem).0, b.to_points(rem).0);
                (b > a).then_some((a, b, false))
            }
            _ => None,
        };
        let Some((from, to, fraction)) = place.filter(|_| stop.color != next.color) else {
            continue;
        };
        let at = |t: f32| -> DefiniteLength {
            let p = from + (to - from) * t;
            if fraction {
                percentage(p).into()
            } else {
                px(p).into()
            }
        };
        // Polar spaces may turn the hue all the way around: never fewer
        // than four segments there.
        let min_depth =
            if method.hue.is_some() || matches!(method.space, MixSpace::Oklch | MixSpace::Hsl) {
                2
            } else {
                0
            };
        let span = GradientSpan {
            space: method.space,
            colors: ColorPair::new(
                ParsedColor::solid(stop.color),
                ParsedColor::solid(next.color),
                method.space,
                method.hue,
            ),
            min_depth,
        };
        span.subdivide((0.0, stop.color), (1.0, next.color), 0, &mut |t, color| {
            out.push(ColorStop {
                color,
                position: Some(at(t)),
            });
        });
    }
    out
}

pub(super) struct GradientSpan {
    space: MixSpace,
    colors: ColorPair,
    min_depth: u8,
}

impl GradientSpan {
    pub(super) fn subdivide(
        &self,
        lo: (f32, Color),
        hi: (f32, Color),
        depth: u8,
        emit: &mut impl FnMut(f32, Color),
    ) {
        const MAX_DEPTH: u8 = 5;
        if depth >= MAX_DEPTH {
            return;
        }
        let t = (lo.0 + hi.0) / 2.0;
        let (coords, alpha) = self.colors.mix(1.0 - t);
        let mid = from_mix_space(coords, alpha, self.space);
        // Premultiplied, as a fully transparent end has no color to leave.
        let premultiplied = |c: Color| {
            let c = crate::style::color::Rgba::from(c);
            [c.r * c.a, c.g * c.a, c.b * c.a, c.a]
        };
        let (m, l, h) = (premultiplied(mid), premultiplied(lo.1), premultiplied(hi.1));
        let off = (0..4)
            .map(|i| (m[i] - (l[i] + h[i]) / 2.0).abs())
            .fold(0.0f32, f32::max);
        if depth >= self.min_depth && off * 255.0 <= 1.0 {
            return;
        }
        self.subdivide(lo, (t, mid), depth + 1, emit);
        emit(t, mid);
        self.subdivide((t, mid), hi, depth + 1, emit);
    }
}

/// Places unplaced stops as CSS does, when every placed one is a fraction
/// of the line: the first at 0, the last at 1, the others spread evenly
/// between their placed neighbors; then each at least the one before it.
pub(super) fn spread_positions(stops: &mut [ColorStop]) {
    let fraction = |s: &ColorStop| match s.position {
        Some(DefiniteLength::Fraction(f)) => Some(f.0),
        _ => None,
    };
    if stops
        .iter()
        .any(|s| s.position.is_some() && fraction(s).is_none())
    {
        return;
    }
    let n = stops.len();
    if stops[0].position.is_none() {
        stops[0].position = Some(percentage(0.0).into());
    }
    if stops[n - 1].position.is_none() {
        stops[n - 1].position = Some(percentage(1.0).into());
    }
    let mut max = 0.0f32;
    let mut i = 0;
    while i < n {
        let Some(p) = fraction(&stops[i]) else {
            // A run of unplaced stops up to the next placed one.
            let start = i - 1;
            let end = (i..n)
                .find(|&j| stops[j].position.is_some())
                .unwrap_or(n - 1);
            let (a, b) = (max, fraction(&stops[end]).unwrap_or(1.0).max(max));
            for (j, stop) in stops.iter_mut().enumerate().take(end).skip(i) {
                let t = (j - start) as f32 / (end - start) as f32;
                stop.position = Some(percentage(a + (b - a) * t).into());
            }
            i = end;
            continue;
        };
        max = max.max(p);
        stops[i].position = Some(percentage(max).into());
        i += 1;
    }
}

/// A stop's position: a percentage, or a length along a linear or radial
/// gradient's line (`10px`, `1rem`; resolved against the box when it is
/// drawn), or an angle around a conic one (`90deg`, `0.25turn`, as a
/// fraction of a turn).
pub(super) fn stop_position(s: &str, conic: bool) -> Option<DefiniteLength> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        return number(p).map(|p| percentage(p / 100.0).into());
    }
    if conic {
        angle(s).map(|a| percentage(a / 360.0).into())
    } else {
        // A zero length is the line's start whatever its length, as
        // before lengths were taken.
        length(s).map(|l| {
            if l == 0.0 {
                percentage(0.0).into()
            } else {
                px(l).into()
            }
        })
    }
}

/// Reads a gradient's geometry argument (without its interpolation
/// method) into `kind`; false when the argument is a color stop.
#[expect(
    clippy::cast_possible_truncation,
    reason = "CSS converts the parsed value to rounded, bounded color channels or direction signs."
)]
pub(super) fn configure(kind: &mut GradientKind, arg: &str) -> bool {
    let w = words(arg);
    if w.is_empty() {
        return true;
    }
    match kind {
        GradientKind::Linear { .. } | GradientKind::LinearCorner { .. } => {
            if w[0] == "to" {
                let mut h = 0.0f32;
                let mut v = 0.0f32;
                for side in &w[1..] {
                    match *side {
                        "top" => v = -1.0,
                        "bottom" => v = 1.0,
                        "left" => h = -1.0,
                        "right" => h = 1.0,
                        _ => return false,
                    }
                }
                *kind = match (h as i8, v as i8) {
                    (0, -1) => GradientKind::Linear { angle: deg(0.0) },
                    (1, 0) => GradientKind::Linear { angle: deg(90.0) },
                    (0, 1) => GradientKind::Linear { angle: deg(180.0) },
                    (-1, 0) => GradientKind::Linear { angle: deg(270.0) },
                    (0, 0) => return false,
                    // A corner: the angle depends on the box's shape.
                    (h, v) => GradientKind::LinearCorner {
                        right: h > 0,
                        bottom: v > 0,
                    },
                };
                true
            } else if w.len() == 1
                && let Some(a) = angle(w[0])
            {
                *kind = GradientKind::Linear { angle: deg(a) };
                true
            } else {
                false
            }
        }
        GradientKind::Radial { circle, size, x, y } => {
            let mut i = 0;
            let mut any = false;
            while i < w.len() {
                match w[i] {
                    "circle" => *circle = true,
                    "ellipse" => *circle = false,
                    "closest-side" => *size = GradientSize::ClosestSide,
                    "closest-corner" => *size = GradientSize::ClosestCorner,
                    "farthest-side" => *size = GradientSize::FarthestSide,
                    "farthest-corner" => *size = GradientSize::FarthestCorner,
                    "at" => {
                        let Some((px, py)) = gradient_position(&w[i + 1..]) else {
                            return false;
                        };
                        (*x, *y) = (Percentage(px), Percentage(py));
                        return true;
                    }
                    _ => return false,
                }
                any = true;
                i += 1;
            }
            any
        }
        GradientKind::Conic { from, x, y } => {
            let mut i = 0;
            let mut any = false;
            while i < w.len() {
                match w[i] {
                    "from" => {
                        let Some(a) = w.get(i + 1).and_then(|s| angle(s)) else {
                            return false;
                        };
                        *from = deg(a);
                        i += 2;
                    }
                    "at" => {
                        let Some((px, py)) = gradient_position(&w[i + 1..]) else {
                            return false;
                        };
                        (*x, *y) = (Percentage(px), Percentage(py));
                        return true;
                    }
                    _ => return false,
                }
                any = true;
            }
            any
        }
    }
}

pub(super) fn assign_gradient_edge(
    x: &mut Option<f32>,
    y: &mut Option<f32>,
    edge: &str,
    offset: Option<f32>,
) -> Option<()> {
    let (slot, axis) = match edge {
        "left" => (x, offset.unwrap_or(0.0)),
        "right" => (x, 1.0 - offset.unwrap_or(0.0)),
        "top" => (y, offset.unwrap_or(0.0)),
        "bottom" => (y, 1.0 - offset.unwrap_or(0.0)),
        "center" if offset.is_none() => {
            let slot = if x.is_none() {
                x
            } else if y.is_none() {
                y
            } else {
                return None;
            };
            (slot, 0.5)
        }
        _ => return None,
    };
    slot.replace(axis).is_none().then_some(())
}

pub(super) fn gradient_offset(s: &str) -> Option<f32> {
    if let Some(p) = s.trim().strip_suffix('%') {
        return number(p).map(|p| p / 100.0);
    }
    (number(s) == Some(0.0)).then_some(0.0)
}

/// Gradient center `<position>` as normalized box fractions. Three- and
/// four-word forms accept percentage offsets and unitless `0` (matching CSS
/// edge offsets when only normalized box coordinates are representable).
pub(super) fn gradient_position(words: &[&str]) -> Option<(f32, f32)> {
    match words {
        [_] | [_, _] => position(words),
        [a, b, c] => {
            let (mut x, mut y) = (None, None);
            let ((edge1, off1), edge2) = match (gradient_offset(b), gradient_offset(c)) {
                (Some(o1), None) => ((*a, Some(o1)), *c),
                (None, Some(o2)) => ((*b, Some(o2)), *a),
                _ => return None,
            };
            assign_gradient_edge(&mut x, &mut y, edge1, off1)?;
            assign_gradient_edge(&mut x, &mut y, edge2, None)?;
            Some((x?, y?))
        }
        [e1, o1, e2, o2] => {
            let (mut x, mut y) = (None, None);
            assign_gradient_edge(&mut x, &mut y, e1, Some(gradient_offset(o1)?))?;
            assign_gradient_edge(&mut x, &mut y, e2, Some(gradient_offset(o2)?))?;
            Some((x?, y?))
        }
        _ => None,
    }
}

/// A position (`center`, `top left`, `25% 75%`) as fractions of the box.
pub(crate) fn position(w: &[&str]) -> Option<(f32, f32)> {
    let (mut x, mut y) = (0.5, 0.5);
    let mut xs = Vec::new();
    for word in w {
        match *word {
            "left" => x = 0.0,
            "right" => x = 1.0,
            "top" => y = 0.0,
            "bottom" => y = 1.0,
            "center" => {}
            p => xs.push(amount(p)?),
        }
    }
    match xs.as_slice() {
        [] => {}
        [a] => x = *a,
        [a, b] => (x, y) = (*a, *b),
        _ => return None,
    }
    Some((x, y))
}

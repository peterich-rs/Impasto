//! CSS `clip-path`, `object-position`, and `filter` list parsers.

use super::*;

pub(crate) fn clip_shape(s: &str) -> Option<crate::style::effects::ClipShape> {
    let trimmed = s.trim();
    if trimmed.starts_with("inset(") {
        return clip_inset(trimmed).map(crate::style::effects::ClipShape::Inset);
    }
    if let Some(args) = trimmed
        .strip_prefix("circle(")
        .and_then(|v| v.strip_suffix(')'))
    {
        return parse_clip_circle(args.trim());
    }
    if let Some(args) = trimmed
        .strip_prefix("ellipse(")
        .and_then(|v| v.strip_suffix(')'))
    {
        return parse_clip_ellipse(args.trim());
    }
    if let Some(args) = trimmed
        .strip_prefix("polygon(")
        .and_then(|v| v.strip_suffix(')'))
    {
        return parse_clip_polygon(args.trim());
    }
    if let Some(args) = trimmed
        .strip_prefix("path(")
        .and_then(|v| v.strip_suffix(')'))
    {
        return parse_clip_path(args.trim());
    }
    None
}

pub(super) fn parse_clip_radius(token: &str) -> Option<crate::style::effects::ClipRadius> {
    match token {
        "closest-side" => Some(crate::style::effects::ClipRadius::ClosestSide),
        "farthest-side" => Some(crate::style::effects::ClipRadius::FarthestSide),
        _ => {
            let l = length_or_percent(token)?;
            let non_neg = match l {
                DefiniteLength::Absolute(a) => {
                    a.to_points(crate::style::geometry::REM_SIZE).0 >= 0.0
                }
                DefiniteLength::Fraction(p) => p.0 >= 0.0,
            };
            non_neg.then_some(crate::style::effects::ClipRadius::Length(l))
        }
    }
}

pub(super) fn parse_clip_position(tokens: &[&str]) -> Option<[DefiniteLength; 2]> {
    let fifty = DefiniteLength::Fraction(Percentage(0.5));
    let zero = DefiniteLength::Fraction(Percentage(0.0));
    let hundred = DefiniteLength::Fraction(Percentage(1.0));
    if tokens.is_empty() {
        return Some([fifty, fifty]);
    }
    let pos_x = |w: &str| match w {
        "left" => Some(zero),
        "center" => Some(fifty),
        "right" => Some(hundred),
        _ => length_or_percent(w),
    };
    let pos_y = |w: &str| match w {
        "top" => Some(zero),
        "center" => Some(fifty),
        "bottom" => Some(hundred),
        _ => length_or_percent(w),
    };
    match tokens {
        [a] => match *a {
            "top" => Some([fifty, zero]),
            "bottom" => Some([fifty, hundred]),
            "left" => Some([zero, fifty]),
            "right" => Some([hundred, fifty]),
            "center" => Some([fifty, fifty]),
            _ => Some([length_or_percent(a)?, fifty]),
        },
        [a, b] => {
            let swapped = matches!(*a, "top" | "bottom") || matches!(*b, "left" | "right");
            if swapped {
                Some([pos_x(b)?, pos_y(a)?])
            } else {
                Some([pos_x(a)?, pos_y(b)?])
            }
        }
        _ => None,
    }
}

pub(super) fn parse_clip_circle(args: &str) -> Option<crate::style::effects::ClipShape> {
    let words = words(args);
    let at = words.iter().position(|w| *w == "at");
    let (radii, pos) = match at {
        Some(i) => (&words[..i], Some(&words[i + 1..])),
        None => (&words[..], None),
    };
    let radius = match radii {
        [] => crate::style::effects::ClipRadius::ClosestSide,
        [r] => parse_clip_radius(r)?,
        _ => return None,
    };
    let center = match pos {
        Some(tokens) => {
            if tokens.is_empty() {
                return None;
            }
            parse_clip_position(tokens)?
        }
        None => [DefiniteLength::Fraction(Percentage(0.5)); 2],
    };
    Some(crate::style::effects::ClipShape::Circle { radius, center })
}

pub(super) fn parse_clip_ellipse(args: &str) -> Option<crate::style::effects::ClipShape> {
    let words = words(args);
    let at = words.iter().position(|w| *w == "at");
    let (radii, pos) = match at {
        Some(i) => (&words[..i], Some(&words[i + 1..])),
        None => (&words[..], None),
    };
    let (rx, ry) = match radii {
        [] => (
            crate::style::effects::ClipRadius::ClosestSide,
            crate::style::effects::ClipRadius::ClosestSide,
        ),
        [rx, ry] => (parse_clip_radius(rx)?, parse_clip_radius(ry)?),
        _ => return None,
    };
    let center = match pos {
        Some(tokens) => {
            if tokens.is_empty() {
                return None;
            }
            parse_clip_position(tokens)?
        }
        None => [DefiniteLength::Fraction(Percentage(0.5)); 2],
    };
    Some(crate::style::effects::ClipShape::Ellipse { rx, ry, center })
}

pub(super) fn parse_clip_polygon(args: &str) -> Option<crate::style::effects::ClipShape> {
    if args.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = args.split(',').map(str::trim).collect();
    if parts.is_empty() {
        return None;
    }
    let even_odd = match parts[0] {
        "evenodd" => {
            parts.remove(0);
            true
        }
        "nonzero" => {
            parts.remove(0);
            false
        }
        _ => false,
    };
    if parts.is_empty() {
        return None;
    }
    let mut points = Vec::with_capacity(parts.len());
    for pair in parts {
        let coords: Vec<&str> = pair.split_whitespace().collect();
        let [x, y] = coords.as_slice() else {
            return None;
        };
        points.push((length_or_percent(x)?, length_or_percent(y)?));
    }
    Some(crate::style::effects::ClipShape::Polygon {
        even_odd,
        points: points.into(),
    })
}

pub(super) fn parse_clip_path(args: &str) -> Option<crate::style::effects::ClipShape> {
    let (even_odd, rest) = if let Some(comma) = args.find(',') {
        let head = args[..comma].trim();
        let even_odd = match head {
            "evenodd" => true,
            "nonzero" => false,
            _ => return None,
        };
        (even_odd, args[comma + 1..].trim())
    } else {
        (false, args)
    };
    let data = rest
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| rest.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))?;
    if data.trim().is_empty() {
        return None;
    }
    Some(crate::style::effects::ClipShape::Path {
        even_odd,
        data: std::sync::Arc::from(data.trim()),
    })
}

/// A `clip-path` `inset()` shape (CSS Shapes'): one to four lengths or
/// percentages for the edges, as `margin` takes them, then optionally
/// `round` and one to four radii, as `border-radius` takes them (in
/// points: no percentages, no `/` for elliptical corners).
pub(crate) fn clip_inset(s: &str) -> Option<crate::style::effects::ClipInset> {
    let args = s.trim().strip_prefix("inset(")?.strip_suffix(')')?.trim();
    let words = words(args);
    let round = words.iter().position(|w| *w == "round");
    let (edges, radii) = match round {
        Some(i) => (&words[..i], Some(&words[i + 1..])),
        None => (&words[..], None),
    };
    let edges = edges
        .iter()
        .map(|w| length_or_percent(w))
        .collect::<Option<Vec<_>>>()?;
    let [top, right, bottom, left] = sides(&edges)?;
    let mut clip = crate::style::effects::ClipInset::new()
        .top(top)
        .right(right)
        .bottom(bottom)
        .left(left);
    if let Some(radii) = radii {
        let radii = radii
            .iter()
            .map(|w| length(w).filter(|r| *r >= 0.0).map(px))
            .collect::<Option<Vec<_>>>()?;
        // `border-radius` spreads its values over the corners from the top
        // left as the box shorthands do over the edges from the top.
        let [top_left, top_right, bottom_right, bottom_left] = sides(&radii)?;
        clip = clip.corner_radii(crate::style::geometry::Corners {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        });
    }
    Some(clip)
}

/// One to four values as CSS's box shorthands spread them: top, right,
/// bottom, left.
pub(super) fn sides<T: Copy>(v: &[T]) -> Option<[T; 4]> {
    Some(match *v {
        [a] => [a, a, a, a],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => return None,
    })
}

/// An `object-position` (CSS's `<position>`): one value (`top`, `25%`,
/// the other axis centered), two (`left bottom`, `bottom left`, `25% 10px`,
/// `right 30%`: horizontal first unless both are keywords) or four, edges
/// with offsets (`right 10px bottom 20%`, either axis first). Three values
/// are not a `<position>`, as in browsers.
pub(crate) fn object_position(s: &str) -> Option<ObjectPosition> {
    use crate::style::style::PositionAxis as A;
    #[derive(Clone, Copy, PartialEq)]
    enum Word {
        Left,
        Right,
        Top,
        Bottom,
        Center,
        Length(DefiniteLength),
    }
    let word = |w: &str| -> Option<Word> {
        Some(match w {
            "left" => Word::Left,
            "right" => Word::Right,
            "top" => Word::Top,
            "bottom" => Word::Bottom,
            "center" => Word::Center,
            w => Word::Length(length_or_percent(w)?),
        })
    };
    let horizontal = |w: Word| -> Option<A> {
        match w {
            Word::Left => Some(A::START),
            Word::Center => Some(A::CENTER),
            Word::Right => Some(A::END),
            Word::Length(l) => Some(A::start(l)),
            _ => None,
        }
    };
    let vertical = |w: Word| -> Option<A> {
        match w {
            Word::Top => Some(A::START),
            Word::Center => Some(A::CENTER),
            Word::Bottom => Some(A::END),
            Word::Length(l) => Some(A::start(l)),
            _ => None,
        }
    };
    let words: Vec<&str> = s.split_whitespace().collect();
    let (x, y) = match words.as_slice() {
        [a] => match word(a)? {
            w @ (Word::Top | Word::Bottom) => (A::CENTER, vertical(w)?),
            w => (horizontal(w)?, A::CENTER),
        },
        [a, b] => {
            let (a, b) = (word(a)?, word(b)?);
            // Two keywords go in either order (`top left`).
            let keyword = |w: Word| !matches!(w, Word::Length(_));
            let swapped = keyword(a)
                && keyword(b)
                && (matches!(a, Word::Top | Word::Bottom) || matches!(b, Word::Left | Word::Right));
            let (a, b) = if swapped { (b, a) } else { (a, b) };
            (horizontal(a)?, vertical(b)?)
        }
        [e1, o1, e2, o2] => {
            let mut x = None;
            let mut y = None;
            for (edge, o) in [(*e1, *o1), (*e2, *o2)] {
                let o = length_or_percent(o)?;
                let (slot, axis) = match edge {
                    "left" => (&mut x, A::start(o)),
                    "right" => (&mut x, A::end(o)),
                    "top" => (&mut y, A::start(o)),
                    "bottom" => (&mut y, A::end(o)),
                    _ => return None,
                };
                if slot.replace(axis).is_some() {
                    return None;
                }
            }
            (x?, y?)
        }
        _ => return None,
    };
    Some(ObjectPosition::new(x, y))
}

/// A `filter` list (`none` is empty).
pub(crate) fn filters(s: &str) -> Option<Vec<Filter>> {
    Some(filter_list(s)?.into_iter().map(|(f, _)| f).collect())
}

/// A `filter` list, each function with whether it names its color: a
/// `drop-shadow()` without one is black here, CSS's `currentColor` for a
/// style to fill in.
pub(crate) fn filter_list(s: &str) -> Option<Vec<(Filter, bool)>> {
    let s = s.trim();
    if s.is_empty() || s == "none" {
        return Some(Vec::new());
    }
    words(s).into_iter().map(filter).collect()
}

pub(super) fn filter(s: &str) -> Option<(Filter, bool)> {
    let open = s.find('(')?;
    let name = &s[..open];
    let arg = s[open + 1..].strip_suffix(')')?.trim();
    let factor = |default: f32| {
        if arg.is_empty() {
            Some(default)
        } else {
            amount(arg)
        }
    };
    let mut named = true;
    let filter = match name {
        "blur" => Filter::Blur(px(if arg.is_empty() { 0.0 } else { length(arg)? })),
        "brightness" => Filter::Brightness(factor(1.0)?),
        "contrast" => Filter::Contrast(factor(1.0)?),
        "grayscale" => Filter::Grayscale(factor(1.0)?.clamp(0.0, 1.0)),
        "hue-rotate" => Filter::HueRotate(deg(if arg.is_empty() { 0.0 } else { angle(arg)? })),
        "invert" => Filter::Invert(factor(1.0)?.clamp(0.0, 1.0)),
        "opacity" => Filter::Opacity(factor(1.0)?.clamp(0.0, 1.0)),
        "saturate" => Filter::Saturate(factor(1.0)?),
        "sepia" => Filter::Sepia(factor(1.0)?.clamp(0.0, 1.0)),
        "drop-shadow" => {
            let (s, colored) = shadow_layer(arg, false)?;
            named = colored;
            Filter::DropShadow {
                offset_x: s.offset_x,
                offset_y: s.offset_y,
                blur: s.blur,
                color: s.color,
            }
        }
        _ => return None,
    };
    Some((filter, named))
}

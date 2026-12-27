use super::{
    AlignContent, Color, Display, LengthPercentage, LengthPercentageAuto, Points, Style,
    StyleError, StyleKey, ViewStyle, css,
};

/// A CSS environment variable (`env()`) a layout edge or dimension may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvVar {
    /// `safe-area-inset-top`: the top inset of the root view the node
    /// renders in.
    SafeAreaInsetTop,
    /// `safe-area-inset-right`.
    SafeAreaInsetRight,
    /// `safe-area-inset-bottom`.
    SafeAreaInsetBottom,
    /// `safe-area-inset-left`.
    SafeAreaInsetLeft,
    /// `keyboard-inset-height` (the VirtualKeyboard API's): the software
    /// keyboard's height over the surface, 0 while it is hidden.
    KeyboardInsetHeight,
    /// `titlebar-area-x`: x-origin of the usable titlebar area excluding
    /// system window controls (WICG Window Controls Overlay semantics).
    TitlebarAreaX,
    /// `titlebar-area-y`: y-origin of the usable titlebar area.
    TitlebarAreaY,
    /// `titlebar-area-width`: width of the usable titlebar area.
    TitlebarAreaWidth,
    /// `titlebar-area-height`: height of the usable titlebar area.
    TitlebarAreaHeight,
}

impl EnvVar {
    /// The variable named `name`, if Impasto has it.
    pub(crate) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "safe-area-inset-top" => Self::SafeAreaInsetTop,
            "safe-area-inset-right" => Self::SafeAreaInsetRight,
            "safe-area-inset-bottom" => Self::SafeAreaInsetBottom,
            "safe-area-inset-left" => Self::SafeAreaInsetLeft,
            "keyboard-inset-height" => Self::KeyboardInsetHeight,
            "titlebar-area-x" => Self::TitlebarAreaX,
            "titlebar-area-y" => Self::TitlebarAreaY,
            "titlebar-area-width" => Self::TitlebarAreaWidth,
            "titlebar-area-height" => Self::TitlebarAreaHeight,
            _ => return None,
        })
    }
}

/// The `env()` terms of a node's padding, margin, inset, size, and min-size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct EnvEdges {
    /// The padding's (top, right, bottom, left).
    pub(crate) padding: [Option<EnvVar>; 4],
    /// The margin's (top, right, bottom, left).
    pub(crate) margin: [Option<EnvVar>; 4],
    /// The physical insets' (top, right, bottom, left).
    pub(crate) inset: [Option<EnvVar>; 4],
    /// The explicit dimensions' (width, height).
    pub(crate) size: [Option<EnvVar>; 2],
    /// The minimum dimensions' (minWidth, minHeight).
    pub(crate) min_size: [Option<EnvVar>; 2],
}

impl EnvEdges {
    /// Whether no edge has a term.
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A padding or margin value using `env()`: `env(name)`, `env(name,
/// <length>)`, `calc(env(name) + <length>)` or `calc(<length> +
/// env(name))`. `None` when `s` uses no `env()`; else the length part (in
/// points) and the variable (none when an unknown name's fallback stands
/// in for it), or an error for anything else.
pub(crate) fn env_length(s: &str) -> Option<Result<(f32, Option<EnvVar>), StyleError>> {
    if !s.contains("env(") {
        return None;
    }
    // One term: `env(...)` or a length.
    fn term(s: &str) -> Option<(f32, Option<EnvVar>)> {
        let Some(args) = s.strip_prefix("env(").and_then(|r| r.strip_suffix(')')) else {
            return Some((css::length(s)?, None));
        };
        let (name, fallback) = match args.split_once(',') {
            Some((name, fallback)) => (name.trim(), Some(fallback.trim())),
            None => (args.trim(), None),
        };
        match EnvVar::parse(name) {
            Some(var) => Some((0.0, Some(var))),
            // CSS: an unknown variable is its fallback.
            None => Some((css::length(fallback?)?, None)),
        }
    }
    let parse = |s: &str| {
        let s = s.trim();
        let Some(inner) = s.strip_prefix("calc(").and_then(|r| r.strip_suffix(')')) else {
            return term(s);
        };
        // `a + b`, the `+` outside parentheses and between white space, as
        // CSS requires.
        let mut depth = 0i32;
        let mut plus = None;
        for (i, c) in inner.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                '+' if depth == 0 => {
                    let spaced = inner[..i].ends_with(char::is_whitespace)
                        && inner[i + 1..].starts_with(char::is_whitespace);
                    if !spaced || plus.is_some() {
                        return None;
                    }
                    plus = Some(i);
                }
                _ => {}
            }
        }
        let at = plus?;
        let (a, b) = (term(inner[..at].trim())?, term(inner[at + 1..].trim())?);
        if a.1.is_some() && b.1.is_some() {
            return None;
        }
        Some((a.0 + b.0, a.1.or(b.1)))
    };
    Some(parse(s).ok_or(StyleError::InvalidValue))
}

/// The physical edges (top, right, bottom, left) a margin or padding key
/// sets.
pub(super) fn edge_indices(key: StyleKey) -> &'static [usize] {
    use StyleKey as K;
    match key {
        K::Margin | K::Padding => &[0, 1, 2, 3],
        K::MarginHorizontal | K::PaddingHorizontal => &[1, 3],
        K::MarginVertical | K::PaddingVertical => &[0, 2],
        K::MarginTop | K::PaddingTop => &[0],
        K::MarginRight | K::PaddingRight => &[1],
        K::MarginBottom | K::PaddingBottom => &[2],
        _ => &[3],
    }
}

/// Properties named by start and end (`marginStart`, `borderTopEndRadius`
/// ...): left and right in left-to-right layouts, the other way around in
/// right-to-left ones.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Logical {
    /// `marginStart`, `marginEnd`.
    pub margin: [Option<LengthPercentageAuto>; 2],
    /// `paddingStart`, `paddingEnd`.
    pub padding: [Option<LengthPercentage>; 2],
    /// `start`, `end`.
    pub inset: [Option<LengthPercentageAuto>; 2],
    /// `borderStartWidth`, `borderEndWidth`.
    pub border_width: [Option<Points>; 2],
    /// `borderStartColor`, `borderEndColor`.
    pub border_color: [Option<Color>; 2],
    /// `borderTopStartRadius`, `borderTopEndRadius`,
    /// `borderBottomEndRadius`, `borderBottomStartRadius`.
    pub radius: [Option<Points>; 4],
}

impl Logical {
    /// Whether no start / end property is set.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

fn set_side<T>(rect: &mut taffy::Rect<T>, left: bool, value: T) {
    if left {
        rect.left = value;
    } else {
        rect.right = value;
    }
}

/// Gives an unset `alignContent` (taffy's `normal`) its meaning for the
/// node's display: React Native's `flex-start` for flex (and block)
/// containers, where taffy's `normal` would stretch wrapped lines, and
/// CSS's `normal` for grids, whose auto tracks then stretch to fill the
/// container. (`justifyContent`'s `normal` is already `flex-start` in
/// flex containers.)
pub(crate) fn resolve_normal_alignment(layout: &mut taffy::Style) {
    if layout.display != Display::Grid && layout.align_content == AlignContent::NORMAL {
        layout.align_content = AlignContent::FLEX_START;
    }
}

/// The layout style of a view that nothing styles: React Native's defaults
/// ([`Style::default`]'s) with `alignContent` resolved.
pub fn unstyled_layout() -> taffy::Style {
    let mut layout = Style::default().layout;
    resolve_normal_alignment(&mut layout);
    layout
}

/// Lays a node out in direction `rtl`: its left and right properties keep
/// their sides, as in CSS, and its start / end ones take the sides the
/// direction gives them.
pub(crate) fn apply_direction(
    layout: &mut taffy::Style,
    view: &mut ViewStyle,
    logical: &Logical,
    rtl: bool,
) {
    layout.direction = if rtl {
        taffy::Direction::Rtl
    } else {
        taffy::Direction::Ltr
    };
    if logical.is_empty() {
        return;
    }
    // Start is the left side left to right.
    for (i, left) in [!rtl, rtl].into_iter().enumerate() {
        if let Some(v) = logical.margin[i] {
            set_side(&mut layout.margin, left, v);
        }
        if let Some(v) = logical.padding[i] {
            set_side(&mut layout.padding, left, v);
        }
        if let Some(v) = logical.inset[i] {
            set_side(&mut layout.inset, left, v);
        }
        let side = if left { 3 } else { 1 };
        if let Some(w) = logical.border_width[i] {
            set_side(&mut layout.border, left, LengthPercentage::length(w.0));
            *view.borders.width_mut(side) = w;
        }
        if let Some(c) = logical.border_color[i] {
            view.borders.colors[side] = c;
        }
    }
    // Corners: top start, top end, bottom end, bottom start.
    let [top_start, top_end, bottom_end, bottom_start] = logical.radius;
    let c = &mut view.corner_radius;
    let (top_left, top_right, bottom_right, bottom_left) = if rtl {
        (top_end, top_start, bottom_start, bottom_end)
    } else {
        (top_start, top_end, bottom_end, bottom_start)
    };
    for (corner, r) in [
        (&mut c.top_left, top_left),
        (&mut c.top_right, top_right),
        (&mut c.bottom_right, bottom_right),
        (&mut c.bottom_left, bottom_left),
    ] {
        if r.is_some() {
            *corner = r;
        }
    }
}

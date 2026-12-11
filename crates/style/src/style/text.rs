use super::{Arc, Color, Percentage, Point, Points};

/// Horizontal alignment of a text block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    /// Natural alignment for the writing direction.
    #[default]
    Auto,
    /// Left aligned.
    Left,
    /// Centered.
    Center,
    /// Right aligned.
    Right,
    /// Justified.
    Justify,
}

/// `verticalAlign`: where an element inside a `<Text>` (an inline
/// attachment) sits in its line, as CSS's `vertical-align` places a
/// replaced inline box. The font it is measured against is the text's
/// around the attachment; the line grows to hold the attachment wherever
/// it reaches past that font (`TextAttachment::extent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum VerticalAlign {
    /// `baseline`: its bottom on the baseline.
    #[default]
    Baseline,
    /// `text-top`: its top at the top of the font (its ascent).
    TextTop,
    /// `text-bottom`: its bottom at the bottom of the font (its descent).
    TextBottom,
    /// `middle`: its middle half the font's x height above the baseline.
    Middle,
}

impl VerticalAlign {
    /// The value named by CSS keyword `name`.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "baseline" => Self::Baseline,
            "text-top" => Self::TextTop,
            "text-bottom" => Self::TextBottom,
            "middle" => Self::Middle,
            _ => return None,
        })
    }
}

/// A font family name, interned: copying and comparing one is free, so
/// resolved text styles stay `Copy` and cheap to hash.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontFamily(usize);

static FAMILIES: std::sync::Mutex<Vec<Arc<str>>> = std::sync::Mutex::new(Vec::new());

impl FontFamily {
    /// Interns `name`. Apps use a handful of families, so the table is a
    /// small vector scanned linearly.
    pub fn new(name: &str) -> FontFamily {
        let mut families = FAMILIES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = families.iter().position(|f| &**f == name) {
            return FontFamily(i);
        }
        families.push(name.into());
        FontFamily(families.len() - 1)
    }

    /// The family name.
    pub fn name(self) -> Arc<str> {
        Arc::clone(&FAMILIES.lock().unwrap_or_else(|e| e.into_inner())[self.0])
    }
}

impl std::fmt::Debug for FontFamily {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FontFamily({:?})", self.name())
    }
}

/// A family of a `fontFamily` list ([`font_families`]). More generic
/// families (`cursive`, `fantasy`) may be added: match with a `_` arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FamilyName<'a> {
    /// The system font: `system-ui`, `sans-serif`, `ui-sans-serif`,
    /// `-apple-system`, `BlinkMacSystemFont`.
    System,
    /// The system's serif: `serif`, `ui-serif`.
    Serif,
    /// The system's monospace font: `monospace`, `ui-monospace`.
    Monospace,
    /// The system's rounded font (`ui-rounded`), where it has one.
    Rounded,
    /// A family installed on the device or registered by the app.
    Named(&'a str),
}

/// Scans a quoted `fontFamily` item after its opening `quote`: returns the
/// unescaped, trimmed family name (borrowing when no `\` escape appears) and
/// the slice after the closing quote (or `""` if unclosed).
fn unquote_family(body: &str, quote: char) -> (std::borrow::Cow<'_, str>, &str) {
    let mut escaped = false;
    let mut has_escapes = false;
    let mut end = body.len();
    let mut after = "";
    for (i, c) in body.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
            has_escapes = true;
        } else if c == quote {
            end = i;
            after = &body[i + c.len_utf8()..];
            break;
        }
    }
    let raw = &body[..end];
    if !has_escapes {
        return (std::borrow::Cow::Borrowed(raw.trim()), after);
    }
    let mut decoded = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(next) => decoded.push(next),
                None => decoded.push('\\'),
            }
        } else {
            decoded.push(c);
        }
    }
    let trimmed = decoded.trim();
    if trimmed.len() == decoded.len() {
        (std::borrow::Cow::Owned(decoded), after)
    } else {
        (std::borrow::Cow::Owned(trimmed.to_owned()), after)
    }
}

/// The families of a `fontFamily` value, most preferred first, as CSS lists
/// them: names separated by commas, each trimmed and unquoted
/// (`"Inter, \"Noto Sans SC\", sans-serif"`), the generic families as
/// [`FamilyName`]'s. A quoted name runs to its closing quote, commas and all
/// (`'ACME, Inc'`), and is always a family's name: a quoted `"serif"` names a
/// family called serif, as in CSS. Text is set in the first family a
/// platform has, and a character that family lacks in the next that has it.
/// This borrowed iterator preserves the input slices; platform lookup uses
/// [`for_each_font_family`] to decode escapes into temporary storage.
#[inline]
pub fn font_families(value: &str) -> impl Iterator<Item = FamilyName<'_>> {
    let mut rest = value;
    std::iter::from_fn(
        #[inline(always)]
        move || {
            loop {
                rest = rest.trim_start();
                if rest.is_empty() {
                    return None;
                }
                let (family, quoted) = if let Some(q @ ('"' | '\'')) = rest.chars().next() {
                    // To the closing quote (or the end, unclosed); what follows it
                    // up to the next comma is not part of the name.
                    let body = &rest[1..];
                    let end = body.find(q).unwrap_or(body.len());
                    let after = body.get(end + 1..).unwrap_or("");
                    rest = after.find(',').map_or("", |i| &after[i + 1..]);
                    (body[..end].trim(), true)
                } else {
                    let end = rest.find(',').unwrap_or(rest.len());
                    let name = rest[..end].trim_end();
                    rest = rest.get(end + 1..).unwrap_or("");
                    (name, false)
                };
                if family.is_empty() {
                    continue;
                }
                return Some(match family {
                    name if quoted => FamilyName::Named(name),
                    "system-ui" | "sans-serif" | "ui-sans-serif" | "-apple-system"
                    | "BlinkMacSystemFont" => FamilyName::System,
                    "serif" | "ui-serif" => FamilyName::Serif,
                    "monospace" | "ui-monospace" => FamilyName::Monospace,
                    "ui-rounded" => FamilyName::Rounded,
                    name => FamilyName::Named(name),
                });
            }
        },
    )
}

/// Resolves font names while temporary decoded storage is alive. Intended
/// for platform font lookup; only quoted backslash escapes allocate.
#[doc(hidden)]
#[inline]
pub fn for_each_font_family(value: &str, mut resolve: impl FnMut(FamilyName<'_>)) {
    if value.is_empty() {
        return;
    }
    let mut rest = value;
    loop {
        rest = trim_family_start(rest);
        if rest.is_empty() {
            return;
        }
        let (family, quoted) = if let Some(q @ ('"' | '\'')) = rest.chars().next() {
            let body = &rest[1..];
            let end = body.find(q).unwrap_or(body.len());
            if body.as_bytes()[..end].contains(&b'\\') {
                rest = resolve_escaped_family(body, q, &mut resolve);
                continue;
            }
            let after = body.get(end + 1..).unwrap_or("");
            rest = after.find(',').map_or("", |i| &after[i + 1..]);
            (trim_family_start(trim_family_end(&body[..end])), true)
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            let name = trim_family_end(&rest[..end]);
            rest = rest.get(end + 1..).unwrap_or("");
            (name, false)
        };
        if !family.is_empty() {
            resolve(match family {
                name if quoted => FamilyName::Named(name),
                "system-ui" | "sans-serif" | "ui-sans-serif" | "-apple-system"
                | "BlinkMacSystemFont" => FamilyName::System,
                "serif" | "ui-serif" => FamilyName::Serif,
                "monospace" | "ui-monospace" => FamilyName::Monospace,
                "ui-rounded" => FamilyName::Rounded,
                name => FamilyName::Named(name),
            });
        }
    }
}

// Font names are normally ASCII; preserve Unicode whitespace at either edge.
#[inline]
fn trim_family_start(value: &str) -> &str {
    let value = value.trim_ascii_start();
    if value
        .as_bytes()
        .first()
        .is_some_and(|b| !b.is_ascii() || *b == 0x0b)
    {
        value.trim_start()
    } else {
        value
    }
}

#[inline]
fn trim_family_end(value: &str) -> &str {
    let value = value.trim_ascii_end();
    if value
        .as_bytes()
        .last()
        .is_some_and(|b| !b.is_ascii() || *b == 0x0b)
    {
        value.trim_end()
    } else {
        value
    }
}

#[cold]
fn resolve_escaped_family<'a>(
    body: &'a str,
    quote: char,
    resolve: &mut impl FnMut(FamilyName<'_>),
) -> &'a str {
    let (name, after) = unquote_family(body, quote);
    if !name.is_empty() {
        resolve(FamilyName::Named(&name));
    }
    after.find(',').map_or("", |i| &after[i + 1..])
}

/// Whether `name` is a CSS generic family (CSS Fonts 4) or system font keyword
/// that stays bare unless originally quoted.
fn is_css_generic_keyword(name: &str) -> bool {
    const KEYWORDS: [&str; 15] = [
        "serif",
        "sans-serif",
        "monospace",
        "cursive",
        "fantasy",
        "system-ui",
        "ui-serif",
        "ui-sans-serif",
        "ui-monospace",
        "ui-rounded",
        "math",
        "emoji",
        "fangsong",
        "-apple-system",
        "BlinkMacSystemFont",
    ];
    KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(name))
}

/// Formats a `fontFamily` value as a CSS family list: generic keywords stay
/// bare and named families are quoted and CSS-escaped (`"SF Mono", "Menlo",
/// monospace`, or `""` when `value` names no family), so a list embedded in a
/// CSS `font` shorthand round-trips through [`for_each_font_family`] and
/// a Canvas font parser with commas, quotes and backslashes
/// intact (`'ACME, Inc'`, `'A"B'`).
pub fn css_font_families(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    let mut rest = value;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let (family, quoted) = if let Some(q @ ('"' | '\'')) = rest.chars().next() {
            let (name, after) = unquote_family(&rest[q.len_utf8()..], q);
            rest = after.find(',').map_or("", |i| &after[i + 1..]);
            (name, true)
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            let name = rest[..end].trim_end();
            rest = rest.get(end + 1..).unwrap_or("");
            (std::borrow::Cow::Borrowed(name), false)
        };
        if family.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        if !quoted && is_css_generic_keyword(&family) {
            out.push_str(&family);
        } else {
            out.push('"');
            for c in family.chars().filter(|c| !c.is_control()) {
                if c == '"' || c == '\\' {
                    out.push('\\');
                }
                out.push(c);
            }
            out.push('"');
        }
    }
    out
}

/// Lines drawn through or under text (`textDecorationLine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TextDecoration {
    /// Underline.
    pub underline: bool,
    /// Strikethrough.
    pub line_through: bool,
}

impl TextDecoration {
    /// True if no line is drawn.
    #[inline]
    pub const fn is_none(self) -> bool {
        !self.underline && !self.line_through
    }
}

/// How decoration lines are drawn (`textDecorationStyle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DecorationStyle {
    /// One solid line (default).
    #[default]
    Solid,
    /// Two lines.
    Double,
    /// Dots.
    Dotted,
    /// Dashes.
    Dashed,
    /// A wavy line.
    Wavy,
}

/// Case changes applied to text (`textTransform`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TextTransform {
    /// As written.
    #[default]
    None,
    /// UPPER CASE.
    Uppercase,
    /// lower case.
    Lowercase,
    /// First Letter Of Each Word.
    Capitalize,
}

impl TextTransform {
    /// Applies the transform to `s`.
    pub fn apply<'a>(self, s: &'a str) -> std::borrow::Cow<'a, str> {
        match self {
            TextTransform::None => s.into(),
            TextTransform::Uppercase => s.to_uppercase().into(),
            TextTransform::Lowercase => s.to_lowercase().into(),
            TextTransform::Capitalize => {
                let mut out = String::with_capacity(s.len());
                let mut start = true;
                for c in s.chars() {
                    if start && c.is_alphanumeric() {
                        out.extend(c.to_uppercase());
                        start = false;
                    } else {
                        out.push(c);
                        start |= c.is_whitespace();
                    }
                }
                out.into()
            }
        }
    }
}

/// Where text that does not fit `numberOfLines` is cut (`textOverflow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum EllipsizeMode {
    /// "Lorem ips…" (default).
    #[default]
    Tail,
    /// "…sum dolor".
    Head,
    /// "Lorem…dolor".
    Middle,
    /// Cut without an ellipsis.
    Clip,
    /// Show the whole paragraph.
    Visible,
}

/// The corner radii of a view, clockwise from the top left: a
/// `fontVariant`: OpenType features, as bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FontVariant(pub u8);

impl FontVariant {
    /// `small-caps`.
    pub const SMALL_CAPS: u8 = 1;
    /// `oldstyle-nums`.
    pub const OLDSTYLE_NUMS: u8 = 2;
    /// `lining-nums`.
    pub const LINING_NUMS: u8 = 4;
    /// `tabular-nums`.
    pub const TABULAR_NUMS: u8 = 8;
    /// `proportional-nums`.
    pub const PROPORTIONAL_NUMS: u8 = 16;

    /// Parses space-separated variant names.
    pub fn parse(s: &str) -> Option<Self> {
        let mut bits = 0;
        for word in s.split_whitespace() {
            bits |= match word {
                "small-caps" => Self::SMALL_CAPS,
                "oldstyle-nums" => Self::OLDSTYLE_NUMS,
                "lining-nums" => Self::LINING_NUMS,
                "tabular-nums" => Self::TABULAR_NUMS,
                "proportional-nums" => Self::PROPORTIONAL_NUMS,
                "normal" => 0,
                _ => return None,
            };
        }
        Some(Self(bits))
    }

    /// Whether `bit` is set.
    pub fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }

    /// The OpenType feature tags.
    pub fn tags(self) -> impl Iterator<Item = &'static str> {
        [
            (Self::SMALL_CAPS, "smcp"),
            (Self::OLDSTYLE_NUMS, "onum"),
            (Self::LINING_NUMS, "lnum"),
            (Self::TABULAR_NUMS, "tnum"),
            (Self::PROPORTIONAL_NUMS, "pnum"),
        ]
        .into_iter()
        .filter(move |&(bit, _)| self.has(bit))
        .map(|(_, tag)| tag)
    }
}

/// A shadow behind text (`textShadow`, `text-shadow-*`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextShadow {
    /// Color.
    pub color: Color,
    /// Horizontal offset.
    pub offset_x: Points,
    /// Vertical offset.
    pub offset_y: Points,
    /// Blur radius.
    pub radius: Points,
}

/// Text properties as written on a node; unset values are inherited from
/// the enclosing text.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TextStyle {
    /// Foreground color.
    pub color: Option<Color>,
    /// Font size.
    pub font_size: Option<Points>,
    /// Font weight, `100..=900`.
    pub font_weight: Option<u16>,
    /// Line height.
    pub line_height: Option<Points>,
    /// Block alignment (only meaningful on a text block).
    pub text_align: Option<TextAlign>,
    /// Whether `text_align`'s left or right is a side (`left`, `right`),
    /// kept right to left, rather than the start or the end (`start`,
    /// `end`), which right to left is the other side.
    pub text_align_physical: bool,
    /// How far the first line of each paragraph starts from the leading
    /// edge (`textIndent`); `None` inherits. A negative value is 0: the
    /// first line does not hang into the margin.
    pub text_indent: Option<Points>,
    /// The same in ems of this node's font size (`"2em"`); overrides
    /// `text_indent` when set after it.
    pub text_indent_em: Option<f32>,
    /// Font family; `None` inherits (the system font at the root).
    pub font_family: Option<FontFamily>,
    /// Italic (`fontStyle`).
    pub italic: Option<bool>,
    /// Extra space between characters.
    pub letter_spacing: Option<Points>,
    /// Extra space between characters in ems of this node's font size
    /// (`"0.05em"`); overrides `letter_spacing` when set after it.
    pub letter_spacing_em: Option<f32>,
    /// A line-height length relative to this node's font size (`em` or
    /// a percentage), resolved before inheritance.
    pub line_height_em: Option<f32>,
    /// The font size relative to the inherited font size (`"0.875em"`,
    /// `"87.5%"`), resolved before inheritance; overrides `font_size`.
    pub font_size_em: Option<f32>,
    /// Line height as a multiple of the font size (`"1.5"`),
    /// inherited as a multiple.
    pub line_height_multiple: Option<f32>,
    /// Underline / strikethrough.
    pub decoration: Option<TextDecoration>,
    /// `textDecorationStyle`.
    pub decoration_style: Option<DecorationStyle>,
    /// `textDecorationThickness`.
    pub decoration_thickness: Option<Points>,
    /// `textUnderlineOffset`: below the baseline.
    pub underline_offset: Option<Points>,
    /// Color of the decoration lines; the text color by default.
    pub decoration_color: Option<Color>,
    /// Case transform.
    pub transform: Option<TextTransform>,
    /// The text shadow's color (`textShadow`, `text-shadow-*`: its widest
    /// layer's).
    pub shadow_color: Option<Color>,
    /// The text shadow's offset.
    pub shadow_offset: Option<Point<Points>>,
    /// The text shadow's blur radius.
    pub shadow_radius: Option<Points>,
    /// `fontVariant`.
    pub font_variant: Option<FontVariant>,
    /// `writingDirection`: right to left (`Some(true)`), left to right, or
    /// from the content (`None`, `auto`).
    pub writing_direction: Option<bool>,
    /// `textAlignVertical`: where text shorter than its box sits, 0% top
    /// (`auto`, `top`), 50% `center`, 100% `bottom`.
    pub align_vertical: Option<Percentage>,
    /// `placeholderColor`: an input's placeholder (not inherited).
    pub placeholder_color: Option<Color>,
    /// `selectionColor`: an input's or a selectable text's selection
    /// highlight (not inherited).
    pub selection_color: Option<Color>,
    /// `caretColor`: an input's caret (not inherited).
    pub caret_color: Option<Color>,
}

impl TextStyle {
    /// [`Default::default`], as a constant.
    pub(crate) const DEFAULT: Self = Self {
        color: None,
        font_size: None,
        font_weight: None,
        line_height: None,
        text_align: None,
        text_align_physical: false,
        text_indent: None,
        text_indent_em: None,
        font_family: None,
        italic: None,
        letter_spacing: None,
        letter_spacing_em: None,
        line_height_em: None,
        font_size_em: None,
        line_height_multiple: None,
        decoration: None,
        decoration_style: None,
        decoration_thickness: None,
        underline_offset: None,
        decoration_color: None,
        transform: None,
        shadow_color: None,
        shadow_offset: None,
        shadow_radius: None,
        font_variant: None,
        writing_direction: None,
        align_vertical: None,
        placeholder_color: None,
        selection_color: None,
        caret_color: None,
    };
}

impl TextStyle {
    /// The text shadow these properties describe, if any. Like NSShadow, an
    /// offset or radius without a color uses black at a third of opacity.
    pub fn shadow(&self) -> Option<TextShadow> {
        if self.shadow_color.is_none()
            && self.shadow_offset.is_none()
            && self.shadow_radius.is_none()
        {
            return None;
        }
        let color = self.shadow_color.unwrap_or(Color(0x0000_0055));
        if color.is_transparent() {
            return None;
        }
        let offset = self.shadow_offset.unwrap_or_default();
        Some(TextShadow {
            color,
            offset_x: offset.x,
            offset_y: offset.y,
            radius: self.shadow_radius.unwrap_or_default().max(Points::ZERO),
        })
    }
}

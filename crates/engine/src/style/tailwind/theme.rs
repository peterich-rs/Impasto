//! Classes resolve against the Tailwind CSS v4 default theme (`theme.css`)
//! in points (1rem = 16pt), optional Tailwind theme configuration, and
//! application design tokens ([`ClassTokens`]).

use std::{
    fmt::Write,
    sync::{Arc, LazyLock},
};

use rustc_hash::FxHashMap;

use crate::style::{
    AdaptiveColor, css,
    effects::BoxShadow,
    style::{Color, TextShadow},
};

/// Tailwind's design tokens.
#[derive(Debug, Clone)]
pub struct Theme {
    /// Points per spacing step (`p-1`).
    pub(crate) spacing: f32,
    /// Points per `rem` (arbitrary values in `rem`).
    pub(crate) rem: f32,
    /// Flat color names: `red-500`, `black`, `brand`.
    pub(crate) colors: FxHashMap<Box<str>, Color>,
    /// Breakpoints (`sm:`), ascending.
    /// Name, width, and whether Tailwind's is in `rem` (the default
    /// theme's, which Tailwind orders after `px` ones).
    pub(crate) breakpoints: Vec<(Box<str>, f32, bool)>,
    /// `max-w-sm` and friends.
    pub(crate) containers: FxHashMap<Box<str>, f32>,
    /// `text-lg`: size and line height (a multiple of the size).
    pub(crate) text: FxHashMap<Box<str>, (f32, Option<f32>)>,
    /// `font-bold`.
    pub(crate) weights: FxHashMap<Box<str>, u16>,
    /// `font-sans`: the family (`None` is the system font).
    pub(crate) fonts: FxHashMap<Box<str>, Option<Box<str>>>,
    /// `tracking-wide`, in ems.
    pub(crate) tracking: FxHashMap<Box<str>, f32>,
    /// `leading-snug`, multiples of the font size.
    pub(crate) leading: FxHashMap<Box<str>, f32>,
    /// `rounded-lg`.
    pub(crate) radius: FxHashMap<Box<str>, f32>,
    /// `shadow-md`.
    pub(crate) shadows: FxHashMap<Box<str>, Vec<BoxShadow>>,
    /// `inset-shadow-sm`.
    pub(crate) inset_shadows: FxHashMap<Box<str>, Vec<BoxShadow>>,
    /// `drop-shadow-md` (offset x, y, blur, color per layer).
    pub(crate) drop_shadows: FxHashMap<Box<str>, Vec<BoxShadow>>,
    /// `text-shadow-md`.
    pub(crate) text_shadows: FxHashMap<Box<str>, Vec<TextShadow>>,
    /// `blur-md`.
    pub(crate) blur: FxHashMap<Box<str>, f32>,
    /// `perspective-near`.
    pub(crate) perspective: FxHashMap<Box<str>, f32>,
    /// `aspect-video`.
    pub(crate) aspect: FxHashMap<Box<str>, f32>,
    /// `ease-out`.
    pub(crate) ease: FxHashMap<Box<str>, [f32; 4]>,
    /// Default transition duration (ms) and curve.
    pub(crate) transition: (f32, [f32; 4]),
    /// The design tokens classes name (`None`: none).
    tokens: Option<Arc<ClassTokens>>,
}

/// The design tokens (`crate::style::Tokens`) by the names classes give them,
/// their names: as Tailwind's theme variables, colors are names of the
/// color utilities (`bg-primary`, `text-muted-foreground/70`) when the
/// Tailwind theme has no color of that name, and every token is a
/// variable (`bg-(--primary)`, `rounded-(--radius-lg)`,
/// `text-(length:--font-size)`, `font-(family-name:--font-mono)`). The
/// fonts `font-sans` and `font-mono` are what `font-sans` and `font-mono`
/// set, as `--font-sans` and `--font-mono` are in Tailwind.
///
/// Classes naming them are parsed with each appearance's values (one rule
/// per appearance when they differ), so applying them costs what a palette
/// color does; when the tokens change, only they are parsed again
/// ([`super::deps::THEME`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClassTokens {
    colors: FxHashMap<Box<str>, AdaptiveColor>,
    numbers: FxHashMap<Box<str>, f32>,
    fonts: FxHashMap<Box<str>, Arc<str>>,
}

static DEFAULT_TOKENS: LazyLock<Arc<ClassTokens>> =
    LazyLock::new(|| Arc::new(ClassTokens::new(&crate::style::Tokens::default())));

impl ClassTokens {
    /// The names classes give `theme`'s tokens.
    pub fn new(theme: &crate::style::Tokens) -> Self {
        ClassTokens {
            colors: theme.colors().map(|(k, c)| (k.into(), c)).collect(),
            numbers: theme.numbers().map(|(k, n)| (k.into(), n)).collect(),
            fonts: theme
                .fonts()
                .map(|(k, f)| (k.into(), Arc::clone(f)))
                .collect(),
        }
    }

    /// The names of the colors, the numbers and the fonts.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.colors
            .keys()
            .chain(self.numbers.keys())
            .chain(self.fonts.keys())
            .map(|n| &**n)
    }

    /// Whether `self` and `other` have the same names (only their values
    /// may differ).
    pub(crate) fn same_names(&self, other: &ClassTokens) -> bool {
        self.colors.len() == other.colors.len()
            && self.numbers.len() == other.numbers.len()
            && self.fonts.len() == other.fonts.len()
            && self.colors.keys().all(|k| other.colors.contains_key(k))
            && self.numbers.keys().all(|k| other.numbers.contains_key(k))
            && self.fonts.keys().all(|k| other.fonts.contains_key(k))
    }

    /// Whether `utility` is one of Tailwind's that a token replaces:
    /// `font-sans` and `font-mono` when the theme has those fonts.
    pub(crate) fn replaces(&self, utility: &str) -> bool {
        self.fonts.contains_key(utility)
    }

    /// `utility` with its tokens replaced by their values in the light or
    /// dark appearance, as arbitrary values: `bg-primary/50` is
    /// `bg-[color:#171717ff]/50`, `rounded-(--radius)` is `rounded-[12px]`.
    /// `None` when it names none, or one there is not.
    pub(crate) fn substitute(&self, utility: &str, dark: bool) -> Option<String> {
        let hex = |out: &mut String, c: &AdaptiveColor| {
            let c = if dark { c.dark } else { c.light };
            let _ = write!(out, "#{:08x}", Color::from(c).0);
        };
        if let Some(family) = self.fonts.get(utility) {
            return Some(format!("font-[family-name:{}]", family.replace(' ', "_")));
        }
        if utility.contains('(') {
            // `(--name)` and `(hint:--name)`, Tailwind 4's shorthand of
            // `[var(--name)]`. A number is a length in pixels, except to
            // the utilities that take a factor (`scale-(--press)`).
            let factor = takes_factor(utility);
            let mut out = String::with_capacity(utility.len() + 8);
            let mut rest = utility;
            while let Some(open) = rest.find('(') {
                out.push_str(&rest[..open]);
                let close = open + rest[open..].find(')')?;
                let inner = &rest[open + 1..close];
                let (hint, var) = match inner.split_once(':') {
                    Some((h, v)) => (Some(h), v),
                    None => (None, inner),
                };
                let name = var.strip_prefix("--")?;
                out.push('[');
                if let Some(h) = hint {
                    out.push_str(h);
                    out.push(':');
                }
                let color = self
                    .colors
                    .get(name)
                    .filter(|_| hint.is_none_or(|h| h == "color"));
                let font = self.fonts.get(name).filter(|_| hint == Some("family-name"));
                match (color, self.numbers.get(name)) {
                    (Some(c), _) => hex(&mut out, c),
                    (None, _) if let Some(f) = font => out.push_str(&f.replace(' ', "_")),
                    (None, Some(n)) if hint == Some("number") || (hint.is_none() && factor) => {
                        let _ = write!(out, "{n}");
                    }
                    (None, Some(n)) => {
                        let _ = write!(out, "{n}px");
                    }
                    (None, None) => return None,
                }
                out.push(']');
                rest = &rest[close + 1..];
            }
            out.push_str(rest);
            return Some(out);
        }
        // A color name after a utility's prefix (`border-t-` `muted`), with
        // an optional opacity modifier.
        let (start, name) = utility.match_indices('-').find_map(|(i, _)| {
            let rest = &utility[i + 1..];
            let name = rest.split_once('/').map_or(rest, |(n, _)| n);
            (i > 0 && self.colors.contains_key(name)).then_some((i, name))
        })?;
        let mut out = String::with_capacity(utility.len() + 16);
        out.push_str(&utility[..=start]);
        out.push_str("[color:");
        hex(&mut out, &self.colors[name]);
        out.push(']');
        out.push_str(&utility[start + 1 + name.len()..]);
        Some(out)
    }
}

/// Whether `utility`'s value is a unitless factor, as CSS's `scale`
/// takes one: `scale-(--press)` with a token of 0.97 is `scale-[0.97]`.
fn takes_factor(utility: &str) -> bool {
    let prefix = utility
        .strip_prefix('-')
        .unwrap_or(utility)
        .split('(')
        .next()
        .unwrap_or("");
    matches!(prefix, "scale-" | "scale-x-" | "scale-y-")
}

fn map<V>(entries: &[(&str, V)]) -> FxHashMap<Box<str>, V>
where
    V: Clone,
{
    entries
        .iter()
        .map(|(k, v)| ((*k).into(), v.clone()))
        .collect()
}

fn shadows(s: &str) -> Vec<BoxShadow> {
    css::box_shadows(s).unwrap_or_default()
}

impl Default for Theme {
    fn default() -> Self {
        let rem = css::REM;
        let mut colors: FxHashMap<Box<str>, Color> = FxHashMap::default();
        for (name, shades) in super::palette::PALETTE.iter() {
            for (shade, rgba) in super::palette::SHADES.iter().zip(shades) {
                colors.insert(format!("{name}-{shade}").into(), Color(*rgba));
            }
        }
        colors.insert("black".into(), Color(0x0000_00ff));
        colors.insert("white".into(), Color(0xffff_ffff));
        colors.insert("transparent".into(), Color::TRANSPARENT);
        let text_shadow = |s: &str| -> Vec<TextShadow> {
            shadows(s)
                .into_iter()
                .map(|l| TextShadow {
                    color: l.color,
                    offset_x: l.offset_x,
                    offset_y: l.offset_y,
                    radius: l.blur,
                })
                .collect()
        };
        Theme {
            spacing: 0.25 * rem,
            rem,
            colors,
            breakpoints: vec![
                ("sm".into(), 40.0 * rem, true),
                ("md".into(), 48.0 * rem, true),
                ("lg".into(), 64.0 * rem, true),
                ("xl".into(), 80.0 * rem, true),
                ("2xl".into(), 96.0 * rem, true),
            ],
            containers: map(&[
                ("3xs", 16.0 * rem),
                ("2xs", 18.0 * rem),
                ("xs", 20.0 * rem),
                ("sm", 24.0 * rem),
                ("md", 28.0 * rem),
                ("lg", 32.0 * rem),
                ("xl", 36.0 * rem),
                ("2xl", 42.0 * rem),
                ("3xl", 48.0 * rem),
                ("4xl", 56.0 * rem),
                ("5xl", 64.0 * rem),
                ("6xl", 72.0 * rem),
                ("7xl", 80.0 * rem),
            ]),
            text: map(&[
                ("xs", (0.75 * rem, Some(1.0 / 0.75))),
                ("sm", (0.875 * rem, Some(1.25 / 0.875))),
                ("base", (rem, Some(1.5))),
                ("lg", (1.125 * rem, Some(1.75 / 1.125))),
                ("xl", (1.25 * rem, Some(1.75 / 1.25))),
                ("2xl", (1.5 * rem, Some(2.0 / 1.5))),
                ("3xl", (1.875 * rem, Some(2.25 / 1.875))),
                ("4xl", (2.25 * rem, Some(2.5 / 2.25))),
                ("5xl", (3.0 * rem, Some(1.0))),
                ("6xl", (3.75 * rem, Some(1.0))),
                ("7xl", (4.5 * rem, Some(1.0))),
                ("8xl", (6.0 * rem, Some(1.0))),
                ("9xl", (8.0 * rem, Some(1.0))),
            ]),
            weights: map(&[
                ("thin", 100),
                ("extralight", 200),
                ("light", 300),
                ("normal", 400),
                ("medium", 500),
                ("semibold", 600),
                ("bold", 700),
                ("extrabold", 800),
                ("black", 900),
            ]),
            fonts: map(&[
                ("sans", None),
                ("serif", Some("serif".into())),
                ("mono", Some("monospace".into())),
            ]),
            tracking: map(&[
                ("tighter", -0.05),
                ("tight", -0.025),
                ("normal", 0.0),
                ("wide", 0.025),
                ("wider", 0.05),
                ("widest", 0.1),
            ]),
            leading: map(&[
                ("none", 1.0),
                ("tight", 1.25),
                ("snug", 1.375),
                ("normal", 1.5),
                ("relaxed", 1.625),
                ("loose", 2.0),
            ]),
            radius: map(&[
                ("xs", 0.125 * rem),
                ("sm", 0.25 * rem),
                ("md", 0.375 * rem),
                ("lg", 0.5 * rem),
                ("xl", 0.75 * rem),
                ("2xl", rem),
                ("3xl", 1.5 * rem),
                ("4xl", 2.0 * rem),
            ]),
            shadows: map(&[
                ("2xs", shadows("0 1px rgb(0 0 0 / 0.05)")),
                ("xs", shadows("0 1px 2px 0 rgb(0 0 0 / 0.05)")),
                (
                    "sm",
                    shadows("0 1px 3px 0 rgb(0 0 0 / 0.1), 0 1px 2px -1px rgb(0 0 0 / 0.1)"),
                ),
                (
                    "md",
                    shadows("0 4px 6px -1px rgb(0 0 0 / 0.1), 0 2px 4px -2px rgb(0 0 0 / 0.1)"),
                ),
                (
                    "lg",
                    shadows("0 10px 15px -3px rgb(0 0 0 / 0.1), 0 4px 6px -4px rgb(0 0 0 / 0.1)"),
                ),
                (
                    "xl",
                    shadows("0 20px 25px -5px rgb(0 0 0 / 0.1), 0 8px 10px -6px rgb(0 0 0 / 0.1)"),
                ),
                ("2xl", shadows("0 25px 50px -12px rgb(0 0 0 / 0.25)")),
                // `shadow` without a size (deprecated in v4, still common).
                (
                    "",
                    shadows("0 1px 3px 0 rgb(0 0 0 / 0.1), 0 1px 2px -1px rgb(0 0 0 / 0.1)"),
                ),
            ]),
            inset_shadows: map(&[
                ("2xs", shadows("inset 0 1px rgb(0 0 0 / 0.05)")),
                ("xs", shadows("inset 0 1px 1px rgb(0 0 0 / 0.05)")),
                ("sm", shadows("inset 0 2px 4px rgb(0 0 0 / 0.05)")),
            ]),
            drop_shadows: map(&[
                ("xs", shadows("0 1px 1px rgb(0 0 0 / 0.05)")),
                ("sm", shadows("0 1px 2px rgb(0 0 0 / 0.15)")),
                ("md", shadows("0 3px 3px rgb(0 0 0 / 0.12)")),
                ("lg", shadows("0 4px 4px rgb(0 0 0 / 0.15)")),
                ("xl", shadows("0 9px 7px rgb(0 0 0 / 0.1)")),
                ("2xl", shadows("0 25px 25px rgb(0 0 0 / 0.15)")),
                (
                    "",
                    shadows("0 1px 2px rgb(0 0 0 / 0.1), 0 1px 1px rgb(0 0 0 / 0.06)"),
                ),
            ]),
            text_shadows: map(&[
                ("2xs", text_shadow("0px 1px 0px rgb(0 0 0 / 0.15)")),
                ("xs", text_shadow("0px 1px 1px rgb(0 0 0 / 0.2)")),
                (
                    "sm",
                    text_shadow(
                        "0px 1px 0px rgb(0 0 0 / 0.075), 0px 1px 1px rgb(0 0 0 / 0.075), 0px 2px 2px rgb(0 0 0 / 0.075)",
                    ),
                ),
                (
                    "md",
                    text_shadow(
                        "0px 1px 1px rgb(0 0 0 / 0.1), 0px 1px 2px rgb(0 0 0 / 0.1), 0px 2px 4px rgb(0 0 0 / 0.1)",
                    ),
                ),
                (
                    "lg",
                    text_shadow(
                        "0px 1px 2px rgb(0 0 0 / 0.1), 0px 3px 2px rgb(0 0 0 / 0.1), 0px 4px 8px rgb(0 0 0 / 0.1)",
                    ),
                ),
            ]),
            blur: map(&[
                ("xs", 4.0),
                ("sm", 8.0),
                ("md", 12.0),
                ("lg", 16.0),
                ("xl", 24.0),
                ("2xl", 40.0),
                ("3xl", 64.0),
                ("", 8.0),
            ]),
            perspective: map(&[
                ("dramatic", 100.0),
                ("near", 300.0),
                ("normal", 500.0),
                ("midrange", 800.0),
                ("distant", 1200.0),
            ]),
            aspect: map(&[("square", 1.0), ("video", 16.0 / 9.0)]),
            ease: map(&[
                ("linear", [0.0, 0.0, 1.0, 1.0]),
                ("in", [0.4, 0.0, 1.0, 1.0]),
                ("out", [0.0, 0.0, 0.2, 1.0]),
                ("in-out", [0.4, 0.0, 0.2, 1.0]),
            ]),
            transition: (150.0, [0.4, 0.0, 0.2, 1.0]),
            tokens: None,
        }
    }
}

/// Why a theme configuration was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeError(pub String);

impl std::fmt::Display for ThemeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ThemeError {}

impl Theme {
    /// Extends the default theme with the Tailwind theme configuration in
    /// `config`. Entries with an existing name replace the default:
    ///
    /// ```json
    /// {
    ///   "colors": { "brand": { "500": "#7c3aed" }, "accent": "#f59e0b" },
    ///   "spacing": 4,
    ///   "breakpoints": { "tablet": 600 },
    ///   "fontFamily": { "display": "Inter" },
    ///   "fontSize": { "huge": [48, 1.1] },
    ///   "fontWeight": { "heavy": 850 },
    ///   "radius": { "card": 14 },
    ///   "shadow": { "card": "0 2px 8px rgb(0 0 0 / 0.12)" },
    ///   "tracking": { "label": 0.08 },
    ///   "leading": { "dense": 1.15 },
    ///   "blur": { "glass": 20 },
    ///   "aspect": { "photo": 1.5 },
    ///   "ease": { "snappy": [0.2, 0, 0, 1] },
    ///   "container": { "content": 680 }
    /// }
    /// ```
    ///
    /// Lengths are in points. Unknown keys and unsupported values are
    /// skipped so the recognized entries still apply.
    ///
    /// # Errors
    ///
    /// Returns an error if `config` is invalid JSON.
    pub fn from_json(config: &str) -> Result<Theme, ThemeError> {
        Self::from_json_lenient(config).map(|(theme, _)| theme)
    }

    /// Like [`Theme::from_json`], with a diagnostic for each skipped entry.
    ///
    /// # Errors
    ///
    /// Returns an error if `config` is invalid JSON.
    pub fn from_json_lenient(config: &str) -> Result<(Theme, Vec<String>), ThemeError> {
        let value: serde_json::Value =
            serde_json::from_str(config).map_err(|e| ThemeError(e.to_string()))?;
        let mut theme = Theme::default();
        let mut ignored = Vec::new();
        theme.extend(&value, &mut ignored);
        Ok((theme, ignored))
    }

    /// Applies Tailwind v4 `@theme` custom properties over the default theme.
    ///
    /// # Errors
    ///
    /// Returns an error for an incomplete block or invalid supported value.
    pub fn from_css(css: &str) -> Result<Self, ThemeError> {
        let mut theme = Self::default();
        let css = strip_comments(css)?;
        let mut rest = css.as_str();
        while let Some((_, block)) = rest.split_once("@theme") {
            let (qualifier, body) = block
                .split_once('{')
                .ok_or_else(|| ThemeError("unclosed @theme block".into()))?;
            let (body, after) = body
                .split_once('}')
                .ok_or_else(|| ThemeError("unclosed @theme block".into()))?;
            rest = after;
            if !matches!(qualifier.trim(), "" | "inline" | "static") {
                continue;
            }
            for entry in css::split_top(body, ';') {
                if let Some((key, value)) = entry.split_once(':') {
                    theme.set_css_variable(key.trim(), value.trim())?;
                }
            }
        }
        theme.breakpoints.sort_by(|a, b| a.1.total_cmp(&b.1));
        Ok(theme)
    }

    fn set_css_variable(&mut self, key: &str, value: &str) -> Result<(), ThemeError> {
        let bad = || ThemeError(format!("invalid @theme value for {key}: {value}"));
        let length = || css::length(value).ok_or_else(bad);
        let number = || css::number(value).ok_or_else(bad);
        let Some(key) = key.strip_prefix("--") else {
            return Ok(());
        };
        if key == "spacing" {
            self.spacing = length()?;
            return Ok(());
        }
        let Some((kind, name)) = key.split_once('-') else {
            return Ok(());
        };
        match kind {
            "color" => {
                self.colors
                    .insert(name.into(), css::color(value).ok_or_else(bad)?);
            }
            "breakpoint" => {
                let points = length()?;
                self.breakpoints
                    .retain(|(existing, ..)| existing.as_ref() != name);
                self.breakpoints
                    .push((name.into(), points, value.ends_with("rem")));
            }
            "container" => {
                self.containers.insert(name.into(), length()?);
            }
            "radius" => {
                self.radius.insert(name.into(), length()?);
            }
            "blur" => {
                self.blur.insert(name.into(), length()?);
            }
            "font" => {
                if let Some(weight) = name.strip_prefix("weight-") {
                    self.weights
                        .insert(weight.into(), value.parse().map_err(|_| bad())?);
                } else {
                    self.fonts.insert(name.into(), Some(value.into()));
                }
            }
            "text" if !name.contains("--") => {
                self.text.insert(name.into(), (length()?, None));
            }
            "leading" => {
                self.leading.insert(name.into(), number()?);
            }
            "tracking" => {
                let em = css::number(value.strip_suffix("em").unwrap_or(value)).ok_or_else(bad)?;
                self.tracking.insert(name.into(), em);
            }
            "shadow" => {
                self.shadows
                    .insert(name.into(), css::box_shadows(value).ok_or_else(bad)?);
            }
            _ => {}
        }
        Ok(())
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "The parsed theme value is represented in the style unit or weight type."
    )]
    fn extend(&mut self, value: &serde_json::Value, ignored: &mut Vec<String>) {
        use serde_json::Value;
        let Value::Object(root) = value else {
            ignored.push("`tailwind` is not an object".into());
            return;
        };
        let num = |v: &Value, what: &str| -> Result<f32, ThemeError> {
            v.as_f64()
                .map(|n| n as f32)
                .filter(|n| n.is_finite())
                .ok_or_else(|| ThemeError(format!("{what} must be a finite number")))
        };
        let color = |v: &Value, what: &str| -> Result<Color, ThemeError> {
            v.as_str()
                .and_then(css::color)
                .ok_or_else(|| ThemeError(format!("{what} must be a CSS color")))
        };
        // Applies `f` to each entry of section `what`, leaving out (and
        // recording) the ones it cannot read.
        fn each(
            v: &Value,
            what: &str,
            ignored: &mut Vec<String>,
            f: &mut dyn FnMut(&str, &Value) -> Result<(), ThemeError>,
        ) {
            let Value::Object(entries) = v else {
                ignored.push(format!("`{what}` must be an object"));
                return;
            };
            for (name, v) in entries {
                if let Err(e) = f(name, v) {
                    ignored.push(e.0);
                }
            }
        }
        for (key, v) in root {
            match key.as_str() {
                "spacing" | "rem" => match num(v, &format!("`{key}`")) {
                    Ok(n) if key == "spacing" => self.spacing = n,
                    Ok(n) => self.rem = n,
                    Err(e) => ignored.push(e.0),
                },
                "colors" => each(v, "colors", ignored, &mut |name, c| {
                    match c {
                        Value::Object(shades) => {
                            let mut failed = None;
                            for (shade, c) in shades {
                                let what = format!("color `{name}-{shade}`");
                                let key = if shade == "DEFAULT" {
                                    name.to_owned()
                                } else {
                                    format!("{name}-{shade}")
                                };
                                match color(c, &what) {
                                    Ok(c) => {
                                        self.colors.insert(key.into(), c);
                                    }
                                    Err(e) => failed = Some(e),
                                }
                            }
                            return failed.map_or(Ok(()), Err);
                        }
                        c => {
                            let parsed = color(c, &format!("color `{name}`"))?;
                            self.colors.insert(name.into(), parsed);
                        }
                    }
                    Ok(())
                }),
                "breakpoints" => {
                    each(v, "breakpoints", ignored, &mut |name, w| {
                        let w = num(w, &format!("breakpoint `{name}`"))?;
                        self.breakpoints.retain(|(n, ..)| **n != *name);
                        self.breakpoints.push((name.into(), w, false));
                        Ok(())
                    });
                    self.breakpoints.sort_by(|a, b| a.1.total_cmp(&b.1));
                }
                "container" => each(v, "container", ignored, &mut |name, w| {
                    let w = num(w, &format!("container `{name}`"))?;
                    self.containers.insert(name.into(), w);
                    Ok(())
                }),
                "fontSize" => each(v, "fontSize", ignored, &mut |name, size| {
                    let what = format!("font size `{name}`");
                    let entry = match size {
                        Value::Array(a) if a.len() == 2 => {
                            (num(&a[0], &what)?, Some(num(&a[1], &what)?))
                        }
                        v => (num(v, &what)?, None),
                    };
                    self.text.insert(name.into(), entry);
                    Ok(())
                }),
                "fontWeight" => each(v, "fontWeight", ignored, &mut |name, w| {
                    let w = num(w, &format!("font weight `{name}`"))?;
                    self.weights
                        .insert(name.into(), w.clamp(1.0, 1000.0) as u16);
                    Ok(())
                }),
                "fontFamily" => each(v, "fontFamily", ignored, &mut |name, f| {
                    let family = f.as_str().ok_or_else(|| {
                        ThemeError(format!("font family `{name}` must be a string"))
                    })?;
                    self.fonts.insert(name.into(), Some(family.into()));
                    Ok(())
                }),
                "tracking" | "leading" | "radius" | "blur" | "perspective" | "aspect" => {
                    let what = match key.as_str() {
                        "tracking" => "tracking",
                        "leading" => "leading",
                        "radius" => "radius",
                        "blur" => "blur",
                        "perspective" => "perspective",
                        _ => "aspect",
                    };
                    each(v, what, ignored, &mut |name, n| {
                        let n = num(n, &format!("{what} `{name}`"))?;
                        let target = match what {
                            "tracking" => &mut self.tracking,
                            "leading" => &mut self.leading,
                            "radius" => &mut self.radius,
                            "blur" => &mut self.blur,
                            "perspective" => &mut self.perspective,
                            _ => &mut self.aspect,
                        };
                        target.insert(name.into(), n);
                        Ok(())
                    })
                }
                "shadow" | "insetShadow" | "dropShadow" => each(v, key, ignored, &mut |name, s| {
                    let list = s.as_str().and_then(css::box_shadows).ok_or_else(|| {
                        ThemeError(format!("{key} `{name}` must be a CSS box-shadow"))
                    })?;
                    let target = match key.as_str() {
                        "shadow" => &mut self.shadows,
                        "insetShadow" => &mut self.inset_shadows,
                        _ => &mut self.drop_shadows,
                    };
                    target.insert(name.into(), list);
                    Ok(())
                }),
                "ease" => each(v, "ease", ignored, &mut |name, e| {
                    let what = || ThemeError(format!("ease `{name}` must be [x1, y1, x2, y2]"));
                    let Value::Array(a) = e else {
                        return Err(what());
                    };
                    let [x1, y1, x2, y2] = a.as_slice() else {
                        return Err(what());
                    };
                    let points = [
                        num(x1, name)?,
                        num(y1, name)?,
                        num(x2, name)?,
                        num(y2, name)?,
                    ];
                    if !css::valid_cubic_bezier(points) {
                        return Err(ThemeError(format!(
                            "ease `{name}` x coordinates must be in 0..=1"
                        )));
                    }
                    self.ease.insert(name.into(), points);
                    Ok(())
                }),
                other => ignored.push(format!("unknown key `{other}`")),
            }
        }
    }

    /// A color by name (`red-500`, `brand`).
    pub fn color(&self, name: &str) -> Option<Color> {
        self.colors.get(name).copied()
    }

    /// The names of every scale's entries (`red-500`, `lg`, `video`,
    /// `snappy`, ...), sorted and without repeats: what utilities and
    /// breakpoint variants take by name. Tools enumerate the classes a
    /// theme offers with them (the engine's record of Tailwind classes).
    pub fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.breakpoints.iter().map(|(n, ..)| &**n).collect();
        let keys = [
            self.colors.keys().collect::<Vec<_>>(),
            self.containers.keys().collect(),
            self.text.keys().collect(),
            self.weights.keys().collect(),
            self.fonts.keys().collect(),
            self.tracking.keys().collect(),
            self.leading.keys().collect(),
            self.radius.keys().collect(),
            self.shadows.keys().collect(),
            self.inset_shadows.keys().collect(),
            self.drop_shadows.keys().collect(),
            self.text_shadows.keys().collect(),
            self.blur.keys().collect(),
            self.perspective.keys().collect(),
            self.aspect.keys().collect(),
            self.ease.keys().collect(),
        ];
        names.extend(keys.into_iter().flatten().map(|n| &**n));
        names.sort_unstable();
        names.dedup();
        names
    }

    /// The names of the component theme's tokens (`primary`,
    /// `muted-foreground`, `radius`), sorted: what `bg-primary` and
    /// `rounded-(--radius)` name.
    pub fn token_names(&self) -> Vec<&str> {
        let tokens = self.tokens();
        let mut names: Vec<&str> = tokens.names().collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// The design tokens classes name.
    pub(crate) fn tokens(&self) -> &ClassTokens {
        self.tokens.as_deref().unwrap_or(&DEFAULT_TOKENS)
    }

    /// Takes design tokens `theme`, which classes such as `bg-primary`
    /// name. Without them classes name none.
    pub fn set_tokens(&mut self, theme: &crate::style::Tokens) {
        self.tokens = Some(Arc::new(ClassTokens::new(theme)));
    }

    /// The tokens of another theme.
    pub(crate) fn share_tokens(&mut self, from: &Theme) {
        self.tokens = from.tokens.clone();
    }

    /// Replaces the tokens.
    pub(crate) fn replace_tokens(&mut self, tokens: Arc<ClassTokens>) {
        self.tokens = Some(tokens);
    }
}

impl Theme {
    /// Deterministic 64-bit content fingerprint covering all Tailwind theme definitions and design tokens.
    pub fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};

        fn hash_map_unordered(
            acc: &mut rustc_hash::FxHasher,
            entries: impl Iterator<Item = (&'static str, u64)>,
        ) {
            let mut combined: u64 = 0;
            let mut count: u64 = 0;
            for (tag, h) in entries {
                let mut h2 = rustc_hash::FxHasher::default();
                tag.hash(&mut h2);
                h.hash(&mut h2);
                combined = combined.wrapping_add(h2.finish());
                count += 1;
            }
            count.hash(acc);
            combined.hash(acc);
        }

        fn hash_kv<K: Hash>(k: &K, write_v: impl FnOnce(&mut rustc_hash::FxHasher)) -> u64 {
            let mut h = rustc_hash::FxHasher::default();
            k.hash(&mut h);
            write_v(&mut h);
            h.finish()
        }

        let mut h = rustc_hash::FxHasher::default();
        self.spacing.to_bits().hash(&mut h);
        self.rem.to_bits().hash(&mut h);
        self.transition.0.to_bits().hash(&mut h);
        for v in self.transition.1 {
            v.to_bits().hash(&mut h);
        }
        for (name, width, is_rem) in &self.breakpoints {
            name.hash(&mut h);
            width.to_bits().hash(&mut h);
            is_rem.hash(&mut h);
        }
        hash_map_unordered(
            &mut h,
            self.colors
                .iter()
                .map(|(k, c)| ("c", hash_kv(k, |s| c.0.hash(s)))),
        );
        hash_map_unordered(
            &mut h,
            self.containers
                .iter()
                .map(|(k, v)| ("ct", hash_kv(k, |s| v.to_bits().hash(s)))),
        );
        hash_map_unordered(
            &mut h,
            self.text.iter().map(|(k, (sz, lh))| {
                (
                    "tx",
                    hash_kv(k, |s| {
                        sz.to_bits().hash(s);
                        lh.map(f32::to_bits).hash(s);
                    }),
                )
            }),
        );
        hash_map_unordered(
            &mut h,
            self.weights
                .iter()
                .map(|(k, v)| ("w", hash_kv(k, |s| v.hash(s)))),
        );
        hash_map_unordered(
            &mut h,
            self.fonts
                .iter()
                .map(|(k, v)| ("f", hash_kv(k, |s| v.hash(s)))),
        );
        hash_map_unordered(
            &mut h,
            self.tracking
                .iter()
                .map(|(k, v)| ("tr", hash_kv(k, |s| v.to_bits().hash(s)))),
        );
        hash_map_unordered(
            &mut h,
            self.leading
                .iter()
                .map(|(k, v)| ("ld", hash_kv(k, |s| v.to_bits().hash(s)))),
        );
        hash_map_unordered(
            &mut h,
            self.radius
                .iter()
                .map(|(k, v)| ("rd", hash_kv(k, |s| v.to_bits().hash(s)))),
        );
        hash_map_unordered(
            &mut h,
            self.blur
                .iter()
                .map(|(k, v)| ("bl", hash_kv(k, |s| v.to_bits().hash(s)))),
        );
        hash_map_unordered(
            &mut h,
            self.perspective
                .iter()
                .map(|(k, v)| ("ps", hash_kv(k, |s| v.to_bits().hash(s)))),
        );
        hash_map_unordered(
            &mut h,
            self.aspect
                .iter()
                .map(|(k, v)| ("as", hash_kv(k, |s| v.to_bits().hash(s)))),
        );
        hash_map_unordered(
            &mut h,
            self.ease.iter().map(|(k, v)| {
                (
                    "es",
                    hash_kv(k, |s| {
                        for x in v {
                            x.to_bits().hash(s);
                        }
                    }),
                )
            }),
        );
        self.shadows.len().hash(&mut h);
        self.inset_shadows.len().hash(&mut h);
        self.drop_shadows.len().hash(&mut h);
        self.text_shadows.len().hash(&mut h);
        if let Some(tokens) = &self.tokens {
            hash_map_unordered(
                &mut h,
                tokens.colors.iter().map(|(k, c)| {
                    (
                        "tc",
                        hash_kv(k, |s| {
                            Color::from(c.light).0.hash(s);
                            Color::from(c.dark).0.hash(s);
                        }),
                    )
                }),
            );
            hash_map_unordered(
                &mut h,
                tokens
                    .numbers
                    .iter()
                    .map(|(k, n)| ("tn", hash_kv(k, |s| n.to_bits().hash(s)))),
            );
            hash_map_unordered(
                &mut h,
                tokens
                    .fonts
                    .iter()
                    .map(|(k, f)| ("tf", hash_kv(k, |s| f.hash(s)))),
            );
        }
        h.finish()
    }
}

fn strip_comments(mut css: &str) -> Result<String, ThemeError> {
    let mut out = String::with_capacity(css.len());
    while let Some((before, comment)) = css.split_once("/*") {
        out.push_str(before);
        out.push(' ');
        css = comment
            .split_once("*/")
            .ok_or_else(|| ThemeError("unclosed CSS comment".into()))?
            .1;
    }
    out.push_str(css);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_extension() {
        let t = Theme::default();
        assert_eq!(t.color("blue-500"), Some(Color(0x2b7f_ffff)));
        assert_eq!(t.text["sm"], (14.0, Some(1.25 / 0.875)));
        assert_eq!(t.shadows["md"].len(), 2);
        let t = Theme::from_json(
            r##"{ "colors": { "brand": { "500": "#7c3aed", "DEFAULT": "#000" }, "accent": "oklch(70% 0.2 50)" },
                 "breakpoints": { "tablet": 600 }, "spacing": 8 }"##,
        )
        .unwrap();
        assert_eq!(t.color("brand-500"), Some(Color(0x7c3a_edff)));
        assert_eq!(t.color("brand"), Some(Color(0x0000_00ff)));
        assert!(t.color("accent").is_some());
        assert_eq!(t.spacing, 8.0);
        assert_eq!(t.breakpoints[0].0.as_ref(), "tablet");
        assert!(Theme::from_json("not json").is_err());
    }

    #[test]
    fn what_it_cannot_read_is_left_out_entry_by_entry() {
        let (t, ignored) = Theme::from_json_lenient(
            r##"{ "colours": {}, "spacing": 2, "rem": "big",
                 "colors": { "x": "nope", "ok": "#000", "brand": { "500": "#7c3aed", "600": 3 } },
                 "radius": { "card": 14, "pill": "full" }, "ease": "linear", "aspect": 1 }"##,
        )
        .unwrap();
        assert_eq!(t.spacing, 2.0);
        assert!(t.color("ok").is_some());
        assert!(t.color("brand-500").is_some());
        assert!(t.color("x").is_none());
        assert_eq!(t.radius.get("card"), Some(&14.0));
        let mut ignored = ignored;
        ignored.sort();
        let mut expected = vec![
            "unknown key `colours`",
            "`rem` must be a finite number",
            "color `x` must be a CSS color",
            "color `brand-600` must be a CSS color",
            "radius `pill` must be a finite number",
            "`ease` must be an object",
            "`aspect` must be an object",
        ];
        expected.sort();
        assert_eq!(ignored, expected);
        let (_, ignored) = Theme::from_json_lenient("[]").unwrap();
        assert_eq!(ignored, ["`tailwind` is not an object"]);
    }
}

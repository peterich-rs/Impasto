//! Loads shadcn/ui CSS variables into Tailwind design tokens.

use std::sync::LazyLock;

use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::Value as JsonValue;

use crate::style::{Color, Tokens, color::Hsla, geometry::REM_SIZE, tokens::AdaptiveColor};

/// The default light and dark design tokens.
pub const DEFAULT_THEME: &str = include_str!("default-theme.json");

static DEFAULT_TOKENS: LazyLock<Tokens> = LazyLock::new(|| {
    let mut tokens = Tokens::default();
    match apply(&mut tokens, DEFAULT_THEME) {
        Ok(ignored) => debug_assert!(ignored.is_empty(), "{ignored:?}"),
        Err(error) => tracing::error!(%error, "invalid built-in theme"),
    }
    tokens
});

/// A theme file that could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeError(pub String);

impl std::fmt::Display for ThemeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ThemeError {}

/// Loads the built-in tokens with optional JSON overrides.
pub fn tokens_of(json: Option<&str>) -> Result<Tokens, ThemeError> {
    let (tokens, ignored) = read_tokens(json)?;
    for value in ignored {
        tracing::warn!(%value, "ignored theme value");
    }
    Ok(tokens)
}

/// Loads tokens and returns diagnostics for values that could not be used.
pub fn read_tokens(json: Option<&str>) -> Result<(Tokens, Vec<String>), ThemeError> {
    let mut tokens = DEFAULT_TOKENS.clone();
    let ignored = match json {
        Some(json) => apply(&mut tokens, json)?,
        None => Vec::new(),
    };
    Ok((tokens, ignored))
}

/// A CSS color.
fn color(value: &str) -> Option<Hsla> {
    Color::parse(value).map(Hsla::from)
}

/// Whether `value` is written as a color, which a theme means as one: a hex
/// color, a CSS color function or a `var()` alone. A value of no kind a
/// token has (a shadow, a length in `em`) is not.
fn written_as_color(value: &str) -> bool {
    let value = value.trim();
    if value.starts_with('#') {
        return true;
    }
    let Some((function, rest)) = value.split_once('(') else {
        return false;
    };
    if !matches!(
        function.trim().to_ascii_lowercase().as_str(),
        "rgb"
            | "rgba"
            | "hsl"
            | "hsla"
            | "hwb"
            | "lab"
            | "lch"
            | "oklab"
            | "oklch"
            | "color"
            | "color-mix"
            | "light-dark"
            | "var"
    ) {
        return false;
    }
    if value.ends_with(')') {
        return true;
    }
    // A shadow may start with a color function. Its next component need
    // not be separated by whitespace, but an attached bare name other than inset
    // cannot follow the color.
    let mut depth = 1;
    for (i, c) in rest.char_indices() {
        depth += match c {
            '(' => 1,
            ')' => -1,
            _ => 0,
        };
        if depth == 0 {
            let suffix = &rest[i + 1..];
            let end = suffix
                .find(|c: char| c.is_ascii() && !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                .unwrap_or(suffix.len());
            let (name, tail) = suffix.split_at(end);
            return name
                .trim_start_matches('-')
                .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || !c.is_ascii())
                && !name.eq_ignore_ascii_case("inset")
                && !tail.starts_with(['(', '\\']);
        }
    }
    true
}

/// A CSS length in points: `0.625rem`, `10px`, `10`.
fn length(value: &str) -> Option<f32> {
    let value = value.trim();
    let (number, scale) = if let Some(n) = value.strip_suffix("rem") {
        (n, REM_SIZE.0)
    } else if let Some(n) = value.strip_suffix("px") {
        (n, 1.0)
    } else {
        (value, 1.0)
    };
    number
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite())
        .map(|n| n * scale)
}

/// The family of a CSS `font-family` list that the platform draws with:
/// its first, unquoted (`None`: a generic family, the system's font).
fn font_family(value: &str) -> Option<&str> {
    let first = value.split(',').next()?.trim().trim_matches(['"', '\'']);
    let generic = matches!(
        first,
        "" | "sans-serif"
            | "serif"
            | "system-ui"
            | "ui-sans-serif"
            | "ui-serif"
            | "-apple-system"
            | "BlinkMacSystemFont"
    );
    (!generic).then_some(first)
}

/// Applies theme file `json` (shadcn's `cssVars`) over `tokens`.
fn apply(tokens: &mut Tokens, json: &str) -> Result<Vec<String>, ThemeError> {
    let base = tokens.clone();
    apply_onto(tokens, &base, json)
}

/// Sets the tokens of theme file `json` in `tokens`; a color it names and
/// does not set is `base`'s. Returns what it left out.
fn apply_onto(tokens: &mut Tokens, base: &Tokens, json: &str) -> Result<Vec<String>, ThemeError> {
    let value: JsonValue =
        serde_json::from_str(json).map_err(|e| ThemeError(format!("not JSON: {e}")))?;
    let mut ignored = Vec::new();
    match value.get("cssVars") {
        Some(vars) if vars.is_object() => apply_css_vars(tokens, base, vars, &mut ignored),
        Some(_) => ignored.push("cssVars: expected an object".into()),
        None => ignored.push("no shadcn `{ \"cssVars\": { ... } }`".into()),
    }
    Ok(ignored)
}

/// Applies shadcn's `cssVars`: `theme`'s values in both appearances,
/// `light`'s in the light one (and the dark one when `dark` leaves them
/// out), `dark`'s in the dark one. A color may name another
/// (`var(--ring)`, in `color-mix()` too) of the same appearance: the
/// file's or the one under it. Values of no kind a token has (shadows,
/// letter spacing) are left out, as they are of no Tailwind utility Impasto
/// draws with a token. A value written as a color that is none is left
/// out, and one that is no color where the other appearance has a color
/// gives way to that color; both are listed in `ignored`.
fn apply_css_vars(tokens: &mut Tokens, base: &Tokens, vars: &JsonValue, ignored: &mut Vec<String>) {
    let mut section = |name: &str| -> FxHashMap<String, String> {
        let Some(v) = vars.get(name) else {
            return FxHashMap::default();
        };
        let JsonValue::Object(fields) = v else {
            ignored.push(format!("cssVars.{name}: expected an object"));
            return FxHashMap::default();
        };
        let mut out = FxHashMap::default();
        for (key, value) in fields {
            match value {
                JsonValue::Null => {}
                JsonValue::String(s) => {
                    out.insert(key.clone(), s.clone());
                }
                JsonValue::Number(n) => {
                    out.insert(key.clone(), n.to_string());
                }
                v => ignored.push(format!(
                    "cssVars.{name}.{key}: expected a CSS value, got {v}"
                )),
            }
        }
        out
    };
    let (both, light, dark) = (section("theme"), section("light"), section("dark"));
    let mut light_vars = both;
    light_vars.extend(light.iter().map(|(k, v)| (k.clone(), v.clone())));
    let mut dark_vars = light_vars.clone();
    dark_vars.extend(dark.iter().map(|(k, v)| (k.clone(), v.clone())));

    let mut names: Vec<&String> = light_vars.keys().chain(dark.keys()).collect();
    names.sort();
    names.dedup();
    for name in names {
        let resolve = |vars: &FxHashMap<String, String>, dark: bool| {
            let lookup = |key: &str| {
                vars.get(key)
                    .cloned()
                    .or_else(|| {
                        base.color(key).map(|c| {
                            format!(
                                "#{:08x}",
                                Color::from(if dark { c.dark } else { c.light }).0
                            )
                        })
                    })
                    .or_else(|| base.number(key).map(|n| format!("{n}px")))
                    .or_else(|| base.font(key).map(|name| name.to_string()))
            };
            resolve_value(name, &lookup, &mut FxHashSet::default(), 32)
        };
        let (light, dark) = match (resolve(&light_vars, false), resolve(&dark_vars, true)) {
            (Ok(light), Ok(dark)) => (light, dark),
            (Err(e), _) | (_, Err(e)) => {
                ignored.push(e.0);
                continue;
            }
        };
        let preferred = dark.as_deref().or(light.as_deref());
        if name.starts_with("font-") {
            if let Some(family) = preferred.and_then(font_family) {
                tokens.set_font(name, family);
            }
            continue;
        }
        let (light, dark) = (
            light.as_deref().and_then(color),
            dark.as_deref().and_then(color),
        );
        match (light, dark) {
            (Some(l), Some(d)) => tokens.set_color(name, AdaptiveColor { light: l, dark: d }),
            (Some(c), None) | (None, Some(c)) => {
                // Set in one appearance only, the color is both's; given in
                // the other too, that value is no color.
                let (other, vars) = match light {
                    Some(_) => ("dark", &dark_vars),
                    None => ("light", &light_vars),
                };
                if let Some(v) = vars.get(name) {
                    ignored.push(format!(
                        "`{name}`: {v} is no color in the {other} appearance"
                    ));
                }
                tokens.set_color(name, c.into());
            }
            (None, None) => {
                if let Some(n) = preferred.and_then(length) {
                    tokens.set_number(name, n);
                    continue;
                }
                let mut given: Vec<&String> = [light_vars.get(name), dark_vars.get(name)]
                    .into_iter()
                    .flatten()
                    .collect();
                given.dedup();
                for v in given.into_iter().filter(|v| written_as_color(v)) {
                    ignored.push(format!("`{name}`: {v} is no color"));
                }
            }
        }
    }
}

/// Substitutes variables before parsing their resulting CSS values.
fn resolve_value(
    name: &str,
    lookup: &impl Fn(&str) -> Option<String>,
    seen: &mut FxHashSet<String>,
    depth: u8,
) -> Result<Option<String>, ThemeError> {
    let Some(value) = lookup(name) else {
        return Ok(None);
    };
    if !seen.insert(name.into()) {
        return Err(ThemeError(format!("`{name}` names itself")));
    }
    let result = substitute(&value, lookup, seen, depth);
    seen.remove(name);
    result
}

fn substitute(
    mut rest: &str,
    lookup: &impl Fn(&str) -> Option<String>,
    seen: &mut FxHashSet<String>,
    depth: u8,
) -> Result<Option<String>, ThemeError> {
    let next_depth = depth
        .checked_sub(1)
        .ok_or_else(|| ThemeError("too many nested CSS variables".into()))?;
    let mut out = String::with_capacity(rest.len());
    while let Some(start) = rest.find("var(") {
        out.push_str(&rest[..start]);
        let inner = &rest[start + 4..];
        let mut nesting = 1;
        let end = inner
            .char_indices()
            .find_map(|(i, c)| {
                nesting += match c {
                    '(' => 1,
                    ')' => -1,
                    _ => 0,
                };
                (nesting == 0).then_some(i)
            })
            .ok_or_else(|| ThemeError("unclosed var()".into()))?;
        let (var, fallback) = match inner[..end].split_once(',') {
            Some((v, f)) => (v.trim(), Some(f.trim())),
            None => (inner[..end].trim(), None),
        };
        let Some(var) = var.strip_prefix("--") else {
            return Err(ThemeError("var() requires a custom property name".into()));
        };
        let replacement = match resolve_value(var, lookup, seen, next_depth)? {
            Some(value) => Some(value),
            None => match fallback {
                Some(fallback) => substitute(fallback, lookup, seen, next_depth)?,
                None => None,
            },
        };
        let Some(replacement) = replacement else {
            return Ok(None);
        };
        out.push_str(&replacement);
        rest = &inner[end + 1..];
        if out.len() + rest.len() > 64 * 1024 {
            return Err(ThemeError("expanded CSS variable is too long".into()));
        }
    }
    out.push_str(rest);
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::tailwind::{self, Theme};

    #[test]
    fn default_and_overlaid_css_vars_feed_tailwind() {
        let (defaults, ignored) = read_tokens(None).unwrap();
        assert!(ignored.is_empty());
        let background = defaults.color("background").unwrap();
        assert_ne!(background.light, background.dark);

        let (tokens, ignored) = read_tokens(Some(
            r##"{
            "cssVars": {
                "theme": { "base-radius": "0.75rem", "radius": "var(--missing, var(--base-radius))", "brand": "#f00", "alias": "var(--brand)",
                    "tint": "color-mix(in srgb, var(--alias), #000)" },
                "dark": { "brand": "#00f" }
            }
        }"##,
        ))
        .unwrap();
        assert!(ignored.is_empty(), "{ignored:?}");
        assert_eq!(tokens.number("radius"), Some(12.0));
        let tint = tokens.color("tint").unwrap();
        assert_eq!(Color::from(tint.light), Color(0x8000_00ff));
        assert_eq!(Color::from(tint.dark), Color(0x0000_80ff));

        let mut tailwind = tailwind::Tailwind::new();
        tailwind.set_tokens(&tokens);
        let list = tailwind.classes("bg-tint rounded-(--radius)");
        assert!(list.unknown().is_empty());
        assert_ne!(list.deps() & tailwind::deps::THEME, 0);
    }

    #[test]
    fn css_theme_extends_the_tailwind_palette_and_spacing() {
        let theme = Theme::from_css(
            "@theme { /* brand */ --color-fern: oklch(0.6 0.12 145); --spacing: 5px;
                --radius-card: 0.75rem; --breakpoint-tablet: 40rem; }",
        )
        .unwrap();
        assert_eq!(
            theme.color("fern"),
            crate::style::css::parse_color("oklch(0.6 0.12 145)")
        );
        let list = tailwind::parse(&theme, "p-2 bg-fern tablet:rounded-card");
        assert!(list.unknown().is_empty());
        assert_ne!(list.deps() & tailwind::deps::WIDTH, 0);
    }
}

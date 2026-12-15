//! Tailwind token cache, variant splitting, and class string parsing.

use super::*;

/// The greatest number of parsed class tokens kept before the cache is cleared.
pub(super) const TOKEN_CACHE: usize = 4096;

/// Parsed class tokens shared by class strings of one engine.
#[derive(Debug, Default)]
pub(super) struct TokenCache {
    pub(super) entries: FxHashMap<Box<str>, Option<Token>>,
}

impl TokenCache {
    fn parse(&mut self, theme: &Theme, token: &str) -> Option<Token> {
        if let Some(parsed) = self.entries.get(token) {
            return parsed.clone();
        }
        let parsed = parse_token(theme, token);
        if self.entries.len() >= TOKEN_CACHE {
            self.entries.clear();
        }
        self.entries.insert(token.into(), parsed.clone());
        parsed
    }

    /// Token values changed under the same names: entries that cannot
    /// substitute them are still valid. Unknown entries are not: they may
    /// be substitutions whose old values did not parse.
    fn retain_token_independent(&mut self) {
        self.entries.retain(|_, parsed| {
            matches!(
                parsed,
                Some(Token::Rule(_) | Token::Group(_) | Token::Ignored)
            )
        });
    }
}

/// The class cache and theme of one engine.
#[derive(Debug, Default)]
pub struct Tailwind {
    theme: Theme,
    cache: FxHashMap<Arc<str>, Rc<ClassList>>,
    recent: Option<(Arc<str>, Rc<ClassList>)>,
    pub(super) token_cache: TokenCache,
}

impl Tailwind {
    /// Classes with the default theme.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a class parser with the built-in light and dark design tokens.
    pub fn with_default_tokens() -> Self {
        let mut tailwind = Self::new();
        if let Ok(tokens) = crate::theme_vars::tokens_of(None) {
            tailwind.set_tokens(&tokens);
        }
        tailwind
    }

    /// Replaces the theme (cached classes are parsed again); the tokens
    /// stay.
    pub fn set_theme(&mut self, mut theme: Theme) {
        theme.share_tokens(&self.theme);
        self.theme = theme;
        self.cache.clear();
        self.recent = None;
        self.token_cache.entries.clear();
    }

    /// Takes design tokens `theme`. Returns which classes
    /// to resolve again: none ([`None`]) when the tokens did not change,
    /// those that name tokens ([`deps::THEME`]) when only their values
    /// did, else all (`u16::MAX`: unknown classes may name new ones).
    pub fn set_tokens(&mut self, theme: &crate::Tokens) -> Option<u16> {
        let tokens = ClassTokens::new(theme);
        let current = self.theme.tokens();
        if *current == tokens {
            return None;
        }
        let changed = if current.same_names(&tokens) {
            self.cache.retain(|_, list| list.deps & deps::THEME == 0);
            self.token_cache.retain_token_independent();
            deps::THEME
        } else {
            self.cache.clear();
            self.token_cache.entries.clear();
            u16::MAX
        };
        self.recent = None;
        self.theme.replace_tokens(Arc::new(tokens));
        Some(changed)
    }

    /// The theme.
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// The parsed form of `classes` (cached by string).
    pub fn classes(&mut self, classes: &str) -> Rc<ClassList> {
        self.get(classes).0
    }

    /// Like [`Tailwind::classes`], and whether `classes` was parsed just
    /// now (to report its unknown classes once).
    pub fn get(&mut self, classes: &str) -> (Rc<ClassList>, bool) {
        if let Some((source, list)) = &self.recent
            && source.as_ref() == classes
        {
            return (Rc::clone(list), false);
        }
        if let Some((source, list)) = self.cache.get_key_value(classes) {
            self.recent = Some((Arc::clone(source), Rc::clone(list)));
            return (Rc::clone(list), false);
        }
        let (source, parsed) = self.parse_and_cache(classes);
        self.recent = Some((source, Rc::clone(&parsed)));
        (parsed, true)
    }

    /// Returns the interned source together with its parsed classes.
    pub fn shared_classes(&mut self, classes: &str) -> (Arc<str>, Rc<ClassList>) {
        if let Some(recent) = &self.recent
            && recent.0.as_ref() == classes
        {
            return recent.clone();
        }
        let shared = match self.cache.get_key_value(classes) {
            Some((source, list)) => (Arc::clone(source), Rc::clone(list)),
            None => self.parse_and_cache(classes),
        };
        self.recent = Some(shared.clone());
        shared
    }

    fn parse_and_cache(&mut self, classes: &str) -> (Arc<str>, Rc<ClassList>) {
        let parsed = Rc::new(parse_with_cache(
            &self.theme,
            classes,
            &mut self.token_cache,
        ));
        // Class strings are static in practice; a bound keeps generated
        // ones (`w-[${n}px]`) from growing the cache forever.
        if self.cache.len() >= 4096 {
            self.cache.clear();
        }
        let source: Arc<str> = Arc::from(classes);
        self.cache.insert(Arc::clone(&source), Rc::clone(&parsed));
        (source, parsed)
    }
}

/// Parses a class string.
pub fn parse(theme: &Theme, classes: &str) -> ClassList {
    parse_tokens(classes, |token| parse_token(theme, token))
}

/// [`parse`] with its tokens shared through `cache`.
fn parse_with_cache(theme: &Theme, classes: &str, cache: &mut TokenCache) -> ClassList {
    parse_tokens(classes, |token| cache.parse(theme, token))
}

fn parse_tokens(classes: &str, mut parse_token: impl FnMut(&str) -> Option<Token>) -> ClassList {
    let mut list = ClassList::default();
    for token in classes.split_ascii_whitespace() {
        match parse_token(token) {
            Some(Token::Rule(rule)) => list.add(rule),
            Some(Token::Themed(rule, dark)) => {
                list.add(rule);
                if let Some(dark) = dark {
                    list.add(*dark);
                }
            }
            Some(Token::Group(name)) => {
                list.tracked |= state::PRESSED | state::HOVERED | state::FOCUS_WITHIN;
                list.groups.push(name);
            }
            Some(Token::Ignored) => {}
            Some(Token::UnknownThemed) => {
                list.deps |= deps::THEME;
                list.unknown.push(token.into());
            }
            None => list.unknown.push(token.into()),
        }
    }
    // Stable: equal ranks keep the order of the string.
    list.rules
        .sort_by(|a, b| (a.important, &a.rank).cmp(&(b.important, &b.rank)));
    list
}

#[derive(Debug, Clone)]
pub(super) enum Token {
    Rule(Rule),
    /// A utility naming theme tokens: one rule, or one per appearance.
    Themed(Rule, Option<Box<Rule>>),
    Group(Box<str>),
    /// Accepted, but has no effect natively (`antialiased`; [`ignored`]).
    Ignored,
    /// A utility naming theme tokens whose substituted values do not parse.
    UnknownThemed,
}

/// `token` split at `:` outside brackets: an iterator over its variants,
/// then the utility.
pub(super) struct VariantSplit<'a> {
    pub(super) utility: &'a str,
    pub(super) variants: Variants<'a>,
    has_variants: bool,
}

pub(super) struct Variants<'a> {
    rest: &'a str,
    done: bool,
}

impl<'a> Iterator for Variants<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let mut depth = 0i32;
        for (i, b) in self.rest.bytes().enumerate() {
            match b {
                b'[' | b'(' => depth += 1,
                b']' | b')' => depth -= 1,
                b':' if depth == 0 => {
                    let part = &self.rest[..i];
                    self.rest = &self.rest[i + 1..];
                    return Some(part);
                }
                _ => {}
            }
        }
        self.done = true;
        Some(self.rest)
    }
}

/// Splits `token` at `:` outside brackets, without collecting the parts.
pub(super) fn split_variants(token: &str) -> VariantSplit<'_> {
    let mut depth = 0i32;
    let mut utility_start = 0;
    for (i, b) in token.bytes().enumerate() {
        match b {
            b'[' | b'(' => depth += 1,
            b']' | b')' => depth -= 1,
            b':' if depth == 0 => utility_start = i + 1,
            _ => {}
        }
    }
    let has_variants = utility_start != 0;
    let variants = if has_variants {
        &token[..utility_start - 1]
    } else {
        ""
    };
    VariantSplit {
        utility: &token[utility_start..],
        variants: Variants {
            rest: variants,
            done: !has_variants,
        },
        has_variants,
    }
}

pub(super) fn parse_token(theme: &Theme, token: &str) -> Option<Token> {
    let split = split_variants(token);
    let mut utility = split.utility;
    // `!p-4` (v3) or `p-4!` (v4): important.
    let mut important = false;
    if let Some(u) = utility.strip_prefix('!') {
        utility = u;
        important = true;
    } else if let Some(u) = utility.strip_suffix('!') {
        utility = u;
        important = true;
    }
    if !split.has_variants {
        if utility == "group" {
            return Some(Token::Group("".into()));
        }
        if let Some(name) = utility.strip_prefix("group/") {
            return Some(Token::Group(name.into()));
        }
    }
    let mut cond = Condition::default();
    let mut rank = Rank::default();
    for v in split.variants {
        rank.add(variant(theme, v, &mut cond)?);
    }
    if ignored(utility) {
        return Some(Token::Ignored);
    }
    if theme.tokens().replaces(utility) {
        return themed(theme, cond, rank, important, utility);
    }
    let Some(decls) = utilities::parse(theme, utility) else {
        return themed(theme, cond, rank, important, utility);
    };
    if cond.pseudo() && cond.pseudo_color(&decls).is_none() {
        return None;
    }
    Some(Token::Rule(Rule {
        cond,
        conditional: false,
        decls: Rc::from(decls),
        rank,
        important,
        theme: false,
    }))
}

/// Utilities whose CSS is a rendering hint or what every native view
/// already is: accepted, and they do nothing (`box-border` is preflight's
/// `box-sizing`, Impasto's only one).
fn ignored(utility: &str) -> bool {
    matches!(
        utility,
        "antialiased"
            | "subpixel-antialiased"
            | "isolation-auto"
            | "appearance-none"
            | "appearance-auto"
            | "will-change-auto"
            | "will-change-scroll"
            | "will-change-contents"
            | "will-change-transform"
    ) || utility
        .strip_prefix("will-change-[")
        .is_some_and(|v| v.len() > 1 && v.ends_with(']'))
}

/// `utility` naming theme tokens (`bg-primary`, `rounded-(--radius)`):
/// parsed with their light and their dark values; two rules of the same
/// rank when those differ, so later utilities still win in both.
fn themed(
    theme: &Theme,
    cond: Condition,
    rank: Rank,
    important: bool,
    utility: &str,
) -> Option<Token> {
    let tokens = theme.tokens();
    let pseudo = Condition {
        placeholder: cond.placeholder,
        selection: cond.selection,
        ..Condition::default()
    };
    // Substituting is what makes the utility theme-dependent; whether the
    // value then parses decides only if it is a rule or an unknown class.
    let dark_only = cond.dark == Some(true);
    let light_substitution = if dark_only {
        None
    } else {
        tokens.substitute(utility, false)
    };
    let dark_substitution = tokens.substitute(utility, true);
    if light_substitution.is_none() && dark_substitution.is_none() {
        return None;
    }
    let parse = |substituted: Option<String>| {
        let decls = utilities::parse(theme, &substituted?)?;
        (!pseudo.pseudo() || pseudo.pseudo_color(&decls).is_some()).then_some(decls)
    };
    let rule = |cond: Condition, decls: Vec<Decl>| Rule {
        cond,
        conditional: false,
        decls: Rc::from(decls),
        rank: rank.clone(),
        important,
        theme: true,
    };
    // `dark:bg-primary` only needs the dark values.
    if dark_only {
        return Some(match parse(dark_substitution) {
            Some(decls) => Token::Themed(rule(cond, decls), None),
            None => Token::UnknownThemed,
        });
    }
    let (Some(light), Some(dark)) = (parse(light_substitution), parse(dark_substitution)) else {
        return Some(Token::UnknownThemed);
    };
    if light == dark {
        return Some(Token::Themed(rule(cond, light), None));
    }
    let mut dark_cond = cond.clone();
    dark_cond.dark = Some(true);
    let mut light_cond = cond;
    light_cond.dark = Some(false);
    Some(Token::Themed(
        rule(light_cond, light),
        Some(Box::new(rule(dark_cond, dark))),
    ))
}

/// Whether `name` names a boolean `data-*` attribute (`data-<name>:`):
/// lower case letters, digits and `-`. Tailwind's `data-[state=open]:`,
/// an attribute's value, is not supported.
pub(super) fn data_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Applies variant `v` to `cond`; returns its place in Tailwind's order.
#[expect(
    clippy::cast_possible_truncation,
    reason = "Breakpoint ranks use integer thousandths and a fixed table of unit ranks."
)]
fn variant(theme: &Theme, v: &str, cond: &mut Condition) -> Option<Key> {
    use state::*;
    let states = |cond: &mut Condition, s: u16| {
        cond.states |= s;
    };
    // Tailwind registers `group-*` first, then the pseudo-elements, then
    // the structural pseudo-classes: later ones win over earlier ones.
    Some(match v {
        "selection" => {
            cond.selection = true;
            rank::SELECTION
        }
        "placeholder" => {
            cond.placeholder = true;
            rank::PLACEHOLDER
        }
        "first" => {
            cond.position |= position::FIRST;
            rank::FIRST
        }
        "last" => {
            cond.position |= position::LAST;
            rank::LAST
        }
        "only" => {
            cond.position |= position::ONLY;
            rank::ONLY
        }
        "odd" => {
            cond.position |= position::ODD;
            rank::ODD
        }
        "even" => {
            cond.position |= position::EVEN;
            rank::EVEN
        }
        "checked" => {
            states(cond, CHECKED);
            rank::CHECKED
        }
        "indeterminate" => {
            states(cond, INDETERMINATE);
            rank::INDETERMINATE
        }
        "selected" => {
            states(cond, SELECTED);
            rank::SELECTED
        }
        "focus-within" => {
            states(cond, FOCUS_WITHIN);
            rank::FOCUS_WITHIN
        }
        "hover" => {
            states(cond, HOVERED);
            rank::HOVER
        }
        "focus" => {
            states(cond, FOCUSED);
            rank::FOCUS
        }
        "focus-visible" => {
            states(cond, FOCUS_VISIBLE);
            rank::FOCUS_VISIBLE
        }
        "active" => {
            states(cond, PRESSED);
            rank::ACTIVE
        }
        "enabled" => {
            cond.not_states |= DISABLED;
            rank::ENABLED
        }
        "disabled" => {
            states(cond, DISABLED);
            rank::DISABLED
        }
        "aria-busy" => {
            states(cond, BUSY);
            rank::ARIA_BUSY
        }
        "aria-checked" => {
            states(cond, CHECKED);
            rank::ARIA_CHECKED
        }
        "aria-expanded" => {
            states(cond, EXPANDED);
            rank::EXPANDED
        }
        "aria-invalid" => {
            states(cond, INVALID);
            rank::ARIA_INVALID
        }
        "aria-pressed" => {
            states(cond, ARIA_PRESSED);
            rank::ARIA_PRESSED
        }
        "aria-selected" => {
            states(cond, SELECTED);
            rank::ARIA_SELECTED
        }
        "motion-safe" => {
            cond.reduce_motion = Some(false);
            rank::MOTION_SAFE
        }
        "motion-reduce" => {
            cond.reduce_motion = Some(true);
            rank::MOTION_REDUCE
        }
        "portrait" => {
            cond.landscape = Some(false);
            rank::PORTRAIT
        }
        "landscape" => {
            cond.landscape = Some(true);
            rank::LANDSCAPE
        }
        "ltr" => {
            cond.rtl = Some(false);
            rank::LTR
        }
        "rtl" => {
            cond.rtl = Some(true);
            rank::RTL
        }
        "dark" => {
            cond.dark = Some(true);
            rank::DARK
        }
        "ios" => {
            cond.platform = Some(Platform::Ios);
            rank::IOS
        }
        "android" => {
            cond.platform = Some(Platform::Android);
            rank::ANDROID
        }
        "web" => {
            cond.platform = Some(Platform::Web);
            rank::WEB
        }
        "pointer-coarse" => {
            cond.pointer = Some(Pointer::Coarse);
            rank::POINTER_COARSE
        }
        "pointer-fine" => {
            cond.pointer = Some(Pointer::Fine);
            rank::POINTER_FINE
        }
        "terminal" => {
            cond.terminal = Some(true);
            rank::TERMINAL
        }
        v => {
            // `data-range-start`: Tailwind 4's boolean form, `[data-range-start]`.
            if let Some(name) = v.strip_prefix("data-").filter(|n| data_name(n)) {
                if !cond.data.iter().any(|d| **d == *name) {
                    cond.data.push(name.into());
                }
                return Some(Key::data(name));
            }
            if let Some(rest) = v.strip_prefix("group-") {
                // `group-hover`, `group-hover/item`.
                let (s, name) = match rest.split_once('/') {
                    Some((s, n)) => (s, n),
                    None => (rest, ""),
                };
                if let Some(data) = s.strip_prefix("data-").filter(|n| data_name(n)) {
                    let entry = cond.group.get_or_insert_with(|| (name.into(), 0));
                    if *entry.0 != *name {
                        return None;
                    }
                    if !cond.group_data.iter().any(|d| **d == *data) {
                        cond.group_data.push(data.into());
                    }
                    let mut group = Rank::default();
                    group.add_group(&Key::data(data), name);
                    return group.first;
                }
                let (bit, inner) = match s {
                    "hover" => (HOVERED, rank::HOVER),
                    "active" => (PRESSED, rank::ACTIVE),
                    "focus" => (FOCUSED, rank::FOCUS),
                    "focus-visible" => (FOCUS_VISIBLE, rank::FOCUS_VISIBLE),
                    "focus-within" => (FOCUS_WITHIN, rank::FOCUS_WITHIN),
                    "disabled" => (DISABLED, rank::DISABLED),
                    "selected" => (SELECTED, rank::SELECTED),
                    "checked" => (CHECKED, rank::CHECKED),
                    "indeterminate" => (INDETERMINATE, rank::INDETERMINATE),
                    "aria-busy" => (BUSY, rank::ARIA_BUSY),
                    "aria-checked" => (CHECKED, rank::ARIA_CHECKED),
                    "aria-expanded" => (EXPANDED, rank::EXPANDED),
                    "aria-invalid" => (INVALID, rank::ARIA_INVALID),
                    "aria-pressed" => (ARIA_PRESSED, rank::ARIA_PRESSED),
                    "aria-selected" => (SELECTED, rank::ARIA_SELECTED),
                    _ => return None,
                };
                let entry = cond.group.get_or_insert_with(|| (name.into(), 0));
                if *entry.0 != *name {
                    return None;
                }
                entry.1 |= bit;
                let mut group = Rank::default();
                group.add_group(&inner, name);
                return group.first;
            }
            if let Some(name) = v.strip_prefix('@') {
                let (max, name) = match name.strip_prefix("max-") {
                    Some(name) => (true, name),
                    None => (false, name.strip_prefix("min-").unwrap_or(name)),
                };
                let width = match name
                    .strip_prefix('[')
                    .and_then(|name| name.strip_suffix(']'))
                {
                    Some(value) => crate::css::length(value)?,
                    None => theme.containers.get(name).copied()?,
                };
                if !width.is_finite() || width < 0.0 {
                    return None;
                }
                let value = (f64::from(width) * 1000.0).round() as i64;
                let slot = if max {
                    &mut cond.max_container
                } else {
                    &mut cond.min_container
                };
                *slot = Some(slot.map_or(
                    width,
                    |old| if max { old.min(width) } else { old.max(width) },
                ));
                return Some(Key {
                    order: if max { rank::MAX } else { rank::MIN },
                    unit: 4,
                    value: if max { value.saturating_neg() } else { value },
                    name: None,
                });
            }
            // Breakpoints: `md:`, `max-md:`, `min-[600px]:`, `max-[600px]:`.
            let (max, name) = match v.strip_prefix("max-") {
                Some(n) => (true, n),
                None => (false, v.strip_prefix("min-").unwrap_or(v)),
            };
            // Tailwind orders breakpoints by their unit's name, then by
            // their value (`max-*` widest first).
            let (width, unit, value) =
                match name.strip_prefix('[').and_then(|n| n.strip_suffix(']')) {
                    Some(arbitrary) => {
                        let arbitrary = arbitrary.trim();
                        let digits = arbitrary
                            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                            .unwrap_or(arbitrary.len());
                        let unit = BREAKPOINT_UNITS
                            .iter()
                            .position(|u| *u == &arbitrary[digits..])?;
                        let value = crate::css::number(&arbitrary[..digits])?;
                        (crate::css::length(arbitrary)?, unit, value)
                    }
                    None => {
                        let b = theme.breakpoints.iter().find(|b| *b.0 == *name)?;
                        match b.2 {
                            true => (b.1, 3, b.1 / theme.rem),
                            false => (b.1, 2, b.1),
                        }
                    }
                };
            if !width.is_finite() || width < 0.0 || !value.is_finite() || value < 0.0 {
                return None;
            }
            let thousandths = (f64::from(value) * 1000.0).round() as i64;
            let key = |order, value| Key {
                order,
                unit: unit as u8,
                value,
                name: None,
            };
            if max {
                cond.max_width = Some(cond.max_width.map_or(width, |w| w.min(width)));
                key(rank::MAX, thousandths.saturating_neg())
            } else {
                cond.min_width = Some(cond.min_width.map_or(width, |w| w.max(width)));
                key(rank::MIN, thousandths)
            }
        }
    })
}

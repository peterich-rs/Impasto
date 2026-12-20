//! Compiled [`ClassList`] storage, cascade application, and merging.

use super::*;

/// Precomputed rule capabilities on [`ClassList`], maintained by [`ClassList::add`]
/// so [`ClassList::apply_with`] skips unnecessary passes and `Parts` allocations.
mod rule_flags {
    pub(super) const DEFAULTS: u8 = 1 << 0;
    pub(super) const PSEUDO: u8 = 1 << 1;
    pub(super) const PARTS: u8 = 1 << 2;
    pub(super) const INTERACTIVE_BG: u8 = 1 << 3;
}

/// A parsed class string.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClassList {
    pub(super) rules: Vec<Rule>,
    /// [`deps`] bits.
    pub(super) deps: u16,
    /// [`state`] bits the platform must report for this view.
    pub(super) tracked: u16,
    state_mask: u16,
    /// [`rule_flags`] bits summarizing declarations and pseudo rules.
    flags: u8,
    /// The view is a `group` (`""`) or named groups (`group/item`).
    pub(super) groups: Vec<Box<str>>,
    /// Classes that are not known utilities.
    pub(super) unknown: Vec<Box<str>>,
}

/// Interaction states do not match a disabled view.
fn normalized(mut rule: Rule) -> Rule {
    if rule.cond.states & state::INTERACTION != 0 {
        rule.cond.not_states |= state::DISABLED;
    }
    rule
}

pub(crate) struct ClassApplication<'a> {
    pub context: &'a Context<'a>,
    pub data: Data<'a>,
    pub theme: &'a Theme,
    pub current: CurrentColor,
    pub resolved_current: Option<Color>,
    pub ch: f32,
}

impl ClassList {
    /// [`deps`] bits.
    #[inline]
    pub fn deps(&self) -> u16 {
        self.deps
    }

    /// [`state`] bits whose changes the platform must report.
    #[inline]
    pub fn tracked_states(&self) -> u16 {
        self.tracked
    }

    /// States that can change the result of resolution.
    pub fn state_mask(&self) -> u16 {
        self.state_mask
    }

    /// Group names this view defines (`""`: an unnamed `group`).
    pub fn groups(&self) -> &[Box<str>] {
        &self.groups
    }

    /// Classes that are not known utilities or variants.
    pub fn unknown(&self) -> &[Box<str>] {
        &self.unknown
    }

    /// Whether an inline-size change crosses any breakpoint this list uses.
    pub fn container_changed(&self, old: Option<f32>, new: Option<f32>) -> bool {
        self.deps & deps::CONTAINER != 0
            && self
                .rules
                .iter()
                .any(|rule| rule.cond.matches_container(old) != rule.cond.matches_container(new))
    }

    /// Whether nothing applies.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Applies the rules matching `cx` to `style` and `props`, then
    /// `inline` (the node's inline style, which only `!` utilities win
    /// over). `currentColor` (a border without a color) is the node's own
    /// text color, else black.
    pub fn apply(
        &self,
        cx: &Context<'_>,
        theme: &Theme,
        style: &mut Style,
        props: &mut ClassProps,
        inline: impl FnOnce(&mut Style),
    ) {
        self.apply_with(
            ClassApplication {
                context: cx,
                data: &no_data,
                theme,
                current: CurrentColor::default(),
                resolved_current: None,
                ch: DEFAULT_CH,
            },
            style,
            props,
            inline,
        );
    }

    /// Applies classes in a tree with its data, inherited color, and font metrics.
    pub(crate) fn apply_with(
        &self,
        application: ClassApplication<'_>,
        style: &mut Style,
        props: &mut ClassProps,
        inline: impl FnOnce(&mut Style),
    ) {
        let ClassApplication {
            context: cx,
            data,
            theme,
            current,
            resolved_current,
            ch,
        } = application;
        let mut parts = (self.flags & rule_flags::PARTS != 0).then(Parts::default);
        let mut important = false;
        let current = if self.deps & deps::CURRENT_COLOR != 0 {
            resolved_current.unwrap_or_else(|| self.current_color(cx, data, current))
        } else {
            Color::BLACK
        };
        if let Some(p) = parts.as_mut() {
            p.current = current;
            p.ch = ch;
        }
        if self.flags & rule_flags::DEFAULTS != 0 {
            for rule in &self.rules {
                if rule.cond.pseudo() || !rule.matches(cx, data) {
                    continue;
                }
                for decl in rule.decls.iter() {
                    match decl {
                        Decl::Default(key, value) => {
                            let _ = style.apply_value(*key, value);
                        }
                        Decl::CurrentColor(key) => style.set_color(*key, current),
                        _ => {}
                    }
                }
            }
        }
        // A background color of an interaction state (`active:bg-*`) hides
        // the gradients unless that state sets one too: drawn over the
        // color, they would hide the feedback (CSS would keep them).
        let track_interactive_bg = self.flags & rule_flags::INTERACTIVE_BG != 0;
        let mut state_background = false;
        let mut state_image = false;
        for rule in &self.rules {
            if rule.cond.pseudo() || !rule.matches(cx, data) {
                continue;
            }
            important |= rule.important;
            for decl in rule.decls.iter() {
                decl.apply(
                    cx.env.dark,
                    rule.important,
                    current,
                    ch,
                    style,
                    props,
                    parts.as_mut(),
                );
            }
            if track_interactive_bg {
                let background = rule.decls.iter().any(Decl::sets_background_color);
                if rule.cond.interactive() {
                    if background {
                        state_background = true;
                        state_image = false;
                    }
                    state_image |= rule.decls.iter().any(Decl::sets_background_image);
                } else if background {
                    // A later rule's color (`dark:bg-*`) is not feedback.
                    state_background = false;
                }
            }
        }
        let state_color = if state_background {
            style.view.background_color
        } else {
            Color::TRANSPARENT
        };
        if self.flags & rule_flags::PSEUDO != 0 {
            // `placeholder:` and `selection:` rules only carry a color.
            for rule in self.rules.iter().filter(|r| r.cond.pseudo()) {
                if !rule.matches(cx, data) {
                    continue;
                }
                if let Some(c) = rule.cond.pseudo_color(&rule.decls) {
                    if rule.cond.placeholder {
                        props.placeholder_color = Some(c);
                    } else {
                        props.selection_color = Some(c);
                    }
                }
            }
        }
        if let Some(p) = parts.as_ref()
            && p.touched != 0
        {
            p.finish(style, props, theme, cx.window, p.touched);
        }
        inline(style);
        if self.deps & deps::CURRENT_COLOR != 0 {
            // What the classes set to `currentColor` inside a value.
            style.apply_current_color(current);
        }
        if important {
            // `!` utilities win over the inline style too, as in CSS. The
            // parts keep every rule's values (a `!scale-*` still composes
            // with a plain `translate-*`); only the groups the important
            // rules touch are written again.
            if let Some(p) = parts.as_mut() {
                p.touched = 0;
                p.transform_parts = 0;
                p.perspective = None;
                p.screen.clear();
            }
            for rule in self
                .rules
                .iter()
                .filter(|r| r.important && !r.cond.pseudo())
            {
                if rule.matches(cx, data) {
                    for decl in rule.decls.iter() {
                        decl.apply(
                            cx.env.dark,
                            rule.important,
                            current,
                            ch,
                            style,
                            props,
                            parts.as_mut(),
                        );
                    }
                }
            }
            if let Some(p) = parts.as_ref()
                && p.touched != 0
            {
                p.finish(style, props, theme, cx.window, p.touched);
            }
            if self.deps & deps::CURRENT_COLOR != 0 {
                style.apply_current_color(current);
            }
        }
        // Unless the inline style replaced the state's color.
        if state_background && !state_image && style.view.background_color == state_color {
            style.clear_background_images();
        }
    }
}

impl ClassList {
    /// CSS's `currentColor` of a node with these classes in `cx`: the text
    /// color of its `!` classes, its inline style, its classes, else the
    /// one it inherits, else black.
    pub(crate) fn current_color(
        &self,
        cx: &Context<'_>,
        data: Data<'_>,
        current: CurrentColor,
    ) -> Color {
        let [plain, important] = self.text_colors(cx, data);
        important
            .or(current.inline)
            .or(plain)
            .or(current.inherited)
            .unwrap_or(Color::BLACK)
    }

    /// The text colors the rules matching `cx` set: the plain ones' and
    /// the `!` ones' (which win over the inline style).
    fn text_colors(&self, cx: &Context<'_>, data: Data<'_>) -> [Option<Color>; 2] {
        let mut out = [None; 2];
        for rule in &self.rules {
            if rule.cond.pseudo() || !rule.matches(cx, data) {
                continue;
            }
            for decl in rule.decls.iter() {
                if let Some(c) = decl.sets_text_color(cx.env.dark) {
                    out[usize::from(rule.important)] = c;
                }
            }
        }
        out
    }

    pub(super) fn add(&mut self, rule: Rule) {
        let mut rule = normalized(rule);
        let conditions = rule.cond.deps();
        rule.conditional = conditions != 0;
        self.deps |= conditions;
        self.state_mask |= rule.cond.states | rule.cond.not_states;
        self.tracked |= rule.cond.states & !(state::DISABLED | state::ACCESSIBILITY);
        if rule.cond.states & state::FOCUS_WITHIN != 0 {
            self.tracked |= state::FOCUS_WITHIN;
        }
        let pseudo = rule.cond.pseudo();
        if pseudo {
            self.flags |= rule_flags::PSEUDO;
        }
        let interactive = !pseudo && rule.cond.interactive();
        for d in rule.decls.iter() {
            self.deps |= d.deps();
            if !pseudo {
                if d.is_default() {
                    self.flags |= rule_flags::DEFAULTS;
                }
                if d.needs_parts() {
                    self.flags |= rule_flags::PARTS;
                }
                if interactive && d.sets_background_color() {
                    self.flags |= rule_flags::INTERACTIVE_BG;
                }
            }
        }
        if rule.theme {
            self.deps |= deps::THEME;
        }
        self.rules.push(rule);
    }

    /// `self`, then `over`: at equal rank `over`'s rules win (the app's
    /// classes on a Rust component).
    pub fn merged(&self, over: &ClassList) -> ClassList {
        let mut list = self.clone();
        for rule in &over.rules {
            list.add(rule.clone());
        }
        list.deps |= over.deps;
        list.groups.extend(over.groups.iter().cloned());
        list.unknown.extend(over.unknown.iter().cloned());
        list.tracked |= over.tracked;
        list.state_mask |= over.state_mask;
        list.rules
            .sort_by(|a, b| (a.important, &a.rank).cmp(&(b.important, &b.rank)));
        list
    }
}

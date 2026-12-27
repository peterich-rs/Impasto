//! Tailwind CSS classes (`class="flex-row gap-4 p-4 bg-white dark:bg-zinc-900"`),
//! resolved in Rust: each distinct class string is parsed once into rules
//! (cached), and applied to a node's style whenever its variants may have
//! changed (appearance, window width, press / hover / focus, group
//! states). JS only passes the string.
//!
//! Utilities later in the string win over earlier ones, so components can
//! take a `class` prop and append it (no `tailwind-merge`). Variant
//! utilities apply after plain ones, ordered by Tailwind's variant order
//! (`hover:` before `active:`, breakpoints ascending, `dark:` last).
//!
//! Each class string is parsed once into rules, cached in an LRU of up to
//! 4096 strings, with what the rules depend on (appearance, window width and
//! height, direction, the node's own states, a group's states, sibling
//! position, reduced motion, and `data-*` attributes). The engine can
//! resolve the class rules again when those inputs change. Defaults apply
//! first, followed by class rules and inline `style`. The theme starts with
//! Tailwind CSS v4 defaults and a palette converted from OKLCH to sRGB.
//! [`Theme::from_json`] reads optional Tailwind theme configuration.

pub(crate) mod palette;
mod theme;
mod utilities;

use std::{rc::Rc, sync::Arc};

pub use self::theme::{ClassTokens, Theme, ThemeError};
use self::utilities::Decl;
use self::utilities::Parts;
use crate::style::{
    PointerEvents,
    geometry::{Points, Size},
    style::{Color, EllipsizeMode, PropertyValue, Style, TextShadow},
};

/// Interaction states a class can depend on (`active:`, `hover:`, ...).
pub mod state {
    /// The view is pressed (`active:`).
    pub const PRESSED: u16 = 1;
    /// A pointer is over the view (`hover:`).
    pub const HOVERED: u16 = 2;
    /// The input has focus (`focus:`).
    pub const FOCUSED: u16 = 4;
    /// The view is disabled (`disabled:`).
    pub const DISABLED: u16 = 8;
    /// The view or a descendant has focus (`focus-within:`).
    pub const FOCUS_WITHIN: u16 = 16;
    /// The view is selected (`selected:`): its
    /// `accessibilityState.selected`, a `Button`'s `selected`. Set by the
    /// core, never reported by the platform.
    pub const SELECTED: u16 = 32;
    /// The view is checked (`checked:`): its `accessibilityState.checked`
    /// (a checkbox, a switch, a radio; not when mixed). Set by the core,
    /// never reported by the platform.
    pub const CHECKED: u16 = 64;
    /// The view is indeterminate (`indeterminate:`): its
    /// `accessibilityState.checked` is mixed (a checkbox that is neither
    /// checked nor unchecked, as CSS's `:indeterminate`). Set by the core,
    /// never reported by the platform.
    pub const INDETERMINATE: u16 = 128;
    /// The view's popup, menu or section is open (`aria-expanded:`): its
    /// `accessibilityState.expanded`, which `Popover` and `Menu` set on
    /// their trigger. Set by the core, never reported by the platform.
    pub const EXPANDED: u16 = 256;
    /// The view is a toggle button that is on (`aria-pressed:`): its
    /// `accessibilityState.pressed` is `true` (not mixed). Not
    /// [`PRESSED`], a press in progress (`active:`). Set by the core,
    /// never reported by the platform.
    pub const ARIA_PRESSED: u16 = 512;
    /// The view is busy (`aria-busy:`): its `accessibilityState.busy`.
    /// Set by the core, never reported by the platform.
    pub const BUSY: u16 = 1024;
    /// The view has the keyboard focus and shows it (`focus-visible:`):
    /// the keyboard moved it there, or it is an input that edits, as CSS's
    /// `:focus-visible`. Set by the core from [`FOCUSED`] and the surface's
    /// input modality (`Core::set_input_modality`), never reported by the
    /// platform.
    pub const FOCUS_VISIBLE: u16 = 2048;
    /// The view's content does not pass the app's checks
    /// (`aria-invalid:`): its `accessibilityState.invalid`. Set by the
    /// core, never reported by the platform.
    pub const INVALID: u16 = 4096;
    /// States that style a pointer or focus interaction.
    pub const INTERACTION: u16 = PRESSED | HOVERED | FOCUSED | FOCUS_WITHIN | FOCUS_VISIBLE;
    /// The states the core sets from the accessibility state, which the
    /// platforms never report.
    pub const ACCESSIBILITY: u16 =
        SELECTED | CHECKED | INDETERMINATE | EXPANDED | ARIA_PRESSED | BUSY | INVALID;
}

/// The view's place among its siblings (`first:`, `odd:`, ...).
pub mod position {
    /// The first child.
    pub const FIRST: u8 = 1;
    /// The last child.
    pub const LAST: u8 = 2;
    /// An odd child (1st, 3rd, ...).
    pub const ODD: u8 = 4;
    /// An even child.
    pub const EVEN: u8 = 8;
    /// The only child.
    pub const ONLY: u8 = 16;
}

/// What resolved classes depend on, so the core knows when to resolve
/// them again.
pub mod deps {
    /// Light or dark appearance.
    pub const DARK: u16 = 1;
    /// The window width (breakpoints, `w-screen`).
    pub const WIDTH: u16 = 2;
    /// The window's orientation or height (`landscape:`, `h-screen`).
    pub const HEIGHT: u16 = 4;
    /// The layout direction.
    pub const RTL: u16 = 8;
    /// The view's own interaction states.
    pub const STATE: u16 = 16;
    /// The states of an ancestor `group`.
    pub const GROUP: u16 = 32;
    /// The position among siblings.
    pub const POSITION: u16 = 64;
    /// The reduce-motion setting.
    pub const MOTION: u16 = 128;
    /// The component theme's tokens (`bg-primary`): parsed again when they
    /// change.
    pub const THEME: u16 = 256;
    /// The text color it inherits (CSS's `currentColor`: a border, an
    /// outline or a ring without a color of its own).
    pub const CURRENT_COLOR: u16 = 512;
    /// The advance of its font's `0` (CSS's `ch`: `max-w-prose`).
    pub const CH: u16 = 1024;
    /// The view's own `data-*` attributes (`data-range-start:`); a group's
    /// are [`GROUP`].
    pub const DATA: u16 = 2048;
    /// The pointer's precision and the terminal (`pointer-fine:`,
    /// `pointer-coarse:`, `terminal:`).
    pub const DEVICE: u16 = 4096;
    /// The platform (`ios:`, `android:`, `web:`).
    pub const PLATFORM: u16 = 8192;
    /// The width of the nearest inline-size container.
    pub const CONTAINER: u16 = 16384;
}

/// CSS's `ch` where no font is known ([`ClassList::apply`]): half a `rem`,
/// so `max-w-prose` is 520 points there.
pub const DEFAULT_CH: f32 = 8.0;

/// What CSS's `currentColor` is for a node: its own text color (its
/// inline style's, else its classes'), else the one it inherits, else
/// black, React Native's default.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct CurrentColor {
    /// The text color the node inherits.
    pub(crate) inherited: Option<Color>,
    /// The color its inline style sets.
    pub(crate) inline: Option<Color>,
}

/// The platform classes run on (`ios:`, `android:`, `web:`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Platform {
    /// iOS and Mac Catalyst.
    #[default]
    Ios,
    /// Android.
    Android,
    /// A web browser.
    Web,
}

/// How precise the primary pointer is (`pointer-fine:`, `pointer-coarse:`),
/// as CSS's `pointer` media feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Pointer {
    /// A finger on a touch screen.
    #[default]
    Coarse,
    /// A mouse or a trackpad: desktop behavior (a desktop OS, a desktop
    /// browser, a terminal).
    Fine,
}

/// The environment variants depend on, set by the engine.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ClassEnvironment {
    /// Dark appearance.
    pub dark: bool,
    /// The platform.
    pub platform: Platform,
    /// The user asked for less motion.
    pub reduce_motion: bool,
    /// The primary pointer's precision.
    pub pointer: Pointer,
    /// Drawn in a terminal (`terminal:`).
    pub terminal: bool,
}

/// What a node's classes are matched against: the core builds it per
/// node; tools resolve classes outside a tree with one of their own.
pub struct Context<'a> {
    /// The nearest inline-size container's content width.
    pub container_width: Option<f32>,
    /// The appearance, platform and motion setting.
    pub env: ClassEnvironment,
    /// The window (root view) size.
    pub window: Size<Points>,
    /// Right-to-left layout.
    pub rtl: bool,
    /// [`state`] bits of the node.
    pub states: u16,
    /// [`position`] bits of the node.
    pub position: u8,
    /// [`state`] bits of the nearest ancestor group with this name (`""`
    /// for unnamed groups).
    pub group: &'a dyn Fn(&str) -> u16,
}

/// Whether the node (`None`) or the nearest ancestor group with this name
/// (`Some`, `""` for unnamed groups) has the boolean `data-*` attribute
/// named (without `data-`): `data-range-start:`, `group-data-range-start:`.
/// Components set them on their parts (`Interactive::project_data`); only
/// the core has them, so they stay out of the public [`Context`].
pub type Data<'a> = &'a dyn Fn(Option<&str>, &str) -> bool;

/// No `data-*` attribute: what classes resolved outside a tree see.
pub fn no_data(_: Option<&str>, _: &str) -> bool {
    false
}

/// Conditions of one rule (all must hold).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Condition {
    dark: Option<bool>,
    min_width: Option<f32>,
    max_width: Option<f32>,
    min_container: Option<f32>,
    max_container: Option<f32>,
    landscape: Option<bool>,
    platform: Option<Platform>,
    rtl: Option<bool>,
    reduce_motion: Option<bool>,
    pointer: Option<Pointer>,
    terminal: Option<bool>,
    /// Required [`state`] bits.
    states: u16,
    /// [`state`] bits that must be off (`enabled:`).
    not_states: u16,
    /// A group name and its required states.
    group: Option<(Box<str>, u16)>,
    /// `data-*` attributes the node must have (`data-<name>:`), by name.
    data: Vec<Box<str>>,
    /// `data-*` attributes the group of [`Condition::group`] must have
    /// (`group-data-<name>:`).
    group_data: Vec<Box<str>>,
    /// Allowed [`position`] bits (any of them).
    position: u8,
    /// Applies to an input's placeholder.
    placeholder: bool,
    /// Applies to the selection (and caret) of an input or selectable text.
    selection: bool,
}

impl Condition {
    fn matches_container(&self, width: Option<f32>) -> bool {
        self.min_container
            .is_none_or(|min| width.is_some_and(|w| w >= min))
            && self
                .max_container
                .is_none_or(|max| width.is_some_and(|w| w < max))
    }

    fn matches(&self, cx: &Context<'_>, data: Data<'_>) -> bool {
        if !self.matches_container(cx.container_width) {
            return false;
        }
        if self.dark.is_some_and(|d| d != cx.env.dark)
            || self.platform.is_some_and(|p| p != cx.env.platform)
            || self.pointer.is_some_and(|p| p != cx.env.pointer)
            || self.terminal.is_some_and(|t| t != cx.env.terminal)
            || self.rtl.is_some_and(|r| r != cx.rtl)
            || self
                .reduce_motion
                .is_some_and(|r| r != cx.env.reduce_motion)
            || self.min_width.is_some_and(|w| cx.window.width.0 < w)
            || self.max_width.is_some_and(|w| cx.window.width.0 >= w)
            || self
                .landscape
                .is_some_and(|l| l != (cx.window.width > cx.window.height))
            || cx.states & self.states != self.states
            || cx.states & self.not_states != 0
        {
            return false;
        }
        if self.position != 0 && cx.position & self.position == 0 {
            return false;
        }
        if !self.data.iter().all(|d| data(None, d)) {
            return false;
        }
        if let Some((name, states)) = &self.group
            && ((cx.group)(name) & states != *states
                || !self.group_data.iter().all(|d| data(Some(name), d)))
        {
            return false;
        }
        true
    }

    /// Applies to a pseudo-element (`placeholder:`, `selection:`): only
    /// its color is read.
    fn pseudo(&self) -> bool {
        self.placeholder || self.selection
    }

    /// The color a pseudo-element rule's `decls` give it: the placeholder's
    /// text color (`placeholder:text-*`), the selection's background, its
    /// highlight (`selection:bg-*`). `None`: the rule sets something else,
    /// which Impasto has no native counterpart for.
    fn pseudo_color(&self, decls: &[Decl]) -> Option<Color> {
        match decls {
            [decl] if self.placeholder => decl.text_color(),
            [decl] if self.selection => decl.background_color(),
            _ => None,
        }
    }

    /// Applies only while the view (or its group) is pressed, hovered or
    /// focused: press feedback.
    fn interactive(&self) -> bool {
        self.states & state::INTERACTION != 0
            || self
                .group
                .as_ref()
                .is_some_and(|(_, states)| states & state::INTERACTION != 0)
    }

    fn deps(&self) -> u16 {
        let mut d = 0;
        if self.dark.is_some() {
            d |= deps::DARK;
        }
        if self.min_width.is_some() || self.max_width.is_some() {
            d |= deps::WIDTH;
        }
        if self.min_container.is_some() || self.max_container.is_some() {
            d |= deps::CONTAINER;
        }
        if self.landscape.is_some() {
            d |= deps::WIDTH | deps::HEIGHT;
        }
        if self.rtl.is_some() {
            d |= deps::RTL;
        }
        if self.reduce_motion.is_some() {
            d |= deps::MOTION;
        }
        if self.pointer.is_some() || self.terminal.is_some() {
            d |= deps::DEVICE;
        }
        if self.platform.is_some() {
            d |= deps::PLATFORM;
        }
        if self.states != 0 || self.not_states != 0 {
            d |= deps::STATE;
        }
        if self.group.is_some() {
            d |= deps::GROUP;
        }
        if !self.data.is_empty() {
            d |= deps::DATA;
        }
        if self.position != 0 {
            d |= deps::POSITION;
        }
        d
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Rule {
    cond: Condition,
    conditional: bool,
    decls: Rc<[Decl]>,
    /// Variant order: plain utilities first, then by Tailwind's order.
    rank: Rank,
    /// `!`: applied after everything else.
    important: bool,
    /// Names theme tokens ([`deps::THEME`]).
    theme: bool,
}

impl Rule {
    fn matches(&self, cx: &Context<'_>, data: Data<'_>) -> bool {
        !self.conditional || self.cond.matches(cx, data)
    }
}

/// One variant's place in Tailwind's variant order (Tailwind sorts the
/// variants it registers, the compound ones by their inner variant and
/// then by their modifier, the breakpoints by unit and then by value).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Key {
    /// The variant's (or for `group-*` the group's) place.
    order: u16,
    /// A breakpoint's unit (its index in [`BREAKPOINT_UNITS`]).
    unit: u8,
    /// A breakpoint's value (thousandths, negated for `max-*`), or a
    /// group's inner variant.
    value: i64,
    /// A group's name (`group-hover/item`), `None` unnamed; a `data-*`
    /// attribute's ([`Key::data`]).
    name: Option<Box<str>>,
}

impl Key {
    const fn new(order: u16) -> Self {
        Self {
            order,
            unit: 0,
            value: 0,
            name: None,
        }
    }

    /// `data-<name>:`'s place: [`rank::DATA`], then by name.
    fn data(name: &str) -> Self {
        Self {
            name: Some(name.into()),
            ..Self::new(rank::DATA)
        }
    }
}

/// Breakpoint units as Tailwind orders them: by their name.
const BREAKPOINT_UNITS: [&str; 4] = ["", "pt", "px", "rem"];

/// Where a rule's variants put it: Tailwind sorts rules by the bit set of
/// their variants' places, so the highest variant decides, then the next
/// highest, and a rule with one more variant comes later. Plain
/// utilities have none and come first.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Rank {
    first: Option<Key>,
    rest: Vec<Key>,
}

impl Rank {
    /// Adds `key`, keeping the keys highest first.
    pub(crate) fn add(&mut self, key: Key) {
        let Some(first) = &mut self.first else {
            self.first = Some(key);
            return;
        };
        let key = match key.cmp(first) {
            std::cmp::Ordering::Greater => std::mem::replace(first, key),
            std::cmp::Ordering::Equal => return,
            std::cmp::Ordering::Less => key,
        };
        if let Err(i) = self.rest.binary_search_by(|k| key.cmp(k)) {
            self.rest.insert(i, key);
        }
    }

    /// The group variant of `inner` (a [`rank`] key) on group `name`.
    pub(crate) fn add_group(&mut self, inner: &Key, name: &str) {
        self.add(Key {
            order: rank::GROUP,
            unit: 0,
            value: inner.order.into(),
            name: (!name.is_empty()).then(|| name.into()),
        });
    }
}

impl From<Key> for Rank {
    fn from(key: Key) -> Self {
        Self {
            first: Some(key),
            rest: Vec::new(),
        }
    }
}

/// The places of the variants (Tailwind's order, as [`variant`] gives
/// them).
pub(crate) mod rank {
    use super::Key;

    /// `group-*`: before the pseudo-elements and `first:` ... `even:`.
    pub(crate) const GROUP: u16 = 1;
    pub(crate) const SELECTION: Key = Key::new(10);
    pub(crate) const PLACEHOLDER: Key = Key::new(11);
    pub(crate) const FIRST: Key = Key::new(20);
    pub(crate) const LAST: Key = Key::new(21);
    pub(crate) const ONLY: Key = Key::new(22);
    pub(crate) const ODD: Key = Key::new(23);
    pub(crate) const EVEN: Key = Key::new(24);
    pub(crate) const CHECKED: Key = Key::new(30);
    pub(crate) const INDETERMINATE: Key = Key::new(31);
    /// Impasto's (Tailwind has `aria-selected:`).
    pub(crate) const SELECTED: Key = Key::new(32);
    pub(crate) const FOCUS_WITHIN: Key = Key::new(33);
    pub(crate) const HOVER: Key = Key::new(34);
    pub(crate) const FOCUS: Key = Key::new(35);
    pub(crate) const FOCUS_VISIBLE: Key = Key::new(36);
    pub(crate) const ACTIVE: Key = Key::new(37);
    pub(crate) const ENABLED: Key = Key::new(38);
    pub(crate) const DISABLED: Key = Key::new(39);
    /// Tailwind's `aria-*` variants come after the pseudo-classes, in the
    /// order of their names.
    pub(crate) const ARIA_BUSY: Key = Key::new(40);
    pub(crate) const ARIA_CHECKED: Key = Key::new(41);
    pub(crate) const EXPANDED: Key = Key::new(42);
    pub(crate) const ARIA_INVALID: Key = Key::new(43);
    pub(crate) const ARIA_PRESSED: Key = Key::new(44);
    pub(crate) const ARIA_SELECTED: Key = Key::new(45);
    /// `data-*`, after `aria-*` as Tailwind registers them, in the order
    /// of their names ([`Key::data`]).
    pub(crate) const DATA: u16 = 46;
    pub(crate) const MOTION_SAFE: Key = Key::new(47);
    pub(crate) const MOTION_REDUCE: Key = Key::new(48);
    /// `max-*` breakpoints, widest first.
    pub(crate) const MAX: u16 = 50;
    /// Breakpoints and `min-*`, narrowest first.
    pub(crate) const MIN: u16 = 51;
    pub(crate) const PORTRAIT: Key = Key::new(60);
    pub(crate) const LANDSCAPE: Key = Key::new(61);
    pub(crate) const LTR: Key = Key::new(62);
    pub(crate) const RTL: Key = Key::new(63);
    pub(crate) const DARK: Key = Key::new(64);
    /// Tailwind's pointer variants, after `dark:` as it registers them.
    pub(crate) const POINTER_COARSE: Key = Key::new(65);
    pub(crate) const POINTER_FINE: Key = Key::new(66);
    /// Impasto's platform variants, after Tailwind's.
    pub(crate) const IOS: Key = Key::new(70);
    pub(crate) const ANDROID: Key = Key::new(71);
    pub(crate) const WEB: Key = Key::new(72);
    pub(crate) const TERMINAL: Key = Key::new(73);
}

/// Node properties classes and styles set: those that are not layout or
/// drawing (the core takes them from the style, [`crate::style::Style`]'s
/// `numberOfLines`, `textOverflow`, `userSelect` and `pointerEvents`, and from
/// the classes for the rest).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClassProps {
    /// `numberOfLines` (`line-clamp-*`, `truncate`); `Some(0)` removes a clamp.
    pub number_of_lines: Option<u32>,
    /// `textOverflow` (`text-ellipsis`, `text-clip`, `truncate`).
    pub ellipsize: Option<EllipsizeMode>,
    /// Replacement glyphs for a clamped text line.
    pub ellipsis: Option<Arc<str>>,
    /// `whitespace-nowrap`, `text-nowrap`, `truncate`: lines never wrap.
    /// Inherited, as CSS's `white-space`: a view's reaches the texts in it.
    pub no_wrap: Option<bool>,
    /// `text-pretty`: lines wrap, and a last line of a word or two takes
    /// words from the lines above. Set with [`Self::no_wrap`].
    pub pretty: bool,
    /// `pointerEvents` (`pointer-events-none` / `-auto`).
    pub pointer_events: Option<PointerEvents>,
    /// `userSelect` (`select-none` / `select-text`; `auto`: none). A
    /// view's reach the texts in it that say none, as CSS's `user-select:
    /// auto` takes its parent's.
    pub selectable: Option<bool>,
    /// `placeholder:text-*` (inputs).
    pub placeholder_color: Option<Color>,
    /// `selection:bg-*`: the highlight of a selection (inputs, selectable
    /// texts).
    pub selection_color: Option<Color>,
    /// `caret-*` (inputs).
    pub caret_color: Option<Color>,
    /// `text-shadow-*` layers beyond the first (drawn as one shadow).
    pub text_shadows: Option<Vec<TextShadow>>,
    /// `space-x-*` / `space-y-*`: margins the view gives its children.
    pub space: Option<Space>,
}

/// `space-x-*` / `space-y-*` (and `-reverse`): the margins a view gives
/// each of its children but the last, as Tailwind CSS's `:where(& >
/// :not(:last-child))`: under the child's own margins, which win.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct Space {
    /// `space-x-*`: the end margin (`margin-inline-end`; the start one
    /// with `space-x-reverse`).
    pub x: Option<PropertyValue>,
    /// `space-y-*`: the bottom margin (`margin-block-end`; the top one
    /// with `space-y-reverse`).
    pub y: Option<PropertyValue>,
    /// `space-x-reverse`.
    pub reverse_x: bool,
    /// `space-y-reverse`.
    pub reverse_y: bool,
    /// The horizontal margins override normal child declarations.
    pub important_x: bool,
    /// The vertical margins override normal child declarations.
    pub important_y: bool,
}

impl Space {
    /// The margins of a child laid out in direction `rtl`: Tailwind's
    /// `margin-inline-end`, the right side left to right and the left side
    /// right to left (the start side when reversed).
    pub(crate) fn apply(&self, style: &mut Style, important: bool, rtl: bool) {
        use crate::style::style::StyleKey as K;
        if let Some(v) = &self.x
            && self.important_x == important
        {
            let (end, start) = if rtl {
                (K::MarginLeft, K::MarginRight)
            } else {
                (K::MarginRight, K::MarginLeft)
            };
            let (key, other) = if self.reverse_x {
                (start, end)
            } else {
                (end, start)
            };
            let _ = style.set_key(other, crate::style::style::StyleValue::Number(0.0));
            let _ = style.apply_value(key, v);
        }
        if let Some(v) = &self.y
            && self.important_y == important
        {
            let key = if self.reverse_y {
                K::MarginTop
            } else {
                K::MarginBottom
            };
            let other = if self.reverse_y {
                K::MarginBottom
            } else {
                K::MarginTop
            };
            let _ = style.set_key(other, crate::style::style::StyleValue::Number(0.0));
            let _ = style.apply_value(key, v);
        }
    }
}

mod class_list;
mod parser;

pub(crate) use class_list::ClassApplication;
pub use class_list::ClassList;
#[cfg(test)]
use parser::{TOKEN_CACHE, Token, split_variants};
pub use parser::{Tailwind, parse};

#[cfg(test)]
mod tests;

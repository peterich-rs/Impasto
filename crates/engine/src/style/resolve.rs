//! Resolves declarations against a layout preset and shares eligible class results.

use std::rc::Rc;

use taffy::{Dimension, LengthPercentage, LengthPercentageAuto, Overflow};

use crate::style::{
    Color, ResizeMode, Style, StylePatch, TextStyle, ViewStyle,
    cache::TwoGenMap,
    style::{AuthoredProperties, EnvVar, StyleKey, apply_direction},
    tailwind::{
        self, ClassApplication, ClassList, ClassProps, Context, CurrentColor, Data, Space, Theme,
        deps,
    },
};

/// Inputs to style resolution that are owned by the caller's tree.
pub struct ResolveContext<'a> {
    pub classes: Context<'a>,
    pub data: Data<'a>,
    pub inherited_color: Option<Color>,
    pub ch: f32,
    pub safe_area: [f32; 4],
    pub titlebar_area: [f32; 4],
    pub keyboard_height: f32,
}

/// The per-node declarations and layout preset.
pub struct ResolveInput<'a> {
    pub preset: &'a Rc<taffy::Style>,
    /// Identifies the layout preset within the cache.
    pub preset_tag: u8,
    pub classes: Option<&'a Rc<ClassList>>,
    pub theme: &'a Theme,
    pub theme_rev: u64,
    pub patches: &'a [&'a StylePatch],
    pub spacing: Option<&'a Space>,
    /// Set for root or Input nodes, adjusted presets, layout insets, and
    /// transient interaction state during a grid pass.
    pub bypass_cache: bool,
}

/// Resolved declarations. Inherited text values stay with the caller.
#[derive(Debug)]
pub struct ResolvedClassStyle {
    pub layout: Rc<taffy::Style>,
    pub view: Option<Rc<ViewStyle>>,
    pub text: Option<Rc<TextStyle>>,
    pub props: Option<Rc<ClassProps>>,
    pub object_fit: Option<ResizeMode>,
    pub z_index: i32,
    pub perspective: Option<crate::style::geometry::Points>,
    pub uses_environment: bool,
    border_hidden: bool,
    outline_hidden: bool,
    authored: AuthoredProperties,
}

impl ResolvedClassStyle {
    /// Whether the cascade supplied this property, including an explicit initial value.
    pub fn was_set(&self, key: StyleKey) -> bool {
        self.authored.contains(key)
    }

    /// Whether the cascade supplied CSS's `perspective` property (including `perspective-none`).
    pub fn was_perspective_set(&self) -> bool {
        self.authored.perspective()
    }

    /// Whether `borderStyle` is `none` or `hidden` (collapsing all border widths to 0).
    pub fn is_border_hidden(&self) -> bool {
        self.border_hidden
    }

    /// Whether `outlineStyle` is `none` or `hidden` (collapsing outline width to 0).
    pub fn is_outline_hidden(&self) -> bool {
        self.outline_hidden
    }

    /// Physical corner mask `[top_left, top_right, bottom_right, bottom_left]`
    /// resolved using this style's layout direction.
    pub fn authored_corners(&self) -> [bool; 4] {
        use StyleKey as K;
        if self.was_set(K::BorderRadius) {
            return [true; 4];
        }
        let rtl = self.layout.direction == taffy::Direction::Rtl;
        let (ts, te, be, bs) = (
            self.was_set(K::BorderTopStartRadius),
            self.was_set(K::BorderTopEndRadius),
            self.was_set(K::BorderBottomEndRadius),
            self.was_set(K::BorderBottomStartRadius),
        );
        let (log_tl, log_tr, log_br, log_bl) = if rtl {
            (te, ts, bs, be)
        } else {
            (ts, te, be, bs)
        };
        [
            self.was_set(K::BorderTopLeftRadius) || log_tl,
            self.was_set(K::BorderTopRightRadius) || log_tr,
            self.was_set(K::BorderBottomRightRadius) || log_br,
            self.was_set(K::BorderBottomLeftRadius) || log_bl,
        ]
    }

    /// Physical border-width mask `[top, right, bottom, left]`
    /// resolved using this style's layout direction.
    pub fn authored_border_widths(&self) -> [bool; 4] {
        use StyleKey as K;
        if self.was_set(K::BorderWidth) {
            return [true; 4];
        }
        let rtl = self.layout.direction == taffy::Direction::Rtl;
        let (start, end) = (
            self.was_set(K::BorderStartWidth),
            self.was_set(K::BorderEndWidth),
        );
        let (log_right, log_left) = if rtl { (start, end) } else { (end, start) };
        [
            self.was_set(K::BorderTopWidth),
            self.was_set(K::BorderRightWidth) || log_right,
            self.was_set(K::BorderBottomWidth),
            self.was_set(K::BorderLeftWidth) || log_left,
        ]
    }

    /// Physical border-color mask `[top, right, bottom, left]`
    /// resolved using this style's layout direction.
    pub fn authored_border_colors(&self) -> [bool; 4] {
        use StyleKey as K;
        if self.was_set(K::BorderColor) {
            return [true; 4];
        }
        let rtl = self.layout.direction == taffy::Direction::Rtl;
        let (start, end) = (
            self.was_set(K::BorderStartColor),
            self.was_set(K::BorderEndColor),
        );
        let (log_right, log_left) = if rtl { (start, end) } else { (end, start) };
        [
            self.was_set(K::BorderTopColor),
            self.was_set(K::BorderRightColor) || log_right,
            self.was_set(K::BorderBottomColor),
            self.was_set(K::BorderLeftColor) || log_left,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ResolvedKey {
    class_ptr: usize,
    preset_ptr: usize,
    preset_tag: u8,
    theme_rev: u64,
    width: Option<u32>,
    container_width: Option<u32>,
    height: Option<u32>,
    states: Option<u16>,
    position: Option<u8>,
    device: Option<(tailwind::Pointer, bool)>,
    platform: Option<tailwind::Platform>,
    dark: bool,
    reduce_motion: bool,
    rtl: bool,
    inherited_color: Option<Color>,
}

impl ResolvedKey {
    fn new(list: &Rc<ClassList>, input: &ResolveInput<'_>, cx: &ResolveContext<'_>) -> Self {
        let has = |bit| list.deps() & bit != 0;
        let Context {
            env,
            window,
            rtl,
            states,
            position,
            ..
        } = cx.classes;
        Self {
            class_ptr: Rc::as_ptr(list) as usize,
            preset_ptr: Rc::as_ptr(input.preset) as usize,
            preset_tag: input.preset_tag,
            theme_rev: input.theme_rev,
            width: has(deps::WIDTH).then(|| window.width.0.to_bits()),
            container_width: cx
                .classes
                .container_width
                .filter(|_| has(deps::CONTAINER))
                .map(f32::to_bits),
            height: has(deps::HEIGHT).then(|| window.height.0.to_bits()),
            states: has(deps::STATE).then_some(states & list.state_mask()),
            position: has(deps::POSITION).then_some(position),
            device: has(deps::DEVICE).then_some((env.pointer, env.terminal)),
            platform: has(deps::PLATFORM).then_some(env.platform),
            dark: has(deps::DARK) && env.dark,
            reduce_motion: has(deps::MOTION) && env.reduce_motion,
            // Physical layout direction is part of the returned Taffy style.
            rtl,
            inherited_color: has(deps::CURRENT_COLOR)
                .then_some(cx.inherited_color)
                .flatten(),
        }
    }
}

#[derive(Debug)]
struct CachedStyle {
    _classes: Rc<ClassList>,
    _preset: Rc<taffy::Style>,
    value: Rc<ResolvedClassStyle>,
}

/// A bounded, per-tree cache. Each entry holds the allocations used by its pointer key.
#[derive(Debug, Default)]
pub struct ResolvedStyleCache {
    entries: TwoGenMap<ResolvedKey, CachedStyle>,
}

impl ResolvedStyleCache {
    /// Drops previously resolved class variants.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Resolves the style and shares results for equivalent eligible requests.
    pub fn resolve(
        &mut self,
        input: ResolveInput<'_>,
        cx: &ResolveContext<'_>,
    ) -> Rc<ResolvedClassStyle> {
        let cacheable = !input.bypass_cache
            && input.spacing.is_none()
            && input.patches.iter().all(|patch| patch.is_empty());
        let entry = input
            .classes
            .filter(|list| cacheable && list.deps() & (deps::GROUP | deps::DATA | deps::CH) == 0);
        let key = entry.map(|list| ResolvedKey::new(list, &input, cx));
        if let Some(cached) = key.and_then(|key| self.entries.get(&key)) {
            return Rc::clone(&cached.value);
        }

        let (style, props) = resolve(&input, cx);
        let reusable = style.direction.is_none() && style.pending.env.is_empty();
        let result = Rc::new(ResolvedClassStyle {
            object_fit: style.object_fit(),
            layout: if style.layout == **input.preset {
                Rc::clone(input.preset)
            } else {
                Rc::new(style.layout)
            },
            view: (style.view != ViewStyle::default()).then(|| Rc::new(style.view)),
            text: (style.text != TextStyle::DEFAULT).then(|| Rc::new(style.text)),
            props: (props != ClassProps::default()).then(|| Rc::new(props)),
            z_index: style.z_index,
            perspective: style.perspective,
            uses_environment: !style.pending.env.is_empty(),
            border_hidden: style.pending.border_hidden,
            outline_hidden: style.pending.outline_hidden,
            authored: style.pending.authored,
        });
        if reusable && let (Some(key), Some(list)) = (key, entry) {
            self.entries.insert(
                key,
                CachedStyle {
                    _classes: Rc::clone(list),
                    _preset: Rc::clone(input.preset),
                    value: Rc::clone(&result),
                },
            );
        }
        result
    }
}

fn resolve(input: &ResolveInput<'_>, cx: &ResolveContext<'_>) -> (Style, ClassProps) {
    let mut style = Style {
        layout: (**input.preset).clone(),
        ..Style::default()
    };
    let mut props = ClassProps::default();
    let inline = if input.patches.is_empty() {
        None
    } else {
        let mut inline_style = Style::default();
        for patch in input.patches {
            patch.apply(&mut inline_style);
        }
        inline_style.text.color
    };
    let color = CurrentColor {
        inherited: cx.inherited_color,
        inline,
    };
    let current = input
        .classes
        .filter(|classes| !input.patches.is_empty() || classes.deps() & deps::CURRENT_COLOR != 0)
        .map_or_else(
            || color.inline.or(color.inherited).unwrap_or(Color::BLACK),
            |classes| classes.current_color(&cx.classes, cx.data, color),
        );
    if let Some(space) = input.spacing {
        space.apply(&mut style, false, cx.classes.rtl);
    }
    for patch in input.patches {
        patch.apply_defaults(&mut style, current);
    }
    let apply_inline = |style: &mut Style| {
        for patch in input.patches {
            patch.apply(style);
        }
        if let Some(space) = input.spacing {
            space.apply(style, true, cx.classes.rtl);
        }
    };
    if let Some(classes) = input.classes {
        classes.apply_with(
            ClassApplication {
                context: &cx.classes,
                data: cx.data,
                theme: input.theme,
                current: color,
                resolved_current: Some(current),
                ch: cx.ch,
            },
            &mut style,
            &mut props,
            apply_inline,
        );
    } else {
        apply_inline(&mut style);
    }
    style.apply_current_color(current);
    style.node_props(&mut props);
    let rtl = style.direction.unwrap_or(cx.classes.rtl);
    apply_direction(&mut style.layout, &mut style.view, &style.logical, rtl);
    apply_environment(&mut style, cx);
    if style.view.overflow_hidden {
        style.layout.overflow = taffy::Point {
            x: Overflow::Hidden,
            y: Overflow::Hidden,
        };
    }
    (style, props)
}

fn apply_environment(style: &mut Style, cx: &ResolveContext<'_>) {
    let value = |var| match var {
        EnvVar::SafeAreaInsetTop => cx.safe_area[0],
        EnvVar::SafeAreaInsetRight => cx.safe_area[1],
        EnvVar::SafeAreaInsetBottom => cx.safe_area[2],
        EnvVar::SafeAreaInsetLeft => cx.safe_area[3],
        EnvVar::KeyboardInsetHeight => cx.keyboard_height,
        EnvVar::TitlebarAreaX => cx.titlebar_area[0],
        EnvVar::TitlebarAreaY => cx.titlebar_area[1],
        EnvVar::TitlebarAreaWidth => cx.titlebar_area[2],
        EnvVar::TitlebarAreaHeight => cx.titlebar_area[3],
    };
    let padding = &mut style.layout.padding;
    for (length, var) in [
        &mut padding.top,
        &mut padding.right,
        &mut padding.bottom,
        &mut padding.left,
    ]
    .into_iter()
    .zip(style.pending.env.padding)
    {
        if let Some(var) = var {
            *length = LengthPercentage::length((length.into_raw().value() + value(var)).max(0.0));
        }
    }
    let margin = &mut style.layout.margin;
    for (length, var) in [
        &mut margin.top,
        &mut margin.right,
        &mut margin.bottom,
        &mut margin.left,
    ]
    .into_iter()
    .zip(style.pending.env.margin)
    {
        if let Some(var) = var {
            *length = LengthPercentageAuto::length(length.into_raw().value() + value(var));
        }
    }
    let inset = &mut style.layout.inset;
    for (length, var) in [
        &mut inset.top,
        &mut inset.right,
        &mut inset.bottom,
        &mut inset.left,
    ]
    .into_iter()
    .zip(style.pending.env.inset)
    {
        if let Some(var) = var {
            *length = LengthPercentageAuto::length(length.into_raw().value() + value(var));
        }
    }
    let size = &mut style.layout.size;
    for (length, var) in [&mut size.width, &mut size.height]
        .into_iter()
        .zip(style.pending.env.size)
    {
        if let Some(var) = var {
            *length = Dimension::length((length.into_raw().value() + value(var)).max(0.0));
        }
    }
    let min_size = &mut style.layout.min_size;
    for (length, var) in [&mut min_size.width, &mut min_size.height]
        .into_iter()
        .zip(style.pending.env.min_size)
    {
        if let Some(var) = var {
            *length =
                LengthPercentageAuto::length((length.into_raw().value() + value(var)).max(0.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{
        StyleValue,
        geometry::size_pt,
        tailwind::{ClassEnvironment, state},
    };

    fn context() -> ResolveContext<'static> {
        ResolveContext {
            classes: Context {
                env: ClassEnvironment::default(),
                window: size_pt(100.0, 200.0),
                rtl: false,
                states: 0,
                position: 0,
                group: &|_| 0,
                container_width: None,
            },
            data: &tailwind::no_data,
            inherited_color: None,
            ch: tailwind::DEFAULT_CH,
            safe_area: [0.0; 4],
            titlebar_area: [0.0; 4],
            keyboard_height: 0.0,
        }
    }

    #[test]
    fn cache_keys_include_the_preset_and_only_the_class_dependencies() {
        let mut cache = ResolvedStyleCache::default();
        let theme = Theme::default();
        let classes = Rc::new(tailwind::parse(
            &theme,
            "w-10 bg-current disabled:opacity-50 md:w-20",
        ));
        let column = Rc::new(Style::default().layout);
        let grid = Rc::new(taffy::Style {
            display: taffy::Display::Grid,
            ..taffy::Style::default()
        });
        let input = |preset, tag, rev| ResolveInput {
            preset,
            preset_tag: tag,
            classes: Some(&classes),
            theme: &theme,
            theme_rev: rev,
            patches: &[],
            spacing: None,
            bypass_cache: false,
        };
        let mut cx = context();
        let first = cache.resolve(input(&column, 1, 1), &cx);
        cx.classes.env.dark = true;
        cx.classes.window.height.0 = 90.0;
        cx.classes.states = state::HOVERED;
        assert!(Rc::ptr_eq(
            &first,
            &cache.resolve(input(&column, 1, 1), &cx)
        ));
        let grid_style = cache.resolve(input(&grid, 2, 1), &cx);
        assert_eq!(grid_style.layout.display, taffy::Display::Grid);
        assert_ne!(first.layout.display, grid_style.layout.display);
        assert!(!Rc::ptr_eq(
            &first,
            &cache.resolve(input(&column, 1, 2), &cx)
        ));

        cx.classes.states = state::DISABLED;
        let disabled = cache.resolve(input(&column, 1, 1), &cx);
        assert_eq!(disabled.view.as_ref().unwrap().opacity, 0.5);
        cx.classes.window.width.0 = 800.0;
        cx.inherited_color = Some(Color(0x9030_a0ff));
        let wide = cache.resolve(input(&column, 1, 1), &cx);
        assert_eq!(wide.layout.size.width, Dimension::length(80.0));
        assert_eq!(
            wide.view.as_ref().unwrap().background_color,
            Color(0x9030_a0ff)
        );
    }

    #[test]
    fn cache_bypasses_node_local_inputs() {
        let mut cache = ResolvedStyleCache::default();
        let theme = Theme::default();
        let preset = Rc::new(Style::default().layout);
        let patch = StylePatch::parse([("opacity", StyleValue::Number(0.5))]).unwrap();
        let cx = context();
        for (text, bypass, patches) in [
            ("flex", true, &[][..]),
            ("flex", false, &[&patch][..]),
            ("group-hover:bg-red-500", false, &[][..]),
            ("data-active:bg-red-500", false, &[][..]),
            ("w-[12ch]", false, &[][..]),
            ("pt-[env(safe-area-inset-top)]", false, &[][..]),
            ("h-[env(titlebar-area-height)]", false, &[][..]),
            ("top-[env(titlebar-area-y)]", false, &[][..]),
        ] {
            let classes = Rc::new(tailwind::parse(&theme, text));
            assert!(classes.unknown().is_empty(), "{text}");
            let input = || ResolveInput {
                preset: &preset,
                preset_tag: 1,
                classes: Some(&classes),
                theme: &theme,
                theme_rev: 0,
                patches,
                spacing: None,
                bypass_cache: bypass,
            };
            let one = cache.resolve(input(), &cx);
            let two = cache.resolve(input(), &cx);
            assert!(!Rc::ptr_eq(&one, &two), "{text}");
        }
    }

    #[test]
    fn titlebar_area_env_resolves_and_clears_on_override() {
        let mut cache = ResolvedStyleCache::default();
        let theme = Theme::default();
        let preset = Rc::new(Style::default().layout);
        let env_patch = StylePatch::parse([
            ("height", StyleValue::Str("env(titlebar-area-height)")),
            ("minHeight", StyleValue::Number(44.0)),
            (
                "paddingLeft",
                StyleValue::Str("calc(env(titlebar-area-x) + 12px)"),
            ),
            ("left", StyleValue::Str("env(titlebar-area-x)")),
            ("width", StyleValue::Str("env(titlebar-area-width)")),
            ("top", StyleValue::Str("env(titlebar-area-y)")),
        ])
        .unwrap();
        let override_patch = StylePatch::parse([
            ("height", StyleValue::Number(52.0)),
            ("left", StyleValue::Null),
        ])
        .unwrap();

        let mut cx = context();
        cx.titlebar_area = [69.0, 0.0, 731.0, 32.0];
        let resolved = cache.resolve(
            ResolveInput {
                preset: &preset,
                preset_tag: 1,
                classes: None,
                theme: &theme,
                theme_rev: 0,
                patches: &[&env_patch],
                spacing: None,
                bypass_cache: false,
            },
            &cx,
        );
        assert!(resolved.uses_environment);
        assert_eq!(resolved.layout.size.height, Dimension::length(32.0));
        assert_eq!(resolved.layout.size.width, Dimension::length(731.0));
        assert_eq!(
            resolved.layout.min_size.height,
            LengthPercentageAuto::length(44.0)
        );
        assert_eq!(resolved.layout.padding.left, LengthPercentage::length(81.0));
        assert_eq!(
            resolved.layout.inset.left,
            LengthPercentageAuto::length(69.0)
        );

        // Mobile / fullscreen zero titlebar contract.
        cx.titlebar_area = [0.0; 4];
        let zeroed = cache.resolve(
            ResolveInput {
                preset: &preset,
                preset_tag: 1,
                classes: None,
                theme: &theme,
                theme_rev: 0,
                patches: &[&env_patch],
                spacing: None,
                bypass_cache: false,
            },
            &cx,
        );
        assert_eq!(zeroed.layout.size.height, Dimension::length(0.0));
        assert_eq!(zeroed.layout.padding.left, LengthPercentage::length(12.0));

        // Dynamic override clears old env slots so future titlebar updates don't overwrite plain styles.
        cx.titlebar_area = [80.0, 0.0, 720.0, 38.0];
        let overridden = cache.resolve(
            ResolveInput {
                preset: &preset,
                preset_tag: 1,
                classes: None,
                theme: &theme,
                theme_rev: 0,
                patches: &[&env_patch, &override_patch],
                spacing: None,
                bypass_cache: false,
            },
            &cx,
        );
        assert_eq!(overridden.layout.size.height, Dimension::length(52.0));
        assert_eq!(overridden.layout.inset.left, LengthPercentageAuto::auto());
    }

    fn resolve_classes(text: &str, rtl: bool, states: u16) -> Rc<ResolvedClassStyle> {
        let mut cache = ResolvedStyleCache::default();
        let theme = Theme::default();
        let preset = Rc::new(Style::default().layout);
        let classes = Rc::new(tailwind::parse(&theme, text));
        assert!(
            classes.unknown().is_empty(),
            "unknown classes in {text:?}: {:?}",
            classes.unknown()
        );
        let mut cx = context();
        cx.classes.rtl = rtl;
        cx.classes.states = states;
        cache.resolve(
            ResolveInput {
                preset: &preset,
                preset_tag: 1,
                classes: Some(&classes),
                theme: &theme,
                theme_rev: 0,
                patches: &[],
                spacing: None,
                bypass_cache: false,
            },
            &cx,
        )
    }

    #[test]
    fn authored_corner_and_border_masks_respect_direction() {
        // Shorthands set all 4 physical entries.
        let all = resolve_classes("rounded-lg border-2 border-red-500", false, 0);
        assert_eq!(all.authored_corners(), [true; 4]);
        assert_eq!(all.authored_border_widths(), [true; 4]);
        assert_eq!(all.authored_border_colors(), [true; 4]);

        // Physical corners.
        for (cls, expected) in [
            ("rounded-tl-md", [true, false, false, false]),
            ("rounded-tr-md", [false, true, false, false]),
            ("rounded-br-md", [false, false, true, false]),
            ("rounded-bl-md", [false, false, false, true]),
        ] {
            let r = resolve_classes(cls, false, 0);
            assert_eq!(r.authored_corners(), expected, "LTR {cls}");
            let r = resolve_classes(cls, true, 0);
            assert_eq!(r.authored_corners(), expected, "RTL {cls}");
        }

        // Logical corners flip between LTR and RTL.
        for (cls, ltr, rtl) in [
            (
                "rounded-ss-md",
                [true, false, false, false],
                [false, true, false, false],
            ),
            (
                "rounded-se-md",
                [false, true, false, false],
                [true, false, false, false],
            ),
            (
                "rounded-ee-md",
                [false, false, true, false],
                [false, false, false, true],
            ),
            (
                "rounded-es-md",
                [false, false, false, true],
                [false, false, true, false],
            ),
            (
                "rounded-s-md",
                [true, false, false, true],
                [false, true, true, false],
            ),
            (
                "rounded-e-md",
                [false, true, true, false],
                [true, false, false, true],
            ),
        ] {
            assert_eq!(
                resolve_classes(cls, false, 0).authored_corners(),
                ltr,
                "LTR {cls}"
            );
            assert_eq!(
                resolve_classes(cls, true, 0).authored_corners(),
                rtl,
                "RTL {cls}"
            );
        }

        // Physical border widths and colors.
        for (cls, expected) in [
            ("border-t-2", [true, false, false, false]),
            ("border-r-2", [false, true, false, false]),
            ("border-b-2", [false, false, true, false]),
            ("border-l-2", [false, false, false, true]),
            ("border-x-2", [false, true, false, true]),
            ("border-y-2", [true, false, true, false]),
        ] {
            assert_eq!(
                resolve_classes(cls, false, 0).authored_border_widths(),
                expected,
                "LTR {cls}"
            );
            assert_eq!(
                resolve_classes(cls, true, 0).authored_border_widths(),
                expected,
                "RTL {cls}"
            );
        }
        for (cls, expected) in [
            ("border-t-red-500", [true, false, false, false]),
            ("border-r-red-500", [false, true, false, false]),
            ("border-b-red-500", [false, false, true, false]),
            ("border-l-red-500", [false, false, false, true]),
            ("border-x-red-500", [false, true, false, true]),
            ("border-y-red-500", [true, false, true, false]),
        ] {
            assert_eq!(
                resolve_classes(cls, false, 0).authored_border_colors(),
                expected,
                "LTR {cls}"
            );
            assert_eq!(
                resolve_classes(cls, true, 0).authored_border_colors(),
                expected,
                "RTL {cls}"
            );
        }

        // Logical border widths and colors flip between LTR and RTL.
        for (cls, ltr, rtl) in [
            (
                "border-s-2",
                [false, false, false, true],
                [false, true, false, false],
            ),
            (
                "border-e-2",
                [false, true, false, false],
                [false, false, false, true],
            ),
        ] {
            assert_eq!(
                resolve_classes(cls, false, 0).authored_border_widths(),
                ltr,
                "LTR {cls}"
            );
            assert_eq!(
                resolve_classes(cls, true, 0).authored_border_widths(),
                rtl,
                "RTL {cls}"
            );
        }
        for (cls, ltr, rtl) in [
            (
                "border-s-red-500",
                [false, false, false, true],
                [false, true, false, false],
            ),
            (
                "border-e-red-500",
                [false, true, false, false],
                [false, false, false, true],
            ),
        ] {
            assert_eq!(
                resolve_classes(cls, false, 0).authored_border_colors(),
                ltr,
                "LTR {cls}"
            );
            assert_eq!(
                resolve_classes(cls, true, 0).authored_border_colors(),
                rtl,
                "RTL {cls}"
            );
        }

        // Unset style reports all false masks.
        let empty = resolve_classes("p-2", false, 0);
        assert_eq!(empty.authored_corners(), [false; 4]);
        assert_eq!(empty.authored_border_widths(), [false; 4]);
        assert_eq!(empty.authored_border_colors(), [false; 4]);
    }

    #[test]
    fn hidden_borders_outlines_and_special_authored_paths() {
        let b_none = resolve_classes("border-none", false, 0);
        assert!(b_none.is_border_hidden());
        assert!(!b_none.is_outline_hidden());
        assert!(b_none.was_set(StyleKey::BorderStyle));

        let o_none = resolve_classes("outline-none", false, 0);
        assert!(o_none.is_outline_hidden());
        assert!(!o_none.is_border_hidden());
        assert!(o_none.was_set(StyleKey::OutlineStyle));

        let bg_none = resolve_classes("bg-none", false, 0);
        assert!(bg_none.was_set(StyleKey::BackgroundImage));

        let active_bg = resolve_classes("active:bg-red-500", false, state::PRESSED);
        assert!(active_bg.was_set(StyleKey::BackgroundImage));

        // Identity StyleDecl::Transform marks StyleKey::Transform authored.
        let mut patch = StylePatch::default();
        let mut style = Style::default();
        patch
            .push(
                &mut style,
                crate::style::StyleDecl::Transform(
                    crate::style::transform::TransformKind::TranslateX,
                    0.0,
                ),
            )
            .unwrap();
        let mut cache = ResolvedStyleCache::default();
        let theme = Theme::default();
        let preset = Rc::new(Style::default().layout);
        let resolved = cache.resolve(
            ResolveInput {
                preset: &preset,
                preset_tag: 1,
                classes: None,
                theme: &theme,
                theme_rev: 0,
                patches: &[&patch],
                spacing: None,
                bypass_cache: false,
            },
            &context(),
        );
        assert!(resolved.was_set(StyleKey::Transform));

        // `color: currentColor` early return still marks StyleKey::Color authored.
        let color_patch = StylePatch::parse([("color", StyleValue::Str("currentColor"))]).unwrap();
        let resolved_color = cache.resolve(
            ResolveInput {
                preset: &preset,
                preset_tag: 1,
                classes: None,
                theme: &theme,
                theme_rev: 0,
                patches: &[&color_patch],
                spacing: None,
                bypass_cache: false,
            },
            &context(),
        );
        assert!(resolved_color.was_set(StyleKey::Color));
    }

    #[test]
    fn perspective_authored_survives_important_transform_pass() {
        use crate::style::geometry::px;

        let plain = resolve_classes("translate-x-4", false, 0);
        assert!(!plain.was_perspective_set());
        assert_eq!(plain.perspective, None);

        let none = resolve_classes("perspective-none", false, 0);
        assert!(none.was_perspective_set());
        assert_eq!(none.perspective, None);

        let combined = resolve_classes("perspective-[500px] !translate-x-4", false, 0);
        assert!(combined.was_perspective_set());
        assert_eq!(combined.perspective, Some(px(500.0)));
        assert!(combined.was_set(StyleKey::Translate));

        let overridden = resolve_classes("perspective-normal !perspective-none", false, 0);
        assert!(overridden.was_perspective_set());
        assert_eq!(overridden.perspective, None);
    }

    #[test]
    fn resolved_style_cache_preserves_hot_entries_across_4100_keys() {
        let mut cache = ResolvedStyleCache::default();
        let theme = Theme::default();
        let preset = Rc::new(Style::default().layout);
        let cx = context();

        let hot_classes = Rc::new(tailwind::parse(&theme, "flex-1 p-4 bg-red-500"));
        let make_input = |rev: u64| ResolveInput {
            preset: &preset,
            preset_tag: 1,
            classes: Some(&hot_classes),
            theme: &theme,
            theme_rev: rev,
            patches: &[],
            spacing: None,
            bypass_cache: false,
        };
        let hot_resolved = cache.resolve(make_input(0), &cx);

        for rev in 1..=4_150u64 {
            let cold = cache.resolve(make_input(rev), &cx);
            assert!(!Rc::ptr_eq(&hot_resolved, &cold));
            if rev % 1024 == 0 {
                let rehit = cache.resolve(make_input(0), &cx);
                assert!(
                    Rc::ptr_eq(&hot_resolved, &rehit),
                    "hot resolved entry was wiped at rev={rev}"
                );
            }
        }
        assert!(cache.entries.len() <= 4096);
        let final_hit = cache.resolve(make_input(0), &cx);
        assert!(
            Rc::ptr_eq(&hot_resolved, &final_hit),
            "hot resolved entry must survive 4,150 distinct keys"
        );
    }
}

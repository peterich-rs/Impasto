use super::{
    Arc, Decl, EllipsizeMode, Filter, FontVariant, GradientKind, GradientSize, K, Keyframes, Part,
    PointerEvents, PropDecl, PropertyValue, Transition, TransitionProps, clamp, deg, filter,
    overflow, percentage, px, setn, sets,
};

macro_rules! declarations {
    (text($key:ident, $value:literal)) => { vec![sets(K::$key, $value)] };
    (number($key:ident, $value:literal)) => { vec![setn(K::$key, $value)] };
    (component($($part:tt)*)) => { vec![Decl::Part(Part::$($part)*)] };
    (outline($style:literal)) => { outline_style($style) };
    (pair($a:ident, $b:ident, $value:literal)) => { vec![sets(K::$a, $value), sets(K::$b, $value)] };
    (single($decl:expr)) => { vec![$decl] };
    (many($($decl:expr),* $(,)?)) => { vec![$($decl),*] };
}

macro_rules! keywords {
    ($($($name:literal)|+ => $kind:ident $declarations:tt),* $(,)?) => {
        pub(super) fn keyword(utility: &str) -> Option<Vec<Decl>> {
            Some(match utility {
                $($($name)|+ => declarations!($kind $declarations),)*
                _ => return None,
            })
        }

        #[cfg(test)]
        const NAMES: &[&str] = &[$($($name),+,)*];
    };
}

/// `outline-<style>`: the style, and a medium width unless a width
/// utility sets one.
fn outline_style(style: &str) -> Vec<Decl> {
    vec![
        sets(K::OutlineStyle, style),
        Decl::Default(K::OutlineWidth, PropertyValue::Points(px(3.0))),
        Decl::CurrentColor(K::OutlineColor),
    ]
}

keywords! {
    // Display and position.
    // A CSS flex container is a row; views without the class keep
    // React Native's column.
    "flex" | "inline-flex" => many(
        sets(K::Display, "flex"),
        Decl::Default(K::FlexDirection, PropertyValue::FlexDirection(taffy::FlexDirection::Row)),
    ),
    // Inside a flex or grid container, which every Impasto parent but a
    // block is, a browser blockifies inline boxes: `inline` and
    // `inline-block` compute to `block` there. (Inside a block there is
    // no inline formatting context: they are blocks too.)
    "block" | "inline-block" | "inline" => text(Display, "block"),
    "flow-root" => text(Display, "flow-root"),
    "box-content" => text(BoxSizing, "content-box"),
    "box-border" => text(BoxSizing, "border-box"),
    "grid" | "inline-grid" => text(Display, "grid"),
    "hidden" => text(Display, "none"),
    "static" => text(Position, "static"),
    "relative" => text(Position, "relative"),
    "absolute" => text(Position, "absolute"),
    "fixed" => text(Position, "fixed"),
    "sticky" => text(Position, "sticky"),
    "visible" => text(Visibility, "visible"),
    "invisible" | "collapse" => text(Visibility, "hidden"),
    "overflow-hidden" | "overflow-clip" | "overflow-x-hidden" | "overflow-y-hidden" => text(Overflow, "hidden"),
    "overflow-visible" => text(Overflow, "visible"),
    // Corner shapes: the names of `corner-shape`'s keywords.
    "corner-squircle" => text(BorderCurve, "continuous"),
    "corner-round" => text(BorderCurve, "circular"),
    // Flexbox.
    "flex-row" => text(FlexDirection, "row"),
    "flex-row-reverse" => text(FlexDirection, "row-reverse"),
    "flex-col" => text(FlexDirection, "column"),
    "flex-col-reverse" => text(FlexDirection, "column-reverse"),
    "flex-wrap" => text(FlexWrap, "wrap"),
    "flex-wrap-reverse" => text(FlexWrap, "wrap-reverse"),
    "flex-nowrap" => text(FlexWrap, "nowrap"),
    "flex-1" => many(
        setn(K::FlexGrow, 1.0),
        setn(K::FlexShrink, 1.0),
        setn(K::FlexBasis, 0.0),
    ),
    "flex-auto" => many(
        setn(K::FlexGrow, 1.0),
        setn(K::FlexShrink, 1.0),
        sets(K::FlexBasis, "auto"),
    ),
    "flex-initial" => many(
        setn(K::FlexGrow, 0.0),
        setn(K::FlexShrink, 1.0),
        sets(K::FlexBasis, "auto"),
    ),
    "flex-none" => many(
        setn(K::FlexGrow, 0.0),
        setn(K::FlexShrink, 0.0),
        sets(K::FlexBasis, "auto"),
    ),
    "grow" => number(FlexGrow, 1.0),
    "shrink" => number(FlexShrink, 1.0),
    // Alignment: each class sets what Tailwind CSS's does (its generated
    // CSS is the reference), and the value means what it means in a
    // browser: `start` / `end` are the writing direction's, `flex-start`
    // / `flex-end` the flex direction's, `normal` CSS's `normal`.
    "justify-start" => text(JustifyContent, "flex-start"),
    "justify-normal" => text(JustifyContent, "normal"),
    "justify-end" => text(JustifyContent, "flex-end"),
    "justify-center" => text(JustifyContent, "center"),
    "justify-between" => text(JustifyContent, "space-between"),
    "justify-around" => text(JustifyContent, "space-around"),
    "justify-evenly" => text(JustifyContent, "space-evenly"),
    "justify-stretch" => text(JustifyContent, "stretch"),
    "justify-items-start" => text(JustifyItems, "start"),
    "justify-items-end" => text(JustifyItems, "end"),
    "justify-items-center" => text(JustifyItems, "center"),
    "justify-items-stretch" => text(JustifyItems, "stretch"),
    "justify-items-normal" => text(JustifyItems, "normal"),
    "justify-self-auto" => text(JustifySelf, "auto"),
    "justify-self-start" => text(JustifySelf, "flex-start"),
    "justify-self-end" => text(JustifySelf, "flex-end"),
    "justify-self-center" => text(JustifySelf, "center"),
    "justify-self-stretch" => text(JustifySelf, "stretch"),
    // CSS's `normal` behaves as `stretch` in flex and grid containers
    // alike; the style's `normal` is also what an unset `alignContent`
    // is, which stays React Native's `flex-start` outside grids
    // (`resolve_normal_alignment`), so the class sets `stretch`.
    "content-normal" => text(AlignContent, "stretch"),
    "content-start" => text(AlignContent, "flex-start"),
    "content-end" => text(AlignContent, "flex-end"),
    "content-center" => text(AlignContent, "center"),
    "content-between" => text(AlignContent, "space-between"),
    "content-around" => text(AlignContent, "space-around"),
    "content-evenly" => text(AlignContent, "space-evenly"),
    "content-stretch" => text(AlignContent, "stretch"),
    "items-start" => text(AlignItems, "flex-start"),
    "items-end" => text(AlignItems, "flex-end"),
    "items-center" => text(AlignItems, "center"),
    "items-baseline" => text(AlignItems, "baseline"),
    "items-stretch" => text(AlignItems, "stretch"),
    "self-auto" => text(AlignSelf, "auto"),
    "self-start" => text(AlignSelf, "flex-start"),
    "self-end" => text(AlignSelf, "flex-end"),
    "self-center" => text(AlignSelf, "center"),
    "self-stretch" => text(AlignSelf, "stretch"),
    "self-baseline" => text(AlignSelf, "baseline"),
    "place-content-center" => pair(AlignContent, JustifyContent, "center"),
    "place-content-start" => pair(AlignContent, JustifyContent, "start"),
    "place-content-end" => pair(AlignContent, JustifyContent, "end"),
    "place-content-between" => pair(AlignContent, JustifyContent, "space-between"),
    "place-content-stretch" => pair(AlignContent, JustifyContent, "stretch"),
    "place-items-center" => pair(AlignItems, JustifyItems, "center"),
    "place-items-start" => pair(AlignItems, JustifyItems, "start"),
    "place-items-end" => pair(AlignItems, JustifyItems, "end"),
    "place-items-stretch" => pair(AlignItems, JustifyItems, "stretch"),
    "place-self-auto" => pair(AlignSelf, JustifySelf, "auto"),
    "place-self-center" => pair(AlignSelf, JustifySelf, "center"),
    "place-self-start" => pair(AlignSelf, JustifySelf, "start"),
    "place-self-end" => many(sets(K::AlignSelf, "end"), sets(K::JustifySelf, "end")),
    "place-self-stretch" => pair(AlignSelf, JustifySelf, "stretch"),
    "grid-flow-row" => text(GridAutoFlow, "row"),
    "grid-flow-col" => text(GridAutoFlow, "column"),
    "grid-flow-dense" | "grid-flow-row-dense" => text(GridAutoFlow, "row dense"),
    "grid-flow-col-dense" => text(GridAutoFlow, "column dense"),
    "col-auto" => text(GridColumn, "auto"),
    "row-auto" => text(GridRow, "auto"),
    "col-span-full" => text(GridColumn, "1 / -1"),
    "row-span-full" => text(GridRow, "1 / -1"),
    "grid-cols-none" => text(GridTemplateColumns, "none"),
    "grid-rows-none" => text(GridTemplateRows, "none"),
    "auto-cols-auto" => text(GridAutoColumns, "auto"),
    "auto-cols-min" => text(GridAutoColumns, "min-content"),
    "auto-cols-max" => text(GridAutoColumns, "max-content"),
    "auto-cols-fr" => text(GridAutoColumns, "minmax(0, 1fr)"),
    "auto-rows-auto" => text(GridAutoRows, "auto"),
    "auto-rows-min" => text(GridAutoRows, "min-content"),
    "auto-rows-max" => text(GridAutoRows, "max-content"),
    "auto-rows-fr" => text(GridAutoRows, "minmax(0, 1fr)"),
    "aspect-auto" => single(Decl::Set(K::AspectRatio, PropertyValue::Default)),
    // Typography.
    "italic" => text(FontStyle, "italic"),
    "not-italic" => text(FontStyle, "normal"),
    "underline" => text(TextDecorationLine, "underline"),
    "line-through" => text(TextDecorationLine, "line-through"),
    "no-underline" => text(TextDecorationLine, "none"),
    "decoration-solid" => text(TextDecorationStyle, "solid"),
    "decoration-double" => text(TextDecorationStyle, "double"),
    "decoration-dotted" => text(TextDecorationStyle, "dotted"),
    "decoration-dashed" => text(TextDecorationStyle, "dashed"),
    "decoration-wavy" => text(TextDecorationStyle, "wavy"),
    "decoration-auto" | "decoration-from-font" => text(TextDecorationThickness, "auto"),
    "underline-offset-auto" => text(TextUnderlineOffset, "auto"),
    "uppercase" => text(TextTransform, "uppercase"),
    "lowercase" => text(TextTransform, "lowercase"),
    "capitalize" => text(TextTransform, "capitalize"),
    "normal-case" => text(TextTransform, "none"),
    "text-left" => text(TextAlign, "left"),
    "text-center" => text(TextAlign, "center"),
    "text-right" => text(TextAlign, "right"),
    "text-justify" => text(TextAlign, "justify"),
    "text-start" => text(TextAlign, "start"),
    "text-end" => text(TextAlign, "end"),
    // `vertical-align` of views and images inside a text (`align-top`,
    // `align-bottom`, `align-sub` and `align-super` are the line box's
    // or the baseline's, which Impasto does not place by).
    "align-baseline" => text(VerticalAlign, "baseline"),
    "align-text-top" => text(VerticalAlign, "text-top"),
    "align-text-bottom" => text(VerticalAlign, "text-bottom"),
    "align-middle" => text(VerticalAlign, "middle"),
    "text-ellipsis" => single(overflow(EllipsizeMode::Tail)),
    "text-clip" => single(overflow(EllipsizeMode::Clip)),
    "truncate" => many(
        clamp(1),
        overflow(EllipsizeMode::Tail),
        Decl::Prop(PropDecl::NoWrap(true)),
        sets(K::Overflow, "hidden"),
    ),
    "whitespace-nowrap" | "text-nowrap" => single(Decl::Prop(PropDecl::NoWrap(true))),
    "text-pretty" => single(Decl::Prop(PropDecl::Pretty)),
    "whitespace-normal" | "text-wrap" | "text-balance" => single(Decl::Prop(PropDecl::NoWrap(false))),
    "line-clamp-none" => single(clamp(0)),
    "@container" => text(ContainerType, "inline-size"),
    // `font-variant-numeric: normal`: the number forms only.
    "normal-nums" => component(FontVariant {
        set: 0,
        clear: !FontVariant::SMALL_CAPS,
    }),
    "small-caps" => component(FontVariant {
        set: FontVariant::SMALL_CAPS,
        clear: 0,
    }),
    "oldstyle-nums" => component(FontVariant {
        set: FontVariant::OLDSTYLE_NUMS,
        clear: FontVariant::LINING_NUMS,
    }),
    "lining-nums" => component(FontVariant {
        set: FontVariant::LINING_NUMS,
        clear: FontVariant::OLDSTYLE_NUMS,
    }),
    "tabular-nums" => component(FontVariant {
        set: FontVariant::TABULAR_NUMS,
        clear: FontVariant::PROPORTIONAL_NUMS,
    }),
    "proportional-nums" => component(FontVariant {
        set: FontVariant::PROPORTIONAL_NUMS,
        clear: FontVariant::TABULAR_NUMS,
    }),
    // Backgrounds.
    "text-inherit" | "text-current" => single(Decl::Set(K::Color, PropertyValue::Default)),
    "bg-none" => component(GradientNone),
    "bg-linear-to-t" | "bg-gradient-to-t" => component(Gradient(GradientKind::Linear { angle: deg(0.0) })),
    "bg-linear-to-r" | "bg-gradient-to-r" => component(Gradient(GradientKind::Linear { angle: deg(90.0) })),
    "bg-linear-to-b" | "bg-gradient-to-b" => component(Gradient(GradientKind::Linear { angle: deg(180.0) })),
    "bg-linear-to-l" | "bg-gradient-to-l" => component(Gradient(GradientKind::Linear { angle: deg(270.0) })),
    "bg-linear-to-tr" | "bg-gradient-to-tr" => single({
        Decl::Part(Part::Gradient(GradientKind::LinearCorner {
            right: true,
            bottom: false,
        }))
    }),
    "bg-linear-to-br" | "bg-gradient-to-br" => single({
        Decl::Part(Part::Gradient(GradientKind::LinearCorner {
            right: true,
            bottom: true,
        }))
    }),
    "bg-linear-to-bl" | "bg-gradient-to-bl" => single({
        Decl::Part(Part::Gradient(GradientKind::LinearCorner {
            right: false,
            bottom: true,
        }))
    }),
    "bg-linear-to-tl" | "bg-gradient-to-tl" => single({
        Decl::Part(Part::Gradient(GradientKind::LinearCorner {
            right: false,
            bottom: false,
        }))
    }),
    "bg-radial" => component(Gradient(GradientKind::Radial {
        circle: false,
        size: GradientSize::FarthestCorner,
        x: percentage(0.5),
        y: percentage(0.5),
    })),
    "bg-conic" => component(Gradient(GradientKind::Conic {
        from: deg(0.0),
        x: percentage(0.5),
        y: percentage(0.5),
    })),
    // Borders and outlines.
    "border-solid" => text(BorderStyle, "solid"),
    "border-dashed" => text(BorderStyle, "dashed"),
    "border-dotted" => text(BorderStyle, "dotted"),
    // `border-style: none`: no border whatever the width utilities.
    "border-none" => text(BorderStyle, "none"),
    "border-hidden" => text(BorderStyle, "hidden"),
    // A style without a width: CSS's initial `medium` width (3px).
    "outline-solid" => outline("solid"),
    "outline-dashed" => outline("dashed"),
    "outline-dotted" => outline("dotted"),
    "outline-none" | "outline-hidden" => text(OutlineStyle, "none"),
    "ring-inset" => component(RingInset),
    // Effects.
    "shadow-none" => component(Shadow(Arc::from([]))),
    "inset-shadow-none" => component(InsetShadow(Arc::from([]))),
    "text-shadow-none" => component(TextShadow(Arc::from([]))),
    "filter-none" => component(FilterNone { backdrop: false }),
    "backdrop-filter-none" => component(FilterNone { backdrop: true }),
    "grayscale" => single(filter(false, 3, Filter::Grayscale(1.0))),
    "invert" => single(filter(false, 5, Filter::Invert(1.0))),
    "sepia" => single(filter(false, 7, Filter::Sepia(1.0))),
    "backdrop-grayscale" => single(filter(true, 3, Filter::Grayscale(1.0))),
    "backdrop-invert" => single(filter(true, 5, Filter::Invert(1.0))),
    "backdrop-sepia" => single(filter(true, 8, Filter::Sepia(1.0))),
    // Transforms.
    "transform-none" => component(TransformNone),
    "translate-none" => component(TranslateNone),
    "scale-none" => component(ScaleNone),
    "rotate-none" => component(RotateNone),
    "backface-hidden" => text(BackfaceVisibility, "hidden"),
    "backface-visible" => text(BackfaceVisibility, "visible"),
    // Impasto composes every transform alike, and flat is the default.
    "transform" | "transform-gpu" | "transform-cpu" | "transform-flat" => many(),
    // Transitions and animations.
    "transition" => component(TransitionProps(
        TransitionProps::COLORS
            | TransitionProps::OPACITY
            | TransitionProps::SHADOW
            | TransitionProps::TRANSFORM,
    )),
    "transition-all" => component(TransitionProps(TransitionProps::ALL)),
    "transition-colors" => component(TransitionProps(TransitionProps::COLORS)),
    "transition-opacity" => component(TransitionProps(TransitionProps::OPACITY)),
    "transition-shadow" => component(TransitionProps(TransitionProps::SHADOW)),
    "transition-transform" => component(TransitionProps(TransitionProps::TRANSFORM)),
    "transition-none" => component(TransitionNone),
    "ease-initial" => component(Ease(Transition::EASE)),
    "animate-spin" => component(Animate(Some(Keyframes::Spin))),
    "animate-ping" => component(Animate(Some(Keyframes::Ping))),
    "animate-pulse" => component(Animate(Some(Keyframes::Pulse))),
    "animate-bounce" => component(Animate(Some(Keyframes::Bounce))),
    "animate-none" => component(Animate(None)),
    // Interactivity.
    "pointer-events-none" => single(Decl::Set(
        K::PointerEvents,
        PropertyValue::PointerEvents(Some(PointerEvents::None)),
    )),
    "pointer-events-auto" => single(Decl::Set(
        K::PointerEvents,
        PropertyValue::PointerEvents(Some(PointerEvents::Auto)),
    )),
    "app-drag" => single(Decl::Set(
        K::AppRegion,
        PropertyValue::AppRegion(crate::style::effects::AppRegion::Drag),
    )),
    "app-no-drag" => single(Decl::Set(
        K::AppRegion,
        PropertyValue::AppRegion(crate::style::effects::AppRegion::NoDrag),
    )),
    "app-region-none" => single(Decl::Set(
        K::AppRegion,
        PropertyValue::AppRegion(crate::style::effects::AppRegion::None),
    )),
    // `user-select` of a text that says `auto` is its parent's: the
    // classes of the views around it reach it (`Core::rebuild_text`).
    "select-none" => single(Decl::Set(K::UserSelect, PropertyValue::OptBool(Some(false)))),
    "select-text" => single(Decl::Set(K::UserSelect, PropertyValue::OptBool(Some(true)))),
    "select-auto" => single(Decl::Set(K::UserSelect, PropertyValue::OptBool(None))),
    "space-x-reverse" => single(Decl::Prop(PropDecl::SpaceReverse(false))),
    "space-y-reverse" => single(Decl::Prop(PropDecl::SpaceReverse(true))),
    // Images.
    "object-contain" => text(ObjectFit, "contain"),
    "object-cover" => text(ObjectFit, "cover"),
    "object-fill" => text(ObjectFit, "fill"),
    "object-none" => text(ObjectFit, "none"),
    "object-scale-down" => text(ObjectFit, "scale-down"),
}

#[cfg(test)]
mod tests {
    use super::super::{Theme, parse};
    use super::NAMES;
    use std::collections::HashSet;

    #[test]
    fn fixed_utilities_and_aliases_resolve() {
        let theme = Theme::default();
        let mut seen = HashSet::new();
        for &name in NAMES {
            assert!(seen.insert(name), "duplicate utility {name}");
            assert!(parse(&theme, name).is_some(), "invalid utility {name}");
        }
    }
}

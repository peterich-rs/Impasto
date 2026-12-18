/// Which TypeScript style interface a property belongs to (each extends
/// the one before: layout, then views, then text or images).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StyleGroup {
    Layout,
    View,
    Text,
    Image,
    Input,
}

/// A style property's TypeScript declaration (`js::style`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct StyleType {
    pub(crate) name: &'static str,
    pub(crate) group: StyleGroup,
    pub(crate) ts: &'static str,
    pub(crate) doc: Option<&'static str>,
}

macro_rules! style_keys {
    ($($key:ident = $name:literal: $group:ident $ts:literal $($doc:literal)?),* $(,)?) => {
        /// The style properties' TypeScript declarations, in order.
        pub(crate) const STYLE_TYPES: &[StyleType] = &[$(StyleType {
            name: $name,
            group: StyleGroup::$group,
            ts: $ts,
            doc: style_keys!(@doc $($doc)?),
        }),*];

        /// A style property, by its React Native name.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum StyleKey {
            $(
                #[doc = concat!("`", $name, "`")]
                $key,
            )*
        }

        impl StyleKey {
            /// All supported keys in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$key,)*];

            /// The key named `name` (React Native's camel case).
            pub fn parse(name: &str) -> Option<StyleKey> {
                Some(match name {
                    $($name => StyleKey::$key,)*
                    "-webkit-app-region" => StyleKey::AppRegion,
                    _ => return None,
                })
            }

            /// The React Native name.
            pub fn name(self) -> &'static str {
                match self {
                    $(StyleKey::$key => $name,)*
                }
            }
        }
    };
    (@doc) => { None };
    (@doc $doc:literal) => { Some($doc) };
}

style_keys! {
    Display = "display": Layout "\"flex\" | \"grid\" | \"block\" | \"flow-root\" | \"none\"" "`flex` lays the children out in a row unless `flexDirection` (or a class) sets a direction, as in CSS; a view that sets no display lays them out in a column.",
    ContainerType = "containerType": Layout "\"normal\" | \"inline-size\"",
    BoxSizing = "boxSizing": Layout "\"border-box\" | \"content-box\"" "The box that width and height include.",
    Position = "position": Layout "\"relative\" | \"absolute\" | \"static\" | \"fixed\" | \"sticky\"" "`static` stays in flow and lets absolute descendants use the nearest positioned ancestor as their containing block. `fixed` lays an element out in its root view and mounts it above that root view's children. `sticky`: in the flow, and while its parent shows it stays `top` (in a horizontal scroll view `left`) from the start of the viewport of the scroll view around it, as far as the end of its parent's content box, or with `bottom` (`right`) at the viewport's end less the inset while its normal place is past it; it draws above its siblings of the same `zIndex`.",
    FlexDirection = "flexDirection": Layout "\"row\" | \"column\" | \"row-reverse\" | \"column-reverse\"",
    FlexWrap = "flexWrap": Layout "\"wrap\" | \"nowrap\" | \"wrap-reverse\"",
    Flex = "flex": Layout "number | \"none\" | \"auto\" | \"initial\" | (string & {})" "CSS's shorthand: `1` is `1 1 0`, `\"none\"` is `0 0 auto`, `\"auto\"` is `1 1 auto`, or grow, shrink and basis written out (`\"2 0 50%\"`).",
    FlexGrow = "flexGrow": Layout "number",
    FlexShrink = "flexShrink": Layout "number",
    FlexBasis = "flexBasis": Layout "DimensionValue | \"min-content\" | \"max-content\" | \"fit-content\"",
    JustifyContent = "justifyContent": Layout "Exclude<Distribute, \"stretch\"> | \"stretch\"",
    AlignItems = "alignItems": Layout "ItemAlign",
    AlignSelf = "alignSelf": Layout "ItemAlign | \"auto\"",
    AlignContent = "alignContent": Layout "Distribute",
    Width = "width": Layout "DimensionValue | EnvValue | \"min-content\" | \"max-content\" | \"fit-content\"",
    Height = "height": Layout "DimensionValue | EnvValue | \"min-content\" | \"max-content\" | \"fit-content\"",
    MinWidth = "minWidth": Layout "LengthValue | EnvValue",
    MinHeight = "minHeight": Layout "LengthValue | EnvValue",
    MaxWidth = "maxWidth": Layout "LengthValue",
    MaxHeight = "maxHeight": Layout "LengthValue",
    AspectRatio = "aspectRatio": Layout "number | \"auto\" | `${number}/${number}` | `${number} / ${number}`" "Width over height: a number (`1.5`) or CSS's ratio (`\"16 / 9\"`); `\"auto\"` is none.",
    Top = "top": Layout "DimensionValue | EnvValue | AnimatedNode" "An animated value only for a `position: \"sticky\"` view: how far from the top of the scroll view's viewport it sticks, following the value (below a header that moves).",
    Right = "right": Layout "DimensionValue | EnvValue",
    Bottom = "bottom": Layout "DimensionValue | EnvValue",
    Left = "left": Layout "DimensionValue | EnvValue | AnimatedNode" "An animated value only for a `position: \"sticky\"` view in a horizontal scroll view, as `top`.",
    Margin = "margin": Layout "DimensionValue | EnvValue",
    MarginHorizontal = "marginHorizontal": Layout "DimensionValue | EnvValue",
    MarginVertical = "marginVertical": Layout "DimensionValue | EnvValue",
    MarginTop = "marginTop": Layout "DimensionValue | EnvValue",
    MarginRight = "marginRight": Layout "DimensionValue | EnvValue",
    MarginBottom = "marginBottom": Layout "DimensionValue | EnvValue",
    MarginLeft = "marginLeft": Layout "DimensionValue | EnvValue",
    Padding = "padding": Layout "LengthValue | EnvValue",
    PaddingHorizontal = "paddingHorizontal": Layout "LengthValue | EnvValue",
    PaddingVertical = "paddingVertical": Layout "LengthValue | EnvValue",
    PaddingTop = "paddingTop": Layout "LengthValue | EnvValue",
    PaddingRight = "paddingRight": Layout "LengthValue | EnvValue",
    PaddingBottom = "paddingBottom": Layout "LengthValue | EnvValue",
    PaddingLeft = "paddingLeft": Layout "LengthValue | EnvValue",
    Gap = "gap": Layout "LengthValue",
    RowGap = "rowGap": Layout "LengthValue",
    ColumnGap = "columnGap": Layout "LengthValue",
    BorderWidth = "borderWidth": View "number",
    BorderTopWidth = "borderTopWidth": View "number",
    BorderRightWidth = "borderRightWidth": View "number",
    BorderBottomWidth = "borderBottomWidth": View "number",
    BorderLeftWidth = "borderLeftWidth": View "number",
    ZIndex = "zIndex": Layout "number" "Order among siblings (stable); also the native stacking order.",
    BoxShadow = "boxShadow": View "string | BoxShadowLayer[]" "CSS `box-shadow`: offsets, blur, spread and color, several separated by commas, `inset` for inner shadows; or its layers (`[{ x: 0, y: 6, blur: 18, color: \"#0000004d\" }]`), which take numbers, not strings. A layer without a color is the text color (CSS's `currentColor`).",
    BackgroundImage = "backgroundImage": View "string" "CSS gradients drawn over the background color: `linear-gradient(...)`, `radial-gradient(...)`, `conic-gradient(...)`, several separated by commas.",
    Filter = "filter": View "string" "CSS filters of the view and its content: `brightness()`, `contrast()`, `grayscale()`, `hue-rotate()`, `invert()`, `saturate()`, `sepia()`, `opacity()`, `blur()`, `drop-shadow()`.",
    BackdropFilter = "backdropFilter": View "string" "CSS filters of what is behind the view (`blur(10px)`).",
    MaskImage = "maskImage": View "string" "A CSS gradient whose alpha decides how much of the view is drawn, fully where opaque and not at all where transparent: `linear-gradient(...)`, `radial-gradient(...)`, `conic-gradient(...)`. Masks everything the view draws, its backdrop filter included, whose blur then draws without the system material's tint. It transitions (`transitionProperty: \"mask-image\"`, or `all`) between gradients of the same kind and number of stops, each stop's color and position on its own, so a fade can grow in from an edge; any other change, and to or from `none`, applies at once, as in CSS. Not drawn on Windows and GPUI.",
    ClipPath = "clipPath": View "string" "CSS's `clip-path` with an `inset()` shape: `\"inset(8px 0 0 50% round 12px)\"` moves each edge in (one to four lengths or percentages of the width or height, as `margin`) and rounds the corners (`round`, one to four radii in points), or `\"none\"`. Everything the view draws, the views in it included, shows only inside the shape, and only there does a press reach the view or the views in it. It transitions (`transitionProperty: \"clip-path\"`, or `all`), each edge and radius on its own, so a panel can open out of a corner; to or from `none` it changes at once, as in CSS.",
    GlassEffect = "glassEffect": View "\"none\" | \"regular\" | \"clear\"" "A glass material behind the view's content (Apple's Liquid Glass). Drawn on iOS 26 and macOS 26 and later; elsewhere the view's `backdropFilter` is drawn as before, so give a glass view a blur to fall back to.",
    GlassTintColor = "glassTintColor": View "ColorValue" "A tint of the glass material (`glassEffect`; iOS 26 and macOS 26 and later): the color the native glass takes on, or `null` for the system default. A transparent color is an explicit tint, not a reset. Has no effect without glass; the blur fallback on earlier systems stays unchanged.",
    MixBlendMode = "mixBlendMode": View "\"normal\" | \"multiply\" | \"screen\" | \"overlay\" | \"darken\" | \"lighten\" | \"color-dodge\" | \"color-burn\" | \"hard-light\" | \"soft-light\" | \"difference\" | \"exclusion\" | \"hue\" | \"saturation\" | \"color\" | \"luminosity\" | \"plus-darker\" | \"plus-lighter\"" "How the view blends with what is behind it.",
    OutlineWidth = "outlineWidth": View "number" "A line outside the border that takes no space.",
    OutlineColor = "outlineColor": View "ColorValue",
    OutlineStyle = "outlineStyle": View "\"solid\" | \"dashed\" | \"dotted\" | \"none\" | \"hidden\"",
    OutlineOffset = "outlineOffset": View "number" "Distance from the border edge (negative: inside).",
    Visibility = "visibility": View "\"visible\" | \"hidden\" | \"collapse\"" "Hidden views keep their space. On a nested text (a span), its characters keep their place, are not drawn, and are left out of copies and screen readers.",
    Cursor = "cursor": View "\"auto\" | \"default\" | \"context-menu\" | \"alias\" | \"copy\" | \"cell\" | \"pointer\" | \"text\" | \"vertical-text\" | \"wait\" | \"progress\" | \"help\" | \"crosshair\" | \"move\" | \"all-scroll\" | \"grab\" | \"grabbing\" | \"not-allowed\" | \"no-drop\" | \"zoom-in\" | \"zoom-out\" | \"col-resize\" | \"e-resize\" | \"w-resize\" | \"ew-resize\" | \"row-resize\" | \"n-resize\" | \"s-resize\" | \"ns-resize\" | \"ne-resize\" | \"nw-resize\" | \"se-resize\" | \"sw-resize\" | \"nesw-resize\" | \"nwse-resize\" | \"none\"" "The pointer over the view (pointers and desktops).",
    AppRegion = "appRegion": View "\"none\" | \"drag\" | \"no-drag\"" "Whether pointer dragging on this view moves the desktop window (`\"drag\"`) or blocks dragging (`\"no-drag\"`).",
    TransitionProperty = "transitionProperty": View "string" "The properties that animate when they change (`\"opacity, transform\"`, `\"all\"`, `\"colors\"`, `\"clip-path\"`, `\"mask-image\"`).",
    TransitionDuration = "transitionDuration": View "number | `${number}ms` | `${number}s`" "Milliseconds as a number, or `\"150ms\"` / `\"0.2s\"`.",
    TransitionDelay = "transitionDelay": View "number | `${number}ms` | `${number}s`",
    TransitionTimingFunction = "transitionTimingFunction": View "\"linear\" | \"ease\" | \"ease-in\" | \"ease-out\" | \"ease-in-out\" | `cubic-bezier(${string})` | `spring(${string})`" "CSS's keywords and `cubic-bezier(x1, y1, x2, y2)` (a `y` outside 0..1 overshoots), or Impasto's `spring(stiffness, damping)` / `spring(stiffness, damping, mass)`: a spring's physics (a mass of 1 by default) that times itself, lasting until it settles, so `transitionDuration` is not used.",
    AnimationName = "animationName": View "\"none\" | \"spin\" | \"ping\" | \"pulse\" | \"bounce\"" "A built-in keyframe animation, run natively.",
    AnimationDuration = "animationDuration": View "number | `${number}ms` | `${number}s`",
    AnimationDelay = "animationDelay": View "number | `${number}ms` | `${number}s`",
    AnimationTimingFunction = "animationTimingFunction": View "\"linear\" | \"ease\" | \"ease-in\" | \"ease-out\" | \"ease-in-out\" | `cubic-bezier(${string})`",
    AnimationIterationCount = "animationIterationCount": View "number | \"infinite\"",
    AnimationFrameRate = "animationFrameRate": View "number" "The highest frame rate the keyframe animation needs, in Hz (a slow spinner: 30); unset, the screen's highest. Platforms that can lower their frame rate honor it.",
    TextDecorationStyle = "textDecorationStyle": Text "\"solid\" | \"double\" | \"dotted\" | \"dashed\" | \"wavy\"",
    TextDecorationThickness = "textDecorationThickness": Text "number | \"auto\" | \"from-font\"",
    TextUnderlineOffset = "textUnderlineOffset": Text "number | \"auto\"",
    GridTemplateColumns = "gridTemplateColumns": Layout "string" "CSS grid tracks: `\"repeat(3, 1fr)\"`, `\"200px 1fr\"`, `minmax()`, `auto-fill` / `auto-fit`, line names (`\"[full-start] 1fr [content-start] 2fr [content-end full-end]\"`).",
    GridTemplateRows = "gridTemplateRows": Layout "string",
    GridAutoColumns = "gridAutoColumns": Layout "string" "Tracks of implicitly created columns.",
    GridAutoRows = "gridAutoRows": Layout "string",
    GridAutoFlow = "gridAutoFlow": Layout "\"row\" | \"column\" | \"dense\" | \"row dense\" | \"column dense\"",
    GridColumn = "gridColumn": Layout "number | string" "`\"1 / 3\"`, `\"span 2\"`, a line number or name (`\"content-start / full-end\"`, `\"span col\"`).",
    GridColumnStart = "gridColumnStart": Layout "number | string",
    GridColumnEnd = "gridColumnEnd": Layout "number | string",
    GridRow = "gridRow": Layout "number | string",
    GridRowStart = "gridRowStart": Layout "number | string",
    GridRowEnd = "gridRowEnd": Layout "number | string",
    JustifyItems = "justifyItems": Layout "ItemAlign" "How grid items sit in their areas along the row.",
    JustifySelf = "justifySelf": Layout "ItemAlign | \"auto\"",
    Direction = "direction": Layout "\"inherit\" | \"ltr\" | \"rtl\"" "Layout direction; inherited by default. As in CSS, `left` and `right` properties keep their sides right to left, while the `inlineStart` / `inlineEnd` ones (`marginStart`, `end`, ...) take the sides the direction gives them.",
    MarginStart = "marginStart": Layout "DimensionValue",
    MarginEnd = "marginEnd": Layout "DimensionValue",
    PaddingStart = "paddingStart": Layout "LengthValue",
    PaddingEnd = "paddingEnd": Layout "LengthValue",
    Start = "start": Layout "DimensionValue" "Left in left-to-right layouts, right in right-to-left ones.",
    End = "end": Layout "DimensionValue",
    BorderStartWidth = "borderStartWidth": View "number",
    BorderEndWidth = "borderEndWidth": View "number",
    BorderStartColor = "borderStartColor": View "ColorValue",
    BorderEndColor = "borderEndColor": View "ColorValue",
    BorderTopStartRadius = "borderTopStartRadius": View "number",
    BorderTopEndRadius = "borderTopEndRadius": View "number",
    BorderBottomEndRadius = "borderBottomEndRadius": View "number",
    BorderBottomStartRadius = "borderBottomStartRadius": View "number",
    BackgroundColor = "backgroundColor": View "ColorValue | AnimatedNode",
    BorderRadius = "borderRadius": View "number",
    BorderTopLeftRadius = "borderTopLeftRadius": View "number",
    BorderTopRightRadius = "borderTopRightRadius": View "number",
    BorderBottomRightRadius = "borderBottomRightRadius": View "number",
    BorderBottomLeftRadius = "borderBottomLeftRadius": View "number",
    BorderColor = "borderColor": View "ColorValue | AnimatedNode",
    BorderTopColor = "borderTopColor": View "ColorValue",
    BorderRightColor = "borderRightColor": View "ColorValue",
    BorderBottomColor = "borderBottomColor": View "ColorValue",
    BorderLeftColor = "borderLeftColor": View "ColorValue",
    BorderStyle = "borderStyle": View "\"solid\" | \"dashed\" | \"dotted\" | \"none\" | \"hidden\"" "`none` and `hidden`: no border whatever the widths (they take no space).",
    CornerSmoothing = "cornerSmoothing": View "boolean",
    BorderCurve = "borderCurve": View "number | \"circular\" | \"continuous\"" "`continuous`: corners whose curvature eases into the edges (iOS app icons).",
    TintColor = "tintColor": Image "ColorValue" "Recolors a template image.",
    AccentColor = "accentColor": View "ColorValue" "CSS's `accent-color`: the color a system control shows its state in (`accent-*`), which a native component gets as its `accentColor` prop, such as a system switch's track when on; the control's own color when unset. Set on the control itself (not inherited).",
    ObjectFit = "objectFit": View "\"fill\" | \"contain\" | \"cover\" | \"none\" | \"scale-down\"" "CSS's `object-fit`: how an image or a video fits its box. Images cover it by default, videos are contained in it.",
    ObjectPosition = "objectPosition": Image "string" "Where the image sits in its box once `objectFit` has sized it, as CSS's `object-position`: keywords, percentages and lengths (`\"top\"`, `\"left bottom\"`, `\"25% 75%\"`, `\"right 10px bottom 20%\"`). A covering image is cropped around it. Default the center.",
    BackfaceVisibility = "backfaceVisibility": View "\"visible\" | \"hidden\"" "`\"hidden\"`: invisible while turned away (3D rotations).",
    Translate = "translate": View "string | number | AnimatedNode | [x: number | string | AnimatedNode, y?: number | string | AnimatedNode]" "CSS's `translate`: x, then y (`\"10px 20px\"`; percentages of the view's size, `\"-50% 0\"`); a number is points. An animated value moves it natively, along x (along both, each its own, in the `[x, y]` form).",
    Rotate = "rotate": View "string | number | AnimatedNode" "CSS's `rotate`: `\"45deg\"`, or about an axis, `\"x 90deg\"`; a number, and an animated value, is degrees about z.",
    Scale = "scale": View "string | number | AnimatedNode | [x: number | AnimatedNode, y: number | AnimatedNode]" "CSS's `scale`: `1.5`, `\"150%\"`, x and y (`\"1 2\"`, `[x, y]`).",
    Transform = "transform": View "string | TransformStep[]" "CSS's `transform`: `\"translateX(10px) rotate(45deg) scale(1.5)\"` (`translate()`, `scale()`, `rotate()` on any axis, `skew()` and `perspective()` functions), or `\"none\"`; or a list of steps whose amounts may be animated values (`[{ perspective: 800 }, { rotateY: angle }]`, a motion's `transform`). Applies after `translate`, `rotate` and `scale`, as in CSS.",
    TransformOrigin = "transformOrigin": View "string | (number | string)[]" "The point `transform` acts around: keywords, percentages and lengths (\"top left\", \"50% 0\", `[10, 20]`). Default the center.",
    Opacity = "opacity": View "number | AnimatedNode",
    Overflow = "overflow": View "\"visible\" | \"hidden\"",
    Color = "color": Text "ColorValue | AnimatedNode",
    FontSize = "fontSize": Text "number | `${number}em` | `${number}%`" "Points, or relative to the inherited font size as CSS's `em` and percentages (`\"0.875em\"`, `\"87.5%\"`), so a span scales with its paragraph.",
    FontWeight = "fontWeight": Text "\"normal\" | \"bold\" | number | `${number}`" "`\"normal\"` (400), `\"bold\"` (700) or 100–900.",
    LineHeight = "lineHeight": Text "number",
    FontFamily = "fontFamily": Text "string" "A system family or the name an imported font (`import Inter from \"./Inter.ttf\"`) evaluates to, or a list of them as CSS writes it, most preferred first (`\"Brand, 'Noto Sans SC', sans-serif\"`): characters the first lacks come from the next that has them.",
    FontStyle = "fontStyle": Text "\"normal\" | \"italic\"",
    LetterSpacing = "letterSpacing": Text "number",
    TextDecorationLine = "textDecorationLine": Text "\"none\" | \"underline\" | \"line-through\" | \"underline line-through\"",
    TextDecorationColor = "textDecorationColor": Text "ColorValue",
    WritingDirection = "writingDirection": Text "\"auto\" | \"ltr\" | \"rtl\"" "Base direction of the text; `auto` takes it from the content.",
    TextAlignVertical = "textAlignVertical": Text "\"auto\" | \"top\" | \"center\" | \"bottom\"" "Where text shorter than its box sits (`<Text>` with a height).",
    FontVariant = "fontVariant": Text "FontVariantName[] | (string & {})" "OpenType number and letter forms: a list (`[\"tabular-nums\"]`), or CSS's names separated by spaces (`\"tabular-nums small-caps\"`).",
    TextShadow = "textShadow": Text "string | TextShadowLayer[]" "CSS's `text-shadow`: offsets, blur and color (`\"0 1px 2px rgb(0 0 0 / 0.3)\"`), several separated by commas, drawn as the widest one; or its layers (`[{ x: 0, y: 1, blur: 2, color: \"#0000004d\" }]`); a layer without a color is the text color; `\"none\"`.",
    TextTransform = "textTransform": Text "\"none\" | \"uppercase\" | \"lowercase\" | \"capitalize\"",
    TextAlign = "textAlign": Text "\"auto\" | \"left\" | \"center\" | \"right\" | \"justify\" | \"start\" | \"end\"" "`left` and `right` keep their sides in right-to-left layouts; `start` and `end` follow the direction.",
    TextIndent = "textIndent": Text "number | `${number}em`" "CSS's `text-indent`: how far the first line of every paragraph starts from the block's leading edge, in points or in `em` of the font size; a negative value is 0 (the first line does not hang into the margin on every platform the same way). Default 0.",
    PlaceholderColor = "placeholderColor": Input "ColorValue" "An input's placeholder (`placeholder:text-*`).",
    SelectionColor = "selectionColor": Text "ColorValue" "An input's or a selectable text's selection highlight (`selection:bg-*`); iOS draws an input's caret in it too, unless `caretColor` is set (UIKit tints both with one color).",
    CaretColor = "caretColor": Input "ColorValue" "CSS's `caret-color`: an input's caret (`caret-*`); on iOS also its selection highlight (UIKit tints both with one color).",
    Fill = "fill": View "\"none\" | \"currentColor\" | ColorValue" "What the shapes a component draws are filled with (CSS's and SVG's `fill`, inherited; `fill-*`): a chart's areas.",
    Stroke = "stroke": View "\"none\" | \"currentColor\" | ColorValue" "What the outlines of the shapes a component draws are painted with (CSS's and SVG's `stroke`, inherited; `stroke-<color>`): a chart's lines and grid lines.",
    StrokeWidth = "strokeWidth": View "number | string" "The width of those outlines, a length (CSS's and SVG's `stroke-width`, inherited, 1 by default; `stroke-<number>`).",
    StrokeDasharray = "strokeDasharray": View "number | string" "The dashes and gaps of those outlines, lengths separated by spaces or commas, an odd list repeated, or `none` (CSS's and SVG's `stroke-dasharray`, inherited).",
    NumberOfLines = "numberOfLines": Text "number" "The most lines a `<Text>` shows (CSS's `line-clamp`, class `line-clamp-*`); 0 shows them all.",
    SoftWrap = "softWrap": Text "boolean",
    Ellipsis = "ellipsis": Text "string",
    TextOverflow = "textOverflow": Text "\"ellipsis\" | \"clip\" | \"ellipsis-start\" | \"ellipsis-middle\"" "CSS's `text-overflow`: how a clamped `<Text>` is cut, with an ellipsis at its end (the default), clipped, or with the ellipsis at its start or in its middle.",
    UserSelect = "userSelect": View "\"auto\" | \"none\" | \"text\"" "CSS's `user-select`: whether a `<Text>` can be selected (`\"text\"`) or not (`\"none\"`); a view's reaches the texts in it; `\"auto\"` leaves it to the view around it, else to the platform.",
    PointerEvents = "pointerEvents": View "\"auto\" | \"none\" | \"box-none\" | \"box-only\"" "CSS's `pointer-events`: `\"none\"` takes no touches, for the view and the views in it unless one says `\"auto\"`; `\"box-none\"` takes none on the view itself, only on the views in it; `\"box-only\"` takes them on the view itself, never on the views in it.",
    VerticalAlign = "verticalAlign": View "\"baseline\" | \"text-top\" | \"text-bottom\" | \"middle\"" "Where a view or image inside a `<Text>` sits in its line (CSS `vertical-align`, `align-*`): on the baseline (the default; a view with text in it by the baseline of its first line of text, as an `inline-flex` box, else by its bottom edge, as an image), its top or bottom at the top or bottom of the text's font, or its middle half the font's x height above the baseline. The line grows to hold it.",
}

//! TypeScript declarations for the style values that Impasto projects to its scene.

use std::fmt::Write as _;

use crate::style::style::{STYLE_TYPES, StyleGroup, StyleType};

const PRELUDE: &str = r#"export type ColorValue = string;
export type LengthValue = number | `${number}%` | `${number}px` | `${number}rem`;
export type DimensionValue = LengthValue | "auto";
export type EnvValue = `env(${string})` | `calc(${string})`;
type ItemAlign = "flex-start" | "flex-end" | "center" | "stretch" | "baseline" | "start" | "end" | "self-start" | "self-end" | "normal";
type Distribute = "flex-start" | "flex-end" | "center" | "stretch" | "space-between" | "space-around" | "space-evenly" | "start" | "end" | "normal";
type Angle = `${number}${"deg" | "rad" | "grad" | "turn"}`;
type Length = `${number}${"" | "px" | "rem"}`;
type Translation = Length | `${number}%`;
type TransformFn =
  | `translate(${Translation}${"" | `, ${Translation}`})`
  | `${"translateX" | "translateY"}(${Translation})`
  | `${"rotate" | "rotateZ" | "rotateX" | "rotateY"}(${Angle})`
  | `skew(${Angle}${"" | `, ${Angle}`})`
  | `${"skewX" | "skewY"}(${Angle})`
  | `perspective(${Length})`
  | `scale(${number}${"" | `, ${number}`})`
  | `${"scaleX" | "scaleY"}(${number})`;
type OuterShadow = `${Length} ${Length}` | `${Length} ${Length} ${Length}` | `${Length} ${Length} ${Length} ${Length}`
  | `${Length} ${Length} ${ColorValue}`
  | `${Length} ${Length} ${Length} ${ColorValue}`
  | `${Length} ${Length} ${Length} ${Length} ${ColorValue}`;
type BoxShadowItem = OuterShadow | `inset ${OuterShadow}` | `${OuterShadow} inset`;
type FilterFunction = `blur(${Length})` | `hue-rotate(${Angle})`
  | `drop-shadow(${Length} ${Length}${"" | ` ${Length}`}${"" | ` ${ColorValue}`})`
  | `${"brightness" | "contrast" | "grayscale" | "invert" | "opacity" | "saturate" | "sepia"}(${number}${"" | "%"})`;
type TransitionProperty = "none" | "all" | "colors" | "color" | "background-color" | "border-color" | "opacity" | "transform" | "translate" | "rotate" | "scale" | "border-radius" | "clip-path" | "mask-image";
"#;

const INTERFACES: &[(StyleGroup, &str)] = &[
    (StyleGroup::Layout, "LayoutStyle"),
    (StyleGroup::View, "ViewStyle extends LayoutStyle"),
    (StyleGroup::Text, "TextStyle extends ViewStyle"),
    (StyleGroup::Image, "ImageStyle extends ViewStyle"),
    (StyleGroup::Input, "InputStyle extends TextStyle"),
];

/// Emits the style interfaces consumed by the application bindings.
pub fn declarations() -> String {
    let mut out = String::from(PRELUDE);
    for &(group, head) in INTERFACES {
        let _ = writeln!(out, "\nexport interface {head} {{");
        for entry in STYLE_TYPES.iter().filter(|entry| entry.group == group) {
            if let Some(ty) = supported_type(entry) {
                if entry.group == StyleGroup::Layout
                    && entry.name != "position"
                    && ty == entry.ts
                    && let Some(doc) = entry.doc
                {
                    let _ = writeln!(out, "  /** {doc} */");
                }
                let _ = writeln!(out, "  {}?: {};", entry.name, ty);
            }
        }
        out.push_str("}\n");
    }
    out.push_str("\nexport interface ScrollStyle extends ViewStyle {}\n");
    out
}

/// Narrow donor declarations to the engine's scene and layout surface.
fn supported_type(entry: &StyleType) -> Option<&str> {
    Some(match entry.name {
        "accentColor"
        | "animationName"
        | "animationDuration"
        | "animationDelay"
        | "animationTimingFunction"
        | "animationIterationCount"
        | "animationFrameRate"
        | "fill"
        | "stroke"
        | "strokeWidth"
        | "strokeDasharray"
        | "glassEffect"
        | "glassTintColor"
        | "fontVariant"
        | "textIndent"
        | "textAlignVertical"
        | "verticalAlign"
        | "objectPosition"
        | "placeholderColor"
        | "selectionColor"
        | "caretColor"
        | "userSelect" => return None,
        "minWidth" | "minHeight" => "DimensionValue | EnvValue",
        "maxWidth" | "maxHeight" => "DimensionValue",
        "fontSize" => "number | `${number}em` | `${number}%`",
        "lineHeight" => "number | `${number}px` | `${number}em` | `${number}%`",
        "transitionTimingFunction" => {
            "\"linear\" | \"ease\" | \"ease-in\" | \"ease-out\" | \"ease-in-out\" | `cubic-bezier(${string})` | `spring(${string})`"
        }
        "position" => "\"relative\" | \"absolute\" | \"static\"",
        "top" | "left" => "DimensionValue | EnvValue",
        "backgroundColor" | "color" | "borderColor" => "ColorValue",
        "opacity" => "number",
        "boxShadow" => "\"none\" | BoxShadowItem | `${BoxShadowItem}, ${string}`",
        "backgroundImage" => {
            "\"none\" | `linear-gradient(${string})` | `radial-gradient(${string})` | `conic-gradient(${string})`"
        }
        "filter" => "\"none\" | FilterFunction | `${FilterFunction} ${string}`",
        "backdropFilter" => "\"none\" | `blur(${Length})`",
        "clipPath" => {
            "\"none\" | `inset(${string})` | `circle(${string})` | `ellipse(${string})` | `polygon(${string})` | `path(${string})`"
        }
        "borderStyle" | "outlineStyle" => {
            "\"solid\" | \"dashed\" | \"dotted\" | \"none\" | \"hidden\""
        }
        "outlineOffset" => "LengthValue",
        "mixBlendMode" => {
            "\"normal\" | \"multiply\" | \"screen\" | \"overlay\" | \"darken\" | \"lighten\" | \"color-dodge\" | \"color-burn\" | \"hard-light\" | \"soft-light\" | \"difference\" | \"exclusion\" | \"hue\" | \"saturation\" | \"color\" | \"luminosity\" | \"plus-lighter\""
        }
        "translate" => "number | Translation | `${Translation} ${Translation}`",
        "rotate" => "number | Angle | `${\"x\" | \"y\" | \"z\"} ${Angle}`",
        "scale" => "number | `${number}%` | `${number} ${number}`",
        "transform" => "\"none\" | TransformFn | `${TransformFn} ${string}`",
        "transformOrigin" => "string",
        "backfaceVisibility" => "\"visible\" | \"hidden\"",
        "maskImage" => {
            "\"none\" | `linear-gradient(${string})` | `radial-gradient(${string})` | `conic-gradient(${string})`"
        }
        "transitionProperty" => {
            "TransitionProperty | `${TransitionProperty}, ${TransitionProperty}`"
        }
        "textOverflow" => "\"ellipsis\" | \"clip\" | \"visible\"",
        "textTransform" => "\"none\" | \"uppercase\" | \"lowercase\" | \"capitalize\"",
        "textDecorationStyle" => "\"solid\" | \"double\" | \"dotted\" | \"dashed\" | \"wavy\"",
        "textDecorationThickness" | "textUnderlineOffset" => "LengthValue",
        "textDecorationColor" => "ColorValue",
        "textShadow" => "\"none\" | OuterShadow",
        "letterSpacing" => "LengthValue | `${number}em`",
        "textAlign" => "\"auto\" | \"left\" | \"right\" | \"center\" | \"start\" | \"end\"",
        "visibility" => "\"visible\" | \"hidden\"",
        "cursor" => {
            "\"auto\" | \"default\" | \"pointer\" | \"text\" | \"move\" | \"grab\" | \"grabbing\" | \"crosshair\" | \"not-allowed\" | \"col-resize\" | \"row-resize\" | \"none\""
        }
        "pointerEvents" => "\"auto\" | \"none\" | \"box-none\" | \"box-only\" | \"opaque\"",
        _ => entry.ts,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn emits_only_scene_capabilities() {
        let types = super::declarations();
        for name in [
            "ViewStyle",
            "TextStyle",
            "ImageStyle",
            "ScrollStyle",
            "InputStyle",
            "cornerSmoothing?: boolean",
            "fontStyle?: \"normal\" | \"italic\"",
            "mixBlendMode?: \"normal\" | \"multiply\" | \"screen\"",
            "textShadow?: \"none\" | OuterShadow",
            "clipPath?: \"none\"",
            "rotateX",
            "rotateY",
            "perspective",
            "backfaceVisibility",
            "maskImage",
        ] {
            assert!(types.contains(name), "{name}");
        }
        for name in [
            "translateZ",
            "matrix3d",
            "transformStyle",
            "PaintStyle",
            "AnimatedNode",
        ] {
            assert!(!types.contains(name), "{name}");
        }
    }
}

//! TypeScript declarations for the style values that Impasto projects to its scene.

use std::fmt::Write as _;

use crate::style::{STYLE_TYPES, StyleGroup, StyleType};

const PRELUDE: &str = r#"export type ColorValue = string;
export type LengthValue = number | `${number}%` | `${number}px` | `${number}rem`;
export type DimensionValue = LengthValue | "auto";
export type EnvValue = `env(${string})` | `calc(${string})`;
type ItemAlign = "flex-start" | "flex-end" | "center" | "stretch" | "baseline" | "start" | "end" | "self-start" | "self-end" | "normal";
type Distribute = "flex-start" | "flex-end" | "center" | "stretch" | "space-between" | "space-around" | "space-evenly" | "start" | "end" | "normal";
type Angle = `${number}${"deg" | "rad" | "grad" | "turn"}`;
type Length = `${number}${"" | "px" | "rem"}`;
type Translation = Length | `${number}%`;
type Transform2D =
  | `translate(${Translation}${"" | `, ${Translation}`})`
  | `${"translateX" | "translateY"}(${Translation})`
  | `${"rotate" | "rotateZ"}(${Angle})`
  | `scale(${number}${"" | `, ${number}`})`
  | `${"scaleX" | "scaleY"}(${number})`;
type OuterShadow = `${Length} ${Length}` | `${Length} ${Length} ${Length}` | `${Length} ${Length} ${Length} ${Length}`
  | `${Length} ${Length} ${ColorValue}`
  | `${Length} ${Length} ${Length} ${ColorValue}`
  | `${Length} ${Length} ${Length} ${Length} ${ColorValue}`;
type FilterFunction = `blur(${Length})` | `hue-rotate(${Angle})`
  | `${"brightness" | "contrast" | "grayscale" | "invert" | "opacity" | "saturate" | "sepia"}(${number}${"" | "%"})`;
type TransitionProperty = "none" | "all" | "colors" | "color" | "background-color" | "border-color" | "opacity" | "transform" | "translate" | "rotate" | "scale" | "border-radius";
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
        | "backfaceVisibility"
        | "clipPath"
        | "maskImage"
        | "fill"
        | "stroke"
        | "strokeWidth"
        | "strokeDasharray"
        | "glassEffect"
        | "glassTintColor"
        | "fontVariant"
        | "letterSpacing"
        | "textShadow"
        | "textIndent"
        | "textTransform"
        | "textAlignVertical"
        | "verticalAlign"
        | "textDecorationStyle"
        | "textDecorationThickness"
        | "textDecorationColor"
        | "textUnderlineOffset"
        | "outlineOffset"
        | "objectPosition"
        | "placeholderColor"
        | "selectionColor"
        | "caretColor"
        | "userSelect" => return None,
        "minWidth" | "minHeight" | "maxWidth" | "maxHeight" => "DimensionValue",
        "fontSize" => "number | `${number}em` | `${number}%`",
        "lineHeight" => "number | `${number}px` | `${number}em` | `${number}%`",
        "transitionTimingFunction" => {
            "\"linear\" | \"ease\" | \"ease-in\" | \"ease-out\" | \"ease-in-out\" | `cubic-bezier(${string})` | `spring(${string})`"
        }
        "position" => "\"relative\" | \"absolute\" | \"static\"",
        "top" | "left" => "DimensionValue",
        "backgroundColor" | "color" | "borderColor" => "ColorValue",
        "opacity" => "number",
        "boxShadow" => "\"none\" | OuterShadow",
        "backgroundImage" => {
            "\"none\" | `linear-gradient(${string})` | `radial-gradient(${string})` | `conic-gradient(${string})`"
        }
        "filter" => "\"none\" | FilterFunction",
        "backdropFilter" => "\"none\" | `blur(${Length})`",
        "borderStyle" | "outlineStyle" => "\"solid\" | \"none\" | \"hidden\"",
        "mixBlendMode" => "\"normal\" | \"multiply\" | \"screen\"",
        "translate" => "number | Translation | `${Translation} ${Translation}`",
        "rotate" => "number | Angle",
        "scale" => "number | `${number}%` | `${number} ${number}`",
        "transform" => "\"none\" | Transform2D",
        "transformOrigin" => "string",
        "transitionProperty" => {
            "TransitionProperty | `${TransitionProperty}, ${TransitionProperty}`"
        }
        "textOverflow" => "\"ellipsis\" | \"clip\" | \"visible\"",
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
        ] {
            assert!(types.contains(name), "{name}");
        }
        for name in [
            "rotateX",
            "rotateY",
            "translateZ",
            "perspective",
            "matrix3d",
            "backfaceVisibility",
            "transformStyle",
            "inset",
            "textShadow",
            "clipPath",
            "maskImage",
            "PaintStyle",
            "AnimatedNode",
        ] {
            assert!(!types.contains(name), "{name}");
        }
    }
}

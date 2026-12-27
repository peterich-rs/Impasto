//! CSS values, Tailwind classes, and style resolution independent of the UI tree.

mod cache;
pub mod color;
pub mod css;
mod css_named;
pub mod effects;
pub mod geometry;
pub mod grid;
pub mod resolve;
pub mod shape;
#[expect(
    clippy::module_inception,
    reason = "preserves style submodule layout consolidated from crates/style"
)]
mod style;
pub mod tailwind;
pub mod theme_vars;
pub mod tokens;
pub mod transform;
pub mod ts_types;

pub use color::Hsla;
pub use effects::{AppRegion, Cursor};
pub use resolve::{ResolveContext, ResolveInput, ResolvedClassStyle, ResolvedStyleCache};
pub use style::{
    BorderStyle, Borders, Color, CornerRadii, DecorationStyle, EllipsizeMode, FontFamily,
    LineHeight, PropertyValue, Style, StyleDecl, StyleError, StyleKey, StylePatch, StyleValue,
    TextAlign, TextStyle, TextTransform, TransformOrigin, ViewStyle,
};
pub use style::{
    FamilyName, css_font_families, font_families, for_each_font_family, unstyled_layout,
};
pub use tokens::{AdaptiveColor, Tokens};
pub use transform::{MAX_TRANSFORMS, TransformOp};

/// Which views receive pointer hits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PointerEvents {
    #[default]
    Auto,
    None,
    BoxNone,
    BoxOnly,
    Opaque,
}

/// How an image fits its box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ResizeMode {
    #[default]
    Cover,
    Contain,
    Stretch,
    Center,
    ScaleDown,
}

//! Converts style values to the existing scene and layout contracts.

use std::sync::{Arc, LazyLock};

use crate::style::{
    Color, EllipsizeMode, ResizeMode, ResolvedClassStyle, StyleKey, StylePatch, ViewStyle,
    effects::{self, GradientKind},
    geometry::{DefiniteLength, Points, REM_SIZE, Size, px, size},
    transform::TransformKind,
};
use taffy::style::{ExpandedLengthPercentage, ExpandedLengthPercentageAuto};

use crate::{cast::f32_from_f64, motion::AnimProp, scene};

use super::{InsetMode, NodeStyleCold};
use crate::tree::node::{NodeRef, PaintProps, TransformGeom};

/// The authored declarations and resolved values available to the inspector.
#[derive(Debug)]
pub struct StyleDebug<'a> {
    pub class: Option<&'a str>,
    pub dependencies: u16,
    pub unknown_classes: &'a [Box<str>],
    pub inline: Option<&'a StylePatch>,
    pub resolved: Option<&'a ResolvedClassStyle>,
}

#[derive(Clone, PartialEq)]
pub(super) struct TextPresentation {
    pub size: f32,
    pub color: [u8; 4],
    pub style: Arc<scene::TextStyle>,
    pub shadow: Option<scene::TextShadow>,
}

#[derive(Clone, PartialEq)]
pub(super) struct Presentation {
    pub paint: PaintProps,
    pub transform: Option<TransformGeom>,
    pub text: Option<TextPresentation>,
    pub image: Option<scene::ContentMode>,
}

pub(super) fn live_paint(node: NodeRef<'_>) -> &PaintProps {
    static DEFAULT_PAINT: LazyLock<PaintProps> = LazyLock::new(PaintProps::default);
    node.paint_props().unwrap_or(&DEFAULT_PAINT)
}

#[derive(Clone, PartialEq)]
pub(super) enum InitialStyle {
    Plain,
    Text(Box<TextPresentation>),
    Full(Box<Presentation>),
}

impl InitialStyle {
    pub(super) fn capture(node: NodeRef<'_>) -> Self {
        if node.paint_props().is_none() && node.transform_geom().is_none() && node.image().is_none()
        {
            if let Some(text) = node.text() {
                return Self::Text(Box::new(TextPresentation {
                    size: text.font_size,
                    color: text.color,
                    style: Arc::clone(&text.style),
                    shadow: text.shadow,
                }));
            }
            return Self::Plain;
        }
        Self::Full(Box::new(Presentation::capture(node)))
    }

    pub(super) fn to_presentation(&self) -> Presentation {
        match self {
            Self::Plain => Presentation::plain(),
            Self::Text(text) => Presentation {
                paint: PaintProps::default(),
                transform: None,
                text: Some((**text).clone()),
                image: None,
            },
            Self::Full(full) => (**full).clone(),
        }
    }

    pub(super) fn text(&self) -> Option<&TextPresentation> {
        match self {
            Self::Text(text) => Some(text),
            Self::Full(full) => full.text.as_ref(),
            Self::Plain => None,
        }
    }

    pub(super) fn transform(&self) -> Option<TransformGeom> {
        match self {
            Self::Full(full) => full.transform,
            Self::Plain | Self::Text(_) => None,
        }
    }

    pub(super) fn gradient(&self) -> Option<scene::Gradient> {
        match self {
            Self::Full(full) => full.paint.gradient.clone(),
            Self::Plain | Self::Text(_) => None,
        }
    }

    pub(super) fn mask_images(&self) -> Arc<[scene::Gradient]> {
        match self {
            Self::Full(full) => Arc::clone(&full.paint.mask_images),
            Self::Plain | Self::Text(_) => Arc::from([]),
        }
    }

    #[cfg(test)]
    pub(super) fn heap_bytes(&self) -> usize {
        match self {
            Self::Plain => 0,
            Self::Text(_) => size_of::<TextPresentation>(),
            Self::Full(_) => size_of::<Presentation>(),
        }
    }
}

impl Presentation {
    pub(super) fn plain() -> Self {
        Self {
            paint: PaintProps::default(),
            transform: None,
            text: None,
            image: None,
        }
    }

    pub(super) fn capture(node: NodeRef<'_>) -> Self {
        Self {
            paint: live_paint(node).clone(),
            transform: node.transform_geom().copied(),
            text: node.text().map(|text| TextPresentation {
                size: text.font_size,
                color: text.color,
                style: Arc::clone(&text.style),
                shadow: text.shadow,
            }),
            image: node.image().map(|image| image.mode),
        }
    }

    pub(super) fn transform_mut(&mut self) -> &mut TransformGeom {
        self.transform.get_or_insert_with(TransformGeom::centered)
    }

    pub(super) fn preserve_channel(&mut self, live: &Self, prop: AnimProp) {
        match prop {
            AnimProp::Opacity => self.paint.alpha = live.paint.alpha,
            AnimProp::BorderRadius => self.paint.corner_radius = live.paint.corner_radius,
            AnimProp::BackgroundColor => self.paint.fill = live.paint.fill,
            AnimProp::BorderColor => self.paint.borders.colors = live.paint.borders.colors,
            AnimProp::Color => {
                if let (Some(text), Some(live)) = (&mut self.text, &live.text) {
                    text.color = live.color;
                }
            }
            prop if is_transform(prop) => {
                let live = live.transform.unwrap_or_else(TransformGeom::identity);
                let next = self.transform_mut();
                match prop {
                    AnimProp::TranslateX => next.translate_x = live.translate_x,
                    AnimProp::TranslateY => next.translate_y = live.translate_y,
                    AnimProp::Rotate => next.rotate_rad = live.rotate_rad,
                    AnimProp::ScaleX => next.scale_x = live.scale_x,
                    AnimProp::ScaleY => next.scale_y = live.scale_y,
                    AnimProp::Scale => {
                        next.scale_x = live.scale_x;
                        next.scale_y = live.scale_y;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

pub(super) fn is_transform(prop: AnimProp) -> bool {
    matches!(
        prop,
        AnimProp::TranslateX
            | AnimProp::TranslateY
            | AnimProp::Rotate
            | AnimProp::Scale
            | AnimProp::ScaleX
            | AnimProp::ScaleY
    )
}

/// Values that inherit through views as well as through text nodes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct InheritedText {
    pub color: Option<Color>,
    pub size: Option<f32>,
    weight: Option<u16>,
    family: Option<crate::style::FontFamily>,
    italic: Option<bool>,
    direction: Option<bool>,
    decoration: Option<(bool, bool)>,
    decoration_style: Option<crate::style::DecorationStyle>,
    decoration_color: Option<Color>,
    decoration_thickness: Option<f32>,
    underline_offset: Option<f32>,
    transform: Option<crate::style::TextTransform>,
    letter_spacing: Option<LetterSpacing>,
    shadow_color: Option<Color>,
    shadow_offset: Option<[f32; 2]>,
    shadow_radius: Option<f32>,
    align: Option<(crate::style::TextAlign, bool)>,
    height: Option<TextHeight>,
    no_wrap: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum LetterSpacing {
    Points(f32),
    Em(f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TextHeight {
    Points(f32),
    Multiple(f32),
}

impl InheritedText {
    fn with_style(
        mut self,
        text: &crate::style::TextStyle,
        props: Option<&crate::style::tailwind::ClassProps>,
        base_size: f32,
    ) -> Self {
        self.color = text.color.or(self.color);
        self.size = text
            .font_size_em
            .map(|em| self.size.unwrap_or(base_size) * em)
            .or(text.font_size.map(|size| size.0))
            .or(self.size);
        let resolved_size = self.size.unwrap_or(base_size);
        self.weight = text.font_weight.or(self.weight);
        self.family = text.font_family.or(self.family);
        self.italic = text.italic.or(self.italic);
        self.direction = text.writing_direction.or(self.direction);
        self.decoration = text
            .decoration
            .map(|d| (d.underline, d.line_through))
            .or(self.decoration);
        self.decoration_style = text.decoration_style.or(self.decoration_style);
        self.decoration_color = text.decoration_color.or(self.decoration_color);
        self.decoration_thickness = text
            .decoration_thickness
            .map(|p| p.0)
            .or(self.decoration_thickness);
        self.underline_offset = text.underline_offset.map(|p| p.0).or(self.underline_offset);
        self.transform = text.transform.or(self.transform);
        self.letter_spacing = text
            .letter_spacing_em
            .map(LetterSpacing::Em)
            .or(text.letter_spacing.map(|p| LetterSpacing::Points(p.0)))
            .or(self.letter_spacing);
        self.shadow_color = text.shadow_color.or(self.shadow_color);
        self.shadow_offset = text
            .shadow_offset
            .map(|p| [p.x.0, p.y.0])
            .or(self.shadow_offset);
        self.shadow_radius = text.shadow_radius.map(|p| p.0).or(self.shadow_radius);
        self.align = text
            .text_align
            .map(|align| (align, text.text_align_physical))
            .or(self.align);
        self.height = text
            .line_height_multiple
            .map(TextHeight::Multiple)
            .or_else(|| {
                text.line_height_em
                    .map(|value| TextHeight::Points(value * resolved_size))
            })
            .or(text.line_height.map(|points| TextHeight::Points(points.0)))
            .or(self.height);
        self.no_wrap = props.and_then(|props| props.no_wrap).or(self.no_wrap);
        self
    }

    pub(super) fn paragraph(self, rtl: bool, mut paragraph: scene::TextStyle) -> scene::TextStyle {
        if let Some(family) = self.family {
            paragraph.family = Some(family.name().to_string());
        }
        if let Some(weight) = self.weight {
            paragraph.weight = weight;
        }
        if let Some(italic) = self.italic {
            paragraph.slant = if italic {
                scene::FontSlant::Italic
            } else {
                scene::FontSlant::Normal
            };
        }
        paragraph.direction_rtl = self.direction.unwrap_or(rtl || paragraph.direction_rtl);
        if let Some((align, physical)) = self.align {
            use crate::style::TextAlign;
            use scene::TextAlign as Scene;
            let swap = !physical && paragraph.direction_rtl;
            paragraph.align = match align {
                TextAlign::Center => Scene::Center,
                TextAlign::Left if swap => Scene::Right,
                TextAlign::Right if swap => Scene::Left,
                TextAlign::Right => Scene::Right,
                TextAlign::Auto if paragraph.direction_rtl => Scene::Right,
                _ => Scene::Left,
            };
        }
        if let Some((underline, line_through)) = self.decoration {
            paragraph.underline = underline;
            paragraph.line_through = line_through;
        }
        if let Some(style) = self.decoration_style {
            paragraph.decoration_style = match style {
                crate::style::DecorationStyle::Solid => scene::TextDecorationStyle::Solid,
                crate::style::DecorationStyle::Double => scene::TextDecorationStyle::Double,
                crate::style::DecorationStyle::Dotted => scene::TextDecorationStyle::Dotted,
                crate::style::DecorationStyle::Dashed => scene::TextDecorationStyle::Dashed,
                crate::style::DecorationStyle::Wavy => scene::TextDecorationStyle::Wavy,
            };
        }
        if let Some(color) = self.decoration_color {
            paragraph.decoration_color = Some(color.0.to_be_bytes());
        }
        if let Some(thickness) = self.decoration_thickness {
            paragraph.decoration_thickness = Some(thickness);
        }
        if let Some(offset) = self.underline_offset {
            paragraph.underline_offset = Some(offset);
        }
        if let Some(transform) = self.transform {
            paragraph.text_transform = match transform {
                crate::style::TextTransform::None => scene::TextTransform::None,
                crate::style::TextTransform::Uppercase => scene::TextTransform::Uppercase,
                crate::style::TextTransform::Lowercase => scene::TextTransform::Lowercase,
                crate::style::TextTransform::Capitalize => scene::TextTransform::Capitalize,
            };
        }
        if let Some(spacing) = self.letter_spacing {
            let base = self.size.unwrap_or(16.0);
            paragraph.letter_spacing = match spacing {
                LetterSpacing::Points(pts) => pts,
                LetterSpacing::Em(em) => em * base,
            };
        }
        if let Some(no_wrap) = self.no_wrap {
            paragraph.soft_wrap = !no_wrap;
        }
        paragraph
    }
}

pub(super) fn measurement_font(
    initial: &InitialStyle,
    resolved: &ResolvedClassStyle,
    inherited: InheritedText,
) -> (f32, scene::TextStyle) {
    let base = initial.text();
    let base_size = base.map_or(16.0, |text| text.size);
    let text = resolved.text.as_deref().copied().unwrap_or_default();
    let inherited = inherited.with_style(&text, resolved.props.as_deref(), base_size);
    let rtl = resolved.layout.direction == taffy::Direction::Rtl;
    let paragraph = base.map_or_else(scene::TextStyle::default, |text| {
        text.style.as_ref().clone()
    });
    (
        inherited.size.unwrap_or(base_size),
        inherited.paragraph(rtl, paragraph),
    )
}

pub(super) fn project(
    node: NodeRef<'_>,
    initial: &InitialStyle,
    cold: Option<&NodeStyleCold>,
    resolved: &ResolvedClassStyle,
    inherited: InheritedText,
) -> (Presentation, InheritedText) {
    let mut next = initial.to_presentation();
    next.paint.backdrop_material = node.backdrop_material().map(Arc::clone);
    let base_size = next.text.as_ref().map_or(16.0, |text| text.size);
    let rtl = resolved.layout.direction == taffy::Direction::Rtl;
    let props = resolved.props.as_deref();
    let text = resolved.text.as_deref().copied().unwrap_or_default();
    let inherited = inherited.with_style(&text, props, base_size);
    if let Some(text) = &mut next.text {
        text.color = inherited
            .color
            .map_or(text.color, |color| color.0.to_be_bytes());
        text.size = inherited.size.unwrap_or(base_size);
        let mut paragraph = inherited.paragraph(rtl, text.style.as_ref().clone());
        if let Some(height) = inherited.height {
            paragraph.height = match height {
                TextHeight::Points(value) if text.size > 0.0 => value / text.size,
                TextHeight::Points(_) => 0.0,
                TextHeight::Multiple(value) => value,
            };
        }
        if let Some(lines) = props.and_then(|p| p.number_of_lines) {
            paragraph.max_lines = (lines != 0).then_some(lines);
        }
        if let Some(ellipsize) = props.and_then(|p| p.ellipsize) {
            paragraph.overflow = match ellipsize {
                EllipsizeMode::Clip => scene::TextOverflow::Clip,
                EllipsizeMode::Visible => scene::TextOverflow::Visible,
                _ => scene::TextOverflow::Ellipsis,
            };
        }
        if let Some(ellipsis) = props.and_then(|props| props.ellipsis.as_deref()) {
            paragraph.ellipsis = Some(ellipsis.to_owned());
        }
        if let Some(color) = inherited.shadow_color {
            let offset = inherited.shadow_offset.unwrap_or([0.0, 0.0]);
            let blur = inherited.shadow_radius.unwrap_or(0.0);
            text.shadow =
                (!color.is_transparent() && (offset != [0.0, 0.0] || blur > 0.0)).then(|| {
                    scene::TextShadow {
                        offset,
                        blur_sigma: (blur * 0.5).max(0.0),
                        color: color.0.to_be_bytes(),
                    }
                });
        } else if inherited.shadow_offset.is_some() || inherited.shadow_radius.is_some() {
            let offset = inherited.shadow_offset.unwrap_or([0.0, 0.0]);
            let blur = inherited.shadow_radius.unwrap_or(0.0);
            if offset != [0.0, 0.0] || blur > 0.0 {
                text.shadow = Some(scene::TextShadow {
                    offset,
                    blur_sigma: (blur * 0.5).max(0.0),
                    color: text.color,
                });
            }
        }
        if let Some(live) = node.text().filter(|live| *live.style == paragraph) {
            text.style = Arc::clone(&live.style);
        } else if *text.style != paragraph {
            text.style = Arc::new(paragraph);
        }
    }
    if next.image.is_some()
        && let Some(fit) = resolved.object_fit
    {
        next.image = Some(match fit {
            ResizeMode::Cover => scene::ContentMode::Crop,
            ResizeMode::Contain => scene::ContentMode::Fit,
            ResizeMode::Stretch => scene::ContentMode::Fill,
            ResizeMode::Center => scene::ContentMode::None,
            ResizeMode::ScaleDown => scene::ContentMode::ScaleDown,
        });
    }
    project_paint(&mut next.paint, resolved);
    project_geometry(&mut next, resolved, node, initial, cold);
    (next, inherited)
}

fn project_border_style(border: crate::style::BorderStyle) -> scene::StrokeLineStyle {
    match border {
        crate::style::BorderStyle::Dashed => scene::StrokeLineStyle::Dashed,
        crate::style::BorderStyle::Dotted => scene::StrokeLineStyle::Dotted,
        crate::style::BorderStyle::Solid => scene::StrokeLineStyle::Solid,
    }
}

fn project_paint(paint: &mut PaintProps, style: &ResolvedClassStyle) {
    use StyleKey as K;
    let defaults = ViewStyle::default();
    let view = style.view.as_deref().unwrap_or(&defaults);
    if style.was_set(K::BackgroundColor) {
        paint.fill = (!view.background_color.is_transparent())
            .then(|| view.background_color.0.to_be_bytes());
    }
    if style.was_set(K::TintColor) {
        paint.tint = view.tint_color.map(|color| color.0.to_be_bytes());
    }
    let corner_mask = style.authored_corners();
    if corner_mask != [false; 4] {
        let mut radii = paint.corner_radii.unwrap_or([paint.corner_radius; 4]);
        let resolved_radii = view.radii().to_array();
        for i in 0..4 {
            if corner_mask[i] {
                radii[i] = resolved_radii[i].0;
            }
        }
        paint.corner_radius = radii[0];
        paint.corner_radii = (!radii.iter().all(|&r| r == radii[0])).then_some(radii);
    }
    if style.was_set(K::CornerSmoothing) || style.was_set(K::BorderCurve) {
        paint.corner_curve =
            view.corner_curve
                .unwrap_or(if view.continuous_corners { 5.0 } else { 2.0 });
    }
    if style.is_border_hidden() {
        paint.borders.widths = [0.0; 4];
    } else {
        let width_mask = style.authored_border_widths();
        if width_mask != [false; 4] {
            let resolved_widths = view.borders.widths.to_array();
            for i in 0..4 {
                if width_mask[i] {
                    paint.borders.widths[i] = resolved_widths[i].0;
                }
            }
        }
    }
    let color_mask = style.authored_border_colors();
    if color_mask != [false; 4] {
        for i in 0..4 {
            if color_mask[i] {
                paint.borders.colors[i] = view.borders.colors[i].0.to_be_bytes();
            }
        }
    }
    if style.was_set(K::BorderStyle) {
        paint.borders.style = project_border_style(view.borders.style);
    }
    if style.is_outline_hidden() {
        paint.outline_width = 0.0;
    } else if style.was_set(K::OutlineWidth) {
        paint.outline_width = view.outline.width.0;
    }
    if style.was_set(K::OutlineColor) {
        paint.outline_color = view.outline.color.0.to_be_bytes();
    }
    if style.was_set(K::OutlineStyle) {
        paint.outline_style = project_border_style(view.outline.style);
    }
    if style.was_set(K::OutlineOffset) {
        paint.outline_offset = view.outline.offset.0;
    }
    if style.was_set(K::Opacity) {
        paint.alpha = (view.opacity < 1.0).then(|| opacity_byte(view.opacity));
    }
    if style.was_set(K::MixBlendMode) {
        paint.blend = match view.blend_mode {
            effects::BlendMode::Normal | effects::BlendMode::PlusDarker => {
                scene::BlendMode::SrcOver
            }
            effects::BlendMode::Multiply => scene::BlendMode::Multiply,
            effects::BlendMode::Screen => scene::BlendMode::Screen,
            effects::BlendMode::Overlay => scene::BlendMode::Overlay,
            effects::BlendMode::Darken => scene::BlendMode::Darken,
            effects::BlendMode::Lighten => scene::BlendMode::Lighten,
            effects::BlendMode::ColorDodge => scene::BlendMode::ColorDodge,
            effects::BlendMode::ColorBurn => scene::BlendMode::ColorBurn,
            effects::BlendMode::HardLight => scene::BlendMode::HardLight,
            effects::BlendMode::SoftLight => scene::BlendMode::SoftLight,
            effects::BlendMode::Difference => scene::BlendMode::Difference,
            effects::BlendMode::Exclusion => scene::BlendMode::Exclusion,
            effects::BlendMode::Hue => scene::BlendMode::Hue,
            effects::BlendMode::Saturation => scene::BlendMode::Saturation,
            effects::BlendMode::Color => scene::BlendMode::Color,
            effects::BlendMode::Luminosity => scene::BlendMode::Luminosity,
            effects::BlendMode::PlusLighter => scene::BlendMode::PlusLighter,
        };
    }
    let effects = view.effects.as_deref();
    if style.was_set(K::BoxShadow) {
        paint.box_shadows = effects
            .into_iter()
            .flat_map(|value| &value.box_shadows)
            .filter(|shadow| shadow.is_visible())
            .map(|shadow| scene::BoxShadow {
                offset: [shadow.offset_x.0, shadow.offset_y.0],
                blur_sigma: shadow.blur.0 * 0.5,
                spread: shadow.spread.0,
                color: shadow.color.0.to_be_bytes(),
                inset: shadow.inset,
            })
            .collect();
    }
    let filters = effects.map_or(&[][..], |value| value.filters.as_slice());
    if style.was_set(K::Filter) {
        paint.blur = effects::blur_radius(filters).0;
        paint.color_filter = effects::compose_color_matrices(filters).map(|matrix| {
            Arc::new(std::array::from_fn(|row| {
                std::array::from_fn(|column| matrix[row * 5 + column])
            }))
        });
        paint.drop_shadows = effects::drop_shadows(filters)
            .into_iter()
            .filter(|(_, _, _, color)| !color.is_transparent())
            .map(|(ox, oy, blur, color)| scene::DropShadow {
                offset: [ox.0, oy.0],
                blur_sigma: blur.0 * 0.5,
                color: color.0.to_be_bytes(),
            })
            .collect();
    }
    let backdrop = effects.map_or(&[][..], |value| value.backdrop_filters.as_slice());
    if style.was_set(K::BackdropFilter) {
        paint.backdrop = effects::blur_radius(backdrop).0;
    }
    let clip_path = effects.and_then(|value| value.clip_path.as_ref());
    if style.was_set(K::ClipPath) {
        paint.clip_shape = clip_path
            .cloned()
            .map(crate::tree::node::CompiledClipPath::new);
    }
}

pub(super) fn depends_on_size(view: &ViewStyle) -> bool {
    view.transform.has_fractions()
        || first_gradient(view).is_some_and(|gradient| {
            gradient.has_lengths() || !matches!(gradient.kind, GradientKind::Conic { .. })
        })
        || mask_images(view).iter().any(|gradient| {
            gradient.has_lengths() || !matches!(gradient.kind, GradientKind::Conic { .. })
        })
}

fn first_gradient(view: &ViewStyle) -> Option<&effects::Gradient> {
    view.effects.as_ref()?.background_images.first()
}

fn mask_images(view: &ViewStyle) -> &[effects::Gradient] {
    view.effects
        .as_ref()
        .map_or(&[][..], |effects| effects.mask_images.as_slice())
}

pub(super) fn project_geometry(
    next: &mut Presentation,
    style: &ResolvedClassStyle,
    node: NodeRef<'_>,
    initial: &InitialStyle,
    cold: Option<&NodeStyleCold>,
) {
    use StyleKey as K;
    let defaults = ViewStyle::default();
    let view = style.view.as_deref().unwrap_or(&defaults);
    let bounds = size(
        px(node.w().max(f32::EPSILON)),
        px(node.h().max(f32::EPSILON)),
    );
    let matrix_set = [K::Transform, K::Translate, K::Rotate, K::Scale]
        .into_iter()
        .any(|key| style.was_set(key));
    let origin_set = style.was_set(K::TransformOrigin);
    let backface_set = style.was_set(K::BackfaceVisibility);
    let perspective_set = style.was_perspective_set();
    next.transform = if matrix_set || origin_set || backface_set || perspective_set {
        let initial_tf = initial.transform();
        let mut transform = initial_tf.unwrap_or_else(TransformGeom::centered);
        if matrix_set {
            let (tx, ty, rotate_rad, scale_x, scale_y, matrix4) = decompose_transform(view, bounds);
            transform.translate_x = tx;
            transform.translate_y = ty;
            transform.rotate_rad = rotate_rad;
            transform.scale_x = scale_x;
            transform.scale_y = scale_y;
            transform.matrix4 = matrix4;
        }
        if origin_set {
            let pivot = |len| match len {
                DefiniteLength::Fraction(fraction) => (0.0, fraction.0),
                DefiniteLength::Absolute(length) => (length.to_points(REM_SIZE).0, 0.0),
            };
            let (x, ratio_x) = pivot(view.transform_origin.x);
            let (y, ratio_y) = pivot(view.transform_origin.y);
            transform.pivot = Some((x, y, ratio_x, ratio_y));
        }
        if backface_set {
            transform.backface_hidden = view.backface_hidden;
        }
        if perspective_set {
            transform.child_perspective = style.perspective.map(|p| p.0);
        }
        let has_custom_pivot = transform
            .pivot
            .is_some_and(|pivot| pivot != (0.0, 0.0, 0.5, 0.5));
        (!transform.is_identity() || transform.child_perspective.is_some() || has_custom_pivot)
            .then_some(transform)
    } else {
        initial.transform()
    };
    apply_translation_inset(next, cold);
    let gradient = first_gradient(view);
    next.paint.gradient = if style.was_set(K::BackgroundImage) {
        gradient.map(|gradient| project_gradient(gradient, bounds))
    } else {
        initial.gradient()
    };
    let masks = mask_images(view);
    next.paint.mask_images = if style.was_set(K::MaskImage) {
        masks
            .iter()
            .map(|gradient| project_gradient(gradient, bounds))
            .collect()
    } else {
        initial.mask_images()
    };
}

fn apply_translation_inset(next: &mut Presentation, cold: Option<&NodeStyleCold>) {
    if let Some(([top, right, bottom, left], InsetMode::Translate)) =
        cold.and_then(|c| c.layout_inset)
    {
        let transform = next.transform_mut();
        let dx = left - right;
        let dy = top - bottom;
        transform.translate_x += dx;
        transform.translate_y += dy;
        if let Some(ref mut m) = transform.matrix4 {
            m[12] += dx;
            m[13] += dy;
        }
    }
}

fn decompose_transform(
    view: &ViewStyle,
    bounds: Size<Points>,
) -> (f32, f32, f32, f32, f32, Option<[f32; 16]>) {
    if view.transform.is_identity() {
        return (0.0, 0.0, 0.0, 1.0, 1.0, None);
    }
    let transform = view.transform.resolve_fractions(bounds);
    let matrix = transform.matrix(|_| None);
    let has_skew = transform.ops().iter().any(|op| {
        matches!(op.kind, TransformKind::SkewX | TransformKind::SkewY) && op.value != 0.0
    });
    let needs_matrix4 = !matrix.is_2d() || has_skew;
    let (tx, ty, rotate_rad, scale_x, scale_y) = match matrix.decompose() {
        Some(parts) => (
            parts.translate[0].0,
            parts.translate[1].0,
            parts.rotate[2].0,
            f32_from_f64(parts.scale[0]),
            f32_from_f64(parts.scale[1]),
        ),
        None => (0.0, 0.0, 0.0, 1.0, 1.0),
    };
    (
        tx,
        ty,
        rotate_rad,
        scale_x,
        scale_y,
        needs_matrix4.then(|| matrix.0.map(f32_from_f64)),
    )
}

fn project_gradient(gradient: &effects::Gradient, bounds: Size<Points>) -> scene::Gradient {
    use std::f32::consts::{FRAC_PI_2, TAU};
    // CSS and Tailwind already subdivide Oklab and polar stops in the parser.
    let stops = |reach| {
        gradient
            .unrolled_stops(bounds, crate::style::geometry::percentage(reach))
            .into_iter()
            .map(|(color, at)| scene::ColorStop::srgb(at.0.clamp(0.0, 1.0), color.0.to_be_bytes()))
            .collect()
    };
    match gradient.kind {
        GradientKind::Radial { circle, size, x, y } => {
            let (x, y) = (x.0, y.0);
            let width = bounds.width.0;
            let height = bounds.height.0;
            let (rx, ry) =
                effects::radial_radii(circle, size, x * width, y * height, width, height);
            let resolved = gradient.resolved_stops(bounds);
            let first = resolved.first().map_or(0.0, |(_, at)| at.0);
            let last = resolved.last().map_or(1.0, |(_, at)| at.0);
            let period = last - first;
            if gradient.repeating && period > 1e-4 && rx > 0.0 && ry > 0.0 {
                let stops = resolved
                    .into_iter()
                    .map(|(color, at)| {
                        scene::ColorStop::srgb(
                            ((at.0 - first) / period).clamp(0.0, 1.0),
                            color.0.to_be_bytes(),
                        )
                    })
                    .collect();
                return scene::Gradient::Radial {
                    center: [x, y],
                    radii: [
                        if width > 0.0 { rx / width } else { 0.0 },
                        if height > 0.0 { ry / height } else { 0.0 },
                    ],
                    repeat: Some([first, period]),
                    stops,
                };
            }
            let reach = if last.is_finite() { last.max(1.0) } else { 1.0 };
            let stops = resolved
                .into_iter()
                .map(|(color, at)| {
                    scene::ColorStop::srgb((at.0 / reach).clamp(0.0, 1.0), color.0.to_be_bytes())
                })
                .collect();
            scene::Gradient::Radial {
                center: [x, y],
                radii: [
                    if width > 0.0 { rx * reach / width } else { 0.0 },
                    if height > 0.0 {
                        ry * reach / height
                    } else {
                        0.0
                    },
                ],
                repeat: None,
                stops,
            }
        }
        GradientKind::Conic { from, x, y } => scene::Gradient::Sweep {
            center: [x.0, y.0],
            start_angle_rad: from.0 - FRAC_PI_2,
            end_angle_rad: from.0 - FRAC_PI_2 + TAU,
            stops: stops(1.0),
        },
        kind => {
            let width = bounds.width.0;
            let height = bounds.height.0;
            let (x, y) = kind.linear_angle(bounds).map_or((0.0, 1.0), |angle| {
                let (sin, cos) = angle.sin_cos();
                (sin, -cos)
            });
            let half = (width * x.abs() + height * y.abs()) * 0.5;
            let (dx, dy) = (x * half / width, y * half / height);
            scene::Gradient::Linear {
                start: [0.5 - dx, 0.5 - dy],
                end: [0.5 + dx, 0.5 + dy],
                stops: stops(1.0),
            }
        }
    }
}

pub(super) fn apply_layout_insets(
    layout: &mut taffy::Style,
    [top, right, bottom, left]: [f32; 4],
    mode: InsetMode,
) {
    match mode {
        InsetMode::Padding => {
            let padding = &mut layout.padding;
            for (edge, inset) in [
                (&mut padding.top, top),
                (&mut padding.right, right),
                (&mut padding.bottom, bottom),
                (&mut padding.left, left),
            ] {
                if inset != 0.0
                    && let ExpandedLengthPercentage::Length(points) = edge.expand()
                {
                    *edge = taffy::LengthPercentage::length(points + inset);
                }
            }
        }
        InsetMode::Margin => {
            let margin = &mut layout.margin;
            for (edge, inset) in [
                (&mut margin.top, top),
                (&mut margin.right, right),
                (&mut margin.bottom, bottom),
                (&mut margin.left, left),
            ] {
                if inset != 0.0 {
                    match edge.expand() {
                        ExpandedLengthPercentageAuto::Length(points) => {
                            *edge = taffy::LengthPercentageAuto::length(points + inset);
                        }
                        ExpandedLengthPercentageAuto::Auto => {
                            *edge = taffy::LengthPercentageAuto::length(inset);
                        }
                        ExpandedLengthPercentageAuto::Percent(_) => {}
                    }
                }
            }
        }
        InsetMode::Translate => {}
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "opacity is rounded and clamped to a byte"
)]
pub(super) fn opacity_byte(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

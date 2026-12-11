//! Converts style values to the existing scene and layout contracts.

use std::sync::{Arc, LazyLock};

use style::{
    Color, EllipsizeMode, ResizeMode, ResolvedClassStyle, StyleKey, StylePatch, ViewStyle,
    effects::{self, GradientKind},
    geometry::{DefiniteLength, Points, REM_SIZE, Size, px, size},
    transform::{Matrix, TransformKind},
};
use taffy::style::{ExpandedLengthPercentage, ExpandedLengthPercentageAuto};

use crate::{cast::f32_from_f64, motion::AnimProp, scene};

use super::{InsetMode, NodeStyle};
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
    family: Option<style::FontFamily>,
    italic: Option<bool>,
    direction: Option<bool>,
    decoration: Option<(bool, bool)>,
    align: Option<(style::TextAlign, bool)>,
    height: Option<TextHeight>,
    no_wrap: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TextHeight {
    Points(f32),
    Multiple(f32),
}

impl InheritedText {
    fn with_style(
        mut self,
        text: &style::TextStyle,
        props: Option<&style::tailwind::ClassProps>,
        base_size: f32,
    ) -> Self {
        self.color = text.color.or(self.color);
        self.size = text
            .font_size_em
            .map(|em| self.size.unwrap_or(base_size) * em)
            .or(text.font_size.map(|size| size.0))
            .or(self.size);
        self.weight = text.font_weight.or(self.weight);
        self.family = text.font_family.or(self.family);
        self.italic = text.italic.or(self.italic);
        self.direction = text.writing_direction.or(self.direction);
        self.decoration = text
            .decoration
            .map(|d| (d.underline, d.line_through))
            .or(self.decoration);
        self.align = text
            .text_align
            .map(|align| (align, text.text_align_physical))
            .or(self.align);
        self.height = text
            .line_height_multiple
            .map(TextHeight::Multiple)
            .or_else(|| {
                text.line_height_em
                    .map(|value| TextHeight::Points(value * self.size.unwrap_or(base_size)))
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
            use scene::TextAlign as Scene;
            use style::TextAlign;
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
        if let Some(no_wrap) = self.no_wrap {
            paragraph.soft_wrap = !no_wrap;
        }
        paragraph
    }
}

pub(super) fn measurement_font(
    slot: &NodeStyle,
    resolved: &ResolvedClassStyle,
    inherited: InheritedText,
) -> (f32, scene::TextStyle) {
    let base = slot.initial.text();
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
    slot: &NodeStyle,
    resolved: &ResolvedClassStyle,
    inherited: InheritedText,
) -> (Presentation, InheritedText) {
    let mut next = slot.initial.to_presentation();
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
    project_geometry(&mut next, resolved, node, slot);
    (next, inherited)
}

fn project_paint(paint: &mut PaintProps, style: &ResolvedClassStyle) {
    use StyleKey as K;
    let defaults = ViewStyle::default();
    let view = style.view.as_deref().unwrap_or(&defaults);
    if style.was_set(K::BackgroundColor) || view.background_color != defaults.background_color {
        paint.fill = (!view.background_color.is_transparent())
            .then(|| view.background_color.0.to_be_bytes());
    }
    if style.was_set(K::TintColor) || view.tint_color.is_some() {
        paint.tint = view.tint_color.map(|color| color.0.to_be_bytes());
    }
    if style.was_set(K::BorderRadius) || view.radii() != defaults.radii() {
        let radii = view.radii().to_array().map(|radius| radius.0);
        paint.corner_radius = radii[0];
        paint.corner_radii = (!radii.iter().all(|&r| r == radii[0])).then_some(radii);
    }
    if style.was_set(K::CornerSmoothing)
        || style.was_set(K::BorderCurve)
        || view.corner_curve.is_some()
        || view.continuous_corners
    {
        paint.corner_curve =
            view.corner_curve
                .unwrap_or(if view.continuous_corners { 5.0 } else { 2.0 });
    }
    if style.was_set(K::BorderWidth)
        || style.was_set(K::BorderColor)
        || style.was_set(K::BorderStyle)
        || view.borders != defaults.borders
    {
        paint.borders = scene::EdgeBorders {
            widths: view.borders.widths.to_array().map(|width| width.0),
            colors: view.borders.colors.map(|color| color.0.to_be_bytes()),
        };
    }
    if style.was_set(K::OutlineWidth)
        || style.was_set(K::OutlineColor)
        || style.was_set(K::OutlineStyle)
        || view.outline != defaults.outline
    {
        paint.outline_width = view.outline.width.0;
        paint.outline_color = view.outline.color.0.to_be_bytes();
    }
    if style.was_set(K::Opacity) || view.opacity != 1.0 {
        paint.alpha = (view.opacity < 1.0).then(|| opacity_byte(view.opacity));
    }
    if style.was_set(K::MixBlendMode) || view.blend_mode != defaults.blend_mode {
        paint.blend = match view.blend_mode {
            effects::BlendMode::Multiply => scene::BlendMode::Multiply,
            effects::BlendMode::Screen => scene::BlendMode::Screen,
            _ => scene::BlendMode::SrcOver,
        };
    }
    let effects = view.effects.as_deref();
    if style.was_set(K::BoxShadow) || effects.is_some_and(|value| !value.box_shadows.is_empty()) {
        paint.box_shadows = effects
            .into_iter()
            .flat_map(|value| &value.box_shadows)
            .filter(|shadow| !shadow.inset && shadow.is_visible())
            .map(|shadow| scene::BoxShadow {
                offset: [shadow.offset_x.0, shadow.offset_y.0],
                blur_sigma: shadow.blur.0 * 0.5,
                spread: shadow.spread.0,
                color: shadow.color.0.to_be_bytes(),
            })
            .collect();
    }
    let filters = effects.map_or(&[][..], |value| value.filters.as_slice());
    if style.was_set(K::Filter) || !filters.is_empty() {
        paint.blur = effects::blur_radius(filters).0;
        paint.color_filter = effects::compose_color_matrices(filters).map(|matrix| {
            Arc::new(std::array::from_fn(|row| {
                std::array::from_fn(|column| matrix[row * 5 + column])
            }))
        });
    }
    let backdrop = effects.map_or(&[][..], |value| value.backdrop_filters.as_slice());
    if style.was_set(K::BackdropFilter) || !backdrop.is_empty() {
        paint.backdrop = effects::blur_radius(backdrop).0;
    }
}

pub(super) fn depends_on_size(view: &ViewStyle) -> bool {
    view.transform.has_fractions()
        || first_gradient(view).is_some_and(|gradient| {
            gradient.has_lengths() || !matches!(gradient.kind, GradientKind::Conic { .. })
        })
}

fn first_gradient(view: &ViewStyle) -> Option<&effects::Gradient> {
    view.effects.as_ref()?.background_images.first()
}

pub(super) fn project_geometry(
    next: &mut Presentation,
    style: &ResolvedClassStyle,
    node: NodeRef<'_>,
    slot: &NodeStyle,
) {
    use StyleKey as K;
    let defaults = ViewStyle::default();
    let view = style.view.as_deref().unwrap_or(&defaults);
    let bounds = size(
        px(node.w().max(f32::EPSILON)),
        px(node.h().max(f32::EPSILON)),
    );
    if !view.transform.is_identity()
        || [K::Transform, K::Translate, K::Rotate, K::Scale]
            .into_iter()
            .any(|key| style.was_set(key))
    {
        next.transform = project_transform(view, bounds);
    } else {
        next.transform = slot.initial.transform();
    }
    apply_translation_inset(next, slot);
    let gradient = first_gradient(view);
    next.paint.gradient = if style.was_set(K::BackgroundImage) || gradient.is_some() {
        gradient.map(|gradient| project_gradient(gradient, bounds))
    } else {
        slot.initial.gradient()
    };
}

fn apply_translation_inset(next: &mut Presentation, slot: &NodeStyle) {
    if let Some(([top, right, bottom, left], InsetMode::Translate)) = slot.layout_inset() {
        let transform = next.transform_mut();
        transform.translate_x += left - right;
        transform.translate_y += top - bottom;
    }
}

fn project_transform(view: &ViewStyle, bounds: Size<Points>) -> Option<TransformGeom> {
    if view.transform.is_identity() {
        return None;
    }
    let transform = view.transform.resolve_fractions(bounds);
    let mut matrix = transform.matrix(|_| None);
    if !matrix.is_2d() {
        // Compose the remaining operations in the original order.
        matrix = transform.matrix(|index| match transform.ops()[index].kind {
            TransformKind::RotateX | TransformKind::RotateY | TransformKind::Perspective => {
                Some(0.0)
            }
            _ => None,
        });
        if matrix == Matrix::IDENTITY {
            return None;
        }
    }
    let parts = matrix.decompose()?;
    let pivot = |len| match len {
        DefiniteLength::Fraction(fraction) => (0.0, fraction.0),
        DefiniteLength::Absolute(length) => (length.to_points(REM_SIZE).0, 0.0),
    };
    let (x, ratio_x) = pivot(view.transform_origin.x);
    let (y, ratio_y) = pivot(view.transform_origin.y);
    Some(TransformGeom {
        translate_x: parts.translate[0].0,
        translate_y: parts.translate[1].0,
        rotate_rad: parts.rotate[2].0,
        scale_x: f32_from_f64(parts.scale[0]),
        scale_y: f32_from_f64(parts.scale[1]),
        pivot: Some((x, y, ratio_x, ratio_y)),
    })
}

fn project_gradient(gradient: &effects::Gradient, bounds: Size<Points>) -> scene::Gradient {
    use std::f32::consts::{FRAC_PI_2, TAU};
    // CSS and Tailwind already subdivide Oklab and polar stops in the parser.
    let stops = |reach| {
        gradient
            .unrolled_stops(bounds, style::geometry::percentage(reach))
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

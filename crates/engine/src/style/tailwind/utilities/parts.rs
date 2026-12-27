use super::{
    Arc, BoxShadow, ClassProps, Color, ColorStop, Filter, FontVariant, Gradient, GradientKind,
    KeyframeAnimation, Len, Part, Points, Size, Style, StyleKey, StyleValue, TextShadow, Theme,
    TransformKind, TransformProperty, Transition, TransitionProps, css, mixed, percentage, point,
    preset, px,
};

/// Groups of properties [`Parts::finish`] writes.
pub(crate) mod touched {
    pub(crate) const SCREEN: u16 = 1;
    pub(crate) const TRANSFORM: u16 = 2;
    pub(crate) const SHADOWS: u16 = 4;
    pub(crate) const GRADIENT: u16 = 8;
    pub(crate) const FILTERS: u16 = 16;
    pub(crate) const BACKDROP: u16 = 32;
    pub(crate) const FONT_VARIANT: u16 = 64;
    pub(crate) const TRANSITION: u16 = 128;
    pub(crate) const ANIMATE: u16 = 256;
    pub(crate) const TEXT_SHADOW: u16 = 512;
}

/// The transform properties parts set ([`Parts::transform_parts`]).
mod transform_part {
    pub(super) const TRANSLATE: u8 = 1;
    pub(super) const ROTATE: u8 = 2;
    pub(super) const SCALE: u8 = 4;
    pub(super) const TRANSFORM: u8 = 8;
}

/// Accumulated [`Part`]s of the matching rules, later ones winning.
#[derive(Debug, Default)]
pub(crate) struct Parts {
    /// [`touched`] groups the parts pushed since this was last cleared.
    pub(crate) touched: u16,
    /// The [`transform_part`]s pushed since this was last cleared.
    pub(crate) transform_parts: u8,
    translate: [Option<Len>; 2],
    /// The `rotate` property.
    rotate: Option<f32>,
    /// The `transform` property's `rotateX()`, `rotateY()`, `rotateZ()`.
    rotate_3d: [Option<f32>; 3],
    scale: [Option<f32>; 2],
    skew: [Option<f32>; 2],
    /// `perspective-none` is `Some(None)`.
    pub(crate) perspective: Option<Option<f32>>,
    transform_set: bool,
    shadow: Option<Arc<[BoxShadow]>>,
    shadow_color: Option<Color>,
    shadow_alpha: Option<f32>,
    inset_shadow: Option<Arc<[BoxShadow]>>,
    inset_shadow_color: Option<Color>,
    inset_shadow_alpha: Option<f32>,
    ring: Option<f32>,
    ring_inset: bool,
    ring_color: Option<Color>,
    ring_offset: Option<f32>,
    ring_offset_color: Option<Color>,
    inset_ring: Option<f32>,
    inset_ring_color: Option<Color>,
    shadows_set: bool,
    /// The gradient, and whether it mixes `in oklab` whatever its colors.
    gradient: Option<Option<(GradientKind, bool)>>,
    stops: [Option<Color>; 3],
    /// The stops' colors are legacy sRGB ones.
    legacy_stops: [bool; 3],
    stop_positions: [Option<f32>; 3],
    filters: [Option<Filter>; 9],
    /// After the filters of `filters`.
    drop_shadows: Option<Arc<[Filter]>>,
    drop_shadow_color: Option<Color>,
    drop_shadow_alpha: Option<f32>,
    filters_set: bool,
    backdrop: [Option<Filter>; 9],
    backdrop_set: bool,
    font_variant: Option<u8>,
    transition_props: Option<u8>,
    duration: Option<f32>,
    ease: Option<[f32; 4]>,
    spring: Option<crate::style::effects::Spring>,
    delay: Option<f32>,
    transition_none: bool,
    animate: Option<Option<KeyframeAnimation>>,
    text_shadow: Option<Arc<[TextShadow]>>,
    text_shadow_color: Option<Color>,
    text_shadow_alpha: Option<f32>,
    /// `w-screen` and friends, resolved against the window.
    pub(crate) screen: Vec<(StyleKey, f32, f32)>,
    /// CSS's `currentColor`: the ring's color when no class sets one.
    pub(crate) current: Color,
    /// The advance of the node font's `0`.
    pub(crate) ch: f32,
}

impl Parts {
    pub(super) fn push(&mut self, part: Part) {
        use Part::*;
        self.touched |= match &part {
            TranslateX(_) | TranslateY(_) | Rotate(_) | RotateX(_) | RotateY(_) | RotateZ(_)
            | ScaleX(_) | ScaleY(_) | SkewX(_) | SkewY(_) | Perspective(_) | TransformNone
            | TranslateNone | ScaleNone | RotateNone => touched::TRANSFORM,
            Shadow(_) | ShadowColor(_) | ShadowAlpha(_) | InsetShadow(_) | InsetShadowColor(_)
            | InsetShadowAlpha(_) | Ring(_) | RingInset | RingColor(_) | RingOffset(_)
            | RingOffsetColor(_) | InsetRing(_) | InsetRingColor(_) => touched::SHADOWS,
            Gradient(_) | ArbitraryGradient(_) | GradientNone | From(..) | Via(..) | To(..)
            | FromPos(_) | ViaPos(_) | ToPos(_) => touched::GRADIENT,
            Filter {
                backdrop: false, ..
            }
            | FilterNone { backdrop: false }
            | DropShadows(_)
            | DropShadowColor(_)
            | DropShadowAlpha(_) => touched::FILTERS,
            Filter { backdrop: true, .. } | FilterNone { backdrop: true } => touched::BACKDROP,
            FontVariant { .. } => touched::FONT_VARIANT,
            TransitionProps(_) | Duration(_) | Ease(_) | Spring(_) | Delay(_) | TransitionNone => {
                touched::TRANSITION
            }
            Animate(_) => touched::ANIMATE,
            TextShadow(_) | TextShadowColor(_) | TextShadowAlpha(_) => touched::TEXT_SHADOW,
        };
        self.transform_parts |= match &part {
            TranslateX(_) | TranslateY(_) | TranslateNone => transform_part::TRANSLATE,
            Rotate(_) | RotateNone => transform_part::ROTATE,
            ScaleX(_) | ScaleY(_) | ScaleNone => transform_part::SCALE,
            RotateX(_) | RotateY(_) | RotateZ(_) | SkewX(_) | SkewY(_) | TransformNone => {
                transform_part::TRANSFORM
            }
            _ => 0,
        };
        match part {
            TranslateX(l) => (self.translate[0], self.transform_set) = (Some(l), true),
            TranslateY(l) => (self.translate[1], self.transform_set) = (Some(l), true),
            Rotate(d) => (self.rotate, self.transform_set) = (Some(d), true),
            RotateX(d) => (self.rotate_3d[0], self.transform_set) = (Some(d), true),
            RotateY(d) => (self.rotate_3d[1], self.transform_set) = (Some(d), true),
            RotateZ(d) => (self.rotate_3d[2], self.transform_set) = (Some(d), true),
            ScaleX(s) => (self.scale[0], self.transform_set) = (Some(s), true),
            ScaleY(s) => (self.scale[1], self.transform_set) = (Some(s), true),
            SkewX(d) => (self.skew[0], self.transform_set) = (Some(d), true),
            SkewY(d) => (self.skew[1], self.transform_set) = (Some(d), true),
            Perspective(p) => (self.perspective, self.transform_set) = (Some(p), true),
            // `translate`, `rotate` and `scale` are properties of their
            // own: `transform: none` leaves them.
            TransformNone => {
                self.rotate_3d = [None; 3];
                self.skew = [None; 2];
                self.transform_set = true;
            }
            TranslateNone => (self.translate, self.transform_set) = ([None; 2], true),
            ScaleNone => (self.scale, self.transform_set) = ([None; 2], true),
            RotateNone => (self.rotate, self.transform_set) = (None, true),
            Shadow(s) => (self.shadow, self.shadows_set) = (Some(s), true),
            ShadowColor(c) => (self.shadow_color, self.shadows_set) = (Some(c), true),
            ShadowAlpha(a) => (self.shadow_alpha, self.shadows_set) = (Some(a), true),
            InsetShadow(s) => (self.inset_shadow, self.shadows_set) = (Some(s), true),
            InsetShadowColor(c) => (self.inset_shadow_color, self.shadows_set) = (Some(c), true),
            InsetShadowAlpha(a) => (self.inset_shadow_alpha, self.shadows_set) = (Some(a), true),
            Ring(w) => (self.ring, self.shadows_set) = (Some(w), true),
            RingInset => (self.ring_inset, self.shadows_set) = (true, true),
            RingColor(c) => (self.ring_color, self.shadows_set) = (Some(c), true),
            RingOffset(w) => (self.ring_offset, self.shadows_set) = (Some(w), true),
            RingOffsetColor(c) => (self.ring_offset_color, self.shadows_set) = (Some(c), true),
            InsetRing(w) => (self.inset_ring, self.shadows_set) = (Some(w), true),
            InsetRingColor(c) => (self.inset_ring_color, self.shadows_set) = (Some(c), true),
            Gradient(k) => self.gradient = Some(Some((k, true))),
            ArbitraryGradient(k) => self.gradient = Some(Some((k, false))),
            GradientNone => self.gradient = Some(None),
            From(c, legacy) => (self.stops[0], self.legacy_stops[0]) = (Some(c), legacy),
            Via(c, legacy) => (self.stops[1], self.legacy_stops[1]) = (Some(c), legacy),
            To(c, legacy) => (self.stops[2], self.legacy_stops[2]) = (Some(c), legacy),
            FromPos(p) => self.stop_positions[0] = Some(p),
            ViaPos(p) => self.stop_positions[1] = Some(p),
            ToPos(p) => self.stop_positions[2] = Some(p),
            Filter {
                backdrop: false,
                slot,
                filter,
            } => {
                self.filters[slot as usize] = filter;
                self.filters_set = true;
            }
            Filter {
                backdrop: true,
                slot,
                filter,
            } => {
                self.backdrop[slot as usize] = filter;
                self.backdrop_set = true;
            }
            FilterNone { backdrop: false } => {
                self.filters = [None; 9];
                self.drop_shadows = None;
                self.filters_set = true;
            }
            DropShadows(layers) => {
                self.drop_shadows = Some(layers);
                self.filters_set = true;
            }
            DropShadowColor(c) => (self.drop_shadow_color, self.filters_set) = (Some(c), true),
            DropShadowAlpha(a) => (self.drop_shadow_alpha, self.filters_set) = (Some(a), true),
            FilterNone { backdrop: true } => {
                self.backdrop = [None; 9];
                self.backdrop_set = true;
            }
            FontVariant { set, clear } => {
                let bits = self.font_variant.unwrap_or(0);
                self.font_variant = Some(bits & !clear | set);
            }
            TransitionProps(p) => {
                self.transition_props = Some(p);
                self.transition_none = false;
            }
            Duration(ms) => self.duration = Some(ms),
            // The later timing function wins, as one property.
            Ease(e) => (self.ease, self.spring) = (Some(e), None),
            Spring(s) => self.spring = Some(s),
            Delay(ms) => self.delay = Some(ms),
            TransitionNone => {
                self.transition_none = true;
                self.transition_props = None;
            }
            Animate(k) => self.animate = Some(k.map(preset)),
            TextShadow(layers) => self.text_shadow = Some(layers),
            TextShadowColor(c) => self.text_shadow_color = Some(c),
            TextShadowAlpha(a) => self.text_shadow_alpha = Some(a),
        }
    }

    /// Writes the built properties of the [`touched`] groups in `only`
    /// into `style`; `window` resolves window-relative lengths.
    pub(crate) fn finish(
        &self,
        style: &mut Style,
        props: &mut ClassProps,
        theme: &Theme,
        window: Size<Points>,
        only: u16,
    ) {
        let has = |group: u16| only & group != 0;
        for &(key, fw, fh) in self.screen.iter().filter(|_| has(touched::SCREEN)) {
            let _ = style.set_key(
                key,
                StyleValue::Number(fw * window.width.0 + fh * window.height.0),
            );
        }
        if self.transform_set && has(touched::TRANSFORM) {
            // CSS: `translate`, `rotate`, `scale`, then `transform`
            // (`rotateX() rotateY() rotateZ() skewX() skewY()`, as Tailwind
            // writes it); a list applies right to left. Each is a property of
            // its own: only those the rules set are written, so an inline
            // style's others stay (and an important rule's pass writes only
            // its own).
            // `perspective-*` is CSS's `perspective` property: depth for the
            // children, not a step of the view's own transform.
            if let Some(value) = self.perspective {
                style.set_perspective(value.map(px));
            }
            let step = |kind, v| (kind, v);
            if self.transform_parts & transform_part::TRANSLATE != 0 {
                let mut steps = Vec::new();
                for (i, t) in self.translate.iter().enumerate() {
                    steps.extend(match (i, t) {
                        (0, Some(Len::Points(v))) => Some(step(TransformKind::TranslateX, *v)),
                        (0, Some(Len::Fraction(f))) => {
                            Some(step(TransformKind::TranslateXFraction, *f))
                        }
                        (1, Some(Len::Points(v))) => Some(step(TransformKind::TranslateY, *v)),
                        (1, Some(Len::Fraction(f))) => {
                            Some(step(TransformKind::TranslateYFraction, *f))
                        }
                        _ => None,
                    });
                }
                let _ = style.set_transform(TransformProperty::Translate, &steps);
            }
            if self.transform_parts & transform_part::ROTATE != 0 {
                let steps: Vec<_> = self
                    .rotate
                    .map(|r| step(TransformKind::Rotate, r))
                    .into_iter()
                    .collect();
                let _ = style.set_transform(TransformProperty::Rotate, &steps);
            }
            if self.transform_parts & transform_part::SCALE != 0 {
                let steps: Vec<_> = match self.scale {
                    [Some(x), Some(y)] if x == y => vec![step(TransformKind::Scale, x)],
                    [x, y] => x
                        .map(|x| step(TransformKind::ScaleX, x))
                        .into_iter()
                        .chain(y.map(|y| step(TransformKind::ScaleY, y)))
                        .collect(),
                };
                let _ = style.set_transform(TransformProperty::Scale, &steps);
            }
            if self.transform_parts & transform_part::TRANSFORM != 0 {
                let [x, y, z] = self.rotate_3d;
                let steps: Vec<_> = [
                    (TransformKind::RotateX, x),
                    (TransformKind::RotateY, y),
                    (TransformKind::Rotate, z),
                    (TransformKind::SkewX, self.skew[0]),
                    (TransformKind::SkewY, self.skew[1]),
                ]
                .into_iter()
                .filter_map(|(kind, v)| Some(step(kind, v?)))
                .collect();
                let _ = style.set_transform(TransformProperty::Transform, &steps);
            }
        }
        if self.shadows_set && has(touched::SHADOWS) {
            let current = self.current;
            // A color class replaces the layers' colors, alpha too
            // (Tailwind's `--tw-shadow-color` mixed at `--tw-shadow-alpha`).
            let recolor = |layers: &[BoxShadow],
                           color: Option<Color>,
                           alpha: Option<f32>|
             -> Vec<BoxShadow> {
                layers
                    .iter()
                    .map(|l| match color {
                        Some(c) => BoxShadow {
                            color: mixed(c, alpha.unwrap_or(1.0)),
                            ..*l
                        },
                        None => *l,
                    })
                    .collect()
            };
            // CSS order, top layer first: inset shadow, inset ring, ring
            // offset, ring, shadow.
            let mut list = Vec::new();
            if let Some(s) = &self.inset_shadow {
                list.extend(recolor(s, self.inset_shadow_color, self.inset_shadow_alpha));
            }
            if let Some(w) = self.inset_ring {
                list.push(BoxShadow {
                    spread: px(w),
                    color: self.inset_ring_color.unwrap_or(current),
                    inset: true,
                    ..BoxShadow::default()
                });
            }
            let offset = self.ring_offset.unwrap_or(0.0);
            if let Some(w) = self.ring {
                if offset > 0.0 {
                    list.push(BoxShadow {
                        spread: px(offset),
                        color: self.ring_offset_color.unwrap_or(Color(0xffff_ffff)),
                        inset: self.ring_inset,
                        ..BoxShadow::default()
                    });
                }
                list.push(BoxShadow {
                    spread: px(w + offset),
                    color: self.ring_color.unwrap_or(current),
                    inset: self.ring_inset,
                    ..BoxShadow::default()
                });
            }
            if let Some(s) = &self.shadow {
                list.extend(recolor(s, self.shadow_color, self.shadow_alpha));
            }
            style.set_box_shadows(list);
        }
        if let Some(gradient) = self.gradient.filter(|_| has(touched::GRADIENT)) {
            match gradient {
                None => style.set_background_images(Vec::new()),
                Some((kind, oklab)) => {
                    let [from, via, to] = self.stops;
                    let [fp, vp, tp] = self.stop_positions;
                    let mut stops = vec![ColorStop {
                        color: from.unwrap_or(Color::TRANSPARENT),
                        position: Some(percentage(fp.unwrap_or(0.0)).into()),
                    }];
                    if let Some(via) = via {
                        stops.push(ColorStop {
                            color: via,
                            position: Some(percentage(vp.unwrap_or(0.5)).into()),
                        });
                    }
                    stops.push(ColorStop {
                        color: to.unwrap_or(Color::TRANSPARENT),
                        position: Some(percentage(tp.unwrap_or(1.0)).into()),
                    });
                    // Tailwind's gradients mix `in oklab`; at an arbitrary
                    // position, as CSS does without a method: in Oklab
                    // unless every color is a legacy one (the ends Tailwind
                    // leaves out are `#0000`).
                    let modern = (0..3).any(|i| self.stops[i].is_some() && !self.legacy_stops[i]);
                    let method = if oklab || modern {
                        css::Interpolation::OKLAB
                    } else {
                        css::Interpolation::SRGB
                    };
                    style.set_background_images(vec![Gradient {
                        kind,
                        stops: css::interpolate_stops(stops, method),
                        repeating: false,
                    }]);
                }
            }
        }
        if self.filters_set && has(touched::FILTERS) {
            let drop = self.drop_shadows.as_deref().unwrap_or_default();
            let color = self
                .drop_shadow_color
                .map(|c| mixed(c, self.drop_shadow_alpha.unwrap_or(1.0)));
            let drop = drop.iter().map(|f| match (f, color) {
                (Filter::DropShadow { .. }, Some(c)) => {
                    let mut f = *f;
                    if let Filter::DropShadow { color, .. } = &mut f {
                        *color = c;
                    }
                    f
                }
                _ => *f,
            });
            style.set_filters(
                self.filters.iter().flatten().copied().chain(drop).collect(),
                false,
            );
        }
        if self.backdrop_set && has(touched::BACKDROP) {
            style.set_filters(self.backdrop.iter().flatten().copied().collect(), true);
        }
        if let Some(bits) = self.font_variant.filter(|_| has(touched::FONT_VARIANT)) {
            style.text.font_variant = Some(FontVariant(bits));
        }
        if !has(touched::TRANSITION) {
        } else if self.transition_none {
            style.view.transition = None;
        } else if self.transition_props.is_some()
            || self.duration.is_some()
            || self.ease.is_some()
            || self.spring.is_some()
        {
            let (duration, ease) = theme.transition;
            style.view.transition = Some(Transition {
                // CSS's initial `transition-property` is `all`.
                properties: TransitionProps(self.transition_props.unwrap_or(TransitionProps::ALL)),
                duration: self.duration.unwrap_or(if self.transition_props.is_some() {
                    duration
                } else {
                    0.0
                }),
                delay: self.delay.unwrap_or(0.0),
                easing: self.ease.unwrap_or(ease),
                spring: self.spring,
            });
        }
        if let Some(k) = self.animate.filter(|_| has(touched::ANIMATE)) {
            style.view.animation = k;
        }
        if let Some(layers) = self
            .text_shadow
            .as_ref()
            .filter(|_| has(touched::TEXT_SHADOW))
        {
            // One text shadow natively: the widest layer stands for all.
            let mut shadow = layers
                .iter()
                .copied()
                .max_by(|a, b| a.radius.0.total_cmp(&b.radius.0));
            let color = self
                .text_shadow_color
                .map(|c| mixed(c, self.text_shadow_alpha.unwrap_or(1.0)));
            if let (Some(s), Some(c)) = (shadow.as_mut(), color) {
                s.color = c;
            }
            match shadow {
                Some(s) => {
                    style.text.shadow_color = Some(s.color);
                    style.text.shadow_offset = Some(point(s.offset_x, s.offset_y));
                    style.text.shadow_radius = Some(s.radius);
                }
                None => {
                    style.text.shadow_color = None;
                    style.text.shadow_offset = None;
                    style.text.shadow_radius = None;
                }
            }
            props.text_shadows = Some(match color {
                Some(color) => layers.iter().map(|l| TextShadow { color, ..*l }).collect(),
                None => layers.to_vec(),
            });
        }
    }
}

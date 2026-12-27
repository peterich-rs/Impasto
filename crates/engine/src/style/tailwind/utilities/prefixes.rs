use super::{
    Arc, Color, ColorSlot, Decl, Filter, GradientKind, Handler, K, Length, Part, PropDecl,
    PropertyValue, StyleDecl, StyleValue, TextShadow, alpha_of, arb, arbitrary, arbitrary_hinted,
    arbitrary_num, arbitrary_points, auto_tracks, blur, border, clamp, class_length, color, count,
    css, current, deg, degrees, drop_shadows, env_value, filter, fraction, grid_template, int,
    legacy_color, length_value, line_height, line_index, millis, mixes_current, num, one,
    opacity_factor, outline_width, part, percent_factor, percentage, px, radius, ring_length,
    scale_factor, set, setc, setn, sets, shadow_layers, signed, size, sized, spacing,
    spacing_value, stop_position, svg_paint, text, translate, unhinted,
};

/// Prefixed utilities, longest prefixes first where they overlap.
pub(super) static PREFIXES: &[(&str, Handler)] = &[
    // Spacing.
    ("px", |t, v, n| {
        one(spacing(K::PaddingHorizontal, t, v, n, false)?)
    }),
    ("py", |t, v, n| {
        one(spacing(K::PaddingVertical, t, v, n, false)?)
    }),
    ("pt", |t, v, n| one(spacing(K::PaddingTop, t, v, n, false)?)),
    ("pr", |t, v, n| {
        one(spacing(K::PaddingRight, t, v, n, false)?)
    }),
    ("pb", |t, v, n| {
        one(spacing(K::PaddingBottom, t, v, n, false)?)
    }),
    ("pl", |t, v, n| {
        one(spacing(K::PaddingLeft, t, v, n, false)?)
    }),
    ("ps", |t, v, n| {
        one(spacing(K::PaddingStart, t, v, n, false)?)
    }),
    ("pe", |t, v, n| one(spacing(K::PaddingEnd, t, v, n, false)?)),
    ("p", |t, v, n| one(spacing(K::Padding, t, v, n, false)?)),
    ("mx", |t, v, n| {
        one(spacing(K::MarginHorizontal, t, v, n, true)?)
    }),
    ("my", |t, v, n| {
        one(spacing(K::MarginVertical, t, v, n, true)?)
    }),
    ("mt", |t, v, n| one(spacing(K::MarginTop, t, v, n, true)?)),
    ("mr", |t, v, n| one(spacing(K::MarginRight, t, v, n, true)?)),
    ("mb", |t, v, n| {
        one(spacing(K::MarginBottom, t, v, n, true)?)
    }),
    ("ml", |t, v, n| one(spacing(K::MarginLeft, t, v, n, true)?)),
    ("ms", |t, v, n| one(spacing(K::MarginStart, t, v, n, true)?)),
    ("me", |t, v, n| one(spacing(K::MarginEnd, t, v, n, true)?)),
    ("m", |t, v, n| one(spacing(K::Margin, t, v, n, true)?)),
    ("gap-x", |t, v, _| {
        one(set(K::ColumnGap, spacing_value(t, v, false, false)?))
    }),
    ("gap-y", |t, v, _| {
        one(set(K::RowGap, spacing_value(t, v, false, false)?))
    }),
    ("gap", |t, v, _| {
        one(set(K::Gap, spacing_value(t, v, false, false)?))
    }),
    // `space-*` gives the children but the last a margin (the view's
    // `ClassProps::space`, which the core gives them).
    ("space-x", |t, v, n| {
        let margin = K::MarginRight.length_value(spacing_value(t, v, n, false)?);
        one(Decl::Prop(PropDecl::Space(false, margin.ok()?)))
    }),
    ("space-y", |t, v, n| {
        let margin = K::MarginBottom.length_value(spacing_value(t, v, n, false)?);
        one(Decl::Prop(PropDecl::Space(true, margin.ok()?)))
    }),
    // Insets.
    ("inset-x", |t, v, n| {
        let l = length_value(t, v, n, true)?;
        Some(vec![set(K::Left, l), set(K::Right, l)])
    }),
    ("inset-y", |t, v, n| {
        let l = length_value(t, v, n, true)?;
        Some(vec![set(K::Top, l), set(K::Bottom, l)])
    }),
    ("inset", |t, v, n| {
        let l = length_value(t, v, n, true)?;
        Some(vec![
            set(K::Top, l),
            set(K::Right, l),
            set(K::Bottom, l),
            set(K::Left, l),
        ])
    }),
    ("top", |t, v, n| {
        if let Some(env) = env_value(v) {
            return if n { None } else { one(arb(K::Top, &env?)?) };
        }
        one(set(K::Top, length_value(t, v, n, true)?))
    }),
    ("right", |t, v, n| {
        if let Some(env) = env_value(v) {
            return if n { None } else { one(arb(K::Right, &env?)?) };
        }
        one(set(K::Right, length_value(t, v, n, true)?))
    }),
    ("bottom", |t, v, n| {
        if let Some(env) = env_value(v) {
            return if n { None } else { one(arb(K::Bottom, &env?)?) };
        }
        one(set(K::Bottom, length_value(t, v, n, true)?))
    }),
    ("left", |t, v, n| {
        if let Some(env) = env_value(v) {
            return if n { None } else { one(arb(K::Left, &env?)?) };
        }
        one(set(K::Left, length_value(t, v, n, true)?))
    }),
    ("inset-s", |t, v, n| {
        one(set(K::Start, length_value(t, v, n, true)?))
    }),
    ("inset-e", |t, v, n| {
        one(set(K::End, length_value(t, v, n, true)?))
    }),
    ("start", |t, v, n| {
        one(set(K::Start, length_value(t, v, n, true)?))
    }),
    ("end", |t, v, n| {
        one(set(K::End, length_value(t, v, n, true)?))
    }),
    ("z", |_, v, n| {
        // `z-index` takes integers: bare positive ones, any arbitrary one.
        let z = match v {
            "auto" if !n => 0.0,
            v => match arbitrary(v) {
                Some(a) => unhinted(&a).trim().parse::<i32>().ok()? as f32,
                None => int(v)?,
            },
        };
        one(setn(K::ZIndex, if n { -z } else { z }))
    }),
    // Sizing.
    ("min-w", |t, v, _| size(t, v, K::MinWidth, true)),
    ("max-w", |t, v, _| size(t, v, K::MaxWidth, true)),
    ("min-h", |t, v, _| size(t, v, K::MinHeight, false)),
    ("max-h", |t, v, _| size(t, v, K::MaxHeight, false)),
    ("size", |t, v, _| {
        // `screen` is `100vw` or `100vh`, one axis's.
        if v == "screen" {
            return None;
        }
        let mut w = size(t, v, K::Width, true)?;
        w.extend(size(t, v, K::Height, false)?);
        Some(w)
    }),
    ("w", |t, v, _| size(t, v, K::Width, true)),
    ("h", |t, v, _| size(t, v, K::Height, false)),
    ("basis", |t, v, _| {
        if let Some(w) = t.containers.get(v) {
            return one(setn(K::FlexBasis, *w));
        }
        one(set(K::FlexBasis, length_value(t, v, false, true)?))
    }),
    ("aspect", |t, v, _| {
        let r = match t.aspect.get(v) {
            Some(r) => *r,
            None => match arbitrary(v) {
                Some(a) => fraction(&a.replace(' ', "")).or_else(|| arbitrary_num(&a))?,
                None => fraction(v)?,
            },
        };
        one(setn(K::AspectRatio, r))
    }),
    // Flex and grid.
    ("flex", |t, v, _| {
        if let Some(n) = int(v) {
            return Some(vec![
                setn(K::FlexGrow, n),
                setn(K::FlexShrink, 1.0),
                setn(K::FlexBasis, 0.0),
            ]);
        }
        // `flex-[2]`, `flex-[2_1_0%]`, `flex-[auto]`: the CSS shorthand,
        // as a style's `flex` reads it.
        let a = arbitrary(v)?;
        let (grow, shrink, basis) = css::flex(&a)?;
        let basis = match basis {
            None => px(0.0).into(),
            Some("auto") => Length::Auto,
            Some(b) => length_value(t, &format!("[{b}]"), false, true)?,
        };
        Some(vec![
            setn(K::FlexGrow, grow),
            setn(K::FlexShrink, shrink),
            set(K::FlexBasis, basis),
        ])
    }),
    ("grow", |_, v, _| {
        one(setn(
            K::FlexGrow,
            int(v).or_else(|| arbitrary(v).and_then(|a| arbitrary_num(&a)))?,
        ))
    }),
    ("shrink", |_, v, _| {
        one(setn(
            K::FlexShrink,
            int(v).or_else(|| arbitrary(v).and_then(|a| arbitrary_num(&a)))?,
        ))
    }),
    // Tailwind CSS has no negative grid templates, spans or auto tracks.
    ("grid-cols", |_, v, n| {
        one(Decl::Set(K::GridTemplateColumns, grid_template(v, n)?))
    }),
    ("grid-rows", |_, v, n| {
        one(Decl::Set(K::GridTemplateRows, grid_template(v, n)?))
    }),
    ("col-span", |_, v, n| {
        let c = count(v, n)?;
        one(Decl::Set(
            K::GridColumn,
            PropertyValue::GridLine(crate::style::grid::span(c)),
        ))
    }),
    ("row-span", |_, v, n| {
        let c = count(v, n)?;
        one(Decl::Set(
            K::GridRow,
            PropertyValue::GridLine(crate::style::grid::span(c)),
        ))
    }),
    ("col-start", |_, v, n| {
        one(Decl::Set(
            K::GridColumnStart,
            PropertyValue::GridPlacement(line_index(v, n)?),
        ))
    }),
    ("col-end", |_, v, n| {
        one(Decl::Set(
            K::GridColumnEnd,
            PropertyValue::GridPlacement(line_index(v, n)?),
        ))
    }),
    ("row-start", |_, v, n| {
        one(Decl::Set(
            K::GridRowStart,
            PropertyValue::GridPlacement(line_index(v, n)?),
        ))
    }),
    ("row-end", |_, v, n| {
        one(Decl::Set(
            K::GridRowEnd,
            PropertyValue::GridPlacement(line_index(v, n)?),
        ))
    }),
    ("col", |_, v, n| {
        let line = match arbitrary(v) {
            // Left to the style, which logs an invalid one and sets
            // nothing, as a browser drops an invalid declaration.
            Some(a) if !n => return Some(arb(K::GridColumn, unhinted(&a)).into_iter().collect()),
            // `-col-[2]`: Tailwind CSS's `calc(2 * -1)`; anything else
            // negated is a declaration a browser drops.
            Some(_) => {
                return Some(line_index(v, n).map_or_else(Vec::new, |l| {
                    vec![Decl::Set(
                        K::GridColumn,
                        PropertyValue::GridLine(crate::style::grid::line_from(l)),
                    )]
                }));
            }
            None => line_index(v, n)?,
        };
        one(Decl::Set(
            K::GridColumn,
            PropertyValue::GridLine(crate::style::grid::line_from(line)),
        ))
    }),
    ("row", |_, v, n| {
        let line = match arbitrary(v) {
            // As `col`.
            Some(a) if !n => return Some(arb(K::GridRow, unhinted(&a)).into_iter().collect()),
            Some(_) => {
                return Some(line_index(v, n).map_or_else(Vec::new, |l| {
                    vec![Decl::Set(
                        K::GridRow,
                        PropertyValue::GridLine(crate::style::grid::line_from(l)),
                    )]
                }));
            }
            None => line_index(v, n)?,
        };
        one(Decl::Set(
            K::GridRow,
            PropertyValue::GridLine(crate::style::grid::line_from(line)),
        ))
    }),
    ("auto-cols", |_, v, n| auto_tracks(K::GridAutoColumns, v, n)),
    ("auto-rows", |_, v, n| auto_tracks(K::GridAutoRows, v, n)),
    // Typography.
    ("font", |t, v, _| {
        if let Some(w) = t.weights.get(v) {
            return one(setn(K::FontWeight, *w as f32));
        }
        if let Some(f) = t.fonts.get(v) {
            return one(match f {
                Some(name) => sets(K::FontFamily, name),
                None => Decl::Set(K::FontFamily, PropertyValue::Default),
            });
        }
        let a = arbitrary(v)?;
        if let Some(family) = arbitrary_hinted(&a, "family-name") {
            return one(sets(K::FontFamily, family.trim_matches(['"', '\''])));
        }
        match arbitrary_num(&a) {
            Some(w) => one(setn(K::FontWeight, w)),
            None => one(sets(K::FontFamily, a.trim_matches(['"', '\'']))),
        }
    }),
    ("text-shadow", |t, v, _| {
        if let Some((layers, alpha)) = sized(&t.text_shadows, v, |l, a| TextShadow {
            color: alpha_of(l.color, a),
            ..l
        }) {
            let mut d = vec![Decl::Part(Part::TextShadow(Arc::from(layers)))];
            d.extend(alpha.map(|a| Decl::Part(Part::TextShadowAlpha(a))));
            return Some(d);
        }
        if let Some(a) = current(v) {
            return one(Decl::CurrentPart(ColorSlot::TextShadow, a));
        }
        part(Part::TextShadowColor(color(t, v)?))
    }),
    ("text", text),
    ("tracking", |t, v, n| {
        let em = match t.tracking.get(v) {
            Some(em) => *em,
            None => {
                let a = arbitrary(v)?;
                return one(arb(K::LetterSpacing, &a)?);
            }
        };
        let em = if n { -em } else { em };
        one(Decl::Set(
            K::LetterSpacing,
            PropertyValue::LetterSpacing(None, Some(ordered_float::OrderedFloat(em))),
        ))
    }),
    ("leading", |t, v, _| one(line_height(t, v)?)),
    ("indent", |t, v, n| {
        // A negative `textIndent` hangs the first line into the margin,
        // which no engine here does the same way on every platform, so
        // `-indent-*` is no class (`indent-[-4px]` sets a negative value
        // the engines lay out as 0).
        if n {
            return None;
        }
        // `indent-[2em]` stays relative to the font size, as `textIndent`
        // takes it; Tailwind's spacing steps are points.
        if let Some(a) = arbitrary(v) {
            return one(arb(K::TextIndent, &a)?);
        }
        one(spacing(K::TextIndent, t, v, false, false)?)
    }),
    ("line-clamp", |_, v, _| one(clamp(v.parse().ok()?))),
    ("decoration", |t, v, _| {
        if let Some(n) = int(v) {
            return one(setn(K::TextDecorationThickness, n));
        }
        if let Some(a) = current(v) {
            return one(Decl::SetCurrentColor(K::TextDecorationColor, a));
        }
        if let Some(mix) = mixes_current(v) {
            return one(arb(K::TextDecorationColor, &mix)?);
        }
        if let Some(c) = color(t, v) {
            return one(setc(K::TextDecorationColor, c));
        }
        one(setn(K::TextDecorationThickness, arbitrary_points(t, v)?))
    }),
    ("underline-offset", |t, v, n| {
        let p = int(v).or_else(|| arbitrary_points(t, v))?;
        one(setn(K::TextUnderlineOffset, if n { -p } else { p }))
    }),
    // SVG paint (Tailwind's `fill-*` / `stroke-*`): what the shapes Rust
    // components draw paint with.
    ("fill", |t, v, _| one(Decl::Set(K::Fill, svg_paint(t, v)?))),
    ("stroke", |t, v, _| {
        if let Some(n) = num(v) {
            return one(setn(K::StrokeWidth, n));
        }
        if let Some(p) = svg_paint(t, v) {
            return one(Decl::Set(K::Stroke, p));
        }
        let a = arbitrary(v)?;
        let a = arbitrary_hinted(&a, "length")
            .or_else(|| arbitrary_hinted(&a, "number"))
            .unwrap_or(&a);
        one(setn(K::StrokeWidth, css::length(a).filter(|n| *n >= 0.0)?))
    }),
    ("caret", |t, v, _| {
        if let Some(a) = current(v) {
            return one(Decl::CurrentPart(ColorSlot::Caret, a));
        }
        one(Decl::Prop(PropDecl::Caret(color(t, v)?)))
    }),
    // Backgrounds.
    ("bg-linear", |_, v, n| {
        let a = degrees(v)?;
        let kind = GradientKind::Linear {
            angle: deg(if n { -a } else { a }),
        };
        part(if v.starts_with('[') {
            Part::ArbitraryGradient(kind)
        } else {
            Part::Gradient(kind)
        })
    }),
    ("bg-conic", |_, v, n| {
        let a = degrees(v)?;
        let kind = GradientKind::Conic {
            from: deg(if n { -a } else { a }),
            x: percentage(0.5),
            y: percentage(0.5),
        };
        part(if v.starts_with('[') {
            Part::ArbitraryGradient(kind)
        } else {
            Part::Gradient(kind)
        })
    }),
    ("bg", |t, v, _| {
        // `[image:…]` says the value is an image, as Tailwind's type hint
        // does; gradients are the images there are.
        let value = arbitrary(v);
        let image = value
            .as_deref()
            .map(|a| arbitrary_hinted(a, "image").unwrap_or(a));
        if let Some(a) = image
            && a.contains("gradient(")
        {
            if css::gradient(&css::with_current_color(a, Color::BLACK)).is_none() {
                // Reported here: the class is also unknown, but that does
                // not say the gradient is what was rejected.
                tracing::warn!("invalid gradient in class `bg-{v}`: {a}");
                return None;
            }
            return one(Decl::Style(StyleDecl::Set(
                K::BackgroundImage,
                K::BackgroundImage.parse_value(StyleValue::Str(a)).ok()?,
            )));
        }
        if let Some(a) = current(v) {
            return one(Decl::SetCurrentColor(K::BackgroundColor, a));
        }
        if let Some(mix) = mixes_current(v) {
            return one(arb(K::BackgroundColor, &mix)?);
        }
        one(setc(K::BackgroundColor, color(t, v)?))
    }),
    ("from", |t, v, _| match (stop_position(v), current(v)) {
        (Some(p), _) => part(Part::FromPos(p)),
        (_, Some(a)) => one(Decl::CurrentPart(ColorSlot::From, a)),
        _ => part(Part::From(color(t, v)?, legacy_color(v))),
    }),
    ("via", |t, v, _| match (stop_position(v), current(v)) {
        (Some(p), _) => part(Part::ViaPos(p)),
        (_, Some(a)) => one(Decl::CurrentPart(ColorSlot::Via, a)),
        _ => part(Part::Via(color(t, v)?, legacy_color(v))),
    }),
    ("to", |t, v, _| match (stop_position(v), current(v)) {
        (Some(p), _) => part(Part::ToPos(p)),
        (_, Some(a)) => one(Decl::CurrentPart(ColorSlot::To, a)),
        _ => part(Part::To(color(t, v)?, legacy_color(v))),
    }),
    // Borders.
    ("rounded-tl", |t, v, _| {
        radius(t, v, &[K::BorderTopLeftRadius])
    }),
    ("rounded-tr", |t, v, _| {
        radius(t, v, &[K::BorderTopRightRadius])
    }),
    ("rounded-br", |t, v, _| {
        radius(t, v, &[K::BorderBottomRightRadius])
    }),
    ("rounded-bl", |t, v, _| {
        radius(t, v, &[K::BorderBottomLeftRadius])
    }),
    ("rounded-ss", |t, v, _| {
        radius(t, v, &[K::BorderTopStartRadius])
    }),
    ("rounded-se", |t, v, _| {
        radius(t, v, &[K::BorderTopEndRadius])
    }),
    ("rounded-ee", |t, v, _| {
        radius(t, v, &[K::BorderBottomEndRadius])
    }),
    ("rounded-es", |t, v, _| {
        radius(t, v, &[K::BorderBottomStartRadius])
    }),
    ("rounded-t", |t, v, _| {
        radius(t, v, &[K::BorderTopLeftRadius, K::BorderTopRightRadius])
    }),
    ("rounded-r", |t, v, _| {
        radius(t, v, &[K::BorderTopRightRadius, K::BorderBottomRightRadius])
    }),
    ("rounded-b", |t, v, _| {
        radius(
            t,
            v,
            &[K::BorderBottomRightRadius, K::BorderBottomLeftRadius],
        )
    }),
    ("rounded-l", |t, v, _| {
        radius(t, v, &[K::BorderTopLeftRadius, K::BorderBottomLeftRadius])
    }),
    ("rounded-s", |t, v, _| {
        radius(t, v, &[K::BorderTopStartRadius, K::BorderBottomStartRadius])
    }),
    ("rounded-e", |t, v, _| {
        radius(t, v, &[K::BorderTopEndRadius, K::BorderBottomEndRadius])
    }),
    ("rounded", |t, v, _| radius(t, v, &[K::BorderRadius])),
    ("border-x", |t, v, _| {
        border(
            t,
            v,
            &[K::BorderLeftWidth, K::BorderRightWidth],
            &[K::BorderLeftColor, K::BorderRightColor],
        )
    }),
    ("border-y", |t, v, _| {
        border(
            t,
            v,
            &[K::BorderTopWidth, K::BorderBottomWidth],
            &[K::BorderTopColor, K::BorderBottomColor],
        )
    }),
    ("border-t", |t, v, _| {
        border(t, v, &[K::BorderTopWidth], &[K::BorderTopColor])
    }),
    ("border-r", |t, v, _| {
        border(t, v, &[K::BorderRightWidth], &[K::BorderRightColor])
    }),
    ("border-b", |t, v, _| {
        border(t, v, &[K::BorderBottomWidth], &[K::BorderBottomColor])
    }),
    ("border-l", |t, v, _| {
        border(t, v, &[K::BorderLeftWidth], &[K::BorderLeftColor])
    }),
    ("border-s", |t, v, _| {
        border(t, v, &[K::BorderStartWidth], &[K::BorderStartColor])
    }),
    ("border-e", |t, v, _| {
        border(t, v, &[K::BorderEndWidth], &[K::BorderEndColor])
    }),
    ("border", |t, v, _| {
        border(t, v, &[K::BorderWidth], &[K::BorderColor])
    }),
    ("outline-offset", |t, v, n| {
        let p = int(v).or_else(|| arbitrary_points(t, v))?;
        one(setn(K::OutlineOffset, if n { -p } else { p }))
    }),
    ("outline", |t, v, _| {
        if let Some(n) = int(v) {
            return Some(outline_width(n));
        }
        if let Some(a) = current(v) {
            return one(Decl::SetCurrentColor(K::OutlineColor, a));
        }
        if let Some(mix) = mixes_current(v) {
            return one(arb(K::OutlineColor, &mix)?);
        }
        if let Some(c) = color(t, v) {
            return one(setc(K::OutlineColor, c));
        }
        Some(outline_width(arbitrary_points(t, v)?))
    }),
    ("inset-ring", |t, v, _| {
        if let Some(n) = int(v).or_else(|| arbitrary(v).and_then(|a| ring_length(t, &a))) {
            return part(Part::InsetRing(n));
        }
        if let Some(a) = current(v) {
            return one(Decl::CurrentPart(ColorSlot::InsetRing, a));
        }
        part(Part::InsetRingColor(color(t, v)?))
    }),
    ("ring-offset", |t, v, _| {
        if let Some(n) = int(v).or_else(|| arbitrary(v).and_then(|a| ring_length(t, &a))) {
            return part(Part::RingOffset(n));
        }
        if let Some(a) = current(v) {
            return one(Decl::CurrentPart(ColorSlot::RingOffset, a));
        }
        part(Part::RingOffsetColor(color(t, v)?))
    }),
    ("ring", |t, v, _| {
        if let Some(n) = int(v).or_else(|| arbitrary(v).and_then(|a| ring_length(t, &a))) {
            return part(Part::Ring(n));
        }
        if let Some(a) = current(v) {
            return one(Decl::CurrentPart(ColorSlot::Ring, a));
        }
        part(Part::RingColor(color(t, v)?))
    }),
    // Effects.
    ("inset-shadow", |t, v, _| {
        if let Some((s, alpha)) = shadow_layers(&t.inset_shadows, v, true) {
            let mut d = vec![Decl::Part(Part::InsetShadow(Arc::from(s)))];
            d.extend(alpha.map(|a| Decl::Part(Part::InsetShadowAlpha(a))));
            return Some(d);
        }
        if let Some(a) = current(v) {
            return one(Decl::CurrentPart(ColorSlot::InsetShadow, a));
        }
        part(Part::InsetShadowColor(color(t, v)?))
    }),
    ("shadow", |t, v, _| {
        if let Some((s, alpha)) = shadow_layers(&t.shadows, v, false) {
            let mut d = vec![Decl::Part(Part::Shadow(Arc::from(s)))];
            d.extend(alpha.map(|a| Decl::Part(Part::ShadowAlpha(a))));
            return Some(d);
        }
        if let Some(a) = current(v) {
            return one(Decl::CurrentPart(ColorSlot::Shadow, a));
        }
        part(Part::ShadowColor(color(t, v)?))
    }),
    ("opacity", |_, v, _| {
        one(setn(K::Opacity, opacity_factor(v)?.clamp(0.0, 1.0)))
    }),
    ("mix-blend", |_, v, _| {
        one(Decl::Set(
            K::MixBlendMode,
            PropertyValue::BlendMode(crate::style::effects::BlendMode::parse(v)?),
        ))
    }),
    ("backdrop-blur", |t, v, _| blur(t, v, true)),
    ("backdrop-brightness", |_, v, _| {
        one(filter(true, 1, Filter::Brightness(percent_factor(v)?)))
    }),
    ("backdrop-contrast", |_, v, _| {
        one(filter(true, 2, Filter::Contrast(percent_factor(v)?)))
    }),
    ("backdrop-grayscale", |_, v, _| {
        one(filter(true, 3, Filter::Grayscale(percent_factor(v)?)))
    }),
    ("backdrop-hue-rotate", |_, v, n| {
        one(filter(
            true,
            4,
            Filter::HueRotate(deg(if n { -degrees(v)? } else { degrees(v)? })),
        ))
    }),
    ("backdrop-invert", |_, v, _| {
        one(filter(true, 5, Filter::Invert(percent_factor(v)?)))
    }),
    ("backdrop-opacity", |_, v, _| {
        one(filter(true, 6, Filter::Opacity(opacity_factor(v)?)))
    }),
    ("backdrop-saturate", |_, v, _| {
        one(filter(true, 7, Filter::Saturate(percent_factor(v)?)))
    }),
    ("backdrop-sepia", |_, v, _| {
        one(filter(true, 8, Filter::Sepia(percent_factor(v)?)))
    }),
    ("blur", |t, v, _| blur(t, v, false)),
    ("brightness", |_, v, _| {
        one(filter(false, 1, Filter::Brightness(percent_factor(v)?)))
    }),
    ("contrast", |_, v, _| {
        one(filter(false, 2, Filter::Contrast(percent_factor(v)?)))
    }),
    ("grayscale", |_, v, _| {
        one(filter(false, 3, Filter::Grayscale(percent_factor(v)?)))
    }),
    ("hue-rotate", |_, v, n| {
        one(filter(
            false,
            4,
            Filter::HueRotate(deg(if n { -degrees(v)? } else { degrees(v)? })),
        ))
    }),
    ("invert", |_, v, _| {
        one(filter(false, 5, Filter::Invert(percent_factor(v)?)))
    }),
    ("saturate", |_, v, _| {
        one(filter(false, 6, Filter::Saturate(percent_factor(v)?)))
    }),
    ("sepia", |_, v, _| {
        one(filter(false, 7, Filter::Sepia(percent_factor(v)?)))
    }),
    ("drop-shadow", |t, v, _| {
        if v == "none" && !t.drop_shadows.contains_key("none") {
            return part(drop_shadows(&[]));
        }
        if let Some((layers, alpha)) = shadow_layers(&t.drop_shadows, v, false) {
            let mut d = vec![Decl::Part(drop_shadows(&layers))];
            d.extend(alpha.map(|a| Decl::Part(Part::DropShadowAlpha(a))));
            return Some(d);
        }
        if let Some(a) = current(v) {
            return one(Decl::CurrentPart(ColorSlot::DropShadow, a));
        }
        part(Part::DropShadowColor(color(t, v)?))
    }),
    // Transforms.
    ("translate-x", |t, v, n| {
        part(Part::TranslateX(translate(t, v, n)?))
    }),
    ("translate-y", |t, v, n| {
        part(Part::TranslateY(translate(t, v, n)?))
    }),
    ("translate", |t, v, n| {
        let l = translate(t, v, n)?;
        Some(vec![
            Decl::Part(Part::TranslateX(l)),
            Decl::Part(Part::TranslateY(l)),
        ])
    }),
    ("rotate-x", |_, v, n| {
        part(Part::RotateX(signed(degrees(v)?, n)))
    }),
    ("rotate-y", |_, v, n| {
        part(Part::RotateY(signed(degrees(v)?, n)))
    }),
    ("rotate-z", |_, v, n| {
        part(Part::RotateZ(signed(degrees(v)?, n)))
    }),
    ("rotate", |_, v, n| {
        part(Part::Rotate(signed(degrees(v)?, n)))
    }),
    ("scale-x", |_, v, n| {
        part(Part::ScaleX(signed(scale_factor(v)?, n)))
    }),
    ("scale-y", |_, v, n| {
        part(Part::ScaleY(signed(scale_factor(v)?, n)))
    }),
    ("scale", |_, v, n| {
        let s = signed(scale_factor(v)?, n);
        Some(vec![
            Decl::Part(Part::ScaleX(s)),
            Decl::Part(Part::ScaleY(s)),
        ])
    }),
    ("skew-x", |_, v, n| {
        part(Part::SkewX(signed(degrees(v)?, n)))
    }),
    ("skew-y", |_, v, n| {
        part(Part::SkewY(signed(degrees(v)?, n)))
    }),
    ("skew", |_, v, n| {
        let s = signed(degrees(v)?, n);
        Some(vec![Decl::Part(Part::SkewX(s)), Decl::Part(Part::SkewY(s))])
    }),
    ("perspective", |t, v, _| {
        let p = match (v, t.perspective.get(v)) {
            (_, Some(p)) => Some(*p),
            ("none", None) => None,
            _ => Some(class_length(t, &arbitrary(v)?)?),
        };
        part(Part::Perspective(p))
    }),
    ("origin", |_, v, _| {
        let o = match v {
            "center" => "center",
            "top" => "top",
            "top-right" => "top right",
            "right" => "right",
            "bottom-right" => "bottom right",
            "bottom" => "bottom",
            "bottom-left" => "bottom left",
            "left" => "left",
            "top-left" => "top left",
            v => return one(arb(K::TransformOrigin, &arbitrary(v)?)?),
        };
        one(sets(K::TransformOrigin, o))
    }),
    // Transitions.
    ("duration", |_, v, _| part(Part::Duration(millis(v)?))),
    ("delay", |_, v, _| part(Part::Delay(millis(v)?))),
    ("ease", |t, v, _| {
        let e = match t.ease.get(v) {
            Some(e) => *e,
            // Impasto's spring: `ease-spring-[stiffness,damping]` or
            // `ease-spring-[stiffness,damping,mass]`.
            None if v.starts_with("spring-[") => {
                let args = arbitrary(v.strip_prefix("spring-")?)?;
                let n: Option<Vec<f32>> = args.split(',').map(css::number).collect();
                let physics = match *n?.as_slice() {
                    [stiffness, damping] => (stiffness, damping, 1.0),
                    [stiffness, damping, mass] => (stiffness, damping, mass),
                    _ => return None,
                };
                return part(Part::Spring(crate::style::style::spring_of(physics)?));
            }
            None => css::cubic_bezier(&arbitrary(v)?)?,
        };
        part(Part::Ease(e))
    }),
    ("cursor", |_, v, _| {
        let name = arbitrary(v);
        let name = name.as_deref().unwrap_or(v);
        one(Decl::Set(
            K::Cursor,
            PropertyValue::Cursor(crate::style::effects::Cursor::parse(name)?),
        ))
    }),
    // Images.
    ("object", |_, v, _| {
        let p = match v {
            "center" => "center",
            "top" => "top",
            "bottom" => "bottom",
            "left" => "left",
            "right" => "right",
            "top-left" | "left-top" => "left top",
            "top-right" | "right-top" => "right top",
            "bottom-left" | "left-bottom" => "left bottom",
            "bottom-right" | "right-bottom" => "right bottom",
            v => {
                let a = arbitrary(v)?;
                return one(Decl::Set(
                    K::ObjectPosition,
                    PropertyValue::ObjectPosition(css::object_position(&a)?),
                ));
            }
        };
        one(sets(K::ObjectPosition, p))
    }),
    ("tint", |t, v, _| one(setc(K::TintColor, color(t, v)?))),
    ("accent", |t, v, _| one(setc(K::AccentColor, color(t, v)?))),
];

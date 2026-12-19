use super::{
    Color, FlexDirection, PropertyValue, Style, StyleError, StyleKey, StyleValue, TRANSFORM_PARTS,
    TransformKind, TransformProperty,
};

/// One declaration of a [`StylePatch`].
#[derive(Debug, Clone, PartialEq)]
pub enum StyleDecl {
    /// A property.
    Set(StyleKey, PropertyValue),
    /// Replaces the steps of one transform property.
    SetTransform(TransformProperty, Box<[(TransformKind, f32)]>),
    /// Appends a transform step after the authored transform properties.
    Transform(TransformKind, f32),
    /// A value the property takes unless a class or the style itself sets
    /// it (`display: "flex"`'s row, as CSS's): applied before the classes
    /// ([`StylePatch::apply_defaults`]), never by [`StyleDecl::apply`].
    Default(StyleKey, PropertyValue),
    /// The color property is the node's text color unless a class or the
    /// style sets it: CSS's `currentColor`, the color of a border or an
    /// outline whose width the style sets. Applied before the classes, as
    /// [`StyleDecl::Default`].
    CurrentColor(StyleKey),
}

impl StyleDecl {
    /// Applies the declaration to `style`.
    pub fn apply(&self, style: &mut Style) -> Result<(), StyleError> {
        match self {
            StyleDecl::Set(key, value) => style.apply_value(*key, value),
            StyleDecl::SetTransform(property, steps) => style.set_transform(*property, steps),
            StyleDecl::Transform(kind, amount) => {
                // The bound steps are the list's last part: they go at its end.
                style
                    .view
                    .transform
                    .push(*kind, *amount)
                    .ok_or(StyleError::InvalidValue)?;
                style.pending.transform_counts[TRANSFORM_PARTS - 1] += 1;
                Ok(())
            }
            StyleDecl::Default(..) | StyleDecl::CurrentColor(_) => Ok(()),
        }
    }
}

/// A style as written (`style={...}`): its declarations in order (the
/// shorthands of [`StylePatch::set`] before their longhands), kept so the
/// core can apply them again over class styles when those change.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StylePatch {
    decls: Vec<StyleDecl>,
}

impl StylePatch {
    /// Parses declarations in authored order.
    ///
    /// # Errors
    ///
    /// Returns the first unsupported property or invalid value.
    pub fn parse<'a>(
        declarations: impl IntoIterator<Item = (&'a str, StyleValue<'a>)>,
    ) -> Result<Self, StyleError> {
        let mut patch = Self::default();
        for (key, value) in declarations {
            patch.set_decl(key, value)?;
        }
        Ok(patch)
    }

    /// Applies `decl` to `style` and records it if it applied. A default
    /// ([`StyleDecl::Default`]) applies unless the patch sets the property.
    pub fn push(&mut self, style: &mut Style, decl: StyleDecl) -> Result<(), StyleError> {
        match &decl {
            StyleDecl::Default(key, value) if !self.sets(*key) => {
                style.apply_value(*key, value)?;
            }
            decl => decl.apply(style)?,
        }
        self.decls.push(decl);
        Ok(())
    }

    /// Sets property `key` of the style object this patch records on
    /// `style`, and records it. As in React Native, a longhand
    /// (`borderTopWidth`, `marginHorizontal`, `flexGrow`, ...) wins over
    /// its shorthand (`borderWidth`, `margin`, `flex`) in one object
    /// whatever their order: a shorthand set after its longhands is
    /// recorded before them, and they apply again; a `null` longhand is
    /// unset, so its shorthand shows.
    /// Records property `key` onto this patch without constructing or mutating a full [`Style`].
    ///
    /// # Errors
    ///
    /// Returns [`StyleError::UnknownProperty`] or [`StyleError::InvalidValue`] if the
    /// property or value is invalid, or if the combined transform budget is exceeded.
    pub fn set_decl(&mut self, key: &str, value: StyleValue<'_>) -> Result<(), StyleError> {
        self.set_decl_key(
            StyleKey::parse(key).ok_or(StyleError::UnknownProperty)?,
            value,
        )
    }

    /// Records a declaration whose key has already been resolved.
    ///
    /// # Errors
    ///
    /// Returns an error if the value is invalid or exceeds the transform budget.
    pub fn set_decl_key(&mut self, key: StyleKey, value: StyleValue<'_>) -> Result<(), StyleError> {
        self.record(None, key, value)
    }

    pub fn set(
        &mut self,
        style: &mut Style,
        key: &str,
        value: StyleValue<'_>,
    ) -> Result<(), StyleError> {
        self.record(
            Some(style),
            StyleKey::parse(key).ok_or(StyleError::UnknownProperty)?,
            value,
        )
    }

    fn record(
        &mut self,
        mut style: Option<&mut Style>,
        key: StyleKey,
        value: StyleValue<'_>,
    ) -> Result<(), StyleError> {
        if matches!(value, StyleValue::Null) && self.has_shorthand_of(key) {
            return Ok(());
        }
        let parsed = key.parse_value(value)?;
        if let Some(style) = style.as_deref_mut() {
            style.apply_value(key, &parsed)?;
        } else if let PropertyValue::Transform(steps) = &parsed {
            self.validate_transform_budget(key, steps.len())?;
        }
        if key == StyleKey::Display && matches!(value, StyleValue::Str("flex")) {
            // A CSS flex container is a row unless a direction is set
            // (by a class or this style, before or after).
            let row = PropertyValue::FlexDirection(FlexDirection::Row);
            if let Some(style) = style.as_deref_mut()
                && !self.sets(StyleKey::FlexDirection)
            {
                let _ = style.apply_value(StyleKey::FlexDirection, &row);
            }
            self.decls
                .push(StyleDecl::Default(StyleKey::FlexDirection, row));
        }
        if matches!(
            key,
            StyleKey::BoxShadow | StyleKey::TextShadow | StyleKey::Filter
        ) {
            // Its layers (`drop-shadow()`s) without a color are the text
            // color's: as a width's.
            let colorless = match (key, style.as_deref()) {
                (StyleKey::BoxShadow, Some(s)) => s.pending.current_shadows != 0,
                (StyleKey::Filter, Some(s)) => s.pending.current_drop_shadows != 0,
                (_, Some(s)) => s.pending.current_text_shadow,
                (_, None) => has_colorless_layer(&parsed),
            };
            if colorless {
                self.insert_current_color(key);
            } else {
                self.decls.retain(|d| *d != StyleDecl::CurrentColor(key));
            }
        }
        if let Some(color) = key.current_color()
            && !matches!(value, StyleValue::Null)
        {
            self.insert_current_color(color);
        }
        let decl = StyleDecl::Set(key, parsed);
        let longhands = key.longhands();
        let Some(at) = self
            .decls
            .iter()
            .position(|d| matches!(d, StyleDecl::Set(k, _) if longhands.contains(k)))
        else {
            self.decls.push(decl);
            return Ok(());
        };
        // Nulls set before are dropped (the shorthand shows); the others
        // apply again over it.
        self.decls.retain(
            |d| !matches!(d, StyleDecl::Set(k, PropertyValue::Default) if longhands.contains(k)),
        );
        let at = at.min(self.decls.len());
        self.decls.insert(at, decl);
        if let Some(style) = style {
            for d in &self.decls[at + 1..] {
                if let StyleDecl::Set(k, v) = d
                    && longhands.contains(k)
                {
                    let _ = style.apply_value(*k, v);
                }
            }
        }
        Ok(())
    }

    fn validate_transform_budget(&self, key: StyleKey, steps: usize) -> Result<(), StyleError> {
        let Some(target) = transform_slot(key) else {
            return Ok(());
        };
        let mut counts = [0usize; 4];
        for decl in &self.decls {
            let StyleDecl::Set(k, v) = decl else {
                continue;
            };
            if let Some(slot) = transform_slot(*k) {
                counts[slot] = match v {
                    PropertyValue::Transform(ops) => ops.len(),
                    PropertyValue::Default => 0,
                    _ => counts[slot],
                };
            }
        }
        counts[target] = steps;
        if steps > usize::from(u8::MAX) || counts.iter().sum::<usize>() > crate::MAX_TRANSFORMS {
            return Err(StyleError::InvalidValue);
        }
        Ok(())
    }

    /// Whether a shorthand of `key` is recorded.
    fn has_shorthand_of(&self, key: StyleKey) -> bool {
        self.decls
            .iter()
            .any(|d| matches!(d, StyleDecl::Set(k, _) if k.longhands().contains(&key)))
    }

    /// Records that `key` is the node's text color where nothing sets it
    /// ([`StyleDecl::CurrentColor`]), once. These are kept first and in key
    /// order: they apply before the classes in any order, so styles that
    /// set the same keys compare equal.
    fn insert_current_color(&mut self, key: StyleKey) {
        let decl = StyleDecl::CurrentColor(key);
        if self.decls.contains(&decl) {
            return;
        }
        let at = self
            .decls
            .iter()
            .take_while(
                |d| matches!(d, StyleDecl::CurrentColor(k) if (*k as usize) < (key as usize)),
            )
            .count();
        self.decls.insert(at, decl);
    }

    /// Whether a declaration sets `key`.
    fn sets(&self, key: StyleKey) -> bool {
        self.decls
            .iter()
            .any(|d| matches!(d, StyleDecl::Set(k, _) if *k == key))
    }
}

fn has_colorless_layer(value: &PropertyValue) -> bool {
    match value {
        PropertyValue::Deferred(_, probe) => has_colorless_layer(probe),
        PropertyValue::Shadows(layers) => layers.iter().take(64).any(|(_, colored)| !colored),
        PropertyValue::Filters(list) => list.iter().take(64).any(|(_, named)| !named),
        PropertyValue::TextShadow(v) => v.is_some_and(|(_, colored)| !colored),
        _ => false,
    }
}

fn transform_slot(key: StyleKey) -> Option<usize> {
    match key {
        StyleKey::Translate => Some(0),
        StyleKey::Rotate => Some(1),
        StyleKey::Scale => Some(2),
        StyleKey::Transform => Some(3),
        _ => None,
    }
}

impl StylePatch {
    /// Applies every declaration to `style`, in order.
    pub fn apply(&self, style: &mut Style) {
        for decl in &self.decls {
            // Declarations were checked when they were recorded.
            let _ = decl.apply(style);
        }
    }

    /// Applies the values the style gives properties that nothing sets
    /// ([`StyleDecl::Default`], [`StyleDecl::CurrentColor`] with `current`,
    /// the node's text color): to the style before its classes, which
    /// [`StylePatch::apply`] then follows.
    pub fn apply_defaults(&self, style: &mut Style, current: Color) {
        for decl in &self.decls {
            match decl {
                StyleDecl::Default(key, value) => {
                    let _ = style.apply_value(*key, value);
                }
                // A shadow's colorless layers take the color once the
                // style is in place ([`Style::apply_current_color`]).
                StyleDecl::CurrentColor(
                    StyleKey::BoxShadow | StyleKey::TextShadow | StyleKey::Filter,
                ) => {}
                StyleDecl::CurrentColor(key) => style.set_color(*key, current),
                _ => {}
            }
        }
    }

    /// Whether a color of the style is the node's text color
    /// ([`StyleDecl::CurrentColor`]): it is styled again when the color
    /// it inherits changes.
    pub fn reads_current_color(&self) -> bool {
        // A side's color is set by its own key or by `borderColor`.
        let set = |k: StyleKey| match k {
            // A colorless shadow layer reads it for as long as it is there.
            StyleKey::BoxShadow | StyleKey::TextShadow | StyleKey::Filter => false,
            StyleKey::OutlineColor | StyleKey::BorderColor => self.sets(k),
            _ => self.sets(k) || self.sets(StyleKey::BorderColor),
        };
        self.decls.iter().any(|d| match d {
            StyleDecl::CurrentColor(k) => !set(*k),
            // `currentColor` written out, or inside a value.
            StyleDecl::Set(_, PropertyValue::CurrentColor | PropertyValue::Deferred(..)) => true,
            _ => false,
        })
    }

    /// Whether there are no declarations.
    pub fn is_empty(&self) -> bool {
        self.decls.is_empty()
    }

    /// The declarations.
    pub fn decls(&self) -> &[StyleDecl] {
        &self.decls
    }
}

impl StyleKey {
    /// The color a width property draws in, CSS's `currentColor` unless
    /// something sets it.
    fn current_color(self) -> Option<StyleKey> {
        use StyleKey as K;
        Some(match self {
            K::BorderWidth => K::BorderColor,
            K::BorderTopWidth => K::BorderTopColor,
            K::BorderRightWidth => K::BorderRightColor,
            K::BorderBottomWidth => K::BorderBottomColor,
            K::BorderLeftWidth => K::BorderLeftColor,
            K::BorderStartWidth => K::BorderStartColor,
            K::BorderEndWidth => K::BorderEndColor,
            K::OutlineWidth => K::OutlineColor,
            _ => return None,
        })
    }

    /// The properties that override this shorthand in a style object
    /// whatever their order (Yoga takes an edge's own value before its
    /// axis' and that of all edges, `flexGrow` before `flex`).
    fn longhands(self) -> &'static [StyleKey] {
        use StyleKey as K;
        match self {
            K::BorderRadius => &[
                K::BorderTopLeftRadius,
                K::BorderTopRightRadius,
                K::BorderBottomRightRadius,
                K::BorderBottomLeftRadius,
                K::BorderTopStartRadius,
                K::BorderTopEndRadius,
                K::BorderBottomEndRadius,
                K::BorderBottomStartRadius,
            ],
            K::BorderWidth => &[
                K::BorderTopWidth,
                K::BorderRightWidth,
                K::BorderBottomWidth,
                K::BorderLeftWidth,
                K::BorderStartWidth,
                K::BorderEndWidth,
            ],
            K::BorderColor => &[
                K::BorderTopColor,
                K::BorderRightColor,
                K::BorderBottomColor,
                K::BorderLeftColor,
                K::BorderStartColor,
                K::BorderEndColor,
            ],
            K::Margin => &[
                K::MarginHorizontal,
                K::MarginVertical,
                K::MarginTop,
                K::MarginRight,
                K::MarginBottom,
                K::MarginLeft,
                K::MarginStart,
                K::MarginEnd,
            ],
            K::MarginHorizontal => &[K::MarginLeft, K::MarginRight, K::MarginStart, K::MarginEnd],
            K::MarginVertical => &[K::MarginTop, K::MarginBottom],
            K::Padding => &[
                K::PaddingHorizontal,
                K::PaddingVertical,
                K::PaddingTop,
                K::PaddingRight,
                K::PaddingBottom,
                K::PaddingLeft,
                K::PaddingStart,
                K::PaddingEnd,
            ],
            K::PaddingHorizontal => &[
                K::PaddingLeft,
                K::PaddingRight,
                K::PaddingStart,
                K::PaddingEnd,
            ],
            K::PaddingVertical => &[K::PaddingTop, K::PaddingBottom],
            K::Gap => &[K::RowGap, K::ColumnGap],
            K::Flex => &[K::FlexGrow, K::FlexShrink, K::FlexBasis],
            K::GridColumn => &[K::GridColumnStart, K::GridColumnEnd],
            K::GridRow => &[K::GridRowStart, K::GridRowEnd],
            _ => &[],
        }
    }
}

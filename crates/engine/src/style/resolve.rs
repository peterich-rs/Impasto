//! Merge source layers into the winning longhands.

use std::collections::BTreeMap;

use super::{Declaration, Key, Property, Style};

/// One winning longhand and its position in the cascade.
#[derive(Clone, Debug, PartialEq)]
pub struct WinningDeclaration {
    pub declaration: Declaration,
    pub layer: usize,
    pub order: usize,
}

impl WinningDeclaration {
    pub(crate) fn value(property: Property) -> Self {
        Self {
            declaration: Declaration::Set(property),
            layer: 0,
            order: 0,
        }
    }

    pub(crate) fn priority(&self) -> (usize, usize) {
        (self.layer, self.order)
    }
}

/// The computed declarations after every layer has been applied.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resolved {
    pub values: BTreeMap<Key, WinningDeclaration>,
}

pub fn merge_layers(layers: &[&Style]) -> Resolved {
    let mut slots = std::array::from_fn::<_, { Key::SLOT_COUNT }, _>(|_| None);
    for (layer, style) in layers.iter().enumerate() {
        for (order, declaration) in style.fragments().iter().flatten().enumerate() {
            let mut write = |declaration: Declaration| {
                let slot = declaration.key() as usize;
                slots[slot] = Some(WinningDeclaration {
                    declaration,
                    layer,
                    order,
                });
            };
            use Declaration::{Inherit, Reset, Set};
            use Property as P;
            match declaration {
                Set(P::BorderWidth(width)) => {
                    for edge in [
                        P::BorderTopWidth,
                        P::BorderRightWidth,
                        P::BorderBottomWidth,
                        P::BorderLeftWidth,
                    ] {
                        write(Set(edge(width.clone())));
                    }
                }
                Set(P::BorderColor(color)) => {
                    for edge in [
                        P::BorderTopColor,
                        P::BorderRightColor,
                        P::BorderBottomColor,
                        P::BorderLeftColor,
                    ] {
                        write(Set(edge(color.clone())));
                    }
                }
                Reset(Key::BorderWidth) | Inherit(Key::BorderWidth) => {
                    for key in [
                        Key::BorderTopWidth,
                        Key::BorderRightWidth,
                        Key::BorderBottomWidth,
                        Key::BorderLeftWidth,
                        Key::BorderInlineStartWidth,
                        Key::BorderInlineEndWidth,
                    ] {
                        write(if matches!(declaration, Reset(_)) {
                            Reset(key)
                        } else {
                            Inherit(key)
                        });
                    }
                }
                Reset(Key::BorderColor) | Inherit(Key::BorderColor) => {
                    for key in [
                        Key::BorderTopColor,
                        Key::BorderRightColor,
                        Key::BorderBottomColor,
                        Key::BorderLeftColor,
                        Key::BorderInlineStartColor,
                        Key::BorderInlineEndColor,
                    ] {
                        write(if matches!(declaration, Reset(_)) {
                            Reset(key)
                        } else {
                            Inherit(key)
                        });
                    }
                }
                _ => write(declaration.clone()),
            }
        }
    }
    let values = slots
        .into_iter()
        .flatten()
        .map(|winner| (winner.declaration.key(), winner))
        .collect();
    Resolved { values }
}

impl Resolved {
    pub fn explicit_keys(&self) -> impl Iterator<Item = Key> + '_ {
        self.values.iter().filter_map(|(key, winner)| {
            matches!(winner.declaration, Declaration::Set(_)).then_some(*key)
        })
    }

    pub fn property(&self, key: Key) -> Option<&Property> {
        match &self.values.get(&key)?.declaration {
            Declaration::Set(property) => Some(property),
            _ => None,
        }
    }

    /// Copy inherited keys from `parent` when this node did not set or reset them.
    pub fn with_inheritance(&self, parent: Option<&Resolved>) -> Resolved {
        self.clone().inherit(parent)
    }

    pub(crate) fn inherit(mut self, parent: Option<&Resolved>) -> Resolved {
        let mut explicit = [None; Key::SLOT_COUNT];
        for (&key, winner) in &self.values {
            if matches!(winner.declaration, Declaration::Inherit(_)) {
                explicit[key as usize] = Some(key);
            }
        }
        for key in KEYS_INHERITED
            .iter()
            .copied()
            .chain(explicit.into_iter().flatten())
        {
            let current = self.values.get(&key);
            if current.is_some_and(|winner| !matches!(winner.declaration, Declaration::Inherit(_)))
            {
                continue;
            }
            if let Some(property) = parent.and_then(|parent| parent.property(key)) {
                let (layer, order) = current.map_or((0, 0), WinningDeclaration::priority);
                self.values.insert(
                    key,
                    WinningDeclaration {
                        declaration: Declaration::Set(property.clone()),
                        layer,
                        order,
                    },
                );
            } else {
                self.values.remove(&key);
            }
        }
        self
    }
}

const KEYS_INHERITED: &[Key] = &[
    Key::Color,
    Key::FontFamily,
    Key::FontSize,
    Key::FontWeight,
    Key::LineHeight,
    Key::TextAlign,
    Key::WritingDirection,
    Key::LayoutDirection,
];

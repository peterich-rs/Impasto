//! Focus events, animations, IME state and font registration for the JS adapter.

use std::collections::HashSet;
use std::sync::Arc;

use super::Inner;

pub(super) fn anim_prop(name: &str) -> Option<crate::motion::AnimProp> {
    Some(match name {
        "scrollX" => crate::motion::AnimProp::ScrollX,
        "scrollY" => crate::motion::AnimProp::ScrollY,
        "opacity" => crate::motion::AnimProp::Opacity,
        "translateX" => crate::motion::AnimProp::TranslateX,
        "translateY" => crate::motion::AnimProp::TranslateY,
        "rotate" => crate::motion::AnimProp::Rotate,
        "scale" => crate::motion::AnimProp::Scale,
        "scaleX" => crate::motion::AnimProp::ScaleX,
        "scaleY" => crate::motion::AnimProp::ScaleY,
        "borderRadius" => crate::motion::AnimProp::BorderRadius,
        "backgroundColor" => crate::motion::AnimProp::BackgroundColor,
        "borderColor" => crate::motion::AnimProp::BorderColor,
        "color" => crate::motion::AnimProp::Color,
        "overscrollX" => crate::motion::AnimProp::OverscrollX,
        "overscrollY" => crate::motion::AnimProp::OverscrollY,
        _ => return None,
    })
}

const FONT_LIMIT: usize = 8;

pub(super) struct FontBook {
    queued: Vec<(String, Arc<[u8]>)>,
    handed: HashSet<String>,
}

impl FontBook {
    pub(super) fn new() -> Self {
        Self {
            queued: Vec::new(),
            handed: HashSet::new(),
        }
    }

    /// Queues one face. The same family replaces bytes and does not take another slot.
    /// `Sans` and `SansCJK` do not count toward the eight-name cap.
    pub(super) fn enqueue(&mut self, family: String, bytes: Arc<[u8]>) -> Result<(), ()> {
        if family.is_empty() || bytes.len() > crate::text::MAX_APP_FONT_BYTES {
            return Err(());
        }
        if let Some(slot) = self.queued.iter_mut().find(|(name, _)| name == &family) {
            slot.1 = bytes;
            return Ok(());
        }
        let seen = self.handed.contains(&family);
        if !seen && !startup_font(&family) && self.occupied() >= FONT_LIMIT {
            return Err(());
        }
        self.queued.push((family, bytes));
        Ok(())
    }

    /// Faces queued since the last take. Marks each family as handed out, so
    /// a later registration of the same family replaces bytes instead of
    /// taking another slot.
    pub(super) fn take(&mut self) -> Vec<(String, Arc<[u8]>)> {
        let taken = std::mem::take(&mut self.queued);
        for (name, _) in &taken {
            self.handed.insert(name.clone());
        }
        taken
    }

    fn occupied(&self) -> usize {
        self.handed
            .iter()
            .filter(|name| !startup_font(name))
            .count()
            + self
                .queued
                .iter()
                .filter(|(name, _)| !startup_font(name))
                .count()
    }
}

pub(super) fn startup_font(name: &str) -> bool {
    name == "Sans" || name == "SansCJK"
}

pub(super) fn hide_ime(inner: &Inner) {
    let mut ime = inner.ime.borrow_mut();
    ime.shown = false;
    ime.dirty = true;
}

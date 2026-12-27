//! Tracks platform IME synchronization and pending composition edits.

use super::*;

pub(super) struct ImeSync {
    pub(super) shown: bool,
    announced: bool,
    pub(super) dirty: bool,
    pub(super) state: impasto::session::ImeState,
    /// Last editor revision copied into [`ImeSync::state`].
    revision: u64,
    pub(super) target: Option<NodeId>,
}

impl ImeSync {
    pub(super) fn new() -> Self {
        Self {
            shown: false,
            announced: false,
            dirty: false,
            state: impasto::session::ImeState::at_end(""),
            revision: 0,
            target: None,
        }
    }

    /// Recomputes the platform keyboard state when the focused editor moved.
    pub(super) fn sync_editor(&mut self, tree: &mut Tree) {
        static NEXT_CLIENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let editor = tree
            .focused()
            .and_then(|id| tree.editor_snapshot(id).map(|snapshot| (id, snapshot)));
        let Some((id, (revision, value))) = editor else {
            self.target = None;
            self.revision = 0;
            self.state.client = 0;
            self.state.ack = 0;
            self.state.node = None;
            self.state.text.clear();
            self.state.selection = 0..0;
            self.state.composing = None;
            self.state.autofill = None;
            self.dirty |= self.shown || self.announced;
            self.shown = false;
            return;
        };
        if self.target != Some(id) {
            self.target = Some(id);
            self.revision = 0;
            self.state.client = NEXT_CLIENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.state.ack = 0;
            self.state.node = Some(id.to_raw());
            self.state.caret = impasto::session::ImeState::at_end("").caret;
            self.announced = false;
            self.dirty = self.dirty || self.shown;
        }
        let autofill = tree.editor_autofill_hint(id);
        if self.state.autofill != autofill {
            self.state.autofill = autofill;
            self.dirty = self.dirty || self.shown;
        }
        let (start, end) = value.selection.ordered();
        let caret = tree
            .caret_for(id, value.selection.extent, Affinity::Downstream)
            .ok();
        let origin = tree.scene_rect(id).unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        });
        let caret_rect = caret
            .map(|caret| Rect {
                x: origin.x + caret.x,
                y: origin.y + caret.y,
                w: caret.w,
                h: caret.h,
            })
            .unwrap_or(self.state.caret);
        let composing = value.composing.map(|range| range.start..range.end);
        let changed = revision != self.revision
            || self.state.text != value.text
            || self.state.selection != (start..end)
            || self.state.composing != composing
            || self.state.caret != caret_rect;
        if !changed {
            return;
        }
        self.revision = revision;
        self.state.text = value.text;
        self.state.selection = start..end;
        self.state.composing = composing;
        self.state.caret = caret_rect;
        self.dirty = true;
    }

    pub(super) fn take(&mut self) -> Option<impasto::session::ImeUpdate> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        if !self.shown {
            self.announced = false;
            return Some(impasto::session::ImeUpdate::Hide);
        }
        let state = self.state.clone();
        if self.announced {
            Some(impasto::session::ImeUpdate::Update(state))
        } else {
            self.announced = true;
            Some(impasto::session::ImeUpdate::Show(state))
        }
    }
}

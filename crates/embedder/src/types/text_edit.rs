//! Text editing value, selection, affinity, and edit commands shared with platform IMEs.

use std::ops::Range;

/// Which side of a soft line break a caret sits on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Affinity {
    #[default]
    Downstream,
    Upstream,
}

/// A selection. `base` stays put while `extent` moves.
///
/// `affinity` matters only while the selection is collapsed on a soft line break.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextSelection {
    pub base: u32,
    pub extent: u32,
    pub affinity: Affinity,
}

impl TextSelection {
    pub fn collapsed(unit: u32) -> Self {
        Self {
            base: unit,
            extent: unit,
            affinity: Affinity::Downstream,
        }
    }

    pub fn is_collapsed(self) -> bool {
        self.base == self.extent
    }

    /// Inclusive start and exclusive end, in order.
    pub fn ordered(self) -> (u32, u32) {
        if self.base <= self.extent {
            (self.base, self.extent)
        } else {
            (self.extent, self.base)
        }
    }
}

/// One field's text, caret or selection, and the IME composing range.
///
/// `selection` and `composing` count UTF-16 code units into `text`. `text`
/// includes the composing characters while a composition is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEditingValue {
    pub text: String,
    pub selection: TextSelection,
    pub composing: Option<Range<u32>>,
}

impl TextEditingValue {
    pub fn at_end(text: impl Into<String>) -> Self {
        let text = text.into();
        let end = utf16_len(&text);
        Self {
            text,
            selection: TextSelection::collapsed(end),
            composing: None,
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "text editing inputs are bounded well below u32::MAX UTF-16 code units"
)]
pub fn utf16_len(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

/// What a key, the IME, or the clipboard asked the editor to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Left,
    Right,
    ExtendLeft,
    ExtendRight,
    Backspace,
    /// Delete the cluster after the caret.
    ForwardDelete,
    Insert(String),
    /// Insert a hard line break.
    Newline,
    /// Start or replace the active IME composition span (empty string clears composition).
    SetComposing(String),
    /// Cancel and delete the active IME composition text.
    ClearComposing,
    /// Confirm the active IME composition text in place, clearing only the marked range.
    CommitComposing,
    Paste(String),
    Copy,
    Cut,
    Undo,
    Redo,
    SelectAll,
    /// Replace the value and clear undo. Used when a control loads a fresh buffer.
    Load(String),
    /// Replace the platform editing buffer, including its composing span.
    SetValue(TextEditingValue),
    /// Programmatic replace. `record_undo` pushes the previous value; it does not clear the stack.
    Replace {
        text: String,
        record_undo: bool,
    },
    /// Delete the composing range, then insert `String`. Does not clear composing
    /// by the insert path, so a following insert cannot delete the same range again.
    Commit(String),
    /// Move the caret to a UTF-16 offset, clamped to the text.
    SetCaret(u32),
    /// Keep `base` and move `extent` to a UTF-16 offset.
    ExtendCaret(u32),
    /// Change the UTF-16 selection and commit any active composition.
    SetSelection {
        start: u32,
        end: u32,
    },
    WordLeft,
    WordRight,
    ExtendWordLeft,
    ExtendWordRight,
    LineStart,
    LineEnd,
    ExtendLineStart,
    ExtendLineEnd,
    DocumentStart,
    DocumentEnd,
    ExtendDocumentStart,
    ExtendDocumentEnd,
    Up,
    Down,
    ExtendUp,
    ExtendDown,
    DeleteWordBackward,
    DeleteWordForward,
    DeleteToLineStart,
    DeleteToLineEnd,
    /// Delete a UTF-16 range. The tree uses this after it resolves a word.
    DeleteRange {
        start: u32,
        end: u32,
    },
}

impl Edit {
    /// Returns `true` for navigation, selection, and copy operations that are safe on read-only inputs.
    pub fn is_read_only_safe(&self) -> bool {
        matches!(
            self,
            Self::Copy
                | Self::SelectAll
                | Self::Left
                | Self::Right
                | Self::ExtendLeft
                | Self::ExtendRight
                | Self::Up
                | Self::Down
                | Self::ExtendUp
                | Self::ExtendDown
                | Self::LineStart
                | Self::LineEnd
                | Self::ExtendLineStart
                | Self::ExtendLineEnd
                | Self::WordLeft
                | Self::WordRight
                | Self::ExtendWordLeft
                | Self::ExtendWordRight
                | Self::DocumentStart
                | Self::DocumentEnd
                | Self::ExtendDocumentStart
                | Self::ExtendDocumentEnd
                | Self::SetCaret(_)
                | Self::ExtendCaret(_)
                | Self::SetSelection { .. }
        )
    }
}

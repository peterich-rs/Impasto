//! Editing value for one field. Offsets are UTF-16 code units.
//!
//! Grapheme boundaries come from `unicode-segmentation`. A family emoji or a
//! combining accent moves and deletes as one cluster. The editor does not talk
//! to the platform keyboard; the session copies [`TextEditingValue`] into
//! `ImeState`.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::text::{Affinity, Caret, TextLine};

const UNDO_LIMIT: usize = 100;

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

/// Grapheme-aware edits and a fixed-depth undo stack.
#[derive(Clone, Debug)]
pub struct TextEditor {
    value: TextEditingValue,
    undo: std::collections::VecDeque<TextEditingValue>,
    redo: std::collections::VecDeque<TextEditingValue>,
    /// Text copied by the last `Copy` or `Cut`. The host writes the pasteboard.
    clipboard: Option<String>,
    /// Horizontal anchor for a run of vertical motions.
    column_x: Option<f32>,
    revision: u64,
    /// UTF-16 limit. `None` does not reject. An over-limit edit is returned unchanged.
    max_length: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HistoryPolicy {
    None,
    RecordAndClearRedo,
    RecordKeepRedo,
    Reset,
}

/// Word, caret, and hit queries used while applying one edit.
///
/// One object keeps the mutable borrow. Three closures would each need it
/// for the whole call.
pub trait EditQuery {
    fn word_at(&mut self, text: &str, unit: u32) -> (u32, u32);
    fn caret_at(&mut self, unit: u32, affinity: Affinity) -> Caret;
    fn hit_at(&mut self, x: f32, y: f32) -> Caret;
}

impl TextEditor {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            value: TextEditingValue::at_end(text),
            undo: std::collections::VecDeque::new(),
            redo: std::collections::VecDeque::new(),
            clipboard: None,
            column_x: None,
            revision: 0,
            max_length: None,
        }
    }

    /// Rejects an edit whose UTF-16 length would pass `limit`. `None` clears the cap.
    pub fn set_max_length(&mut self, limit: Option<u32>) {
        self.max_length = limit;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Replace the string and clamp the selection and composing range into it.
    ///
    /// A composing range that collapses stays `Some`. The undo stack is left
    /// alone. `revision` increments only when the text changes.
    pub fn replace_keeping_composition(&mut self, next: String) -> bool {
        if self.value.text == next {
            return false;
        }
        let bounds = grapheme_bounds(&next);
        let limit = bounds.last().copied().unwrap_or(0);
        self.value.text = next;
        self.value.selection.base = snap_bound_up(&bounds, self.value.selection.base.min(limit));
        self.value.selection.extent =
            snap_bound_up(&bounds, self.value.selection.extent.min(limit));
        if let Some(range) = self.value.composing.as_mut() {
            let start = snap_bound(&bounds, range.start.min(limit));
            let end = snap_bound_up(&bounds, range.end.min(limit)).max(start);
            *range = start..end;
        }
        self.revision = self.revision.saturating_add(1);
        true
    }

    pub fn value(&self) -> &TextEditingValue {
        &self.value
    }

    pub fn clipboard(&self) -> Option<&str> {
        self.clipboard.as_deref()
    }

    pub fn column_x(&self) -> Option<f32> {
        self.column_x
    }

    pub fn set_column_x(&mut self, x: Option<f32>) {
        self.column_x = x;
    }

    pub fn apply(&mut self, edit: Edit) {
        struct Plain;
        impl EditQuery for Plain {
            fn word_at(&mut self, text: &str, unit: u32) -> (u32, u32) {
                crate::text::shaper::whitespace_word(text, unit)
            }
            fn caret_at(&mut self, _unit: u32, _affinity: Affinity) -> Caret {
                empty_caret()
            }
            fn hit_at(&mut self, _x: f32, _y: f32) -> Caret {
                empty_caret()
            }
        }
        self.apply_in(edit, &[], &mut Plain);
    }

    /// `lines` is the paragraph the text currently occupies. An empty slice
    /// falls back to grapheme steps, which is what a single unwrapped line does.
    pub fn apply_in<Q: EditQuery>(&mut self, edit: Edit, lines: &[TextLine], query: &mut Q) {
        if let Some(limit) = self.max_length {
            match edit {
                Edit::Undo if self.undo.back().is_some_and(|v| utf16_len(&v.text) > limit) => {
                    return;
                }
                Edit::Redo if self.redo.back().is_some_and(|v| utf16_len(&v.text) > limit) => {
                    return;
                }
                _ => {}
            }
        }
        if self.apply_motion(&edit, lines, query) {
            self.revision = self.revision.saturating_add(1);
            return;
        }
        let prior_value = self.value.clone();
        let prior_clipboard = self.clipboard.clone();
        let prior_column_x = self.column_x;
        let policy = self.apply_mutation_staged(edit, lines, query);
        if let Some(limit) = self.max_length
            && utf16_len(&self.value.text) > limit
        {
            self.value = prior_value;
            self.clipboard = prior_clipboard;
            self.column_x = prior_column_x;
            return;
        }
        self.commit_history(prior_value, policy);
        self.revision = self.revision.saturating_add(1);
    }

    fn apply_motion<Q: EditQuery>(
        &mut self,
        edit: &Edit,
        lines: &[TextLine],
        query: &mut Q,
    ) -> bool {
        match edit {
            Edit::Left | Edit::Right | Edit::ExtendLeft | Edit::ExtendRight => {
                let extend = matches!(edit, Edit::ExtendLeft | Edit::ExtendRight);
                let dir = if matches!(edit, Edit::Left | Edit::ExtendLeft) {
                    -1
                } else {
                    1
                };
                self.move_cluster(lines, dir, extend);
            }
            Edit::WordLeft | Edit::WordRight | Edit::ExtendWordLeft | Edit::ExtendWordRight => {
                let extend = matches!(edit, Edit::ExtendWordLeft | Edit::ExtendWordRight);
                let dir = if matches!(edit, Edit::WordLeft | Edit::ExtendWordLeft) {
                    -1
                } else {
                    1
                };
                self.move_word(query, dir, extend);
            }
            Edit::LineStart | Edit::LineEnd | Edit::ExtendLineStart | Edit::ExtendLineEnd => {
                let extend = matches!(edit, Edit::ExtendLineStart | Edit::ExtendLineEnd);
                let dir = if matches!(edit, Edit::LineStart | Edit::ExtendLineStart) {
                    -1
                } else {
                    1
                };
                self.move_line_edge(lines, dir, extend);
            }
            Edit::Up | Edit::Down | Edit::ExtendUp | Edit::ExtendDown => {
                let extend = matches!(edit, Edit::ExtendUp | Edit::ExtendDown);
                let dir = if matches!(edit, Edit::Up | Edit::ExtendUp) {
                    -1
                } else {
                    1
                };
                self.move_vertical(lines, dir, extend, query);
            }
            Edit::DocumentStart => self.place(0, Affinity::Downstream, false),
            Edit::DocumentEnd => {
                let end = utf16_len(&self.value.text);
                self.place(end, Affinity::Downstream, false);
            }
            Edit::ExtendDocumentStart => self.place(0, Affinity::Downstream, true),
            Edit::ExtendDocumentEnd => {
                let end = utf16_len(&self.value.text);
                self.place(end, Affinity::Downstream, true);
            }
            Edit::SetCaret(unit) => self.place(*unit, Affinity::Downstream, false),
            Edit::ExtendCaret(unit) => self.place(*unit, Affinity::Downstream, true),
            _ => return false,
        }
        true
    }

    fn apply_mutation_staged<Q: EditQuery>(
        &mut self,
        edit: Edit,
        lines: &[TextLine],
        query: &mut Q,
    ) -> HistoryPolicy {
        match edit {
            Edit::Backspace => {
                self.delete_backward();
                HistoryPolicy::RecordAndClearRedo
            }
            Edit::ForwardDelete => {
                self.delete_forward();
                HistoryPolicy::RecordAndClearRedo
            }
            Edit::Insert(text) => {
                self.commit_composing();
                self.insert(&text);
                HistoryPolicy::RecordAndClearRedo
            }
            Edit::Newline => {
                self.commit_composing();
                self.insert("\n");
                HistoryPolicy::RecordAndClearRedo
            }
            Edit::Paste(text) => {
                self.commit_composing();
                self.insert(&text);
                HistoryPolicy::RecordAndClearRedo
            }
            Edit::SetComposing(next) => {
                if next.is_empty() {
                    self.delete_composing_text();
                    HistoryPolicy::None
                } else {
                    let started = self.value.composing.is_none();
                    self.set_composing(next);
                    if started {
                        HistoryPolicy::RecordAndClearRedo
                    } else {
                        HistoryPolicy::None
                    }
                }
            }
            Edit::ClearComposing => {
                self.delete_composing_text();
                HistoryPolicy::None
            }
            Edit::CommitComposing => {
                self.commit_composing();
                HistoryPolicy::None
            }
            Edit::Copy => {
                self.copy();
                HistoryPolicy::None
            }
            Edit::Cut => {
                self.copy();
                self.delete_selection();
                HistoryPolicy::RecordAndClearRedo
            }
            Edit::Undo => {
                self.undo();
                HistoryPolicy::None
            }
            Edit::Redo => {
                self.redo();
                HistoryPolicy::None
            }
            Edit::SelectAll => {
                let end = utf16_len(&self.value.text);
                self.value.selection = TextSelection {
                    base: 0,
                    extent: end,
                    affinity: Affinity::Downstream,
                };
                self.value.composing = None;
                self.column_x = None;
                HistoryPolicy::None
            }
            Edit::Load(text) => {
                self.value = TextEditingValue::at_end(text);
                self.clipboard = None;
                self.column_x = None;
                HistoryPolicy::Reset
            }
            Edit::SetValue(mut value) => {
                let bounds = grapheme_bounds(&value.text);
                let limit = bounds.last().copied().unwrap_or(0);
                value.selection.base = snap_bound(&bounds, value.selection.base.min(limit));
                value.selection.extent = snap_bound(&bounds, value.selection.extent.min(limit));
                value.composing = value
                    .composing
                    .filter(|range| range.start <= range.end && range.end <= limit)
                    .map(|range| {
                        let start = snap_bound(&bounds, range.start);
                        let end = snap_bound_up(&bounds, range.end).max(start);
                        start..end
                    });
                self.value = value;
                self.column_x = None;
                HistoryPolicy::None
            }
            Edit::Replace { text, record_undo } => {
                let bounds = grapheme_bounds(&text);
                let limit = bounds.last().copied().unwrap_or(0);
                self.value.text = text;
                self.value.selection.base =
                    snap_bound(&bounds, self.value.selection.base.min(limit));
                self.value.selection.extent =
                    snap_bound(&bounds, self.value.selection.extent.min(limit));
                if let Some(range) = self.value.composing.as_mut() {
                    let start = snap_bound(&bounds, range.start.min(limit));
                    let end = snap_bound_up(&bounds, range.end.min(limit)).max(start);
                    *range = start..end;
                }
                self.column_x = None;
                if record_undo {
                    HistoryPolicy::RecordKeepRedo
                } else {
                    HistoryPolicy::None
                }
            }
            Edit::DeleteWordBackward => {
                self.delete_word(query, -1);
                HistoryPolicy::RecordAndClearRedo
            }
            Edit::DeleteWordForward => {
                self.delete_word(query, 1);
                HistoryPolicy::RecordAndClearRedo
            }
            Edit::DeleteToLineStart => {
                self.delete_to_line_edge(lines, -1);
                HistoryPolicy::RecordAndClearRedo
            }
            Edit::DeleteToLineEnd => {
                self.delete_to_line_edge(lines, 1);
                HistoryPolicy::RecordAndClearRedo
            }
            Edit::DeleteRange { start, end } => {
                let bounds = grapheme_bounds(&self.value.text);
                let limit = bounds.last().copied().unwrap_or(0);
                self.value.selection = TextSelection {
                    base: snap_bound(&bounds, start.min(limit)),
                    extent: snap_bound(&bounds, end.min(limit)),
                    affinity: Affinity::Downstream,
                };
                self.delete_selection();
                HistoryPolicy::RecordAndClearRedo
            }
            Edit::Commit(text) => {
                self.delete_composing_text();
                self.insert(&text);
                HistoryPolicy::RecordAndClearRedo
            }
            Edit::SetSelection { start, end } => {
                let bounds = grapheme_bounds(&self.value.text);
                let boundary = |unit| bounds[bounds.partition_point(|bound| *bound <= unit) - 1];
                self.place(boundary(start), Affinity::Downstream, false);
                self.place(boundary(end), Affinity::Downstream, true);
                HistoryPolicy::None
            }
            Edit::Left
            | Edit::Right
            | Edit::ExtendLeft
            | Edit::ExtendRight
            | Edit::WordLeft
            | Edit::WordRight
            | Edit::ExtendWordLeft
            | Edit::ExtendWordRight
            | Edit::LineStart
            | Edit::LineEnd
            | Edit::ExtendLineStart
            | Edit::ExtendLineEnd
            | Edit::Up
            | Edit::Down
            | Edit::ExtendUp
            | Edit::ExtendDown
            | Edit::DocumentStart
            | Edit::DocumentEnd
            | Edit::ExtendDocumentStart
            | Edit::ExtendDocumentEnd
            | Edit::SetCaret(_)
            | Edit::ExtendCaret(_) => HistoryPolicy::None,
        }
    }

    fn commit_history(&mut self, mut prior: TextEditingValue, policy: HistoryPolicy) {
        match policy {
            HistoryPolicy::None => {}
            HistoryPolicy::RecordAndClearRedo => {
                let changed = self.value.text != prior.text
                    || (prior.composing.is_none() && self.value.composing.is_some());
                if changed {
                    prior.composing = None;
                    self.undo.push_back(prior);
                    if self.undo.len() > UNDO_LIMIT {
                        self.undo.pop_front();
                    }
                    self.redo.clear();
                }
            }
            HistoryPolicy::RecordKeepRedo => {
                if self.value.text != prior.text {
                    self.undo.push_back(prior);
                    if self.undo.len() > UNDO_LIMIT {
                        self.undo.pop_front();
                    }
                }
            }
            HistoryPolicy::Reset => {
                self.undo.clear();
                self.redo.clear();
            }
        }
    }

    fn step_history(
        value: &mut TextEditingValue,
        column_x: &mut Option<f32>,
        from: &mut std::collections::VecDeque<TextEditingValue>,
        to: &mut std::collections::VecDeque<TextEditingValue>,
    ) {
        let Some(previous) = from.pop_back() else {
            return;
        };
        to.push_back(std::mem::replace(value, previous));
        *column_x = None;
    }

    fn undo(&mut self) {
        Self::step_history(
            &mut self.value,
            &mut self.column_x,
            &mut self.undo,
            &mut self.redo,
        );
    }

    fn redo(&mut self) {
        Self::step_history(
            &mut self.value,
            &mut self.column_x,
            &mut self.redo,
            &mut self.undo,
        );
    }

    fn copy(&mut self) {
        let (start, end) = self.value.selection.ordered();
        if start == end {
            self.clipboard = None;
            return;
        }
        self.clipboard = Some(slice_utf16(&self.value.text, start, end));
    }

    fn place(&mut self, unit: u32, affinity: Affinity, extend: bool) {
        self.commit_composing();
        let bounds = grapheme_bounds(&self.value.text);
        let end = bounds.last().copied().unwrap_or(0);
        let unit = snap_bound(&bounds, unit.min(end));
        if extend {
            self.value.selection.extent = unit;
            self.value.selection.affinity = affinity;
        } else {
            self.value.selection = TextSelection {
                base: unit,
                extent: unit,
                affinity,
            };
        }
        self.column_x = None;
    }

    fn move_cluster(&mut self, lines: &[TextLine], delta: i32, extend: bool) {
        self.commit_composing();
        let selection = self.value.selection;
        if !extend && !selection.is_collapsed() {
            let (start, end) = selection.ordered();
            let edge = if delta < 0 { start } else { end };
            self.place(edge, Affinity::Downstream, false);
            return;
        }
        let unit = selection.extent;
        let affinity = selection.affinity;
        if delta < 0 && affinity == Affinity::Downstream && soft_line_start(lines, unit) {
            self.place(unit, Affinity::Upstream, extend);
            return;
        }
        if delta > 0 && affinity == Affinity::Upstream && soft_line_start(lines, unit) {
            self.place(unit, Affinity::Downstream, extend);
            return;
        }
        let bounds = grapheme_bounds(&self.value.text);
        let next = step_bound(&bounds, unit, delta);
        self.place(next, Affinity::Downstream, extend);
    }

    fn move_word<Q: EditQuery>(&mut self, query: &mut Q, delta: i32, extend: bool) {
        self.commit_composing();
        let next = word_edge(&self.value.text, self.value.selection.extent, delta, query);
        self.place(next, Affinity::Downstream, extend);
    }

    fn move_line_edge(&mut self, lines: &[TextLine], delta: i32, extend: bool) {
        self.commit_composing();
        let unit = self.value.selection.extent;
        let affinity = self.value.selection.affinity;
        let Some(line) = line_for(lines, unit, affinity) else {
            let edge = if delta < 0 {
                0
            } else {
                utf16_len(&self.value.text)
            };
            self.place(edge, Affinity::Downstream, extend);
            return;
        };
        if delta < 0 {
            self.place(line.start, Affinity::Downstream, extend);
        } else {
            self.place(line.end, Affinity::Upstream, extend);
        }
    }

    fn move_vertical<Q: EditQuery>(
        &mut self,
        lines: &[TextLine],
        delta: i32,
        extend: bool,
        query: &mut Q,
    ) {
        if lines.is_empty() {
            return;
        }
        self.commit_composing();
        let unit = self.value.selection.extent;
        let affinity = self.value.selection.affinity;
        let caret = query.caret_at(unit, affinity);
        let x = self.column_x.unwrap_or(caret.x);
        let index = line_index(lines, unit, affinity);
        let len = crate::cast::i32_from_usize(lines.len());
        let next = (crate::cast::i32_from_usize(index) + delta).clamp(0, len - 1);
        let next = usize::try_from(next).unwrap_or(0);
        let line = &lines[next];
        let hit = query.hit_at(x, line.y + line.h * 0.5);
        self.place(hit.unit, hit.affinity, extend);
        self.column_x = Some(x);
    }

    fn delete_backward(&mut self) {
        self.commit_composing();
        if !self.value.selection.is_collapsed() {
            self.delete_selection();
            return;
        }
        let bounds = grapheme_bounds(&self.value.text);
        let caret = self.value.selection.extent;
        let previous = step_bound(&bounds, caret, -1);
        if previous == caret {
            return;
        }
        self.value.text = delete_utf16(&self.value.text, previous, caret);
        self.value.selection = TextSelection::collapsed(previous);
    }

    fn delete_forward(&mut self) {
        self.commit_composing();
        if !self.value.selection.is_collapsed() {
            self.delete_selection();
            return;
        }
        let bounds = grapheme_bounds(&self.value.text);
        let caret = self.value.selection.extent;
        let next = step_bound(&bounds, caret, 1);
        if next == caret {
            return;
        }
        self.value.text = delete_utf16(&self.value.text, caret, next);
        self.value.selection = TextSelection::collapsed(caret);
    }

    fn delete_word<Q: EditQuery>(&mut self, query: &mut Q, delta: i32) {
        self.commit_composing();
        if !self.value.selection.is_collapsed() {
            self.delete_selection();
            return;
        }
        let bounds = grapheme_bounds(&self.value.text);
        let end = bounds.last().copied().unwrap_or(0);
        let unit = snap_bound(&bounds, self.value.selection.extent.min(end));
        let edge = word_edge(&self.value.text, unit, delta, query);
        let (from, to) = if delta < 0 {
            (edge, unit)
        } else {
            (unit, edge)
        };
        if from == to {
            return;
        }
        self.value.text = delete_utf16(&self.value.text, from, to);
        self.value.selection = TextSelection::collapsed(from);
    }

    fn delete_to_line_edge(&mut self, lines: &[TextLine], delta: i32) {
        self.commit_composing();
        if !self.value.selection.is_collapsed() {
            self.delete_selection();
            return;
        }
        let unit = self.value.selection.extent;
        let affinity = self.value.selection.affinity;
        let Some(line) = line_for(lines, unit, affinity) else {
            return;
        };
        let (from, to) = if delta < 0 {
            (line.start, unit)
        } else {
            (unit, line.end)
        };
        if from == to {
            return;
        }
        self.value.text = delete_utf16(&self.value.text, from, to);
        self.value.selection = TextSelection::collapsed(from);
    }

    fn delete_selection(&mut self) {
        let (start, end) = self.value.selection.ordered();
        if start == end {
            return;
        }
        self.value.text = delete_utf16(&self.value.text, start, end);
        self.value.selection = TextSelection::collapsed(start);
        self.value.composing = None;
    }

    fn insert(&mut self, extra: &str) {
        self.delete_selection();
        let at = self.value.selection.extent;
        let (next_text, actual_at) = insert_utf16_snapped(&self.value.text, at, extra);
        self.value.text = next_text;
        let end = actual_at.saturating_add(utf16_len(extra));
        self.value.selection = TextSelection::collapsed(end);
        self.value.composing = None;
        self.column_x = None;
    }

    fn commit_composing(&mut self) {
        self.value.composing = None;
    }

    /// Remove the marked characters. The composing flag is cleared with them.
    fn delete_composing_text(&mut self) {
        let Some(range) = self.value.composing.take() else {
            return;
        };
        let (start, end) = if range.start <= range.end {
            (range.start, range.end)
        } else {
            (range.end, range.start)
        };
        if start == end {
            return;
        }
        self.value.text = delete_utf16(&self.value.text, start, end);
        self.value.selection = TextSelection::collapsed(start);
    }

    fn set_composing(&mut self, extra: String) {
        if self.value.composing.is_none() && !self.value.selection.is_collapsed() {
            self.delete_selection();
        }
        if let Some(range) = self.value.composing.take() {
            let (start, end) = if range.start <= range.end {
                (range.start, range.end)
            } else {
                (range.end, range.start)
            };
            self.value.text = delete_utf16(&self.value.text, start, end);
            self.value.selection = TextSelection::collapsed(start);
        }
        let at = self.value.selection.extent;
        let (next_text, actual_at) = insert_utf16_snapped(&self.value.text, at, &extra);
        self.value.text = next_text;
        let end = actual_at.saturating_add(utf16_len(&extra));
        self.value.composing = Some(actual_at..end);
        self.value.selection = TextSelection::collapsed(end);
        self.column_x = None;
    }
}

fn empty_caret() -> Caret {
    Caret {
        unit: 0,
        x: 0.0,
        y: 0.0,
        w: 1.0,
        h: 0.0,
        affinity: Affinity::Downstream,
    }
}

fn soft_line_start(lines: &[TextLine], unit: u32) -> bool {
    lines
        .iter()
        .enumerate()
        .any(|(index, line)| index > 0 && line.start == unit && !lines[index - 1].hard_break)
}

fn line_index(lines: &[TextLine], unit: u32, affinity: Affinity) -> usize {
    if affinity == Affinity::Upstream
        && let Some(index) = lines.iter().position(|line| line.start == unit)
        && index > 0
        && !lines[index - 1].hard_break
    {
        return index - 1;
    }
    lines
        .iter()
        .position(|line| unit < line.end_with_break)
        .unwrap_or(lines.len().saturating_sub(1))
}

fn line_for(lines: &[TextLine], unit: u32, affinity: Affinity) -> Option<&TextLine> {
    if lines.is_empty() {
        return None;
    }
    Some(&lines[line_index(lines, unit, affinity)])
}

pub fn utf16_len(text: &str) -> u32 {
    crate::cast::u32_from_usize(text.encode_utf16().count())
}

/// UTF-16 offset of the grapheme cluster that contains `utf16`.
///
/// An offset past the end clamps to the final boundary, which is [`grapheme_count`].
pub fn grapheme_index(text: &str, utf16: u32) -> u32 {
    let bounds = grapheme_bounds(text);
    let mut index = 0u32;
    for (slot, bound) in bounds.iter().enumerate() {
        if *bound <= utf16 {
            index = crate::cast::u32_from_usize(slot);
        } else {
            break;
        }
    }
    index
}

/// Number of grapheme clusters in `text`.
pub fn grapheme_count(text: &str) -> u32 {
    crate::cast::u32_from_usize(grapheme_bounds(text).len().saturating_sub(1))
}

/// UTF-16 start of grapheme `index`. Past the end clamps to `utf16_len`.
pub fn grapheme_unit(text: &str, index: u32) -> u32 {
    let bounds = grapheme_bounds(text);
    let slot = (index as usize).min(bounds.len().saturating_sub(1));
    bounds[slot]
}

fn grapheme_bounds(text: &str) -> Vec<u32> {
    let mut bounds = vec![0];
    let mut unit = 0u32;
    for grapheme in text.graphemes(true) {
        unit = unit.saturating_add(crate::cast::u32_from_usize(grapheme.encode_utf16().count()));
        bounds.push(unit);
    }
    bounds
}

fn step_bound(bounds: &[u32], unit: u32, delta: i32) -> u32 {
    if bounds.is_empty() {
        return 0;
    }
    let index = bounds
        .iter()
        .position(|bound| *bound >= unit)
        .unwrap_or(bounds.len() - 1);
    let index = if bounds.get(index).copied() != Some(unit) && index > 0 {
        index - 1
    } else {
        index
    };
    let next = if delta < 0 {
        index.saturating_sub(1)
    } else {
        (index + 1).min(bounds.len() - 1)
    };
    bounds[next]
}

fn byte_index(text: &str, unit: u32) -> usize {
    let mut seen = 0u32;
    for (byte, ch) in text.char_indices() {
        if seen >= unit {
            return byte;
        }
        seen = seen.saturating_add(crate::cast::u32_from_usize(ch.len_utf16()));
    }
    text.len()
}

fn slice_utf16(text: &str, start: u32, end: u32) -> String {
    let from = byte_index(text, start);
    let to = byte_index(text, end);
    text.get(from..to).unwrap_or("").to_owned()
}

fn delete_utf16(text: &str, start: u32, end: u32) -> String {
    let (start, end) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    let from = byte_index(text, start);
    let to = byte_index(text, end);
    let mut out = String::with_capacity(text.len());
    out.push_str(text.get(..from).unwrap_or(""));
    out.push_str(text.get(to..).unwrap_or(""));
    out
}

fn snap_bound(bounds: &[u32], unit: u32) -> u32 {
    if bounds.is_empty() {
        return 0;
    }
    let idx = bounds.partition_point(|bound| *bound <= unit);
    bounds[idx.saturating_sub(1)]
}

fn snap_bound_up(bounds: &[u32], unit: u32) -> u32 {
    if bounds.is_empty() {
        return 0;
    }
    let idx = bounds.partition_point(|bound| *bound < unit);
    bounds[idx.min(bounds.len() - 1)]
}

fn word_edge<Q: EditQuery>(text: &str, unit: u32, delta: i32, query: &mut Q) -> u32 {
    let bounds = grapheme_bounds(text);
    let end = bounds.last().copied().unwrap_or(0);
    let unit = snap_bound(&bounds, unit.min(end));
    let (start, stop) = query.word_at(text, unit);
    if delta < 0 {
        if unit > start {
            return snap_bound(&bounds, start.min(end));
        }
        let mut probe = unit;
        while probe > 0 {
            let prev = step_bound(&bounds, probe, -1);
            if prev == probe {
                break;
            }
            if !slice_utf16(text, prev, probe)
                .chars()
                .all(char::is_whitespace)
            {
                return snap_bound(&bounds, query.word_at(text, prev).0.min(end));
            }
            probe = prev;
        }
        0
    } else {
        if unit < stop {
            return snap_bound(&bounds, stop.min(end));
        }
        let mut probe = unit;
        while probe < end {
            let next = step_bound(&bounds, probe, 1);
            if next == probe {
                break;
            }
            if !slice_utf16(text, probe, next)
                .chars()
                .all(char::is_whitespace)
            {
                return snap_bound(&bounds, query.word_at(text, probe).1.min(end));
            }
            probe = next;
        }
        end
    }
}

fn insert_utf16_snapped(text: &str, at: u32, extra: &str) -> (String, u32) {
    let byte = byte_index(text, at);
    let actual_at =
        crate::cast::u32_from_usize(text.get(..byte).unwrap_or("").encode_utf16().count());
    let mut out = String::with_capacity(text.len() + extra.len());
    out.push_str(text.get(..byte).unwrap_or(""));
    out.push_str(extra);
    out.push_str(text.get(byte..).unwrap_or(""));
    (out, actual_at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grapheme_index_splits_an_emoji_from_ascii() {
        let text = "😀a";
        assert_eq!(grapheme_count(text), 2);
        assert_eq!(grapheme_index(text, 0), 0);
        assert_eq!(grapheme_index(text, 1), 0);
        assert_eq!(grapheme_index(text, 2), 1);
        assert_eq!(grapheme_unit(text, 1), 2);
    }

    #[test]
    fn emoji_and_combining_marks_move_as_one_cluster() {
        let mut editor = TextEditor::new("a👨‍👩‍👧‍👦e\u{0301}");
        editor.apply(Edit::Left);
        assert_eq!(editor.value().selection.extent, utf16_len("a👨‍👩‍👧‍👦"));
        editor.apply(Edit::Left);
        assert_eq!(editor.value().selection.extent, utf16_len("a"));
        editor.apply(Edit::Left);
        assert_eq!(editor.value().selection, TextSelection::collapsed(0));
        editor.apply(Edit::Right);
        assert_eq!(editor.value().selection.extent, utf16_len("a"));
    }

    #[test]
    fn backspace_removes_one_grapheme() {
        let mut editor = TextEditor::new("a👨‍👩‍👧‍👦");
        editor.apply(Edit::Backspace);
        assert_eq!(editor.value().text, "a");
        editor.apply(Edit::Backspace);
        assert_eq!(editor.value().text, "");
    }

    #[test]
    fn undo_restores_the_deleted_cluster() {
        let mut editor = TextEditor::new("a👨‍👩‍👧‍👦");
        editor.apply(Edit::Backspace);
        editor.apply(Edit::Undo);
        assert_eq!(editor.value().text, "a👨‍👩‍👧‍👦");
        editor.apply(Edit::Redo);
        assert_eq!(editor.value().text, "a");
    }

    #[test]
    fn forward_delete_and_newline_and_extend() {
        let mut editor = TextEditor::new("ab");
        editor.apply(Edit::Left);
        editor.apply(Edit::ForwardDelete);
        assert_eq!(editor.value().text, "a");
        editor.apply(Edit::Newline);
        assert_eq!(editor.value().text, "a\n");
        editor.apply(Edit::DocumentStart);
        editor.apply(Edit::ExtendDocumentEnd);
        assert_eq!(editor.value().selection.base, 0);
        assert_eq!(editor.value().selection.extent, 2);
        editor.apply(Edit::Backspace);
        assert_eq!(editor.value().text, "");
    }

    #[test]
    fn shift_left_extends_and_word_backspace_removes_the_word() {
        let mut editor = TextEditor::new("hello world");
        editor.apply(Edit::ExtendWordLeft);
        assert_eq!(editor.value().selection.extent, utf16_len("hello "));
        editor.apply(Edit::DeleteWordBackward);
        assert_eq!(editor.value().text, "hello ");
    }

    #[test]
    fn every_edit_moves_or_changes_the_value_predictably() {
        struct Case {
            start: &'static str,
            caret: u32,
            base: Option<u32>,
            edit: Edit,
            text: &'static str,
            expect_base: u32,
            expect_extent: u32,
        }
        let cases = [
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::Left,
                text: "hello world",
                expect_base: 10,
                expect_extent: 10,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::Right,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::ExtendLeft,
                text: "hello world",
                expect_base: 11,
                expect_extent: 10,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::ExtendRight,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::Backspace,
                text: "hello worl",
                expect_base: 10,
                expect_extent: 10,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::ForwardDelete,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::Insert("!".into()),
                text: "hello world!",
                expect_base: 12,
                expect_extent: 12,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::Newline,
                text: "hello world\n",
                expect_base: 12,
                expect_extent: 12,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::Paste("!".into()),
                text: "hello world!",
                expect_base: 12,
                expect_extent: 12,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::SetComposing("x".into()),
                text: "hello worldx",
                expect_base: 12,
                expect_extent: 12,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::ClearComposing,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "ab",
                caret: 2,
                base: Some(0),
                edit: Edit::Copy,
                text: "ab",
                expect_base: 0,
                expect_extent: 2,
            },
            Case {
                start: "ab",
                caret: 2,
                base: Some(0),
                edit: Edit::Cut,
                text: "",
                expect_base: 0,
                expect_extent: 0,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::Undo,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::Redo,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::SelectAll,
                text: "hello world",
                expect_base: 0,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::Load("ab".into()),
                text: "ab",
                expect_base: 2,
                expect_extent: 2,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::SetCaret(0),
                text: "hello world",
                expect_base: 0,
                expect_extent: 0,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::ExtendCaret(0),
                text: "hello world",
                expect_base: 11,
                expect_extent: 0,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::WordLeft,
                text: "hello world",
                expect_base: 6,
                expect_extent: 6,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::WordRight,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::ExtendWordLeft,
                text: "hello world",
                expect_base: 11,
                expect_extent: 6,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::ExtendWordRight,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::LineStart,
                text: "hello world",
                expect_base: 0,
                expect_extent: 0,
            },
            Case {
                start: "hello world",
                caret: 0,
                base: None,
                edit: Edit::LineEnd,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::ExtendLineStart,
                text: "hello world",
                expect_base: 11,
                expect_extent: 0,
            },
            Case {
                start: "hello world",
                caret: 0,
                base: None,
                edit: Edit::ExtendLineEnd,
                text: "hello world",
                expect_base: 0,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::DocumentStart,
                text: "hello world",
                expect_base: 0,
                expect_extent: 0,
            },
            Case {
                start: "hello world",
                caret: 0,
                base: None,
                edit: Edit::DocumentEnd,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::ExtendDocumentStart,
                text: "hello world",
                expect_base: 11,
                expect_extent: 0,
            },
            Case {
                start: "hello world",
                caret: 0,
                base: None,
                edit: Edit::ExtendDocumentEnd,
                text: "hello world",
                expect_base: 0,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::Up,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::Down,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::ExtendUp,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::ExtendDown,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::DeleteWordBackward,
                text: "hello ",
                expect_base: 6,
                expect_extent: 6,
            },
            Case {
                start: "hello world",
                caret: 0,
                base: None,
                edit: Edit::DeleteWordForward,
                text: " world",
                expect_base: 0,
                expect_extent: 0,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::DeleteToLineStart,
                text: "hello world",
                expect_base: 11,
                expect_extent: 11,
            },
            Case {
                start: "hello world",
                caret: 0,
                base: None,
                edit: Edit::DeleteToLineEnd,
                text: "hello world",
                expect_base: 0,
                expect_extent: 0,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::DeleteRange { start: 0, end: 6 },
                text: "world",
                expect_base: 0,
                expect_extent: 0,
            },
            Case {
                start: "hello world",
                caret: 11,
                base: None,
                edit: Edit::Commit("!".into()),
                text: "hello world!",
                expect_base: 12,
                expect_extent: 12,
            },
        ];
        for case in cases {
            let mut editor = TextEditor::new(case.start);
            editor.apply(Edit::SetCaret(case.caret));
            if let Some(base) = case.base {
                editor.apply(Edit::SetCaret(base));
                editor.apply(Edit::ExtendCaret(case.caret));
            }
            editor.apply(case.edit.clone());
            assert_eq!(editor.value().text, case.text, "text after {:?}", case.edit);
            assert_eq!(
                editor.value().selection.base,
                case.expect_base,
                "base after {:?}",
                case.edit
            );
            assert_eq!(
                editor.value().selection.extent,
                case.expect_extent,
                "extent after {:?}",
                case.edit
            );
        }
        let mut selected = TextEditor::new("ab");
        selected.apply(Edit::SetCaret(0));
        selected.apply(Edit::ExtendCaret(2));
        selected.apply(Edit::Copy);
        assert_eq!(selected.clipboard(), Some("ab"));
        let mut undo = TextEditor::new("ab");
        undo.apply(Edit::Backspace);
        undo.apply(Edit::Undo);
        assert_eq!(undo.value().text, "ab");
        undo.apply(Edit::Redo);
        assert_eq!(undo.value().text, "a");
    }

    #[test]
    fn max_length_rejects_without_touching_undo() {
        let mut editor = TextEditor::new("ab");
        editor.set_max_length(Some(2));
        editor.apply(Edit::Insert("c".into()));
        assert_eq!(editor.value().text, "ab");
        editor.apply(Edit::Undo);
        assert_eq!(editor.value().text, "ab");
        editor.apply(Edit::Replace {
            text: "z".into(),
            record_undo: false,
        });
        assert_eq!(editor.value().text, "z");
        editor.apply(Edit::Undo);
        assert_eq!(editor.value().text, "z");
    }

    #[test]
    fn word_left_and_delete_word_backward_step_by_grapheme() {
        let mut moving = TextEditor::new("😀 b");
        moving.apply(Edit::SetCaret(2));
        moving.apply(Edit::WordLeft);
        assert_eq!(moving.value().selection.extent, 0);

        let mut deleting = TextEditor::new("😀 b");
        deleting.apply(Edit::SetCaret(2));
        deleting.apply(Edit::DeleteWordBackward);
        assert_eq!(deleting.value().text, " b");
        assert_eq!(deleting.value().selection.extent, 0);
    }

    #[test]
    fn replace_keeping_composition_emoji_keeps_typing_order() {
        let mut editor = TextEditor::new("a");
        assert!(editor.replace_keeping_composition("😀".to_owned()));
        assert_eq!(editor.value().selection.extent, 2);
        editor.apply(Edit::Insert("x".to_owned()));
        editor.apply(Edit::Insert("y".to_owned()));
        editor.apply(Edit::Insert("z".to_owned()));
        assert_eq!(editor.value().text, "😀xyz");

        // Even if a mid-surrogate caret slips in via raw state, insert derives `end` from the snapped position.
        let mut mid = TextEditor::new("😀");
        mid.value.selection = TextSelection::collapsed(1);
        mid.apply(Edit::Insert("x".to_owned()));
        mid.apply(Edit::Insert("y".to_owned()));
        mid.apply(Edit::Insert("z".to_owned()));
        assert_eq!(mid.value().text, "😀xyz");
    }

    #[test]
    fn set_caret_and_delete_range_snap_mid_surrogate_offsets() {
        let mut editor = TextEditor::new("😀a");
        editor.apply(Edit::SetCaret(1));
        assert_eq!(editor.value().selection.extent, 0);
        editor.apply(Edit::ExtendCaret(1));
        assert_eq!(editor.value().selection.extent, 0);
        editor.apply(Edit::DeleteRange { start: 1, end: 3 });
        assert_eq!(editor.value().text, "");
    }

    #[test]
    fn over_limit_and_noop_edits_leave_undo_redo_and_revision_intact() {
        let mut editor = TextEditor::new("a");
        editor.set_max_length(Some(2));
        editor.apply(Edit::Insert("b".to_owned()));
        assert_eq!(editor.value().text, "ab");
        editor.apply(Edit::Undo);
        assert_eq!(editor.value().text, "a");

        // Over-limit edit is rejected without touching undo, redo, or revision.
        let rev_before = editor.revision();
        editor.apply(Edit::Insert("zz".to_owned()));
        assert_eq!(editor.value().text, "a");
        assert_eq!(editor.revision(), rev_before);

        // Redo still restores "ab"!
        editor.apply(Edit::Redo);
        assert_eq!(editor.value().text, "ab");

        // No-op Backspace at position 0 and empty-selection Cut do not wipe Redo stack.
        editor.apply(Edit::Undo);
        assert_eq!(editor.value().text, "a");
        editor.apply(Edit::SetCaret(0));
        editor.apply(Edit::Backspace);
        editor.apply(Edit::Cut);
        editor.apply(Edit::Redo);
        assert_eq!(editor.value().text, "ab");
    }

    #[test]
    fn composing_three_variants_set_clear_and_commit() {
        let mut editor = TextEditor::new("hi ");
        editor.apply(Edit::SetComposing("ni".to_owned()));
        assert_eq!(editor.value().text, "hi ni");
        assert_eq!(editor.value().composing, Some(3..5));

        // ClearComposing deletes the active composing text.
        editor.apply(Edit::ClearComposing);
        assert_eq!(editor.value().text, "hi ");
        assert_eq!(editor.value().composing, None);

        // SetComposing followed by CommitComposing keeps the text in place and clears the marked range.
        editor.apply(Edit::SetComposing("你".to_owned()));
        assert_eq!(editor.value().text, "hi 你");
        assert_eq!(editor.value().composing, Some(3..4));
        editor.apply(Edit::CommitComposing);
        assert_eq!(editor.value().text, "hi 你");
        assert_eq!(editor.value().composing, None);

        // SetComposing("") clears composing text.
        editor.apply(Edit::SetComposing("ha".to_owned()));
        assert_eq!(editor.value().text, "hi 你ha");
        editor.apply(Edit::SetComposing(String::new()));
        assert_eq!(editor.value().text, "hi 你");
        assert_eq!(editor.value().composing, None);
    }
}

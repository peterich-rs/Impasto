use impasto_engine::text::*;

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

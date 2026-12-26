//! Android IME session state and input-type / action mapping.

use engine::session::{InputEvent as EditEvent, Key};

use super::IME_HIDE;
use crate::textinput::{Client, Edit};

pub(super) struct ImeSession {
    pub(super) client: Client,
    pub(super) pending_user: Option<String>,
    pub(super) ime_client: bool,
    pub(super) editing_client: u64,
    pub(super) edit_sequence: u64,
    pub(super) ime_bottom: i32,
}

impl ImeSession {
    pub(super) fn new() -> Self {
        Self {
            client: Client::new(),
            pending_user: None,
            ime_client: false,
            editing_client: 0,
            edit_sequence: 0,
            ime_bottom: 0,
        }
    }
}

pub(super) struct ImeCall {
    pub(super) op: i32,
    pub(super) client: u64,
    pub(super) text: String,
    pub(super) sel_start: i32,
    pub(super) sel_end: i32,
    pub(super) comp_start: i32,
    pub(super) comp_end: i32,
    pub(super) caret_x: f32,
    pub(super) caret_y: f32,
    pub(super) caret_w: f32,
    pub(super) caret_h: f32,
    pub(super) input_type: i32,
    pub(super) ime_action: i32,
}

impl ImeCall {
    pub(super) fn from_state(op: i32, state: &engine::session::ImeState) -> Self {
        let (comp_start, comp_end) = match &state.composing {
            Some(range) => (range.start as i32, range.end as i32),
            None => (-1, -1),
        };
        Self {
            op,
            client: state.client,
            text: state.text.clone(),
            sel_start: state.selection.start as i32,
            sel_end: state.selection.end as i32,
            comp_start,
            comp_end,
            caret_x: state.caret.x,
            caret_y: state.caret.y,
            caret_w: state.caret.w,
            caret_h: state.caret.h,
            input_type: configured_input_type(state.keyboard, state.options),
            ime_action: ime_action(state.action),
        }
    }

    pub(super) fn hide() -> Self {
        Self {
            op: IME_HIDE,
            client: 0,
            text: String::new(),
            sel_start: 0,
            sel_end: 0,
            comp_start: -1,
            comp_end: -1,
            caret_x: 0.0,
            caret_y: 0.0,
            caret_w: 0.0,
            caret_h: 0.0,
            input_type: input_type(engine::session::KeyboardType::Text),
            ime_action: ime_action(engine::session::TextInputAction::Done),
        }
    }
}

pub(super) fn edit_event(edit: Edit, shift: bool) -> Option<EditEvent> {
    let press = |key| {
        EditEvent::Key(engine::session::KeyPress {
            key,
            shift,
            modifiers: engine::input::Modifiers::empty(),
        })
    };
    Some(match edit {
        Edit::Backspace => press(Key::Backspace),
        Edit::Delete => press(Key::Delete),
        Edit::Enter => press(Key::Enter),
        Edit::Tab => press(Key::Tab),
        Edit::Escape => press(Key::Escape),
        Edit::Left => press(Key::Left),
        Edit::Right => press(Key::Right),
        Edit::Up => press(Key::Up),
        Edit::Down => press(Key::Down),
        Edit::Home => press(Key::Home),
        Edit::End => press(Key::End),
        Edit::WordLeft => press(Key::WordLeft),
        Edit::WordRight => press(Key::WordRight),
        Edit::DocumentStart => press(Key::DocumentStart),
        Edit::DocumentEnd => press(Key::DocumentEnd),
        Edit::DeleteWord => press(Key::DeleteWord),
        Edit::DeleteWordForward => press(Key::DeleteWordForward),
        Edit::SelectAll => EditEvent::SelectAll,
        Edit::Text(text) => EditEvent::Text(text),
        Edit::DeleteRange { start, end } => {
            EditEvent::Edit(engine::text::Edit::DeleteRange { start, end })
        }
        Edit::Insert(text) => EditEvent::Edit(engine::text::Edit::Insert(text)),
        Edit::SetComposing(text) => EditEvent::SetComposing(text),
        Edit::ClearComposing => EditEvent::ClearComposing,
    })
}

fn input_type(keyboard: engine::session::KeyboardType) -> i32 {
    configured_input_type(
        keyboard,
        engine::session::ImeOptions::for_keyboard(keyboard),
    )
}

fn configured_input_type(
    keyboard: engine::session::KeyboardType,
    options: engine::session::ImeOptions,
) -> i32 {
    use engine::session::{AutoCapitalize, KeyboardType};
    const CLASS_TEXT: i32 = 1;
    const CLASS_NUMBER: i32 = 2;
    const CLASS_PHONE: i32 = 3;
    const FLAG_DECIMAL: i32 = 0x2000;
    const VARIATION_URI: i32 = 0x10;
    const VARIATION_EMAIL: i32 = 0x20;
    const VARIATION_PERSON_NAME: i32 = 0x60;
    const VARIATION_PASSWORD: i32 = 0x80;
    const FLAG_CAP_CHARACTERS: i32 = 0x1000;
    const FLAG_CAP_WORDS: i32 = 0x2000;
    const FLAG_CAP_SENTENCES: i32 = 0x4000;
    const FLAG_AUTO_CORRECT: i32 = 0x8000;
    const FLAG_MULTI_LINE: i32 = 0x20000;
    const FLAG_NO_SUGGESTIONS: i32 = 0x80000;

    let variation = if options.secure {
        VARIATION_PASSWORD
    } else {
        match keyboard {
            KeyboardType::Number => return CLASS_NUMBER,
            KeyboardType::Decimal => return CLASS_NUMBER | FLAG_DECIMAL,
            KeyboardType::Phone => return CLASS_PHONE,
            KeyboardType::Email => VARIATION_EMAIL,
            KeyboardType::Url => VARIATION_URI,
            KeyboardType::Name => VARIATION_PERSON_NAME,
            _ => 0,
        }
    };
    let mut flags = CLASS_TEXT | variation;
    if options.multiline {
        flags |= FLAG_MULTI_LINE;
    }
    if options.secure {
        return flags | FLAG_NO_SUGGESTIONS;
    }
    if options.autocorrect && options.spellcheck {
        flags |= FLAG_AUTO_CORRECT;
    } else if !options.spellcheck {
        flags |= FLAG_NO_SUGGESTIONS;
    }
    flags
        | match options.autocapitalize {
            AutoCapitalize::None => 0,
            AutoCapitalize::Words => FLAG_CAP_WORDS,
            AutoCapitalize::Sentences => FLAG_CAP_SENTENCES,
            AutoCapitalize::Characters => FLAG_CAP_CHARACTERS,
        }
}

fn ime_action(action: engine::session::TextInputAction) -> i32 {
    match action {
        engine::session::TextInputAction::None | engine::session::TextInputAction::Newline => 1,
        engine::session::TextInputAction::Go => 2,
        engine::session::TextInputAction::Search => 3,
        engine::session::TextInputAction::Send => 4,
        engine::session::TextInputAction::Next => 5,
        engine::session::TextInputAction::Done => 6,
        engine::session::TextInputAction::Previous => 7,
    }
}

#[cfg(test)]
mod ime_map {
    use super::{configured_input_type, ime_action, input_type};
    use engine::session::{ImeOptions, KeyboardType, TextInputAction};

    #[test]
    fn action_ordinals_match_android_ime_action() {
        assert_eq!(ime_action(TextInputAction::None), 1);
        assert_eq!(ime_action(TextInputAction::Newline), 1);
        assert_eq!(ime_action(TextInputAction::Go), 2);
        assert_eq!(ime_action(TextInputAction::Search), 3);
        assert_eq!(ime_action(TextInputAction::Send), 4);
        assert_eq!(ime_action(TextInputAction::Next), 5);
        assert_eq!(ime_action(TextInputAction::Done), 6);
        assert_eq!(ime_action(TextInputAction::Previous), 7);
    }

    #[test]
    fn keyboard_ordinals_use_distinct_input_classes() {
        assert_ne!(
            input_type(KeyboardType::Text),
            input_type(KeyboardType::Number)
        );
        assert_ne!(
            input_type(KeyboardType::Phone),
            input_type(KeyboardType::Email)
        );
        assert_ne!(
            input_type(KeyboardType::Password),
            input_type(KeyboardType::Text)
        );
        assert_ne!(
            configured_input_type(
                KeyboardType::Text,
                ImeOptions {
                    multiline: true,
                    ..ImeOptions::for_keyboard(KeyboardType::Text)
                }
            ),
            input_type(KeyboardType::Text)
        );
    }
}

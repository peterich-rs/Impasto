//! Pure input, IME, semantics, and key payload conversion helpers for iOS.

use embedder::ProjectedNode;
use engine::input::PointerSample;
use engine::session::{AutoCapitalize, ImeUpdate, Key, KeyboardType};
use serde_json::{Value, json};

pub(crate) fn pointer_point(x: f32, y: f32, seconds: f64) -> Option<PointerSample> {
    let time_ms = seconds * 1_000.0;
    (x.is_finite() && y.is_finite() && time_ms.is_finite()).then_some(PointerSample {
        x,
        y,
        time_ms,
    })
}

pub(crate) fn ime_message(update: &ImeUpdate) -> String {
    let state = match update {
        ImeUpdate::Show(state) | ImeUpdate::Update(state) => state,
        ImeUpdate::Hide => return "{\"shown\":false}".to_owned(),
    };
    let keyboard = match state.keyboard {
        KeyboardType::Text => "text",
        KeyboardType::Number => "number",
        KeyboardType::Decimal => "decimal",
        KeyboardType::Phone => "phone",
        KeyboardType::Email => "email",
        KeyboardType::Url => "url",
        KeyboardType::Name => "name",
        KeyboardType::Password => "password",
    };
    let auto_capitalize = match state.options.autocapitalize {
        AutoCapitalize::None => "none",
        AutoCapitalize::Sentences => "sentences",
        AutoCapitalize::Words => "words",
        AutoCapitalize::Characters => "characters",
    };
    let (compose_start, compose_end) = state.composing.as_ref().map_or((-1, -1), |r| {
        (
            i32::try_from(r.start).unwrap_or(-1),
            i32::try_from(r.end).unwrap_or(-1),
        )
    });
    json!({
        "shown": true, "client": state.client, "ack": state.ack, "node": state.node,
        "text": state.text, "start": state.selection.start, "end": state.selection.end,
        "composeStart": compose_start, "composeEnd": compose_end, "action": state.action.name(),
        "multiline": state.options.multiline, "secure": state.options.secure,
        "autocorrect": state.options.autocorrect, "spellcheck": state.options.spellcheck,
        "autocapitalize": auto_capitalize,
        "keyboard": keyboard, "autofill": state.autofill,
        "x": state.caret.x, "y": state.caret.y, "w": state.caret.w, "h": state.caret.h,
    })
    .to_string()
}

pub(crate) fn semantics_message(nodes: &[ProjectedNode]) -> String {
    Value::Array(
        nodes
            .iter()
            .filter(|node| {
                [node.rect.x, node.rect.y, node.rect.w, node.rect.h]
                    .iter()
                    .all(|v| v.is_finite())
            })
            .map(|node| {
                json!({
                    "id": node.id.0, "parent": node.parent.map(|value| value.0),
                    "x": node.rect.x, "y": node.rect.y, "w": node.rect.w, "h": node.rect.h,
                    "label": node.label, "value": node.value, "help": node.help,
                    "role": format!("{:?}", node.role), "actions": node.actions.0, "flags": node.flags.0,
                    "selectionStart": node.selection.map(|selection| selection.0),
                    "selectionEnd": node.selection.map(|selection| selection.1),
                    "scrollX": node.scroll_offset.0, "scrollY": node.scroll_offset.1,
                    "contentWidth": node.content.0, "contentHeight": node.content.1,
                    "autofill": node.autofill.as_ref().map(|field| field.hint),
                    "live": format!("{:?}", node.live),
                    "platformView": node.flags.contains(engine::semantics::SemanticsFlags::PLATFORM_VIEW),
                })
            })
            .collect(),
    )
    .to_string()
}

pub(crate) fn utf16_boundary(text: &str, offset: u32) -> bool {
    let mut remaining = offset;
    for ch in text.chars() {
        if remaining == 0 {
            return true;
        }
        let width = if ch.len_utf16() == 2 { 2 } else { 1 };
        let Some(next) = remaining.checked_sub(width) else {
            return false;
        };
        remaining = next;
    }
    remaining == 0
}

pub(crate) fn named_key(key: &str) -> Option<Key> {
    Some(match key {
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        "Enter" => Key::Enter,
        "Tab" => Key::Tab,
        "Escape" => Key::Escape,
        "ArrowLeft" => Key::Left,
        "ArrowRight" => Key::Right,
        "ArrowUp" => Key::Up,
        "ArrowDown" => Key::Down,
        "Home" => Key::Home,
        "End" => Key::End,
        "WordLeft" => Key::WordLeft,
        "WordRight" => Key::WordRight,
        "DocumentStart" => Key::DocumentStart,
        "DocumentEnd" => Key::DocumentEnd,
        name => {
            let mut chars = name.chars();
            let ch = chars.next()?;
            if chars.next().is_some() || ch.is_control() {
                return None;
            }
            Key::Char(ch)
        }
    })
}

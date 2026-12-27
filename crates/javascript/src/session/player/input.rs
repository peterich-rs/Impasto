//! Keyboard, IME, focus-navigation, and text-editing input dispatch for [`JsSession`].

use super::*;

impl JsSession {
    pub(super) fn handle_input(&mut self, event: InputEvent) {
        if self.script_halted() {
            return;
        }
        let inner = &self.inner;
        let event = match event {
            InputEvent::ReplaceIme {
                client,
                sequence,
                text,
                start,
                end,
                compose_start,
                compose_end,
            } => {
                let focused = inner.tree.borrow().focused();
                let mut ime = inner.ime.borrow_mut();
                if !ime.shown
                    || focused != ime.target
                    || client != ime.state.client
                    || sequence <= ime.state.ack
                {
                    return;
                }
                ime.state.ack = sequence;
                ime.dirty = true;
                InputEvent::Replace {
                    text,
                    start,
                    end,
                    compose_start,
                    compose_end,
                }
            }
            InputEvent::DismissIme(client) => {
                let matches = {
                    let ime = inner.ime.borrow();
                    ime.shown
                        && ime.target == inner.tree.borrow().focused()
                        && client == ime.state.client
                };
                if matches {
                    self.ime_dismissed();
                }
                return;
            }
            InputEvent::ImeAction { client, action } => {
                use impasto::session::TextInputAction;

                let focused = inner.tree.borrow().focused();
                let Some(node) = focused else { return };
                {
                    let ime = inner.ime.borrow();
                    if !ime.shown || ime.target != focused || ime.state.client != client {
                        return;
                    }
                }
                bump(&inner.marks.edits);
                match self.vm.host.ime_action(node.to_raw(), action) {
                    Ok(false) => {}
                    Ok(true) => return,
                    Err(error) => {
                        self.note_script_error(error);
                        return;
                    }
                }
                if inner.tree.borrow().focused() != focused {
                    return;
                }
                let direction = match action {
                    TextInputAction::Next => Some(FocusDirection::Next),
                    TextInputAction::Previous => Some(FocusDirection::Previous),
                    _ => None,
                };
                let result = if let Some(direction) = direction {
                    let gestures = inner.tree.borrow_mut().focus_step(direction);
                    dispatch_gestures(&self.vm.host, gestures)
                } else {
                    dispatch_input(
                        &self.vm.host,
                        node,
                        impasto::ui::input::EventKind::Key,
                        Some("Enter"),
                        None,
                    )
                };
                if let Err(message) = result {
                    self.note_script_error(message);
                }
                return;
            }
            event => event,
        };
        match &event {
            InputEvent::Key(_) | InputEvent::KeyUp(_) | InputEvent::Back => bump(&inner.marks.keys),
            InputEvent::Text(_)
            | InputEvent::SetComposing(_)
            | InputEvent::ClearComposing
            | InputEvent::CommitComposing
            | InputEvent::Copy
            | InputEvent::Cut
            | InputEvent::Paste { .. }
            | InputEvent::SelectAll
            | InputEvent::Edit(_)
            | InputEvent::Replace { .. }
            | InputEvent::ReplaceIme { .. }
            | InputEvent::DismissIme(_)
            | InputEvent::ImeAction { .. } => bump(&inner.marks.edits),
        }
        if let InputEvent::Key(press) | InputEvent::KeyUp(press) = &event {
            let focused = inner.tree.borrow().focused();
            if let Some(id) = focused {
                let kind = if matches!(event, InputEvent::Key(_)) {
                    impasto::ui::input::EventKind::KeyDown
                } else {
                    impasto::ui::input::EventKind::KeyUp
                };
                match self
                    .vm
                    .host
                    .route_event(id, kind, None, Some(&key_name(*press)), [0.0; 2])
                {
                    Ok(true) => return,
                    Err(message) => {
                        self.note_script_error(message);
                        return;
                    }
                    _ => {}
                }
                if kind == impasto::ui::input::EventKind::KeyUp {
                    return;
                }
            }
        }
        if let InputEvent::Key(press) = &event {
            let gestures = inner.tree.borrow_mut().focus_group_key(press.key);
            if let Some(gestures) = gestures {
                if let Err(message) = dispatch_gestures(&self.vm.host, gestures) {
                    self.note_script_error(message);
                }
                return;
            }
        }
        let shortcut = match &event {
            InputEvent::Key(press) => Some(shortcut_spec(press)),
            InputEvent::Copy => Some("mod+c".to_owned()),
            InputEvent::SelectAll => Some("mod+a".to_owned()),
            _ => None,
        };
        if let Some(spec) = shortcut {
            if let Some(action) = match spec.as_str() {
                "mod+c" => Some("Copy"),
                "mod+a" => Some("SelectAll"),
                _ => None,
            } {
                let node = inner.tree.borrow().focused().map(NodeId::to_raw);
                if let Err(message) = self.vm.host.edit_shortcut(node, action, &spec) {
                    self.note_script_error(message);
                }
                return;
            }
            if !spec.contains('\0') {
                match self.vm.host.try_shortcut(&spec) {
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(message) => {
                        self.note_script_error(message);
                        return;
                    }
                }
            }
        }
        let escape = matches!(event, InputEvent::Key(press) if press.key == Key::Escape);
        if matches!(event, InputEvent::Back) || escape {
            match self.vm.host.dispatch_back("input") {
                Ok(false) if !escape => self.exit.set(true),
                Err(message) => self.note_script_error(message),
                Ok(_) => {}
            }
            return;
        }
        if let InputEvent::Key(press) = &event
            && press.key == Key::Tab
        {
            let direction = if press.shift {
                FocusDirection::Previous
            } else {
                FocusDirection::Next
            };
            let gestures = inner.tree.borrow_mut().focus_step(direction);
            if let Err(message) = dispatch_gestures(&self.vm.host, gestures) {
                self.note_script_error(message);
            }
            return;
        }
        let Some(id) = inner.tree.borrow().focused() else {
            return;
        };
        if let Some((read_only, multiline)) = self.vm.host.input_config(id) {
            use impasto::ui::text::Edit;
            let edit = match &event {
                InputEvent::Text(text) => Some(Edit::Insert(text.clone())),
                InputEvent::Paste { plain, .. } => Some(Edit::Paste(plain.clone())),
                InputEvent::SetComposing(text) => Some(Edit::SetComposing(text.clone())),
                InputEvent::ClearComposing => Some(Edit::ClearComposing),
                InputEvent::CommitComposing => Some(Edit::CommitComposing),
                InputEvent::Copy => Some(Edit::Copy),
                InputEvent::Cut => Some(Edit::Cut),
                InputEvent::SelectAll => Some(Edit::SelectAll),
                InputEvent::Edit(edit) => Some(edit.clone()),
                InputEvent::Key(press) => match (press.key, press.shift) {
                    (Key::Backspace, _) => Some(Edit::Backspace),
                    (Key::Delete, _) => Some(Edit::ForwardDelete),
                    (Key::Left, false) => Some(Edit::Left),
                    (Key::Left, true) => Some(Edit::ExtendLeft),
                    (Key::Right, false) => Some(Edit::Right),
                    (Key::Right, true) => Some(Edit::ExtendRight),
                    (Key::Up, false) => Some(Edit::Up),
                    (Key::Up, true) => Some(Edit::ExtendUp),
                    (Key::Down, false) => Some(Edit::Down),
                    (Key::Down, true) => Some(Edit::ExtendDown),
                    (Key::Home, false) => Some(Edit::LineStart),
                    (Key::Home, true) => Some(Edit::ExtendLineStart),
                    (Key::End, false) => Some(Edit::LineEnd),
                    (Key::End, true) => Some(Edit::ExtendLineEnd),
                    (Key::WordLeft, false) => Some(Edit::WordLeft),
                    (Key::WordLeft, true) => Some(Edit::ExtendWordLeft),
                    (Key::WordRight, false) => Some(Edit::WordRight),
                    (Key::WordRight, true) => Some(Edit::ExtendWordRight),
                    (Key::Enter, _) if multiline => Some(Edit::Newline),
                    (Key::Enter, _) => {
                        let _ = self
                            .vm
                            .host
                            .ime_action(id.to_raw(), impasto::session::TextInputAction::Done);
                        return;
                    }
                    _ => None,
                },
                _ => None,
            };
            if let InputEvent::Replace {
                text,
                start,
                end,
                compose_start,
                compose_end,
            } = &event
            {
                if !read_only {
                    let edit = Edit::SetValue(impasto::ui::text::TextEditingValue {
                        text: text.clone(),
                        selection: impasto::ui::text::TextSelection {
                            base: *start,
                            extent: *end,
                            affinity: Affinity::Downstream,
                        },
                        composing: u32::try_from(*compose_start)
                            .ok()
                            .zip(u32::try_from(*compose_end).ok())
                            .map(|(start, end)| start..end),
                    });
                    let value = inner.tree.borrow_mut().text_edit(id, edit);
                    if let Ok(value) = value {
                        self.vm.host.notify_native_edit(id, &value.text);
                    }
                }
                return;
            }
            if let Some(edit) = edit {
                let copy = matches!(&edit, Edit::Copy | Edit::Cut);
                if !read_only || edit.is_read_only_safe() {
                    let value = inner.tree.borrow_mut().text_edit(id, edit);
                    if let Ok(value) = value {
                        if copy {
                            *inner.clipboard.borrow_mut() =
                                inner.tree.borrow().text_clipboard(id).ok().flatten();
                        }
                        self.vm.host.notify_native_edit(id, &value.text);
                        let raw_event = match &event {
                            InputEvent::Text(text) => {
                                Some((impasto::ui::input::EventKind::Text, Some(text.as_str())))
                            }
                            InputEvent::SetComposing(text) => Some((
                                impasto::ui::input::EventKind::Composing,
                                Some(text.as_str()),
                            )),
                            InputEvent::ClearComposing | InputEvent::CommitComposing => {
                                Some((impasto::ui::input::EventKind::Composing, None))
                            }
                            _ => None,
                        };
                        if let Some((kind, text)) = raw_event
                            && let Err(error) = dispatch_input(&self.vm.host, id, kind, text, None)
                        {
                            self.note_script_error(error);
                        }
                    }
                }
                return;
            }
        }
        if let InputEvent::Replace {
            text,
            start,
            end,
            compose_start,
            compose_end,
        } = event
        {
            if let Err(message) = dispatch_input(
                &self.vm.host,
                id,
                impasto::ui::input::EventKind::TextReplaced,
                Some(&text),
                Some((start as i32, end as i32, compose_start, compose_end)),
            ) {
                self.note_script_error(message);
            }
            return;
        }
        let (kind, text) = match event {
            InputEvent::Edit(edit) => {
                let value = inner.tree.borrow_mut().text_edit(id, edit.clone());
                if let Ok(value) = value {
                    let _ = dispatch_text(&self.vm.host, id, &value.text);
                    return;
                }
                // The focused control is the field chrome. The editor lives on
                // its text child, so a buffer edit is delivered as a key or text.
                let (kind, forwarded) = match edit {
                    impasto::ui::text::Edit::DeleteRange { .. }
                    | impasto::ui::text::Edit::Backspace => (
                        impasto::ui::input::EventKind::Key,
                        Some("Backspace".to_string()),
                    ),
                    impasto::ui::text::Edit::ForwardDelete => (
                        impasto::ui::input::EventKind::Key,
                        Some("Delete".to_string()),
                    ),
                    impasto::ui::text::Edit::Insert(text) => {
                        (impasto::ui::input::EventKind::Text, Some(text))
                    }
                    _ => return,
                };
                if let Err(message) =
                    dispatch_input(&self.vm.host, id, kind, forwarded.as_deref(), None)
                {
                    self.note_script_error(message);
                }
                return;
            }
            InputEvent::Key(press) => (impasto::ui::input::EventKind::Key, Some(key_name(press))),
            InputEvent::KeyUp(press) => {
                (impasto::ui::input::EventKind::KeyUp, Some(key_name(press)))
            }
            InputEvent::Text(text) | InputEvent::Paste { plain: text, .. } => {
                (impasto::ui::input::EventKind::Text, Some(text))
            }
            InputEvent::SetComposing(text) => {
                (impasto::ui::input::EventKind::Composing, Some(text))
            }
            InputEvent::ClearComposing | InputEvent::CommitComposing => {
                (impasto::ui::input::EventKind::Composing, None)
            }
            InputEvent::Copy => (impasto::ui::input::EventKind::Key, Some("Copy".to_string())),
            InputEvent::Cut => (impasto::ui::input::EventKind::Key, Some("Cut".to_string())),
            InputEvent::SelectAll => (
                impasto::ui::input::EventKind::Key,
                Some("SelectAll".to_string()),
            ),
            InputEvent::Back
            | InputEvent::Replace { .. }
            | InputEvent::ReplaceIme { .. }
            | InputEvent::DismissIme(_)
            | InputEvent::ImeAction { .. } => return,
        };
        if let Err(message) = dispatch_input(&self.vm.host, id, kind, text.as_deref(), None) {
            self.note_script_error(message);
        }
    }
}

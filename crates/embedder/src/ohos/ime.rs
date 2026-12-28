//! HarmonyOS NEXT IME Kit (`libohinputmethod.so`) C-API integration and UTF-16 buffer mirror.
//!
//! Uses `libohinputmethod.so` directly (API 12+) so soft keyboard attachment, CJK preview
//! composition, selection updates, cursor rect updates, and enter key actions work natively
//! without round-tripping through ArkTS.

use crate::types::{ImeOptions, ImeState, KeyboardType, TextInputAction};

// OHOS `InputMethod_TextInputType` ordinals (`inputmethod_types_capi.h`).
pub const OHOS_INPUT_TEXT: i32 = 0;
pub const OHOS_INPUT_MULTILINE: i32 = 1;
pub const OHOS_INPUT_NUMBER: i32 = 2;
pub const OHOS_INPUT_PHONE: i32 = 3;
pub const OHOS_INPUT_EMAIL: i32 = 5;
pub const OHOS_INPUT_URL: i32 = 6;
pub const OHOS_INPUT_PASSWORD: i32 = 7;
pub const OHOS_INPUT_NUMBER_DECIMAL: i32 = 12;

// OHOS `InputMethod_EnterKeyType` ordinals.
pub const OHOS_ENTER_NONE: i32 = 1;
pub const OHOS_ENTER_GO: i32 = 2;
pub const OHOS_ENTER_SEARCH: i32 = 3;
pub const OHOS_ENTER_SEND: i32 = 4;
pub const OHOS_ENTER_NEXT: i32 = 5;
pub const OHOS_ENTER_DONE: i32 = 6;
pub const OHOS_ENTER_PREVIOUS: i32 = 7;
pub const OHOS_ENTER_NEWLINE: i32 = 8;

/// Map Impasto keyboard + options to OHOS `InputMethod_TextInputType`.
pub fn ohos_input_type(keyboard: KeyboardType, options: ImeOptions) -> i32 {
    if options.secure {
        return OHOS_INPUT_PASSWORD;
    }
    if options.multiline {
        return OHOS_INPUT_MULTILINE;
    }
    match keyboard {
        KeyboardType::Number => OHOS_INPUT_NUMBER,
        KeyboardType::Decimal => OHOS_INPUT_NUMBER_DECIMAL,
        KeyboardType::Phone => OHOS_INPUT_PHONE,
        KeyboardType::Email => OHOS_INPUT_EMAIL,
        KeyboardType::Url => OHOS_INPUT_URL,
        KeyboardType::Password => OHOS_INPUT_PASSWORD,
        _ => OHOS_INPUT_TEXT,
    }
}

/// Map Impasto [`TextInputAction`] to OHOS `InputMethod_EnterKeyType`.
pub fn ohos_enter_key_type(action: TextInputAction) -> i32 {
    match action {
        TextInputAction::None => OHOS_ENTER_NONE,
        TextInputAction::Go => OHOS_ENTER_GO,
        TextInputAction::Search => OHOS_ENTER_SEARCH,
        TextInputAction::Send => OHOS_ENTER_SEND,
        TextInputAction::Next => OHOS_ENTER_NEXT,
        TextInputAction::Done => OHOS_ENTER_DONE,
        TextInputAction::Previous => OHOS_ENTER_PREVIOUS,
        TextInputAction::Newline => OHOS_ENTER_NEWLINE,
    }
}

/// Map OHOS `InputMethod_EnterKeyType` back to Impasto [`TextInputAction`].
pub fn action_from_ohos_enter_key(enter_key: i32) -> TextInputAction {
    match enter_key {
        OHOS_ENTER_GO => TextInputAction::Go,
        OHOS_ENTER_SEARCH => TextInputAction::Search,
        OHOS_ENTER_SEND => TextInputAction::Send,
        OHOS_ENTER_NEXT => TextInputAction::Next,
        OHOS_ENTER_DONE => TextInputAction::Done,
        OHOS_ENTER_PREVIOUS => TextInputAction::Previous,
        OHOS_ENTER_NEWLINE => TextInputAction::Newline,
        _ => TextInputAction::None,
    }
}

/// Decode a UTF-16 slice (excluding any trailing NUL) into UTF-8 `String`.
pub fn decode_utf16(units: &[u16]) -> String {
    let trimmed = match units.last() {
        Some(&0) => &units[..units.len() - 1],
        _ => units,
    };
    String::from_utf16_lossy(trimmed)
}

/// Snapshot of the active text field mirrored on the OHOS host side for IME queries.
#[derive(Clone, Debug, Default)]
pub struct ImeMirror {
    pub active: bool,
    pub client: u64,
    pub text: String,
    pub selection_start: u32,
    pub selection_end: u32,
    pub composing: Option<(u32, u32)>,
    pub input_type: i32,
    pub enter_key: i32,
    pub caret: [f32; 4],
}

impl ImeMirror {
    pub fn apply(&mut self, state: &ImeState) {
        self.active = true;
        self.client = state.client;
        self.text = state.text.clone();
        self.selection_start = state.selection.start;
        self.selection_end = state.selection.end;
        self.composing = state.composing.as_ref().map(|r| (r.start, r.end));
        self.input_type = ohos_input_type(state.keyboard, state.options);
        self.enter_key = ohos_enter_key_type(state.action);
        self.caret = [state.caret.x, state.caret.y, state.caret.w, state.caret.h];
    }

    pub fn clear(&mut self) {
        self.active = false;
        self.client = 0;
        self.text.clear();
        self.selection_start = 0;
        self.selection_end = 0;
        self.composing = None;
    }

    /// Return up to `count` UTF-16 code units before the selection start (for `getLeftTextOfCursor`).
    pub fn left_utf16(&self, count: usize) -> Vec<u16> {
        let units: Vec<u16> = self.text.encode_utf16().collect();
        let cursor = (self.selection_start as usize).min(units.len());
        let start = cursor.saturating_sub(count);
        units[start..cursor].to_vec()
    }

    /// Return up to `count` UTF-16 code units after the selection end (for `getRightTextOfCursor`).
    pub fn right_utf16(&self, count: usize) -> Vec<u16> {
        let units: Vec<u16> = self.text.encode_utf16().collect();
        let cursor = (self.selection_end as usize).min(units.len());
        let end = (cursor.saturating_add(count)).min(units.len());
        units[cursor..end].to_vec()
    }
}

#[cfg(target_env = "ohos")]
mod native {
    use std::ffi::c_void;
    use std::sync::{Arc, Mutex, OnceLock};

    use crate::types::{ImeUpdate, InputEvent, Key, KeyPress};
    use crate::{PlatformCommand, Poster};

    use super::{ImeMirror, action_from_ohos_enter_key, decode_utf16};

    const IME_ERR_OK: i32 = 0;
    const IME_KEYBOARD_STATUS_HIDE: i32 = 1;
    const IME_DIRECTION_UP: i32 = 1;
    const IME_DIRECTION_DOWN: i32 = 2;
    const IME_DIRECTION_LEFT: i32 = 3;
    const IME_DIRECTION_RIGHT: i32 = 4;
    const IME_EXTEND_ACTION_SELECT_ALL: i32 = 0;
    const IME_EXTEND_ACTION_CUT: i32 = 3;
    const IME_EXTEND_ACTION_COPY: i32 = 4;
    const IME_EXTEND_ACTION_PASTE: i32 = 5;

    type ProxyCreateFn = unsafe extern "C" fn() -> *mut c_void;
    type ProxyDestroyFn = unsafe extern "C" fn(*mut c_void);
    type ProxySetTextConfigFn =
        unsafe extern "C" fn(*mut c_void, unsafe extern "C" fn(*mut c_void, *mut c_void)) -> i32;
    type ProxySetInsertTextFn = unsafe extern "C" fn(
        *mut c_void,
        unsafe extern "C" fn(*mut c_void, *const u16, usize),
    ) -> i32;
    type ProxySetDeleteFn =
        unsafe extern "C" fn(*mut c_void, unsafe extern "C" fn(*mut c_void, i32)) -> i32;
    type ProxySetStatusFn =
        unsafe extern "C" fn(*mut c_void, unsafe extern "C" fn(*mut c_void, i32)) -> i32;
    type ProxySetEnterKeyFn =
        unsafe extern "C" fn(*mut c_void, unsafe extern "C" fn(*mut c_void, i32)) -> i32;
    type ProxySetGetTextFn = unsafe extern "C" fn(
        *mut c_void,
        unsafe extern "C" fn(*mut c_void, i32, *mut u16, *mut usize),
    ) -> i32;
    type ProxySetGetIndexFn =
        unsafe extern "C" fn(*mut c_void, unsafe extern "C" fn(*mut c_void) -> i32) -> i32;
    type ProxySetMoveCursorFn =
        unsafe extern "C" fn(*mut c_void, unsafe extern "C" fn(*mut c_void, i32)) -> i32;
    type ProxySetExtendActionFn =
        unsafe extern "C" fn(*mut c_void, unsafe extern "C" fn(*mut c_void, i32)) -> i32;
    type ProxySetSelectionFn =
        unsafe extern "C" fn(*mut c_void, unsafe extern "C" fn(*mut c_void, i32, i32)) -> i32;
    type ProxySetPreviewFn = unsafe extern "C" fn(
        *mut c_void,
        unsafe extern "C" fn(*mut c_void, *const u16, usize, i32, i32) -> i32,
    ) -> i32;
    type ProxySetFinishPreviewFn =
        unsafe extern "C" fn(*mut c_void, unsafe extern "C" fn(*mut c_void)) -> i32;

    type AttachOptionsCreateFn = unsafe extern "C" fn(bool) -> *mut c_void;
    type AttachOptionsDestroyFn = unsafe extern "C" fn(*mut c_void);
    type ControllerAttachFn =
        unsafe extern "C" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32;
    type ControllerDetachFn = unsafe extern "C" fn(*mut c_void) -> i32;
    type InputProxyShowFn = unsafe extern "C" fn(*mut c_void) -> i32;
    type InputProxyHideFn = unsafe extern "C" fn(*mut c_void) -> i32;
    type InputProxyNotifySelectionFn =
        unsafe extern "C" fn(*mut c_void, *mut u16, usize, i32, i32) -> i32;
    type InputProxyNotifyConfigFn = unsafe extern "C" fn(*mut c_void, i32, i32) -> i32;
    type InputProxyNotifyCursorFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32;
    type CursorInfoCreateFn = unsafe extern "C" fn(f64, f64, f64, f64) -> *mut c_void;
    type CursorInfoDestroyFn = unsafe extern "C" fn(*mut c_void);
    type TextConfigSetInputTypeFn = unsafe extern "C" fn(*mut c_void, i32) -> i32;
    type TextConfigSetEnterKeyFn = unsafe extern "C" fn(*mut c_void, i32) -> i32;
    type TextConfigSetPreviewSupportFn = unsafe extern "C" fn(*mut c_void, bool) -> i32;
    type TextConfigSetSelectionFn = unsafe extern "C" fn(*mut c_void, i32, i32) -> i32;

    struct ImeApi {
        _lib: libloading::Library,
        proxy_create: ProxyCreateFn,
        proxy_destroy: ProxyDestroyFn,
        proxy_set_text_config: ProxySetTextConfigFn,
        proxy_set_insert_text: ProxySetInsertTextFn,
        proxy_set_delete_forward: ProxySetDeleteFn,
        proxy_set_delete_backward: ProxySetDeleteFn,
        proxy_set_keyboard_status: ProxySetStatusFn,
        proxy_set_enter_key: ProxySetEnterKeyFn,
        proxy_set_left_text: ProxySetGetTextFn,
        proxy_set_right_text: ProxySetGetTextFn,
        proxy_set_cursor_index: ProxySetGetIndexFn,
        proxy_set_move_cursor: ProxySetMoveCursorFn,
        proxy_set_extend_action: ProxySetExtendActionFn,
        proxy_set_selection: ProxySetSelectionFn,
        proxy_set_preview: Option<ProxySetPreviewFn>,
        proxy_set_finish_preview: Option<ProxySetFinishPreviewFn>,
        attach_options_create: AttachOptionsCreateFn,
        attach_options_destroy: AttachOptionsDestroyFn,
        controller_attach: ControllerAttachFn,
        controller_detach: ControllerDetachFn,
        input_show: InputProxyShowFn,
        input_hide: InputProxyHideFn,
        input_notify_selection: InputProxyNotifySelectionFn,
        input_notify_config: InputProxyNotifyConfigFn,
        input_notify_cursor: InputProxyNotifyCursorFn,
        cursor_create: CursorInfoCreateFn,
        cursor_destroy: CursorInfoDestroyFn,
        config_set_input_type: TextConfigSetInputTypeFn,
        config_set_enter_key: TextConfigSetEnterKeyFn,
        config_set_preview: TextConfigSetPreviewSupportFn,
        config_set_selection: TextConfigSetSelectionFn,
    }

    fn ime_api() -> Option<&'static ImeApi> {
        static API: OnceLock<Option<ImeApi>> = OnceLock::new();
        API.get_or_init(|| {
            // SAFETY: `libohinputmethod.so` is a public HarmonyOS NDK API 12+ library.
            unsafe {
                let lib = libloading::Library::new("libohinputmethod.so").ok()?;
                Some(ImeApi {
                    proxy_create: *lib.get(b"OH_TextEditorProxy_Create\0").ok()?,
                    proxy_destroy: *lib.get(b"OH_TextEditorProxy_Destroy\0").ok()?,
                    proxy_set_text_config: *lib
                        .get(b"OH_TextEditorProxy_SetGetTextConfigFunc\0")
                        .ok()?,
                    proxy_set_insert_text: *lib
                        .get(b"OH_TextEditorProxy_SetInsertTextFunc\0")
                        .ok()?,
                    proxy_set_delete_forward: *lib
                        .get(b"OH_TextEditorProxy_SetDeleteForwardFunc\0")
                        .ok()?,
                    proxy_set_delete_backward: *lib
                        .get(b"OH_TextEditorProxy_SetDeleteBackwardFunc\0")
                        .ok()?,
                    proxy_set_keyboard_status: *lib
                        .get(b"OH_TextEditorProxy_SetSendKeyboardStatusFunc\0")
                        .ok()?,
                    proxy_set_enter_key: *lib
                        .get(b"OH_TextEditorProxy_SetSendEnterKeyFunc\0")
                        .ok()?,
                    proxy_set_left_text: *lib
                        .get(b"OH_TextEditorProxy_SetGetLeftTextOfCursorFunc\0")
                        .ok()?,
                    proxy_set_right_text: *lib
                        .get(b"OH_TextEditorProxy_SetGetRightTextOfCursorFunc\0")
                        .ok()?,
                    proxy_set_cursor_index: *lib
                        .get(b"OH_TextEditorProxy_SetGetTextIndexAtCursorFunc\0")
                        .ok()?,
                    proxy_set_move_cursor: *lib
                        .get(b"OH_TextEditorProxy_SetMoveCursorFunc\0")
                        .ok()?,
                    proxy_set_extend_action: *lib
                        .get(b"OH_TextEditorProxy_SetHandleExtendActionFunc\0")
                        .ok()?,
                    proxy_set_selection: *lib
                        .get(b"OH_TextEditorProxy_SetHandleSetSelectionFunc\0")
                        .ok()?,
                    proxy_set_preview: lib
                        .get::<ProxySetPreviewFn>(b"OH_TextEditorProxy_SetSetPreviewTextFunc\0")
                        .ok()
                        .map(|s| *s),
                    proxy_set_finish_preview: lib
                        .get::<ProxySetFinishPreviewFn>(
                            b"OH_TextEditorProxy_SetFinishTextPreviewFunc\0",
                        )
                        .ok()
                        .map(|s| *s),
                    attach_options_create: *lib.get(b"OH_AttachOptions_Create\0").ok()?,
                    attach_options_destroy: *lib.get(b"OH_AttachOptions_Destroy\0").ok()?,
                    controller_attach: *lib.get(b"OH_InputMethodController_Attach\0").ok()?,
                    controller_detach: *lib.get(b"OH_InputMethodController_Detach\0").ok()?,
                    input_show: *lib.get(b"OH_InputMethodProxy_ShowKeyboard\0").ok()?,
                    input_hide: *lib.get(b"OH_InputMethodProxy_HideKeyboard\0").ok()?,
                    input_notify_selection: *lib
                        .get(b"OH_InputMethodProxy_NotifySelectionChange\0")
                        .ok()?,
                    input_notify_config: *lib
                        .get(b"OH_InputMethodProxy_NotifyConfigurationChange\0")
                        .ok()?,
                    input_notify_cursor: *lib
                        .get(b"OH_InputMethodProxy_NotifyCursorUpdate\0")
                        .ok()?,
                    cursor_create: *lib.get(b"OH_CursorInfo_Create\0").ok()?,
                    cursor_destroy: *lib.get(b"OH_CursorInfo_Destroy\0").ok()?,
                    config_set_input_type: *lib.get(b"OH_TextConfig_SetInputType\0").ok()?,
                    config_set_enter_key: *lib.get(b"OH_TextConfig_SetEnterKeyType\0").ok()?,
                    config_set_preview: *lib.get(b"OH_TextConfig_SetPreviewTextSupport\0").ok()?,
                    config_set_selection: *lib.get(b"OH_TextConfig_SetSelection\0").ok()?,
                    _lib: lib,
                })
            }
        })
        .as_ref()
    }

    struct ActiveImeTarget {
        poster: Poster,
        mirror: Arc<Mutex<ImeMirror>>,
    }

    static ACTIVE_IME: Mutex<Option<ActiveImeTarget>> = Mutex::new(None);

    unsafe extern "C" fn cb_get_text_config(_proxy: *mut c_void, config: *mut c_void) {
        let Some(api) = ime_api() else { return };
        if config.is_null() {
            return;
        }
        let snapshot = {
            let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .as_ref()
                .map(|t| t.mirror.lock().unwrap_or_else(|e| e.into_inner()).clone())
        };
        let Some(snapshot) = snapshot else { return };
        // SAFETY: `config` is a live `InputMethod_TextConfig*` owned by IMEKit.
        unsafe {
            let _ = (api.config_set_input_type)(config, snapshot.input_type);
            let _ = (api.config_set_enter_key)(config, snapshot.enter_key);
            let _ = (api.config_set_preview)(config, true);
            let _ = (api.config_set_selection)(
                config,
                snapshot.selection_start as i32,
                snapshot.selection_end as i32,
            );
        }
    }

    unsafe extern "C" fn cb_insert_text(_proxy: *mut c_void, text: *const u16, length: usize) {
        if text.is_null() || length == 0 {
            return;
        }
        // SAFETY: `text` points to `length` UTF-16 units for this callback.
        let units = unsafe { std::slice::from_raw_parts(text, length) };
        let committed = decode_utf16(units);
        if committed.is_empty() {
            return;
        }
        let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(target) = guard.as_ref() {
            target
                .poster
                .post(PlatformCommand::Input(InputEvent::Text(committed)));
        }
    }

    unsafe extern "C" fn cb_delete_forward(_proxy: *mut c_void, length: i32) {
        let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
        let Some(target) = guard.as_ref() else { return };
        for _ in 0..length.max(0) {
            target
                .poster
                .post(PlatformCommand::Input(InputEvent::Key(KeyPress::new(
                    Key::Delete,
                ))));
        }
    }

    unsafe extern "C" fn cb_delete_backward(_proxy: *mut c_void, length: i32) {
        let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
        let Some(target) = guard.as_ref() else { return };
        for _ in 0..length.max(0) {
            target
                .poster
                .post(PlatformCommand::Input(InputEvent::Key(KeyPress::new(
                    Key::Backspace,
                ))));
        }
    }

    unsafe extern "C" fn cb_keyboard_status(_proxy: *mut c_void, status: i32) {
        if status == IME_KEYBOARD_STATUS_HIDE {
            let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(target) = guard.as_ref() {
                target.poster.post(PlatformCommand::ImeDismissed);
            }
        }
    }

    unsafe extern "C" fn cb_enter_key(_proxy: *mut c_void, enter_key: i32) {
        let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
        let Some(target) = guard.as_ref() else { return };
        let client = target
            .mirror
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .client;
        let action = action_from_ohos_enter_key(enter_key);
        if action == crate::types::TextInputAction::Newline
            || action == crate::types::TextInputAction::None
        {
            target
                .poster
                .post(PlatformCommand::Input(InputEvent::Key(KeyPress::new(
                    Key::Enter,
                ))));
        } else {
            target
                .poster
                .post(PlatformCommand::Input(InputEvent::ImeAction {
                    client,
                    action,
                }));
        }
    }

    unsafe extern "C" fn cb_left_text(
        _proxy: *mut c_void,
        number: i32,
        text: *mut u16,
        length: *mut usize,
    ) {
        if text.is_null() || length.is_null() || number <= 0 {
            return;
        }
        let units = {
            let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().map(|t| {
                t.mirror
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .left_utf16(number as usize)
            })
        };
        let Some(units) = units else { return };
        // SAFETY: `length` holds caller buffer capacity and `text` points to `*length` `u16`s.
        unsafe {
            let cap = *length;
            let n = units.len().min(cap);
            std::ptr::copy_nonoverlapping(units.as_ptr(), text, n);
            *length = n;
        }
    }

    unsafe extern "C" fn cb_right_text(
        _proxy: *mut c_void,
        number: i32,
        text: *mut u16,
        length: *mut usize,
    ) {
        if text.is_null() || length.is_null() || number <= 0 {
            return;
        }
        let units = {
            let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().map(|t| {
                t.mirror
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .right_utf16(number as usize)
            })
        };
        let Some(units) = units else { return };
        // SAFETY: `length` holds caller buffer capacity and `text` points to `*length` `u16`s.
        unsafe {
            let cap = *length;
            let n = units.len().min(cap);
            std::ptr::copy_nonoverlapping(units.as_ptr(), text, n);
            *length = n;
        }
    }

    unsafe extern "C" fn cb_cursor_index(_proxy: *mut c_void) -> i32 {
        let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map_or(0, |t| {
            t.mirror
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .selection_end as i32
        })
    }

    unsafe extern "C" fn cb_move_cursor(_proxy: *mut c_void, direction: i32) {
        let key = match direction {
            IME_DIRECTION_UP => Key::Up,
            IME_DIRECTION_DOWN => Key::Down,
            IME_DIRECTION_LEFT => Key::Left,
            IME_DIRECTION_RIGHT => Key::Right,
            _ => return,
        };
        let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(target) = guard.as_ref() {
            target
                .poster
                .post(PlatformCommand::Input(InputEvent::Key(KeyPress::new(key))));
        }
    }

    unsafe extern "C" fn cb_extend_action(_proxy: *mut c_void, action: i32) {
        let event = match action {
            IME_EXTEND_ACTION_SELECT_ALL => InputEvent::SelectAll,
            IME_EXTEND_ACTION_CUT => InputEvent::Cut,
            IME_EXTEND_ACTION_COPY => InputEvent::Copy,
            IME_EXTEND_ACTION_PASTE => InputEvent::Paste {
                plain: String::new(),
                html: None,
            },
            _ => return,
        };
        let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(target) = guard.as_ref() {
            target.poster.post(PlatformCommand::Input(event));
        }
    }

    unsafe extern "C" fn cb_set_selection(_proxy: *mut c_void, start: i32, end: i32) {
        let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(target) = guard.as_ref() {
            let mut mirror = target.mirror.lock().unwrap_or_else(|e| e.into_inner());
            mirror.selection_start = u32::try_from(start).unwrap_or(0);
            mirror.selection_end = u32::try_from(end).unwrap_or(mirror.selection_start);
        }
    }

    unsafe extern "C" fn cb_set_preview(
        _proxy: *mut c_void,
        text: *const u16,
        length: usize,
        _start: i32,
        _end: i32,
    ) -> i32 {
        let preview = if text.is_null() || length == 0 {
            String::new()
        } else {
            // SAFETY: `text` points to `length` UTF-16 code units.
            decode_utf16(unsafe { std::slice::from_raw_parts(text, length) })
        };
        let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(target) = guard.as_ref() {
            let event = if preview.is_empty() {
                InputEvent::ClearComposing
            } else {
                InputEvent::SetComposing(preview)
            };
            target.poster.post(PlatformCommand::Input(event));
        }
        IME_ERR_OK
    }

    unsafe extern "C" fn cb_finish_preview(_proxy: *mut c_void) {
        let guard = ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(target) = guard.as_ref() {
            target
                .poster
                .post(PlatformCommand::Input(InputEvent::ClearComposing));
        }
    }

    struct NativeHandles {
        editor_proxy: *mut c_void,
        input_proxy: *mut c_void,
    }

    // SAFETY: Protected by `Mutex<NativeHandles>` and only accessed under lock.
    unsafe impl Send for NativeHandles {}

    /// Per-host OHOS IMEKit controller.
    pub(crate) struct OhosImeController {
        mirror: Arc<Mutex<ImeMirror>>,
        handles: Mutex<NativeHandles>,
        poster: Mutex<Option<Poster>>,
        density: Mutex<f32>,
    }

    impl OhosImeController {
        pub(crate) fn new() -> Self {
            Self {
                mirror: Arc::new(Mutex::new(ImeMirror::default())),
                handles: Mutex::new(NativeHandles {
                    editor_proxy: std::ptr::null_mut(),
                    input_proxy: std::ptr::null_mut(),
                }),
                poster: Mutex::new(None),
                density: Mutex::new(3.0),
            }
        }

        pub(crate) fn bind_poster(&self, poster: Poster) {
            *self.poster.lock().unwrap_or_else(|e| e.into_inner()) = Some(poster);
        }

        pub(crate) fn set_density(&self, density: f32) {
            if density.is_finite() && density > 0.0 {
                *self.density.lock().unwrap_or_else(|e| e.into_inner()) = density;
            }
        }

        pub(crate) fn is_active(&self) -> bool {
            self.mirror.lock().unwrap_or_else(|e| e.into_inner()).active
        }

        pub(crate) fn apply(&self, update: &ImeUpdate) {
            match update {
                ImeUpdate::Show(state) => {
                    self.mirror
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .apply(state);
                    self.attach_or_show();
                }
                ImeUpdate::Update(state) => {
                    self.mirror
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .apply(state);
                    self.sync_attached();
                }
                ImeUpdate::Hide => {
                    self.mirror
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clear();
                    self.detach();
                }
            }
        }

        fn attach_or_show(&self) {
            let Some(api) = ime_api() else { return };
            let Some(poster) = self
                .poster
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
            else {
                return;
            };
            *ACTIVE_IME.lock().unwrap_or_else(|e| e.into_inner()) = Some(ActiveImeTarget {
                poster,
                mirror: Arc::clone(&self.mirror),
            });

            let mut handles = self.handles.lock().unwrap_or_else(|e| e.into_inner());
            if handles.editor_proxy.is_null() {
                // SAFETY: `proxy_create` returns a fresh `InputMethod_TextEditorProxy*`.
                let proxy = unsafe { (api.proxy_create)() };
                if proxy.is_null() {
                    return;
                }
                // SAFETY: all callback pointers have exact C signatures from `inputmethod_text_editor_proxy_capi.h`.
                unsafe {
                    let _ = (api.proxy_set_text_config)(proxy, cb_get_text_config);
                    let _ = (api.proxy_set_insert_text)(proxy, cb_insert_text);
                    let _ = (api.proxy_set_delete_forward)(proxy, cb_delete_forward);
                    let _ = (api.proxy_set_delete_backward)(proxy, cb_delete_backward);
                    let _ = (api.proxy_set_keyboard_status)(proxy, cb_keyboard_status);
                    let _ = (api.proxy_set_enter_key)(proxy, cb_enter_key);
                    let _ = (api.proxy_set_left_text)(proxy, cb_left_text);
                    let _ = (api.proxy_set_right_text)(proxy, cb_right_text);
                    let _ = (api.proxy_set_cursor_index)(proxy, cb_cursor_index);
                    let _ = (api.proxy_set_move_cursor)(proxy, cb_move_cursor);
                    let _ = (api.proxy_set_extend_action)(proxy, cb_extend_action);
                    let _ = (api.proxy_set_selection)(proxy, cb_set_selection);
                    if let Some(set_preview) = api.proxy_set_preview {
                        let _ = set_preview(proxy, cb_set_preview);
                    }
                    if let Some(set_finish) = api.proxy_set_finish_preview {
                        let _ = set_finish(proxy, cb_finish_preview);
                    }
                }
                handles.editor_proxy = proxy;
            }
            if handles.input_proxy.is_null() {
                // SAFETY: `attach_options_create(true)` requests showing the soft keyboard.
                let options = unsafe { (api.attach_options_create)(true) };
                if options.is_null() {
                    return;
                }
                let mut input_proxy: *mut c_void = std::ptr::null_mut();
                // SAFETY: `handles.editor_proxy` and `options` are live.
                let status = unsafe {
                    (api.controller_attach)(handles.editor_proxy, options, &mut input_proxy)
                };
                // SAFETY: `options` is no longer needed after attach.
                unsafe { (api.attach_options_destroy)(options) };
                if status == IME_ERR_OK && !input_proxy.is_null() {
                    handles.input_proxy = input_proxy;
                }
            } else {
                // SAFETY: `handles.input_proxy` is live.
                unsafe {
                    let _ = (api.input_show)(handles.input_proxy);
                }
            }
            drop(handles);
            self.sync_attached();
        }

        fn sync_attached(&self) {
            let Some(api) = ime_api() else { return };
            let handles = self.handles.lock().unwrap_or_else(|e| e.into_inner());
            if handles.input_proxy.is_null() {
                return;
            }
            let snapshot = self
                .mirror
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let density = *self.density.lock().unwrap_or_else(|e| e.into_inner());
            let mut units: Vec<u16> = snapshot.text.encode_utf16().collect();
            let capped = units.len().min(8192);
            // SAFETY: `handles.input_proxy` is live and `units` holds `capped` UTF-16 code units.
            unsafe {
                let _ = (api.input_notify_config)(
                    handles.input_proxy,
                    snapshot.enter_key,
                    snapshot.input_type,
                );
                let _ = (api.input_notify_selection)(
                    handles.input_proxy,
                    units.as_mut_ptr(),
                    capped,
                    snapshot.selection_start as i32,
                    snapshot.selection_end as i32,
                );
                let cursor = (api.cursor_create)(
                    f64::from(snapshot.caret[0] * density),
                    f64::from(snapshot.caret[1] * density),
                    f64::from(snapshot.caret[2] * density),
                    f64::from(snapshot.caret[3] * density),
                );
                if !cursor.is_null() {
                    let _ = (api.input_notify_cursor)(handles.input_proxy, cursor);
                    (api.cursor_destroy)(cursor);
                }
            }
        }

        pub(crate) fn detach(&self) {
            let Some(api) = ime_api() else { return };
            let mut handles = self.handles.lock().unwrap_or_else(|e| e.into_inner());
            if !handles.input_proxy.is_null() {
                // SAFETY: `handles.input_proxy` was returned by `OH_InputMethodController_Attach`.
                unsafe {
                    let _ = (api.input_hide)(handles.input_proxy);
                    let _ = (api.controller_detach)(handles.input_proxy);
                }
                handles.input_proxy = std::ptr::null_mut();
            }
        }
    }

    impl Drop for OhosImeController {
        fn drop(&mut self) {
            self.detach();
            if let Some(api) = ime_api() {
                let mut handles = self.handles.lock().unwrap_or_else(|e| e.into_inner());
                if !handles.editor_proxy.is_null() {
                    // SAFETY: `editor_proxy` was created by `OH_TextEditorProxy_Create`.
                    unsafe { (api.proxy_destroy)(handles.editor_proxy) };
                    handles.editor_proxy = std::ptr::null_mut();
                }
            }
        }
    }
}

#[cfg(target_env = "ohos")]
pub(crate) use native::OhosImeController;

#[cfg(test)]
mod tests {
    use crate::types::{ImeOptions, KeyboardType, TextInputAction};

    use super::{
        ImeMirror, OHOS_ENTER_DONE, OHOS_ENTER_SEARCH, OHOS_INPUT_EMAIL, OHOS_INPUT_MULTILINE,
        OHOS_INPUT_NUMBER, OHOS_INPUT_PASSWORD, action_from_ohos_enter_key, decode_utf16,
        ohos_enter_key_type, ohos_input_type,
    };

    #[test]
    fn maps_keyboard_and_enter_key_ordinals() {
        let default_opts = ImeOptions::for_keyboard(KeyboardType::Text);
        assert_eq!(
            ohos_input_type(KeyboardType::Number, default_opts),
            OHOS_INPUT_NUMBER
        );
        assert_eq!(
            ohos_input_type(KeyboardType::Email, default_opts),
            OHOS_INPUT_EMAIL
        );
        assert_eq!(
            ohos_input_type(
                KeyboardType::Text,
                ImeOptions {
                    secure: true,
                    ..default_opts
                }
            ),
            OHOS_INPUT_PASSWORD
        );
        assert_eq!(
            ohos_input_type(
                KeyboardType::Text,
                ImeOptions {
                    multiline: true,
                    ..default_opts
                }
            ),
            OHOS_INPUT_MULTILINE
        );
        assert_eq!(
            ohos_enter_key_type(TextInputAction::Search),
            OHOS_ENTER_SEARCH
        );
        assert_eq!(ohos_enter_key_type(TextInputAction::Done), OHOS_ENTER_DONE);
        assert_eq!(
            action_from_ohos_enter_key(OHOS_ENTER_SEARCH),
            TextInputAction::Search
        );
    }

    #[test]
    fn mirrors_utf16_surrounding_text_and_strips_nul() {
        let mirror = ImeMirror {
            text: "你好world".to_owned(),
            selection_start: 2,
            selection_end: 2,
            ..Default::default()
        };
        assert_eq!(decode_utf16(&mirror.left_utf16(2)), "你好");
        assert_eq!(decode_utf16(&mirror.right_utf16(5)), "world");
        assert_eq!(decode_utf16(&[0x4F60, 0x597D, 0]), "你好");
    }
}

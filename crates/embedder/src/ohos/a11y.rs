//! HarmonyOS NEXT ArkUI native accessibility provider (`OH_ArkUI_AccessibilityProvider`, API 13+).
//!
//! Bridges Impasto's [`ProjectedNode`] semantics tree directly to HarmonyOS ScreenReader
//! without marshalling through ArkTS. All API 13+ symbols are resolved dynamically from
//! `libace_ndk.z.so`.

use crate::types::{SemanticsActions, SemanticsFlags, SemanticsRole};

/// Map Impasto [`SemanticsRole`] to ArkUI accessibility component type strings.
pub fn component_type_for_role(role: SemanticsRole) -> &'static str {
    match role {
        SemanticsRole::Generic
        | SemanticsRole::RadioGroup
        | SemanticsRole::Tree
        | SemanticsRole::TreeItem
        | SemanticsRole::Table
        | SemanticsRole::ComboBox
        | SemanticsRole::Group
        | SemanticsRole::Complementary => "View",
        SemanticsRole::Button => "Button",
        SemanticsRole::Text
        | SemanticsRole::Alert
        | SemanticsRole::Status
        | SemanticsRole::Heading => "Text",
        SemanticsRole::Image => "Image",
        SemanticsRole::Scroll => "Scroll",
        SemanticsRole::Switch => "Toggle",
        SemanticsRole::CheckBox => "Checkbox",
        SemanticsRole::Radio => "Radio",
        SemanticsRole::Slider => "Slider",
        SemanticsRole::TextField | SemanticsRole::SearchField => "TextInput",
        SemanticsRole::TextArea => "TextArea",
        SemanticsRole::TabList => "Tabs",
        SemanticsRole::Tab => "TabBar",
        SemanticsRole::TabPanel => "TabContent",
        SemanticsRole::ListBox | SemanticsRole::List => "List",
        SemanticsRole::Option | SemanticsRole::ListItem => "ListItem",
        SemanticsRole::Menu => "Menu",
        SemanticsRole::MenuItem => "MenuItem",
        SemanticsRole::Separator => "Divider",
        SemanticsRole::Dialog | SemanticsRole::AlertDialog => "Dialog",
        SemanticsRole::ProgressBar => "Progress",
        SemanticsRole::SpinButton => "Counter",
        SemanticsRole::Toolbar => "ToolBar",
        SemanticsRole::Link => "Hyperlink",
    }
}

/// True when the semantics node supports click/activation.
pub fn is_clickable(actions: SemanticsActions) -> bool {
    actions.contains(SemanticsActions::ACTIVATE)
}

/// True when the semantics node is a password field.
pub fn is_password(flags: SemanticsFlags) -> bool {
    flags.contains(SemanticsFlags::PASSWORD)
}

#[cfg(target_env = "ohos")]
mod native {
    use std::ffi::{CString, c_char, c_void};
    use std::sync::{Arc, Mutex, OnceLock};

    use crate::types::{SemanticsAction, SemanticsActions, SemanticsFlags, SemanticsId};
    use crate::{PlatformCommand, Poster, ProjectedNode};

    use super::{component_type_for_role, is_clickable, is_password};

    const RESULT_OK: i32 = 0;
    const RESULT_BAD_PARAM: i32 = -2;

    const ACTION_CLICK: i32 = 0x0000_0010;
    const ACTION_GAIN_FOCUS: i32 = 0x0000_0040;
    const ACTION_CLEAR_FOCUS: i32 = 0x0000_0080;
    const ACTION_SCROLL_FORWARD: i32 = 0x0000_0100;
    const ACTION_SCROLL_BACKWARD: i32 = 0x0000_0200;
    const ACTION_SET_TEXT: i32 = 0x0000_4000;

    const EVENT_PAGE_CONTENT_UPDATE: i32 = 0x0000_0800;

    const SEARCH_PREFETCH_CHILDREN: i32 = 1 << 2;
    const SEARCH_PREFETCH_RECURSIVE: i32 = 1 << 3;

    #[repr(C)]
    struct AccessibleAction {
        action_type: i32,
        description: *const c_char,
    }

    #[repr(C)]
    struct AccessibleRect {
        left_top_x: i32,
        left_top_y: i32,
        right_bottom_x: i32,
        right_bottom_y: i32,
    }

    #[repr(C)]
    struct ProviderCallbacks {
        find_by_id: Option<unsafe extern "C" fn(i64, i32, i32, *mut c_void) -> i32>,
        find_by_text: Option<unsafe extern "C" fn(i64, *const c_char, i32, *mut c_void) -> i32>,
        find_focused: Option<unsafe extern "C" fn(i64, i32, i32, *mut c_void) -> i32>,
        find_next_focus: Option<unsafe extern "C" fn(i64, i32, i32, *mut c_void) -> i32>,
        execute_action: Option<unsafe extern "C" fn(i64, i32, *mut c_void, i32) -> i32>,
        clear_focus: Option<unsafe extern "C" fn() -> i32>,
        get_cursor_pos: Option<unsafe extern "C" fn(i64, i32, *mut i32) -> i32>,
    }

    type GetProviderFn = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> i32;
    type RegisterCbFn = unsafe extern "C" fn(*mut c_void, *mut ProviderCallbacks) -> i32;
    type SendAsyncEventFn =
        unsafe extern "C" fn(*mut c_void, *mut c_void, Option<unsafe extern "C" fn(i32)>);
    type AddElementFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    type SetI32Fn = unsafe extern "C" fn(*mut c_void, i32) -> i32;
    type SetBoolFn = unsafe extern "C" fn(*mut c_void, bool) -> i32;
    type SetStrFn = unsafe extern "C" fn(*mut c_void, *const c_char) -> i32;
    type SetChildrenFn = unsafe extern "C" fn(*mut c_void, i32, *mut i64) -> i32;
    type SetActionsFn = unsafe extern "C" fn(*mut c_void, i32, *mut AccessibleAction) -> i32;
    type SetRectFn = unsafe extern "C" fn(*mut c_void, *mut AccessibleRect) -> i32;
    type CreateEventFn = unsafe extern "C" fn() -> *mut c_void;
    type DestroyEventFn = unsafe extern "C" fn(*mut c_void);
    type FindArgByKeyFn = unsafe extern "C" fn(*mut c_void, *const c_char, *mut *mut c_char) -> i32;

    struct A11yApi {
        _lib: libloading::Library,
        get_provider: GetProviderFn,
        register_cb: RegisterCbFn,
        send_event: SendAsyncEventFn,
        add_element: AddElementFn,
        set_element_id: SetI32Fn,
        set_parent_id: SetI32Fn,
        set_component_type: SetStrFn,
        set_contents: SetStrFn,
        set_accessibility_text: SetStrFn,
        set_accessibility_desc: SetStrFn,
        set_child_ids: SetChildrenFn,
        set_actions: SetActionsFn,
        set_screen_rect: SetRectFn,
        set_checkable: SetBoolFn,
        set_checked: SetBoolFn,
        set_focusable: SetBoolFn,
        set_focused: SetBoolFn,
        set_visible: SetBoolFn,
        set_a11y_focused: SetBoolFn,
        set_selected: SetBoolFn,
        set_clickable: SetBoolFn,
        set_enabled: SetBoolFn,
        set_password: SetBoolFn,
        set_scrollable: SetBoolFn,
        set_editable: SetBoolFn,
        set_a11y_level: SetStrFn,
        create_event: CreateEventFn,
        destroy_event: DestroyEventFn,
        set_event_type: SetI32Fn,
        find_arg_by_key: FindArgByKeyFn,
    }

    fn a11y_api() -> Option<&'static A11yApi> {
        static API: OnceLock<Option<A11yApi>> = OnceLock::new();
        API.get_or_init(|| {
            // SAFETY: API 13+ `libace_ndk.z.so` exports these exact symbols from
            // `native_interface_accessibility.h` and `native_interface_xcomponent.h`.
            unsafe {
                let lib = libloading::Library::new("libace_ndk.z.so").ok()?;
                Some(A11yApi {
                    get_provider: *lib
                        .get(b"OH_NativeXComponent_GetNativeAccessibilityProvider\0")
                        .ok()?,
                    register_cb: *lib
                        .get(b"OH_ArkUI_AccessibilityProviderRegisterCallback\0")
                        .ok()?,
                    send_event: *lib.get(b"OH_ArkUI_SendAccessibilityAsyncEvent\0").ok()?,
                    add_element: *lib
                        .get(b"OH_ArkUI_AddAndGetAccessibilityElementInfo\0")
                        .ok()?,
                    set_element_id: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetElementId\0")
                        .ok()?,
                    set_parent_id: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetParentId\0")
                        .ok()?,
                    set_component_type: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetComponentType\0")
                        .ok()?,
                    set_contents: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetContents\0")
                        .ok()?,
                    set_accessibility_text: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetAccessibilityText\0")
                        .ok()?,
                    set_accessibility_desc: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetAccessibilityDescription\0")
                        .ok()?,
                    set_child_ids: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetChildNodeIds\0")
                        .ok()?,
                    set_actions: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetOperationActions\0")
                        .ok()?,
                    set_screen_rect: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetScreenRect\0")
                        .ok()?,
                    set_checkable: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetCheckable\0")
                        .ok()?,
                    set_checked: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetChecked\0")
                        .ok()?,
                    set_focusable: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetFocusable\0")
                        .ok()?,
                    set_focused: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetFocused\0")
                        .ok()?,
                    set_visible: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetVisible\0")
                        .ok()?,
                    set_a11y_focused: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetAccessibilityFocused\0")
                        .ok()?,
                    set_selected: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetSelected\0")
                        .ok()?,
                    set_clickable: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetClickable\0")
                        .ok()?,
                    set_enabled: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetEnabled\0")
                        .ok()?,
                    set_password: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetIsPassword\0")
                        .ok()?,
                    set_scrollable: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetScrollable\0")
                        .ok()?,
                    set_editable: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetEditable\0")
                        .ok()?,
                    set_a11y_level: *lib
                        .get(b"OH_ArkUI_AccessibilityElementInfoSetAccessibilityLevel\0")
                        .ok()?,
                    create_event: *lib.get(b"OH_ArkUI_CreateAccessibilityEventInfo\0").ok()?,
                    destroy_event: *lib.get(b"OH_ArkUI_DestoryAccessibilityEventInfo\0").ok()?,
                    set_event_type: *lib.get(b"OH_ArkUI_AccessibilityEventSetEventType\0").ok()?,
                    find_arg_by_key: *lib
                        .get(b"OH_ArkUI_FindAccessibilityActionArgumentByKey\0")
                        .ok()?,
                    _lib: lib,
                })
            }
        })
        .as_ref()
    }

    struct A11yState {
        nodes: Vec<ProjectedNode>,
        focused_id: Option<i64>,
        density: f32,
        poster: Option<Poster>,
    }

    static ACTIVE_A11Y: Mutex<Option<Arc<Mutex<A11yState>>>> = Mutex::new(None);
    static CALLBACKS: OnceLock<ProviderCallbacks> = OnceLock::new();

    fn fill_element(
        api: &A11yApi,
        elem: *mut c_void,
        node: &ProjectedNode,
        all: &[ProjectedNode],
        focused_id: Option<i64>,
        density: f32,
    ) {
        let id = i32::try_from(node.id.0).unwrap_or(i32::MAX);
        let parent_id = node.parent.map_or(-1, |p| i32::try_from(p.0).unwrap_or(-1));
        let mut child_ids: Vec<i64> = all
            .iter()
            .filter(|n| n.parent == Some(node.id))
            .map(|n| n.id.0 as i64)
            .collect();
        #[expect(
            clippy::cast_possible_truncation,
            reason = "screen coordinates in physical pixels fit in i32"
        )]
        let mut rect = AccessibleRect {
            left_top_x: (node.rect.x * density).round() as i32,
            left_top_y: (node.rect.y * density).round() as i32,
            right_bottom_x: ((node.rect.x + node.rect.w) * density).round() as i32,
            right_bottom_y: ((node.rect.y + node.rect.h) * density).round() as i32,
        };
        let mut actions = Vec::new();
        if is_clickable(node.actions) {
            actions.push(AccessibleAction {
                action_type: ACTION_CLICK,
                description: c"click".as_ptr(),
            });
        }
        if node.actions.contains(SemanticsActions::SCROLL) {
            actions.push(AccessibleAction {
                action_type: ACTION_SCROLL_FORWARD,
                description: c"scroll_forward".as_ptr(),
            });
            actions.push(AccessibleAction {
                action_type: ACTION_SCROLL_BACKWARD,
                description: c"scroll_backward".as_ptr(),
            });
        }
        if node.actions.contains(SemanticsActions::SET_TEXT) {
            actions.push(AccessibleAction {
                action_type: ACTION_SET_TEXT,
                description: c"set_text".as_ptr(),
            });
        }
        actions.push(AccessibleAction {
            action_type: ACTION_GAIN_FOCUS,
            description: c"focus".as_ptr(),
        });
        actions.push(AccessibleAction {
            action_type: ACTION_CLEAR_FOCUS,
            description: c"clear_focus".as_ptr(),
        });

        let c_type = CString::new(component_type_for_role(node.role)).unwrap_or_default();
        let c_label = CString::new(node.label.replace('\0', "")).unwrap_or_default();
        let c_value = CString::new(node.value.replace('\0', "")).unwrap_or_default();
        let c_help = CString::new(node.help.replace('\0', "")).unwrap_or_default();
        let scrollable = node.actions.contains(SemanticsActions::SCROLL);
        let editable = node.actions.contains(SemanticsActions::SET_TEXT)
            || node.flags.contains(SemanticsFlags::EDITABLE);
        let checkable = matches!(
            node.role,
            crate::types::SemanticsRole::Switch
                | crate::types::SemanticsRole::CheckBox
                | crate::types::SemanticsRole::Radio
        );
        let checked = node.flags.contains(SemanticsFlags::CHECKED);
        let selected = node.flags.contains(SemanticsFlags::SELECTED);
        let focused = node.flags.contains(SemanticsFlags::FOCUSED);
        let enabled = !node.flags.contains(SemanticsFlags::DISABLED);
        let a11y_focused = focused_id == Some(node.id.0 as i64);

        // SAFETY: `elem` is a valid `ArkUI_AccessibilityElementInfo*` owned by ArkUI.
        unsafe {
            let _ = (api.set_element_id)(elem, id);
            let _ = (api.set_parent_id)(elem, parent_id);
            let _ = (api.set_component_type)(elem, c_type.as_ptr());
            let _ = (api.set_contents)(elem, c_value.as_ptr());
            let _ = (api.set_accessibility_text)(elem, c_label.as_ptr());
            let _ = (api.set_accessibility_desc)(elem, c_help.as_ptr());
            if !child_ids.is_empty()
                && let Ok(count) = i32::try_from(child_ids.len())
            {
                let _ = (api.set_child_ids)(elem, count, child_ids.as_mut_ptr());
            }
            if !actions.is_empty()
                && let Ok(count) = i32::try_from(actions.len())
            {
                let _ = (api.set_actions)(elem, count, actions.as_mut_ptr());
            }
            let _ = (api.set_screen_rect)(elem, &mut rect);
            let _ = (api.set_checkable)(elem, checkable);
            let _ = (api.set_checked)(elem, checked);
            let _ = (api.set_focusable)(elem, true);
            let _ = (api.set_focused)(elem, focused);
            let _ = (api.set_visible)(elem, true);
            let _ = (api.set_a11y_focused)(elem, a11y_focused);
            let _ = (api.set_selected)(elem, selected);
            let _ = (api.set_clickable)(elem, is_clickable(node.actions));
            let _ = (api.set_enabled)(elem, enabled);
            let _ = (api.set_password)(elem, is_password(node.flags));
            let _ = (api.set_scrollable)(elem, scrollable);
            let _ = (api.set_editable)(elem, editable);
            let _ = (api.set_a11y_level)(elem, c"yes".as_ptr());
        }
    }

    unsafe extern "C" fn cb_find_by_id(
        element_id: i64,
        mode: i32,
        _request_id: i32,
        list: *mut c_void,
    ) -> i32 {
        let Some(api) = a11y_api() else {
            return RESULT_BAD_PARAM;
        };
        if list.is_null() {
            return RESULT_BAD_PARAM;
        }
        let state_arc = ACTIVE_A11Y
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(state_arc) = state_arc else {
            return RESULT_OK;
        };
        let state = state_arc.lock().unwrap_or_else(|e| e.into_inner());
        let target = if element_id <= 0 {
            state.nodes.iter().find(|n| n.parent.is_none())
        } else {
            state.nodes.iter().find(|n| n.id.0 as i64 == element_id)
        };
        let Some(root) = target else {
            return RESULT_OK;
        };
        // SAFETY: `list` is live for this callback.
        let elem = unsafe { (api.add_element)(list) };
        if !elem.is_null() {
            fill_element(
                api,
                elem,
                root,
                &state.nodes,
                state.focused_id,
                state.density,
            );
        }
        if mode & SEARCH_PREFETCH_RECURSIVE != 0 {
            for node in &state.nodes {
                if node.id == root.id {
                    continue;
                }
                // SAFETY: `list` is live for this callback.
                let elem = unsafe { (api.add_element)(list) };
                if !elem.is_null() {
                    fill_element(
                        api,
                        elem,
                        node,
                        &state.nodes,
                        state.focused_id,
                        state.density,
                    );
                }
            }
        } else if mode & SEARCH_PREFETCH_CHILDREN != 0 {
            for node in state.nodes.iter().filter(|n| n.parent == Some(root.id)) {
                // SAFETY: `list` is live for this callback.
                let elem = unsafe { (api.add_element)(list) };
                if !elem.is_null() {
                    fill_element(
                        api,
                        elem,
                        node,
                        &state.nodes,
                        state.focused_id,
                        state.density,
                    );
                }
            }
        }
        RESULT_OK
    }

    unsafe extern "C" fn cb_find_by_text(
        _element_id: i64,
        text: *const c_char,
        _request_id: i32,
        list: *mut c_void,
    ) -> i32 {
        let Some(api) = a11y_api() else {
            return RESULT_BAD_PARAM;
        };
        if text.is_null() || list.is_null() {
            return RESULT_BAD_PARAM;
        }
        // SAFETY: `text` is a NUL-terminated C string from ArkUI.
        let needle = unsafe { std::ffi::CStr::from_ptr(text) }
            .to_string_lossy()
            .to_lowercase();
        let state_arc = ACTIVE_A11Y
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(state_arc) = state_arc else {
            return RESULT_OK;
        };
        let state = state_arc.lock().unwrap_or_else(|e| e.into_inner());
        for node in &state.nodes {
            if node.label.to_lowercase().contains(&needle)
                || node.value.to_lowercase().contains(&needle)
            {
                // SAFETY: `list` is live.
                let elem = unsafe { (api.add_element)(list) };
                if !elem.is_null() {
                    fill_element(
                        api,
                        elem,
                        node,
                        &state.nodes,
                        state.focused_id,
                        state.density,
                    );
                }
            }
        }
        RESULT_OK
    }

    unsafe extern "C" fn cb_find_focused(
        _element_id: i64,
        _focus_type: i32,
        _request_id: i32,
        elem: *mut c_void,
    ) -> i32 {
        let Some(api) = a11y_api() else {
            return RESULT_BAD_PARAM;
        };
        if elem.is_null() {
            return RESULT_BAD_PARAM;
        }
        let state_arc = ACTIVE_A11Y
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(state_arc) = state_arc else {
            return RESULT_OK;
        };
        let state = state_arc.lock().unwrap_or_else(|e| e.into_inner());
        let focused = state
            .focused_id
            .and_then(|id| state.nodes.iter().find(|n| n.id.0 as i64 == id))
            .or_else(|| {
                state
                    .nodes
                    .iter()
                    .find(|n| n.flags.contains(SemanticsFlags::FOCUSED))
            });
        if let Some(node) = focused {
            fill_element(
                api,
                elem,
                node,
                &state.nodes,
                state.focused_id,
                state.density,
            );
        }
        RESULT_OK
    }

    unsafe extern "C" fn cb_find_next_focus(
        element_id: i64,
        _direction: i32,
        _request_id: i32,
        elem: *mut c_void,
    ) -> i32 {
        let Some(api) = a11y_api() else {
            return RESULT_BAD_PARAM;
        };
        if elem.is_null() {
            return RESULT_BAD_PARAM;
        }
        let state_arc = ACTIVE_A11Y
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(state_arc) = state_arc else {
            return RESULT_OK;
        };
        let state = state_arc.lock().unwrap_or_else(|e| e.into_inner());
        let pos = state
            .nodes
            .iter()
            .position(|n| n.id.0 as i64 == element_id)
            .map_or(0, |i| i + 1);
        if let Some(next) = state.nodes.get(pos) {
            fill_element(
                api,
                elem,
                next,
                &state.nodes,
                state.focused_id,
                state.density,
            );
        }
        RESULT_OK
    }

    unsafe extern "C" fn cb_execute_action(
        element_id: i64,
        action: i32,
        args: *mut c_void,
        _request_id: i32,
    ) -> i32 {
        let state_arc = ACTIVE_A11Y
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(state_arc) = state_arc else {
            return RESULT_OK;
        };
        let id = SemanticsId(element_id as u64);
        let (poster, command) = {
            let mut state = state_arc.lock().unwrap_or_else(|e| e.into_inner());
            let Some(poster) = state.poster.clone() else {
                return RESULT_OK;
            };
            let command = match action {
                ACTION_CLICK => Some(PlatformCommand::SemanticsAction(SemanticsAction::Activate(
                    id,
                ))),
                ACTION_GAIN_FOCUS => {
                    state.focused_id = Some(element_id);
                    None
                }
                ACTION_CLEAR_FOCUS => {
                    if state.focused_id == Some(element_id) {
                        state.focused_id = None;
                    }
                    None
                }
                ACTION_SCROLL_FORWARD | ACTION_SCROLL_BACKWARD => {
                    state.nodes.iter().find(|n| n.id == id).and_then(|node| {
                        let (dx, dy) = if action == ACTION_SCROLL_FORWARD {
                            node.scroll_forward
                        } else {
                            node.scroll_backward
                        };
                        (dx != 0.0 || dy != 0.0).then_some(PlatformCommand::SemanticsAction(
                            SemanticsAction::Scroll { id, dx, dy },
                        ))
                    })
                }
                ACTION_SET_TEXT => None,
                _ => None,
            };
            (poster, command)
        };
        if let Some(command) = command {
            poster.post(command);
        } else if action == ACTION_SET_TEXT
            && let Some(api) = a11y_api()
            && !args.is_null()
        {
            let mut value: *mut c_char = std::ptr::null_mut();
            // SAFETY: `args` is live for this callback.
            if unsafe { (api.find_arg_by_key)(args, c"setText".as_ptr(), &mut value) } == RESULT_OK
                && !value.is_null()
            {
                // SAFETY: `value` is a NUL-terminated C string.
                let text = unsafe { std::ffi::CStr::from_ptr(value) }
                    .to_string_lossy()
                    .into_owned();
                poster.post(PlatformCommand::SemanticsAction(SemanticsAction::SetText {
                    id,
                    text,
                }));
            }
        }
        RESULT_OK
    }

    unsafe extern "C" fn cb_clear_focus() -> i32 {
        let state_arc = ACTIVE_A11Y
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(state_arc) = state_arc {
            state_arc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .focused_id = None;
        }
        RESULT_OK
    }

    unsafe extern "C" fn cb_get_cursor_pos(
        element_id: i64,
        _request_id: i32,
        index: *mut i32,
    ) -> i32 {
        if index.is_null() {
            return RESULT_BAD_PARAM;
        }
        let state_arc = ACTIVE_A11Y
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let pos = state_arc.map_or(0, |arc| {
            let state = arc.lock().unwrap_or_else(|e| e.into_inner());
            state
                .nodes
                .iter()
                .find(|n| n.id.0 as i64 == element_id)
                .and_then(|n| n.selection)
                .map_or(0, |(_, end)| end as i32)
        });
        // SAFETY: `index` was checked non-null.
        unsafe { *index = pos };
        RESULT_OK
    }

    /// Per-host ArkUI accessibility bridge.
    pub(crate) struct OhosAccessibility {
        state: Arc<Mutex<A11yState>>,
        provider: Mutex<usize>,
    }

    impl OhosAccessibility {
        pub(crate) fn new() -> Self {
            Self {
                state: Arc::new(Mutex::new(A11yState {
                    nodes: Vec::new(),
                    focused_id: None,
                    density: 3.0,
                    poster: None,
                })),
                provider: Mutex::new(0),
            }
        }

        pub(crate) fn bind_poster(&self, poster: Poster) {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).poster = Some(poster);
            *ACTIVE_A11Y.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&self.state));
        }

        pub(crate) fn set_density(&self, density: f32) {
            if density.is_finite() && density > 0.0 {
                self.state.lock().unwrap_or_else(|e| e.into_inner()).density = density;
            }
        }

        pub(crate) fn attach_xcomponent(
            &self,
            component: *mut super::super::sys::OH_NativeXComponent,
        ) {
            let Some(api) = a11y_api() else { return };
            if component.is_null() {
                return;
            }
            let mut provider: *mut c_void = std::ptr::null_mut();
            // SAFETY: `component` is a live `OH_NativeXComponent*`.
            let status = unsafe { (api.get_provider)(component.cast(), &mut provider) };
            if status != RESULT_OK || provider.is_null() {
                return;
            }
            let callbacks = CALLBACKS.get_or_init(|| ProviderCallbacks {
                find_by_id: Some(cb_find_by_id),
                find_by_text: Some(cb_find_by_text),
                find_focused: Some(cb_find_focused),
                find_next_focus: Some(cb_find_next_focus),
                execute_action: Some(cb_execute_action),
                clear_focus: Some(cb_clear_focus),
                get_cursor_pos: Some(cb_get_cursor_pos),
            });
            // SAFETY: `provider` is valid and `callbacks` lives for `'static`.
            let _ = unsafe {
                (api.register_cb)(provider, (callbacks as *const ProviderCallbacks).cast_mut())
            };
            *self.provider.lock().unwrap_or_else(|e| e.into_inner()) = provider as usize;
        }

        pub(crate) fn update(&self, nodes: &[ProjectedNode]) {
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.nodes.as_slice() == nodes {
                    return;
                }
                nodes.clone_into(&mut state.nodes);
            }
            let provider = *self.provider.lock().unwrap_or_else(|e| e.into_inner());
            if provider == 0 {
                return;
            }
            let Some(api) = a11y_api() else { return };
            // SAFETY: `create_event` returns a newly allocated event info destroyed right after send.
            unsafe {
                let event = (api.create_event)();
                if !event.is_null() {
                    let _ = (api.set_event_type)(event, EVENT_PAGE_CONTENT_UPDATE);
                    (api.send_event)(provider as *mut c_void, event, None);
                    (api.destroy_event)(event);
                }
            }
        }
    }
}

#[cfg(target_env = "ohos")]
pub(crate) use native::OhosAccessibility;

#[cfg(test)]
mod tests {
    use crate::types::{SemanticsActions, SemanticsFlags, SemanticsRole};

    use super::{component_type_for_role, is_clickable, is_password};

    #[test]
    fn maps_roles_and_flags_to_arkui_a11y_types() {
        assert_eq!(component_type_for_role(SemanticsRole::Button), "Button");
        assert_eq!(
            component_type_for_role(SemanticsRole::TextField),
            "TextInput"
        );
        assert_eq!(component_type_for_role(SemanticsRole::Switch), "Toggle");
        assert!(is_clickable(SemanticsActions(SemanticsActions::ACTIVATE)));
        assert!(!is_clickable(SemanticsActions(0)));
        assert!(is_password(SemanticsFlags(SemanticsFlags::PASSWORD)));
        assert_eq!(component_type_for_role(SemanticsRole::Dialog), "Dialog");
        assert_eq!(
            component_type_for_role(SemanticsRole::AlertDialog),
            "Dialog"
        );
        assert_eq!(
            component_type_for_role(SemanticsRole::ProgressBar),
            "Progress"
        );
        assert_eq!(component_type_for_role(SemanticsRole::List), "List");
        assert_eq!(component_type_for_role(SemanticsRole::ListItem), "ListItem");
        assert_eq!(component_type_for_role(SemanticsRole::Group), "View");
        assert_eq!(
            component_type_for_role(SemanticsRole::SpinButton),
            "Counter"
        );
        assert_eq!(
            component_type_for_role(SemanticsRole::Complementary),
            "View"
        );
        assert_eq!(component_type_for_role(SemanticsRole::Toolbar), "ToolBar");
        assert_eq!(component_type_for_role(SemanticsRole::Heading), "Text");
        assert_eq!(component_type_for_role(SemanticsRole::Alert), "Text");
        assert_eq!(component_type_for_role(SemanticsRole::Status), "Text");
        assert_eq!(component_type_for_role(SemanticsRole::Link), "Hyperlink");
    }
}

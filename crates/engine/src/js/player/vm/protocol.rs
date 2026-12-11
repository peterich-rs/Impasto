//! Decode authored JSX props into tree operations.

use std::ffi::CStr;
use std::sync::Arc;

use rquickjs::{Coerced, FromJs, function::This, qjs};
use style::{StyleKey, StylePatch, StyleValue};

use super::bindings::dispatch;
use super::dom::node::{self, NodeFlags, SemanticsProps, Tag};
use super::*;
use crate::tree::ops::{FocusNotice, ImageUpdate, InputPresentation, Op};
use crate::tree::platform_view::PlatformViewSpec;
use crate::tree::topology::Topology;
use crate::tree::{NodeId, NodeState, StateStyle};

#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::js::player::vm) enum PropId {
    Class = 0,
    ClassList = 1,
    Style = 2,
    State = 3,
    Focusable = 4,
    Selectable = 5,
    Role = 6,
    AccessibilityLabel = 7,
    AccessibilityHint = 8,
    AccessibilityValue = 9,
    TestId = 10,
    Children = 11,
    PointerEvents = 12,
    ObjectFit = 13,
    TintColor = 14,
    Value = 15,
    Group = 16,
    Axis = 17,
    RepaintBoundary = 18,
    Recognizers = 19,
    HitSlop = 20,
    DragClaim = 21,
    LayoutInset = 22,
    FocusGroup = 23,
    AccessibilityElementsHidden = 24,
    ReadOnly = 25,
    Secure = 26,
    Autofill = 27,
    Multiline = 28,
    ReturnKeyType = 29,
    KeyboardType = 30,
    Placeholder = 31,
    Ref = 32,
    ScrollController = 33,
    OnLayout = 34,
    Source = 35,
    Kind = 36,
    ClipPath = 37,
    Shader = 38,
    Uniforms = 39,
    Textures = 40,
    Draw = 41,
    DeferWhenOffscreen = 42,
    Anchor = 43,
    Placement = 44,
    InlineAlign = 45,
    InlineAlt = 46,
    SelectionArea = 47,
    HoverStyle = 48,
    ActiveStyle = 49,
    FocusStyle = 50,
    FocusVisibleStyle = 51,
    DisabledStyle = 52,
    SelectedStyle = 53,
    CheckedStyle = 54,
    OnChange = 55,
    OnSelectionChange = 56,
    OnSubmit = 57,
    OnImeAction = 58,
    OnLoad = 59,
    OnError = 60,
    OnImageLoad = 61,
    OnImageError = 62,
    OnPressOutside = 63,
    OnCancel = 64,
    Physics = 65,
}

impl PropId {
    pub(super) const ALL_CSTR: [&'static CStr; 66] = [
        c"class",
        c"classList",
        c"style",
        c"state",
        c"focusable",
        c"selectable",
        c"role",
        c"accessibilityLabel",
        c"accessibilityHint",
        c"accessibilityValue",
        c"testID",
        c"children",
        c"pointerEvents",
        c"objectFit",
        c"tintColor",
        c"value",
        c"group",
        c"axis",
        c"repaintBoundary",
        c"recognizers",
        c"hitSlop",
        c"dragClaim",
        c"layoutInset",
        c"focusGroup",
        c"accessibilityElementsHidden",
        c"readOnly",
        c"secure",
        c"autofill",
        c"multiline",
        c"returnKeyType",
        c"keyboardType",
        c"placeholder",
        c"ref",
        c"scrollController",
        c"onLayout",
        c"source",
        c"kind",
        c"clipPath",
        c"shader",
        c"uniforms",
        c"textures",
        c"draw",
        c"deferWhenOffscreen",
        c"anchor",
        c"placement",
        c"inlineAlign",
        c"inlineAlt",
        c"selectionArea",
        c"hoverStyle",
        c"activeStyle",
        c"focusStyle",
        c"focusVisibleStyle",
        c"disabledStyle",
        c"selectedStyle",
        c"checkedStyle",
        c"onChange",
        c"onSelectionChange",
        c"onSubmit",
        c"onImeAction",
        c"onLoad",
        c"onError",
        c"onImageLoad",
        c"onImageError",
        c"onPressOutside",
        c"onCancel",
        c"physics",
    ];

    pub(super) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "class" => Self::Class,
            "classList" => Self::ClassList,
            "style" => Self::Style,
            "state" => Self::State,
            "focusable" => Self::Focusable,
            "selectable" => Self::Selectable,
            "role" => Self::Role,
            "accessibilityLabel" => Self::AccessibilityLabel,
            "accessibilityHint" => Self::AccessibilityHint,
            "accessibilityValue" => Self::AccessibilityValue,
            "testID" => Self::TestId,
            "children" => Self::Children,
            "pointerEvents" => Self::PointerEvents,
            "objectFit" => Self::ObjectFit,
            "tintColor" => Self::TintColor,
            "value" => Self::Value,
            "group" => Self::Group,
            "axis" => Self::Axis,
            "repaintBoundary" => Self::RepaintBoundary,
            "recognizers" => Self::Recognizers,
            "hitSlop" => Self::HitSlop,
            "dragClaim" => Self::DragClaim,
            "layoutInset" => Self::LayoutInset,
            "focusGroup" => Self::FocusGroup,
            "accessibilityElementsHidden" => Self::AccessibilityElementsHidden,
            "readOnly" => Self::ReadOnly,
            "secure" => Self::Secure,
            "autofill" => Self::Autofill,
            "multiline" => Self::Multiline,
            "returnKeyType" => Self::ReturnKeyType,
            "keyboardType" => Self::KeyboardType,
            "placeholder" => Self::Placeholder,
            "ref" => Self::Ref,
            "scrollController" => Self::ScrollController,
            "onLayout" => Self::OnLayout,
            "source" => Self::Source,
            "kind" => Self::Kind,
            "clipPath" => Self::ClipPath,
            "shader" => Self::Shader,
            "uniforms" => Self::Uniforms,
            "textures" => Self::Textures,
            "draw" => Self::Draw,
            "deferWhenOffscreen" => Self::DeferWhenOffscreen,
            "anchor" => Self::Anchor,
            "placement" => Self::Placement,
            "inlineAlign" => Self::InlineAlign,
            "inlineAlt" => Self::InlineAlt,
            "selectionArea" => Self::SelectionArea,
            "hoverStyle" => Self::HoverStyle,
            "activeStyle" => Self::ActiveStyle,
            "focusStyle" => Self::FocusStyle,
            "focusVisibleStyle" => Self::FocusVisibleStyle,
            "disabledStyle" => Self::DisabledStyle,
            "selectedStyle" => Self::SelectedStyle,
            "checkedStyle" => Self::CheckedStyle,
            "onChange" => Self::OnChange,
            "onSelectionChange" => Self::OnSelectionChange,
            "onSubmit" => Self::OnSubmit,
            "onImeAction" => Self::OnImeAction,
            "onLoad" => Self::OnLoad,
            "onError" => Self::OnError,
            "onImageLoad" => Self::OnImageLoad,
            "onImageError" => Self::OnImageError,
            "onPressOutside" => Self::OnPressOutside,
            "onCancel" => Self::OnCancel,
            "physics" => Self::Physics,
            _ => return None,
        })
    }

    pub(super) fn from_i32(raw: i32) -> Option<Self> {
        Some(match raw {
            0 => Self::Class,
            1 => Self::ClassList,
            2 => Self::Style,
            3 => Self::State,
            4 => Self::Focusable,
            5 => Self::Selectable,
            6 => Self::Role,
            7 => Self::AccessibilityLabel,
            8 => Self::AccessibilityHint,
            9 => Self::AccessibilityValue,
            10 => Self::TestId,
            11 => Self::Children,
            12 => Self::PointerEvents,
            13 => Self::ObjectFit,
            14 => Self::TintColor,
            15 => Self::Value,
            16 => Self::Group,
            17 => Self::Axis,
            18 => Self::RepaintBoundary,
            19 => Self::Recognizers,
            20 => Self::HitSlop,
            21 => Self::DragClaim,
            22 => Self::LayoutInset,
            23 => Self::FocusGroup,
            24 => Self::AccessibilityElementsHidden,
            25 => Self::ReadOnly,
            26 => Self::Secure,
            27 => Self::Autofill,
            28 => Self::Multiline,
            29 => Self::ReturnKeyType,
            30 => Self::KeyboardType,
            31 => Self::Placeholder,
            32 => Self::Ref,
            33 => Self::ScrollController,
            34 => Self::OnLayout,
            35 => Self::Source,
            36 => Self::Kind,
            37 => Self::ClipPath,
            38 => Self::Shader,
            39 => Self::Uniforms,
            40 => Self::Textures,
            41 => Self::Draw,
            42 => Self::DeferWhenOffscreen,
            43 => Self::Anchor,
            44 => Self::Placement,
            45 => Self::InlineAlign,
            46 => Self::InlineAlt,
            47 => Self::SelectionArea,
            48 => Self::HoverStyle,
            49 => Self::ActiveStyle,
            50 => Self::FocusStyle,
            51 => Self::FocusVisibleStyle,
            52 => Self::DisabledStyle,
            53 => Self::SelectedStyle,
            54 => Self::CheckedStyle,
            55 => Self::OnChange,
            56 => Self::OnSelectionChange,
            57 => Self::OnSubmit,
            58 => Self::OnImeAction,
            59 => Self::OnLoad,
            60 => Self::OnError,
            61 => Self::OnImageLoad,
            62 => Self::OnImageError,
            63 => Self::OnPressOutside,
            64 => Self::OnCancel,
            65 => Self::Physics,
            _ => return None,
        })
    }

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Class => "class",
            Self::ClassList => "classList",
            Self::Style => "style",
            Self::State => "state",
            Self::Focusable => "focusable",
            Self::Selectable => "selectable",
            Self::Role => "role",
            Self::AccessibilityLabel => "accessibilityLabel",
            Self::AccessibilityHint => "accessibilityHint",
            Self::AccessibilityValue => "accessibilityValue",
            Self::TestId => "testID",
            Self::Children => "children",
            Self::PointerEvents => "pointerEvents",
            Self::ObjectFit => "objectFit",
            Self::TintColor => "tintColor",
            Self::Value => "value",
            Self::Group => "group",
            Self::Axis => "axis",
            Self::RepaintBoundary => "repaintBoundary",
            Self::Recognizers => "recognizers",
            Self::HitSlop => "hitSlop",
            Self::DragClaim => "dragClaim",
            Self::LayoutInset => "layoutInset",
            Self::FocusGroup => "focusGroup",
            Self::AccessibilityElementsHidden => "accessibilityElementsHidden",
            Self::ReadOnly => "readOnly",
            Self::Secure => "secure",
            Self::Autofill => "autofill",
            Self::Multiline => "multiline",
            Self::ReturnKeyType => "returnKeyType",
            Self::KeyboardType => "keyboardType",
            Self::Placeholder => "placeholder",
            Self::Ref => "ref",
            Self::ScrollController => "scrollController",
            Self::OnLayout => "onLayout",
            Self::Source => "source",
            Self::Kind => "kind",
            Self::ClipPath => "clipPath",
            Self::Shader => "shader",
            Self::Uniforms => "uniforms",
            Self::Textures => "textures",
            Self::Draw => "draw",
            Self::DeferWhenOffscreen => "deferWhenOffscreen",
            Self::Anchor => "anchor",
            Self::Placement => "placement",
            Self::InlineAlign => "inlineAlign",
            Self::InlineAlt => "inlineAlt",
            Self::SelectionArea => "selectionArea",
            Self::HoverStyle => "hoverStyle",
            Self::ActiveStyle => "activeStyle",
            Self::FocusStyle => "focusStyle",
            Self::FocusVisibleStyle => "focusVisibleStyle",
            Self::DisabledStyle => "disabledStyle",
            Self::SelectedStyle => "selectedStyle",
            Self::CheckedStyle => "checkedStyle",
            Self::OnChange => "onChange",
            Self::OnSelectionChange => "onSelectionChange",
            Self::OnSubmit => "onSubmit",
            Self::OnImeAction => "onImeAction",
            Self::OnLoad => "onLoad",
            Self::OnError => "onError",
            Self::OnImageLoad => "onImageLoad",
            Self::OnImageError => "onImageError",
            Self::OnPressOutside => "onPressOutside",
            Self::OnCancel => "onCancel",
            Self::Physics => "physics",
        }
    }
}

#[expect(
    unsafe_code,
    reason = "value is borrowed on this context. The accessors inspect its tag"
)]
fn set_style_decl(
    raw: dom::raw::Context<'_>,
    output: &mut StylePatch,
    key: StyleKey,
    value: qjs::JSValue,
) -> rquickjs::Result<()> {
    let invalid = |e| raw.type_error(&format!("{}: {e}", key.name()));
    // SAFETY: value is borrowed on this context. The accessors inspect its tag
    // before reading the immediate boolean field or converting its number.
    match unsafe { qjs::JS_VALUE_GET_NORM_TAG(value) } {
        qjs::JS_TAG_STRING => raw
            .with_string(value, |text| {
                output.set_decl_key(key, StyleValue::Str(text))
            })?
            .map_err(invalid),
        qjs::JS_TAG_INT | qjs::JS_TAG_FLOAT64 => output
            .set_decl_key(
                key,
                StyleValue::Number(crate::cast::f32_from_f64(raw.number(value)?)),
            )
            .map_err(invalid),
        qjs::JS_TAG_BOOL => {
            // SAFETY: the tag check above established that this is a boolean.
            let enabled = unsafe { qjs::JS_VALUE_GET_BOOL(value) };
            output
                .set_decl_key(key, StyleValue::Bool(enabled))
                .map_err(invalid)
        }
        qjs::JS_TAG_UNDEFINED | qjs::JS_TAG_NULL => {
            output.set_decl_key(key, StyleValue::Null).map_err(invalid)
        }
        _ => Err(raw.type_error(&format!("unsupported style value for {}", key.name()))),
    }
}

#[expect(
    unsafe_code,
    reason = "all tag tests inspect a live value borrowed from the current frame"
)]
fn patch_into(
    host: &Host,
    raw: dom::raw::Context<'_>,
    value: qjs::JSValue,
    output: &mut StylePatch,
    depth: usize,
    budget: &mut usize,
) -> rquickjs::Result<()> {
    const LIMIT: &CStr = c"style exceeds renderer limits";
    let limit = || raw.range_error(LIMIT);
    if depth > 64 || *budget == 0 {
        return Err(limit());
    }
    if host.should_abort() {
        return Err(raw.local(|ctx| host.runtime.extension().throw_interrupted(ctx)));
    }
    *budget -= 1;
    // SAFETY: all tag tests inspect a live value borrowed from the current frame.
    if unsafe { qjs::JS_IsArray(value) } {
        let length = raw.array_length(value, host.dom.fixed_atom("length"), *budget, LIMIT)?;
        for index in 0..length {
            let child = raw.index(value, index)?;
            patch_into(host, raw, child.raw(), output, depth + 1, budget)?;
        }
    // SAFETY: the value is still rooted by the caller.
    } else if unsafe { qjs::JS_IsObject(value) } {
        let names = raw.properties(value, qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_ENUM_ONLY)?;
        for atom in names.atoms() {
            *budget = budget.checked_sub(1).ok_or_else(limit)?;
            if host.should_abort() {
                return Err(raw.local(|ctx| host.runtime.extension().throw_interrupted(ctx)));
            }
            let decl = raw.get(value, atom)?;
            if let Some(key) = host.dom.style_key(atom) {
                set_style_decl(raw, output, key, decl.raw())?;
            } else {
                let name = raw.atom_string(atom)?;
                return raw.with_string(name.raw(), |name| {
                    Err(raw.type_error(&format!("{name}: {}", style::StyleError::UnknownProperty)))
                })?;
            }
        }
    } else if !raw.is_nullish(value)
        // SAFETY: check the tag before reading the boolean payload.
        && !unsafe { qjs::JS_IsBool(value) && !qjs::JS_VALUE_GET_BOOL(value) }
    {
        return Err(raw.type_error("expected a style object or array"));
    }
    Ok(())
}

fn patch(
    host: &Host,
    raw: dom::raw::Context<'_>,
    value: qjs::JSValue,
) -> rquickjs::Result<Option<StylePatch>> {
    if raw.is_nullish(value) {
        return Ok(None);
    }
    let mut output = StylePatch::default();
    patch_into(host, raw, value, &mut output, 0, &mut 65_536)?;
    Ok(Some(output))
}

const STATE_FLAGS: [NodeState; 8] = [
    NodeState::DISABLED,
    NodeState::SELECTED,
    NodeState::CHECKED,
    NodeState::EXPANDED,
    NodeState::INVALID,
    NodeState::INDETERMINATE,
    NodeState::ARIA_PRESSED,
    NodeState::BUSY,
];

fn apply_classes<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: NodeId,
) -> rquickjs::Result<()> {
    let class_val = node::class_value(host, ctx, node);
    let mut class = Option::<String>::from_js(ctx, class_val)?.unwrap_or_default();
    let list_val = node::class_list_value(host, ctx, node);
    if let Some(flags) = Option::<Object>::from_js(ctx, list_val)? {
        for entry in flags.props::<rquickjs::Atom<'js>, Coerced<bool>>() {
            let (name, enabled) = entry?;
            if enabled.0 {
                let name = name.to_string()?;
                class.push(' ');
                class.push_str(&name);
            }
        }
    }
    host.enqueue(Op::SetClass {
        id,
        class: Arc::from(class),
    });
    Ok(())
}

fn merge_style_extras<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    output: &mut StylePatch,
) -> rquickjs::Result<()> {
    let [pointer, fit, tint] = [
        StyleKey::PointerEvents,
        StyleKey::ObjectFit,
        StyleKey::TintColor,
    ]
    .map(|key| node::rare_prop(host, ctx, node, key.name()).map(|value| (key, value)));
    let extras = [pointer?, fit?, tint?];
    node::set_flag(
        host,
        node,
        NodeFlags::HAS_STYLE_EXTRAS,
        extras.iter().any(|(_, extra)| !extra.is_undefined()),
    );
    for (key, extra) in extras {
        if !extra.is_undefined() {
            set_style_decl(
                dom::raw::Context::from_ctx(ctx),
                output,
                key,
                extra.as_raw(),
            )?;
        }
    }
    Ok(())
}

fn apply_inline_style<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: NodeId,
) -> rquickjs::Result<()> {
    let style_val = node::style_value(host, ctx, node);
    let mut output = StylePatch::default();
    let mut budget = 65_536;
    if !style_val.is_null() && !style_val.is_undefined() {
        patch_into(
            host,
            dom::raw::Context::from_ctx(ctx),
            style_val.as_raw(),
            &mut output,
            0,
            &mut budget,
        )?;
    }
    merge_style_extras(host, ctx, node, &mut output)?;
    host.enqueue(Op::SetInlineStyle {
        id,
        patch: Some(output),
    });
    Ok(())
}

pub(super) fn set_prop_id<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    prop_id: PropId,
    value: Value<'js>,
) -> rquickjs::Result<()> {
    set_prop_raw(
        host,
        dom::raw::Context::from_ctx(ctx),
        node.as_raw(),
        prop_id,
        value.as_raw(),
    )
}

#[expect(
    unsafe_code,
    reason = "the frame roots the value while the string tag is inspected"
)]
pub(super) fn set_prop_raw(
    host: &Host,
    raw: dom::raw::Context<'_>,
    node: qjs::JSValue,
    prop: PropId,
    value: qjs::JSValue,
) -> rquickjs::Result<()> {
    let id = node::raw_id(host, raw, node)?;
    if node::lookup_tag(host, id).is_none() {
        return Err(raw.type_error("node is not in this tree"));
    }
    let state_style = match prop {
        PropId::HoverStyle => Some(StateStyle::Hover),
        PropId::ActiveStyle => Some(StateStyle::Active),
        PropId::FocusStyle => Some(StateStyle::Focus),
        PropId::FocusVisibleStyle => Some(StateStyle::FocusVisible),
        PropId::DisabledStyle => Some(StateStyle::Disabled),
        PropId::SelectedStyle => Some(StateStyle::Selected),
        PropId::CheckedStyle => Some(StateStyle::Checked),
        _ => None,
    };
    if let Some(state) = state_style {
        let patch = patch(host, raw, value)?;
        host.enqueue(Op::SetStateStyle {
            id,
            state,
            patch: patch.map(Box::new),
        });
        return Ok(());
    }
    let op = match prop {
        PropId::Style => {
            node::set_style_raw(host, raw, node, value);
            let mut patch = patch(host, raw, value)?;
            if node::flags_raw(host, node)
                .is_some_and(|flags| flags.contains(NodeFlags::HAS_STYLE_EXTRAS))
            {
                let mut output = patch.unwrap_or_default();
                raw.local(|ctx| merge_style_extras(host, ctx, &raw.wrap(ctx, node), &mut output))?;
                patch = Some(output);
            }
            Op::SetInlineStyle { id, patch }
        }
        PropId::Class => {
            node::set_class_raw(host, raw, node, value);
            if node::flags_raw(host, node)
                .is_some_and(|flags| flags.contains(NodeFlags::HAS_CLASS_LIST))
            {
                raw.local(|ctx| apply_classes(host, ctx, &raw.wrap(ctx, node), id))?;
                refresh_prop_paragraph(host, id, prop);
                return Ok(());
            }
            let class = if raw.is_nullish(value) {
                Arc::from("")
            // SAFETY: the frame roots the value while the string tag is inspected.
            } else if unsafe { qjs::JS_IsString(value) } {
                host.dom.class_string(raw, value)?
            } else {
                return Err(raw.type_error("expected a class string"));
            };
            Op::SetClass { id, class }
        }
        PropId::State => {
            let mut flags = NodeState::empty();
            // SAFETY: value is rooted on the frame, and each property is an owned temporary.
            unsafe {
                if qjs::JS_IsObject(value) {
                    for (atom, flag) in host.dom.state_atoms().into_iter().zip(STATE_FLAGS) {
                        let field = raw.get(value, atom)?;
                        if qjs::JS_IsBool(field.raw()) {
                            flags.set(flag, qjs::JS_VALUE_GET_BOOL(field.raw()));
                        } else if !raw.is_nullish(field.raw()) {
                            return Err(raw.type_error("expected a boolean state value"));
                        }
                    }
                }
            }
            Op::SetNodeState { id, state: flags }
        }
        PropId::AccessibilityLabel => {
            let changed = if raw.is_nullish(value) {
                node::with_semantics_raw(host, node, |_, semantics| semantics.label.is_some())
                    .unwrap_or(false)
                    .then_some(None)
            // SAFETY: the frame roots the authored value for this tag test.
            } else if unsafe { qjs::JS_IsString(value) } {
                raw.with_string(value, |label| {
                    let same = node::with_semantics_raw(host, node, |_, semantics| {
                        semantics.label.as_deref() == Some(label)
                    })
                    .unwrap_or(false);
                    (!same).then(|| Some(label.to_owned()))
                })?
            } else {
                return Err(raw.type_error("expected an accessibility label string"));
            };
            let Some(label) = changed else { return Ok(()) };
            node::with_semantics_raw_mut(host, node, |_, semantics| {
                semantics.label.clone_from(&label)
            });
            if !node::flags_raw(host, node)
                .is_some_and(|flags| flags.contains(NodeFlags::SEMANTICS_INITIALIZED))
            {
                let tag =
                    node::tag_raw(host, node).ok_or_else(|| raw.type_error("invalid node"))?;
                semantics_raw(host, node, id, tag);
                return Ok(());
            }
            Op::SetSemanticsLabel { id, label }
        }
        PropId::TestId => Op::SetTestId {
            id,
            value: raw.optional_string(value)?,
        },
        PropId::Role => {
            let role = raw.optional_string(value)?;
            let tag = node::tag_raw(host, node).ok_or_else(|| raw.type_error("invalid node"))?;
            node::with_semantics_raw_mut(host, node, |_, semantics| semantics.role = role);
            semantics_raw(host, node, id, tag);
            return Ok(());
        }
        PropId::Focusable | PropId::Selectable => {
            let (enabled, notice) = if node::tag_raw(host, node) == Some(Tag::Text) {
                let flag = if prop == PropId::Selectable {
                    NodeFlags::SELECTABLE
                } else {
                    NodeFlags::FOCUSABLE
                };
                node::set_flag_raw(host, node, flag, raw.to_bool(value)?);
                let enabled = node::flags_raw(host, node).is_some_and(|flags| {
                    flags.intersects(NodeFlags::SELECTABLE | NodeFlags::FOCUSABLE)
                });
                (enabled, FocusNotice::Silent)
            } else if prop == PropId::Focusable {
                (raw.to_bool(value)?, FocusNotice::Dispatch)
            } else {
                return Ok(());
            };
            return dom::set_focusable(host, raw, id, enabled, notice);
        }
        PropId::Axis => {
            use crate::motion::ScrollAxis;
            let axis = match raw.optional_string(value)?.as_deref() {
                None | Some("vertical") => ScrollAxis::Vertical,
                Some("horizontal") => ScrollAxis::Horizontal,
                Some("both") => ScrollAxis::Both,
                _ => return Err(raw.type_error("invalid scroll axis")),
            };
            if node::tag_raw(host, node) != Some(Tag::Scroll) {
                return Err(raw.type_error("node is the wrong kind for this operation"));
            }
            Op::ScrollAxis { id, axis }
        }
        PropId::RepaintBoundary => {
            let enabled = raw.to_bool(value)?;
            Op::RepaintBoundary { id, enabled }
        }
        _ => {
            return raw.local(|ctx| {
                set_prop_value(
                    host,
                    ctx,
                    &raw.wrap(ctx, node),
                    id,
                    prop,
                    raw.wrap(ctx, value),
                )
            });
        }
    };
    host.enqueue(op);
    refresh_prop_paragraph(host, id, prop);
    Ok(())
}

fn set_prop_value<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: NodeId,
    prop_id: PropId,
    value: Value<'js>,
) -> rquickjs::Result<()> {
    let tag = node::tag(host, node).ok_or_else(|| type_error(ctx, "invalid node"))?;
    let invalid = |e: crate::Error| type_error(ctx, &e.to_string());
    let native =
        |key, val: Value<'js>| dispatch(host, ctx, key, &[node::number(ctx, id), val]).map(drop);
    match prop_id {
        PropId::HoverStyle
        | PropId::ActiveStyle
        | PropId::FocusStyle
        | PropId::FocusVisibleStyle
        | PropId::DisabledStyle
        | PropId::SelectedStyle
        | PropId::CheckedStyle
        | PropId::Style
        | PropId::Class
        | PropId::State
        | PropId::AccessibilityLabel
        | PropId::Axis
        | PropId::Role
        | PropId::Focusable
        | PropId::Selectable
        | PropId::TestId
        | PropId::RepaintBoundary => unreachable!(),
        PropId::PointerEvents | PropId::ObjectFit | PropId::TintColor => {
            node::set_rare_prop(host, ctx, node, prop_id.as_str(), value)?;
            apply_inline_style(host, ctx, node, id)?;
        }
        PropId::ClassList => {
            node::swap_class_list(host, ctx, node, &value);
            apply_classes(host, ctx, node, id)?;
        }
        PropId::Group => {
            let group = match value.as_bool() {
                Some(true) => Some(Arc::from("")),
                Some(false) => None,
                None => Option::<String>::from_js(ctx, value)?.map(Arc::from),
            };
            host.enqueue(Op::SetGroup { id, group });
        }
        PropId::Recognizers => native("setRecognizers", value)?,
        PropId::HitSlop => native("setHitSlop", value)?,
        PropId::DragClaim => native("setDragClaim", value)?,
        PropId::LayoutInset => {
            use crate::tree::InsetMode;
            let mut edges = [0.0; 4];
            let mut mode = InsetMode::Padding;
            if let Some(inset) = value.into_object() {
                for (edge, name) in edges.iter_mut().zip(["top", "right", "bottom", "left"]) {
                    *edge = inset.get::<_, Option<f32>>(name)?.unwrap_or_default();
                }
                mode = match inset.get::<_, Option<String>>("mode")?.as_deref() {
                    Some("margin") => InsetMode::Margin,
                    Some("translate") => InsetMode::Translate,
                    _ => InsetMode::Padding,
                };
            }
            if edges.iter().any(|edge| !edge.is_finite() || *edge < 0.0) {
                return Err(invalid(crate::Error::BadNumber));
            }
            host.enqueue(Op::SetLayoutInset { id, edges, mode });
        }
        PropId::FocusGroup => {
            use crate::tree::FocusOrientation;
            let config = if let Some(data) = value.into_object() {
                let orientation = match data.get::<_, Option<String>>("orientation")?.as_deref() {
                    Some("horizontal") => FocusOrientation::Horizontal,
                    Some("vertical") => FocusOrientation::Vertical,
                    _ => FocusOrientation::Both,
                };
                Some((
                    orientation,
                    data.get::<_, Option<bool>>("loop")?.unwrap_or(false),
                ))
            } else {
                None
            };
            host.enqueue(Op::SetFocusGroup { id, config });
        }
        PropId::Value if tag == Tag::Input => {
            let text = Option::<String>::from_js(ctx, value)?.unwrap_or_default();
            host.enqueue(Op::SetInputValue { id, text });
        }
        PropId::Value => {
            let text = if value.is_null() || value.is_undefined() {
                String::new()
            } else {
                Coerced::<String>::from_js(ctx, value)?.0
            };
            dom::set_node_text(host, dom::raw::Context::from_ctx(ctx), id, Arc::from(text))?;
        }
        PropId::Source
        | PropId::OnLoad
        | PropId::OnError
        | PropId::OnImageLoad
        | PropId::OnImageError
            if tag == Tag::Image =>
        {
            if prop_id == PropId::Source {
                node::set_rare_prop(host, ctx, node, "source", value)?;
            } else {
                node::set_handler(host, ctx, node, prop_id.as_str(), &value);
            }
            image(host, ctx, node, id)?;
        }
        PropId::Source | PropId::OnLoad | PropId::OnImageLoad | PropId::OnImageError => {}
        PropId::Kind | PropId::ClipPath if tag == Tag::PlatformView => {
            node::set_rare_prop(host, ctx, node, prop_id.as_str(), value)?;
            let kind = Option::<String>::from_js(ctx, node::rare_prop(host, ctx, node, "kind")?)?;
            let clip =
                Option::<String>::from_js(ctx, node::rare_prop(host, ctx, node, "clipPath")?)?;
            let spec =
                PlatformViewSpec::parse(kind.as_deref().unwrap_or_default(), clip.as_deref())
                    .map_err(invalid)?;
            host.enqueue(Op::SetPlatformView {
                id,
                spec: spec.map(Box::new),
            });
        }
        PropId::Kind | PropId::ClipPath => {}
        PropId::Shader | PropId::Uniforms | PropId::Textures if tag == Tag::ShaderEffect => {
            node::set_rare_prop(host, ctx, node, prop_id.as_str(), value)?;
            let shader = node::rare_prop(host, ctx, node, "shader")?;
            let shader = if let Some(name) = shader.as_string() {
                let name = name.to_string()?;
                host.dom
                    .shaders
                    .borrow()
                    .get(&name)
                    .cloned()
                    .ok_or_else(|| type_error(ctx, "unknown shader program"))?
                    .restore(ctx)?
            } else {
                shader
            };
            dispatch(
                host,
                ctx,
                "setShaderEffect",
                &[
                    node::number(ctx, id),
                    shader,
                    node::rare_prop(host, ctx, node, "uniforms")?,
                    node::rare_prop(host, ctx, node, "textures")?,
                ],
            )?;
        }
        PropId::Shader | PropId::Uniforms | PropId::Textures => {}
        PropId::Draw | PropId::OnError | PropId::DeferWhenOffscreen if tag == Tag::Canvas => {
            if prop_id == PropId::DeferWhenOffscreen {
                node::set_rare_prop(host, ctx, node, "deferWhenOffscreen", value)?;
            } else {
                node::set_handler(host, ctx, node, prop_id.as_str(), &value);
            }
            let controller = node::take_canvas(host, ctx, node);
            if let Some(controller) = Option::<Object>::from_js(ctx, controller)? {
                controller
                    .get::<_, Function>("release")?
                    .call::<_, ()>((This(controller),))?;
            }
            if node::has_handler(host, node, "draw") {
                let draw = callback(host, ctx, id, "draw")?;
                let error = if node::has_handler(host, node, "onError") {
                    callback(host, ctx, id, "onError")?
                } else {
                    Value::new_undefined(ctx.clone())
                };
                let controller = canvas::bind_canvas(
                    host,
                    ctx,
                    &[
                        node::number(ctx, id),
                        draw,
                        error,
                        node::rare_prop(host, ctx, node, "deferWhenOffscreen")?,
                    ],
                )?;
                node::set_canvas(host, ctx, node, &controller);
            }
        }
        PropId::OnError | PropId::Draw | PropId::DeferWhenOffscreen => {
            if matches!(prop_id, PropId::OnError | PropId::Draw) {
                node::set_handler(host, ctx, node, prop_id.as_str(), &value);
            } else {
                node::set_rare_prop(host, ctx, node, prop_id.as_str(), value)?;
            }
        }
        PropId::Anchor | PropId::Placement if tag == Tag::Overlay => {
            node::set_rare_prop(host, ctx, node, prop_id.as_str(), value)?;
            let anchor = node::rare_prop(host, ctx, node, "anchor")?;
            let spec = if anchor.is_undefined() || anchor.is_null() {
                Value::new_null(ctx.clone())
            } else {
                let spec = Object::new(ctx.clone())?;
                spec.set("anchor", node::number(ctx, node::id(host, ctx, &anchor)?))?;
                spec.set("placement", node::rare_prop(host, ctx, node, "placement")?)?;
                spec.into_value()
            };
            dispatch(host, ctx, "setAnchor", &[node::number(ctx, id), spec])?;
        }
        PropId::Anchor | PropId::Placement => {
            node::set_rare_prop(host, ctx, node, prop_id.as_str(), value)?;
        }
        PropId::ScrollController => drivers::bind_node(host, ctx, &value, id)?,
        PropId::Ref => {
            dom::set_ref(host, ctx, value, node.clone())?;
        }
        PropId::OnLayout => {
            node::set_handler(host, ctx, node, "onLayout", &value);
            host.enqueue(Op::ObserveRect {
                id,
                enabled: value.is_function(),
            });
        }
        PropId::OnChange | PropId::OnSelectionChange if tag == Tag::Input => {
            let previously_active = node::has_handler(host, node, "onChange")
                || node::has_handler(host, node, "onSelectionChange");
            node::set_handler(host, ctx, node, prop_id.as_str(), &value);
            if !previously_active && value.is_function() {
                host.enqueue(Op::InitInputWatch { id });
            }
        }
        PropId::OnSubmit | PropId::OnImeAction if tag == Tag::Input => {
            node::set_handler(host, ctx, node, prop_id.as_str(), &value);
        }
        PropId::OnChange | PropId::OnSelectionChange | PropId::OnSubmit => {
            node::set_handler(host, ctx, node, prop_id.as_str(), &value);
        }
        PropId::OnImeAction => bindings::set_route(host, ctx, node, id, 31, &value)?,
        PropId::OnPressOutside | PropId::OnCancel => {
            node::set_handler(host, ctx, node, prop_id.as_str(), &value);
        }
        PropId::AccessibilityElementsHidden => {
            let hidden = Option::<bool>::from_js(ctx, value)?.unwrap_or(false);
            host.enqueue(Op::SetSemanticsHidden { id, hidden });
        }
        PropId::AccessibilityHint => {
            let hint = Option::<String>::from_js(ctx, value)?;
            node::with_semantics_mut(host, node, |_, s| s.hint = hint);
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::AccessibilityValue => {
            let val = Option::<String>::from_js(ctx, value)?;
            node::with_semantics_mut(host, node, |_, s| s.value = val);
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::Autofill => {
            let autofill = Option::<String>::from_js(ctx, value)?;
            node::with_semantics_mut(host, node, |_, s| s.autofill = autofill);
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::ReadOnly => {
            let ro = Option::<bool>::from_js(ctx, value)?;
            node::with_semantics_mut(host, node, |_, s| s.read_only = ro);
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::Secure => {
            let sec = Option::<bool>::from_js(ctx, value)?;
            node::with_semantics_mut(host, node, |_, s| s.secure = sec);
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::Multiline => {
            let multi = Option::<bool>::from_js(ctx, value)?.unwrap_or(false);
            node::with_semantics_mut(host, node, |f, _| f.set(NodeFlags::MULTILINE, multi));
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::ReturnKeyType => {
            let rkt = Option::<String>::from_js(ctx, value)?;
            node::with_semantics_mut(host, node, |_, s| s.return_key_type = rkt);
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::KeyboardType => {
            let kt = Option::<String>::from_js(ctx, value)?;
            node::with_semantics_mut(host, node, |_, s| s.keyboard_type = kt);
        }
        PropId::Placeholder => {
            let placeholder = Option::<String>::from_js(ctx, value)?;
            node::with_semantics_mut(host, node, |_, s| s.placeholder = placeholder);
        }
        PropId::InlineAlign | PropId::InlineAlt => {
            node::set_rare_prop(host, ctx, node, prop_id.as_str(), value)?;
            if let Some(parent) = node::parent(host, id)
                && node::lookup_tag(host, parent) == Some(Tag::Text)
            {
                node::queue_inline_object(host, dom::raw::Context::from_ctx(ctx), id)?;
            }
        }
        PropId::SelectionArea => node::set_rare_prop(host, ctx, node, prop_id.as_str(), value)?,
        PropId::Physics => {
            if tag != Tag::Scroll {
                return Err(type_error(ctx, "node is the wrong kind for this operation"));
            }
            let (physics, chain) = parse_scroll_physics(ctx, &value)?;
            host.enqueue(Op::ScrollPhysics {
                id,
                physics: Box::new(physics),
                chain,
            });
        }
        PropId::Children => {}
    }
    if tag == Tag::Input && matches!(prop_id, PropId::Placeholder | PropId::Secure) {
        let (placeholder, secure) = node::with_semantics(host, node, |_, s| {
            (
                Arc::from(s.placeholder.as_deref().unwrap_or_default()),
                s.secure.unwrap_or(false),
            )
        })
        .unwrap_or_else(|| (Arc::from(""), false));
        host.enqueue(Op::SetInputPresentation {
            id,
            presentation: Box::new(InputPresentation {
                placeholder,
                secure,
            }),
        });
    }
    if tag == Tag::Input
        && matches!(
            prop_id,
            PropId::ReadOnly
                | PropId::Multiline
                | PropId::Secure
                | PropId::KeyboardType
                | PropId::ReturnKeyType
        )
    {
        host.enqueue(Op::RefreshImeFor { id });
    }
    refresh_prop_paragraph(host, id, prop_id);
    Ok(())
}

fn refresh_prop_paragraph(host: &Host, id: NodeId, prop: PropId) {
    let authored = matches!(
        prop,
        PropId::Style | PropId::Class | PropId::ClassList | PropId::State
    );
    if !authored
        && !matches!(
            prop,
            PropId::Value | PropId::InlineAlign | PropId::InlineAlt
        )
    {
        return;
    }
    let mirror = host.dom.mirror.borrow();
    let Ok(links) = mirror.links(id) else { return };
    let mut cursor = if authored && mirror.tag(id) == Some(Tag::Text) && links.first.is_some() {
        Some(id)
    } else {
        links.parent
    };
    while let Some(from) = cursor {
        if mirror.tag(from) == Some(Tag::Text) {
            host.enqueue(Op::RefreshParagraphs { from });
            return;
        }
        cursor = mirror.links(from).ok().and_then(|links| links.parent);
    }
}

pub(super) fn set_prop<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    name: &str,
    value: Value<'js>,
) -> rquickjs::Result<()> {
    if let Some(prop_id) = PropId::parse(name) {
        return set_prop_id(host, ctx, node, prop_id, value);
    }
    let id = node::id(host, ctx, node)?;
    bindings::live_node(host, ctx, id)?;
    if let Some(attr) = name.strip_prefix("data-") {
        let enabled = !value.is_undefined() && !value.is_null() && value.as_bool() != Some(false);
        host.enqueue(Op::SetStyleData {
            id,
            name: Arc::from(attr),
            enabled,
        });
        return Ok(());
    }
    if let Some(&(_, kind)) = bindings::GESTURES.iter().find(|(event, _)| *event == name) {
        return bindings::set_route(host, ctx, node, id, kind, &value);
    }
    node::set_rare_prop(host, ctx, node, name, value)
}

pub(in crate::js::player::vm) fn callback<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    id: NodeId,
    name: &str,
) -> rquickjs::Result<Value<'js>> {
    dom::bound(
        host,
        ctx,
        vec![node::number(ctx, id), name.into_js(ctx)?],
        |ctx, This(data), args| {
            let data = Array::from_js(&ctx, data)?;
            let id = bindings::node_id(&ctx, &[data.get(0)?], 0)?;
            let name: String = data.get(1)?;
            let host = host_from_ctx(&ctx)?;
            let node = node::lookup(&host, &ctx, id)?;
            if node.is_null() {
                return ().into_js(&ctx);
            }
            if let Some(callback) = node::get_handler(&host, &ctx, &node, &name) {
                callback.call((args,))
            } else {
                ().into_js(&ctx)
            }
        },
    )
    .map(Function::into_value)
}

fn image<'js>(host: &Host, ctx: &Ctx<'js>, node: &Value<'js>, id: NodeId) -> rquickjs::Result<()> {
    let source = node::rare_prop(host, ctx, node, "source")?;
    let (source, intrinsic) = if let Some(obj) = source.as_object() {
        let size = obj
            .get::<_, Option<f32>>("width")?
            .zip(obj.get::<_, Option<f32>>("height")?);
        (obj.get::<_, String>("uri")?, size)
    } else {
        (
            Option::<String>::from_js(ctx, source)?.unwrap_or_default(),
            None,
        )
    };
    if intrinsic.is_some_and(|(width, height)| {
        !width.is_finite() || !height.is_finite() || width < 0.0 || height < 0.0
    }) {
        return Err(type_error(ctx, "numeric value is not usable"));
    }
    let source: Arc<str> = Arc::from(source);
    host.enqueue(Op::SetImage {
        id,
        image: Box::new(ImageUpdate {
            source: Arc::clone(&source),
            intrinsic,
            required: None,
        }),
    });
    let listen = !source.is_empty()
        && ["onLoad", "onError", "onImageLoad", "onImageError"]
            .into_iter()
            .any(|key| node::has_handler(host, node, key));
    if listen {
        let generation = host
            .runtime
            .allocate_timer_id()
            .ok_or_else(|| rquickjs::Exception::throw_range(ctx, "image observer IDs exhausted"))?;
        host.refs.borrow_mut().images.insert(
            id,
            crate::session::ImageObservation {
                node: id,
                source,
                generation,
            },
        );
        host.wants_frame.set(true);
    } else {
        host.refs.borrow_mut().images.remove(&id);
    }
    Ok(())
}

pub(super) fn semantics_from_node<'js>(
    host: &Host,
    _ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: NodeId,
    tag: Tag,
) -> rquickjs::Result<()> {
    semantics_raw(host, node.as_raw(), id, tag);
    Ok(())
}

fn semantics_raw(host: &Host, node: qjs::JSValue, id: NodeId, tag: Tag) {
    use crate::semantics::{SemanticsHint, SemanticsRole};
    let hint = node::with_semantics_raw(host, node, |flags: NodeFlags, s: &SemanticsProps| {
        let role = match s.role.as_deref() {
            Some("generic") => Some(SemanticsRole::Generic),
            Some("text") => Some(SemanticsRole::Text),
            Some("button") => Some(SemanticsRole::Button),
            Some("image") => Some(SemanticsRole::Image),
            Some("scroll") => Some(SemanticsRole::Scroll),
            Some("switch") => Some(SemanticsRole::Switch),
            Some("textbox") => Some(SemanticsRole::TextField),
            Some("searchbox") => Some(SemanticsRole::SearchField),
            Some("textarea") => Some(SemanticsRole::TextArea),
            Some("tablist") => Some(SemanticsRole::TabList),
            Some("tab") => Some(SemanticsRole::Tab),
            Some("tabpanel") => Some(SemanticsRole::TabPanel),
            Some("checkbox") => Some(SemanticsRole::CheckBox),
            Some("radio") => Some(SemanticsRole::Radio),
            Some("radiogroup") => Some(SemanticsRole::RadioGroup),
            Some("slider") => Some(SemanticsRole::Slider),
            Some("listbox") => Some(SemanticsRole::ListBox),
            Some("option") => Some(SemanticsRole::Option),
            Some("tree") => Some(SemanticsRole::Tree),
            Some("treeitem") => Some(SemanticsRole::TreeItem),
            Some("table") => Some(SemanticsRole::Table),
            Some("combobox") => Some(SemanticsRole::ComboBox),
            Some("menu") => Some(SemanticsRole::Menu),
            Some("menuitem") => Some(SemanticsRole::MenuItem),
            Some("separator") => Some(SemanticsRole::Separator),
            _ if tag == Tag::Input => Some(if flags.contains(NodeFlags::MULTILINE) {
                SemanticsRole::TextArea
            } else if s.return_key_type.as_deref() == Some("search") {
                SemanticsRole::SearchField
            } else {
                SemanticsRole::TextField
            }),
            _ => None,
        };
        let read_only = s.read_only;
        let autofill = match s.autofill.as_deref() {
            Some("username") => Some("username"),
            Some("password") => Some("password"),
            Some("newUsername") => Some("newUsername"),
            Some("newPassword") => Some("newPassword"),
            Some("email" | "emailAddress") => Some("emailAddress"),
            _ => None,
        };
        let autofill = autofill.map(|hint| crate::semantics::AutofillField {
            hint,
            value: String::new(),
        });
        SemanticsHint {
            role,
            label: s.label.clone(),
            value: s.value.clone(),
            description: s.hint.clone(),
            read_only,
            editable: (tag == Tag::Input).then_some(!read_only.unwrap_or(false)),
            password: s.secure.unwrap_or(false),
            autofill,
            ..SemanticsHint::default()
        }
    })
    .unwrap_or_default();
    node::set_flag_raw(host, node, NodeFlags::SEMANTICS_INITIALIZED, true);
    host.enqueue(Op::SetSemantics {
        id,
        hint: Box::new(hint),
    });
}

pub(in crate::js::player::vm) fn update_ime(host: &Host, ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    use crate::session::{ImeOptions, KeyboardType, TextInputAction};
    let focused = host.inner().tree.borrow().focused();
    let node = focused.map(|id| node::lookup(host, ctx, id)).transpose()?;
    let Some(node) = node.filter(|node| node::tag(host, node) == Some(Tag::Input)) else {
        if host.inner().ime.borrow().shown {
            crate::js::player::bridge::hide_ime(host.inner());
        }
        return Ok(());
    };
    let Some((keyboard, options, action, read_only)) = node::with_semantics(host, &node, |f, s| {
        let keyboard = match s.keyboard_type.as_deref() {
            Some("number" | "numeric") => KeyboardType::Number,
            Some("decimal") => KeyboardType::Decimal,
            Some("phone" | "phone-pad") => KeyboardType::Phone,
            Some("email" | "email-address") => KeyboardType::Email,
            Some("url") => KeyboardType::Url,
            Some("password") => KeyboardType::Password,
            _ => KeyboardType::Text,
        };
        let mut options = ImeOptions::for_keyboard(keyboard);
        options.multiline = f.contains(NodeFlags::MULTILINE);
        options.secure = s.secure.unwrap_or(options.secure);
        options.autocorrect &= !options.secure;
        options.spellcheck &= !options.secure;
        let action = match s.return_key_type.as_deref() {
            Some("go") => TextInputAction::Go,
            Some("next") => TextInputAction::Next,
            Some("previous") => TextInputAction::Previous,
            Some("search") => TextInputAction::Search,
            Some("send") => TextInputAction::Send,
            Some("newline") => TextInputAction::Newline,
            _ if options.multiline => TextInputAction::Newline,
            _ => TextInputAction::Done,
        };
        (keyboard, options, action, s.read_only.unwrap_or(false))
    }) else {
        return Ok(());
    };
    let mut ime = host.inner().ime.borrow_mut();
    ime.state.keyboard = keyboard;
    ime.state.options = options;
    ime.state.action = action;
    ime.shown = !read_only;
    ime.dirty = true;
    Ok(())
}

pub(in crate::js::player::vm) fn input_config(
    host: &Host,
    ctx: &Ctx<'_>,
    id: NodeId,
) -> rquickjs::Result<Option<(bool, bool)>> {
    let val = node::lookup(host, ctx, id)?;
    if node::tag(host, &val) != Some(Tag::Input) {
        return Ok(None);
    }
    Ok(node::with_semantics(host, &val, |f, s| {
        (
            s.read_only.unwrap_or(false),
            f.contains(NodeFlags::MULTILINE),
        )
    }))
}

fn plain_object<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    message: &str,
) -> rquickjs::Result<Object<'js>> {
    if value.is_array() || value.is_function() {
        return Err(type_error(ctx, message));
    }
    value
        .as_object()
        .cloned()
        .ok_or_else(|| type_error(ctx, message))
}

fn positive_f32(ctx: &Ctx<'_>, value: &Value<'_>, message: &str) -> rquickjs::Result<f32> {
    let number = value.as_number().ok_or_else(|| type_error(ctx, message))?;
    let number = crate::cast::f32_from_f64(number);
    if !number.is_finite() || number <= 0.0 {
        return Err(type_error(ctx, message));
    }
    Ok(number)
}

fn parse_spring_pair<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    message: &str,
) -> rquickjs::Result<(f32, f32)> {
    let obj = plain_object(ctx, value, message)?;
    let stiffness = positive_f32(ctx, &obj.get::<_, Value>("stiffness")?, message)?;
    let damping = positive_f32(ctx, &obj.get::<_, Value>("damping")?, message)?;
    Ok((stiffness, damping))
}

fn parse_snap_grid<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> rquickjs::Result<Option<crate::motion::SnapGrid>> {
    use crate::motion::{SnapAlign, SnapGrid};
    if value.is_null() || value.is_undefined() {
        return Ok(None);
    }
    let obj = plain_object(ctx, value, "invalid scroll snap grid")?;
    let interval = obj
        .get::<_, Value>("interval")?
        .as_number()
        .map(crate::cast::f32_from_f64)
        .filter(|interval| interval.is_finite() && *interval >= 0.0)
        .ok_or_else(|| type_error(ctx, "invalid scroll snap interval"))?;
    let align_val: Value = obj.get("align")?;
    let align = if align_val.is_null() || align_val.is_undefined() {
        SnapAlign::Start
    } else {
        match align_val
            .as_string()
            .map(|text| text.to_string())
            .transpose()?
            .as_deref()
        {
            Some("start") => SnapAlign::Start,
            Some("center") => SnapAlign::Center,
            Some("end") => SnapAlign::End,
            _ => return Err(type_error(ctx, "invalid scroll snap align")),
        }
    };
    Ok((interval > 0.0).then_some(SnapGrid { interval, align }))
}

fn parse_scroll_physics<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> rquickjs::Result<(crate::motion::ScrollPhysics, bool)> {
    use crate::motion::{Band, Decay, OverscrollMode, ScrollAccept, ScrollPhysics};

    let mut physics = ScrollPhysics {
        accept: ScrollAccept::Overflow,
        ..ScrollPhysics::BOUNCING
    };
    let mut chain = true;
    if value.is_null() || value.is_undefined() {
        return Ok((physics, chain));
    }
    if let Some(preset) = value.as_string() {
        return match preset.to_string()?.as_str() {
            "bouncing" => Ok((physics, true)),
            "clamping" => Ok((
                ScrollPhysics {
                    overscroll: OverscrollMode::Clamp,
                    ..physics
                },
                true,
            )),
            _ => Err(type_error(ctx, "invalid scroll physics preset")),
        };
    }

    let obj = plain_object(ctx, value, "invalid scroll physics")?;

    let overscroll: Value = obj.get("overscroll")?;
    if !overscroll.is_null() && !overscroll.is_undefined() {
        physics.overscroll = match overscroll
            .as_string()
            .map(|text| text.to_string())
            .transpose()?
            .as_deref()
        {
            Some("rubber") => OverscrollMode::RubberBand,
            Some("clamp") => OverscrollMode::Clamp,
            _ => return Err(type_error(ctx, "invalid scroll overscroll mode")),
        };
    }

    let accept: Value = obj.get("accept")?;
    if !accept.is_null() && !accept.is_undefined() {
        physics.accept = match accept
            .as_string()
            .map(|text| text.to_string())
            .transpose()?
            .as_deref()
        {
            Some("content") => ScrollAccept::Content,
            Some("always") => ScrollAccept::Always,
            Some("never") => ScrollAccept::Never,
            Some("overflow") => ScrollAccept::Overflow,
            _ => return Err(type_error(ctx, "invalid scroll accept mode")),
        };
    }

    let chain_val: Value = obj.get("chain")?;
    if !chain_val.is_null() && !chain_val.is_undefined() {
        chain = chain_val
            .as_bool()
            .ok_or_else(|| type_error(ctx, "invalid scroll chain"))?;
    }

    let decay: Value = obj.get("decay")?;
    if !decay.is_null() && !decay.is_undefined() {
        let decay_obj = plain_object(ctx, &decay, "invalid scroll decay")?;
        let tau: Value = decay_obj.get("tau")?;
        let rate: Value = decay_obj.get("rate")?;
        let has_tau = !tau.is_null() && !tau.is_undefined();
        let has_rate = !rate.is_null() && !rate.is_undefined();
        physics.decay = match (has_tau, has_rate) {
            (true, false) => {
                let tau = tau
                    .as_number()
                    .filter(|tau| tau.is_finite() && *tau > 0.0)
                    .ok_or_else(|| type_error(ctx, "invalid scroll decay tau"))?;
                Decay::Tau(tau)
            }
            (false, true) => {
                let rate = rate
                    .as_number()
                    .filter(|rate| rate.is_finite() && *rate > 0.0 && *rate < 1.0)
                    .ok_or_else(|| type_error(ctx, "invalid scroll decay rate"))?;
                Decay::Rate(rate)
            }
            _ => return Err(type_error(ctx, "invalid scroll decay")),
        };
    }

    let band: Value = obj.get("band")?;
    if !band.is_null() && !band.is_undefined() {
        let band_obj = plain_object(ctx, &band, "invalid scroll band")?;
        let curve: Value = band_obj.get("curve")?;
        let linear: Value = band_obj.get("linear")?;
        let max_dim: Value = band_obj.get("maxDimension")?;
        let has_curve = !curve.is_null() && !curve.is_undefined();
        let has_linear = !linear.is_null() && !linear.is_undefined();
        let has_max_dim = !max_dim.is_null() && !max_dim.is_undefined();
        match (has_curve, has_linear) {
            (true, false) => {
                let c = positive_f32(ctx, &curve, "invalid scroll band curve")?;
                let max_dimension = if has_max_dim {
                    Some(positive_f32(
                        ctx,
                        &max_dim,
                        "invalid scroll band maxDimension",
                    )?)
                } else {
                    None
                };
                physics.band = Band::Curve { c, max_dimension };
            }
            (false, true) if !has_max_dim => {
                let factor = linear
                    .as_number()
                    .map(crate::cast::f32_from_f64)
                    .filter(|factor| factor.is_finite() && *factor >= 0.0)
                    .ok_or_else(|| type_error(ctx, "invalid scroll band linear"))?;
                physics.band = Band::Linear { factor };
                physics.overscroll_factor = factor;
            }
            _ => return Err(type_error(ctx, "invalid scroll band")),
        }
    }

    let spring: Value = obj.get("spring")?;
    if !spring.is_null() && !spring.is_undefined() {
        let (stiffness, damping) = parse_spring_pair(ctx, &spring, "invalid scroll spring")?;
        physics.overscroll_stiffness = stiffness;
        physics.overscroll_damping = damping;
    }

    let snap: Value = obj.get("snap")?;
    if !snap.is_null() && !snap.is_undefined() {
        let (stiffness, damping) = parse_spring_pair(ctx, &snap, "invalid scroll snap spring")?;
        physics.snap_stiffness = stiffness;
        physics.snap_damping = damping;
    }

    physics.snap_x = parse_snap_grid(ctx, &obj.get::<_, Value>("snapX")?)?;
    physics.snap_y = parse_snap_grid(ctx, &obj.get::<_, Value>("snapY")?)?;

    Ok((physics, chain))
}

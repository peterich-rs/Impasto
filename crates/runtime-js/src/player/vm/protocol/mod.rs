//! Decode authored JSX props into tree operations.

mod media_input;
mod physics;
mod props;
mod style;

use std::ffi::CStr;
use std::sync::Arc;

use engine::tree::ops::{FocusNotice, Op};
use engine::tree::topology::Topology;
use engine::tree::{NodeId, NodeState, StateStyle};

use super::bindings;
use super::dom::node::{self, NodeFlags, Tag};
use super::js::{self, FromJs};
use super::*;

pub(in crate::player::vm) use self::media_input::{input_config, semantics_from_node, update_ime};
use self::props::set_prop_value;
use self::style::{STATE_FLAGS, apply_classes, merge_style_extras, patch};

#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::player::vm) enum PropId {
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
    OnScrollPhaseChange = 66,
    OnSizeChange = 67,
}

impl PropId {
    pub(in crate::player::vm) const ALL_CSTR: [&'static CStr; 68] = [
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
        c"onScrollPhaseChange",
        c"onSizeChange",
    ];

    pub(in crate::player::vm) fn parse(name: &str) -> Option<Self> {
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
            "onScrollPhaseChange" => Self::OnScrollPhaseChange,
            "onSizeChange" => Self::OnSizeChange,
            _ => return None,
        })
    }

    pub(in crate::player::vm) fn from_i32(raw: i32) -> Option<Self> {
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
            66 => Self::OnScrollPhaseChange,
            67 => Self::OnSizeChange,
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
            Self::OnScrollPhaseChange => "onScrollPhaseChange",
            Self::OnSizeChange => "onSizeChange",
        }
    }
}

pub(in crate::player::vm) fn set_prop_id<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    prop: PropId,
    value: Value<'js>,
) -> js::Result<()> {
    let id = node::id(host, ctx, node)?;
    if node::lookup_tag(host, id).is_none() {
        return Err(type_error(ctx, "node is not in this tree"));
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
        let patch = patch(host, ctx, &value)?;
        host.enqueue(Op::SetStateStyle {
            id,
            state,
            patch: patch.map(Box::new),
        });
        return Ok(());
    }
    let op = match prop {
        PropId::Style => {
            node::set_style(host, ctx, node, &value)?;
            let mut patch = patch(host, ctx, &value)?;
            if node::flags(host, ctx, node)?
                .is_some_and(|flags| flags.contains(NodeFlags::HAS_STYLE_EXTRAS))
            {
                let mut output = patch.unwrap_or_default();
                merge_style_extras(host, ctx, node, &mut output)?;
                patch = Some(output);
            }
            Op::SetInlineStyle { id, patch }
        }
        PropId::Class => {
            node::set_class(host, ctx, node, &value)?;
            if node::flags(host, ctx, node)?
                .is_some_and(|flags| flags.contains(NodeFlags::HAS_CLASS_LIST))
            {
                apply_classes(host, ctx, node, id)?;
                refresh_prop_paragraph(host, id, prop);
                return Ok(());
            }
            let class = if value.is_null() || value.is_undefined() {
                Arc::from("")
            } else if value.is_string() {
                host.dom.class_string(ctx, &value)?
            } else {
                return Err(type_error(ctx, "expected a class string"));
            };
            Op::SetClass { id, class }
        }
        PropId::State => {
            let mut flags = NodeState::empty();
            if value.is_object() {
                for (atom, flag) in host.dom.state_atoms(ctx)?.into_iter().zip(STATE_FLAGS) {
                    let field = kernel::get_atom(ctx, &value, &atom)?;
                    if let Some(enabled) = field.as_bool() {
                        flags.set(flag, enabled);
                    } else if !field.is_null() && !field.is_undefined() {
                        return Err(type_error(ctx, "expected a boolean state value"));
                    }
                }
            }
            Op::SetNodeState { id, state: flags }
        }
        PropId::AccessibilityLabel => {
            let changed = if value.is_null() || value.is_undefined() {
                node::with_semantics(host, ctx, node, |_, semantics| semantics.label.is_some())?
                    .unwrap_or(false)
                    .then_some(None)
            } else if value.is_string() {
                kernel::with_string(ctx, &value, |label| {
                    let same = node::with_semantics(host, ctx, node, |_, semantics| {
                        semantics.label.as_deref() == Some(label)
                    })?
                    .unwrap_or(false);
                    Ok::<_, js::Error>((!same).then(|| Some(label.to_owned())))
                })??
            } else {
                return Err(type_error(ctx, "expected an accessibility label string"));
            };
            let Some(label) = changed else { return Ok(()) };
            node::with_semantics_mut(host, ctx, node, |_, semantics| {
                semantics.label.clone_from(&label)
            })?;
            if !node::flags(host, ctx, node)?
                .is_some_and(|flags| flags.contains(NodeFlags::SEMANTICS_INITIALIZED))
            {
                let tag =
                    node::tag(host, ctx, node).ok_or_else(|| type_error(ctx, "invalid node"))?;
                semantics_from_node(host, ctx, node, id, tag)?;
                return Ok(());
            }
            Op::SetSemanticsLabel { id, label }
        }
        PropId::TestId => Op::SetTestId {
            id,
            value: kernel::optional_string(ctx, &value)?,
        },
        PropId::Role => {
            let role = kernel::optional_string(ctx, &value)?;
            let tag = node::tag(host, ctx, node).ok_or_else(|| type_error(ctx, "invalid node"))?;
            node::with_semantics_mut(host, ctx, node, |_, semantics| semantics.role = role)?;
            semantics_from_node(host, ctx, node, id, tag)?;
            return Ok(());
        }
        PropId::Focusable | PropId::Selectable => {
            let (enabled, notice) = if node::tag(host, ctx, node) == Some(Tag::Text) {
                let flag = if prop == PropId::Selectable {
                    NodeFlags::SELECTABLE
                } else {
                    NodeFlags::FOCUSABLE
                };
                let b = kernel::to_bool(ctx, &value)?;
                node::set_flag(host, ctx, node, flag, b)?;
                let enabled = node::flags(host, ctx, node)?.is_some_and(|flags| {
                    flags.intersects(NodeFlags::SELECTABLE | NodeFlags::FOCUSABLE)
                });
                (enabled, FocusNotice::Silent)
            } else if prop == PropId::Focusable {
                (kernel::to_bool(ctx, &value)?, FocusNotice::Dispatch)
            } else {
                return Ok(());
            };
            return dom::set_focusable(host, ctx, id, enabled, notice);
        }
        PropId::Axis => {
            use engine::motion::ScrollAxis;
            let axis = match kernel::optional_string(ctx, &value)?.as_deref() {
                None | Some("vertical") => ScrollAxis::Vertical,
                Some("horizontal") => ScrollAxis::Horizontal,
                Some("both") => ScrollAxis::Both,
                _ => return Err(type_error(ctx, "invalid scroll axis")),
            };
            if node::tag(host, ctx, node) != Some(Tag::Scroll) {
                return Err(type_error(ctx, "node is the wrong kind for this operation"));
            }
            Op::ScrollAxis { id, axis }
        }
        PropId::RepaintBoundary => {
            let enabled = kernel::to_bool(ctx, &value)?;
            Op::RepaintBoundary { id, enabled }
        }
        _ => return set_prop_value(host, ctx, node, id, prop, value),
    };
    host.enqueue(op);
    refresh_prop_paragraph(host, id, prop);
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
    let tree = host.inner().tree.borrow();
    let Ok(links) = tree.links(id) else { return };
    let mut cursor =
        if authored && node::lookup_tag(host, id) == Some(Tag::Text) && links.first.is_some() {
            Some(id)
        } else {
            links.parent
        };
    while let Some(from) = cursor {
        if node::lookup_tag(host, from) == Some(Tag::Text) {
            host.enqueue(Op::RefreshParagraphs { from });
            return;
        }
        cursor = tree.links(from).ok().and_then(|links| links.parent);
    }
}

pub(in crate::player::vm) fn set_prop<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    name: &str,
    value: Value<'js>,
) -> js::Result<()> {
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

pub(in crate::player::vm) fn callback<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    id: NodeId,
    name: &str,
) -> js::Result<Value<'js>> {
    let function = kernel::bound_fn(
        ctx,
        &[node::number(ctx, id), name.into_js(ctx)?],
        |ctx, _this, args, data| {
            let id = bindings::node_id(ctx, data, 0)?;
            let name = data
                .get(1)
                .and_then(|v| String::from_js(ctx, v.clone()).ok())
                .ok_or_else(|| type_error(ctx, "callback name missing"))?;
            let host = host_from_ctx(ctx)?;
            let node = node::lookup(&host, ctx, id)?;
            if node.is_null() {
                return ().into_js(ctx);
            }
            if let Some(callback) = node::get_handler(&host, ctx, &node, &name)? {
                let mut call_args = Args::new(ctx.clone(), args.len());
                call_args.push_args(args.iter().cloned())?;
                callback.call_arg(call_args)
            } else {
                ().into_js(ctx)
            }
        },
    )?;
    Ok(function.into_value())
}

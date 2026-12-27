//! Decode authored JSX props into tree operations.

mod media_input;
mod physics;
mod props;
mod style;

use std::ffi::CStr;
use std::sync::Arc;

use impasto::ui::tree::ops::{FocusNotice, Op};
use impasto::ui::tree::topology::Topology;
use impasto::ui::tree::{NodeId, NodeState, StateStyle};

use super::bindings;
use super::dom::node::{self, NodeFlags, Tag};
use super::js::{self, FromJs};
use super::*;

pub(in crate::session::player::vm) use self::media_input::{
    input_config, semantics_from_node, update_ime,
};
use self::props::set_prop_value;
use self::style::{STATE_FLAGS, apply_classes, merge_style_extras, patch};

macro_rules! define_props {
    ( $( $idx:literal => $variant:ident ($name:literal, $cstr:literal) ),+ $(,)? ) => {
        #[repr(i32)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(in crate::session::player::vm) enum PropId {
            $( $variant = $idx, )+
        }

        impl PropId {
            #[cfg(test)]
            pub(in crate::session::player::vm) const ALL_NAMES: &'static [&'static str] = &[
                $( $name, )+
            ];

            pub(in crate::session::player::vm) const ALL_CSTR: &'static [&'static CStr] = &[
                $( $cstr, )+
            ];

            pub(in crate::session::player::vm) fn parse(name: &str) -> Option<Self> {
                Some(match name {
                    $( $name => Self::$variant, )+
                    _ => return None,
                })
            }

            pub(in crate::session::player::vm) fn from_i32(raw: i32) -> Option<Self> {
                Some(match raw {
                    $( $idx => Self::$variant, )+
                    _ => return None,
                })
            }

            pub(super) const fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $name, )+
                }
            }
        }
    };
}

define_props! {
    0 => Class("class", c"class"),
    1 => ClassList("classList", c"classList"),
    2 => Style("style", c"style"),
    3 => State("state", c"state"),
    4 => Focusable("focusable", c"focusable"),
    5 => Selectable("selectable", c"selectable"),
    6 => Role("role", c"role"),
    7 => AccessibilityLabel("accessibilityLabel", c"accessibilityLabel"),
    8 => AccessibilityHint("accessibilityHint", c"accessibilityHint"),
    9 => AccessibilityValue("accessibilityValue", c"accessibilityValue"),
    10 => TestId("testID", c"testID"),
    11 => Children("children", c"children"),
    12 => PointerEvents("pointerEvents", c"pointerEvents"),
    13 => ObjectFit("objectFit", c"objectFit"),
    14 => TintColor("tintColor", c"tintColor"),
    15 => Value("value", c"value"),
    16 => Group("group", c"group"),
    17 => Axis("axis", c"axis"),
    18 => RepaintBoundary("repaintBoundary", c"repaintBoundary"),
    19 => Recognizers("recognizers", c"recognizers"),
    20 => HitSlop("hitSlop", c"hitSlop"),
    21 => DragClaim("dragClaim", c"dragClaim"),
    22 => LayoutInset("layoutInset", c"layoutInset"),
    23 => FocusGroup("focusGroup", c"focusGroup"),
    24 => AccessibilityElementsHidden("accessibilityElementsHidden", c"accessibilityElementsHidden"),
    25 => ReadOnly("readOnly", c"readOnly"),
    26 => Secure("secure", c"secure"),
    27 => Autofill("autofill", c"autofill"),
    28 => Multiline("multiline", c"multiline"),
    29 => ReturnKeyType("returnKeyType", c"returnKeyType"),
    30 => KeyboardType("keyboardType", c"keyboardType"),
    31 => Placeholder("placeholder", c"placeholder"),
    32 => Ref("ref", c"ref"),
    33 => ScrollController("scrollController", c"scrollController"),
    34 => OnLayout("onLayout", c"onLayout"),
    35 => Source("source", c"source"),
    36 => Kind("kind", c"kind"),
    37 => ClipPath("clipPath", c"clipPath"),
    38 => Shader("shader", c"shader"),
    39 => Uniforms("uniforms", c"uniforms"),
    40 => Textures("textures", c"textures"),
    41 => Draw("draw", c"draw"),
    42 => DeferWhenOffscreen("deferWhenOffscreen", c"deferWhenOffscreen"),
    43 => Anchor("anchor", c"anchor"),
    44 => Placement("placement", c"placement"),
    45 => InlineAlign("inlineAlign", c"inlineAlign"),
    46 => InlineAlt("inlineAlt", c"inlineAlt"),
    47 => SelectionArea("selectionArea", c"selectionArea"),
    48 => HoverStyle("hoverStyle", c"hoverStyle"),
    49 => ActiveStyle("activeStyle", c"activeStyle"),
    50 => FocusStyle("focusStyle", c"focusStyle"),
    51 => FocusVisibleStyle("focusVisibleStyle", c"focusVisibleStyle"),
    52 => DisabledStyle("disabledStyle", c"disabledStyle"),
    53 => SelectedStyle("selectedStyle", c"selectedStyle"),
    54 => CheckedStyle("checkedStyle", c"checkedStyle"),
    55 => OnChange("onChange", c"onChange"),
    56 => OnSelectionChange("onSelectionChange", c"onSelectionChange"),
    57 => OnSubmit("onSubmit", c"onSubmit"),
    58 => OnImeAction("onImeAction", c"onImeAction"),
    59 => OnLoad("onLoad", c"onLoad"),
    60 => OnError("onError", c"onError"),
    61 => OnImageLoad("onImageLoad", c"onImageLoad"),
    62 => OnImageError("onImageError", c"onImageError"),
    63 => OnPressOutside("onPressOutside", c"onPressOutside"),
    64 => OnCancel("onCancel", c"onCancel"),
    65 => Physics("physics", c"physics"),
    66 => OnScrollPhaseChange("onScrollPhaseChange", c"onScrollPhaseChange"),
    67 => OnSizeChange("onSizeChange", c"onSizeChange"),
}

pub(in crate::session::player::vm) fn set_prop_id<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    prop: PropId,
    value: Value<'js>,
) -> js::Result<()> {
    let add_flags = if prop == PropId::TestId {
        NodeFlags::TEST_ID_WRITTEN
    } else {
        NodeFlags::empty()
    };
    let resolved = node::resolve_live_node(host, ctx, node, add_flags)?;
    let id = resolved.id;
    let tag = resolved.tag;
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
            let _ = node::write_style_slot(ctx, &resolved.handle, &value)?;
            let mut patch = patch(host, ctx, &value)?;
            // Re-read flags after `patch(...)` because a style getter may re-entrantly set
            // `pointerEvents` / `objectFit` / `tintColor` (`HAS_STYLE_EXTRAS`).
            if node::flags_handle(ctx, &resolved.handle)?.contains(NodeFlags::HAS_STYLE_EXTRAS) {
                let mut output = patch.unwrap_or_default();
                merge_style_extras(host, ctx, node, &mut output)?;
                patch = Some(output);
            }
            Op::SetInlineStyle { id, patch }
        }
        PropId::Class => {
            let flags = node::write_class_slot(ctx, &resolved.handle, &value)?;
            if flags.contains(NodeFlags::HAS_CLASS_LIST) {
                apply_classes(host, ctx, node, id)?;
                refresh_prop_paragraph(host, id, tag, prop);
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
            if !resolved.flags.contains(NodeFlags::SEMANTICS_INITIALIZED) {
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
            node::with_semantics_mut(host, ctx, node, |_, semantics| semantics.role = role)?;
            semantics_from_node(host, ctx, node, id, tag)?;
            return Ok(());
        }
        PropId::Focusable | PropId::Selectable => {
            let (enabled, notice) = if tag == Tag::Text {
                let flag = if prop == PropId::Selectable {
                    NodeFlags::SELECTABLE
                } else {
                    NodeFlags::FOCUSABLE
                };
                let b = kernel::to_bool(ctx, &value)?;
                let flags = node::set_flag_handle(ctx, &resolved.handle, flag, b)?;
                let enabled = flags.intersects(NodeFlags::SELECTABLE | NodeFlags::FOCUSABLE);
                (enabled, FocusNotice::Silent)
            } else if prop == PropId::Focusable {
                (kernel::to_bool(ctx, &value)?, FocusNotice::Dispatch)
            } else {
                return Ok(());
            };
            return dom::set_focusable(host, ctx, id, enabled, notice);
        }
        PropId::Axis => {
            use impasto::ui::motion::ScrollAxis;
            let axis = match kernel::optional_string(ctx, &value)?.as_deref() {
                None | Some("vertical") => ScrollAxis::Vertical,
                Some("horizontal") => ScrollAxis::Horizontal,
                Some("both") => ScrollAxis::Both,
                _ => return Err(type_error(ctx, "invalid scroll axis")),
            };
            if tag != Tag::Scroll {
                return Err(type_error(ctx, "node is the wrong kind for this operation"));
            }
            Op::ScrollAxis { id, axis }
        }
        PropId::RepaintBoundary => {
            let enabled = kernel::to_bool(ctx, &value)?;
            Op::RepaintBoundary { id, enabled }
        }
        _ => return set_prop_value(host, ctx, node, id, tag, prop, value),
    };
    host.enqueue(op);
    refresh_prop_paragraph(host, id, tag, prop);
    Ok(())
}

fn refresh_prop_paragraph(host: &Host, id: NodeId, tag: Tag, prop: PropId) {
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
    let mut cursor = if authored && tag == Tag::Text && links.first.is_some() {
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

pub(in crate::session::player::vm) fn set_prop<'js>(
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

pub(in crate::session::player::vm) fn callback<'js>(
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

//! Per-property value decoding into [`impasto::ui::tree::ops::Op`] commands.

use std::sync::Arc;

use impasto::ui::tree::ops::{InputPresentation, Op};
use impasto::ui::tree::platform_view::PlatformViewSpec;
use impasto::ui::tree::{NodeId, ObservationMask};

use super::super::bindings::dispatch;
use super::super::dom::node::{self, NodeFlags, Tag};
use super::super::js::{self, Coerced, FromJs};
use super::super::*;
use super::media_input::{image, semantics_from_node};
use super::physics::parse_scroll_physics;
use super::style::{apply_classes, apply_inline_style};
use super::{PropId, callback, refresh_prop_paragraph};

pub(super) fn set_prop_value<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: NodeId,
    tag: Tag,
    prop_id: PropId,
    value: Value<'js>,
) -> js::Result<()> {
    let invalid = |e: impasto::ui::Error| type_error(ctx, &e.to_string());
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
            node::swap_class_list(host, ctx, node, &value)?;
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
            use impasto::ui::tree::InsetMode;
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
                return Err(invalid(impasto::ui::Error::BadNumber));
            }
            host.enqueue(Op::SetLayoutInset { id, edges, mode });
        }
        PropId::FocusGroup => {
            use impasto::ui::tree::FocusOrientation;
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
            dom::set_node_text(host, ctx, id, Arc::from(text))?;
        }
        PropId::Source | PropId::OnLoad | PropId::OnError if tag == Tag::Image => {
            if prop_id == PropId::Source {
                node::set_rare_prop(host, ctx, node, "source", value)?;
            } else {
                node::set_handler(host, ctx, node, prop_id.as_str(), &value)?;
            }
            image(host, ctx, node, id)?;
        }
        PropId::Source | PropId::OnLoad => {}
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
                node::set_handler(host, ctx, node, prop_id.as_str(), &value)?;
            }
            let controller = node::take_canvas(host, ctx, node)?;
            if let Some(controller) = Option::<Object>::from_js(ctx, controller)? {
                controller
                    .get::<_, Function>("release")?
                    .call::<_, ()>((This(controller),))?;
            }
            if node::has_handler(host, ctx, node, "draw") {
                let draw = callback(host, ctx, id, "draw")?;
                let error = if node::has_handler(host, ctx, node, "onError") {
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
                node::set_canvas(host, ctx, node, &controller)?;
            }
        }
        PropId::OnError | PropId::Draw | PropId::DeferWhenOffscreen => {
            if matches!(prop_id, PropId::OnError | PropId::Draw) {
                node::set_handler(host, ctx, node, prop_id.as_str(), &value)?;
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
        PropId::Controller => drivers::bind_node(host, ctx, &value, id)?,
        PropId::FocusScope => {
            let enabled = kernel::to_bool(ctx, &value)?;
            let gestures = dom::set_focus_scope(host, id, enabled);
            if !gestures.is_empty() {
                dom::finish_gestures(host, ctx, gestures)?;
            }
        }
        PropId::TabOrder => {
            let order = if value.is_null() || value.is_undefined() {
                None
            } else {
                let raw = kernel::to_number(ctx, &value)?;
                if !raw.is_finite()
                    || raw.fract() != 0.0
                    || raw < f64::from(i32::MIN)
                    || raw > f64::from(i32::MAX)
                {
                    return Err(type_error(ctx, "tabOrder must be a 32-bit integer"));
                }
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "validated exact integer within i32 bounds"
                )]
                Some(raw as i32)
            };
            node::with_semantics_mut(host, ctx, node, |_, s| s.order = order)?;
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::Ref => {
            dom::set_ref(host, ctx, value, node.clone())?;
        }
        PropId::OnLayout | PropId::OnSizeChange => {
            node::set_handler(host, ctx, node, prop_id.as_str(), &value)?;
            sync_rect_observation(host, ctx, node, id);
        }
        PropId::OnChange | PropId::OnSelectionChange if tag == Tag::Input => {
            let previously_active = node::has_handler(host, ctx, node, "onChange")
                || node::has_handler(host, ctx, node, "onSelectionChange");
            node::set_handler(host, ctx, node, prop_id.as_str(), &value)?;
            if !previously_active && value.is_function() {
                host.enqueue(Op::InitInputWatch { id });
            }
        }
        PropId::OnSubmit | PropId::OnImeAction if tag == Tag::Input => {
            node::set_handler(host, ctx, node, prop_id.as_str(), &value)?;
        }
        PropId::OnChange | PropId::OnSelectionChange | PropId::OnSubmit => {
            node::set_handler(host, ctx, node, prop_id.as_str(), &value)?;
        }
        PropId::OnImeAction => bindings::set_route(
            host,
            ctx,
            node,
            id,
            bindings::EventRoute::bubble(impasto::ui::input::EventKind::ImeAction),
            &value,
        )?,
        PropId::OnScrollPhaseChange => bindings::set_route(
            host,
            ctx,
            node,
            id,
            bindings::EventRoute::bubble(impasto::ui::input::EventKind::ScrollPhase),
            &value,
        )?,
        PropId::OnPressOutside | PropId::OnCancel => {
            node::set_handler(host, ctx, node, prop_id.as_str(), &value)?;
        }
        PropId::AccessibilityElementsHidden => {
            let hidden = Option::<bool>::from_js(ctx, value)?.unwrap_or(false);
            host.enqueue(Op::SetSemanticsHidden { id, hidden });
        }
        PropId::AccessibilityHint => {
            let hint = Option::<String>::from_js(ctx, value)?;
            node::with_semantics_mut(host, ctx, node, |_, s| s.hint = hint)?;
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::AccessibilityValue => {
            let val = Option::<String>::from_js(ctx, value)?;
            node::with_semantics_mut(host, ctx, node, |_, s| s.value = val)?;
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::Autofill => {
            let autofill = Option::<String>::from_js(ctx, value)?;
            node::with_semantics_mut(host, ctx, node, |_, s| s.autofill = autofill)?;
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::ReadOnly => {
            let ro = Option::<bool>::from_js(ctx, value)?;
            node::with_semantics_mut(host, ctx, node, |_, s| s.read_only = ro)?;
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::Secure => {
            let sec = Option::<bool>::from_js(ctx, value)?;
            node::with_semantics_mut(host, ctx, node, |_, s| s.secure = sec)?;
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::Multiline => {
            let multi = Option::<bool>::from_js(ctx, value)?.unwrap_or(false);
            node::with_semantics_mut(host, ctx, node, |f, _| f.set(NodeFlags::MULTILINE, multi))?;
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::ReturnKeyType => {
            let rkt = Option::<String>::from_js(ctx, value)?;
            node::with_semantics_mut(host, ctx, node, |_, s| s.return_key_type = rkt)?;
            semantics_from_node(host, ctx, node, id, tag)?;
        }
        PropId::KeyboardType => {
            let kt = Option::<String>::from_js(ctx, value)?;
            node::with_semantics_mut(host, ctx, node, |_, s| s.keyboard_type = kt)?;
        }
        PropId::Placeholder => {
            let placeholder = Option::<String>::from_js(ctx, value)?;
            node::with_semantics_mut(host, ctx, node, |_, s| s.placeholder = placeholder)?;
        }
        PropId::InlineAlign | PropId::InlineAlt => {
            node::set_rare_prop(host, ctx, node, prop_id.as_str(), value)?;
            if let Some(parent) = node::parent(host, id)
                && node::lookup_tag(host, parent) == Some(Tag::Text)
            {
                node::queue_inline_object(host, ctx, id)?;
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
        let (placeholder, secure) = node::with_semantics(host, ctx, node, |_, s| {
            (
                Arc::from(s.placeholder.as_deref().unwrap_or_default()),
                s.secure.unwrap_or(false),
            )
        })?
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
    refresh_prop_paragraph(host, id, tag, prop_id);
    Ok(())
}

fn sync_rect_observation(host: &Host, ctx: &Ctx<'_>, node: &Value<'_>, id: NodeId) {
    let mut mask = ObservationMask::empty();
    if node::has_handler(host, ctx, node, "onLayout") {
        mask |= ObservationMask::FULL_LAYOUT;
    }
    if node::has_handler(host, ctx, node, "onSizeChange") {
        mask |= ObservationMask::LAYOUT_SIZE;
    }
    host.enqueue(Op::ObserveRect { id, mask });
}

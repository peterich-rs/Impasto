//! Decode authored JSX props into tree operations.

use rquickjs::{Coerced, FromJs, function::This};
use style::{Style, StylePatch, StyleValue};

use super::bindings::{apply, dispatch};
use super::dom::node::{self, Tag};
use super::*;
use crate::js::player::mutation::Mutation;
use crate::tree::{NodeId, NodeState, StateStyle};

pub(super) fn patch<'js>(
    ctx: &Ctx<'js>,
    value: Value<'js>,
) -> rquickjs::Result<Option<StylePatch>> {
    fn read<'js>(
        ctx: &Ctx<'js>,
        value: Value<'js>,
        output: &mut StylePatch,
        style: &mut Style,
        depth: usize,
        budget: &mut usize,
    ) -> rquickjs::Result<()> {
        if depth > 64 || *budget == 0 {
            return Err(rquickjs::Exception::throw_range(
                ctx,
                "style exceeds renderer limits",
            ));
        }
        *budget -= 1;
        if let Some(array) = value.as_array() {
            let len = array_len(ctx, array, *budget, "style exceeds renderer limits")?;
            for index in 0..len {
                read(ctx, array.get(index)?, output, style, depth + 1, budget)?;
            }
        } else if let Some(object) = value.as_object() {
            for prop in object.props::<String, Value>() {
                let (key, value) = prop?;
                let string = value.as_string().map(|v| v.to_string()).transpose()?;
                let value = if let Some(s) = &string {
                    StyleValue::Str(s)
                } else if value.is_number() {
                    StyleValue::Number(f32::from_js(ctx, value)?)
                } else if let Some(b) = value.as_bool() {
                    StyleValue::Bool(b)
                } else if value.is_undefined() || value.is_null() {
                    StyleValue::Null
                } else {
                    return Err(type_error(
                        ctx,
                        &format!("unsupported style value for {key}"),
                    ));
                };
                output
                    .set(style, &key, value)
                    .map_err(|e| type_error(ctx, &format!("{key}: {e}")))?;
            }
        } else if !value.is_undefined() && !value.is_null() && value.as_bool() != Some(false) {
            return Err(type_error(ctx, "expected a style object or array"));
        }
        Ok(())
    }
    if value.is_null() || value.is_undefined() {
        return Ok(None);
    }
    let mut output = StylePatch::default();
    read(
        ctx,
        value,
        &mut output,
        &mut Style::default(),
        0,
        &mut 65_536,
    )?;
    Ok(Some(output))
}

pub(super) fn set_prop<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    name: &str,
    value: Value<'js>,
) -> rquickjs::Result<()> {
    let id = node::id(host, ctx, node)?;
    let tag = node::tag(host, node).ok_or_else(|| type_error(ctx, "invalid node"))?;
    let state = node::state(host, ctx, node)?;
    let props: Object = state.get("props")?;
    props.set(name, value.clone())?;
    let tree = &host.inner().tree;
    let invalid = |e: crate::Error| type_error(ctx, &e.to_string());
    let native = |key| dispatch(host, ctx, key, &[node::number(ctx, id), value.clone()]).map(drop);
    if let Some(state) = match name {
        "hoverStyle" => Some(StateStyle::Hover),
        "activeStyle" => Some(StateStyle::Active),
        "focusStyle" => Some(StateStyle::Focus),
        "focusVisibleStyle" => Some(StateStyle::FocusVisible),
        "disabledStyle" => Some(StateStyle::Disabled),
        "selectedStyle" => Some(StateStyle::Selected),
        "checkedStyle" => Some(StateStyle::Checked),
        _ => None,
    } {
        let patch = patch(ctx, value)?;
        return tree
            .borrow_mut()
            .set_state_style(id, state, patch)
            .map_err(invalid);
    }
    match name {
        attribute if let Some(name) = attribute.strip_prefix("data-") => {
            let enabled =
                !value.is_undefined() && !value.is_null() && value.as_bool() != Some(false);
            tree.borrow_mut()
                .set_style_data(id, name, enabled)
                .map_err(invalid)?;
        }
        "style" | "pointerEvents" | "objectFit" | "tintColor" => {
            let extra = Object::new(ctx.clone())?;
            for property in ["pointerEvents", "objectFit", "tintColor"] {
                let value: Value = props.get(property)?;
                if !value.is_undefined() {
                    extra.set(property, value)?;
                }
            }
            let input = vec![props.get::<_, Value>("style")?, extra.into_value()].into_js(ctx)?;
            let patch = patch(ctx, input)?;
            tree.borrow_mut()
                .set_inline_style(id, patch)
                .map_err(invalid)?;
        }
        "class" | "classList" => {
            let mut class = props.get::<_, Option<String>>("class")?.unwrap_or_default();
            if let Some(flags) = props.get::<_, Option<Object>>("classList")? {
                for entry in flags.props::<String, Coerced<bool>>() {
                    let (name, enabled) = entry?;
                    if enabled.0 {
                        class.push(' ');
                        class.push_str(&name);
                    }
                }
            }
            tree.borrow_mut()
                .set_class_str(id, &class)
                .map_err(invalid)?;
        }
        "state" => {
            let object = value.into_object();
            let mut flags = NodeState::empty();
            for (name, flag) in [
                ("disabled", NodeState::DISABLED),
                ("selected", NodeState::SELECTED),
                ("checked", NodeState::CHECKED),
                ("expanded", NodeState::EXPANDED),
                ("invalid", NodeState::INVALID),
                ("indeterminate", NodeState::INDETERMINATE),
                ("pressed", NodeState::ARIA_PRESSED),
                ("busy", NodeState::BUSY),
            ] {
                if let Some(object) = &object {
                    flags.set(flag, object.get::<_, Option<bool>>(name)?.unwrap_or(false));
                }
            }
            tree.borrow_mut()
                .set_node_state(id, flags)
                .map_err(invalid)?;
        }
        "group" => {
            let group = match value.as_bool() {
                Some(true) => Some(Arc::from("")),
                Some(false) => None,
                None => Option::<String>::from_js(ctx, value)?.map(Arc::from),
            };
            tree.borrow_mut().set_group(id, group).map_err(invalid)?;
        }
        "axis" => {
            use crate::motion::ScrollAxis;
            let axis = match Option::<String>::from_js(ctx, value)?.as_deref() {
                None | Some("vertical") => ScrollAxis::Vertical,
                Some("horizontal") => ScrollAxis::Horizontal,
                Some("both") => ScrollAxis::Both,
                _ => return Err(type_error(ctx, "invalid scroll axis")),
            };
            apply(host, ctx, Mutation::ScrollAxis { id, axis })?;
        }
        "focusable" | "selectable" if tag == Tag::Text => {
            let selectable = props.get::<_, Coerced<bool>>("selectable")?.0;
            let focusable = props.get::<_, Coerced<bool>>("focusable")?.0;
            tree.borrow_mut()
                .set_focusable(id, selectable || focusable)
                .map_err(invalid)?;
        }
        "focusable" => native("setFocusable")?,
        "repaintBoundary" => native("setRepaintBoundary")?,
        "recognizers" if value.is_undefined() || value.is_null() => {
            tree.borrow_mut()
                .set_recognizers(id, Default::default())
                .map_err(invalid)?;
        }
        "recognizers" => native("setRecognizers")?,
        "hitSlop" => native("setHitSlop")?,
        "dragClaim" => native("setDragClaim")?,
        "layoutInset" => {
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
            tree.borrow_mut()
                .set_layout_inset(id, edges, mode)
                .map_err(invalid)?;
        }
        "focusGroup" => {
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
            tree.borrow_mut()
                .set_focus_group(id, config)
                .map_err(invalid)?;
        }
        "value" if tag == Tag::Input => {
            let text = Option::<String>::from_js(ctx, value)?.unwrap_or_default();
            let previous = tree.borrow().editor_text(id);
            if previous.as_deref() != Some(&text) {
                let initialized = state
                    .get::<_, Option<bool>>("inputValueSet")?
                    .unwrap_or(false);
                let edit = if initialized {
                    crate::text::Edit::Replace {
                        text,
                        record_undo: false,
                    }
                } else {
                    crate::text::Edit::Load(text)
                };
                let edited = tree.borrow_mut().text_edit(id, edit).map_err(invalid)?;
                state.set("inputLastText", edited.text)?;
                state.set("inputValueSet", true)?;
            }
        }
        "value" => {
            let text = if value.is_null() || value.is_undefined() {
                String::new()
            } else {
                Coerced::<String>::from_js(ctx, value)?.0
            };
            apply(host, ctx, Mutation::SetText { id, text })?;
        }
        "source" | "onLoad" | "onError" | "onImageLoad" | "onImageError" if tag == Tag::Image => {
            image(host, ctx, id, &props)?
        }
        "kind" | "clipPath" if tag == Tag::PlatformView => {
            let kind: Option<String> = props.get("kind")?;
            let clip: Option<String> = props.get("clipPath")?;
            tree.borrow_mut()
                .set_platform_view_with_path(
                    id,
                    kind.as_deref().unwrap_or_default(),
                    clip.as_deref(),
                )
                .map_err(invalid)?;
        }
        "shader" | "uniforms" | "textures" if tag == Tag::ShaderEffect => {
            let shader: Value = props.get("shader")?;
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
                    props.get("uniforms")?,
                    props.get("textures")?,
                ],
            )?;
        }
        "draw" | "onError" | "deferWhenOffscreen" if tag == Tag::Canvas => {
            if let Some(controller) = state.get::<_, Option<Object>>("canvas")? {
                controller
                    .get::<_, Function>("release")?
                    .call::<_, ()>((This(controller),))?;
                state.remove("canvas")?;
            }
            let draw: Value = props.get("draw")?;
            if draw.is_function() {
                let draw = callback(host, ctx, id, "draw")?;
                let error = if props.get::<_, Value>("onError")?.is_function() {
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
                        props.get("deferWhenOffscreen")?,
                    ],
                )?;
                state.set("canvas", controller)?;
            }
        }
        "anchor" | "placement" if tag == Tag::Overlay => {
            let anchor: Value = props.get("anchor")?;
            let spec = if anchor.is_undefined() || anchor.is_null() {
                Value::new_null(ctx.clone())
            } else {
                let spec = Object::new(ctx.clone())?;
                spec.set("anchor", node::number(ctx, node::id(host, ctx, &anchor)?))?;
                spec.set("placement", props.get::<_, Value>("placement")?)?;
                spec.into_value()
            };
            dispatch(host, ctx, "setAnchor", &[node::number(ctx, id), spec])?;
        }
        "scrollController" => drivers::bind_node(host, ctx, &value, id)?,
        "ref" => {
            dom::set_ref(ctx, value, node.clone())?;
        }
        "onLayout" => {
            if value.is_function() {
                let listener = Persistent::save(ctx, callback(host, ctx, id, name)?);
                tree.borrow_mut().observe_rect(id).map_err(invalid)?;
                host.refs.borrow_mut().node_layout.insert(id, listener);
            } else {
                tree.borrow_mut().unobserve_rect(id);
                host.refs.borrow_mut().node_layout.remove(&id);
            }
        }
        "onChange" | "onSelectionChange" if tag == Tag::Input => {
            let active = props.get::<_, Value>("onChange")?.is_function()
                || props.get::<_, Value>("onSelectionChange")?.is_function();
            let had_update = host
                .refs
                .borrow()
                .callbacks
                .contains_key(&(id.to_raw(), bindings::INPUT_UPDATE));
            let handler = if active && !had_update {
                let text = tree.borrow().editor_text(id).unwrap_or_default();
                state.set("inputLastText", text)?;
                callback(host, ctx, id, "inputUpdate")?
            } else if !active {
                Value::new_undefined(ctx.clone())
            } else {
                return Ok(());
            };
            dispatch(host, ctx, "inputUpdate", &[node::number(ctx, id), handler])?;
        }
        "onSubmit" | "onImeAction" if tag == Tag::Input => {
            let active = props.get::<_, Value>("onSubmit")?.is_function()
                || props.get::<_, Value>("onImeAction")?.is_function();
            let handler = if active {
                callback(host, ctx, id, "inputAction")?
            } else {
                Value::new_undefined(ctx.clone())
            };
            dispatch(host, ctx, "onImeAction", &[node::number(ctx, id), handler])?;
        }
        handler
            if handler != "inputUpdate"
                && bindings::GESTURES
                    .iter()
                    .any(|(event, _)| *event == handler) =>
        {
            let callback = if value.is_function() {
                callback(host, ctx, id, handler)?
            } else {
                value
            };
            dispatch(host, ctx, handler, &[node::number(ctx, id), callback])?;
        }
        "testID" => tree
            .borrow_mut()
            .set_test_id(id, Option::<String>::from_js(ctx, value)?)
            .map_err(invalid)?,
        "accessibilityElementsHidden" => {
            let hidden = Option::<bool>::from_js(ctx, value)?.unwrap_or(false);
            tree.borrow_mut()
                .set_semantics_hidden(id, hidden)
                .map_err(invalid)?;
        }
        "role" | "accessibilityLabel" | "accessibilityHint" | "accessibilityValue" | "readOnly"
        | "secure" | "autofill" | "multiline" | "returnKeyType" => {
            semantics(host, ctx, id, tag, &props)?;
        }
        _ => {}
    }
    if tag == Tag::Input && matches!(name, "placeholder" | "secure") {
        let placeholder: Arc<str> = props
            .get::<_, Option<String>>("placeholder")?
            .unwrap_or_default()
            .into();
        let secure = props.get::<_, Option<bool>>("secure")?.unwrap_or(false);
        tree.borrow_mut()
            .set_input_presentation(id, placeholder, secure)
            .map_err(invalid)?;
    }
    if tag == Tag::Input
        && matches!(
            name,
            "readOnly" | "multiline" | "secure" | "keyboardType" | "returnKeyType"
        )
        && tree.borrow().focused() == Some(id)
    {
        update_ime(host, ctx)?;
    }
    if matches!(
        name,
        "style" | "class" | "classList" | "state" | "value" | "inlineAlign" | "inlineAlt"
    ) {
        let parent = {
            let tree = tree.borrow();
            if tag == Tag::Text
                && matches!(name, "style" | "class" | "classList" | "state")
                && tree.first_child(id).ok().flatten().is_some()
            {
                Some(id)
            } else {
                tree.parent(id).ok().flatten()
            }
        };
        node::refresh_ancestor_paragraphs(host, ctx, parent)?;
    }
    Ok(())
}

pub(in crate::js::player::vm) fn callback<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    id: NodeId,
    name: &str,
) -> rquickjs::Result<Value<'js>> {
    let name = name.to_owned();
    let callback = dom::bound(
        host,
        ctx,
        node::weak(host, ctx, id)?,
        move |ctx, This(weak), args| {
            let weak = Object::from_js(&ctx, weak)?;
            let node: Value = weak.get::<_, Function>("deref")?.call((This(weak),))?;
            if node.is_undefined() {
                return ().into_js(&ctx);
            }
            let host = host_from_ctx(&ctx)?;
            let state = node::state(&host, &ctx, &node)?;
            let props: Object = state.get("props")?;
            let key = match name.as_str() {
                "imageStatus" => {
                    let failed = args
                        .0
                        .first()
                        .and_then(Value::as_object)
                        .map(|event| event.contains_key("code"))
                        .transpose()?
                        .unwrap_or(false);
                    let (normal, alias) = if failed {
                        ("onError", "onImageError")
                    } else {
                        ("onLoad", "onImageLoad")
                    };
                    if props.get::<_, Value>(normal)?.is_function() {
                        normal
                    } else {
                        alias
                    }
                }
                "inputAction" => {
                    let action = args
                        .0
                        .first()
                        .cloned()
                        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                    if let Some(handler) = props.get::<_, Option<Function>>("onImeAction")?
                        && handler.call::<_, Value>((action.clone(),))?.as_bool() == Some(true)
                    {
                        return true.into_js(&ctx);
                    }
                    if let Some(handler) = props.get::<_, Option<Function>>("onSubmit")?
                        && action.as_string().is_some_and(|name| {
                            name.to_string().is_ok_and(|name| {
                                matches!(name.as_str(), "done" | "go" | "search" | "send")
                            })
                        })
                    {
                        handler.call::<_, ()>(())?;
                        return true.into_js(&ctx);
                    }
                    return false.into_js(&ctx);
                }
                "inputUpdate" => {
                    let id = node::id(&host, &ctx, &node)?;
                    let snapshot = host.inner().tree.borrow().editor_snapshot(id);
                    if let Some((_, snapshot)) = snapshot {
                        let previous: Option<String> = state.get("inputLastText")?;
                        if previous.as_deref() != Some(snapshot.text.as_str()) {
                            state.set("inputLastText", snapshot.text.as_str())?;
                            if let Some(change) = props.get::<_, Option<Function>>("onChange")? {
                                change.call::<_, ()>((snapshot.text,))?;
                            }
                        }
                        if let Some(change) =
                            props.get::<_, Option<Function>>("onSelectionChange")?
                        {
                            change.call::<_, ()>((
                                snapshot.selection.base,
                                snapshot.selection.extent,
                            ))?;
                        }
                    }
                    return ().into_js(&ctx);
                }
                key => key,
            };
            if let Some(callback) = props.get::<_, Option<Function>>(key)? {
                callback.call((args,))
            } else {
                ().into_js(&ctx)
            }
        },
    )?;
    Ok(callback.into_value())
}

fn image<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    id: NodeId,
    props: &Object<'js>,
) -> rquickjs::Result<()> {
    let source: Value = props.get("source")?;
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
    apply(
        host,
        ctx,
        Mutation::SetImage {
            id,
            source: source.clone(),
            intrinsic,
            required: None,
        },
    )?;
    let listen = !source.is_empty()
        && ["onLoad", "onError", "onImageLoad", "onImageError"]
            .into_iter()
            .try_fold(false, |yes, key| {
                props.get::<_, Value>(key).map(|v| yes || v.is_function())
            })?;
    if listen {
        dispatch(
            host,
            ctx,
            "observeImage",
            &[
                node::number(ctx, id),
                source.into_js(ctx)?,
                callback(host, ctx, id, "imageStatus")?,
            ],
        )?;
    } else {
        host.refs.borrow_mut().images.remove(&id);
    }
    Ok(())
}

pub(super) fn semantics<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    id: NodeId,
    tag: Tag,
    props: &Object<'js>,
) -> rquickjs::Result<()> {
    use crate::semantics::{SemanticsHint, SemanticsRole};
    let role = match props.get::<_, Option<String>>("role")?.as_deref() {
        Some("button") => Some(SemanticsRole::Button),
        Some("image") => Some(SemanticsRole::Image),
        Some("checkbox") => Some(SemanticsRole::CheckBox),
        Some("tab") => Some(SemanticsRole::Tab),
        Some("tablist") => Some(SemanticsRole::TabList),
        Some("tabpanel") => Some(SemanticsRole::TabPanel),
        _ if tag == Tag::Input => Some(
            if props.get::<_, Option<bool>>("multiline")?.unwrap_or(false) {
                SemanticsRole::TextArea
            } else if props.get::<_, Option<String>>("returnKeyType")?.as_deref() == Some("search")
            {
                SemanticsRole::SearchField
            } else {
                SemanticsRole::TextField
            },
        ),
        _ => None,
    };
    let read_only = props.get::<_, Option<bool>>("readOnly")?;
    let autofill = match props.get::<_, Option<String>>("autofill")?.as_deref() {
        Some("username") => Some("username"),
        Some("password") => Some("password"),
        Some("newUsername") => Some("newUsername"),
        Some("newPassword") => Some("newPassword"),
        Some("email" | "emailAddress") => Some("emailAddress"),
        _ => None,
    };
    let autofill = autofill.map(|hint| crate::semantics::AutofillField {
        hint,
        value: host
            .inner()
            .tree
            .borrow()
            .editor_text(id)
            .unwrap_or_default(),
    });
    let hint = SemanticsHint {
        role,
        label: props.get("accessibilityLabel")?,
        value: props.get("accessibilityValue")?,
        description: props.get("accessibilityHint")?,
        read_only,
        editable: (tag == Tag::Input).then_some(!read_only.unwrap_or(false)),
        password: props.get::<_, Option<bool>>("secure")?.unwrap_or(false),
        autofill,
        ..SemanticsHint::default()
    };
    host.inner()
        .tree
        .borrow_mut()
        .set_semantics(id, hint)
        .map_err(|e| type_error(ctx, &e.to_string()))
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
    let props: Object = node::state(host, ctx, &node)?.get("props")?;
    let keyboard = match props.get::<_, Option<String>>("keyboardType")?.as_deref() {
        Some("number" | "numeric") => KeyboardType::Number,
        Some("decimal") => KeyboardType::Decimal,
        Some("phone" | "phone-pad") => KeyboardType::Phone,
        Some("email" | "email-address") => KeyboardType::Email,
        Some("url") => KeyboardType::Url,
        Some("password") => KeyboardType::Password,
        _ => KeyboardType::Text,
    };
    let mut options = ImeOptions::for_keyboard(keyboard);
    options.multiline = props.get::<_, Option<bool>>("multiline")?.unwrap_or(false);
    options.secure = props
        .get::<_, Option<bool>>("secure")?
        .unwrap_or(options.secure);
    options.autocorrect &= !options.secure;
    options.spellcheck &= !options.secure;
    let action = match props.get::<_, Option<String>>("returnKeyType")?.as_deref() {
        Some("go") => TextInputAction::Go,
        Some("next") => TextInputAction::Next,
        Some("previous") => TextInputAction::Previous,
        Some("search") => TextInputAction::Search,
        Some("send") => TextInputAction::Send,
        Some("newline") => TextInputAction::Newline,
        _ if options.multiline => TextInputAction::Newline,
        _ => TextInputAction::Done,
    };
    let read_only = props.get::<_, Option<bool>>("readOnly")?.unwrap_or(false);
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
    let props: Object = node::state(host, ctx, &val)?.get("props")?;
    Ok(Some((
        props.get::<_, Option<bool>>("readOnly")?.unwrap_or(false),
        props.get::<_, Option<bool>>("multiline")?.unwrap_or(false),
    )))
}

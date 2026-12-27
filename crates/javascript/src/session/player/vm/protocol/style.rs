//! Style declaration, patch, class-list, and state-override decoding.

use std::sync::Arc;

use impasto::style::{StyleKey, StylePatch, StyleValue};
use impasto::ui::tree::ops::Op;
use impasto::ui::tree::{NodeId, NodeState};

use super::super::dom::node::{self, NodeFlags};
use super::super::js::{self, Coerced, FromJs};
use super::super::*;

fn set_style_decl(
    ctx: &Ctx<'_>,
    output: &mut StylePatch,
    key: StyleKey,
    value: &Value<'_>,
) -> js::Result<()> {
    let invalid = |e| type_error(ctx, &format!("{}: {e}", key.name()));
    if value.is_string() {
        kernel::with_string(ctx, value, |text| {
            output.set_decl_key(key, StyleValue::Str(text))
        })?
        .map_err(invalid)
    } else if value.is_number() {
        let num = kernel::to_number(ctx, value)?;
        output
            .set_decl_key(
                key,
                StyleValue::Number(impasto::ui::cast::f32_from_f64(num)),
            )
            .map_err(invalid)
    } else if let Some(enabled) = value.as_bool() {
        output
            .set_decl_key(key, StyleValue::Bool(enabled))
            .map_err(invalid)
    } else if value.is_null() || value.is_undefined() {
        output.set_decl_key(key, StyleValue::Null).map_err(invalid)
    } else {
        Err(type_error(
            ctx,
            &format!("unsupported style value for {}", key.name()),
        ))
    }
}

fn patch_into<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    output: &mut StylePatch,
    depth: usize,
    budget: &mut usize,
) -> js::Result<()> {
    const LIMIT: &str = "style exceeds renderer limits";
    let limit = || Exception::throw_range(ctx, LIMIT);
    if depth > 64 || *budget == 0 {
        return Err(limit());
    }
    if host.should_abort() {
        return Err(host.runtime.extension().throw_interrupted(ctx));
    }
    *budget -= 1;
    if value.is_array() {
        let length_atom = host.dom.fixed_atom(ctx, "length")?;
        let length = kernel::array_length(ctx, value, &length_atom, *budget, LIMIT)?;
        for index in 0..length {
            let child = kernel::get_index(ctx, value, index)?;
            patch_into(host, ctx, &child, output, depth + 1, budget)?;
        }
    } else if value.is_object() {
        let names = kernel::own_property_atoms(ctx, value, false, true)?;
        for atom in names {
            *budget = budget.checked_sub(1).ok_or_else(limit)?;
            if host.should_abort() {
                return Err(host.runtime.extension().throw_interrupted(ctx));
            }
            let decl = kernel::get_atom(ctx, value, &atom)?;
            if let Some(key) = host.dom.style_key(atom.id()) {
                set_style_decl(ctx, output, key, &decl)?;
            } else {
                let name = atom.to_js_string(ctx)?;
                return kernel::with_string(ctx, &name, |name| {
                    Err(type_error(
                        ctx,
                        &format!("{name}: {}", impasto::style::StyleError::UnknownProperty),
                    ))
                })?;
            }
        }
    } else if !value.is_null() && !value.is_undefined() && value.as_bool() != Some(false) {
        return Err(type_error(ctx, "expected a style object or array"));
    }
    Ok(())
}

pub(super) fn patch<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> js::Result<Option<StylePatch>> {
    if value.is_null() || value.is_undefined() {
        return Ok(None);
    }
    let mut output = StylePatch::default();
    patch_into(host, ctx, value, &mut output, 0, &mut 65_536)?;
    Ok(Some(output))
}

pub(super) const STATE_FLAGS: [NodeState; 8] = [
    NodeState::DISABLED,
    NodeState::SELECTED,
    NodeState::CHECKED,
    NodeState::EXPANDED,
    NodeState::INVALID,
    NodeState::INDETERMINATE,
    NodeState::ARIA_PRESSED,
    NodeState::BUSY,
];

pub(super) fn apply_classes<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: NodeId,
) -> js::Result<()> {
    let class_val = node::class_value(host, ctx, node)?;
    let mut class = Option::<String>::from_js(ctx, class_val)?.unwrap_or_default();
    let list_val = node::class_list_value(host, ctx, node)?;
    if let Some(flags) = Option::<Object>::from_js(ctx, list_val)? {
        for entry in flags.props::<String, Coerced<bool>>() {
            let (name, enabled) = entry?;
            if enabled.0 {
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

pub(super) fn merge_style_extras<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    output: &mut StylePatch,
) -> js::Result<()> {
    let [pointer, fit, tint] = [
        StyleKey::PointerEvents,
        StyleKey::ObjectFit,
        StyleKey::TintColor,
    ]
    .map(|key| node::rare_prop(host, ctx, node, key.name()).map(|value| (key, value)));
    let extras = [pointer?, fit?, tint?];
    node::set_flag(
        host,
        ctx,
        node,
        NodeFlags::HAS_STYLE_EXTRAS,
        extras.iter().any(|(_, extra)| !extra.is_undefined()),
    )?;
    for (key, extra) in extras {
        if !extra.is_undefined() {
            set_style_decl(ctx, output, key, &extra)?;
        }
    }
    Ok(())
}

pub(super) fn apply_inline_style<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: NodeId,
) -> js::Result<()> {
    let style_val = node::style_value(host, ctx, node)?;
    let mut output = StylePatch::default();
    let mut budget = 65_536;
    if !style_val.is_null() && !style_val.is_undefined() {
        patch_into(host, ctx, &style_val, &mut output, 0, &mut budget)?;
    }
    merge_style_extras(host, ctx, node, &mut output)?;
    host.enqueue(Op::SetInlineStyle {
        id,
        patch: Some(output),
    });
    Ok(())
}

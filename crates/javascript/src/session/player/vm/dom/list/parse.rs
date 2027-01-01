//! Parsing helpers for `<List>` props, keys, item types, and event payloads.

use std::num::NonZeroU16;

use impasto::ui::tree::list::{
    ListAlign, ListAnimationConfig, ListAxis, ListLayout, ListLayoutMode, ListRangeUpdate,
    ListSeparator, ListViewabilityConfig, ListViewabilityUpdate,
};

use super::super::js;
use super::super::kernel::{GcAtom, ValueIdentity};
use super::super::*;
use super::pool::PoolTypeKey;
use super::state::KeyId;

pub(super) enum ParsedKey {
    Atom(GcAtom),
    BigInt(GcAtom),
    Number(u64),
    Value(ValueIdentity),
}

pub(super) fn parse_key(ctx: &Ctx<'_>, value: &Value<'_>) -> js::Result<ParsedKey> {
    if kernel::is_big_int(value) {
        return Ok(ParsedKey::BigInt(GcAtom::from_value(ctx, value)?));
    }
    if value.is_string() {
        return Ok(ParsedKey::Atom(GcAtom::from_value(ctx, value)?));
    }
    if value.is_number() {
        let number = kernel::to_number(ctx, value)?;
        let bits = if number == 0.0 {
            0
        } else if number.is_nan() {
            f64::NAN.to_bits()
        } else {
            number.to_bits()
        };
        return Ok(ParsedKey::Number(bits));
    }
    Ok(ParsedKey::Value(kernel::value_identity(value)))
}

pub(super) fn parse_pool_type_key<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> js::Result<(KeyId, PoolTypeKey)> {
    if kernel::is_big_int(value) {
        let atom = GcAtom::from_value(ctx, value)?;
        let text: String = ctx
            .globals()
            .get::<_, Function>("String")?
            .call((value.clone(),))?;
        return Ok((KeyId::BigInt(atom.id()), PoolTypeKey::BigInt(text)));
    }
    if let Some(s) = value.as_string() {
        let atom = GcAtom::from_value(ctx, value)?;
        return Ok((KeyId::Atom(atom.id()), PoolTypeKey::Str(s.to_string()?)));
    }
    if value.is_number() {
        let number = kernel::to_number(ctx, value)?;
        let bits = if number == 0.0 {
            0
        } else if number.is_nan() {
            f64::NAN.to_bits()
        } else {
            number.to_bits()
        };
        return Ok((KeyId::Number(bits), PoolTypeKey::Number(bits)));
    }
    Err(type_error(
        ctx,
        "<List> itemType must return a string, number, or bigint",
    ))
}

pub(super) fn parse_span_value(ctx: &Ctx<'_>, value: &Value<'_>) -> js::Result<u16> {
    let raw = kernel::to_number(ctx, value)?;
    if !raw.is_finite() || raw < 1.0 {
        return Err(type_error(ctx, "<List> span must return a positive number"));
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "validated finite and >= 1.0 and clamped to u16::MAX"
    )]
    Ok(raw.min(f64::from(u16::MAX)) as u16)
}

pub(super) fn read_layout<'js>(ctx: &Ctx<'js>, props: &Object<'js>) -> js::Result<ListLayout> {
    let horizontal = match props.get::<_, Option<String>>("axis")?.as_deref() {
        None | Some("vertical") => false,
        Some("horizontal") => true,
        Some(_) => return Err(type_error(ctx, "invalid <List> axis")),
    };
    let gap = props.get::<_, Option<f32>>("gap")?.unwrap_or_default();
    let mode = match props.get::<_, Option<String>>("layoutMode")?.as_deref() {
        None | Some("linear") => ListLayoutMode::Linear,
        Some("masonry") => ListLayoutMode::Masonry,
        Some(_) => return Err(type_error(ctx, "invalid <List> layoutMode")),
    };
    let inverted = props.get::<_, Option<bool>>("inverted")?.unwrap_or(false);
    let snap_val: Value = props.get("snapToItem")?;
    let snap_to_item = if snap_val.is_undefined() || snap_val.is_null() {
        None
    } else if let Some(b) = snap_val.as_bool() {
        b.then_some(ListAlign::Start)
    } else if snap_val.is_object() && !snap_val.is_array() && !snap_val.is_function() {
        let obj = Object::from_value(snap_val)?;
        let align = match obj.get::<_, Option<String>>("align")?.as_deref() {
            None | Some("start") => ListAlign::Start,
            Some("center") => ListAlign::Center,
            Some("end") => ListAlign::End,
            Some(_) => return Err(type_error(ctx, "invalid <List> snapToItem align")),
        };
        Some(align)
    } else {
        return Err(type_error(ctx, "invalid <List> snapToItem"));
    };
    let sep_val: Value = props.get("separator")?;
    let separator = if sep_val.is_undefined() || sep_val.is_null() {
        None
    } else if sep_val.is_object() && !sep_val.is_array() && !sep_val.is_function() {
        let obj = Object::from_value(sep_val)?;
        let color_str: String = obj.get("color")?;
        let color = impasto::style::Color::parse(&color_str)
            .map(|c| c.0.to_be_bytes())
            .ok_or_else(|| type_error(ctx, "invalid <List> separator color"))?;
        let thickness = obj.get::<_, Option<f32>>("thickness")?.unwrap_or(1.0);
        let inset_start = obj.get::<_, Option<f32>>("insetStart")?.unwrap_or(0.0);
        let inset_end = obj.get::<_, Option<f32>>("insetEnd")?.unwrap_or(0.0);
        Some(ListSeparator {
            thickness,
            color,
            inset_start,
            inset_end,
        })
    } else {
        return Err(type_error(ctx, "invalid <List> separator"));
    };
    Ok(ListLayout {
        axis: if horizontal {
            ListAxis::Horizontal
        } else {
            ListAxis::Vertical
        },
        columns: props
            .get::<_, Option<u16>>("columns")?
            .and_then(NonZeroU16::new)
            .unwrap_or(NonZeroU16::MIN),
        main_gap: gap,
        cross_gap: gap,
        follow_end: props.get::<_, Option<bool>>("followEnd")?.unwrap_or(false),
        rtl: props.get::<_, Option<bool>>("rtl")?.unwrap_or(false),
        mode,
        inverted,
        snap_to_item,
        separator,
        ..ListLayout::default()
    })
}

pub(super) fn parse_item_animation(
    ctx: &Ctx<'_>,
    props: &Object<'_>,
) -> js::Result<ListAnimationConfig> {
    let raw: Value = props.get("itemAnimation")?;
    if raw.is_undefined() || raw.is_null() {
        return Ok(ListAnimationConfig::default());
    }
    if let Some(enabled) = raw.as_bool() {
        return Ok(ListAnimationConfig {
            enabled,
            ..ListAnimationConfig::default()
        });
    }
    let obj = Object::from_value(raw)?;
    let enabled = obj.get::<_, Option<bool>>("enabled")?.unwrap_or(true);
    let stiffness = obj.get::<_, Option<f32>>("stiffness")?.unwrap_or(300.0);
    let damping = obj.get::<_, Option<f32>>("damping")?.unwrap_or(28.0);
    if !stiffness.is_finite() || stiffness <= 0.0 || !damping.is_finite() || damping <= 0.0 {
        return Err(type_error(ctx, "invalid <List> itemAnimation spring"));
    }
    Ok(ListAnimationConfig {
        enabled,
        stiffness,
        damping,
        insert: obj.get::<_, Option<bool>>("insert")?.unwrap_or(true),
        remove: obj.get::<_, Option<bool>>("remove")?.unwrap_or(true),
        move_items: obj.get::<_, Option<bool>>("move")?.unwrap_or(true),
    })
}

pub(super) fn parse_max_pool_per_type(
    ctx: &Ctx<'_>,
    props: &Object<'_>,
    pool_max: Option<u16>,
) -> js::Result<u16> {
    match props.get::<_, Option<f64>>("maxPoolSizePerType")? {
        Some(raw) => {
            if !raw.is_finite() || raw < 1.0 {
                return Err(type_error(ctx, "<List> maxPoolSizePerType must be >= 1"));
            }
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "clamped to 1..=256"
            )]
            {
                Ok(raw.min(256.0) as u16)
            }
        }
        None => Ok(pool_max.unwrap_or(16)),
    }
}

pub(super) fn parse_viewability(
    ctx: &Ctx<'_>,
    props: &Object<'_>,
) -> js::Result<Option<ListViewabilityConfig>> {
    if let Some(obj) = props.get::<_, Option<Object>>("viewability")? {
        let pct = obj
            .get::<_, Option<f32>>("itemVisiblePercentThreshold")?
            .unwrap_or(50.0);
        let min_ms = obj
            .get::<_, Option<f64>>("minimumViewTimeMs")?
            .unwrap_or(0.0);
        let wait = obj
            .get::<_, Option<bool>>("waitForInteraction")?
            .unwrap_or(false);
        if !pct.is_finite() || pct < 0.0 || !min_ms.is_finite() || min_ms < 0.0 {
            return Err(type_error(ctx, "invalid <List> viewability config"));
        }
        Ok(Some(ListViewabilityConfig {
            item_visible_percent_threshold: pct.min(100.0),
            minimum_view_time_ms: min_ms,
            wait_for_interaction: wait,
        }))
    } else if props
        .get::<_, Option<Function>>("onViewableItemsChanged")?
        .is_some()
    {
        Ok(Some(ListViewabilityConfig {
            item_visible_percent_threshold: 50.0,
            minimum_view_time_ms: 0.0,
            wait_for_interaction: false,
        }))
    } else {
        Ok(None)
    }
}

pub(super) fn parse_sticky_indices(ctx: &Ctx<'_>, props: &Object<'_>) -> js::Result<Vec<u32>> {
    let mut sticky = Vec::new();
    if let Some(indices) = props.get::<_, Option<Array>>("stickyIndices")? {
        let len = array_len(
            ctx,
            &indices,
            MAX_VALUES,
            "<List> stickyIndices exceeds the item limit",
        )?;
        sticky.reserve(len);
        for index in 0..len {
            sticky.push(indices.get::<u32>(index)?);
        }
    }
    Ok(sticky)
}

fn range_to_js<'js>(ctx: &Ctx<'js>, range: &std::ops::Range<u32>) -> js::Result<Value<'js>> {
    let obj = kernel::null_object(ctx)?;
    obj.set("start", range.start)?;
    obj.set("end", range.end)?;
    Ok(obj.into_value())
}

pub(super) fn range_update_to_js<'js>(
    ctx: &Ctx<'js>,
    update: &ListRangeUpdate,
) -> js::Result<Value<'js>> {
    let obj = kernel::null_object(ctx)?;
    obj.set("visible", range_to_js(ctx, &update.visible)?)?;
    obj.set("mounted", range_to_js(ctx, &update.mounted)?)?;
    obj.set("prefetch", range_to_js(ctx, &update.prefetch)?)?;
    obj.set("direction", i32::from(update.direction))?;
    Ok(obj.into_value())
}

fn u32_slice_to_js<'js>(ctx: &Ctx<'js>, items: &[u32]) -> js::Result<Value<'js>> {
    let arr = Array::new(ctx.clone())?;
    for (i, &val) in items.iter().enumerate() {
        arr.set(i, val)?;
    }
    Ok(arr.into_value())
}

pub(super) fn viewability_to_js<'js>(
    ctx: &Ctx<'js>,
    update: &ListViewabilityUpdate,
) -> js::Result<Value<'js>> {
    let obj = kernel::null_object(ctx)?;
    obj.set("viewable", u32_slice_to_js(ctx, &update.viewable)?)?;
    obj.set("entered", u32_slice_to_js(ctx, &update.entered)?)?;
    obj.set("exited", u32_slice_to_js(ctx, &update.exited)?)?;
    Ok(obj.into_value())
}

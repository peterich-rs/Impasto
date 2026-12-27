//! A single reactive page is shared by all cells in the engine's current window.
use super::*;

use impasto::ui::tree::list::ListDiff;

pub(super) struct RangeSource {
    pub window: EdgeSlot,
    pub page: EdgeSlot,
    pub total: EdgeSlot,
    pub length: u32,
    pub window_keys: Option<(u32, Vec<KeyId>)>,
}

fn count(ctx: &Ctx<'_>, value: &Value<'_>) -> js::Result<u32> {
    let Some(number) = value
        .as_number()
        .filter(|n| n.fract() == 0.0 && (0.0..=MAX_VALUES as f64).contains(n))
    else {
        return Err(type_error(ctx, "invalid <List> item count"));
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "bounded integer count"
    )]
    Ok(number as u32)
}

pub(super) fn range_source<'js>(
    ctx: &Ctx<'js>,
    props: &Object<'js>,
) -> js::Result<Option<(Value<'js>, Value<'js>, Value<'js>)>> {
    if !props.contains_key("queryRange")? {
        if props.contains_key("itemCount")? {
            return Err(type_error(ctx, "<List> itemCount requires queryRange"));
        }
        return Ok(None);
    }
    if props.contains_key("items")? {
        return Err(type_error(
            ctx,
            "<List> queryRange cannot be combined with items",
        ));
    }
    let window = reactive::signal(ctx, &Value::new_undefined(ctx.clone()))?;
    let load = bound_fn(
        ctx,
        &[props.clone().into_value(), window.clone()],
        |ctx, _, _, data| {
            let props = Object::from_value(data[0].clone())?;
            let query: Function = props.get("queryRange")?;
            let explicit = props
                .get::<_, Option<Value>>("itemCount")?
                .map(|value| count(ctx, &value))
                .transpose()?;
            let window: Option<Object> = Function::from_value(data[1].clone())?.call(())?;
            let (offset, limit) = if let Some(window) = window {
                (
                    window.get::<_, u32>("offset")?,
                    window.get::<_, u32>("limit")?,
                )
            } else {
                (0, 0)
            };
            let limit = explicit.map_or(limit, |n| limit.min(n.saturating_sub(offset)));
            let (rows, total) = if let Some(total) = explicit
                && limit == 0
            {
                (Array::new(ctx.clone())?, total)
            } else {
                let result: Value = query.call((offset, limit))?;
                if let Some(rows) = result.as_array() {
                    (
                        rows.clone(),
                        explicit.ok_or_else(|| {
                            type_error(ctx, "<List> array pages require itemCount")
                        })?,
                    )
                } else {
                    let page = Object::from_value(result)?;
                    let total = count(ctx, &page.get::<_, Value>("total")?)?;
                    if explicit.is_some_and(|n| n != total) {
                        return Err(type_error(ctx, "<List> page total differs from itemCount"));
                    }
                    (page.get::<_, Array>("rows")?, total)
                }
            };
            let expected = limit.min(total.saturating_sub(offset));
            if array_len(ctx, &rows, MAX_VALUES, "<List> range exceeds item limit")?
                != expected as usize
            {
                return Err(type_error(
                    ctx,
                    "<List> queryRange returned the wrong number of rows",
                ));
            }
            let page = kernel::null_object(ctx)?;
            page.set("offset", offset)?;
            page.set("total", total)?;
            page.set("rows", rows)?;
            page.set("query", query)?;
            Ok(page.into_value())
        },
    )?;
    let page = reactive::memo(ctx, &load)?;
    // Window changes refresh row accessors without reconfiguring the driver.
    let length = bound_fn(ctx, std::slice::from_ref(&page), |_, _, _, data| {
        let page: Object = Function::from_value(data[0].clone())?.call(())?;
        page.get("total")
    })?;
    let total = reactive::memo(ctx, &length)?;
    Ok(Some((window, page, total)))
}

pub(super) fn range_item<'js>(
    ctx: &Ctx<'js>,
    page: Value<'js>,
    index: u32,
    previous: Value<'js>,
) -> js::Result<Value<'js>> {
    let page: Object = Function::from_value(page)?.call(())?;
    if index >= page.get::<_, u32>("total")? {
        return Ok(previous);
    }
    let offset: u32 = page.get("offset")?;
    let rows: Array = page.get("rows")?;
    if let Some(local) = index.checked_sub(offset)
        && (local as usize) < rows.len()
    {
        return get_index(ctx, rows.as_value(), local);
    }
    // A sticky header or a focused cell can stay bound outside the main window.
    let query: Function = page.get("query")?;
    let result: Value = query.call((index, 1))?;
    let rows = if result.is_array() {
        result
    } else {
        Object::from_value(result)?.get("rows")?
    };
    get_index(ctx, &rows, 0)
}

pub(super) fn diff_window_keys(
    prev_offset: u32,
    prev_keys: &[KeyId],
    next_offset: u32,
    next_keys: &[KeyId],
    old_total: u32,
    new_total: u32,
) -> Option<ListDiff> {
    if old_total == new_total {
        return None;
    }
    let delta = i64::from(new_total) - i64::from(old_total);
    let overlap_start = prev_offset.max(next_offset);
    let prev_end = prev_offset + impasto::ui::cast::u32_from_usize(prev_keys.len());
    let next_end = next_offset + impasto::ui::cast::u32_from_usize(next_keys.len());
    let overlap_end = prev_end.min(next_end);
    if delta < 0 {
        if let Ok(removed) = u32::try_from(-delta) {
            for g in overlap_start..overlap_end {
                let p_idx = (g - prev_offset) as usize;
                let n_idx = (g - next_offset) as usize;
                if prev_keys[p_idx] != next_keys[n_idx] {
                    let shifted_start = p_idx + removed as usize;
                    let check_len = (prev_keys.len().saturating_sub(shifted_start))
                        .min(next_keys.len().saturating_sub(n_idx));
                    if check_len > 0
                        && prev_keys[shifted_start..shifted_start + check_len]
                            == next_keys[n_idx..n_idx + check_len]
                    {
                        return Some(ListDiff::Splice {
                            at: g,
                            removed,
                            added: 0,
                            new_len: new_total,
                        });
                    }
                    break;
                }
            }
        }
    } else if delta > 0
        && let Ok(added) = u32::try_from(delta)
    {
        for g in overlap_start..overlap_end {
            let p_idx = (g - prev_offset) as usize;
            let n_idx = (g - next_offset) as usize;
            if prev_keys[p_idx] != next_keys[n_idx] {
                let shifted_start = n_idx + added as usize;
                let check_len = (prev_keys.len().saturating_sub(p_idx))
                    .min(next_keys.len().saturating_sub(shifted_start));
                if check_len > 0
                    && prev_keys[p_idx..p_idx + check_len]
                        == next_keys[shifted_start..shifted_start + check_len]
                {
                    return Some(ListDiff::Splice {
                        at: g,
                        removed: 0,
                        added,
                        new_len: new_total,
                    });
                }
                break;
            }
        }
    }
    Some(ListDiff::Splice {
        at: new_total.min(old_total),
        removed: old_total.saturating_sub(new_total),
        added: new_total.saturating_sub(old_total),
        new_len: new_total,
    })
}

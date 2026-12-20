//! Reactive update effect for `<List>`.

use engine::tree::list::ListDiff;
use rustc_hash::FxHashSet;

use super::super::js;
use super::super::*;
use super::diff::{apply_driver_diff, diff_keys};
use super::parse::{
    ParsedKey, parse_item_animation, parse_key, parse_max_pool_per_type, parse_pool_type_key,
    parse_span_value, parse_sticky_indices, parse_viewability, read_layout,
};
use super::pool;
use super::range::diff_window_keys;
use super::state::{KeyId, StagedKey};
use super::store;

fn ensure_pin(host: &Host, ctx: &Ctx<'_>, viewport: &Value<'_>) -> js::Result<()> {
    let needed = node::with_list(ctx, viewport, |list, _| {
        Ok(list.pin.is_none().then_some((list.id, list.stack)))
    })?
    .flatten();
    let Some((driver, stack)) = needed else {
        return Ok(());
    };
    let pin = node::create(host, ctx, Tag::View, String::new())?;
    let style = kernel::null_object(ctx)?;
    style.set("position", "absolute")?;
    style.set("top", 0)?;
    style.set("left", 0)?;
    style.set("pointerEvents", "box-none")?;
    protocol::set_prop(host, ctx, &pin, "style", style.into_value())?;
    let pin_id = id(host, ctx, &pin)?;
    insert_node(host, ctx, stack, pin_id, None)?;
    node::with_list_mut(ctx, viewport, |list, edges| {
        if let Some(prev) = list.pin.take() {
            edges.remove(ctx, prev)?;
        }
        list.pin = Some(edges.push(ctx, &pin)?);
        Ok(())
    })?;
    host.enqueue(Op::ListSetPin(driver, pin_id));
    Ok(())
}

pub(super) fn update<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
) -> js::Result<Value<'js>> {
    let props_val = node::with_list(ctx, viewport, |list, edges| edges.get(ctx, list.props))?
        .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;
    let props = Object::from_value(props_val)?;
    let layout = read_layout(ctx, &props)?;
    layout
        .validate()
        .map_err(|_| type_error(ctx, "invalid list layout"))?;
    let estimate = props
        .get::<_, Option<f32>>("estimatedItemHeight")?
        .unwrap_or(44.0);
    let overscan = props.get::<_, Option<i32>>("overscan")?.unwrap_or(4);
    let blocked = props.get::<_, Option<bool>>("refreshing")?.unwrap_or(false);
    let pull = !blocked && props.get::<_, Option<Function>>("onRefresh")?.is_some();
    let pool_max = node::with_list(ctx, viewport, |list, edges| {
        if let Some(slot) = list.pool {
            let val = edges.get(ctx, slot)?;
            if let Some(handle) = pool::from_value(ctx, &val)? {
                return handle.borrow(ctx, |p, _| Ok(Some(p.max_per_type())));
            }
        }
        Ok(None)
    })?
    .flatten();
    let max_pool_per_type = parse_max_pool_per_type(ctx, &props, pool_max)?;
    let observe_range = props.get::<_, Option<Function>>("onRangeChange")?.is_some()
        || props.get::<_, Option<Function>>("onPrefetch")?.is_some();
    let viewability = parse_viewability(ctx, &props)?;
    let item_animation = parse_item_animation(ctx, &props)?;
    let count = node::with_list(ctx, viewport, |list, edges| {
        list.source
            .as_ref()
            .map(|source| edges.get(ctx, source.total))
            .transpose()
    })?
    .flatten()
    .map(|total| Function::from_value(total)?.call::<_, u32>(()))
    .transpose()?;
    let store_arr = node::with_list(ctx, viewport, |list, edges| {
        list.store.map(|slot| edges.get(ctx, slot)).transpose()
    })?
    .flatten()
    .and_then(|val| store::from_value(ctx, &val).ok().flatten())
    .map(|handle| store::items_array(ctx, &handle))
    .transpose()?;
    let items: Option<Array> = props.get("items")?;
    let key: Option<Function> = props.get("key")?;
    let item_type_fn: Option<Function> = props.get("itemType")?;
    let span_fn: Option<Function> = props.get("span")?;
    let mut range_window_keys: Option<(u32, Vec<KeyId>)> = None;
    if count.is_some()
        && let Some(key_fn) = &key
    {
        let page_val = node::with_list(ctx, viewport, |list, edges| {
            list.source
                .as_ref()
                .map(|source| edges.get(ctx, source.page))
                .transpose()
        })?
        .flatten();
        if let Some(page_val) = page_val {
            let page_obj: Object = Function::from_value(page_val)?.call(())?;
            let page_offset: u32 = page_obj.get("offset")?;
            let rows: Array = page_obj.get("rows")?;
            let mut wkeys = Vec::with_capacity(rows.len());
            reactive::untracked(ctx, || -> js::Result<()> {
                for i in 0..rows.len() {
                    let row: Value = rows.get(i)?;
                    let kval: Value =
                        key_fn.call((row, page_offset + engine::cast::u32_from_usize(i)))?;
                    let parsed = parse_key(ctx, &kval)?;
                    let kid = match parsed {
                        ParsedKey::Atom(a) | ParsedKey::BigInt(a) => KeyId::Atom(a.id()),
                        ParsedKey::Number(bits) => KeyId::Number(bits),
                        ParsedKey::Value(ident) => KeyId::Value(ident),
                    };
                    wkeys.push(kid);
                }
                Ok(())
            })??;
            range_window_keys = Some((page_offset, wkeys));
        }
    }
    let sticky = parse_sticky_indices(ctx, &props)?;
    let mut staged_keys = Vec::new();
    let mut staged_types: Vec<Value<'js>> = Vec::new();
    let mut staged_spans: Vec<u16> = Vec::new();
    let initial_store_items = node::with_list(ctx, viewport, |list, _| {
        Ok(list.store.is_some() && !list.store_initialized)
    })?
    .unwrap_or(false);
    let scan_source = items
        .as_ref()
        .or_else(|| initial_store_items.then_some(store_arr.as_ref()).flatten());
    if let Some(source_arr) = scan_source {
        let len = array_len(ctx, source_arr, MAX_VALUES, "<List> exceeds the item limit")?;
        if items.is_some() {
            staged_keys.reserve(len);
        }
        if item_type_fn.is_some() {
            staged_types.reserve(len);
        }
        if span_fn.is_some() {
            staged_spans.reserve(len);
        }
        let mut seen = FxHashSet::default();
        reactive::untracked(ctx, || -> js::Result<()> {
            for index in 0..len {
                if index.is_multiple_of(64) && host.past_deadline() {
                    return Err(host.runtime.extension().throw_interrupted(ctx));
                }
                let item: Value = source_arr.get(index)?;
                if let Some(item_type) = &item_type_fn {
                    let tval: Value = item_type.call((item.clone(), index))?;
                    staged_types.push(tval);
                }
                if let Some(span_cb) = &span_fn {
                    let sval: Value = span_cb.call((item.clone(), index))?;
                    staged_spans.push(parse_span_value(ctx, &sval)?);
                }
                if items.is_some() {
                    let value = if let Some(key) = &key {
                        key.call((item, index))?
                    } else {
                        item
                    };
                    let parsed = parse_key(ctx, &value)?;
                    let staged = match parsed {
                        ParsedKey::Atom(atom) => StagedKey::Atom(atom),
                        ParsedKey::BigInt(atom) => StagedKey::BigInt(atom),
                        ParsedKey::Number(bits) => StagedKey::Number(bits),
                        ParsedKey::Value(ident) => StagedKey::Value(ident, value),
                    };
                    if key.is_some() {
                        if matches!(staged, StagedKey::Value(..)) {
                            return Err(type_error(
                                ctx,
                                "<List> key must return a string, number, or bigint",
                            ));
                        }
                        if !seen.insert(staged.id()) {
                            return Err(type_error(ctx, "duplicate <List> key"));
                        }
                    }
                    staged_keys.push(staged);
                }
            }
            Ok(())
        })??;
    }
    if !sticky.is_empty() {
        ensure_pin(host, ctx, viewport)?;
    }
    let empty = if let Some(n) = count {
        n == 0
    } else if let Some(arr) = &store_arr {
        arr.is_empty()
    } else {
        staged_keys.is_empty()
    };
    let (driver, diff, layout_changed, next_item_types, next_spans, is_store_mode) =
        node::with_list_mut(ctx, viewport, |list, edges| {
            let layout_changed = list.last_layout.replace(layout) != Some(layout);
            let next_types = if item_type_fn.is_some()
                && (!staged_types.is_empty() || items.is_some() || initial_store_items)
            {
                let mut out = Vec::with_capacity(staged_types.len());
                for tval in staged_types {
                    let (kid, pkey) = parse_pool_type_key(ctx, &tval)?;
                    let tid = if let Some(&tid) = list.type_interner.get(&kid) {
                        tid
                    } else {
                        let tid = u16::try_from(list.type_values.len()).map_err(|_| {
                            type_error(ctx, "<List> itemType exceeds maximum distinct types")
                        })?;
                        let slot = edges.push(ctx, &tval)?;
                        list.type_interner.insert(kid, tid);
                        list.type_values.push(slot);
                        list.type_pool_keys.push(pkey);
                        tid
                    };
                    out.push(tid);
                }
                Some(out)
            } else if item_type_fn.is_none() && !list.last_item_types.is_empty() {
                Some(Vec::new())
            } else {
                None
            };
            let item_types_changed = if let Some(next_types) = next_types
                && list.last_item_types != next_types
            {
                list.last_item_types.clone_from(&next_types);
                Some(next_types)
            } else {
                None
            };
            let next_spans = if span_fn.is_some()
                && (!staged_spans.is_empty() || items.is_some() || initial_store_items)
            {
                Some(staged_spans)
            } else if span_fn.is_none() && !list.last_spans.is_empty() {
                Some(Vec::new())
            } else {
                None
            };
            let spans_changed = if let Some(next_s) = next_spans
                && list.last_spans != next_s
            {
                list.last_spans.clone_from(&next_s);
                Some(next_s)
            } else {
                None
            };
            if let Some(arr) = &store_arr {
                let diff = if !list.store_initialized {
                    list.store_initialized = true;
                    let new_len = engine::cast::u32_from_usize(arr.len());
                    let old_len = std::mem::replace(&mut list.store_len, new_len);
                    (new_len != old_len).then_some(ListDiff::Splice {
                        at: 0,
                        removed: old_len,
                        added: new_len,
                        new_len,
                    })
                } else {
                    None
                };
                return Ok((
                    list.id,
                    diff,
                    layout_changed,
                    item_types_changed,
                    spans_changed,
                    true,
                ));
            }
            if let (Some(source), Some(length)) = (&mut list.source, count) {
                let old = std::mem::replace(&mut source.length, length);
                let prev_w = std::mem::replace(&mut source.window_keys, range_window_keys);
                let diff = if length != old {
                    if let (Some((po, pkeys)), Some((no, nkeys))) = (&prev_w, &source.window_keys) {
                        diff_window_keys(*po, pkeys, *no, nkeys, old, length)
                    } else {
                        Some(ListDiff::Splice {
                            at: length.min(old),
                            removed: old.saturating_sub(length),
                            added: length.saturating_sub(old),
                            new_len: length,
                        })
                    }
                } else {
                    None
                };
                return Ok((
                    list.id,
                    diff,
                    layout_changed,
                    item_types_changed,
                    spans_changed,
                    false,
                ));
            }
            let mut keys = Vec::with_capacity(staged_keys.len());
            for staged in staged_keys {
                keys.push(staged.into_item_key(ctx, edges)?);
            }
            let diff = diff_keys(&list.keys, &keys);
            let previous_keys = std::mem::replace(&mut list.keys, keys);
            for old in previous_keys {
                old.release(edges, ctx)?;
            }
            Ok((
                list.id,
                diff,
                layout_changed,
                item_types_changed,
                spans_changed,
                false,
            ))
        })?
        .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;
    host.enqueue(Op::ListSetPull(id(host, ctx, viewport)?, pull));
    if layout_changed {
        host.enqueue(Op::ListConfigureLayout {
            id: driver,
            layout: Box::new(layout),
        });
    }
    host.enqueue(Op::ListConfigure {
        id: driver,
        config: Box::new(engine::tree::ops::ListConfiguration {
            estimate,
            overscan,
            blocked,
            max_pool_per_type,
        }),
    });
    host.enqueue(Op::ListSetSticky(driver, sticky));
    host.enqueue(Op::ListObserveRange(driver, observe_range));
    host.enqueue(Op::ListSetViewability(driver, Box::new(viewability)));
    host.enqueue(Op::ListSetAnimation(driver, Box::new(item_animation)));
    reactive::untracked(ctx, || -> js::Result<()> {
        if let Some(diff) = diff {
            apply_driver_diff(host, ctx, viewport, driver, diff)?;
        }
        if let Some(types) = next_item_types {
            host.enqueue(Op::ListSetItemTypes(driver, types));
        }
        if let Some(spans) = next_spans {
            host.enqueue(Op::ListSetSpans(driver, spans));
        }
        if !is_store_mode {
            let items = items.map_or_else(|| Value::new_undefined(ctx.clone()), Array::into_value);
            let (signal, generation, empty_signal) =
                node::with_list_mut(ctx, viewport, |list, edges| {
                    edges.set(ctx, list.items_value, &items)?;
                    list.items_gen = list.items_gen.wrapping_add(1);
                    let signal = edges.get(ctx, list.items_signal)?;
                    let empty_signal = list.empty_signal.map(|s| edges.get(ctx, s)).transpose()?;
                    Ok((signal, list.items_gen, empty_signal))
                })?
                .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;
            reactive::write(ctx, &signal, &Value::new_int(ctx.clone(), generation))?;
            if let Some(signal) = empty_signal {
                reactive::write(ctx, &signal, &Value::new_bool(ctx.clone(), empty))?;
            }
        } else if let Some(signal) = node::with_list(ctx, viewport, |list, edges| {
            list.empty_signal.map(|s| edges.get(ctx, s)).transpose()
        })?
        .flatten()
        {
            reactive::write(ctx, &signal, &Value::new_bool(ctx.clone(), empty))?;
        }
        Ok(())
    })??;
    host.wants_frame.set(true);
    ().into_js(ctx)
}

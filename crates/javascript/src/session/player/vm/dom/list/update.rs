//! Three-stage transactional reactive update effect for `<List>`.

use impasto::ui::tree::list::{
    DriverId, ListAnimationConfig, ListDiff, ListLayout, ListViewabilityConfig,
};
use rustc_hash::{FxHashMap, FxHashSet};

use super::super::js;
use super::super::*;
use super::diff::{apply_driver_diff, diff_keys, diff_sorted_projection};
use super::parse::{
    ParsedKey, parse_item_animation, parse_key, parse_max_pool_per_type, parse_pool_type_key,
    parse_span_value, parse_sticky_indices, parse_viewability, read_layout,
};
use super::pool::{self, PoolTypeKey};
use super::range::diff_window_keys;
use super::state::{ItemKey, KeyId, StagedKey};
use super::store;

#[cfg(test)]
use std::cell::Cell;

#[cfg(test)]
thread_local! {
    static TEST_FAIL_KEY_EDGE_AT: Cell<Option<usize>> = const { Cell::new(None) };
    static TEST_LAST_RECLAIMED_KEY_SLOTS: Cell<usize> = const { Cell::new(0) };
    static TEST_FAIL_STAGE3_DIFF: Cell<bool> = const { Cell::new(false) };
    static TEST_STAGE3_PUBLISH_LOG: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
}

#[cfg(test)]
pub(crate) fn test_set_fail_key_edge_at(index: Option<usize>) {
    TEST_FAIL_KEY_EDGE_AT.with(|c| c.set(index));
    TEST_LAST_RECLAIMED_KEY_SLOTS.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn test_last_reclaimed_key_slots() -> usize {
    TEST_LAST_RECLAIMED_KEY_SLOTS.with(Cell::get)
}

#[cfg(test)]
pub(crate) fn test_set_fail_stage3_diff(fail: bool) {
    TEST_FAIL_STAGE3_DIFF.with(|c| c.set(fail));
}

#[cfg(test)]
pub(crate) fn test_take_stage3_publish_log() -> Vec<&'static str> {
    TEST_STAGE3_PUBLISH_LOG.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

struct StagedType<'js> {
    kid: KeyId,
    pkey: PoolTypeKey,
    value: Value<'js>,
}

struct ScannedDescriptors<'js> {
    keys: Vec<StagedKey<'js>>,
    types: Vec<StagedType<'js>>,
    spans: Vec<u16>,
    store_projection: Option<Vec<u32>>,
}

struct DecodedConfig<'js> {
    props: Object<'js>,
    layout: ListLayout,
    estimate: f32,
    overscan: i32,
    blocked: bool,
    pull: bool,
    max_pool_per_type: u16,
    observe_range: bool,
    viewability: Option<ListViewabilityConfig>,
    item_animation: ListAnimationConfig,
    count: Option<u32>,
    store_arr: Option<Array<'js>>,
    filter_fn: Option<Function<'js>>,
    items: Option<Array<'js>>,
    key: Option<Function<'js>>,
    item_type_fn: Option<Function<'js>>,
    span_fn: Option<Function<'js>>,
}

struct PreparedUpdate {
    driver: DriverId,
    viewport_node: impasto::ui::NodeId,
    layout_changed: bool,
    next_item_types: Option<Vec<u16>>,
    next_spans: Option<Vec<u16>>,
    diff: Option<ListDiff>,
    is_store_mode: bool,
    empty: bool,
}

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

// Stage 1: decode config while preserving exact JSX getter tracking order.
fn decode_update_config<'js>(
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
) -> js::Result<DecodedConfig<'js>> {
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
    let filter_val: Value = props.get("filter")?;
    let filter_fn = if filter_val.is_undefined() || filter_val.is_null() {
        None
    } else if let Some(func) = filter_val.as_function() {
        Some(func.clone())
    } else {
        return Err(type_error(
            ctx,
            "<List> filter must be a function, null, or undefined",
        ));
    };
    if store_arr.is_none() && filter_fn.is_some() {
        return Err(type_error(ctx, "<List> filter requires store"));
    }
    let items: Option<Array> = props.get("items")?;
    let key: Option<Function> = props.get("key")?;
    let item_type_fn: Option<Function> = props.get("itemType")?;
    let span_fn: Option<Function> = props.get("span")?;
    Ok(DecodedConfig {
        props,
        layout,
        estimate,
        overscan,
        blocked,
        pull,
        max_pool_per_type,
        observe_range,
        viewability,
        item_animation,
        count,
        store_arr,
        filter_fn,
        items,
        key,
        item_type_fn,
        span_fn,
    })
}

fn scan_range_window_keys<'js>(
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    count: Option<u32>,
    key_fn: Option<&Function<'js>>,
) -> js::Result<Option<(u32, Vec<KeyId>)>> {
    if count.is_none() {
        return Ok(None);
    }
    let Some(key_fn) = key_fn else {
        return Ok(None);
    };
    let page_val = node::with_list(ctx, viewport, |list, edges| {
        list.source
            .as_ref()
            .map(|source| edges.get(ctx, source.page))
            .transpose()
    })?
    .flatten();
    let Some(page_val) = page_val else {
        return Ok(None);
    };
    let page_obj: Object = Function::from_value(page_val)?.call(())?;
    let page_offset: u32 = page_obj.get("offset")?;
    let rows: Array = page_obj.get("rows")?;
    let mut wkeys = Vec::with_capacity(rows.len());
    reactive::untracked(ctx, || -> js::Result<()> {
        for i in 0..rows.len() {
            let row: Value = rows.get(i)?;
            let kval: Value =
                key_fn.call((row, page_offset + impasto::ui::cast::u32_from_usize(i)))?;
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
    Ok(Some((page_offset, wkeys)))
}

fn scan_single_item_key<'js>(
    ctx: &Ctx<'js>,
    item: Value<'js>,
    index: usize,
    key_fn: Option<&Function<'js>>,
    seen: &mut FxHashSet<KeyId>,
) -> js::Result<StagedKey<'js>> {
    let value = if let Some(key) = key_fn {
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
    if key_fn.is_some() {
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
    Ok(staged)
}

fn scan_store_descriptors<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    store_arr: &Array<'js>,
    config: &DecodedConfig<'js>,
) -> js::Result<ScannedDescriptors<'js>> {
    let mut types: Vec<StagedType<'js>> = Vec::new();
    let mut spans: Vec<u16> = Vec::new();
    let len = array_len(ctx, store_arr, MAX_VALUES, "<List> exceeds the item limit")?;
    let store_projection = if let Some(filter_fn) = &config.filter_fn {
        let mut proj = Vec::new();
        reactive::untracked(ctx, || -> js::Result<()> {
            for raw_idx in 0..len {
                if raw_idx.is_multiple_of(64) && host.past_deadline() {
                    return Err(host.runtime.extension().throw_interrupted(ctx));
                }
                if raw_idx >= store_arr.len() {
                    break;
                }
                let item: Value = store_arr.get(raw_idx)?;
                if store::eval_filter(ctx, filter_fn, item.clone(), raw_idx)? {
                    let proj_idx = proj.len();
                    proj.push(impasto::ui::cast::u32_from_usize(raw_idx));
                    if let Some(item_type) = &config.item_type_fn {
                        let tval: Value = item_type.call((item.clone(), proj_idx))?;
                        let (kid, pkey) = parse_pool_type_key(ctx, &tval)?;
                        types.push(StagedType {
                            kid,
                            pkey,
                            value: tval,
                        });
                    }
                    if let Some(span_cb) = &config.span_fn {
                        let sval: Value = span_cb.call((item, proj_idx))?;
                        spans.push(parse_span_value(ctx, &sval)?);
                    }
                }
            }
            Ok(())
        })??;
        Some(proj)
    } else {
        if config.item_type_fn.is_some() || config.span_fn.is_some() {
            if config.item_type_fn.is_some() {
                types.reserve(len);
            }
            if config.span_fn.is_some() {
                spans.reserve(len);
            }
            reactive::untracked(ctx, || -> js::Result<()> {
                for index in 0..len {
                    if index.is_multiple_of(64) && host.past_deadline() {
                        return Err(host.runtime.extension().throw_interrupted(ctx));
                    }
                    if index >= store_arr.len() {
                        break;
                    }
                    let item: Value = store_arr.get(index)?;
                    if let Some(item_type) = &config.item_type_fn {
                        let tval: Value = item_type.call((item.clone(), index))?;
                        let (kid, pkey) = parse_pool_type_key(ctx, &tval)?;
                        types.push(StagedType {
                            kid,
                            pkey,
                            value: tval,
                        });
                    }
                    if let Some(span_cb) = &config.span_fn {
                        let sval: Value = span_cb.call((item, index))?;
                        spans.push(parse_span_value(ctx, &sval)?);
                    }
                }
                Ok(())
            })??;
        }
        None
    };
    Ok(ScannedDescriptors {
        keys: Vec::new(),
        types,
        spans,
        store_projection,
    })
}

fn scan_item_descriptors<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    config: &DecodedConfig<'js>,
    store_needs_scan: bool,
) -> js::Result<ScannedDescriptors<'js>> {
    if let Some(store_arr) = &config.store_arr {
        if !store_needs_scan {
            return Ok(ScannedDescriptors {
                keys: Vec::new(),
                types: Vec::new(),
                spans: Vec::new(),
                store_projection: None,
            });
        }
        return scan_store_descriptors(host, ctx, store_arr, config);
    }
    let mut keys = Vec::new();
    let mut types: Vec<StagedType<'js>> = Vec::new();
    let mut spans: Vec<u16> = Vec::new();
    let Some(source_arr) = config.items.as_ref() else {
        return Ok(ScannedDescriptors {
            keys,
            types,
            spans,
            store_projection: None,
        });
    };
    let len = array_len(ctx, source_arr, MAX_VALUES, "<List> exceeds the item limit")?;
    keys.reserve(len);
    if config.item_type_fn.is_some() {
        types.reserve(len);
    }
    if config.span_fn.is_some() {
        spans.reserve(len);
    }
    let mut seen = FxHashSet::default();
    reactive::untracked(ctx, || -> js::Result<()> {
        for index in 0..len {
            if index.is_multiple_of(64) && host.past_deadline() {
                return Err(host.runtime.extension().throw_interrupted(ctx));
            }
            let item: Value = source_arr.get(index)?;
            if let Some(item_type) = &config.item_type_fn {
                let tval: Value = item_type.call((item.clone(), index))?;
                // Parse immediately outside `with_list_mut` so BigInt String() re-entrancy cannot borrow-panic.
                let (kid, pkey) = parse_pool_type_key(ctx, &tval)?;
                types.push(StagedType {
                    kid,
                    pkey,
                    value: tval,
                });
            }
            if let Some(span_cb) = &config.span_fn {
                let sval: Value = span_cb.call((item.clone(), index))?;
                spans.push(parse_span_value(ctx, &sval)?);
            }
            let staged = scan_single_item_key(ctx, item, index, config.key.as_ref(), &mut seen)?;
            keys.push(staged);
        }
        Ok(())
    })??;
    Ok(ScannedDescriptors {
        keys,
        types,
        spans,
        store_projection: None,
    })
}

// Stage 2: fallible resource staging and atomic state commit (zero user JS inside `with_list_mut`).
fn stage_and_commit_data<'js>(
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    config: &DecodedConfig<'js>,
    mut scanned: ScannedDescriptors<'js>,
    range_window_keys: Option<(u32, Vec<KeyId>)>,
    store_needs_scan: bool,
) -> js::Result<PreparedUpdate> {
    if let Some(arr) = &config.store_arr
        && let Some(proj) = scanned.store_projection.as_mut()
    {
        let raw_len = impasto::ui::cast::u32_from_usize(arr.len());
        let before = proj.len();
        proj.retain(|&r| r < raw_len);
        if proj.len() < before {
            scanned.types.truncate(proj.len());
            scanned.spans.truncate(proj.len());
        }
    }
    node::with_list_mut(ctx, viewport, |list, edges| {
        let has_types_update = config.item_type_fn.is_some()
            && (!scanned.types.is_empty() || config.items.is_some() || store_needs_scan);
        let mut new_type_indices = FxHashMap::<KeyId, usize>::default();
        let mut new_types = Vec::<StagedType<'js>>::new();
        let next_types = if has_types_update {
            let base = list.type_values.len();
            let mut out = Vec::with_capacity(scanned.types.len());
            for entry in scanned.types {
                if let Some(&tid) = list.type_interner.get(&entry.kid) {
                    out.push(tid);
                } else if let Some(&offset) = new_type_indices.get(&entry.kid) {
                    let tid = u16::try_from(base.saturating_add(offset)).map_err(|_| {
                        type_error(ctx, "<List> itemType exceeds maximum distinct types")
                    })?;
                    out.push(tid);
                } else {
                    let offset = new_types.len();
                    let next_len = base.saturating_add(offset.saturating_add(1));
                    u16::try_from(next_len).map_err(|_| {
                        type_error(ctx, "<List> itemType exceeds maximum distinct types")
                    })?;
                    let tid = u16::try_from(base.saturating_add(offset)).map_err(|_| {
                        type_error(ctx, "<List> itemType exceeds maximum distinct types")
                    })?;
                    new_type_indices.insert(entry.kid, offset);
                    new_types.push(entry);
                    out.push(tid);
                }
            }
            Some(out)
        } else if config.item_type_fn.is_none() && !list.last_item_types.is_empty() {
            Some(Vec::new())
        } else {
            None
        };

        let next_spans = if config.span_fn.is_some()
            && (!scanned.spans.is_empty() || config.items.is_some() || store_needs_scan)
        {
            Some(scanned.spans)
        } else if config.span_fn.is_none() && !list.last_spans.is_empty() {
            Some(Vec::new())
        } else {
            None
        };

        let is_items_mode =
            config.store_arr.is_none() && !(list.source.is_some() && config.count.is_some());
        let mut pushed_key_slots = Vec::<EdgeSlot>::new();
        let mut new_keys = Vec::<ItemKey>::new();
        if is_items_mode {
            new_keys.reserve(scanned.keys.len());
            for (index, staged) in scanned.keys.into_iter().enumerate() {
                #[cfg(test)]
                if TEST_FAIL_KEY_EDGE_AT.with(Cell::get) == Some(index) {
                    let reclaimed = pushed_key_slots.len();
                    for slot in pushed_key_slots {
                        let _ = edges.remove(ctx, slot);
                    }
                    TEST_LAST_RECLAIMED_KEY_SLOTS.with(|c| c.set(reclaimed));
                    return Err(type_error(ctx, "injected key edge allocation failure"));
                }
                #[cfg(not(test))]
                let _ = index;
                match staged.into_item_key(ctx, edges) {
                    Ok(item_key) => {
                        if let ItemKey::Value(_, slot) = item_key {
                            pushed_key_slots.push(slot);
                        }
                        new_keys.push(item_key);
                    }
                    Err(err) => {
                        for slot in pushed_key_slots {
                            let _ = edges.remove(ctx, slot);
                        }
                        return Err(err);
                    }
                }
            }
        }

        let mut pushed_type_slots = Vec::<EdgeSlot>::with_capacity(new_types.len());
        for entry in &new_types {
            match edges.push(ctx, &entry.value) {
                Ok(slot) => pushed_type_slots.push(slot),
                Err(err) => {
                    for slot in pushed_type_slots {
                        let _ = edges.remove(ctx, slot);
                    }
                    for slot in pushed_key_slots {
                        let _ = edges.remove(ctx, slot);
                    }
                    return Err(err);
                }
            }
        }

        let mut pushed_filter_slot: Option<EdgeSlot> = None;
        if store_needs_scan && let Some(filter_fn) = &config.filter_fn {
            match edges.push(ctx, filter_fn.as_value()) {
                Ok(slot) => pushed_filter_slot = Some(slot),
                Err(err) => {
                    for slot in pushed_type_slots {
                        let _ = edges.remove(ctx, slot);
                    }
                    for slot in pushed_key_slots {
                        let _ = edges.remove(ctx, slot);
                    }
                    return Err(err);
                }
            }
        }

        // All fallible steps succeeded: commit mutations atomically.
        let base_tid = list.type_values.len();
        for (offset, (entry, slot)) in new_types.into_iter().zip(pushed_type_slots).enumerate() {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "validated against u16::try_from before pushing EdgeSlot"
            )]
            let tid = (base_tid + offset) as u16;
            list.type_interner.insert(entry.kid, tid);
            list.type_values.push(slot);
            list.type_pool_keys.push(entry.pkey);
        }

        let layout_changed = list.last_layout.replace(config.layout) != Some(config.layout);
        let item_types_changed = if let Some(next_types) = next_types
            && list.last_item_types != next_types
        {
            list.last_item_types.clone_from(&next_types);
            Some(next_types)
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

        if let Some(arr) = &config.store_arr {
            let raw_len = impasto::ui::cast::u32_from_usize(arr.len());
            let diff = if !list.store_initialized {
                list.store_initialized = true;
                if let Some(prev_slot) = list.store_filter.take() {
                    let _ = edges.remove(ctx, prev_slot);
                }
                list.store_filter = pushed_filter_slot;
                let next_proj = scanned.store_projection;
                let new_len = next_proj
                    .as_ref()
                    .map_or(raw_len, |p| impasto::ui::cast::u32_from_usize(p.len()));
                list.store_projection = next_proj;
                list.store_raw_len = raw_len;
                let old_len = std::mem::replace(&mut list.store_len, new_len);
                list.store_epoch = list.store_epoch.wrapping_add(1);
                (new_len != old_len).then_some(ListDiff::Splice {
                    at: 0,
                    removed: old_len,
                    added: new_len,
                    new_len,
                })
            } else if store_needs_scan {
                if let Some(prev_slot) = list.store_filter.take() {
                    let _ = edges.remove(ctx, prev_slot);
                }
                list.store_filter = pushed_filter_slot;
                let next_proj = scanned.store_projection;
                let new_len = next_proj
                    .as_ref()
                    .map_or(raw_len, |p| impasto::ui::cast::u32_from_usize(p.len()));
                let diff = diff_sorted_projection(
                    list.store_projection.as_deref(),
                    list.store_len,
                    next_proj.as_deref(),
                    raw_len,
                );
                list.store_projection = next_proj;
                list.store_raw_len = raw_len;
                list.store_len = new_len;
                list.store_epoch = list.store_epoch.wrapping_add(1);
                diff
            } else {
                None
            };
            return Ok(PreparedUpdate {
                driver: list.id,
                viewport_node: list.viewport_id,
                layout_changed,
                next_item_types: item_types_changed,
                next_spans: spans_changed,
                diff,
                is_store_mode: true,
                empty: list.store_len == 0,
            });
        }
        if let (Some(source), Some(length)) = (&mut list.source, config.count) {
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
            return Ok(PreparedUpdate {
                driver: list.id,
                viewport_node: list.viewport_id,
                layout_changed,
                next_item_types: item_types_changed,
                next_spans: spans_changed,
                diff,
                is_store_mode: false,
                empty: length == 0,
            });
        }
        let diff = diff_keys(&list.keys, &new_keys);
        let empty = new_keys.is_empty();
        let previous_keys = std::mem::replace(&mut list.keys, new_keys);
        for old in previous_keys {
            old.release(edges, ctx)?;
        }
        Ok(PreparedUpdate {
            driver: list.id,
            viewport_node: list.viewport_id,
            layout_changed,
            next_item_types: item_types_changed,
            next_spans: spans_changed,
            diff,
            is_store_mode: false,
            empty,
        })
    })?
    .ok_or_else(|| type_error(ctx, "expected a List viewport"))
}

fn invalidate_cached_config(ctx: &Ctx<'_>, viewport: &Value<'_>) {
    let _ = node::with_list_mut(ctx, viewport, |list, _| {
        list.invalidate_cached_config();
        Ok(())
    });
}

// Stage 3: publish driver ops with cached-config invalidation fallback on error.
fn publish_list_update<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    config: DecodedConfig<'js>,
    sticky: Vec<u32>,
    prepared: PreparedUpdate,
) -> js::Result<()> {
    let driver = prepared.driver;
    let empty = prepared.empty;
    host.enqueue(Op::ListSetPull(prepared.viewport_node, config.pull));
    if prepared.layout_changed {
        #[cfg(test)]
        TEST_STAGE3_PUBLISH_LOG.with(|c| c.borrow_mut().push("layout"));
        host.enqueue(Op::ListConfigureLayout {
            id: driver,
            layout: Box::new(config.layout),
        });
    }
    host.enqueue(Op::ListConfigure {
        id: driver,
        config: Box::new(impasto::ui::tree::ops::ListConfiguration {
            estimate: config.estimate,
            overscan: config.overscan,
            blocked: config.blocked,
            max_pool_per_type: config.max_pool_per_type,
        }),
    });
    host.enqueue(Op::ListSetSticky(driver, sticky));
    host.enqueue(Op::ListObserveRange(driver, config.observe_range));
    host.enqueue(Op::ListSetViewability(driver, Box::new(config.viewability)));
    host.enqueue(Op::ListSetAnimation(
        driver,
        Box::new(config.item_animation),
    ));
    reactive::untracked(ctx, || -> js::Result<()> {
        if let Some(diff) = prepared.diff {
            #[cfg(test)]
            if TEST_FAIL_STAGE3_DIFF.with(|c| c.replace(false)) {
                invalidate_cached_config(ctx, viewport);
                return Err(type_error(ctx, "injected stage3 diff failure"));
            }
            if let Err(err) = apply_driver_diff(host, ctx, viewport, driver, diff) {
                invalidate_cached_config(ctx, viewport);
                return Err(err);
            }
        }
        if let Some(types) = prepared.next_item_types {
            #[cfg(test)]
            TEST_STAGE3_PUBLISH_LOG.with(|c| c.borrow_mut().push("types"));
            host.enqueue(Op::ListSetItemTypes(driver, types));
        }
        if let Some(spans) = prepared.next_spans {
            #[cfg(test)]
            TEST_STAGE3_PUBLISH_LOG.with(|c| c.borrow_mut().push("spans"));
            host.enqueue(Op::ListSetSpans(driver, spans));
        }
        if !prepared.is_store_mode {
            let items = config
                .items
                .map_or_else(|| Value::new_undefined(ctx.clone()), Array::into_value);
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
    Ok(())
}

pub(super) fn update<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
) -> js::Result<Value<'js>> {
    // Stage 1: read & scan without holding any ListData borrow.
    let config = decode_update_config(ctx, viewport)?;
    let range_window_keys =
        scan_range_window_keys(ctx, viewport, config.count, config.key.as_ref())?;
    let sticky = parse_sticky_indices(ctx, &config.props)?;
    let store_needs_scan = if config.store_arr.is_some() {
        node::with_list(ctx, viewport, |list, edges| {
            if !list.store_initialized {
                return Ok(true);
            }
            let changed = match (list.store_filter, &config.filter_fn) {
                (None, None) => list.store_projection.is_some(),
                (Some(_), None) | (None, Some(_)) => true,
                (Some(slot), Some(next_fn)) => {
                    let prev_val = edges.get(ctx, slot)?;
                    !kernel::strict_eq(ctx, &prev_val, next_fn.as_value())
                }
            };
            Ok(changed)
        })?
        .unwrap_or(false)
    } else {
        false
    };
    let scanned = scan_item_descriptors(host, ctx, &config, store_needs_scan)?;

    // Stage 2: guard halted session, prepare pin, and atomically commit state.
    if host.is_halted() {
        return Err(type_error(ctx, "session is halted"));
    }
    if !sticky.is_empty() {
        ensure_pin(host, ctx, viewport)?;
    }
    let prepared = stage_and_commit_data(
        ctx,
        viewport,
        &config,
        scanned,
        range_window_keys,
        store_needs_scan,
    )?;

    // Stage 3: publish to engine driver with invalidation fallback on error.
    publish_list_update(host, ctx, viewport, config, sticky, prepared)?;
    ().into_js(ctx)
}

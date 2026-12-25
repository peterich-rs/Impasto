//! Safe QuickJS list bindings and the stable cell pool.
mod bind;
mod diff;
mod parse;
mod pool;
mod range;
mod state;
mod store;
mod update;

use bind::{dispose_cells, release_detached_cell, take_slot_cell};
use parse::{parse_span_value, read_layout};
use range::{RangeSource, range_source};
use state::{KeyId, intern_type_value};

pub(in crate::player::vm) use bind::{bind_lists, events};
pub(super) use state::{ListData, ListIndex};
#[cfg(test)]
pub(crate) use update::{
    test_last_reclaimed_key_slots, test_set_fail_key_edge_at, test_set_fail_stage3_diff,
    test_take_stage3_publish_log,
};

use engine::tree::list::{ListAxis, ListNodes};
use rustc_hash::FxHashMap;

use super::js::{self, FromJs, Rest};
use super::kernel::bound_fn;
use super::*;

pub(super) fn install(ctx: &Ctx<'_>) -> js::Result<()> {
    pool::install(ctx)?;
    store::install(ctx)
}

pub(super) fn create_pool<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    options: Option<Value<'js>>,
) -> js::Result<Value<'js>> {
    pool::create(host, ctx, options)
}

pub(super) fn create_store<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    args: Rest<Value<'js>>,
) -> js::Result<Value<'js>> {
    store::create(host, ctx, args)
}

fn extra<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    content: &Value<'js>,
    props: &Object<'js>,
    name: &'static str,
    axis: ListAxis,
) -> js::Result<Option<(engine::NodeId, Option<Value<'js>>)>> {
    if !props.contains_key(name)? {
        return Ok(None);
    }
    let wrapper = node::create_list_cell(host, ctx, axis)?;
    let enabled = if name == "empty" {
        Some(reactive::signal(ctx, &Value::new_bool(ctx.clone(), false))?)
    } else {
        None
    };
    let slot = if let Some(enabled) = &enabled {
        bound_fn(
            ctx,
            &[props.clone().into_value(), enabled.clone()],
            move |ctx, _this, _args, data| {
                let props = data.first().cloned().ok_or(js::Error::Unknown)?;
                let flag = data.get(1).cloned().ok_or(js::Error::Unknown)?;
                let enabled = Function::from_value(flag)?;
                if enabled.call::<_, bool>(())? {
                    Object::from_js(ctx, props)?.get(name)
                } else {
                    Ok(Value::new_undefined(ctx.clone()))
                }
            },
        )?
    } else {
        bound_fn(
            ctx,
            &[props.clone().into_value()],
            move |ctx, _this, _args, data| {
                let props = data.first().cloned().ok_or(js::Error::Unknown)?;
                Object::from_js(ctx, props)?.get(name)
            },
        )?
    };
    let undefined = Value::new_undefined(ctx.clone());
    insert(
        host,
        ctx,
        content.clone(),
        wrapper.clone(),
        undefined.clone(),
    )?;
    insert(host, ctx, wrapper.clone(), slot.into_value(), undefined)?;
    Ok(Some((id(host, ctx, &wrapper)?, enabled)))
}

pub(super) fn create<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    props: Value<'js>,
) -> js::Result<Value<'js>> {
    let props = Object::from_js(ctx, props)?;
    let owner = reactive::owner_handle(ctx)?
        .ok_or_else(|| type_error(ctx, "<List> needs a reactive owner"))?;
    let viewport = node::create(host, ctx, Tag::Scroll, String::new())?;
    let content = node::create(host, ctx, Tag::View, String::new())?;
    let viewport_id = id(host, ctx, &viewport)?;
    let content_id = id(host, ctx, &content)?;
    host.enqueue(Op::SetListContent(content_id));
    let axis = read_layout(ctx, &props)?.axis;
    let scroll_props = bound_fn(
        ctx,
        &[props.clone().into_value()],
        |ctx, _this, _args, data| {
            let props = data.first().cloned().ok_or(js::Error::Unknown)?;
            let props = Object::from_js(ctx, props)?;
            let axis: Option<String> = props.get("axis")?;
            let horizontal = match axis.as_deref() {
                Some(axis) => axis == "horizontal",
                None => props.get::<_, Option<bool>>("horizontal")?.unwrap_or(false),
            };
            let projected = kernel::null_object(ctx)?;
            projected.set(
                "axis",
                axis.as_deref()
                    .unwrap_or(if horizontal { "horizontal" } else { "vertical" }),
            )?;
            for name in props.keys::<String>() {
                let name = name?;
                if !matches!(
                    name.as_str(),
                    "axis"
                        | "horizontal"
                        | "items"
                        | "key"
                        | "itemType"
                        | "maxPoolSizePerType"
                        | "pool"
                        | "itemCount"
                        | "queryRange"
                        | "store"
                        | "filter"
                        | "followEnd"
                        | "renderItem"
                        | "onEndReached"
                        | "onRangeChange"
                        | "onPrefetch"
                        | "viewability"
                        | "onViewableItemsChanged"
                        | "onRefresh"
                        | "refreshing"
                        | "rtl"
                        | "estimatedItemHeight"
                        | "overscan"
                        | "columns"
                        | "gap"
                        | "stickyIndices"
                        | "controller"
                        | "scrollController"
                        | "physics"
                        | "header"
                        | "footer"
                        | "empty"
                        | "itemAnimation"
                        | "layoutMode"
                        | "span"
                        | "inverted"
                        | "snapToItem"
                        | "separator"
                        | "children"
                ) {
                    projected.set(name.as_str(), props.get::<_, Value>(name.as_str())?)?;
                }
            }
            let physics: Value = props.get("physics")?;
            let has_refresh =
                !horizontal && props.get::<_, Option<Function>>("onRefresh")?.is_some();
            if has_refresh {
                let projected_physics = if physics.is_undefined() || physics.is_null() {
                    let obj = kernel::null_object(ctx)?;
                    obj.set("accept", "always")?;
                    obj.into_value()
                } else if physics
                    .as_string()
                    .and_then(|s| s.to_string().ok())
                    .as_deref()
                    == Some("bouncing")
                {
                    let obj = kernel::null_object(ctx)?;
                    obj.set("overscroll", "rubber")?;
                    obj.set("accept", "always")?;
                    obj.into_value()
                } else if physics.is_object() && !physics.is_array() && !physics.is_function() {
                    let source = Object::from_value(physics.clone())?;
                    let accept: Value = source.get("accept")?;
                    if accept.is_undefined() || accept.is_null() {
                        let copy = kernel::null_object(ctx)?;
                        for key in source.keys::<String>() {
                            let key = key?;
                            copy.set(key.as_str(), source.get::<_, Value>(key.as_str())?)?;
                        }
                        copy.set("accept", "always")?;
                        copy.into_value()
                    } else {
                        physics
                    }
                } else {
                    physics
                };
                projected.set("physics", projected_physics)?;
            } else if !physics.is_undefined() {
                projected.set("physics", physics)?;
            }
            let mut controller: Value = props.get("scrollController")?;
            if controller.is_undefined() {
                controller = props.get("controller")?;
            }
            projected.set("scrollController", controller)?;
            Ok(projected.into_value())
        },
    )?;
    spread::wrapped(
        host,
        ctx,
        &[
            viewport.clone(),
            scroll_props.into_value(),
            true.into_js(ctx)?,
        ],
    )?;
    let undefined = Value::new_undefined(ctx.clone());
    insert(
        host,
        ctx,
        viewport.clone(),
        content.clone(),
        undefined.clone(),
    )?;
    let header = extra(host, ctx, &content, &props, "header", axis)?.map(|(node, _)| node);
    let footer = extra(host, ctx, &content, &props, "footer", axis)?.map(|(node, _)| node);
    let (empty, empty_signal) = extra(host, ctx, &content, &props, "empty", axis)?
        .map_or((None, None), |(node, signal)| (Some(node), signal));
    let stack = node::create(host, ctx, Tag::View, String::new())?;
    let style = kernel::null_object(ctx)?;
    style.set("flexGrow", 1)?;
    style.set("flexShrink", 1)?;
    style.set("overflow", "hidden")?;
    protocol::set_prop(host, ctx, &stack, "style", style.into_value())?;
    insert(
        host,
        ctx,
        stack.clone(),
        viewport.clone(),
        undefined.clone(),
    )?;
    let stack_id = id(host, ctx, &stack)?;
    let node_ids = ListNodes {
        viewport: Some(viewport_id),
        content: Some(content_id),
        header,
        footer,
        empty,
        ..ListNodes::default()
    };
    let items_signal = reactive::signal(ctx, &undefined)?;
    let source = range_source(ctx, &props)?;
    let pool_val: Value = props.get("pool")?;
    let _ = pool::from_value(ctx, &pool_val)?;
    let store_val: Value = props.get("store")?;
    let store_handle = store::from_value(ctx, &store_val)?;
    if store_handle.is_some()
        && (props.contains_key("items")?
            || props.contains_key("queryRange")?
            || props.contains_key("itemCount")?
            || props.contains_key("key")?)
    {
        return Err(type_error(
            ctx,
            "<List> store cannot be combined with items, key, or queryRange",
        ));
    }
    if let Some(handle) = &store_handle {
        store::subscribe(ctx, handle, viewport_id)?;
    }
    let driver = host.driver_ids.reserve_list();
    host.enqueue(Op::ListCreate {
        id: driver,
        overscan: 4,
        estimate: 44.0,
    });
    host.enqueue(Op::ListBind {
        id: driver,
        nodes: Box::new(node_ids),
    });
    let result = (|| {
        node::init_list(ctx, &viewport, |edges| {
            let empty_slot = empty_signal
                .as_ref()
                .map(|v| edges.push(ctx, v))
                .transpose()?;
            let pool_slot = if pool_val.is_undefined() || pool_val.is_null() {
                None
            } else {
                Some(edges.push(ctx, &pool_val)?)
            };
            let store_slot = if store_handle.is_some() {
                Some(edges.push(ctx, &store_val)?)
            } else {
                None
            };
            Ok(ListData {
                id: driver,
                owner,
                releases: Rc::downgrade(&host.dom.list_releases),
                viewport_id,
                content_id,
                props: edges.push(ctx, props.as_value())?,
                content: edges.push(ctx, &content)?,
                stack: stack_id,
                pin: None,
                pinned_cell: None,
                items_signal: edges.push(ctx, &items_signal)?,
                items_value: edges.push(ctx, &undefined)?,
                items_gen: 0,
                empty_signal: empty_slot,
                pool: pool_slot,
                store: store_slot,
                store_filter: None,
                store_projection: None,
                store_raw_len: 0,
                store_len: 0,
                store_epoch: 0,
                store_initialized: false,
                store_dirty: false,
                keys: Vec::new(),
                type_interner: FxHashMap::default(),
                type_values: Vec::new(),
                type_pool_keys: Vec::new(),
                last_item_types: Vec::new(),
                last_spans: Vec::new(),
                source: if let Some((window, page, total)) = source {
                    Some(RangeSource {
                        window: edges.push(ctx, &window)?,
                        page: edges.push(ctx, &page)?,
                        total: edges.push(ctx, &total)?,
                        length: 0,
                        window_keys: None,
                    })
                } else {
                    None
                },
                last_layout: None,
                cells: Vec::new(),
            })
        })?;
        host.dom.lists.borrow_mut().insert(driver, viewport_id)?;
        let cleanup = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
            let host = host_from_ctx(&ctx)?;
            let mut first_err: Option<js::Error> = None;
            let mut first_exc: Option<Value<'js>> = None;
            let mut record_err = |err: js::Error| {
                if first_err.is_none() {
                    if ctx.has_exception() {
                        first_exc = Some(ctx.catch());
                    }
                    first_err = Some(err);
                } else if ctx.has_exception() {
                    drop(ctx.catch());
                }
            };
            let mut store_val = None;
            let mut detached = Vec::new();
            match lookup(&host, &ctx, viewport_id) {
                Ok(vp) if !vp.is_null() => {
                    if let Err(err) = node::with_list_mut(&ctx, &vp, |list, edges| {
                        if let Some(store_slot) = list.store {
                            store_val = Some(edges.get(&ctx, store_slot)?);
                        }
                        if let Some(filter_slot) = list.store_filter.take() {
                            edges.remove(&ctx, filter_slot)?;
                        }
                        list.store_projection = None;
                        list.store_dirty = false;
                        for cell in std::mem::take(&mut list.cells).into_iter().flatten() {
                            detached.push(take_slot_cell(&host, &ctx, list, edges, cell)?);
                        }
                        if let Some(cell) = list.pinned_cell.take() {
                            let pin_parent = list
                                .pin
                                .as_ref()
                                .and_then(|s| edges.get(&ctx, *s).ok())
                                .and_then(|v| id(&host, &ctx, &v).ok())
                                .unwrap_or(list.content_id);
                            let mut pin_detached =
                                take_slot_cell(&host, &ctx, list, edges, cell)?;
                            pin_detached.parent_id = pin_parent;
                            pin_detached.pool_target = None;
                            detached.push(pin_detached);
                        }
                        Ok(())
                    }) {
                        record_err(err);
                    }
                }
                Ok(_) => {}
                Err(err) => record_err(err),
            }
            if let Some(val) = store_val {
                match store::from_value(&ctx, &val) {
                    Ok(Some(handle)) => {
                        if let Err(err) = store::unsubscribe(&ctx, &handle, viewport_id) {
                            record_err(err);
                        }
                    }
                    Ok(None) => {}
                    Err(err) => record_err(err),
                }
            }
            for cell in detached {
                if let Err(err) = release_detached_cell(&host, &ctx, cell) {
                    record_err(err);
                }
            }
            host.dom.lists.borrow_mut().remove(driver);
            host.enqueue(Op::ListRelease(driver));
            if let Some(exc) = first_exc {
                return Err(ctx.throw(exc));
            }
            if let Some(err) = first_err {
                return Err(err);
            }
            Ok::<_, js::Error>(())
        })?;
        reactive::on_cleanup(ctx, &cleanup)?;
        let run = bound_fn(ctx, &[viewport], |ctx, _this, _args, data| {
            let host = host_from_ctx(ctx)?;
            let viewport = data.first().cloned().ok_or(js::Error::Unknown)?;
            host.with_current(ctx, || update::update(&host, ctx, &viewport))
        })?;
        reactive::render_effect(ctx, &run)?;
        Ok(stack)
    })();
    if result.is_err() {
        host.dom.lists.borrow_mut().remove(driver);
        host.enqueue(Op::ListRelease(driver));
    }
    result
}

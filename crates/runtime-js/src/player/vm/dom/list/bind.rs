//! Cell binding, recycling, rollback, and driver event dispatch for `<List>`.

use std::cell::Cell;

use engine::tree::list::{DriverId, ListAxis, ListBindBatch, ListSlotBind, PIN_SLOT};

use super::super::js::{self, FromJs};
use super::super::kernel::{EdgeMut, bound_fn};
use super::super::*;
use super::parse::{range_update_to_js, viewability_to_js};
use super::pool::{self, PoolTypeKey};
use super::range::range_item;
use super::state::{SlotCell, pool_key_for_type};
use super::store;

struct StagedCell<'js> {
    viewport: Value<'js>,
    viewport_id: Rc<Cell<engine::NodeId>>,
    driver: DriverId,
    root: reactive::Owner,
    parent: engine::NodeId,
    index_signal: Value<'js>,
    version_signal: Value<'js>,
    node: engine::NodeId,
    slot: u32,
    index: i32,
    type_id: u16,
}

pub(super) fn bind_existing<'js>(
    viewport: &Value<'js>,
    host: &Host,
    ctx: &Ctx<'js>,
    slot: u32,
    index: i32,
    type_id: u16,
) -> js::Result<Option<(engine::NodeId, Value<'js>)>> {
    let found = node::with_list(ctx, viewport, |list, edges| {
        let Some(cell) = list.cell(slot) else {
            return Ok(None);
        };
        let signal = edges.get(ctx, cell.index)?;
        Ok(Some((cell.node, signal, cell.attached, cell.type_id)))
    })?
    .flatten();
    let Some((node, signal, was_attached, existing_type)) = found else {
        return Ok(None);
    };
    if index >= 0 && existing_type != type_id {
        retire_cell(host, ctx, viewport, slot)?;
        return Ok(None);
    }
    let attached = index >= 0;
    if was_attached != attached {
        drivers::set_attached(host, ctx, &[node], attached)?;
        node::with_list_mut(ctx, viewport, |list, _| {
            if let Some(cell) = list.cell_slot_mut(slot).as_mut()
                && cell.node == node
            {
                cell.attached = attached;
            }
            Ok(())
        })?;
    }
    Ok(Some((node, signal)))
}

pub(super) fn write_slot_index<'js>(
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    signal: &Value<'js>,
    slot: u32,
    index: i32,
) -> js::Result<()> {
    node::with_list_mut(ctx, viewport, |list, _| {
        if let Some(cell) = list.cell_slot_mut(slot).as_mut() {
            cell.current_index = index;
        }
        Ok(())
    })?;
    reactive::write(ctx, signal, &Value::new_int(ctx.clone(), index))
}

pub(super) fn release_slot_cell<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent_id: engine::NodeId,
    axis: ListAxis,
    pool_target: Option<(Value<'js>, PoolTypeKey)>,
    cell: SlotCell,
    edges: &mut EdgeMut<'_>,
) -> js::Result<()> {
    let index_val = edges.get(ctx, cell.index)?;
    let version_val = edges.get(ctx, cell.version)?;
    let node_val = lookup(host, ctx, cell.node)?;
    edges.remove(ctx, cell.index)?;
    edges.remove(ctx, cell.version)?;
    if cell.attached {
        let _ = drivers::set_attached(host, ctx, &[cell.node], false);
    }
    let _ = detach_node(host, ctx, parent_id, cell.node);
    if !node_val.is_null()
        && let Some((pool_val, pool_key)) = pool_target
        && let Some(pool_handle) = pool::from_value(ctx, &pool_val)?
    {
        let _ = reactive::write(ctx, &index_val, &Value::new_int(ctx.clone(), -1));
        let stored = pool_handle.borrow_mut(ctx, |pool, pool_edges| {
            pool.put(
                ctx,
                pool_edges,
                pool_key,
                axis,
                cell.root,
                cell.viewport_id,
                &index_val,
                &version_val,
                &node_val,
                cell.node,
            )
        })?;
        if stored {
            return Ok(());
        }
    }
    rollback_cell(host, ctx, Some(cell.root), None);
    Ok(())
}

fn retire_cell(host: &Host, ctx: &Ctx<'_>, viewport: &Value<'_>, slot: u32) -> js::Result<()> {
    let info = node::with_list_mut(ctx, viewport, |list, edges| {
        let Some(cell) = list.cell_slot_mut(slot).take() else {
            return Ok(None);
        };
        let parent_id = if slot == PIN_SLOT {
            list.pin
                .as_ref()
                .and_then(|slot| edges.get(ctx, *slot).ok())
                .and_then(|v| id(host, ctx, &v).ok())
                .unwrap_or(list.content_id)
        } else {
            list.content_id
        };
        let axis = list.last_layout.unwrap_or_default().axis;
        let pool_val = if slot == PIN_SLOT {
            None
        } else {
            list.pool.map(|s| edges.get(ctx, s)).transpose()?
        };
        let pool_key = pool_key_for_type(list, cell.type_id);
        release_slot_cell(
            host,
            ctx,
            parent_id,
            axis,
            pool_val.map(|v| (v, pool_key)),
            cell,
            edges,
        )?;
        Ok(Some(()))
    })?;
    let _ = info;
    Ok(())
}

pub(super) fn rollback_cell(
    host: &Host,
    ctx: &Ctx<'_>,
    root: Option<reactive::Owner>,
    attached_cell: Option<(engine::NodeId, engine::NodeId)>,
) {
    let saved = ctx.has_exception().then(|| ctx.catch());
    if let Some((parent, child)) = attached_cell {
        if drivers::set_attached(host, ctx, &[child], false).is_err() && ctx.has_exception() {
            drop(ctx.catch());
        }
        if detach_node(host, ctx, parent, child).is_err() && ctx.has_exception() {
            drop(ctx.catch());
        }
    }
    if let Some(root) = root
        && reactive::is_owner_live(ctx, root)
        && reactive::dispose_owner(ctx, root).is_err()
        && ctx.has_exception()
    {
        drop(ctx.catch());
    }
    if let Some(exception) = saved {
        drop(ctx.throw(exception));
    }
}

fn note_cell_bound(host: &Host, id: DriverId, slot: u32, node: engine::NodeId, index: i32) {
    if let Ok(index) = u32::try_from(index) {
        host.enqueue(Op::ListNoteCellBound {
            id,
            slot,
            node,
            index,
        });
    }
}

fn bind_cell<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    slot: u32,
    index: i32,
    type_id: u16,
) -> js::Result<Option<StagedCell<'js>>> {
    let Some((driver, owner, viewport_id)) = node::with_list(ctx, viewport, |list, _| {
        Ok((list.id, list.owner, list.viewport_id))
    })?
    else {
        return Ok(None);
    };
    if !reactive::is_owner_live(ctx, owner) {
        return Ok(None);
    }
    let index_value = Value::new_int(ctx.clone(), index);
    if let Some((node, signal)) = bind_existing(viewport, host, ctx, slot, index, type_id)? {
        write_slot_index(ctx, viewport, &signal, slot, index)?;
        note_cell_bound(host, driver, slot, node, index);
        return Ok(None);
    }
    if index < 0 {
        return Ok(None);
    }
    let info = node::with_list(ctx, viewport, |list, edges| {
        let parent_slot = if slot == PIN_SLOT {
            list.pin
        } else {
            Some(list.content)
        };
        let Some(parent_slot) = parent_slot else {
            return Ok(None);
        };
        let type_val = list
            .type_values
            .get(type_id as usize)
            .map(|s| edges.get(ctx, *s))
            .transpose()?
            .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
        let pool_val = if slot == PIN_SLOT {
            None
        } else {
            list.pool.map(|s| edges.get(ctx, s)).transpose()?
        };
        let pool_key = pool_key_for_type(list, type_id);
        Ok(Some((
            edges.get(ctx, list.props)?,
            edges.get(ctx, parent_slot)?,
            list.last_layout.unwrap_or_default().axis,
            type_val,
            pool_val,
            pool_key,
        )))
    })?
    .flatten();
    let Some((props, parent, axis, type_val, pool_val, pool_key)) = info else {
        return Ok(None);
    };
    let parent_id = id(host, ctx, &parent)?;
    let pool_handle = pool_val
        .as_ref()
        .map(|v| pool::from_value(ctx, v))
        .transpose()?
        .flatten();
    if let Some(pool_handle) = &pool_handle {
        let adopted = pool_handle.borrow_mut(ctx, |pool, pool_edges| {
            pool.take(&pool_key, axis, ctx, pool_edges)
        })?;
        if let Some(adopted) = adopted {
            adopted.viewport_id.set(viewport_id);
            insert_node(host, ctx, parent_id, adopted.node, None)?;
            drivers::set_attached(host, ctx, &[adopted.node], true)?;
            reactive::write(ctx, &adopted.index_signal, &index_value)?;
            let committed = node::with_list_mut(ctx, viewport, |list, edges| {
                if list.cell(slot).is_some() {
                    return Ok(false);
                }
                let index_slot = edges.push(ctx, &adopted.index_signal)?;
                let version_slot = edges.push(ctx, &adopted.version_signal)?;
                *list.cell_slot_mut(slot) = Some(SlotCell {
                    root: adopted.root,
                    viewport_id: adopted.viewport_id,
                    index: index_slot,
                    version: version_slot,
                    current_index: index,
                    version_num: 0,
                    node: adopted.node,
                    type_id,
                    attached: true,
                });
                Ok(true)
            })?
            .unwrap_or(false);
            if committed {
                note_cell_bound(host, driver, slot, adopted.node, index);
                return Ok(None);
            }
            rollback_cell(
                host,
                ctx,
                Some(adopted.root),
                Some((parent_id, adopted.node)),
            );
            return Ok(None);
        }
    }
    let render: Option<Function> = Object::from_value(props)?.get("renderItem")?;
    let Some(render) = render else {
        return Err(type_error(ctx, "expected a <List> renderItem function"));
    };
    let vacant = || {
        node::with_list(ctx, viewport, |list, _| Ok(list.cell(slot).is_none()))
            .ok()
            .flatten()
            .unwrap_or(false)
    };
    if !reactive::is_owner_live(ctx, owner) || !vacant() {
        return Ok(None);
    }
    let (scope_owner, dispose_target) = if let Some(pool_handle) = &pool_handle {
        let pool_owner = pool_handle.borrow(ctx, |p, _| Ok(p.owner()))?;
        (pool_owner.unwrap_or(owner), pool_owner)
    } else {
        (owner, Some(owner))
    };
    let mut created = None;
    let mut attached_cell = None;
    let result = reactive::with_root_under(
        ctx,
        scope_owner,
        || -> js::Result<Option<StagedCell<'js>>> {
            let root = reactive::owner_handle(ctx)?
                .ok_or_else(|| type_error(ctx, "list cell has no owner"))?;
            created = Some(root);
            if let Some(target) = dispose_target {
                reactive::dispose_with(ctx, root, target)?;
            }
            let signal = reactive::signal(ctx, &index_value)?;
            let version_signal = reactive::signal(ctx, &Value::new_int(ctx.clone(), 0))?;
            let cell_viewport_id = Rc::new(Cell::new(viewport_id));
            let compute_viewport_id = Rc::clone(&cell_viewport_id);
            let compute = bound_fn(
                ctx,
                &[signal.clone(), version_signal.clone()],
                move |ctx, _this, args, data| {
                    let host = host_from_ctx(ctx)?;
                    let previous = args
                        .first()
                        .cloned()
                        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                    host.with_current(ctx, || {
                        read_item(
                            &host,
                            ctx,
                            &data[0],
                            &data[1],
                            compute_viewport_id.get(),
                            previous,
                        )
                    })
                },
            )?;
            let memo = reactive::memo_value(ctx, &compute.into_value(), false)?;
            let cell = node::create_list_cell(host, ctx, axis)?;
            let child: Value = render.call((memo, signal.clone(), type_val))?;
            if !reactive::is_owner_live(ctx, root) || !vacant() {
                return Ok(None);
            }
            insert(
                host,
                ctx,
                cell.clone(),
                child,
                Value::new_undefined(ctx.clone()),
            )?;
            if !reactive::is_owner_live(ctx, root) || !vacant() {
                return Ok(None);
            }
            let node = id(host, ctx, &cell)?;
            insert_node(host, ctx, parent_id, node, None)?;
            attached_cell = Some((parent_id, node));
            drivers::set_attached(host, ctx, &[node], true)?;
            Ok(Some(StagedCell {
                viewport: viewport.clone(),
                viewport_id: cell_viewport_id,
                driver,
                root,
                parent: parent_id,
                index_signal: signal,
                version_signal,
                node,
                slot,
                index,
                type_id,
            }))
        },
    )?
    .1;
    if matches!(result, Ok(Some(_))) {
        return result;
    }
    rollback_cell(host, ctx, created, attached_cell);
    result
}

fn read_item<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    index_signal: &Value<'js>,
    version_signal: &Value<'js>,
    viewport_id: engine::NodeId,
    previous: Value<'js>,
) -> js::Result<Value<'js>> {
    let index_val: Value = Function::from_value(index_signal.clone())?.call(())?;
    let _: Value = Function::from_value(version_signal.clone())?.call(())?;
    let index = kernel::to_number(ctx, &index_val)?;
    if index < 0.0 {
        return Ok(previous);
    }
    let viewport = lookup(host, ctx, viewport_id)?;
    if viewport.is_null() {
        return Ok(previous);
    }
    if let Some((store_val, raw_index)) = node::with_list(ctx, &viewport, |list, edges| {
        let Some(store_slot) = list.store else {
            return Ok(None);
        };
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "index comes from the bounded integer list slot signal"
        )]
        let idx = index as u32;
        let raw_index = match &list.store_projection {
            Some(proj) => proj.get(idx as usize).copied(),
            None => Some(idx),
        };
        Ok(Some((edges.get(ctx, store_slot)?, raw_index)))
    })?
    .flatten()
    {
        if let Some(raw_index) = raw_index
            && let Some(handle) = store::from_value(ctx, &store_val)?
        {
            return Ok(store::len_and_item(ctx, &handle, raw_index)?.unwrap_or(previous));
        }
        return Ok(previous);
    }
    if let Some(page) = node::with_list(ctx, &viewport, |list, edges| {
        list.source
            .as_ref()
            .map(|source| edges.get(ctx, source.page))
            .transpose()
    })?
    .flatten()
    {
        let index = i32::from_js(ctx, index_val)?.cast_unsigned();
        return range_item(ctx, page, index, previous);
    }
    let Some((generation, items)) = node::with_list(ctx, &viewport, |list, edges| {
        Ok((
            edges.get(ctx, list.items_signal)?,
            edges.get(ctx, list.items_value)?,
        ))
    })?
    else {
        return Ok(previous);
    };
    let _: Value = Function::from_value(generation)?.call(())?;
    if items.is_null() || items.is_undefined() {
        return Ok(previous);
    }
    let length_atom = host.dom.fixed_atom(ctx, "length")?;
    let len = array_length(
        ctx,
        &items,
        &length_atom,
        MAX_VALUES,
        "<List> exceeds the item limit",
    )?;
    if index >= f64::from(len) {
        return Ok(previous);
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "index comes from the bounded integer list slot signal"
    )]
    let index = index as u32;
    get_index(ctx, &items, index)
}

pub(in crate::player::vm) fn bind_lists<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    batches: &[ListBindBatch],
) -> js::Result<()> {
    let mut staged = Vec::new();
    let result = reactive::flush_with(ctx, || -> js::Result<()> {
        for batch in batches {
            let Some(viewport_id) = host.dom.lists.borrow().get(batch.id) else {
                continue;
            };
            let viewport = lookup(host, ctx, viewport_id)?;
            if viewport.is_null() {
                continue;
            }
            let has_list =
                node::with_list(ctx, &viewport, |_, _| Ok(())).is_ok_and(|x| x.is_some());
            if !has_list {
                continue;
            }
            for &slot in &batch.retired {
                retire_cell(host, ctx, &viewport, slot)?;
            }
            if let Some(signal) = node::with_list(ctx, &viewport, |list, edges| {
                list.source
                    .as_ref()
                    .map(|source| edges.get(ctx, source.window))
                    .transpose()
            })?
            .flatten()
            {
                let window = kernel::null_object(ctx)?;
                window.set("offset", batch.window.start)?;
                window.set("limit", batch.window.end - batch.window.start)?;
                reactive::write(ctx, &signal, window.as_value())?;
            }
            for bind in
                batch
                    .binds
                    .iter()
                    .copied()
                    .chain(batch.pin_index.map(|(index, type_id)| ListSlotBind {
                        slot: PIN_SLOT,
                        index,
                        type_id,
                    }))
            {
                if let Some(cell) =
                    bind_cell(host, ctx, &viewport, bind.slot, bind.index, bind.type_id)?
                {
                    staged.push(cell);
                }
            }
            if batch.end_reached || batch.range_update.is_some() || batch.viewability.is_some() {
                let props =
                    node::with_list(ctx, &viewport, |list, edges| edges.get(ctx, list.props))?;
                if let Some(props) = props {
                    let props = Object::from_value(props)?;
                    if let Some(range) = &batch.range_update {
                        let on_range: Option<Function> = props.get("onRangeChange")?;
                        let on_prefetch: Option<Function> = props.get("onPrefetch")?;
                        if on_range.is_some() || on_prefetch.is_some() {
                            let info = range_update_to_js(ctx, range)?;
                            if let Some(cb) = on_range {
                                cb.call::<_, ()>((info.clone(),))?;
                            }
                            if let Some(cb) = on_prefetch {
                                cb.call::<_, ()>((info,))?;
                            }
                        }
                    }
                    if let Some(viewability) = &batch.viewability
                        && let Some(cb) =
                            props.get::<_, Option<Function>>("onViewableItemsChanged")?
                    {
                        let info = viewability_to_js(ctx, viewability)?;
                        cb.call::<_, ()>((info,))?;
                    }
                    if batch.end_reached
                        && let Some(callback) = props.get::<_, Option<Function>>("onEndReached")?
                    {
                        callback.call::<_, ()>(())?;
                    }
                }
            }
        }
        Ok(())
    });
    let ok = matches!(result, Ok(Ok(())));
    let pending_exception = if ok {
        None
    } else {
        ctx.has_exception().then(|| ctx.catch())
    };
    for cell_staged in staged {
        let node = cell_staged.node;
        let index_signal = cell_staged.index_signal;
        let version_signal = cell_staged.version_signal;
        if ok && reactive::is_owner_live(ctx, cell_staged.root) {
            let committed = node::with_list_mut(ctx, &cell_staged.viewport, |list, edges| {
                if list.cell(cell_staged.slot).is_some() {
                    return Ok(false);
                }
                let signal_slot = edges.push(ctx, &index_signal)?;
                let version_slot = edges.push(ctx, &version_signal)?;
                let displaced = list.cell_slot_mut(cell_staged.slot).replace(SlotCell {
                    root: cell_staged.root,
                    viewport_id: cell_staged.viewport_id,
                    index: signal_slot,
                    version: version_slot,
                    current_index: cell_staged.index,
                    version_num: 0,
                    node,
                    type_id: cell_staged.type_id,
                    attached: true,
                });
                if let Some(old) = displaced {
                    edges.remove(ctx, old.index)?;
                    edges.remove(ctx, old.version)?;
                }
                Ok(true)
            })?
            .unwrap_or(false);
            if committed {
                note_cell_bound(
                    host,
                    cell_staged.driver,
                    cell_staged.slot,
                    node,
                    cell_staged.index,
                );
                continue;
            }
        }
        rollback_cell(
            host,
            ctx,
            Some(cell_staged.root),
            Some((cell_staged.parent, node)),
        );
    }
    if let Some(exception) = pending_exception {
        return Err(ctx.throw(exception));
    }
    result?
}

pub(in crate::player::vm) fn events(
    host: &Host,
    ctx: &Ctx<'_>,
    events: &[engine::tree::list::DriverEvent],
) -> js::Result<()> {
    for &engine::tree::list::DriverEvent::Refresh { viewport } in events {
        let viewport = lookup(host, ctx, viewport)?;
        if let Some(props) =
            node::with_list(ctx, &viewport, |list, edges| edges.get(ctx, list.props))?
        {
            let callback: Option<Function> = Object::from_value(props)?.get("onRefresh")?;
            if let Some(callback) = callback {
                callback.call::<_, ()>(())?;
            }
        }
    }
    Ok(())
}

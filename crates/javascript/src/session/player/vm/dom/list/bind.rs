//! Cell binding, recycling, rollback, and driver event dispatch for `<List>`.

use std::cell::Cell;

use impasto::ui::tree::list::{DriverId, ListAxis, ListBindBatch, ListSlotBind, PIN_SLOT};

use super::super::js::{self, FromJs};
use super::super::kernel::{EdgeMut, bound_fn};
use super::super::*;
use super::parse::{range_update_to_js, viewability_to_js};
use super::pool::{self, PoolTypeKey};
use super::range::range_item;
use super::state::{ListData, SlotCell, pool_key_for_type};
use super::store;

pub(super) struct DetachedSlotCell<'js> {
    pub(super) root: reactive::Owner,
    pub(super) viewport_id: Rc<Cell<impasto::ui::NodeId>>,
    pub(super) index_val: Value<'js>,
    pub(super) version_val: Value<'js>,
    pub(super) node: impasto::ui::NodeId,
    pub(super) parent_id: impasto::ui::NodeId,
    pub(super) axis: ListAxis,
    pub(super) attached: bool,
    pub(super) pool_target: Option<(Value<'js>, PoolTypeKey)>,
}

struct PendingListNotice<'js> {
    viewport: Value<'js>,
    range_update: Option<impasto::ui::tree::list::ListRangeUpdate>,
    viewability: Option<impasto::ui::tree::list::ListViewabilityUpdate>,
    end_reached: bool,
}

struct StagedCell<'js> {
    viewport: Value<'js>,
    viewport_id: Rc<Cell<impasto::ui::NodeId>>,
    driver: DriverId,
    root: reactive::Owner,
    parent: impasto::ui::NodeId,
    index_signal: Value<'js>,
    version_signal: Value<'js>,
    node: impasto::ui::NodeId,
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
) -> js::Result<Option<(impasto::ui::NodeId, Value<'js>)>> {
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

/// Phase 1 (INSIDE `node::with_list_mut`): removes `cell.index` & `cell.version` from `edges`
/// and snapshots metadata without invoking any user JS (`onBlur` / `onCleanup` / signal listeners).
pub(super) fn take_slot_cell<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    list: &ListData,
    edges: &mut EdgeMut<'_>,
    cell: SlotCell,
) -> js::Result<DetachedSlotCell<'js>> {
    let index_val = edges.get(ctx, cell.index)?;
    let version_val = edges.get(ctx, cell.version)?;
    edges.remove(ctx, cell.index)?;
    edges.remove(ctx, cell.version)?;
    let axis = list.last_layout.unwrap_or_default().axis;
    let pool_key = pool_key_for_type(list, cell.type_id);
    let pool_target = list
        .pool
        .map(|slot| edges.get(ctx, slot))
        .transpose()?
        .map(|val| (val, pool_key));
    Ok(DetachedSlotCell {
        root: cell.root,
        viewport_id: cell.viewport_id,
        index_val,
        version_val,
        node: cell.node,
        parent_id: list.content_id,
        axis,
        attached: cell.attached,
        pool_target,
    })
}

fn record_first_err<'js>(
    ctx: &Ctx<'js>,
    first_err: &mut Option<js::Error>,
    first_exc: &mut Option<Value<'js>>,
    err: js::Error,
) {
    if first_err.is_none() {
        if ctx.has_exception() {
            *first_exc = Some(ctx.catch());
        }
        *first_err = Some(err);
    } else if ctx.has_exception() {
        drop(ctx.catch());
    }
}

/// Phase 2 (OUTSIDE any `NodeData` / `ListPoolData` borrow): executes `drivers::set_attached`,
/// `detach_node` (-> `onBlur`), `reactive::write`, `pool::put`, or `dispose_cell` (-> `onCleanup`),
/// propagating any thrown JS exception while ensuring `detached.root` never leaks.
pub(super) fn release_detached_cell<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    detached: DetachedSlotCell<'js>,
) -> js::Result<()> {
    let mut first_err: Option<js::Error> = None;
    let mut first_exc: Option<Value<'js>> = None;

    // Acquire a strong JS reference to the cell node BEFORE `detach_node` removes the parent's
    // edge slot; otherwise the cell's refcount can drop to 0 during detach before `pool.put`.
    let node_val = match lookup(host, ctx, detached.node) {
        Ok(val) => Some(val),
        Err(err) => {
            record_first_err(ctx, &mut first_err, &mut first_exc, err);
            None
        }
    };

    if detached.attached
        && let Err(err) = drivers::set_attached(host, ctx, &[detached.node], false)
    {
        record_first_err(ctx, &mut first_err, &mut first_exc, err);
    }
    if let Err(err) = detach_node(host, ctx, detached.parent_id, detached.node) {
        record_first_err(ctx, &mut first_err, &mut first_exc, err);
    }

    let mut pooled = false;
    if first_err.is_none()
        && let Some(node_val) = node_val
        && !node_val.is_null()
        && let Some((pool_val, pool_key)) = detached.pool_target
    {
        match pool::from_value(ctx, &pool_val) {
            Ok(Some(pool_handle)) => {
                if let Err(err) =
                    reactive::write(ctx, &detached.index_val, &Value::new_int(ctx.clone(), -1))
                {
                    record_first_err(ctx, &mut first_err, &mut first_exc, err);
                } else {
                    match pool_handle.borrow_mut(ctx, |pool, pool_edges| {
                        pool.put(
                            ctx,
                            pool_edges,
                            pool_key,
                            detached.axis,
                            detached.root,
                            detached.viewport_id,
                            &detached.index_val,
                            &detached.version_val,
                            &node_val,
                            detached.node,
                        )
                    }) {
                        Ok(stored) => pooled = stored,
                        Err(err) => {
                            record_first_err(ctx, &mut first_err, &mut first_exc, err);
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(err) => record_first_err(ctx, &mut first_err, &mut first_exc, err),
        }
    }

    if !pooled && let Err(err) = dispose_cell(host, ctx, Some(detached.root), None) {
        record_first_err(ctx, &mut first_err, &mut first_exc, err);
    }
    if let Some(exc) = first_exc {
        return Err(ctx.throw(exc));
    }
    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(())
}

/// Normal retirement/unmount disposal: propagates JS exceptions thrown by `onCleanup`.
pub(super) fn dispose_cell(
    host: &Host,
    ctx: &Ctx<'_>,
    root: Option<reactive::Owner>,
    attached_cell: Option<(impasto::ui::NodeId, impasto::ui::NodeId)>,
) -> js::Result<()> {
    let mut first_err: Option<js::Error> = None;
    let mut first_exc = None;
    let mut record = |err: js::Error| {
        if first_err.is_none() {
            if ctx.has_exception() {
                first_exc = Some(ctx.catch());
            }
            first_err = Some(err);
        } else if ctx.has_exception() {
            drop(ctx.catch());
        }
    };
    if let Some((parent, child)) = attached_cell {
        if let Err(err) = drivers::set_attached(host, ctx, &[child], false) {
            record(err);
        }
        if let Err(err) = detach_node(host, ctx, parent, child) {
            record(err);
        }
    }
    if let Some(root) = root
        && reactive::is_owner_live(ctx, root)
        && let Err(err) = reactive::dispose_owner(ctx, root)
    {
        record(err);
    }
    if let Some(exc) = first_exc {
        return Err(ctx.throw(exc));
    }
    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(())
}

/// Batch disposal for `<List>` unmount and `ListPool::clear`: disposes ALL items even if an earlier
/// `onCleanup` throws, stashing and re-throwing the first JS exception at the end.
pub(super) fn dispose_cells(
    host: &Host,
    ctx: &Ctx<'_>,
    roots: impl IntoIterator<Item = reactive::Owner>,
) -> js::Result<()> {
    let mut first_err: Option<js::Error> = None;
    let mut first_exc = None;
    for root in roots {
        if let Err(err) = dispose_cell(host, ctx, Some(root), None) {
            if first_err.is_none() {
                if ctx.has_exception() {
                    first_exc = Some(ctx.catch());
                }
                first_err = Some(err);
            } else if ctx.has_exception() {
                drop(ctx.catch());
            }
        }
    }
    if let Some(exc) = first_exc {
        return Err(ctx.throw(exc));
    }
    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(())
}

fn retire_cell(host: &Host, ctx: &Ctx<'_>, viewport: &Value<'_>, slot: u32) -> js::Result<()> {
    let detached = node::with_list_mut(ctx, viewport, |list, edges| {
        let Some(cell) = list.cell_slot_mut(slot).take() else {
            return Ok(None);
        };
        let mut detached = take_slot_cell(host, ctx, list, edges, cell)?;
        if slot == PIN_SLOT {
            detached.parent_id = list
                .pin
                .as_ref()
                .and_then(|pin_slot| edges.get(ctx, *pin_slot).ok())
                .and_then(|v| id(host, ctx, &v).ok())
                .unwrap_or(list.content_id);
            detached.pool_target = None;
        }
        Ok(Some(detached))
    })?
    .flatten();
    if let Some(detached) = detached {
        release_detached_cell(host, ctx, detached)?;
    }
    Ok(())
}

pub(super) fn rollback_cell(
    host: &Host,
    ctx: &Ctx<'_>,
    root: Option<reactive::Owner>,
    attached_cell: Option<(impasto::ui::NodeId, impasto::ui::NodeId)>,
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

fn note_cell_bound(host: &Host, id: DriverId, slot: u32, node: impasto::ui::NodeId, index: i32) {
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
    viewport_id: impasto::ui::NodeId,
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

fn commit_staged_cell<'js>(host: &Host, ctx: &Ctx<'js>, staged: StagedCell<'js>) -> js::Result<()> {
    let node = staged.node;
    let index_signal = staged.index_signal;
    let version_signal = staged.version_signal;
    if reactive::is_owner_live(ctx, staged.root) {
        let commit_res = node::with_list_mut(ctx, &staged.viewport, |list, edges| {
            if list.cell(staged.slot).is_some() {
                return Ok(false);
            }
            let signal_slot = edges.push(ctx, &index_signal)?;
            let version_slot = match edges.push(ctx, &version_signal) {
                Ok(slot) => slot,
                Err(err) => {
                    let _ = edges.remove(ctx, signal_slot);
                    return Err(err);
                }
            };
            let displaced = list.cell_slot_mut(staged.slot).replace(SlotCell {
                root: staged.root,
                viewport_id: staged.viewport_id,
                index: signal_slot,
                version: version_slot,
                current_index: staged.index,
                version_num: 0,
                node,
                type_id: staged.type_id,
                attached: true,
            });
            if let Some(old) = displaced {
                edges.remove(ctx, old.index)?;
                edges.remove(ctx, old.version)?;
            }
            Ok(true)
        });
        match commit_res {
            Ok(Some(true)) => {
                note_cell_bound(host, staged.driver, staged.slot, node, staged.index);
                return Ok(());
            }
            Ok(_) => {}
            Err(err) => {
                rollback_cell(host, ctx, Some(staged.root), Some((staged.parent, node)));
                return Err(err);
            }
        }
    }
    rollback_cell(host, ctx, Some(staged.root), Some((staged.parent, node)));
    Ok(())
}

fn bind_single_batch<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    batch: &ListBindBatch,
    notices: &mut Vec<PendingListNotice<'js>>,
) -> js::Result<()> {
    let Some(viewport_id) = host.dom.lists.borrow().get(batch.id) else {
        return Ok(());
    };
    let viewport = lookup(host, ctx, viewport_id)?;
    if viewport.is_null() {
        return Ok(());
    }
    let has_list = node::with_list(ctx, &viewport, |_, _| Ok(())).is_ok_and(|x| x.is_some());
    if !has_list {
        return Ok(());
    }
    let mut staged = Vec::new();
    let result = reactive::flush_with(ctx, || -> js::Result<()> {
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
        for bind in batch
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
        Ok(())
    });
    match result {
        Ok(Ok(())) => {
            for cell in staged {
                commit_staged_cell(host, ctx, cell)?;
            }
            if batch.end_reached || batch.range_update.is_some() || batch.viewability.is_some() {
                notices.push(PendingListNotice {
                    viewport,
                    range_update: batch.range_update.clone(),
                    viewability: batch.viewability.clone(),
                    end_reached: batch.end_reached,
                });
            }
            Ok(())
        }
        Ok(Err(err)) | Err(err) => {
            let pending_exc = ctx.has_exception().then(|| ctx.catch());
            for cell in staged {
                rollback_cell(host, ctx, Some(cell.root), Some((cell.parent, cell.node)));
            }
            if let Some(exc) = pending_exc {
                return Err(ctx.throw(exc));
            }
            Err(err)
        }
    }
}

fn dispatch_list_notices<'js>(
    ctx: &Ctx<'js>,
    notices: Vec<PendingListNotice<'js>>,
) -> js::Result<()> {
    for notice in notices {
        let props = node::with_list(ctx, &notice.viewport, |list, edges| {
            edges.get(ctx, list.props)
        })?;
        let Some(props) = props else {
            continue;
        };
        let props = Object::from_value(props)?;
        if let Some(range) = &notice.range_update {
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
        if let Some(viewability) = &notice.viewability
            && let Some(cb) = props.get::<_, Option<Function>>("onViewableItemsChanged")?
        {
            let info = viewability_to_js(ctx, viewability)?;
            cb.call::<_, ()>((info,))?;
        }
        if notice.end_reached
            && let Some(callback) = props.get::<_, Option<Function>>("onEndReached")?
        {
            callback.call::<_, ()>(())?;
        }
    }
    Ok(())
}

pub(in crate::session::player::vm) fn bind_lists<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    batches: &[ListBindBatch],
) -> js::Result<()> {
    let mut notices = Vec::new();
    for batch in batches {
        bind_single_batch(host, ctx, batch, &mut notices)?;
    }
    dispatch_list_notices(ctx, notices)
}

pub(in crate::session::player::vm) fn events(
    host: &Host,
    ctx: &Ctx<'_>,
    events: &[impasto::ui::tree::list::DriverEvent],
) -> js::Result<()> {
    for &impasto::ui::tree::list::DriverEvent::Refresh { viewport } in events {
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

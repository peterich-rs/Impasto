//! O(1) incremental data source for `<List>`.

use std::cell::{Cell, RefCell};

use engine::tree::list::{ListDiff, ListTypePatch};
use engine::tree::ops::Op;
use rustc_hash::FxHashMap;

use super::super::js::{self, Array, Ctx, Function, IntoJs, Object, Rest, Value};
use super::super::kernel::{self, ClassBuilder, ClassToken, EdgeSlot, InstanceHandle};
use super::super::*;
use super::node;

#[derive(Clone, Copy, Debug)]
enum StoreOp {
    Splice { at: u32, removed: u32, added: u32 },
    Move { from: u32, to: u32 },
    Update { index: u32 },
    Reset,
}

pub(super) struct ListStoreData {
    items: Cell<Option<EdgeSlot>>,
    batch_depth: Cell<u32>,
    pending: RefCell<Vec<StoreOp>>,
    subscribers: RefCell<Vec<engine::NodeId>>,
}

impl ListStoreData {
    fn items_slot(&self, ctx: &Ctx<'_>) -> js::Result<EdgeSlot> {
        self.items
            .get()
            .ok_or_else(|| type_error(ctx, "ListStore is uninitialized"))
    }
}

pub(in crate::player::vm) fn install(ctx: &Ctx<'_>) -> js::Result<()> {
    ClassBuilder::<ListStoreData>::new("ListStore")
        .getter("length", |ctx, instance| {
            instance.borrow(ctx, |store, edges| {
                let items = edges.get(ctx, store.items_slot(ctx)?)?;
                let arr = Array::from_value(items)?;
                engine::cast::u32_from_usize(arr.len()).into_js(ctx)
            })
        })
        .method("at", |ctx, instance, args| {
            let index = parse_optional_index(ctx, args.first())?;
            instance.borrow(ctx, |store, edges| {
                let items = edges.get(ctx, store.items_slot(ctx)?)?;
                let arr = Array::from_value(items)?;
                match index {
                    Some(i) if (i as usize) < arr.len() => arr.get::<Value>(i as usize),
                    _ => Ok(Value::new_undefined(ctx.clone())),
                }
            })
        })
        .method("snapshot", |ctx, instance, _| {
            instance.borrow(ctx, |store, edges| {
                let items = edges.get(ctx, store.items_slot(ctx)?)?;
                let arr = Array::from_value(items)?;
                let out = Array::new(ctx.clone())?;
                for i in 0..arr.len() {
                    out.set(i, arr.get::<Value>(i)?)?;
                }
                Ok(out.into_value())
            })
        })
        .method("reset", |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let next = args
                    .first()
                    .cloned()
                    .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                let arr = Array::from_value(next)
                    .map_err(|_| type_error(ctx, "ListStore.reset expects an array"))?;
                let len = arr.len();
                let copy = Array::new(ctx.clone())?;
                for i in 0..len {
                    copy.set(i, arr.get::<Value>(i)?)?;
                }
                instance.borrow_mut(ctx, |store, edges| {
                    let slot = store.items_slot(ctx)?;
                    edges.set(ctx, slot, copy.as_value())?;
                    store.pending.borrow_mut().push(StoreOp::Reset);
                    Ok(())
                })?;
                maybe_flush(&host, ctx, &instance)?;
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .method("insert", |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let at = parse_u32(ctx, args.first(), "ListStore.insert index")?;
                let inserted = &args[1..];
                splice_store(&host, ctx, &instance, at, 0, inserted)?;
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .method("push", |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let len = instance.borrow(ctx, |store, edges| {
                    let arr = Array::from_value(edges.get(ctx, store.items_slot(ctx)?)?)?;
                    Ok(engine::cast::u32_from_usize(arr.len()))
                })?;
                splice_store(&host, ctx, &instance, len, 0, args)?;
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .method("remove", |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let at = parse_u32(ctx, args.first(), "ListStore.remove index")?;
                let count = match args.get(1) {
                    None => 1,
                    Some(v) if v.is_undefined() || v.is_null() => 1,
                    Some(v) => parse_u32(ctx, Some(v), "ListStore.remove count")?,
                };
                splice_store(&host, ctx, &instance, at, count, &[])?;
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .method("update", |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let index = parse_u32(ctx, args.first(), "ListStore.update index")?;
                let arg = args
                    .get(1)
                    .cloned()
                    .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                apply_single_update(ctx, &instance, index, &arg)?;
                maybe_flush(&host, ctx, &instance)?;
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .method("updateMany", |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let pairs_val = args
                    .first()
                    .cloned()
                    .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                let pairs = Array::from_value(pairs_val)
                    .map_err(|_| type_error(ctx, "ListStore.updateMany expects an array"))?;
                instance.borrow(ctx, |store, _| {
                    store.batch_depth.set(store.batch_depth.get() + 1);
                    Ok(())
                })?;
                let res = (|| -> js::Result<()> {
                    for i in 0..pairs.len() {
                        let entry: Value = pairs.get(i)?;
                        if let Some(arr) = entry.as_array() {
                            let idx_val: Value = arr.get(0)?;
                            let val: Value = arr.get(1)?;
                            let index = parse_u32(ctx, Some(&idx_val), "updateMany index")?;
                            apply_single_update(ctx, &instance, index, &val)?;
                        } else {
                            let obj = Object::from_value(entry)?;
                            let idx_val: Value = obj.get("index")?;
                            let val: Value = obj.get("value")?;
                            let index = parse_u32(ctx, Some(&idx_val), "updateMany index")?;
                            apply_single_update(ctx, &instance, index, &val)?;
                        }
                    }
                    Ok(())
                })();
                instance.borrow(ctx, |store, _| {
                    store
                        .batch_depth
                        .set(store.batch_depth.get().saturating_sub(1));
                    Ok(())
                })?;
                res?;
                maybe_flush(&host, ctx, &instance)?;
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .method("move", |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let from = parse_u32(ctx, args.first(), "ListStore.move from")?;
                let to = parse_u32(ctx, args.get(1), "ListStore.move to")?;
                let moved = instance.borrow(ctx, |store, edges| {
                    let arr = Array::from_value(edges.get(ctx, store.items_slot(ctx)?)?)?;
                    let len = arr.len();
                    if (from as usize) >= len || (to as usize) >= len {
                        return Err(type_error(ctx, "ListStore.move index out of bounds"));
                    }
                    if from == to {
                        return Ok(false);
                    }
                    let item: Value = arr.get(from as usize)?;
                    if from < to {
                        for i in from..to {
                            let next: Value = arr.get((i + 1) as usize)?;
                            arr.set(i as usize, next)?;
                        }
                    } else {
                        for i in (to + 1..=from).rev() {
                            let prev: Value = arr.get((i - 1) as usize)?;
                            arr.set(i as usize, prev)?;
                        }
                    }
                    arr.set(to as usize, item)?;
                    store.pending.borrow_mut().push(StoreOp::Move { from, to });
                    Ok(true)
                })?;
                if moved {
                    maybe_flush(&host, ctx, &instance)?;
                }
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .method("batch", |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let callback = args
                    .first()
                    .cloned()
                    .and_then(|v| Function::from_value(v).ok())
                    .ok_or_else(|| type_error(ctx, "ListStore.batch expects a function"))?;
                instance.borrow(ctx, |store, _| {
                    store.batch_depth.set(store.batch_depth.get() + 1);
                    Ok(())
                })?;
                let result = callback.call::<_, Value>(());
                instance.borrow(ctx, |store, _| {
                    store
                        .batch_depth
                        .set(store.batch_depth.get().saturating_sub(1));
                    Ok(())
                })?;
                result?;
                maybe_flush(&host, ctx, &instance)?;
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .build(ctx)?;
    Ok(())
}

pub(in crate::player::vm) fn create<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    args: Rest<Value<'js>>,
) -> js::Result<Value<'js>> {
    let initial = Array::new(ctx.clone())?;
    if let Some(arg) = args.0.first()
        && !arg.is_undefined()
        && !arg.is_null()
    {
        let arr = Array::from_value(arg.clone())
            .map_err(|_| type_error(ctx, "createListStore expects an array"))?;
        for i in 0..arr.len() {
            initial.set(i, arr.get::<Value>(i)?)?;
        }
    }
    let token = ClassToken::<ListStoreData>::of(ctx)?;
    let instance = token.instantiate(
        ctx,
        ListStoreData {
            items: Cell::new(None),
            batch_depth: Cell::new(0),
            pending: RefCell::new(Vec::new()),
            subscribers: RefCell::new(Vec::new()),
        },
    )?;
    if let Some(handle) = token.instance(ctx, &instance) {
        handle.borrow_mut(ctx, |store, edges| {
            store.items.set(Some(edges.push(ctx, initial.as_value())?));
            Ok(())
        })?;
    }
    Ok(instance)
}

pub(super) fn from_value<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> js::Result<Option<InstanceHandle<ListStoreData>>> {
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    let token = ClassToken::<ListStoreData>::of(ctx)?;
    let handle = token
        .instance(ctx, value)
        .ok_or_else(|| type_error(ctx, "expected a ListStore"))?;
    Ok(Some(handle))
}

pub(super) fn subscribe(
    ctx: &Ctx<'_>,
    handle: &InstanceHandle<ListStoreData>,
    viewport_id: engine::NodeId,
) -> js::Result<()> {
    handle.borrow(ctx, |store, _| {
        let mut subs = store.subscribers.borrow_mut();
        if !subs.contains(&viewport_id) {
            subs.push(viewport_id);
        }
        Ok(())
    })
}

pub(super) fn unsubscribe(
    ctx: &Ctx<'_>,
    handle: &InstanceHandle<ListStoreData>,
    viewport_id: engine::NodeId,
) -> js::Result<()> {
    handle.borrow(ctx, |store, _| {
        store
            .subscribers
            .borrow_mut()
            .retain(|&id| id != viewport_id);
        Ok(())
    })
}

pub(super) fn len_and_item<'js>(
    ctx: &Ctx<'js>,
    handle: &InstanceHandle<ListStoreData>,
    index: u32,
) -> js::Result<Option<Value<'js>>> {
    handle.borrow(ctx, |store, edges| {
        let arr = Array::from_value(edges.get(ctx, store.items_slot(ctx)?)?)?;
        if (index as usize) < arr.len() {
            Ok(Some(arr.get::<Value>(index as usize)?))
        } else {
            Ok(None)
        }
    })
}

pub(super) fn items_array<'js>(
    ctx: &Ctx<'js>,
    handle: &InstanceHandle<ListStoreData>,
) -> js::Result<Array<'js>> {
    handle.borrow(ctx, |store, edges| {
        Array::from_value(edges.get(ctx, store.items_slot(ctx)?)?)
    })
}

fn parse_optional_index(ctx: &Ctx<'_>, value: Option<&Value<'_>>) -> js::Result<Option<u32>> {
    let Some(val) = value else {
        return Ok(None);
    };
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    let n = kernel::to_number(ctx, val)?;
    if !n.is_finite() || n.fract() != 0.0 || n < 0.0 || n > f64::from(u32::MAX) {
        return Ok(None);
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "validated integer within u32 bounds"
    )]
    Ok(Some(n as u32))
}

fn parse_u32(ctx: &Ctx<'_>, value: Option<&Value<'_>>, label: &str) -> js::Result<u32> {
    let Some(val) = value else {
        return Err(type_error(ctx, &format!("missing {label}")));
    };
    let n = kernel::to_number(ctx, val)?;
    if !n.is_finite() || n.fract() != 0.0 || !(0.0..=f64::from(u32::MAX)).contains(&n) {
        return Err(type_error(ctx, &format!("invalid {label}")));
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "validated integer within u32 bounds"
    )]
    Ok(n as u32)
}

fn splice_store<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    instance: &InstanceHandle<ListStoreData>,
    at: u32,
    removed: u32,
    inserted: &[Value<'js>],
) -> js::Result<()> {
    let changed = instance.borrow_mut(ctx, |store, edges| {
        let items_slot = store.items_slot(ctx)?;
        let arr = Array::from_value(edges.get(ctx, items_slot)?)?;
        let old_len = arr.len();
        let at_usize = at as usize;
        if at_usize > old_len {
            return Err(type_error(ctx, "ListStore splice index out of bounds"));
        }
        let actual_removed = (removed as usize).min(old_len - at_usize);
        let added = inserted.len();
        if actual_removed == 0 && added == 0 {
            return Ok(false);
        }
        let next_len = old_len - actual_removed + added;
        if next_len > MAX_VALUES {
            return Err(type_error(ctx, "<List> exceeds the item limit"));
        }
        if added > actual_removed {
            let delta = added - actual_removed;
            for i in (at_usize + actual_removed..old_len).rev() {
                let v: Value = arr.get(i)?;
                arr.set(i + delta, v)?;
            }
        } else if added < actual_removed {
            let delta = actual_removed - added;
            let trim = Array::new(ctx.clone())?;
            for i in 0..at_usize {
                trim.set(i, arr.get::<Value>(i)?)?;
            }
            for (offset, val) in inserted.iter().enumerate() {
                trim.set(at_usize + offset, val.clone())?;
            }
            for i in at_usize + actual_removed..old_len {
                trim.set(i - delta, arr.get::<Value>(i)?)?;
            }
            edges.set(ctx, items_slot, trim.as_value())?;
            store.pending.borrow_mut().push(StoreOp::Splice {
                at,
                removed: engine::cast::u32_from_usize(actual_removed),
                added: engine::cast::u32_from_usize(added),
            });
            return Ok(true);
        }
        for (offset, val) in inserted.iter().enumerate() {
            arr.set(at_usize + offset, val.clone())?;
        }
        store.pending.borrow_mut().push(StoreOp::Splice {
            at,
            removed: engine::cast::u32_from_usize(actual_removed),
            added: engine::cast::u32_from_usize(added),
        });
        Ok(true)
    })?;
    if changed {
        maybe_flush(host, ctx, instance)?;
    }
    Ok(())
}

fn apply_single_update<'js>(
    ctx: &Ctx<'js>,
    instance: &InstanceHandle<ListStoreData>,
    index: u32,
    arg: &Value<'js>,
) -> js::Result<()> {
    instance.borrow(ctx, |store, edges| {
        let arr = Array::from_value(edges.get(ctx, store.items_slot(ctx)?)?)?;
        let idx = index as usize;
        if idx >= arr.len() {
            return Err(type_error(ctx, "ListStore.update index out of bounds"));
        }
        let next = if let Some(updater) = arg.as_function() {
            let current: Value = arr.get(idx)?;
            updater.call((current, index))?
        } else {
            arg.clone()
        };
        arr.set(idx, next)?;
        store.pending.borrow_mut().push(StoreOp::Update { index });
        Ok(())
    })
}

fn maybe_flush<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    instance: &InstanceHandle<ListStoreData>,
) -> js::Result<()> {
    let (depth, ops, subs, items) = instance.borrow(ctx, |store, edges| {
        let depth = store.batch_depth.get();
        if depth > 0 {
            return Ok((depth, Vec::new(), Vec::new(), Array::new(ctx.clone())?));
        }
        let ops = std::mem::take(&mut *store.pending.borrow_mut());
        let subs = store.subscribers.borrow().clone();
        let items = Array::from_value(edges.get(ctx, store.items_slot(ctx)?)?)?;
        Ok((depth, ops, subs, items))
    })?;
    if depth > 0 || ops.is_empty() {
        return Ok(());
    }
    let start_idx = ops
        .iter()
        .rposition(|op| matches!(op, StoreOp::Reset))
        .unwrap_or(0);
    let ops = &ops[start_idx..];

    for viewport_id in subs {
        let viewport = lookup(host, ctx, viewport_id)?;
        if viewport.is_null() {
            continue;
        }
        flush_viewport(host, ctx, &viewport, &items, ops)?;
    }
    host.wants_frame.set(true);
    Ok(())
}

fn flush_viewport<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    items: &Array<'js>,
    ops: &[StoreOp],
) -> js::Result<()> {
    let props_val = node::with_list(ctx, viewport, |list, edges| edges.get(ctx, list.props))?;
    let Some(props_val) = props_val else {
        return Ok(());
    };
    let props = Object::from_value(props_val)?;
    let item_type_fn: Option<Function> = props.get("itemType")?;
    let span_fn: Option<Function> = props.get("span")?;
    let total_len = engine::cast::u32_from_usize(items.len());

    reactive::untracked(ctx, || -> js::Result<()> {
        for &op in ops {
            match op {
                StoreOp::Reset => {
                    let mut types = Vec::new();
                    let mut spans = Vec::new();
                    if item_type_fn.is_some() || span_fn.is_some() {
                        if item_type_fn.is_some() {
                            types.reserve(items.len());
                        }
                        if span_fn.is_some() {
                            spans.reserve(items.len());
                        }
                        for idx in 0..items.len() {
                            let item: Value = items.get(idx)?;
                            if let Some(tfn) = &item_type_fn {
                                let tval: Value = tfn.call((item.clone(), idx))?;
                                types.push(super::intern_type_value(ctx, viewport, &tval)?);
                            }
                            if let Some(sfn) = &span_fn {
                                let sval: Value = sfn.call((item, idx))?;
                                spans.push(super::parse_span_value(ctx, &sval)?);
                            }
                        }
                    }
                    let (driver, old_len, empty_signal) =
                        node::with_list_mut(ctx, viewport, |list, edges| {
                            let old_len = std::mem::replace(&mut list.store_len, total_len);
                            let empty_signal =
                                list.empty_signal.map(|s| edges.get(ctx, s)).transpose()?;
                            Ok((list.id, old_len, empty_signal))
                        })?
                        .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;
                    apply_driver_diff(
                        host,
                        ctx,
                        viewport,
                        driver,
                        ListDiff::Splice {
                            at: 0,
                            removed: old_len,
                            added: total_len,
                            new_len: total_len,
                        },
                    )?;
                    if item_type_fn.is_some() {
                        host.enqueue(Op::ListSetItemTypes(driver, types));
                    }
                    if span_fn.is_some() {
                        host.enqueue(Op::ListSetSpans(driver, spans));
                    }
                    if let Some(signal) = empty_signal {
                        reactive::write(
                            ctx,
                            &signal,
                            &Value::new_bool(ctx.clone(), total_len == 0),
                        )?;
                    }
                }
                StoreOp::Splice { at, removed, added } => {
                    let mut added_types = Vec::new();
                    let mut added_spans = Vec::new();
                    if item_type_fn.is_some() || span_fn.is_some() {
                        if item_type_fn.is_some() {
                            added_types.reserve(added as usize);
                        }
                        if span_fn.is_some() {
                            added_spans.reserve(added as usize);
                        }
                        for idx in at..at + added {
                            let item: Value = items.get(idx as usize)?;
                            if let Some(tfn) = &item_type_fn {
                                let tval: Value = tfn.call((item.clone(), idx))?;
                                added_types.push(super::intern_type_value(ctx, viewport, &tval)?);
                            }
                            if let Some(sfn) = &span_fn {
                                let sval: Value = sfn.call((item, idx))?;
                                added_spans.push(super::parse_span_value(ctx, &sval)?);
                            }
                        }
                    }
                    let (driver, new_len, empty_signal) =
                        node::with_list_mut(ctx, viewport, |list, edges| {
                            let new_len = list.store_len - removed + added;
                            list.store_len = new_len;
                            let empty_signal =
                                list.empty_signal.map(|s| edges.get(ctx, s)).transpose()?;
                            Ok((list.id, new_len, empty_signal))
                        })?
                        .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;
                    apply_driver_diff(
                        host,
                        ctx,
                        viewport,
                        driver,
                        ListDiff::Splice {
                            at,
                            removed,
                            added,
                            new_len,
                        },
                    )?;
                    if item_type_fn.is_some() && added > 0 {
                        host.enqueue(Op::ListPatchItemTypes(
                            driver,
                            Box::new(ListTypePatch::Splice {
                                at,
                                removed: added,
                                added: added_types,
                            }),
                        ));
                    }
                    if span_fn.is_some() && added > 0 {
                        host.enqueue(Op::ListPatchSpans(
                            driver,
                            Box::new(ListTypePatch::Splice {
                                at,
                                removed: added,
                                added: added_spans,
                            }),
                        ));
                    }
                    if let Some(signal) = empty_signal {
                        reactive::write(ctx, &signal, &Value::new_bool(ctx.clone(), new_len == 0))?;
                    }
                }
                StoreOp::Move { from, to } => {
                    let driver = node::with_list(ctx, viewport, |list, _| Ok(list.id))?
                        .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;
                    apply_driver_diff(host, ctx, viewport, driver, ListDiff::Move { from, to })?;
                }
                StoreOp::Update { index } => {
                    if item_type_fn.is_some() || span_fn.is_some() {
                        let item: Value = items.get(index as usize)?;
                        let driver = node::with_list(ctx, viewport, |list, _| Ok(list.id))?
                            .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;
                        if let Some(tfn) = &item_type_fn {
                            let tval: Value = tfn.call((item.clone(), index))?;
                            let type_id = super::intern_type_value(ctx, viewport, &tval)?;
                            host.enqueue(Op::ListPatchItemTypes(
                                driver,
                                Box::new(ListTypePatch::Set { index, type_id }),
                            ));
                        }
                        if let Some(sfn) = &span_fn {
                            let sval: Value = sfn.call((item, index))?;
                            let span = super::parse_span_value(ctx, &sval)?;
                            host.enqueue(Op::ListPatchSpans(
                                driver,
                                Box::new(ListTypePatch::Set {
                                    index,
                                    type_id: span,
                                }),
                            ));
                        }
                    }
                    let version_signals = node::with_list_mut(ctx, viewport, |list, edges| {
                        let mut targets = Vec::new();
                        let target_idx = i32::try_from(index).unwrap_or(i32::MAX);
                        for cell in list
                            .cells
                            .iter_mut()
                            .flatten()
                            .chain(list.pinned_cell.iter_mut())
                        {
                            if cell.current_index == target_idx {
                                cell.version_num = cell.version_num.wrapping_add(1);
                                targets.push((edges.get(ctx, cell.version)?, cell.version_num));
                            }
                        }
                        Ok(targets)
                    })?
                    .unwrap_or_default();
                    for (sig, ver) in version_signals {
                        reactive::write(ctx, &sig, &Value::new_int(ctx.clone(), ver))?;
                    }
                }
            }
        }
        Ok(())
    })?
}

fn apply_driver_diff<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    driver: engine::tree::list::DriverId,
    diff: ListDiff,
) -> js::Result<()> {
    let shifts = Rc::new(RefCell::new(Vec::new()));
    host.enqueue(Op::ListApplyDiff {
        id: driver,
        diff: Box::new(diff),
        shifts: Rc::clone(&shifts),
    });
    host.commit_pending()
        .map_err(|error| type_error(ctx, &error.to_string()))?;
    for (slot, index) in shifts.take() {
        let type_id = node::with_list(ctx, viewport, |list, _| {
            Ok(list.cell(slot).map_or(0, |c| c.type_id))
        })?
        .unwrap_or(0);
        if let Some((_, signal)) = super::bind_existing(viewport, host, ctx, slot, index, type_id)?
        {
            super::write_slot_index(ctx, viewport, &signal, slot, index)?;
        }
    }
    let _ = FxHashMap::<u32, u32>::default();
    Ok(())
}

//! O(1) incremental data source for `<List>`.

use std::cell::{Cell, RefCell};

use impasto::ui::tree::list::{ListDiff, ListTypePatch};
use impasto::ui::tree::ops::Op;

use super::super::js::{self, Args, Array, Ctx, Function, IntoJs, Object, Rest, This, Value};
use super::super::kernel::{self, ClassBuilder, ClassToken, EdgeSlot, InstanceHandle};
use super::super::*;
use super::diff::apply_driver_diff;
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
    subscribers: RefCell<Vec<impasto::ui::NodeId>>,
}

impl ListStoreData {
    fn items_slot(&self, ctx: &Ctx<'_>) -> js::Result<EdgeSlot> {
        self.items
            .get()
            .ok_or_else(|| type_error(ctx, "ListStore is uninitialized"))
    }
}

pub(in crate::session::player::vm) fn install(ctx: &Ctx<'_>) -> js::Result<()> {
    ClassBuilder::<ListStoreData>::new("ListStore")
        .getter("length", |ctx, instance| {
            instance.borrow(ctx, |store, edges| {
                let items = edges.get(ctx, store.items_slot(ctx)?)?;
                let arr = Array::from_value(items)?;
                impasto::ui::cast::u32_from_usize(arr.len()).into_js(ctx)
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
                    Ok(impasto::ui::cast::u32_from_usize(arr.len()))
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
                with_store_batch(&host, ctx, &instance, || {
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
                })?;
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
                    let copy_within: Function = Object::get(&arr, "copyWithin")?;
                    if from < to {
                        let _: Value =
                            copy_within.call((This(arr.clone()), from, from + 1, to + 1))?;
                    } else {
                        let _: Value = copy_within.call((This(arr.clone()), to + 1, to, from))?;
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
                with_store_batch(&host, ctx, &instance, || {
                    let _: Value = callback.call(())?;
                    Ok(())
                })?;
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .build(ctx)?;
    Ok(())
}

pub(in crate::session::player::vm) fn create<'js>(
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
    viewport_id: impasto::ui::NodeId,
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
    viewport_id: impasto::ui::NodeId,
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

pub(super) fn eval_filter<'js>(
    ctx: &Ctx<'js>,
    filter_fn: &Function<'js>,
    item: Value<'js>,
    raw_idx: usize,
) -> js::Result<bool> {
    let result: Value = filter_fn.call((item, raw_idx))?;
    kernel::to_bool(ctx, &result)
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
        let splice: Function = Object::get(&arr, "splice")?;
        let mut splice_args = Args::new(ctx.clone(), 2 + added);
        splice_args.this(arr.clone())?;
        splice_args.push_arg(at)?;
        splice_args.push_arg(actual_removed)?;
        for val in inserted {
            splice_args.push_arg(val.clone())?;
        }
        let _: Value = splice.call_arg(splice_args)?;
        store.pending.borrow_mut().push(StoreOp::Splice {
            at,
            removed: impasto::ui::cast::u32_from_usize(actual_removed),
            added: impasto::ui::cast::u32_from_usize(added),
        });
        Ok(true)
    })?;
    if changed {
        maybe_flush(host, ctx, instance)?;
    }
    Ok(())
}

fn with_store_batch<'js, R>(
    host: &Host,
    ctx: &Ctx<'js>,
    instance: &InstanceHandle<ListStoreData>,
    body: impl FnOnce() -> js::Result<R>,
) -> js::Result<R> {
    instance.borrow(ctx, |store, _| {
        store.batch_depth.set(store.batch_depth.get() + 1);
        Ok(())
    })?;
    let res = body();
    let depth_after = instance.borrow(ctx, |store, _| {
        let next = store.batch_depth.get().saturating_sub(1);
        store.batch_depth.set(next);
        Ok(next)
    });
    let depth_after = match depth_after {
        Ok(d) => d,
        Err(err) => return if res.is_err() { res } else { Err(err) },
    };
    if depth_after == 0 {
        match res {
            Ok(val) => {
                maybe_flush(host, ctx, instance)?;
                Ok(val)
            }
            Err(primary_err) => {
                let primary_exc = ctx.has_exception().then(|| ctx.catch());
                if maybe_flush(host, ctx, instance).is_err() && ctx.has_exception() {
                    drop(ctx.catch());
                }
                if let Some(exc) = primary_exc {
                    return Err(ctx.throw(exc));
                }
                Err(primary_err)
            }
        }
    } else {
        res
    }
}

fn apply_single_update<'js>(
    ctx: &Ctx<'js>,
    instance: &InstanceHandle<ListStoreData>,
    index: u32,
    arg: &Value<'js>,
) -> js::Result<()> {
    let idx = index as usize;
    let current = instance.borrow(ctx, |store, edges| {
        let arr = Array::from_value(edges.get(ctx, store.items_slot(ctx)?)?)?;
        if idx >= arr.len() {
            return Err(type_error(ctx, "ListStore.update index out of bounds"));
        }
        if arg.is_function() {
            Ok(Some(arr.get::<Value>(idx)?))
        } else {
            Ok(None)
        }
    })?;
    let next = if let Some(updater) = arg.as_function() {
        let current = current.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
        updater.call((current, index))?
    } else {
        arg.clone()
    };
    instance.borrow(ctx, |store, edges| {
        let arr = Array::from_value(edges.get(ctx, store.items_slot(ctx)?)?)?;
        if idx >= arr.len() {
            return Err(type_error(ctx, "ListStore.update index out of bounds"));
        }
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

    let mut first_err: Option<js::Error> = None;
    let mut first_exc: Option<Value<'js>> = None;
    for viewport_id in subs {
        let viewport = lookup(host, ctx, viewport_id)?;
        if viewport.is_null() {
            continue;
        }
        if let Err(err) = flush_viewport(host, ctx, &viewport, &items, ops) {
            if first_err.is_none() {
                if ctx.has_exception() {
                    first_exc = Some(ctx.catch());
                }
                first_err = Some(err);
            } else if ctx.has_exception() {
                drop(ctx.catch());
            }
            let _ = node::with_list_mut(ctx, &viewport, |list, _| {
                list.store_dirty = true;
                Ok(())
            });
        }
    }
    host.wants_frame.set(true);
    if let Some(exc) = first_exc {
        return Err(ctx.throw(exc));
    }
    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(())
}

fn flush_viewport<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    items: &Array<'js>,
    ops: &[StoreOp],
) -> js::Result<()> {
    let state = node::with_list(ctx, viewport, |list, edges| {
        let props_val = edges.get(ctx, list.props)?;
        let filter_fn = list
            .store_filter
            .map(|slot| edges.get(ctx, slot))
            .transpose()?
            .and_then(|v| Function::from_value(v).ok());
        Ok((
            props_val,
            list.store_projection.is_some(),
            filter_fn,
            list.store_initialized,
            list.store_dirty,
        ))
    })?;
    let Some((props_val, has_projection, filter_fn, store_initialized, store_dirty)) = state else {
        return Ok(());
    };
    if !store_initialized {
        return Ok(());
    }
    let effective_ops: &[StoreOp] = if store_dirty { &[StoreOp::Reset] } else { ops };
    let props = Object::from_value(props_val)?;
    let item_type_fn: Option<Function> = props.get("itemType")?;
    let span_fn: Option<Function> = props.get("span")?;

    if has_projection && let Some(filter_fn) = filter_fn {
        flush_filtered_viewport(
            host,
            ctx,
            viewport,
            items,
            effective_ops,
            &filter_fn,
            &item_type_fn,
            &span_fn,
        )?;
        let _ = node::with_list_mut(ctx, viewport, |list, _| {
            list.store_dirty = false;
            Ok(())
        });
        return Ok(());
    }

    let total_len = impasto::ui::cast::u32_from_usize(items.len());
    reactive::untracked(ctx, || -> js::Result<()> {
        for &op in effective_ops {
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
                            list.store_raw_len = total_len;
                            list.store_epoch = list.store_epoch.wrapping_add(1);
                            if item_type_fn.is_some() {
                                list.last_item_types.clone_from(&types);
                            }
                            if span_fn.is_some() {
                                list.last_spans.clone_from(&spans);
                            }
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
                            list.store_raw_len = new_len;
                            list.store_epoch = list.store_epoch.wrapping_add(1);
                            if item_type_fn.is_some() {
                                list.last_item_types.clear();
                            }
                            if span_fn.is_some() {
                                list.last_spans.clear();
                            }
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
                    let driver = node::with_list_mut(ctx, viewport, |list, _| {
                        list.store_epoch = list.store_epoch.wrapping_add(1);
                        Ok(list.id)
                    })?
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
                        list.store_epoch = list.store_epoch.wrapping_add(1);
                        if item_type_fn.is_some() {
                            list.last_item_types.clear();
                        }
                        if span_fn.is_some() {
                            list.last_spans.clear();
                        }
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
    })??;
    let _ = node::with_list_mut(ctx, viewport, |list, _| {
        list.store_dirty = false;
        Ok(())
    });
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "explicitly passes decoded viewport callbacks and ops"
)]
fn flush_filtered_viewport<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    items: &Array<'js>,
    ops: &[StoreOp],
    filter_fn: &Function<'js>,
    item_type_fn: &Option<Function<'js>>,
    span_fn: &Option<Function<'js>>,
) -> js::Result<()> {
    reactive::untracked(ctx, || -> js::Result<()> {
        if ops.iter().all(|op| matches!(op, StoreOp::Update { .. })) {
            if ops.len() == 1
                && let StoreOp::Update { index } = ops[0]
            {
                let _ = flush_filtered_update(
                    host,
                    ctx,
                    viewport,
                    items,
                    index,
                    filter_fn,
                    item_type_fn,
                    span_fn,
                )?;
                return Ok(());
            }
            let mut seen = Vec::<u32>::with_capacity(ops.len());
            for &op in ops {
                if let StoreOp::Update { index } = op
                    && !seen.contains(&index)
                {
                    seen.push(index);
                    if flush_filtered_update(
                        host,
                        ctx,
                        viewport,
                        items,
                        index,
                        filter_fn,
                        item_type_fn,
                        span_fn,
                    )? {
                        break;
                    }
                }
            }
            return Ok(());
        }
        if ops.len() == 1
            && let StoreOp::Splice { at, removed, added } = ops[0]
        {
            return flush_filtered_splice(
                host,
                ctx,
                viewport,
                items,
                at,
                removed,
                added,
                filter_fn,
                item_type_fn,
                span_fn,
            );
        }
        rescan_filtered_viewport(host, ctx, viewport, items, filter_fn, item_type_fn, span_fn)
    })?
}

fn rescan_if_filtered<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    items: &Array<'js>,
    item_type_fn: &Option<Function<'js>>,
    span_fn: &Option<Function<'js>>,
) -> js::Result<()> {
    let active_filter = node::with_list(ctx, viewport, |list, edges| {
        if list.store_projection.is_none() {
            return Ok(None);
        }
        Ok(list
            .store_filter
            .map(|slot| edges.get(ctx, slot))
            .transpose()?
            .and_then(|v| Function::from_value(v).ok()))
    })?
    .flatten();
    if let Some(filter_fn) = active_filter {
        rescan_filtered_viewport(
            host,
            ctx,
            viewport,
            items,
            &filter_fn,
            item_type_fn,
            span_fn,
        )?;
    }
    Ok(())
}

fn rescan_filtered_viewport<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    items: &Array<'js>,
    filter_fn: &Function<'js>,
    item_type_fn: &Option<Function<'js>>,
    span_fn: &Option<Function<'js>>,
) -> js::Result<()> {
    let scan_len = items.len();
    let mut next_proj = Vec::new();
    let mut types = Vec::new();
    let mut spans = Vec::new();
    for raw_idx in 0..scan_len {
        if raw_idx.is_multiple_of(64) && host.past_deadline() {
            return Err(host.runtime.extension().throw_interrupted(ctx));
        }
        if raw_idx >= items.len() {
            break;
        }
        let item: Value = items.get(raw_idx)?;
        if eval_filter(ctx, filter_fn, item.clone(), raw_idx)? {
            let proj_idx = next_proj.len();
            next_proj.push(impasto::ui::cast::u32_from_usize(raw_idx));
            if let Some(tfn) = item_type_fn {
                let tval: Value = tfn.call((item.clone(), proj_idx))?;
                types.push(super::intern_type_value(ctx, viewport, &tval)?);
            }
            if let Some(sfn) = span_fn {
                let sval: Value = sfn.call((item, proj_idx))?;
                spans.push(super::parse_span_value(ctx, &sval)?);
            }
        }
    }
    let total_raw = impasto::ui::cast::u32_from_usize(items.len());
    let before = next_proj.len();
    next_proj.retain(|&r| r < total_raw);
    if next_proj.len() < before {
        types.truncate(next_proj.len());
        spans.truncate(next_proj.len());
    }
    let new_len = impasto::ui::cast::u32_from_usize(next_proj.len());
    let (driver, old_len, empty_signal) = node::with_list_mut(ctx, viewport, |list, edges| {
        let old_len = std::mem::replace(&mut list.store_len, new_len);
        list.store_raw_len = total_raw;
        list.store_projection = Some(next_proj);
        list.store_epoch = list.store_epoch.wrapping_add(1);
        if item_type_fn.is_some() {
            list.last_item_types.clone_from(&types);
        }
        if span_fn.is_some() {
            list.last_spans.clone_from(&spans);
        }
        let empty_signal = list.empty_signal.map(|s| edges.get(ctx, s)).transpose()?;
        Ok((list.id, old_len, empty_signal))
    })?
    .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;
    if old_len > 0 || new_len > 0 {
        apply_driver_diff(
            host,
            ctx,
            viewport,
            driver,
            ListDiff::Splice {
                at: 0,
                removed: old_len,
                added: new_len,
                new_len,
            },
        )?;
    }
    if item_type_fn.is_some() {
        host.enqueue(Op::ListSetItemTypes(driver, types));
    }
    if span_fn.is_some() {
        host.enqueue(Op::ListSetSpans(driver, spans));
    }
    if let Some(signal) = empty_signal {
        reactive::write(ctx, &signal, &Value::new_bool(ctx.clone(), new_len == 0))?;
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "incremental filtered splice avoids intermediate struct overhead"
)]
fn flush_filtered_splice<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    items: &Array<'js>,
    at: u32,
    removed: u32,
    added: u32,
    filter_fn: &Function<'js>,
    item_type_fn: &Option<Function<'js>>,
    span_fn: &Option<Function<'js>>,
) -> js::Result<()> {
    let (epoch_before, p_start_hint) = node::with_list(ctx, viewport, |list, _| {
        let p_start = list
            .store_projection
            .as_deref()
            .map_or(0, |proj| proj.partition_point(|&r| r < at));
        Ok((list.store_epoch, p_start))
    })?
    .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;

    let mut matched_added = Vec::new();
    let mut added_types = Vec::new();
    let mut added_spans = Vec::new();
    for raw_idx in at..at.saturating_add(added) {
        if ((raw_idx - at) as usize).is_multiple_of(64) && host.past_deadline() {
            return Err(host.runtime.extension().throw_interrupted(ctx));
        }
        if (raw_idx as usize) >= items.len() {
            break;
        }
        let item: Value = items.get(raw_idx as usize)?;
        if eval_filter(ctx, filter_fn, item.clone(), raw_idx as usize)? {
            let proj_idx = p_start_hint + matched_added.len();
            matched_added.push(raw_idx);
            if let Some(tfn) = item_type_fn {
                let tval: Value = tfn.call((item.clone(), proj_idx))?;
                added_types.push(super::intern_type_value(ctx, viewport, &tval)?);
            }
            if let Some(sfn) = span_fn {
                let sval: Value = sfn.call((item, proj_idx))?;
                added_spans.push(super::parse_span_value(ctx, &sval)?);
            }
        }
    }

    let reentrant = node::with_list(ctx, viewport, |list, _| {
        Ok(list.store_epoch != epoch_before || list.store_projection.is_none())
    })?
    .unwrap_or(true);
    if reentrant {
        return rescan_if_filtered(host, ctx, viewport, items, item_type_fn, span_fn);
    }

    let (driver, p_start_u32, p_removed, matched_len, new_len, empty_signal) =
        node::with_list_mut(ctx, viewport, |list, edges| {
            let proj = list
                .store_projection
                .as_mut()
                .ok_or_else(|| type_error(ctx, "missing list projection"))?;
            let p_start = proj.partition_point(|&r| r < at);
            let p_end = proj.partition_point(|&r| r < at.saturating_add(removed));
            let p_removed = impasto::ui::cast::u32_from_usize(p_end - p_start);
            let matched_len = impasto::ui::cast::u32_from_usize(matched_added.len());
            let delta = i64::from(added) - i64::from(removed);
            if delta != 0 {
                for r in &mut proj[p_end..] {
                    *r = u32::try_from(i64::from(*r) + delta)
                        .map_err(|_| type_error(ctx, "<List> projection index overflow"))?;
                }
            }
            proj.splice(p_start..p_end, matched_added);
            let new_len = impasto::ui::cast::u32_from_usize(proj.len());
            list.store_raw_len = list.store_raw_len.saturating_sub(removed) + added;
            list.store_len = new_len;
            list.store_epoch = list.store_epoch.wrapping_add(1);
            if item_type_fn.is_some() {
                list.last_item_types.clear();
            }
            if span_fn.is_some() {
                list.last_spans.clear();
            }
            let empty_signal = list.empty_signal.map(|s| edges.get(ctx, s)).transpose()?;
            Ok((
                list.id,
                impasto::ui::cast::u32_from_usize(p_start),
                p_removed,
                matched_len,
                new_len,
                empty_signal,
            ))
        })?
        .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;

    if p_removed == 0 && matched_len == 0 {
        return Ok(());
    }
    apply_driver_diff(
        host,
        ctx,
        viewport,
        driver,
        ListDiff::Splice {
            at: p_start_u32,
            removed: p_removed,
            added: matched_len,
            new_len,
        },
    )?;
    if item_type_fn.is_some() && matched_len > 0 {
        host.enqueue(Op::ListPatchItemTypes(
            driver,
            Box::new(ListTypePatch::Splice {
                at: p_start_u32,
                removed: matched_len,
                added: added_types,
            }),
        ));
    }
    if span_fn.is_some() && matched_len > 0 {
        host.enqueue(Op::ListPatchSpans(
            driver,
            Box::new(ListTypePatch::Splice {
                at: p_start_u32,
                removed: matched_len,
                added: added_spans,
            }),
        ));
    }
    if let Some(signal) = empty_signal {
        reactive::write(ctx, &signal, &Value::new_bool(ctx.clone(), new_len == 0))?;
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "incremental filtered update avoids intermediate struct overhead"
)]
fn flush_filtered_update<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    items: &Array<'js>,
    raw_idx: u32,
    filter_fn: &Function<'js>,
    item_type_fn: &Option<Function<'js>>,
    span_fn: &Option<Function<'js>>,
) -> js::Result<bool> {
    let (epoch_before, search_pos) = node::with_list(ctx, viewport, |list, _| {
        let pos = list
            .store_projection
            .as_deref()
            .map(|proj| proj.binary_search(&raw_idx));
        Ok((list.store_epoch, pos))
    })?
    .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;
    let Some(search_pos) = search_pos else {
        return Ok(false);
    };
    let tentative_p_idx = match search_pos {
        Ok(idx) | Err(idx) => idx,
    };

    let item: Value = items.get(raw_idx as usize)?;
    let now_matches = eval_filter(ctx, filter_fn, item.clone(), raw_idx as usize)?;
    let next_type = if now_matches && let Some(tfn) = item_type_fn {
        let tval: Value = tfn.call((item.clone(), tentative_p_idx))?;
        Some(super::intern_type_value(ctx, viewport, &tval)?)
    } else {
        None
    };
    let next_span = if now_matches && let Some(sfn) = span_fn {
        let sval: Value = sfn.call((item, tentative_p_idx))?;
        Some(super::parse_span_value(ctx, &sval)?)
    } else {
        None
    };

    let reentrant = node::with_list(ctx, viewport, |list, _| {
        Ok(list.store_epoch != epoch_before || list.store_projection.is_none())
    })?
    .unwrap_or(true);
    if reentrant {
        rescan_if_filtered(host, ctx, viewport, items, item_type_fn, span_fn)?;
        return Ok(true);
    }

    enum UpdateAction<'js> {
        Noop,
        Refresh {
            driver: impasto::ui::tree::list::DriverId,
            p_idx: u32,
            version_signals: Vec<(Value<'js>, i32)>,
        },
        Remove {
            driver: impasto::ui::tree::list::DriverId,
            p_idx: u32,
            new_len: u32,
            empty_signal: Option<Value<'js>>,
        },
        Insert {
            driver: impasto::ui::tree::list::DriverId,
            insert_pos: u32,
            new_len: u32,
            empty_signal: Option<Value<'js>>,
        },
    }

    let action = node::with_list_mut(ctx, viewport, |list, edges| {
        let proj = list
            .store_projection
            .as_mut()
            .ok_or_else(|| type_error(ctx, "missing list projection"))?;
        match (proj.binary_search(&raw_idx), now_matches) {
            (Ok(p_idx), true) => {
                list.store_epoch = list.store_epoch.wrapping_add(1);
                if next_type.is_some() {
                    list.last_item_types.clear();
                }
                if next_span.is_some() {
                    list.last_spans.clear();
                }
                let p_idx_u32 = impasto::ui::cast::u32_from_usize(p_idx);
                let target_idx = i32::try_from(p_idx_u32).unwrap_or(i32::MAX);
                let mut version_signals = Vec::new();
                for cell in list
                    .cells
                    .iter_mut()
                    .flatten()
                    .chain(list.pinned_cell.iter_mut())
                {
                    if cell.current_index == target_idx {
                        cell.version_num = cell.version_num.wrapping_add(1);
                        version_signals.push((edges.get(ctx, cell.version)?, cell.version_num));
                    }
                }
                Ok(UpdateAction::Refresh {
                    driver: list.id,
                    p_idx: p_idx_u32,
                    version_signals,
                })
            }
            (Ok(p_idx), false) => {
                proj.remove(p_idx);
                let new_len = impasto::ui::cast::u32_from_usize(proj.len());
                list.store_len = new_len;
                list.store_epoch = list.store_epoch.wrapping_add(1);
                if item_type_fn.is_some() {
                    list.last_item_types.clear();
                }
                if span_fn.is_some() {
                    list.last_spans.clear();
                }
                let empty_signal = list.empty_signal.map(|s| edges.get(ctx, s)).transpose()?;
                Ok(UpdateAction::Remove {
                    driver: list.id,
                    p_idx: impasto::ui::cast::u32_from_usize(p_idx),
                    new_len,
                    empty_signal,
                })
            }
            (Err(insert_pos), true) => {
                proj.insert(insert_pos, raw_idx);
                let new_len = impasto::ui::cast::u32_from_usize(proj.len());
                list.store_len = new_len;
                list.store_epoch = list.store_epoch.wrapping_add(1);
                if item_type_fn.is_some() {
                    list.last_item_types.clear();
                }
                if span_fn.is_some() {
                    list.last_spans.clear();
                }
                let empty_signal = list.empty_signal.map(|s| edges.get(ctx, s)).transpose()?;
                Ok(UpdateAction::Insert {
                    driver: list.id,
                    insert_pos: impasto::ui::cast::u32_from_usize(insert_pos),
                    new_len,
                    empty_signal,
                })
            }
            (Err(_), false) => Ok(UpdateAction::Noop),
        }
    })?
    .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;

    match action {
        UpdateAction::Noop => {}
        UpdateAction::Refresh {
            driver,
            p_idx,
            version_signals,
        } => {
            if let Some(type_id) = next_type {
                host.enqueue(Op::ListPatchItemTypes(
                    driver,
                    Box::new(ListTypePatch::Set {
                        index: p_idx,
                        type_id,
                    }),
                ));
            }
            if let Some(span) = next_span {
                host.enqueue(Op::ListPatchSpans(
                    driver,
                    Box::new(ListTypePatch::Set {
                        index: p_idx,
                        type_id: span,
                    }),
                ));
            }
            for (sig, ver) in version_signals {
                reactive::write(ctx, &sig, &Value::new_int(ctx.clone(), ver))?;
            }
        }
        UpdateAction::Remove {
            driver,
            p_idx,
            new_len,
            empty_signal,
        } => {
            apply_driver_diff(
                host,
                ctx,
                viewport,
                driver,
                ListDiff::Splice {
                    at: p_idx,
                    removed: 1,
                    added: 0,
                    new_len,
                },
            )?;
            if let Some(signal) = empty_signal {
                reactive::write(ctx, &signal, &Value::new_bool(ctx.clone(), new_len == 0))?;
            }
        }
        UpdateAction::Insert {
            driver,
            insert_pos,
            new_len,
            empty_signal,
        } => {
            apply_driver_diff(
                host,
                ctx,
                viewport,
                driver,
                ListDiff::Splice {
                    at: insert_pos,
                    removed: 0,
                    added: 1,
                    new_len,
                },
            )?;
            if let Some(type_id) = next_type {
                host.enqueue(Op::ListPatchItemTypes(
                    driver,
                    Box::new(ListTypePatch::Set {
                        index: insert_pos,
                        type_id,
                    }),
                ));
            }
            if let Some(span) = next_span {
                host.enqueue(Op::ListPatchSpans(
                    driver,
                    Box::new(ListTypePatch::Set {
                        index: insert_pos,
                        type_id: span,
                    }),
                ));
            }
            if let Some(signal) = empty_signal {
                reactive::write(ctx, &signal, &Value::new_bool(ctx.clone(), new_len == 0))?;
            }
        }
    }
    Ok(false)
}

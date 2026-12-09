//! Raw QuickJS list bindings and the stable cell pool.

use std::collections::VecDeque;
use std::num::NonZeroU16;

use crate::tree::list::{
    DriverId, ListAxis, ListBindBatch, ListDiff, ListLayout, ListNodes, PIN_SLOT,
};
use rustc_hash::{FxHashMap, FxHashSet};

use super::*;

struct SlotCell {
    index: raw::Edge,
    node: crate::NodeId,
    attached: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum KeyId {
    Atom(qjs::JSAtom),
    BigInt(qjs::JSAtom),
    Number(u64),
    Value(i32, u64),
}

enum ItemKey {
    Atom(raw::AtomEdge),
    BigInt(raw::AtomEdge),
    Number(u64),
    Value(KeyId, raw::Edge),
}

impl ItemKey {
    fn id(&self) -> KeyId {
        match self {
            Self::Atom(atom) => KeyId::Atom(atom.raw()),
            Self::BigInt(atom) => KeyId::BigInt(atom.raw()),
            Self::Number(bits) => KeyId::Number(*bits),
            Self::Value(id, _) => *id,
        }
    }
}

pub(super) struct ListData {
    id: DriverId,
    owner: reactive::Owner,
    releases: Weak<RefCell<Vec<DriverId>>>,
    props: raw::Edge,
    content: raw::Edge,
    stack: crate::NodeId,
    pin: Option<raw::Edge>,
    pinned_cell: Option<SlotCell>,
    items_signal: raw::Edge,
    items_value: raw::Edge,
    items_gen: i32,
    empty_signal: Option<raw::Edge>,
    keys: Vec<ItemKey>,
    last_layout: Option<ListLayout>,
    cells: Vec<Option<SlotCell>>,
}

impl ListData {
    pub(super) fn mark(&self, mark: qjs::JS_MarkFunc) {
        self.props.mark(mark);
        self.content.mark(mark);
        self.items_signal.mark(mark);
        self.items_value.mark(mark);
        if let Some(signal) = &self.empty_signal {
            signal.mark(mark);
        }
        if let Some(pin) = &self.pin {
            pin.mark(mark);
        }
        for cell in self.cells.iter().flatten().chain(&self.pinned_cell) {
            cell.index.mark(mark);
        }
        for key in &self.keys {
            if let ItemKey::Value(_, edge) = key {
                edge.mark(mark);
            }
        }
    }

    fn cell(&self, slot: u32) -> Option<&SlotCell> {
        if slot == PIN_SLOT {
            self.pinned_cell.as_ref()
        } else {
            self.cells.get(slot as usize)?.as_ref()
        }
    }

    fn cell_slot_mut(&mut self, slot: u32) -> &mut Option<SlotCell> {
        if slot == PIN_SLOT {
            &mut self.pinned_cell
        } else {
            let slot = slot as usize;
            if self.cells.len() <= slot {
                self.cells.resize_with(slot + 1, || None);
            }
            &mut self.cells[slot]
        }
    }
}

fn bind_existing(
    list: &RefCell<ListData>,
    host: &Host,
    ctx: &Ctx<'_>,
    slot: u32,
    index: i32,
) -> rquickjs::Result<Option<(crate::NodeId, raw::Edge)>> {
    let (node, signal, was_attached) = {
        let list = list.borrow();
        let Some(cell) = list.cell(slot) else {
            return Ok(None);
        };
        (cell.node, cell.index.clone(), cell.attached)
    };
    let attached = index >= 0;
    if was_attached != attached {
        drivers::set_attached(host, ctx, &[node], attached)?;
        if let Some(cell) = list.borrow_mut().cell_slot_mut(slot).as_mut()
            && cell.node == node
        {
            cell.attached = attached;
        }
    }
    Ok(Some((node, signal)))
}

impl Drop for ListData {
    fn drop(&mut self) {
        if let Some(releases) = self.releases.upgrade() {
            releases.borrow_mut().push(self.id);
        }
    }
}

#[derive(Default)]
pub(super) struct ListIndex {
    slots: Vec<Option<(DriverId, crate::NodeId)>>,
}

impl ListIndex {
    fn insert(&mut self, driver: DriverId, node: crate::NodeId) -> rquickjs::Result<()> {
        let index = driver.index as usize;
        if index >= self.slots.len() {
            self.slots
                .try_reserve(index + 1 - self.slots.len())
                .map_err(|_| rquickjs::Error::Allocation)?;
            self.slots.resize(index + 1, None);
        }
        self.slots[index] = Some((driver, node));
        Ok(())
    }

    fn get(&self, driver: DriverId) -> Option<crate::NodeId> {
        let (current, node) = self.slots.get(driver.index as usize).copied().flatten()?;
        (current == driver).then_some(node)
    }

    pub(super) fn remove(&mut self, driver: DriverId) {
        if self.get(driver).is_some() {
            self.slots[driver.index as usize] = None;
        }
    }
}

fn extra<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    content: &Value<'js>,
    props: &Object<'js>,
    name: &'static str,
    axis: ListAxis,
) -> rquickjs::Result<Option<(crate::NodeId, Option<Value<'js>>)>> {
    if !props.contains_key(name)? {
        return Ok(None);
    }
    let context = raw::Context::from_ctx(ctx);
    let wrapper = context.owned(node::create_list_cell(host, context, axis)?)?;
    let wrapper = context.wrap(ctx, wrapper.raw());
    let enabled = if name == "empty" {
        Some(reactive::signal(ctx, &Value::new_bool(ctx.clone(), false))?)
    } else {
        None
    };
    let slot = if let Some(enabled) = &enabled {
        bound(
            host,
            ctx,
            vec![props.clone().into_value(), enabled.clone()],
            move |ctx, This(data), _| {
                let data = Array::from_js(&ctx, data)?;
                let enabled: Function = data.get(1)?;
                if enabled.call::<_, bool>(())? {
                    data.get::<Object>(0)?.get(name)
                } else {
                    Ok(Value::new_undefined(ctx))
                }
            },
        )?
    } else {
        bound(
            host,
            ctx,
            props.clone().into_value(),
            move |ctx, This(props), _| Object::from_js(&ctx, props)?.get(name),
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

fn read_layout<'js>(props: &Object<'js>) -> rquickjs::Result<ListLayout> {
    let horizontal = match props.get::<_, Option<String>>("axis")?.as_deref() {
        Some(axis) => axis == "horizontal",
        None => props.get::<_, Option<bool>>("horizontal")?.unwrap_or(false),
    };
    let gap = props.get::<_, Option<f32>>("gap")?.unwrap_or_default();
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
        rtl: props.get::<_, Option<bool>>("rtl")?.unwrap_or(false),
        ..ListLayout::default()
    })
}

pub(super) fn create<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    props: Value<'js>,
) -> rquickjs::Result<Value<'js>> {
    let props = Object::from_js(ctx, props)?;
    let owner = reactive::owner_handle(ctx)?
        .ok_or_else(|| type_error(ctx, "<List> needs a reactive owner"))?;
    let viewport = node::create(host, ctx, Tag::Scroll, String::new())?;
    let content = node::create(host, ctx, Tag::View, String::new())?;
    let viewport_id = id(host, ctx, &viewport)?;
    let content_id = id(host, ctx, &content)?;
    host.enqueue(Op::SetListContent(content_id));
    let axis = read_layout(&props)?.axis;
    let scroll_props = bound(
        host,
        ctx,
        props.clone().into_value(),
        |ctx, This(props), _| {
            let props = Object::from_js(&ctx, props)?;
            let axis: Option<String> = props.get("axis")?;
            let horizontal = match axis.as_deref() {
                Some(axis) => axis == "horizontal",
                None => props.get::<_, Option<bool>>("horizontal")?.unwrap_or(false),
            };
            let projected = Object::new_proto(ctx.clone(), None)?;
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
                        | "renderItem"
                        | "onEndReached"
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
                    let obj = Object::new_proto(ctx.clone(), None)?;
                    obj.set("accept", "always")?;
                    obj.into_value()
                } else if physics
                    .as_string()
                    .and_then(|s| s.to_string().ok())
                    .as_deref()
                    == Some("bouncing")
                {
                    let obj = Object::new_proto(ctx.clone(), None)?;
                    obj.set("overscroll", "rubber")?;
                    obj.set("accept", "always")?;
                    obj.into_value()
                } else if physics.is_object() && !physics.is_array() && !physics.is_function() {
                    let source = Object::from_value(physics.clone())?;
                    let accept: Value = source.get("accept")?;
                    if accept.is_undefined() || accept.is_null() {
                        let copy = Object::new_proto(ctx.clone(), None)?;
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
    let style = Object::new_proto(ctx.clone(), None)?;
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
        node::set_list(
            host,
            &viewport,
            ListData {
                id: driver,
                owner,
                releases: Rc::downgrade(&host.dom.list_releases),
                props: raw::Edge::new(props.as_value()),
                content: raw::Edge::new(&content),
                stack: stack_id,
                pin: None,
                pinned_cell: None,
                items_signal: raw::Edge::new(&items_signal),
                items_value: raw::Edge::new(&undefined),
                items_gen: 0,
                empty_signal: empty_signal.as_ref().map(raw::Edge::new),
                keys: Vec::new(),
                last_layout: None,
                cells: Vec::new(),
            },
        );
        host.dom.lists.borrow_mut().insert(driver, viewport_id)?;
        let cleanup = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
            let host = host_from_ctx(&ctx)?;
            host.dom.lists.borrow_mut().remove(driver);
            host.enqueue(Op::ListRelease(driver));
            Ok::<_, rquickjs::Error>(())
        })?;
        reactive::on_cleanup(ctx, &cleanup)?;
        let run = bound(host, ctx, viewport.clone(), update)?;
        reactive::render_effect(ctx, &run)?;
        Ok(stack)
    })();
    if result.is_err() {
        host.dom.lists.borrow_mut().remove(driver);
        host.enqueue(Op::ListRelease(driver));
    }
    result
}

fn ensure_pin(host: &Host, ctx: &Ctx<'_>, list: &RefCell<ListData>) -> rquickjs::Result<()> {
    let (driver, stack) = {
        let list = list.borrow();
        if list.pin.is_some() {
            return Ok(());
        }
        (list.id, list.stack)
    };
    let pin = node::create(host, ctx, Tag::View, String::new())?;
    let style = Object::new_proto(ctx.clone(), None)?;
    style.set("position", "absolute")?;
    style.set("top", 0)?;
    style.set("left", 0)?;
    style.set("pointerEvents", "box-none")?;
    protocol::set_prop(host, ctx, &pin, "style", style.into_value())?;
    let pin_id = id(host, ctx, &pin)?;
    insert_node(host, raw::Context::from_ctx(ctx), stack, pin_id, None)?;
    let displaced = list.borrow_mut().pin.replace(raw::Edge::new(&pin));
    drop(displaced);
    host.enqueue(Op::ListSetPin(driver, pin_id));
    Ok(())
}

#[expect(
    unsafe_code,
    reason = "value stays rooted while reading its tag and payload"
)]
fn item_key(context: raw::Context<'_>, value: &Value<'_>) -> rquickjs::Result<ItemKey> {
    // SAFETY: value stays rooted while reading its tag and payload.
    let tag = unsafe {
        if qjs::JS_IsBigInt(value.as_raw()) {
            return Ok(ItemKey::BigInt(context.atom(value.as_raw())?.into_edge()));
        }
        qjs::JS_VALUE_GET_NORM_TAG(value.as_raw())
    };
    Ok(match tag {
        qjs::JS_TAG_STRING => ItemKey::Atom(context.atom(value.as_raw())?.into_edge()),
        qjs::JS_TAG_INT | qjs::JS_TAG_FLOAT64 => {
            let number = context.number(value.as_raw())?;
            ItemKey::Number(if number == 0.0 {
                0
            } else if number.is_nan() {
                f64::NAN.to_bits()
            } else {
                number.to_bits()
            })
        }
        _ => {
            // SAFETY: the tag distinguishes immediate payloads from refcounted pointers.
            let bits = unsafe {
                if qjs::JS_VALUE_HAS_REF_COUNT(value.as_raw()) {
                    qjs::JS_VALUE_GET_PTR(value.as_raw()).addr() as u64
                } else {
                    u64::from(qjs::JS_VALUE_GET_INT(value.as_raw()).cast_unsigned())
                }
            };
            ItemKey::Value(KeyId::Value(tag, bits), raw::Edge::new(value))
        }
    })
}

fn diff_keys(previous: &[ItemKey], next: &[ItemKey]) -> Option<ListDiff> {
    let same = |(left, right): (&ItemKey, &ItemKey)| left.id() == right.id();
    let prefix = previous
        .iter()
        .zip(next)
        .take_while(|&(left, right)| same((left, right)))
        .count();
    if prefix == previous.len() && prefix == next.len() {
        return None;
    }
    let suffix = previous[prefix..]
        .iter()
        .rev()
        .zip(next[prefix..].iter().rev())
        .take_while(|&(left, right)| same((left, right)))
        .count();
    let old_end = previous.len() - suffix;
    let new_end = next.len() - suffix;
    let u32 = crate::cast::u32_from_usize;
    let splice = ListDiff::Splice {
        at: u32(prefix),
        removed: u32(old_end - prefix),
        added: u32(new_end - prefix),
        new_len: u32(next.len()),
    };
    if old_end == prefix || new_end == prefix {
        return Some(splice);
    }
    let mut available = FxHashMap::<_, VecDeque<_>>::default();
    for (index, key) in previous.iter().enumerate().take(old_end).skip(prefix) {
        available.entry(key.id()).or_default().push_back(u32(index));
    }
    let middle: Vec<_> = next[prefix..new_end]
        .iter()
        .map(|key| {
            available
                .get_mut(&key.id())
                .and_then(VecDeque::pop_front)
                .unwrap_or(u32::MAX)
        })
        .collect();
    if middle.iter().all(|&index| index == u32::MAX) {
        return Some(splice);
    }
    Some(ListDiff::Map {
        old_indices: (0..u32(prefix))
            .chain(middle)
            .chain(u32(old_end)..u32(previous.len()))
            .collect(),
    })
}

fn update<'js>(
    ctx: Ctx<'js>,
    This(viewport): This<Value<'js>>,
    _: Rest<Value<'js>>,
) -> rquickjs::Result<Value<'js>> {
    let host = host_from_ctx(&ctx)?;
    let list =
        node::list(&host, &viewport).ok_or_else(|| type_error(&ctx, "expected a List viewport"))?;
    let props = Object::from_value(list.borrow().props.value(&ctx))?;
    let context = raw::Context::from_ctx(&ctx);
    let layout = read_layout(&props)?;
    layout
        .validate()
        .map_err(|_| type_error(&ctx, "invalid list layout"))?;
    let estimate = props
        .get::<_, Option<f32>>("estimatedItemHeight")?
        .unwrap_or(44.0);
    let overscan = props.get::<_, Option<i32>>("overscan")?.unwrap_or(4);
    let blocked = props.get::<_, Option<bool>>("refreshing")?.unwrap_or(false);
    let pull = !blocked && props.get::<_, Option<Function>>("onRefresh")?.is_some();
    let items: Option<Array> = props.get("items")?;
    let key: Option<Function> = props.get("key")?;
    let mut sticky = Vec::new();
    if let Some(indices) = props.get::<_, Option<Array>>("stickyIndices")? {
        let len = array_len(
            &ctx,
            &indices,
            MAX_VALUES,
            "<List> stickyIndices exceeds the item limit",
        )?;
        sticky.reserve(len);
        for index in 0..len {
            sticky.push(indices.get::<u32>(index)?);
        }
    }
    let mut keys = Vec::new();
    if let Some(items) = &items {
        let len = array_len(&ctx, items, MAX_VALUES, "<List> exceeds the item limit")?;
        keys.reserve(len);
        let mut seen = FxHashSet::default();
        reactive::untracked(&ctx, || -> rquickjs::Result<()> {
            for index in 0..len {
                if index.is_multiple_of(64) && host.past_deadline() {
                    return Err(host.runtime.extension().throw_interrupted(&ctx));
                }
                let item: Value = items.get(index)?;
                let value = if let Some(key) = &key {
                    key.call((item, index))?
                } else {
                    item
                };
                let entry = item_key(context, &value)?;
                if key.is_some() {
                    if matches!(entry, ItemKey::Value(..)) {
                        return Err(context
                            .type_error("<List> key must return a string, number, or bigint"));
                    }
                    if !seen.insert(entry.id()) {
                        return Err(context.type_error("duplicate <List> key"));
                    }
                }
                keys.push(entry);
            }
            Ok(())
        })??;
    }
    if !sticky.is_empty() {
        ensure_pin(&host, &ctx, list)?;
    }
    let empty = keys.is_empty();
    let (driver, diff, layout_changed, previous_keys) = {
        let mut list = list.borrow_mut();
        let diff = diff_keys(&list.keys, &keys);
        let previous_keys = std::mem::replace(&mut list.keys, keys);
        let layout_changed = list.last_layout.replace(layout) != Some(layout);
        (list.id, diff, layout_changed, previous_keys)
    };
    drop(previous_keys);
    host.enqueue(Op::ListSetPull(id(&host, &ctx, &viewport)?, pull));
    if layout_changed {
        host.enqueue(Op::ListConfigureLayout {
            id: driver,
            layout: Box::new(layout),
        });
    }
    host.enqueue(Op::ListConfigure {
        id: driver,
        config: Box::new(crate::tree::ops::ListConfiguration {
            estimate,
            overscan,
            blocked,
        }),
    });
    host.enqueue(Op::ListSetSticky(driver, sticky));
    reactive::untracked(&ctx, || -> rquickjs::Result<()> {
        if let Some(diff) = diff {
            let shifts = Rc::new(RefCell::new(Vec::new()));
            host.enqueue(Op::ListApplyDiff {
                id: driver,
                diff: Box::new(diff),
                shifts: Rc::clone(&shifts),
            });
            host.commit_pending()
                .map_err(|error| context.type_error(&error.to_string()))?;
            for (slot, index) in shifts.take() {
                let existing = bind_existing(list, &host, &ctx, slot, index)?;
                if let Some((_, signal)) = existing {
                    reactive::write(
                        &ctx,
                        &signal.value(&ctx),
                        &Value::new_int(ctx.clone(), index),
                    )?;
                }
            }
        }
        let items = items.map_or_else(|| Value::new_undefined(ctx.clone()), Array::into_value);
        let items = raw::Edge::new(&items);
        let (signal, generation, empty_signal, previous_items) = {
            let mut list = list.borrow_mut();
            let previous_items = std::mem::replace(&mut list.items_value, items);
            list.items_gen = list.items_gen.wrapping_add(1);
            (
                list.items_signal.clone(),
                list.items_gen,
                list.empty_signal.clone(),
                previous_items,
            )
        };
        drop(previous_items);
        reactive::write(
            &ctx,
            &signal.value(&ctx),
            &Value::new_int(ctx.clone(), generation),
        )?;
        if let Some(signal) = empty_signal {
            reactive::write(
                &ctx,
                &signal.value(&ctx),
                &Value::new_bool(ctx.clone(), empty),
            )?;
        }
        Ok(())
    })??;
    host.wants_frame.set(true);
    ().into_js(&ctx)
}

#[expect(
    unsafe_code,
    reason = "this turn keeps the primary context locked throughout the batch"
)]
pub(in crate::js::player::vm) fn bind_lists<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    batches: &[ListBindBatch],
) -> rquickjs::Result<()> {
    let context = raw::Context::from_ctx(ctx);
    // SAFETY: this turn keeps the primary context locked throughout the batch.
    unsafe {
        reactive::with_raw_renderer(context.cx, |renderer| {
            let mut staged = Vec::new();
            let result = renderer
                .flush_with(|| {
                    for batch in batches {
                        let Some(viewport) = host.dom.lists.borrow().get(batch.id) else {
                            continue;
                        };
                        let viewport = lookup(host, ctx, viewport)?;
                        let Some(list) = node::list(host, &viewport) else {
                            continue;
                        };
                        for (slot, index) in batch
                            .binds
                            .iter()
                            .copied()
                            .chain(batch.pin_index.map(|index| (PIN_SLOT, index)))
                        {
                            if let Some(cell) =
                                bind_cell(host, ctx, &renderer, &viewport, list, slot, index)?
                            {
                                staged.push(cell);
                            }
                        }
                        if batch.end_reached {
                            let props = list.borrow().props.clone();
                            let callback: Option<Function> =
                                Object::from_value(props.value(ctx))?.get("onEndReached")?;
                            if let Some(callback) = callback {
                                callback.call::<_, ()>(())?;
                            }
                        }
                    }
                    Ok(())
                })
                .and_then(|result| result);
            let exception = context.exception();
            for staged in staged {
                let node = staged.cell.node;
                if result.is_ok()
                    && renderer.is_owner_live(staged.root)
                    && let Some(list) = node::list(host, &staged.viewport)
                    && list.borrow().cell(staged.slot).is_none()
                {
                    let displaced = list
                        .borrow_mut()
                        .cell_slot_mut(staged.slot)
                        .replace(staged.cell);
                    drop(displaced);
                    note_cell_bound(host, staged.driver, staged.slot, node, staged.index);
                } else {
                    rollback_cell(
                        host,
                        ctx,
                        &renderer,
                        Some(staged.root),
                        Some((staged.parent, node)),
                    );
                }
            }
            if let Some(exception) = exception {
                context.restore_exception(exception);
            }
            result
        })
    }
    .ok_or(rquickjs::Error::Unknown)?
}

pub(in crate::js::player::vm) fn events(
    host: &Host,
    ctx: &Ctx<'_>,
    events: &[crate::tree::list::DriverEvent],
) -> rquickjs::Result<()> {
    for &crate::tree::list::DriverEvent::Refresh { viewport } in events {
        let viewport = lookup(host, ctx, viewport)?;
        if let Some(list) = node::list(host, &viewport) {
            let props = list.borrow().props.clone();
            let callback: Option<Function> =
                Object::from_value(props.value(ctx))?.get("onRefresh")?;
            if let Some(callback) = callback {
                callback.call::<_, ()>(())?;
            }
        }
    }
    Ok(())
}

struct StagedCell<'js> {
    viewport: Value<'js>,
    driver: DriverId,
    root: reactive::Owner,
    parent: crate::NodeId,
    cell: SlotCell,
    slot: u32,
    index: i32,
}

fn rollback_cell(
    host: &Host,
    ctx: &Ctx<'_>,
    renderer: &reactive::RawRenderer<'_>,
    root: Option<reactive::Owner>,
    attached_cell: Option<(crate::NodeId, crate::NodeId)>,
) {
    let context = raw::Context::from_ctx(ctx);
    let exception = context.exception();
    if let Some((parent, child)) = attached_cell {
        if drivers::set_attached(host, ctx, &[child], false).is_err() {
            drop(context.exception());
        }
        if detach_node(host, context, parent, child).is_err() {
            drop(context.exception());
        }
    }
    if let Some(root) = root
        && renderer.is_owner_live(root)
        && renderer.dispose_owner(root).is_err()
    {
        drop(context.exception());
    }
    if let Some(exception) = exception {
        context.restore_exception(exception);
    }
}

fn note_cell_bound(host: &Host, id: DriverId, slot: u32, node: crate::NodeId, index: i32) {
    if let Ok(index) = u32::try_from(index) {
        host.enqueue(Op::ListNoteCellBound {
            id,
            slot,
            node,
            index,
        });
    }
}

#[expect(
    unsafe_code,
    reason = "the signal and integer are live in this renderer frame"
)]
fn bind_cell<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    renderer: &reactive::RawRenderer<'_>,
    viewport: &Value<'js>,
    list: &RefCell<ListData>,
    slot: u32,
    index: i32,
) -> rquickjs::Result<Option<StagedCell<'js>>> {
    let context = raw::Context::from_ctx(ctx);
    let (driver, owner) = {
        let list = list.borrow();
        (list.id, list.owner)
    };
    if !renderer.is_owner_live(owner) {
        return Ok(None);
    }
    let index_value = qjs::JS_NewFloat64(f64::from(index));
    let existing = bind_existing(list, host, ctx, slot, index)?;
    if let Some((node, signal)) = existing {
        // SAFETY: the signal and integer are live in this renderer frame.
        unsafe { renderer.write(signal.raw(), index_value)? };
        note_cell_bound(host, driver, slot, node, index);
        return Ok(None);
    }
    if index < 0 {
        return Ok(None);
    }
    let (props, parent, axis) = {
        let list = list.borrow();
        let parent = if slot == PIN_SLOT {
            list.pin.as_ref()
        } else {
            Some(&list.content)
        };
        let Some(parent) = parent else {
            return Ok(None);
        };
        (
            list.props.clone(),
            parent.clone(),
            list.last_layout.unwrap_or_default().axis,
        )
    };
    let render = context.get(props.raw(), host.dom.fixed_atom("renderItem"))?;
    if !context.is_function(render.raw()) {
        return Err(context.type_error("expected a <List> renderItem function"));
    }
    let vacant = || list.borrow().cell(slot).is_none();
    if !renderer.is_owner_live(owner) || !vacant() {
        return Ok(None);
    }
    let mut created = None;
    let mut attached_cell = None;
    let result = renderer
        .with_root_under(owner, || {
            let root = renderer
                .owner_handle()
                .ok_or_else(|| context.type_error("list cell has no owner"))?;
            created = Some(root);
            renderer.dispose_with(root, owner)?;
            // SAFETY: the integer is live in this renderer frame.
            let signal = context.owned(unsafe { renderer.signal(index_value) })?;
            let compute = context.function(read_item, 0, &mut [signal.raw(), viewport.as_raw()])?;
            // SAFETY: compute is a rooted callable in the renderer context.
            let memo = context.owned(unsafe { renderer.memo(compute.raw(), false) })?;
            let cell = context.owned(node::create_list_cell(host, context, axis)?)?;
            let child = context.call(
                render.raw(),
                qjs::JS_UNDEFINED,
                &mut [memo.raw(), signal.raw()],
            )?;
            if !renderer.is_owner_live(root) || !vacant() {
                return Ok(None);
            }
            insert_raw(
                host,
                context,
                renderer,
                cell.raw(),
                child.raw(),
                qjs::JS_UNDEFINED,
            )?;
            if !renderer.is_owner_live(root) || !vacant() {
                return Ok(None);
            }
            let node = node::raw_id(host, context, cell.raw())?;
            let parent = node::raw_id(host, context, parent.raw())?;
            insert_node(host, context, parent, node, None)?;
            attached_cell = Some((parent, node));
            drivers::set_attached(host, ctx, &[node], true)?;
            Ok(Some(StagedCell {
                viewport: viewport.clone(),
                driver,
                root,
                parent,
                cell: SlotCell {
                    index: signal.into_edge(),
                    node,
                    attached: true,
                },
                slot,
                index,
            }))
        })
        .and_then(|(_, result)| result);
    if matches!(result, Ok(Some(_))) {
        return result;
    }
    rollback_cell(host, ctx, renderer, created, attached_cell);
    result
}

#[expect(
    unsafe_code,
    reason = "the memo owns two captures and lends its arguments for this call"
)]
unsafe extern "C" fn read_item(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
    _magic: c_int,
    data: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the memo owns two captures and lends its arguments for this call.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            let context = frame.context;
            let previous = || Ok(context.dup(frame.arg(0)));
            let index = context.call(*data, qjs::JS_UNDEFINED, &mut [])?;
            let index = context.number(index.raw())?;
            if index < 0.0 {
                return previous();
            }
            let Some((generation, items)) = context.local(|ctx| {
                let viewport = context.wrap(ctx, *data.add(1));
                let list = node::list(frame.host, &viewport)?.borrow();
                Some((list.items_signal.clone(), list.items_value.clone()))
            }) else {
                return previous();
            };
            context.call(generation.raw(), qjs::JS_UNDEFINED, &mut [])?;
            if context.is_nullish(items.raw()) {
                return previous();
            }
            let len = context.array_length(
                items.raw(),
                frame.host.dom.fixed_atom("length"),
                MAX_VALUES,
                c"<List> exceeds the item limit",
            )?;
            if index >= f64::from(len) {
                return previous();
            }
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "index comes from the bounded integer list slot signal"
            )]
            let index = index as u32;
            Ok(context.index(items.raw(), index)?.take())
        })
    }
}

//! Safe QuickJS list bindings and the stable cell pool.

use std::collections::VecDeque;
use std::num::NonZeroU16;

use engine::tree::list::{
    DriverId, ListAxis, ListBindBatch, ListDiff, ListLayout, ListNodes, PIN_SLOT,
};
use rustc_hash::{FxHashMap, FxHashSet};

use super::js::{self, FromJs};
use super::kernel::{AtomId, EdgeMut, EdgeSlot, GcAtom, ValueIdentity, bound_fn};
use super::*;

struct SlotCell {
    index: EdgeSlot,
    node: engine::NodeId,
    attached: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum KeyId {
    Atom(AtomId),
    BigInt(AtomId),
    Number(u64),
    Value(ValueIdentity),
}

enum ItemKey {
    Atom(GcAtom),
    BigInt(GcAtom),
    Number(u64),
    Value(ValueIdentity, EdgeSlot),
}

impl ItemKey {
    fn id(&self) -> KeyId {
        match self {
            Self::Atom(atom) => KeyId::Atom(atom.id()),
            Self::BigInt(atom) => KeyId::BigInt(atom.id()),
            Self::Number(bits) => KeyId::Number(*bits),
            Self::Value(id, _) => KeyId::Value(*id),
        }
    }

    fn release(self, edges: &mut EdgeMut<'_>, ctx: &Ctx<'_>) -> js::Result<()> {
        if let Self::Value(_, slot) = self {
            edges.remove(ctx, slot)?;
        }
        Ok(())
    }
}

pub(super) struct ListData {
    id: DriverId,
    owner: reactive::Owner,
    releases: Weak<RefCell<Vec<DriverId>>>,
    props: EdgeSlot,
    content: EdgeSlot,
    stack: engine::NodeId,
    pin: Option<EdgeSlot>,
    pinned_cell: Option<SlotCell>,
    items_signal: EdgeSlot,
    items_value: EdgeSlot,
    items_gen: i32,
    empty_signal: Option<EdgeSlot>,
    keys: Vec<ItemKey>,
    last_layout: Option<ListLayout>,
    cells: Vec<Option<SlotCell>>,
}

impl ListData {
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

impl Drop for ListData {
    fn drop(&mut self) {
        if let Some(releases) = self.releases.upgrade() {
            releases.borrow_mut().push(self.id);
        }
    }
}

#[derive(Default)]
pub(super) struct ListIndex {
    slots: Vec<Option<(DriverId, engine::NodeId)>>,
}

impl ListIndex {
    fn insert(&mut self, driver: DriverId, node: engine::NodeId) -> js::Result<()> {
        let index = driver.index as usize;
        if index >= self.slots.len() {
            self.slots
                .try_reserve(index + 1 - self.slots.len())
                .map_err(|_| js::Error::Allocation)?;
            self.slots.resize(index + 1, None);
        }
        self.slots[index] = Some((driver, node));
        Ok(())
    }

    fn get(&self, driver: DriverId) -> Option<engine::NodeId> {
        let (current, node) = self.slots.get(driver.index as usize).copied().flatten()?;
        (current == driver).then_some(node)
    }

    pub(super) fn remove(&mut self, driver: DriverId) {
        if self.get(driver).is_some() {
            self.slots[driver.index as usize] = None;
        }
    }
}

fn bind_existing<'js>(
    viewport: &Value<'js>,
    host: &Host,
    ctx: &Ctx<'js>,
    slot: u32,
    index: i32,
) -> js::Result<Option<(engine::NodeId, Value<'js>)>> {
    let found = node::with_list(ctx, viewport, |list, edges| {
        let Some(cell) = list.cell(slot) else {
            return Ok(None);
        };
        let signal = edges.get(ctx, cell.index)?;
        Ok(Some((cell.node, signal, cell.attached)))
    })?
    .flatten();
    let Some((node, signal, was_attached)) = found else {
        return Ok(None);
    };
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

fn read_layout<'js>(props: &Object<'js>) -> js::Result<ListLayout> {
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
) -> js::Result<Value<'js>> {
    let props = Object::from_js(ctx, props)?;
    let owner = reactive::owner_handle(ctx)?
        .ok_or_else(|| type_error(ctx, "<List> needs a reactive owner"))?;
    let viewport = node::create(host, ctx, Tag::Scroll, String::new())?;
    let content = node::create(host, ctx, Tag::View, String::new())?;
    let viewport_id = id(host, ctx, &viewport)?;
    let content_id = id(host, ctx, &content)?;
    host.enqueue(Op::SetListContent(content_id));
    let axis = read_layout(&props)?.axis;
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
            Ok(ListData {
                id: driver,
                owner,
                releases: Rc::downgrade(&host.dom.list_releases),
                props: edges.push(ctx, props.as_value())?,
                content: edges.push(ctx, &content)?,
                stack: stack_id,
                pin: None,
                pinned_cell: None,
                items_signal: edges.push(ctx, &items_signal)?,
                items_value: edges.push(ctx, &undefined)?,
                items_gen: 0,
                empty_signal: empty_slot,
                keys: Vec::new(),
                last_layout: None,
                cells: Vec::new(),
            })
        })?;
        host.dom.lists.borrow_mut().insert(driver, viewport_id)?;
        let cleanup = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
            let host = host_from_ctx(&ctx)?;
            host.dom.lists.borrow_mut().remove(driver);
            host.enqueue(Op::ListRelease(driver));
            Ok::<_, js::Error>(())
        })?;
        reactive::on_cleanup(ctx, &cleanup)?;
        let run = bound_fn(ctx, &[viewport], |ctx, _this, _args, data| {
            let host = host_from_ctx(ctx)?;
            let viewport = data.first().cloned().ok_or(js::Error::Unknown)?;
            host.with_current(ctx, || update(&host, ctx, &viewport))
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

enum ParsedKey {
    Atom(GcAtom),
    BigInt(GcAtom),
    Number(u64),
    Value(ValueIdentity),
}

fn parse_key(ctx: &Ctx<'_>, value: &Value<'_>) -> js::Result<ParsedKey> {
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

enum StagedKey<'js> {
    Atom(GcAtom),
    BigInt(GcAtom),
    Number(u64),
    Value(ValueIdentity, Value<'js>),
}

impl StagedKey<'_> {
    fn id(&self) -> KeyId {
        match self {
            Self::Atom(atom) => KeyId::Atom(atom.id()),
            Self::BigInt(atom) => KeyId::BigInt(atom.id()),
            Self::Number(bits) => KeyId::Number(*bits),
            Self::Value(id, _) => KeyId::Value(*id),
        }
    }

    fn into_item_key(self, ctx: &Ctx<'_>, edges: &mut EdgeMut<'_>) -> js::Result<ItemKey> {
        Ok(match self {
            Self::Atom(atom) => ItemKey::Atom(atom),
            Self::BigInt(atom) => ItemKey::BigInt(atom),
            Self::Number(bits) => ItemKey::Number(bits),
            Self::Value(id, value) => ItemKey::Value(id, edges.push(ctx, &value)?),
        })
    }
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
    let u32 = engine::cast::u32_from_usize;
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

fn update<'js>(host: &Host, ctx: &Ctx<'js>, viewport: &Value<'js>) -> js::Result<Value<'js>> {
    let props_val = node::with_list(ctx, viewport, |list, edges| edges.get(ctx, list.props))?
        .ok_or_else(|| type_error(ctx, "expected a List viewport"))?;
    let props = Object::from_value(props_val)?;
    let layout = read_layout(&props)?;
    layout
        .validate()
        .map_err(|_| type_error(ctx, "invalid list layout"))?;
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
    let mut staged_keys = Vec::new();
    if let Some(items) = &items {
        let len = array_len(ctx, items, MAX_VALUES, "<List> exceeds the item limit")?;
        staged_keys.reserve(len);
        let mut seen = FxHashSet::default();
        reactive::untracked(ctx, || -> js::Result<()> {
            for index in 0..len {
                if index.is_multiple_of(64) && host.past_deadline() {
                    return Err(host.runtime.extension().throw_interrupted(ctx));
                }
                let item: Value = items.get(index)?;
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
            Ok(())
        })??;
    }
    if !sticky.is_empty() {
        ensure_pin(host, ctx, viewport)?;
    }
    let empty = staged_keys.is_empty();
    let (driver, diff, layout_changed) = node::with_list_mut(ctx, viewport, |list, edges| {
        let mut keys = Vec::with_capacity(staged_keys.len());
        for staged in staged_keys {
            keys.push(staged.into_item_key(ctx, edges)?);
        }
        let diff = diff_keys(&list.keys, &keys);
        let previous_keys = std::mem::replace(&mut list.keys, keys);
        for old in previous_keys {
            old.release(edges, ctx)?;
        }
        let layout_changed = list.last_layout.replace(layout) != Some(layout);
        Ok((list.id, diff, layout_changed))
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
        }),
    });
    host.enqueue(Op::ListSetSticky(driver, sticky));
    reactive::untracked(ctx, || -> js::Result<()> {
        if let Some(diff) = diff {
            let shifts = Rc::new(RefCell::new(Vec::new()));
            host.enqueue(Op::ListApplyDiff {
                id: driver,
                diff: Box::new(diff),
                shifts: Rc::clone(&shifts),
            });
            host.commit_pending()
                .map_err(|error| type_error(ctx, &error.to_string()))?;
            for (slot, index) in shifts.take() {
                let existing = bind_existing(viewport, host, ctx, slot, index)?;
                if let Some((_, signal)) = existing {
                    reactive::write(ctx, &signal, &Value::new_int(ctx.clone(), index))?;
                }
            }
        }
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
        Ok(())
    })??;
    host.wants_frame.set(true);
    ().into_js(ctx)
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
            for (slot, index) in batch
                .binds
                .iter()
                .copied()
                .chain(batch.pin_index.map(|index| (PIN_SLOT, index)))
            {
                if let Some(cell) = bind_cell(host, ctx, &viewport, slot, index)? {
                    staged.push(cell);
                }
            }
            if batch.end_reached {
                let props =
                    node::with_list(ctx, &viewport, |list, edges| edges.get(ctx, list.props))?;
                if let Some(props) = props {
                    let callback: Option<Function> =
                        Object::from_value(props)?.get("onEndReached")?;
                    if let Some(callback) = callback {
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
        if ok && reactive::is_owner_live(ctx, cell_staged.root) {
            let committed = node::with_list_mut(ctx, &cell_staged.viewport, |list, edges| {
                if list.cell(cell_staged.slot).is_some() {
                    return Ok(false);
                }
                let signal_slot = edges.push(ctx, &index_signal)?;
                let displaced = list.cell_slot_mut(cell_staged.slot).replace(SlotCell {
                    index: signal_slot,
                    node,
                    attached: true,
                });
                if let Some(old) = displaced {
                    edges.remove(ctx, old.index)?;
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

struct StagedCell<'js> {
    viewport: Value<'js>,
    driver: DriverId,
    root: reactive::Owner,
    parent: engine::NodeId,
    index_signal: Value<'js>,
    node: engine::NodeId,
    slot: u32,
    index: i32,
}

fn rollback_cell(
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
) -> js::Result<Option<StagedCell<'js>>> {
    let Some((driver, owner)) =
        node::with_list(ctx, viewport, |list, _| Ok((list.id, list.owner)))?
    else {
        return Ok(None);
    };
    if !reactive::is_owner_live(ctx, owner) {
        return Ok(None);
    }
    let index_value = Value::new_int(ctx.clone(), index);
    if let Some((node, signal)) = bind_existing(viewport, host, ctx, slot, index)? {
        reactive::write(ctx, &signal, &index_value)?;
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
        Ok(Some((
            edges.get(ctx, list.props)?,
            edges.get(ctx, parent_slot)?,
            list.last_layout.unwrap_or_default().axis,
        )))
    })?
    .flatten();
    let Some((props, parent, axis)) = info else {
        return Ok(None);
    };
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
    let mut created = None;
    let mut attached_cell = None;
    let result =
        reactive::with_root_under(ctx, owner, || -> js::Result<Option<StagedCell<'js>>> {
            let root = reactive::owner_handle(ctx)?
                .ok_or_else(|| type_error(ctx, "list cell has no owner"))?;
            created = Some(root);
            reactive::dispose_with(ctx, root, owner)?;
            let signal = reactive::signal(ctx, &index_value)?;
            let compute = bound_fn(
                ctx,
                &[signal.clone(), viewport.clone()],
                |ctx, _this, args, data| {
                    let host = host_from_ctx(ctx)?;
                    let previous = args
                        .first()
                        .cloned()
                        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                    host.with_current(ctx, || read_item(&host, ctx, &data[0], &data[1], previous))
                },
            )?;
            let memo = reactive::memo_value(ctx, &compute.into_value(), false)?;
            let cell = node::create_list_cell(host, ctx, axis)?;
            let child: Value = render.call((memo, signal.clone()))?;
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
            let parent_id = id(host, ctx, &parent)?;
            insert_node(host, ctx, parent_id, node, None)?;
            attached_cell = Some((parent_id, node));
            drivers::set_attached(host, ctx, &[node], true)?;
            Ok(Some(StagedCell {
                viewport: viewport.clone(),
                driver,
                root,
                parent: parent_id,
                index_signal: signal,
                node,
                slot,
                index,
            }))
        })?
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
    viewport: &Value<'js>,
    previous: Value<'js>,
) -> js::Result<Value<'js>> {
    let index_val: Value = Function::from_value(index_signal.clone())?.call(())?;
    let index = kernel::to_number(ctx, &index_val)?;
    if index < 0.0 {
        return Ok(previous);
    }
    let Some((generation, items)) = node::with_list(ctx, viewport, |list, edges| {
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

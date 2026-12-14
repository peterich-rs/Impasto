//! Safe QuickJS list bindings and the stable cell pool.
mod pool;
mod range;
mod store;
use pool::PoolTypeKey;
use range::{RangeSource, diff_window_keys, range_item, range_source};

use std::cell::Cell;
use std::collections::VecDeque;
use std::num::NonZeroU16;

use engine::tree::list::{
    DriverId, ListAlign, ListAnimationConfig, ListAxis, ListBindBatch, ListDiff, ListLayout,
    ListLayoutMode, ListNodes, ListRangeUpdate, ListSeparator, ListSlotBind, ListViewabilityConfig,
    ListViewabilityUpdate, PIN_SLOT,
};
use rustc_hash::{FxHashMap, FxHashSet};

use super::js::{self, FromJs, Rest};
use super::kernel::{AtomId, EdgeMut, EdgeSlot, GcAtom, ValueIdentity, bound_fn};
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

struct SlotCell {
    root: reactive::Owner,
    viewport_id: Rc<Cell<engine::NodeId>>,
    index: EdgeSlot,
    version: EdgeSlot,
    current_index: i32,
    version_num: i32,
    node: engine::NodeId,
    type_id: u16,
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
    viewport_id: engine::NodeId,
    content_id: engine::NodeId,
    props: EdgeSlot,
    content: EdgeSlot,
    stack: engine::NodeId,
    pin: Option<EdgeSlot>,
    pinned_cell: Option<SlotCell>,
    items_signal: EdgeSlot,
    items_value: EdgeSlot,
    items_gen: i32,
    empty_signal: Option<EdgeSlot>,
    pool: Option<EdgeSlot>,
    store: Option<EdgeSlot>,
    store_len: u32,
    store_initialized: bool,
    keys: Vec<ItemKey>,
    type_interner: FxHashMap<KeyId, u16>,
    type_values: Vec<EdgeSlot>,
    type_pool_keys: Vec<PoolTypeKey>,
    last_item_types: Vec<u16>,
    last_spans: Vec<u16>,
    source: Option<RangeSource>,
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

fn pool_key_for_type(list: &ListData, type_id: u16) -> PoolTypeKey {
    list.type_pool_keys
        .get(type_id as usize)
        .cloned()
        .unwrap_or(PoolTypeKey::Default)
}

fn release_slot_cell<'js>(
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

fn read_layout<'js>(ctx: &Ctx<'js>, props: &Object<'js>) -> js::Result<ListLayout> {
    let horizontal = match props.get::<_, Option<String>>("axis")?.as_deref() {
        Some(axis) => axis == "horizontal",
        None => props.get::<_, Option<bool>>("horizontal")?.unwrap_or(false),
    };
    let gap = props.get::<_, Option<f32>>("gap")?.unwrap_or_default();
    let mode = match props.get::<_, Option<String>>("layoutMode")?.as_deref() {
        None | Some("linear") => ListLayoutMode::Linear,
        Some("masonry") => ListLayoutMode::Masonry,
        Some(_) => return Err(type_error(ctx, "invalid <List> layoutMode")),
    };
    let inverted = props.get::<_, Option<bool>>("inverted")?.unwrap_or(false);
    let snap_val: Value = props.get("snapToItem")?;
    let snap_to_item = if snap_val.is_undefined() || snap_val.is_null() {
        None
    } else if let Some(b) = snap_val.as_bool() {
        b.then_some(ListAlign::Start)
    } else if snap_val.is_object() && !snap_val.is_array() && !snap_val.is_function() {
        let obj = Object::from_value(snap_val)?;
        let align = match obj.get::<_, Option<String>>("align")?.as_deref() {
            None | Some("start") => ListAlign::Start,
            Some("center") => ListAlign::Center,
            Some("end") => ListAlign::End,
            Some(_) => return Err(type_error(ctx, "invalid <List> snapToItem align")),
        };
        Some(align)
    } else {
        return Err(type_error(ctx, "invalid <List> snapToItem"));
    };
    let sep_val: Value = props.get("separator")?;
    let separator = if sep_val.is_undefined() || sep_val.is_null() {
        None
    } else if sep_val.is_object() && !sep_val.is_array() && !sep_val.is_function() {
        let obj = Object::from_value(sep_val)?;
        let color_str: String = obj.get("color")?;
        let color = style::Color::parse(&color_str)
            .map(|c| c.0.to_be_bytes())
            .ok_or_else(|| type_error(ctx, "invalid <List> separator color"))?;
        let thickness = obj.get::<_, Option<f32>>("thickness")?.unwrap_or(1.0);
        let inset_start = obj.get::<_, Option<f32>>("insetStart")?.unwrap_or(0.0);
        let inset_end = obj.get::<_, Option<f32>>("insetEnd")?.unwrap_or(0.0);
        Some(ListSeparator {
            thickness,
            color,
            inset_start,
            inset_end,
        })
    } else {
        return Err(type_error(ctx, "invalid <List> separator"));
    };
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
        follow_end: props.get::<_, Option<bool>>("followEnd")?.unwrap_or(false),
        rtl: props.get::<_, Option<bool>>("rtl")?.unwrap_or(false),
        mode,
        inverted,
        snap_to_item,
        separator,
        ..ListLayout::default()
    })
}

pub(super) fn parse_span_value(ctx: &Ctx<'_>, value: &Value<'_>) -> js::Result<u16> {
    let raw = kernel::to_number(ctx, value)?;
    if !raw.is_finite() || raw < 1.0 {
        return Err(type_error(ctx, "<List> span must return a positive number"));
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "validated finite and >= 1.0 and clamped to u16::MAX"
    )]
    Ok(raw.min(f64::from(u16::MAX)) as u16)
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
                store_len: 0,
                store_initialized: false,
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
            if let Ok(vp) = lookup(&host, &ctx, viewport_id)
                && !vp.is_null()
            {
                let _ = node::with_list_mut(&ctx, &vp, |list, edges| {
                    if let Some(store_slot) = list.store
                        && let Ok(val) = edges.get(&ctx, store_slot)
                        && let Ok(Some(handle)) = store::from_value(&ctx, &val)
                    {
                        let _ = store::unsubscribe(&ctx, &handle, viewport_id);
                    }
                    let axis = list.last_layout.unwrap_or_default().axis;
                    let pool_val = list.pool.map(|s| edges.get(&ctx, s)).transpose()?;
                    for cell in std::mem::take(&mut list.cells).into_iter().flatten() {
                        let key = pool_key_for_type(list, cell.type_id);
                        let _ = release_slot_cell(
                            &host,
                            &ctx,
                            list.content_id,
                            axis,
                            pool_val.clone().map(|v| (v, key)),
                            cell,
                            edges,
                        );
                    }
                    if let Some(cell) = list.pinned_cell.take() {
                        let pin_parent = list
                            .pin
                            .as_ref()
                            .and_then(|s| edges.get(&ctx, *s).ok())
                            .and_then(|v| id(&host, &ctx, &v).ok())
                            .unwrap_or(list.content_id);
                        let _ = release_slot_cell(&host, &ctx, pin_parent, axis, None, cell, edges);
                    }
                    Ok(())
                });
            }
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

fn parse_pool_type_key<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> js::Result<(KeyId, PoolTypeKey)> {
    if kernel::is_big_int(value) {
        let atom = GcAtom::from_value(ctx, value)?;
        let text: String = ctx
            .globals()
            .get::<_, Function>("String")?
            .call((value.clone(),))?;
        return Ok((KeyId::BigInt(atom.id()), PoolTypeKey::BigInt(text)));
    }
    if let Some(s) = value.as_string() {
        let atom = GcAtom::from_value(ctx, value)?;
        return Ok((KeyId::Atom(atom.id()), PoolTypeKey::Str(s.to_string()?)));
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
        return Ok((KeyId::Number(bits), PoolTypeKey::Number(bits)));
    }
    Err(type_error(
        ctx,
        "<List> itemType must return a string, number, or bigint",
    ))
}

fn parse_item_animation(ctx: &Ctx<'_>, props: &Object<'_>) -> js::Result<ListAnimationConfig> {
    let raw: Value = props.get("itemAnimation")?;
    if raw.is_undefined() || raw.is_null() {
        return Ok(ListAnimationConfig::default());
    }
    if let Some(enabled) = raw.as_bool() {
        return Ok(ListAnimationConfig {
            enabled,
            ..ListAnimationConfig::default()
        });
    }
    let obj = Object::from_value(raw)?;
    let enabled = obj.get::<_, Option<bool>>("enabled")?.unwrap_or(true);
    let stiffness = obj.get::<_, Option<f32>>("stiffness")?.unwrap_or(300.0);
    let damping = obj.get::<_, Option<f32>>("damping")?.unwrap_or(28.0);
    if !stiffness.is_finite() || stiffness <= 0.0 || !damping.is_finite() || damping <= 0.0 {
        return Err(type_error(ctx, "invalid <List> itemAnimation spring"));
    }
    Ok(ListAnimationConfig {
        enabled,
        stiffness,
        damping,
        insert: obj.get::<_, Option<bool>>("insert")?.unwrap_or(true),
        remove: obj.get::<_, Option<bool>>("remove")?.unwrap_or(true),
        move_items: obj.get::<_, Option<bool>>("move")?.unwrap_or(true),
    })
}

pub(super) fn intern_type_value<'js>(
    ctx: &Ctx<'js>,
    viewport: &Value<'js>,
    value: &Value<'js>,
) -> js::Result<u16> {
    let (kid, pkey) = parse_pool_type_key(ctx, value)?;
    node::with_list_mut(ctx, viewport, |list, edges| {
        if let Some(&tid) = list.type_interner.get(&kid) {
            return Ok(tid);
        }
        let tid = u16::try_from(list.type_values.len())
            .map_err(|_| type_error(ctx, "<List> itemType exceeds maximum distinct types"))?;
        let slot = edges.push(ctx, value)?;
        list.type_interner.insert(kid, tid);
        list.type_values.push(slot);
        list.type_pool_keys.push(pkey);
        Ok(tid)
    })?
    .ok_or_else(|| type_error(ctx, "expected a List viewport"))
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

fn update<'js>(host: &Host, ctx: &Ctx<'js>, viewport: &Value<'js>) -> js::Result<Value<'js>> {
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
    let max_pool_per_type = match props.get::<_, Option<f64>>("maxPoolSizePerType")? {
        Some(raw) => {
            if !raw.is_finite() || raw < 1.0 {
                return Err(type_error(ctx, "<List> maxPoolSizePerType must be >= 1"));
            }
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "clamped to 1..=256"
            )]
            {
                raw.min(256.0) as u16
            }
        }
        None => pool_max.unwrap_or(16),
    };
    let observe_range = props.get::<_, Option<Function>>("onRangeChange")?.is_some()
        || props.get::<_, Option<Function>>("onPrefetch")?.is_some();
    let viewability = if let Some(obj) = props.get::<_, Option<Object>>("viewability")? {
        let pct = obj
            .get::<_, Option<f32>>("itemVisiblePercentThreshold")?
            .unwrap_or(50.0);
        let min_ms = obj
            .get::<_, Option<f64>>("minimumViewTimeMs")?
            .unwrap_or(0.0);
        let wait = obj
            .get::<_, Option<bool>>("waitForInteraction")?
            .unwrap_or(false);
        if !pct.is_finite() || pct < 0.0 || !min_ms.is_finite() || min_ms < 0.0 {
            return Err(type_error(ctx, "invalid <List> viewability config"));
        }
        Some(ListViewabilityConfig {
            item_visible_percent_threshold: pct.min(100.0),
            minimum_view_time_ms: min_ms,
            wait_for_interaction: wait,
        })
    } else if props
        .get::<_, Option<Function>>("onViewableItemsChanged")?
        .is_some()
    {
        Some(ListViewabilityConfig {
            item_visible_percent_threshold: 50.0,
            minimum_view_time_ms: 0.0,
            wait_for_interaction: false,
        })
    } else {
        None
    };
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
                let existing = bind_existing(viewport, host, ctx, slot, index, type_id)?;
                if let Some((_, signal)) = existing {
                    write_slot_index(ctx, viewport, &signal, slot, index)?;
                }
            }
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

fn range_to_js<'js>(ctx: &Ctx<'js>, range: &std::ops::Range<u32>) -> js::Result<Value<'js>> {
    let obj = kernel::null_object(ctx)?;
    obj.set("start", range.start)?;
    obj.set("end", range.end)?;
    Ok(obj.into_value())
}

fn range_update_to_js<'js>(ctx: &Ctx<'js>, update: &ListRangeUpdate) -> js::Result<Value<'js>> {
    let obj = kernel::null_object(ctx)?;
    obj.set("visible", range_to_js(ctx, &update.visible)?)?;
    obj.set("mounted", range_to_js(ctx, &update.mounted)?)?;
    obj.set("prefetch", range_to_js(ctx, &update.prefetch)?)?;
    obj.set("direction", i32::from(update.direction))?;
    Ok(obj.into_value())
}

fn u32_slice_to_js<'js>(ctx: &Ctx<'js>, items: &[u32]) -> js::Result<Value<'js>> {
    let arr = Array::new(ctx.clone())?;
    for (i, &val) in items.iter().enumerate() {
        arr.set(i, val)?;
    }
    Ok(arr.into_value())
}

fn viewability_to_js<'js>(
    ctx: &Ctx<'js>,
    update: &ListViewabilityUpdate,
) -> js::Result<Value<'js>> {
    let obj = kernel::null_object(ctx)?;
    obj.set("viewable", u32_slice_to_js(ctx, &update.viewable)?)?;
    obj.set("entered", u32_slice_to_js(ctx, &update.entered)?)?;
    obj.set("exited", u32_slice_to_js(ctx, &update.exited)?)?;
    Ok(obj.into_value())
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
    if let Some(store_val) = node::with_list(ctx, &viewport, |list, edges| {
        list.store.map(|s| edges.get(ctx, s)).transpose()
    })?
    .flatten()
    {
        if let Some(handle) = store::from_value(ctx, &store_val)? {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "index comes from the bounded integer list slot signal"
            )]
            let idx = index as u32;
            return Ok(store::len_and_item(ctx, &handle, idx)?.unwrap_or(previous));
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

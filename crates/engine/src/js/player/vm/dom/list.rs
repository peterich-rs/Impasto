//! Native ListDriver windows and reusable JS cells.

use std::num::NonZeroU16;

use crate::tree::list::{
    Chrome, DriverEvent, DriverId, ListAxis, ListItem, ListLayout, ListNodes, ListOp,
};
use rquickjs::{Class, JsLifetime, class::Trace};

use super::*;

#[derive(Clone, Trace, JsLifetime)]
struct CellView<'js> {
    #[qjs(skip_trace)]
    owner: reactive::Owner,
    item: Value<'js>,
    index: Value<'js>,
    view: Value<'js>,
}

#[derive(Clone, Trace, JsLifetime)]
struct Pinned<'js> {
    #[qjs(skip_trace)]
    key: String,
    cell: CellView<'js>,
}

#[derive(Trace, JsLifetime)]
#[rquickjs::class]
struct List<'js> {
    #[qjs(skip_trace)]
    id: DriverId,
    #[qjs(skip_trace)]
    owner: reactive::Owner,
    props: Object<'js>,
    content: Value<'js>,
    rows: Value<'js>,
    pin: Option<Value<'js>>,
    pinned: Option<Pinned<'js>>,
    empty: Value<'js>,
    items: Option<Array<'js>>,
    #[qjs(skip_trace)]
    items_len: usize,
    #[qjs(skip_trace)]
    last_layout: Option<(bool, NonZeroU16, f32)>,
    cells: HashMap<String, CellView<'js>>,
    recycle: Vec<CellView<'js>>,
}

fn slot_view<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    props: &Object<'js>,
    key: &'static str,
) -> rquickjs::Result<Value<'js>> {
    let wrapper = node::create(host, ctx, Tag::View, String::new())?;
    let style = Object::new(ctx.clone())?;
    style.set("flexShrink", 0)?;
    protocol::set_prop(host, ctx, &wrapper, "style", style.into_value())?;
    let slot = bound(
        host,
        ctx,
        props.clone().into_value(),
        move |ctx, This(props), _| Object::from_js(&ctx, props)?.get(key),
    )?;
    insert(
        host,
        ctx,
        wrapper.clone(),
        slot.into_value(),
        Value::new_undefined(ctx.clone()),
    )?;
    Ok(wrapper)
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
    let rows = node::create(host, ctx, Tag::View, String::new())?;
    let top = node::create(host, ctx, Tag::View, String::new())?;
    let bottom = node::create(host, ctx, Tag::View, String::new())?;
    let header_wrap = slot_view(host, ctx, &props, "header")?;
    let footer_wrap = slot_view(host, ctx, &props, "footer")?;
    let pin = if props.contains_key("stickyIndices")? {
        let pin = node::create(host, ctx, Tag::View, String::new())?;
        let style = Object::new(ctx.clone())?;
        style.set("position", "absolute")?;
        style.set("top", 0)?;
        style.set("left", 0)?;
        style.set("pointerEvents", "box-none")?;
        protocol::set_prop(host, ctx, &pin, "style", style.into_value())?;
        Some(pin)
    } else {
        None
    };
    let viewport_id = id(host, ctx, &viewport)?;
    let node_ids = ListNodes {
        viewport: Some(viewport_id),
        content: Some(id(host, ctx, &content)?),
        header: Some(id(host, ctx, &header_wrap)?),
        top: Some(id(host, ctx, &top)?),
        rows: Some(id(host, ctx, &rows)?),
        bottom: Some(id(host, ctx, &bottom)?),
        footer: Some(id(host, ctx, &footer_wrap)?),
        pin: pin.as_ref().map(|pin| id(host, ctx, pin)).transpose()?,
        ..ListNodes::default()
    };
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
                        | "estimatedItemHeight"
                        | "overscan"
                        | "columns"
                        | "gap"
                        | "stickyIndices"
                        | "controller"
                        | "scrollController"
                        | "header"
                        | "footer"
                        | "empty"
                        | "children"
                ) {
                    projected.set(name.as_str(), props.get::<_, Value>(name.as_str())?)?;
                }
            }
            let mut controller: Value = props.get("scrollController")?;
            if controller.is_undefined() {
                controller = props.get("controller")?;
            }
            projected.set("scrollController", controller)?;
            Ok(projected.into_value())
        },
    )?;
    runtime(
        host,
        ctx,
        "spread",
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
    insert(
        host,
        ctx,
        content.clone(),
        vec![header_wrap, top, rows.clone(), bottom, footer_wrap].into_js(ctx)?,
        undefined.clone(),
    )?;
    let overscan = props.get::<_, Option<i32>>("overscan")?.unwrap_or(4);
    let estimate = props
        .get::<_, Option<f32>>("estimatedItemHeight")?
        .unwrap_or(44.);
    let driver = host
        .inner()
        .drivers
        .borrow_mut()
        .list_create(overscan, estimate);
    host.inner()
        .drivers
        .borrow_mut()
        .list_bind(driver, node_ids);
    let empty_signal = reactive::signal(ctx, &false.into_js(ctx)?)?;
    let empty_slot = bound(
        host,
        ctx,
        vec![props.clone().into_value(), empty_signal.clone()],
        |ctx, This(data), _| {
            let data = Array::from_js(&ctx, data)?;
            let props: Object = data.get(0)?;
            let empty_sig: Function = data.get(1)?;
            let is_empty = reactive::read(&ctx, &empty_sig)?.as_bool() == Some(true);
            if is_empty {
                props.get("empty")
            } else {
                Ok(Value::new_undefined(ctx))
            }
        },
    )?;
    let list = Class::instance(
        ctx.clone(),
        List {
            id: driver,
            owner,
            props,
            content: content.clone(),
            rows,
            pin: pin.clone(),
            pinned: None,
            empty: empty_signal,
            items: None,
            items_len: 0,
            last_layout: None,
            cells: HashMap::new(),
            recycle: Vec::new(),
        },
    )?;
    let state = state(host, ctx, &viewport)?;
    state.set("list", list.clone())?;
    host.dom.lists.borrow_mut().insert(
        driver,
        Persistent::save(ctx, node::weak(host, ctx, viewport_id)?),
    );
    let cleanup = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
        let host = host_from_ctx(&ctx)?;
        host.dom.lists.borrow_mut().remove(&driver);
        host.inner().drivers.borrow_mut().list_release(driver);
        Ok::<_, rquickjs::Error>(())
    })?;
    reactive::on_cleanup(ctx, &cleanup)?;
    let run = bound(host, ctx, list, update)?;
    reactive::render_effect(ctx, &run)?;
    insert(
        host,
        ctx,
        content,
        empty_slot.into_value(),
        undefined.clone(),
    )?;
    let Some(pin) = pin else {
        return Ok(viewport);
    };
    // The pin sits beside the viewport so scrolling only moves the list content.
    let stack = node::create(host, ctx, Tag::View, String::new())?;
    let style = Object::new(ctx.clone())?;
    style.set("flexGrow", 1)?;
    style.set("flexShrink", 1)?;
    style.set("overflow", "hidden")?;
    protocol::set_prop(host, ctx, &stack, "style", style.into_value())?;
    insert(
        host,
        ctx,
        stack.clone(),
        vec![viewport, pin].into_js(ctx)?,
        undefined,
    )?;
    Ok(stack)
}

fn sync_layout<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    list: &Class<'js, List<'js>>,
    props: &Object<'js>,
) -> rquickjs::Result<()> {
    let axis: Option<String> = props.get("axis")?;
    let horizontal = match axis.as_deref() {
        Some(axis) => axis == "horizontal",
        None => props.get::<_, Option<bool>>("horizontal")?.unwrap_or(false),
    };
    let columns = props
        .get::<_, Option<u16>>("columns")?
        .and_then(NonZeroU16::new)
        .unwrap_or(NonZeroU16::MIN);
    let gap = props.get::<_, Option<f32>>("gap")?.unwrap_or_default();
    let (driver, content, rows, unchanged) = {
        let list = list.borrow();
        let unchanged =
            list.last_layout
                .is_some_and(|(last_horizontal, last_columns, last_gap)| {
                    last_horizontal == horizontal
                        && last_columns == columns
                        && last_gap.to_bits() == gap.to_bits()
                });
        (list.id, list.content.clone(), list.rows.clone(), unchanged)
    };
    if unchanged {
        return Ok(());
    }
    let layout = ListLayout {
        axis: if horizontal {
            ListAxis::Horizontal
        } else {
            ListAxis::Vertical
        },
        columns,
        main_gap: gap,
        cross_gap: gap,
        ..ListLayout::default()
    };
    let configured = host
        .inner()
        .drivers
        .borrow_mut()
        .list_configure_layout(driver, layout);
    if configured.is_err() {
        return Err(type_error(ctx, "invalid list layout"));
    }
    reactive::untracked(ctx, || -> rquickjs::Result<()> {
        let content_style = Object::new(ctx.clone())?;
        content_style.set("flexDirection", if horizontal { "row" } else { "column" })?;
        protocol::set_prop(host, ctx, &content, "style", content_style.into_value())?;
        let rows_style = Object::new(ctx.clone())?;
        if columns.get() > 1 {
            rows_style.set("display", "grid")?;
            let tracks = format!("repeat({}, minmax(0, 1fr))", columns.get());
            if horizontal {
                rows_style.set("gridTemplateRows", tracks)?;
                rows_style.set("gridAutoColumns", "auto")?;
                rows_style.set("gridAutoFlow", "column")?;
            } else {
                rows_style.set("gridTemplateColumns", tracks)?;
                rows_style.set("gridAutoRows", "auto")?;
                rows_style.set("gridAutoFlow", "row")?;
            }
        } else {
            rows_style.set("display", "flex")?;
            rows_style.set("flexDirection", if horizontal { "row" } else { "column" })?;
        }
        rows_style.set("gap", gap)?;
        protocol::set_prop(host, ctx, &rows, "style", rows_style.into_value())
    })??;
    list.borrow_mut().last_layout = Some((horizontal, columns, gap));
    Ok(())
}

fn update<'js>(
    ctx: Ctx<'js>,
    This(value): This<Value<'js>>,
    _: Rest<Value<'js>>,
) -> rquickjs::Result<Value<'js>> {
    let host = host_from_ctx(&ctx)?;
    let list = Class::<List>::from_js(&ctx, value)?;
    let props = list.borrow().props.clone();
    sync_layout(&host, &ctx, &list, &props)?;
    let items: Option<Array> = props.get("items")?;
    let key: Option<Function> = props.get("key")?;
    let mut sticky = HashSet::new();
    if let Some(sticky_indices) = props.get::<_, Option<Array>>("stickyIndices")? {
        let len = array_len(
            &ctx,
            &sticky_indices,
            MAX_VALUES,
            "<List> stickyIndices exceeds the item limit",
        )?;
        for index in 0..len {
            sticky.insert(sticky_indices.get::<usize>(index)?);
        }
    }
    let mut descriptors = Vec::new();
    let mut keyed: HashMap<String, (usize, Value<'js>)> = HashMap::new();
    let mut items_len = 0;
    if let Some(items) = &items {
        items_len = array_len(&ctx, items, MAX_VALUES, "<List> exceeds the item limit")?;
        let mut seen = HashSet::new();
        for index in 0..items_len {
            let item: Value = items.get(index)?;
            let mut key = if let Some(key) = &key {
                reactive::untracked(&ctx, || {
                    key.call::<_, Coerced<String>>((item.clone(), index))
                })??
                .0
            } else {
                index.to_string()
            };
            // The driver reserves an empty key for the end of a placement range.
            if key.is_empty() || key.starts_with('\0') {
                key.insert(0, '\0');
            }
            if !seen.insert(key.clone()) {
                return Err(type_error(&ctx, "duplicate <List> key"));
            }
            keyed.insert(key.clone(), (index, item));
            descriptors.push(ListItem {
                key,
                ty: String::new(),
                sticky: sticky.contains(&index),
            });
        }
    }
    let is_empty = descriptors.is_empty();
    let (driver, empty_signal, updates) = {
        let mut list = list.borrow_mut();
        list.items = items;
        list.items_len = items_len;
        let updates = list
            .cells
            .iter()
            .chain(list.pinned.iter().map(|pin| (&pin.key, &pin.cell)))
            .filter_map(|(k, cell)| {
                keyed
                    .get(k)
                    .map(|(index, item)| (cell.clone(), *index, item.clone()))
            })
            .collect::<Vec<_>>();
        (list.id, list.empty.clone(), updates)
    };
    reactive::untracked(&ctx, || {
        reactive::batch(&ctx, || -> rquickjs::Result<()> {
            reactive::write(&ctx, &empty_signal, &is_empty.into_js(&ctx)?)?;
            for (cell, index, item) in updates {
                reactive::write(&ctx, &cell.item, &item)?;
                let index = u32::try_from(index).unwrap_or(u32::MAX);
                reactive::write(&ctx, &cell.index, &index.into_js(&ctx)?)?;
            }
            Ok(())
        })?
    })??;
    let mut drivers = host.inner().drivers.borrow_mut();
    drivers.list_begin(driver);
    for item in descriptors {
        drivers.list_item(driver, item);
    }
    drivers.list_end(driver);
    host.wants_frame.set(true);
    ().into_js(&ctx)
}

pub(in crate::js::player::vm) fn event(
    host: &Host,
    ctx: &Ctx<'_>,
    event: &DriverEvent,
) -> rquickjs::Result<()> {
    let driver = match event {
        DriverEvent::ListOp { id, .. } | DriverEvent::ListChrome { id, .. } => id,
        _ => return Ok(()),
    };
    let saved = host.dom.lists.borrow().get(driver).cloned();
    let Some(saved) = saved else { return Ok(()) };
    let weak = Object::from_js(ctx, saved.restore(ctx)?)?;
    let viewport: Value = weak.get::<_, Function>("deref")?.call((This(weak),))?;
    if viewport.is_undefined() {
        return Ok(());
    }
    let list: Class<List> = state(host, ctx, &viewport)?.get("list")?;
    let op = match event {
        DriverEvent::ListChrome { chrome, .. } => return update_pin(host, ctx, &list, chrome),
        DriverEvent::ListOp { op, .. } => op,
        _ => return Ok(()),
    };
    let rows = list.borrow().rows.clone();
    let rows_id = id(host, ctx, &rows)?;
    let children: Object = state(host, ctx, &rows)?.get("children")?;
    match op {
        ListOp::Detach { key } => {
            let cell = list.borrow_mut().cells.remove(key);
            if let Some(cell) = cell {
                let node = id(host, ctx, &cell.view)?;
                apply(
                    host,
                    ctx,
                    Mutation::Detach {
                        parent: rows_id,
                        child: node,
                    },
                )?;
                children.remove(node.to_raw().to_string())?;
                drivers::set_attached(host, ctx, &[node], false)?;
                let _ = host.inner().tree.borrow_mut().set_cull_paint(node, false);
                host.inner()
                    .drivers
                    .borrow_mut()
                    .list_note_row(*driver, key, None);
                list.borrow_mut().recycle.push(cell);
            }
        }
        ListOp::Adopt { key, index, .. } | ListOp::Set { key, index } => {
            let (items, props, owner, existing) = {
                let mut list = list.borrow_mut();
                let cell = list.cells.get(key).cloned().or_else(|| list.recycle.pop());
                (list.items.clone(), list.props.clone(), list.owner, cell)
            };
            let Some(items) = items else { return Ok(()) };
            let item = items.get::<Value>(*index as usize)?;
            let index_value = index.into_js(ctx)?;
            let cell = if let Some(cell) = existing {
                reactive::batch(ctx, || -> rquickjs::Result<()> {
                    reactive::write(ctx, &cell.item, &item)?;
                    reactive::write(ctx, &cell.index, &index_value)
                })??;
                cell
            } else {
                let render: Function = props.get("renderItem")?;
                create_cell(host, ctx, owner, &render, &item, &index_value)?
            };
            let node = id(host, ctx, &cell.view)?;
            host.inner()
                .drivers
                .borrow_mut()
                .list_note_row(*driver, key, Some(node));
            list.borrow_mut().cells.insert(key.clone(), cell);
        }
        ListOp::Place { key, before } => {
            let (cell, before) = {
                let list = list.borrow();
                (
                    list.cells.get(key).cloned(),
                    list.cells.get(before).map(|cell| cell.view.clone()),
                )
            };
            if let Some(cell) = cell {
                let node = id(host, ctx, &cell.view)?;
                let before = before
                    .as_ref()
                    .map(|node| id(host, ctx, node))
                    .transpose()?;
                apply(
                    host,
                    ctx,
                    Mutation::Insert {
                        parent: rows_id,
                        child: node,
                        before,
                    },
                )?;
                children.set(node.to_raw().to_string(), cell.view)?;
                drivers::set_attached(host, ctx, &[node], true)?;
            }
        }
    }
    Ok(())
}

fn create_cell<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    owner: reactive::Owner,
    render: &Function<'js>,
    item: &Value<'js>,
    index: &Value<'js>,
) -> rquickjs::Result<CellView<'js>> {
    let created = Cell::new(None);
    let result = reactive::with_root_under(ctx, owner, || -> rquickjs::Result<_> {
        let root = reactive::owner_handle(ctx)?
            .ok_or_else(|| type_error(ctx, "list cell has no owner"))?;
        created.set(Some(root));
        reactive::dispose_with(ctx, root, owner)?;
        let item = reactive::signal(ctx, item)?;
        let index = reactive::signal(ctx, index)?;
        let view = node::create(host, ctx, Tag::View, String::new())?;
        let value = render.call((item.clone(), index.clone()))?;
        insert(
            host,
            ctx,
            view.clone(),
            value,
            Value::new_undefined(ctx.clone()),
        )?;
        Ok(CellView {
            owner: root,
            item,
            index,
            view,
        })
    })
    .and_then(|(_, result)| result);
    match result {
        Ok(cell) => Ok(cell),
        Err(error) => match created.get() {
            Some(root) => dispose_after_error(ctx, root, error),
            None => Err(error),
        },
    }
}

fn update_pin<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    list: &Class<'js, List<'js>>,
    chrome: &Chrome,
) -> rquickjs::Result<()> {
    let index = usize::try_from(chrome.pin_index).ok();
    let (pin, previous, items, items_len, props, owner) = {
        let list = list.borrow();
        let Some(pin) = list.pin.clone() else {
            return Ok(());
        };
        if let Some(pinned) = &list.pinned
            && index.is_some()
            && pinned.key == chrome.pin_key
        {
            return Ok(());
        }
        (
            pin,
            list.pinned.clone(),
            list.items.clone(),
            list.items_len,
            list.props.clone(),
            list.owner,
        )
    };
    let next = match index.zip(items) {
        Some((index, items)) if index < items_len => {
            let render: Function = props.get("renderItem")?;
            let cell = create_cell(
                host,
                ctx,
                owner,
                &render,
                &items.get(index)?,
                &index.into_js(ctx)?,
            )?;
            Some(Pinned {
                key: chrome.pin_key.clone(),
                cell,
            })
        }
        _ => None,
    };
    let old_nodes = Array::new(ctx.clone())?;
    if let Some(previous) = &previous {
        old_nodes.set(0, previous.cell.view.clone())?;
    }
    let new_nodes = Array::new(ctx.clone())?;
    if let Some(next) = &next {
        new_nodes.set(0, next.cell.view.clone())?;
    }
    if let Err(error) = reconcile_nodes(host, ctx, &pin, &old_nodes, &new_nodes, None) {
        return match next {
            Some(next) => dispose_after_error(ctx, next.cell.owner, error),
            None => Err(error),
        };
    }
    list.borrow_mut().pinned = next;
    if let Some(previous) = previous {
        reactive::dispose_owner(ctx, previous.cell.owner)?;
    }
    Ok(())
}

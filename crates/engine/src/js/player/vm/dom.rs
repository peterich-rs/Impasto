//! QuickJS-owned nodes and the host operations used by compiled JSX.

#![allow(unsafe_code, reason = "QuickJS class registration and GC callbacks")]

mod flow;
pub(super) mod list;
pub(super) mod node;
mod public;

use std::collections::HashSet;

use rquickjs::{
    Array, Coerced, FromJs,
    function::{Rest, This},
};

use super::super::mutation::{Create, Mutation};
use super::bindings::{apply, dispatch, string, value};
use super::*;

pub(super) use node::{Dom, id, lookup};
use node::{Tag, create, state};
pub(super) use public::populate_public;

const MAX_DEPTH: usize = 64;
const MAX_VALUES: usize = 1 << 20;

pub(super) fn install(host: &Host, ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    node::install(host, ctx)
}

/// Bind native closures through JS function data so the collector sees their inputs.
pub(super) fn bound<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    data: impl IntoJs<'js>,
    run: impl Fn(Ctx<'js>, This<Value<'js>>, Rest<Value<'js>>) -> rquickjs::Result<Value<'js>> + 'js,
) -> rquickjs::Result<Function<'js>> {
    let callback = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, data: This<Value<'js>>, args: Rest<Value<'js>>| {
            let host = host_from_ctx(&ctx)?;
            host.with_current(&ctx, || run(ctx.clone(), data, args))
        },
    )?;
    host.bind_value(ctx, callback, data.into_js(ctx)?)
}

pub(super) fn populate_runtime<'js>(ctx: &Ctx<'js>, api: &Object<'js>) -> rquickjs::Result<()> {
    for &name in impasto_api::IMPASTO_RT_EXPORTS {
        let function = Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
            let host = host_from_ctx(&ctx)?;
            host.with_current(&ctx, || {
                canvas::check_side_effect(&host, &ctx)?;
                runtime(&host, &ctx, name, &args.0)
            })
        })?;
        function.set_name(name)?;
        api.set(name, function)?;
    }
    Ok(())
}

fn runtime<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &str,
    args: &[Value<'js>],
) -> rquickjs::Result<Value<'js>> {
    let arg = |i| value(ctx, args, i);
    match name {
        "list" => public::list(host, ctx, arg(0)),
        "element" => {
            let tag = Tag::parse(&string(ctx, args, 0)?)
                .ok_or_else(|| type_error(ctx, "unknown JSX host element"))?;
            create(host, ctx, tag, String::new())
        }
        "text" => create(
            host,
            ctx,
            Tag::Literal,
            Coerced::<String>::from_js(ctx, arg(0))?.0,
        ),
        "append" => {
            let parent = arg(0);
            let child = arg(1);
            let next = Array::new(ctx.clone())?;
            next.set(0, child)?;
            reconcile(host, ctx, &parent, &Array::new(ctx.clone())?, &next, None)?;
            Ok(parent)
        }
        "insert" => {
            insert(host, ctx, arg(0), arg(1), arg(2))?;
            ().into_js(ctx)
        }
        "prop" | "bindProp" if string(ctx, args, 1)? == "children" => {
            insert(host, ctx, arg(0), arg(2), Value::new_undefined(ctx.clone()))?;
            ().into_js(ctx)
        }
        "prop" => {
            protocol::set_prop(host, ctx, &arg(0), &string(ctx, args, 1)?, arg(2))?;
            ().into_js(ctx)
        }
        "bindProp" => {
            let effect = bound(host, ctx, vec![arg(0), arg(1), arg(2)], prop_run)?;
            reactive::render_effect(ctx, &effect)
        }
        "spread" => {
            let enclosing = reactive::owner_handle(ctx)?;
            let child_owner = Rc::new(Cell::new(None::<reactive::Owner>));
            let effect = bound(
                host,
                ctx,
                vec![arg(0), arg(1), arg(2), arg(3)],
                move |ctx, this, args| spread_run(ctx, this, args, enclosing, &child_owner),
            )?;
            reactive::render_effect(ctx, &effect)
        }
        "component" => component(ctx, Function::from_value(arg(0))?, arg(1)),
        "cond" => flow::cond(host, ctx, Function::from_value(arg(0))?, arg(1), arg(2)),
        "each" => flow::each(host, ctx, arg(0), arg(1), arg(2)),
        "merge" => merge(ctx, args),
        "setup" => match arg(0).into_function() {
            Some(app) => mount(host, ctx, app),
            None => ().into_js(ctx),
        },
        "metaUrl" => {
            let path = string(ctx, args, 0)?;
            let path = path.trim_start_matches('/');
            format!("asset:/{path}").into_js(ctx)
        }
        "ref" => {
            let name = Option::<String>::from_js(ctx, arg(2))?;
            apply_ref(ctx, arg(0), arg(1), name.as_deref())
        }
        "font" => dispatch(host, ctx, "registerFontAsset", args),
        "vector" => public::vector(host, ctx, args),
        "compileHotFactory" => {
            let filename = string(ctx, args, 0)?;
            let body = string(ctx, args, 1)?;
            let mut options = rquickjs::context::EvalOptions::default();
            options.filename = Some(filename);
            options.strict = false;
            ctx.eval_with_options(
                format!("(function(module, exports, require) {{\n{body}\n}})"),
                options,
            )
        }
        _ => Err(type_error(ctx, "unknown JSX helper")),
    }
}

fn prop_run<'js>(
    ctx: Ctx<'js>,
    This(data): This<Value<'js>>,
    _: Rest<Value<'js>>,
) -> rquickjs::Result<Value<'js>> {
    let data = Array::from_js(&ctx, data)?;
    let parent = data.get(0)?;
    let name: String = data.get(1)?;
    let get: Function = data.get(2)?;
    let value = get.call(())?;
    reactive::untracked(&ctx, || {
        protocol::set_prop(host_from_ctx(&ctx)?.as_ref(), &ctx, &parent, &name, value)
    })??;
    ().into_js(&ctx)
}

fn set_spread_prop<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    enclosing: Option<reactive::Owner>,
    parent: &Value<'js>,
    key: &str,
    value: Value<'js>,
) -> rquickjs::Result<()> {
    match enclosing {
        Some(owner) => reactive::with_owner(ctx, owner, || {
            reactive::untracked(ctx, || protocol::set_prop(host, ctx, parent, key, value))
        })???,
        None => reactive::untracked(ctx, || protocol::set_prop(host, ctx, parent, key, value))??,
    }
    Ok(())
}

fn spread_run<'js>(
    ctx: Ctx<'js>,
    This(data): This<Value<'js>>,
    _: Rest<Value<'js>>,
    enclosing: Option<reactive::Owner>,
    child_owner: &Cell<Option<reactive::Owner>>,
) -> rquickjs::Result<Value<'js>> {
    let data = Array::from_js(&ctx, data)?;
    let parent = data.get(0)?;
    let source: Value = data.get(1)?;
    let source = match source.into_function() {
        Some(get) => get.call::<_, Value>(())?,
        None => data.get(1)?,
    };
    let skip_children: bool = data.get::<Option<bool>>(2)?.unwrap_or(false);
    let multi: bool = data.get::<Option<bool>>(3)?.unwrap_or(false);
    let snapshot = match data.get::<Option<Object>>(4)? {
        Some(snapshot) => snapshot,
        None => {
            let snapshot = Object::new_proto(ctx.clone(), None)?;
            data.set(4, snapshot.clone())?;
            snapshot
        }
    };
    let mut sources: Vec<Object<'js>> = Vec::new();
    if multi {
        if let Some(array) = source.as_array() {
            let len = array_len(&ctx, array, 1024, "JSX spreads exceed renderer limits")?;
            for index in 0..len {
                if let Some(object) = array.get::<Value>(index)?.into_object() {
                    sources.push(object);
                }
            }
        }
    } else if let Some(object) = source.into_object() {
        sources.push(object);
    }

    let mut winner_order: Vec<String> = Vec::new();
    let mut winners: HashMap<String, Object<'js>> = HashMap::new();
    let mut children_source: Option<Object<'js>> = None;
    for entry in sources {
        for key in entry.keys::<String>() {
            let key = key?;
            if key == "children" {
                if !skip_children {
                    children_source = Some(entry.clone());
                }
                continue;
            }
            if winners.insert(key.clone(), entry.clone()).is_none() {
                winner_order.push(key);
            }
        }
    }

    let host = host_from_ctx(&ctx)?;
    for key in &winner_order {
        let value: Value = winners[key].get(key.as_str())?;
        let previous = snapshot.get(key.as_str())?;
        if !snapshot.contains_key(key.as_str())? || !node::strictly_equal(&ctx, &value, &previous) {
            set_spread_prop(&host, &ctx, enclosing, &parent, key, value.clone())?;
            snapshot.set(key.as_str(), value)?;
        }
    }
    let previous = snapshot
        .keys::<String>()
        .collect::<rquickjs::Result<Vec<_>>>()?;
    for key in previous {
        if !winners.contains_key(&key) {
            set_spread_prop(
                &host,
                &ctx,
                enclosing,
                &parent,
                &key,
                Value::new_undefined(ctx.clone()),
            )?;
            snapshot.remove(key.as_str())?;
        }
    }
    if !skip_children {
        let next_source = children_source.as_ref().map_or_else(
            || Value::new_undefined(ctx.clone()),
            |obj| obj.as_value().clone(),
        );
        let prev_source: Value = data.get(6)?;
        if !node::strictly_equal(&ctx, &next_source, &prev_source) {
            if let Some(old_owner) = child_owner.take()
                && let Err(error) = reactive::dispose_owner(&ctx, old_owner)
            {
                return clear_spread_children_on_error(&host, &ctx, &data, None, None, error);
            }
            let range = match data.get::<Option<Array>>(5)? {
                Some(range) => range,
                None if children_source.is_none() => {
                    data.set(6, next_source)?;
                    return ().into_js(&ctx);
                }
                None => {
                    let range =
                        child_range(&ctx, parent.clone(), Value::new_undefined(ctx.clone()))?;
                    data.set(5, range.clone())?;
                    range
                }
            };
            if let Some(winner) = children_source {
                let created = Cell::new(None);
                let result = match enclosing {
                    Some(owner) => {
                        reactive::with_root_under(&ctx, owner, || -> rquickjs::Result<_> {
                            let root = reactive::owner_handle(&ctx)?
                                .ok_or_else(|| type_error(&ctx, "spread child has no owner"))?;
                            created.set(Some(root));
                            reactive::dispose_with(&ctx, root, owner)?;
                            let read =
                                bound(&host, &ctx, winner.into_value(), |ctx, This(obj), _| {
                                    Object::from_js(&ctx, obj)?.get("children")
                                })?;
                            insert_source(&host, &ctx, &range, read.into_value(), 0)
                        })
                    }
                    None => reactive::with_root(&ctx, || -> rquickjs::Result<_> {
                        let root = reactive::owner_handle(&ctx)?
                            .ok_or_else(|| type_error(&ctx, "spread child has no owner"))?;
                        created.set(Some(root));
                        let read = bound(&host, &ctx, winner.into_value(), |ctx, This(obj), _| {
                            Object::from_js(&ctx, obj)?.get("children")
                        })?;
                        insert_source(&host, &ctx, &range, read.into_value(), 0)
                    }),
                }
                .and_then(|(_, result)| result);
                match result {
                    Ok(()) => {
                        child_owner.set(created.get());
                        data.set(6, next_source)?;
                    }
                    Err(error) => {
                        return clear_spread_children_on_error(
                            &host,
                            &ctx,
                            &data,
                            Some(&range),
                            created.get(),
                            error,
                        );
                    }
                }
            } else {
                show_range(&host, &ctx, &range, Value::new_undefined(ctx.clone()), 0)?;
                data.set(6, next_source)?;
            }
        }
    }
    ().into_js(&ctx)
}

fn clear_spread_children_on_error<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    data: &Array<'js>,
    range: Option<&Array<'js>>,
    created: Option<reactive::Owner>,
    error: rquickjs::Error,
) -> rquickjs::Result<Value<'js>> {
    let exception = error.is_exception().then(|| ctx.catch());
    if let Err(clear_source) = data.set(6, Value::new_undefined(ctx.clone()))
        && clear_source.is_exception()
    {
        drop(ctx.catch());
    }
    if let Some(root) = created
        && let Err(cleanup) = reactive::dispose_owner(ctx, root)
        && cleanup.is_exception()
    {
        drop(ctx.catch());
    }
    let range = match range {
        Some(range) => Some(range.clone()),
        None => match data.get::<Option<Array>>(5) {
            Ok(range) => range,
            Err(read_error) => {
                if read_error.is_exception() {
                    drop(ctx.catch());
                }
                None
            }
        },
    };
    if let Some(range) = range
        && let Err(clear_range) =
            show_range(host, ctx, &range, Value::new_undefined(ctx.clone()), 0)
        && clear_range.is_exception()
    {
        drop(ctx.catch());
    }
    Err(exception.map_or(error, |value| ctx.throw(value)))
}

fn component<'js>(
    ctx: &Ctx<'js>,
    component: Function<'js>,
    props: Value<'js>,
) -> rquickjs::Result<Value<'js>> {
    if let Some(hot) = ctx.globals().get::<_, Option<Object>>("__impasto_hot")? {
        let render: Function = hot.get("render")?;
        let invoke = Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, f: Function<'js>, p: Value<'js>| {
                reactive::untracked(&ctx, || f.call::<_, Value>((p,)))?
            },
        )?;
        return render.call((invoke, component, props));
    }
    reactive::untracked(ctx, || component.call((props,)))?
}

pub(super) fn set_ref<'js>(
    ctx: &Ctx<'js>,
    reference: Value<'js>,
    val: Value<'js>,
) -> rquickjs::Result<Value<'js>> {
    if reference.is_null() || reference.is_undefined() {
        return false.into_js(ctx);
    }
    apply_ref(ctx, reference, val, Some("prop"))
}

fn apply_ref<'js>(
    ctx: &Ctx<'js>,
    reference: Value<'js>,
    val: Value<'js>,
    name: Option<&str>,
) -> rquickjs::Result<Value<'js>> {
    if let Some(reference) = reference.into_function() {
        if let Some(write) = reference.get::<_, Option<Function>>("set")? {
            write.call::<_, ()>((This(reference), val))?;
        } else {
            reactive::untracked(ctx, || reference.call::<_, ()>((val,)))??;
        }
        true.into_js(ctx)
    } else if let Some(name) = name {
        Err(type_error(
            ctx,
            &format!("ref {name} must be a signal or callback"),
        ))
    } else {
        false.into_js(ctx)
    }
}

fn mount<'js>(host: &Host, ctx: &Ctx<'js>, app: Function<'js>) -> rquickjs::Result<Value<'js>> {
    let existing = host.dom.root.borrow().clone();
    let root = match existing {
        Some(root) => root.restore(ctx)?,
        None => {
            let root = create(host, ctx, Tag::View, String::new())?;
            let root_id = id(host, ctx, &root)?;
            host.inner()
                .tree
                .borrow_mut()
                .set_fill(root_id)
                .map_err(|e| type_error(ctx, &e.to_string()))?;
            root
        }
    };
    *host.dom.root.borrow_mut() = Some(Persistent::save(ctx, root.clone()));
    let marker = overlay_root(host, ctx, &root)?;
    let range = child_range(ctx, root, marker)?;
    let owner = Cell::new(None);
    let result = reactive::with_root(ctx, || -> rquickjs::Result<()> {
        owner.set(reactive::owner_handle(ctx)?);
        let view: Value = reactive::untracked(ctx, || app.call(()))??;
        insert_source(host, ctx, &range, view, 0)?;
        Ok(())
    })
    .and_then(|(_, result)| result);
    let owner = owner
        .get()
        .ok_or_else(|| type_error(ctx, "mount has no owner"))?;
    if let Err(error) = result {
        return dispose_after_error(ctx, owner, error);
    }
    let dispose = dispose_root(host, ctx, range, owner)?;
    host.roots.borrow_mut().push(owner);
    Ok(dispose.into_value())
}

fn dispose_root<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    range: Array<'js>,
    owner: reactive::Owner,
) -> rquickjs::Result<Function<'js>> {
    bound(host, ctx, range, move |ctx, This(data), _| {
        let host = host_from_ctx(&ctx)?;
        let index = host.roots.borrow().iter().position(|entry| *entry == owner);
        if let Some(index) = index {
            host.roots.borrow_mut().remove(index);
            let cleanup = reactive::dispose_owner(&ctx, owner).err().map(|error| {
                let exception = error.is_exception().then(|| ctx.catch());
                (error, exception)
            });
            let detach = (|| {
                let range = Array::from_js(&ctx, data)?;
                if let Some(previous) = range.get::<Option<Array>>(2)? {
                    let detached = (|| {
                        reconcile(
                            &host,
                            &ctx,
                            &range.get(0)?,
                            &previous,
                            &Array::new(ctx.clone())?,
                            None,
                        )
                    })();
                    let exception = detached
                        .as_ref()
                        .err()
                        .and_then(|error| error.is_exception().then(|| ctx.catch()));
                    let cleared = range.set(2, Value::new_undefined(ctx.clone()));
                    if let Some(exception) = exception {
                        return Err(ctx.throw(exception));
                    }
                    detached.and(cleared)?;
                }
                Ok(())
            })();
            if let Some((error, exception)) = cleanup {
                if detach.as_ref().is_err_and(rquickjs::Error::is_exception) {
                    drop(ctx.catch());
                }
                return Err(exception.map_or(error, |value| ctx.throw(value)));
            }
            detach?;
        }
        ().into_js(&ctx)
    })
}

fn dispose_after_error<T>(
    ctx: &Ctx<'_>,
    owner: reactive::Owner,
    error: rquickjs::Error,
) -> rquickjs::Result<T> {
    let exception = error.is_exception().then(|| ctx.catch());
    if let Err(cleanup) = reactive::dispose_owner(ctx, owner)
        && cleanup.is_exception()
    {
        drop(ctx.catch());
    }
    Err(exception.map_or(error, |exception| ctx.throw(exception)))
}

fn insert<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: Value<'js>,
    source: Value<'js>,
    marker: Value<'js>,
) -> rquickjs::Result<()> {
    let range = child_range(ctx, parent, marker)?;
    insert_source(host, ctx, &range, source, 0)
}

// The range keeps its last reconciled nodes when a child computation is replaced.
fn child_range<'js>(
    ctx: &Ctx<'js>,
    parent: Value<'js>,
    marker: Value<'js>,
) -> rquickjs::Result<Array<'js>> {
    let range = Array::new(ctx.clone())?;
    range.set(0, parent)?;
    range.set(1, marker)?;
    Ok(range)
}

fn insert_source<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    range: &Array<'js>,
    source: Value<'js>,
    depth: usize,
) -> rquickjs::Result<()> {
    if source.is_function() {
        check_child(host, ctx, &mut { MAX_VALUES }, depth)?;
        let run = bound(
            host,
            ctx,
            vec![range.clone().into_value(), source],
            move |ctx, This(data), _| {
                let data = Array::from_js(&ctx, data)?;
                let range: Array = data.get(0)?;
                let source: Function = data.get(1)?;
                let host = host_from_ctx(&ctx)?;
                insert_source(&host, &ctx, &range, source.call(())?, depth + 1)?;
                ().into_js(&ctx)
            },
        )?;
        reactive::render_effect(ctx, &run)?;
        return Ok(());
    }
    let (source, dynamic) = memoize_run(host, ctx, source, &mut { MAX_VALUES }, depth)?;
    if dynamic {
        // The array effect tracks reads of the slot memos. Its owner keeps them
        // alive across its own re-runs and discards them when the source changes.
        let run = bound(
            host,
            ctx,
            vec![range.clone().into_value(), source],
            move |ctx, This(data), _| {
                let data = Array::from_js(&ctx, data)?;
                let range: Array = data.get(0)?;
                let source = data.get(1)?;
                let host = host_from_ctx(&ctx)?;
                show_range(&host, &ctx, &range, source, depth)?;
                ().into_js(&ctx)
            },
        )?;
        reactive::render_effect(ctx, &run)?;
    } else {
        show_range(host, ctx, range, source, depth)?;
    }
    Ok(())
}

fn memoize_run<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    source: Value<'js>,
    remaining: &mut usize,
    depth: usize,
) -> rquickjs::Result<(Value<'js>, bool)> {
    check_child(host, ctx, remaining, depth)?;
    if source.is_function() {
        return Ok((item_memo(host, ctx, source, depth)?, true));
    }
    let Some(array) = source.as_array() else {
        return Ok((source, false));
    };
    let len = array_len(
        ctx,
        array,
        *remaining,
        "JSX children exceed renderer limits",
    )?;
    let items = Array::new(ctx.clone())?;
    let mut dynamic = false;
    for i in 0..len {
        let (item, item_dynamic) = memoize_run(host, ctx, array.get(i)?, remaining, depth + 1)?;
        items.set(i, item)?;
        dynamic |= item_dynamic;
    }
    Ok((items.into_value(), dynamic))
}

fn item_memo<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    source: Value<'js>,
    depth: usize,
) -> rquickjs::Result<Value<'js>> {
    let run = bound(host, ctx, source, move |ctx, This(source), _| {
        let host = host_from_ctx(&ctx)?;
        let value = Function::from_value(source)?.call(())?;
        let (value, _) = memoize_run(&host, &ctx, value, &mut { MAX_VALUES }, depth + 1)?;
        Ok(value)
    })?;
    reactive::memo(ctx, &run)
}

fn show_range<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    range: &Array<'js>,
    source: Value<'js>,
    depth: usize,
) -> rquickjs::Result<()> {
    let parent = range.get(0)?;
    let marker = lookup_id(ctx, &range.get(1)?)?;
    let previous = range
        .get::<Option<Array>>(2)?
        .map_or_else(|| Array::new(ctx.clone()), Ok)?;
    let next = materialize_range(host, ctx, source, &previous, depth)?;
    reactive::untracked(ctx, || {
        reconcile(host, ctx, &parent, &previous, &next, marker)
    })??;
    range.set(2, next)
}

fn children_limit(ctx: &Ctx<'_>) -> rquickjs::Error {
    rquickjs::Exception::throw_range(ctx, "JSX children exceed renderer limits")
}

fn check_child(
    host: &Host,
    ctx: &Ctx<'_>,
    remaining: &mut usize,
    depth: usize,
) -> rquickjs::Result<()> {
    if depth >= MAX_DEPTH || *remaining == 0 {
        return Err(children_limit(ctx));
    }
    if remaining.is_multiple_of(64) && host.past_deadline() {
        return Err(host.runtime.extension().throw_interrupted(ctx));
    }
    *remaining -= 1;
    Ok(())
}

fn materialize_range<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    source: Value<'js>,
    previous: &Array<'js>,
    depth: usize,
) -> rquickjs::Result<Array<'js>> {
    let next = Array::new(ctx.clone())?;
    let mut index = 0;
    let mut budget = MAX_VALUES;
    materialize(
        host,
        ctx,
        source,
        previous,
        &next,
        &mut index,
        &mut budget,
        depth,
    )?;
    Ok(next)
}

#[expect(
    clippy::too_many_arguments,
    reason = "recursive traversal shares one budget and output position"
)]
fn materialize<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    val: Value<'js>,
    previous: &Array<'js>,
    next: &Array<'js>,
    index: &mut usize,
    remaining: &mut usize,
    depth: usize,
) -> rquickjs::Result<()> {
    check_child(host, ctx, remaining, depth)?;
    if val.is_null() || val.is_undefined() || val.is_bool() {
        return Ok(());
    }
    if let Some(function) = val.as_function() {
        let value = function.call(())?;
        return materialize(
            host,
            ctx,
            value,
            previous,
            next,
            index,
            remaining,
            depth + 1,
        );
    }
    if let Some(array) = val.as_array() {
        let len = array_len(
            ctx,
            array,
            *remaining,
            "JSX children exceed renderer limits",
        )?;
        for i in 0..len {
            materialize(
                host,
                ctx,
                array.get(i)?,
                previous,
                next,
                index,
                remaining,
                depth + 1,
            )?;
        }
        return Ok(());
    }
    let val = if val.is_string() || val.is_number() {
        let text = Coerced::<String>::from_js(ctx, val)?.0;
        let old = previous.get::<Value>(*index)?;
        if node::tag(host, &old) == Some(Tag::Literal) {
            apply(
                host,
                ctx,
                Mutation::SetText {
                    id: id(host, ctx, &old)?,
                    text,
                },
            )?;
            old
        } else {
            create(host, ctx, Tag::Literal, text)?
        }
    } else {
        id(host, ctx, &val)?;
        val
    };
    next.set(*index, val)?;
    *index += 1;
    Ok(())
}

fn lookup_id(ctx: &Ctx<'_>, val: &Value<'_>) -> rquickjs::Result<Option<crate::NodeId>> {
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    id(host_from_ctx(ctx)?.as_ref(), ctx, val).map(Some)
}

fn overlay_root<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    root: &Value<'js>,
) -> rquickjs::Result<Value<'js>> {
    let overlay = host.dom.overlay.borrow().clone();
    if let Some(overlay) = overlay {
        return overlay.restore(ctx);
    }
    let overlay = create(host, ctx, Tag::Stack, String::new())?;
    let style = Object::new(ctx.clone())?;
    for (key, value) in [
        ("position", "absolute"),
        ("width", "100%"),
        ("height", "100%"),
        ("pointerEvents", "box-none"),
    ] {
        style.set(key, value)?;
    }
    protocol::set_prop(host, ctx, &overlay, "style", style.into_value())?;
    let empty = Array::new(ctx.clone())?;
    let next = Array::new(ctx.clone())?;
    next.set(0, overlay.clone())?;
    reconcile_nodes(host, ctx, root, &empty, &next, None)?;
    *host.dom.overlay.borrow_mut() = Some(Persistent::save(ctx, overlay.clone()));
    Ok(overlay)
}

fn detach_overlay(host: &Host, ctx: &Ctx<'_>, overlay_id: crate::NodeId) -> rquickjs::Result<()> {
    let root = host.dom.overlay.borrow().clone();
    if let Some(root) = root {
        let root = root.restore(ctx)?;
        let parent = id(host, ctx, &root)?;
        let attached = host.inner().tree.borrow().parent(overlay_id).ok().flatten() == Some(parent);
        if attached {
            apply(
                host,
                ctx,
                Mutation::Detach {
                    parent,
                    child: overlay_id,
                },
            )?;
            state(host, ctx, &root)?
                .get::<_, Object>("children")?
                .remove(overlay_id.to_raw().to_string())?;
            drivers::set_attached(host, ctx, &[overlay_id], false)?;
        }
    }
    Ok(())
}

pub(super) fn top_overlay_event(
    host: &Host,
    name: &str,
    pointer: Option<crate::input::PointerEvent>,
) -> Result<bool, String> {
    let Some(root) = host.dom.overlay.borrow().clone() else {
        return Ok(false);
    };
    let _budget = host.budget("overlay", 0);
    host.with_turn(|ctx| {
        let result = (|| {
            let root = root.restore(&ctx)?;
            let root = id(host, &ctx, &root)?;
            let top = {
                let tree = host.inner().tree.borrow();
                let mut top = tree.first_child(root).ok().flatten();
                while let Some(id) = top {
                    let Some(next) = tree.next_sibling(id).ok().flatten() else {
                        break;
                    };
                    top = Some(next);
                }
                top
            };
            let Some(top) = top else { return Ok(false) };
            if let Some(pointer) = pointer
                && host
                    .inner()
                    .tree
                    .borrow()
                    .scene_rect(top)
                    .is_ok_and(|rect| {
                        pointer.x >= rect.x
                            && pointer.x <= rect.x + rect.w
                            && pointer.y >= rect.y
                            && pointer.y <= rect.y + rect.h
                    })
            {
                return Ok(false);
            }
            let node = lookup(host, &ctx, top)?;
            if node.is_null() {
                return Ok(false);
            }
            let props: Object = state(host, &ctx, &node)?.get("props")?;
            let Some(handler) = props.get::<_, Option<Function>>(name)? else {
                return Ok(false);
            };
            if let Some(pointer) = pointer {
                let event = Object::new(ctx.clone())?;
                event.set("sceneX", pointer.x)?;
                event.set("sceneY", pointer.y)?;
                handler.call::<_, ()>((event,))?;
            } else {
                handler.call::<_, ()>(())?;
            }
            Ok(true)
        })();
        host.finish(&ctx, "overlay", result)
    })
}

fn divide<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    values: &Array<'js>,
) -> rquickjs::Result<(Array<'js>, Array<'js>)> {
    let overlay = Array::new(ctx.clone())?;
    let normal = Array::new(ctx.clone())?;
    for value in values.iter::<Value>() {
        let value = value?;
        let array = if node::tag(host, &value) == Some(Tag::Overlay) {
            &overlay
        } else {
            &normal
        };
        array.set(array.len(), value)?;
    }
    Ok((normal, overlay))
}

fn reconcile<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: &Value<'js>,
    old: &Array<'js>,
    next: &Array<'js>,
    before: Option<crate::NodeId>,
) -> rquickjs::Result<()> {
    let overlay = host.dom.overlay.borrow().clone();
    if let Some(overlay) = overlay {
        let overlay = overlay.restore(ctx)?;
        let contains_overlay = |values: &Array<'_>| {
            values
                .iter::<Value>()
                .any(|value| value.is_ok_and(|value| node::tag(host, &value) == Some(Tag::Overlay)))
        };
        if *parent != overlay && (contains_overlay(old) || contains_overlay(next)) {
            let (old, old_overlays) = divide(host, ctx, old)?;
            let (next, next_overlays) = divide(host, ctx, next)?;
            let marker = before.filter(|marker| {
                host.inner().tree.borrow().parent(*marker).ok().flatten()
                    == id(host, ctx, parent).ok()
            });
            reconcile_nodes(host, ctx, parent, &old, &next, marker)?;
            if !old_overlays.is_empty() || !next_overlays.is_empty() {
                reconcile_nodes(host, ctx, &overlay, &old_overlays, &next_overlays, None)?;
            }
            return Ok(());
        }
    }
    reconcile_nodes(host, ctx, parent, old, next, before)
}

fn reconcile_nodes<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: &Value<'js>,
    old: &Array<'js>,
    next: &Array<'js>,
    before: Option<crate::NodeId>,
) -> rquickjs::Result<()> {
    let parent_id = id(host, ctx, parent)?;
    let old_ids = old
        .iter::<Value>()
        .map(|v| v.and_then(|v| id(host, ctx, &v)))
        .collect::<rquickjs::Result<Vec<_>>>()?;
    let next_ids = next
        .iter::<Value>()
        .map(|v| v.and_then(|v| id(host, ctx, &v)))
        .collect::<rquickjs::Result<Vec<_>>>()?;
    let moved = {
        let tree = host.inner().tree.borrow();
        next_ids
            .iter()
            .filter_map(|&node| {
                tree.parent(node)
                    .ok()
                    .flatten()
                    .filter(|&old| old != parent_id)
                    .map(|old| (node, old))
            })
            .collect::<Vec<_>>()
    };
    let (removed, added) = if old_ids == next_ids || host.dom.scroll_controllers.borrow().is_empty()
    {
        (Vec::new(), Vec::new())
    } else {
        let tree = host.inner().tree.borrow();
        let next = next_ids.iter().copied().collect::<HashSet<_>>();
        let removed = old_ids
            .iter()
            .copied()
            .filter(|id| !next.contains(id) && tree.parent(*id).ok().flatten() == Some(parent_id))
            .collect();
        let added = next_ids
            .iter()
            .copied()
            .filter(|id| tree.parent(*id).ok().flatten().is_none())
            .collect();
        (removed, added)
    };
    let attached: Object = state(host, ctx, parent)?.get("children")?;
    apply(
        host,
        ctx,
        Mutation::ReconcileRange {
            parent: parent_id,
            previous: old_ids.clone(),
            next: next_ids.clone(),
            before,
        },
    )?;
    for (child, owner) in moved {
        let owner = lookup(host, ctx, owner)?;
        if !owner.is_null() {
            state(host, ctx, &owner)?
                .get::<_, Object>("children")?
                .remove(child.to_raw().to_string())?;
        }
    }
    for id in old_ids {
        attached.remove(id.to_raw().to_string())?;
    }
    for (i, id) in next_ids.into_iter().enumerate() {
        attached.set(id.to_raw().to_string(), next.get::<Value>(i)?)?;
    }
    drivers::set_attached(host, ctx, &removed, false)?;
    drivers::set_attached(host, ctx, &added, true)?;
    if matches!(node::tag(host, parent), Some(Tag::Text)) {
        node::refresh_ancestor_paragraphs(host, ctx, Some(parent_id))?;
    }
    Ok(())
}

/// Copies descriptors through QuickJS, preserving lazy component getters.
fn merge<'js>(ctx: &Ctx<'js>, sources: &[Value<'js>]) -> rquickjs::Result<Value<'js>> {
    node::copy_props(ctx, sources)
}

//! Reactive property spreads. Each effect owns one managed spread state.

use rustc_hash::FxHashMap;

use super::js::{self, Ctx, Function, Value};
use super::kernel::{
    AtomId, ClassBuilder, ClassToken, EdgeSlot, InstanceHandle, array_length, bound_fn,
    define_atom, delete_atom, get_atom, get_index, has_atom, null_object, own_property_atoms,
    strict_eq,
};
use super::{
    Host, child_range_value, host_from_ctx, insert_source_value, props, reactive, show_range_value,
    type_error,
};

struct SpreadData {
    parent: Option<EdgeSlot>,
    source: Option<EdgeSlot>,
    snapshot: Option<EdgeSlot>,
    range: Option<EdgeSlot>,
    children_source: Option<EdgeSlot>,
    has_children_source: bool,
    revision: u64,
    enclosing: Option<reactive::Owner>,
    children_owner: Option<reactive::Owner>,
    skip_children: bool,
    multi: bool,
}

pub(super) fn install(ctx: &Ctx<'_>) -> js::Result<()> {
    ClassBuilder::<SpreadData>::new("Spread").build(ctx)?;
    Ok(())
}

pub(super) fn wrapped<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    let args = std::array::from_fn(|i| {
        args.get(i)
            .cloned()
            .unwrap_or_else(|| Value::new_undefined(ctx.clone()))
    });
    create(host, ctx, args)
}

pub(super) fn create<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    args: [Value<'js>; 4],
) -> js::Result<Value<'js>> {
    let [parent, source, skip_children, multi] = args;
    fn optional_bool(ctx: &Ctx<'_>, value: &Value<'_>) -> js::Result<bool> {
        if value.is_null() || value.is_undefined() {
            return Ok(false);
        }
        value
            .as_bool()
            .ok_or_else(|| type_error(ctx, "expected a spread flag"))
    }
    let skip_children = optional_bool(ctx, &skip_children)?;
    let multi = optional_bool(ctx, &multi)?;
    let snapshot = null_object(ctx)?;
    let token = ClassToken::<SpreadData>::of(ctx)?;
    let enclosing = reactive::owner_handle(ctx)?;
    let (holder, _) = token.instantiate_with_edges(
        ctx,
        SpreadData {
            parent: None,
            source: None,
            snapshot: None,
            range: None,
            children_source: None,
            has_children_source: true,
            revision: 0,
            enclosing,
            children_owner: None,
            skip_children,
            multi,
        },
        |edges| {
            // Note: populate initial edges right in the callback via `edges` after instantiating?
            // `instantiate_with_edges` runs BEFORE `&mut SpreadData` is touched, so store slots
            // via `borrow_mut` right below, or push here if order is fixed. Let's push after below.
            let _ = edges;
            Ok(())
        },
    )?;
    let inst = token
        .instance(ctx, &holder)
        .ok_or_else(|| type_error(ctx, "failed to create Spread instance"))?;
    inst.borrow_mut(ctx, |data, edges| {
        data.parent = (!parent.is_undefined())
            .then(|| edges.push(ctx, &parent))
            .transpose()?;
        data.source = (!source.is_undefined())
            .then(|| edges.push(ctx, &source))
            .transpose()?;
        data.snapshot = Some(edges.push(ctx, snapshot.as_value())?);
        Ok(())
    })?;
    let render = bound_fn(ctx, &[holder], |ctx, _this, _args, captures| {
        let host = host_from_ctx(ctx)?;
        let holder = captures.first().ok_or(js::Error::Unknown)?;
        let token = ClassToken::<SpreadData>::of(ctx)?;
        if let Some(inst) = token.instance(ctx, holder) {
            host.with_current(ctx, || -> js::Result<Value<'_>> {
                run(&host, ctx, &inst)?;
                Ok(Value::new_undefined(ctx.clone()))
            })?;
        }
        Ok(Value::new_undefined(ctx.clone()))
    })?;
    reactive::render_effect_value(ctx, &render.into_value())
}

fn read_opt_slot<'js>(
    ctx: &Ctx<'js>,
    edges: &super::kernel::EdgeMut<'_>,
    slot: Option<EdgeSlot>,
) -> js::Result<Value<'js>> {
    match slot {
        Some(s) => edges.get(ctx, s),
        None => Ok(Value::new_undefined(ctx.clone())),
    }
}

fn run<'js>(host: &Host, ctx: &Ctx<'js>, inst: &InstanceHandle<SpreadData>) -> js::Result<()> {
    let (parent, source, snapshot, enclosing, skip, multi, revision) =
        inst.borrow_mut(ctx, |data, edges| {
            data.revision = data.revision.wrapping_add(1);
            let parent = read_opt_slot(ctx, edges, data.parent)?;
            let source = read_opt_slot(ctx, edges, data.source)?;
            let snapshot = read_opt_slot(ctx, edges, data.snapshot)?;
            Ok((
                parent,
                source,
                snapshot,
                data.enclosing,
                data.skip_children,
                data.multi,
                data.revision,
            ))
        })?;
    let current =
        || -> js::Result<bool> { inst.borrow(ctx, |data, _| Ok(data.revision == revision)) };
    let source = if source.is_function() {
        Function::from_value(source)?.call::<_, Value<'_>>(())?
    } else {
        source
    };
    if !current()? {
        return Ok(());
    }
    let mut sources = Vec::new();
    if multi {
        if source.is_array() {
            let length_atom = host.dom.fixed_atom(ctx, "length")?;
            let length = array_length(
                ctx,
                &source,
                &length_atom,
                1024,
                "JSX spreads exceed renderer limits",
            )?;
            if !current()? {
                return Ok(());
            }
            sources
                .try_reserve(length as usize)
                .map_err(|_| js::Error::Allocation)?;
            for index in 0..length {
                let value = get_index(ctx, &source, index)?;
                if !current()? {
                    return Ok(());
                }
                if value.is_object() {
                    sources.push(value);
                }
            }
        }
    } else if source.is_object() {
        sources.push(source);
    }
    let children_atom = host.dom.fixed_atom(ctx, "children")?;
    let mut children_source = Value::new_undefined(ctx.clone());
    let mut order = Vec::new();
    let mut winners: FxHashMap<AtomId, (super::kernel::GcAtom, Value<'_>)> = FxHashMap::default();
    for source in sources.iter().rev() {
        let atoms = own_property_atoms(ctx, source, false, true)?;
        if !current()? {
            return Ok(());
        }
        for atom in atoms {
            check_deadline(host, ctx)?;
            if atom.id() == children_atom.id() {
                if !skip {
                    children_source = source.clone();
                }
            } else {
                winners.entry(atom.id()).or_insert_with(|| {
                    order.push(atom.id());
                    (atom, source.clone())
                });
            }
        }
    }
    let set = |atom: &super::kernel::GcAtom, value: Value<'js>| {
        let do_set =
            || reactive::untracked(ctx, || props::set_atom(host, ctx, &parent, atom, value))?;
        if let Some(owner) = enclosing {
            reactive::with_owner(ctx, owner, do_set)?
        } else {
            do_set()
        }
    };
    for id in order {
        check_deadline(host, ctx)?;
        let (atom, winner) = &winners[&id];
        let value = get_atom(ctx, winner, atom)?;
        if !current()? {
            return Ok(());
        }
        let previous = get_atom(ctx, &snapshot, atom)?;
        if !strict_eq(ctx, &value, &previous) || !has_atom(ctx, &snapshot, atom)? {
            set(atom, value.clone())?;
            if !current()? {
                return Ok(());
            }
            define_atom(ctx, &snapshot, atom, &value)?;
        }
    }
    for atom in own_property_atoms(ctx, &snapshot, false, true)? {
        check_deadline(host, ctx)?;
        if !winners.contains_key(&atom.id()) {
            set(&atom, Value::new_undefined(ctx.clone()))?;
            if !current()? {
                return Ok(());
            }
            delete_atom(ctx, &snapshot, &atom)?;
        }
    }
    if !skip {
        update_children(host, ctx, inst, revision, &parent, &children_source)?;
    }
    Ok(())
}

fn check_deadline(host: &Host, ctx: &Ctx<'_>) -> js::Result<()> {
    if host.should_abort() {
        return Err(host.runtime.extension().throw_interrupted(ctx));
    }
    Ok(())
}

fn update_children<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    inst: &InstanceHandle<SpreadData>,
    revision: u64,
    parent: &Value<'js>,
    next: &Value<'js>,
) -> js::Result<()> {
    let current =
        || -> js::Result<bool> { inst.borrow(ctx, |data, _| Ok(data.revision == revision)) };
    enum Action<'js> {
        Noop,
        Transition {
            range: Value<'js>,
            enclosing: Option<reactive::Owner>,
            old_owner: Option<reactive::Owner>,
        },
    }
    let action = inst.borrow_mut(ctx, |data, edges| {
        if data.has_children_source {
            let previous = read_opt_slot(ctx, edges, data.children_source)?;
            if strict_eq(ctx, &previous, next) {
                return Ok(Action::Noop);
            }
        }
        data.has_children_source = false;
        if let Some(old_slot) = data.children_source.take() {
            edges.remove(ctx, old_slot)?;
        }
        let range = read_opt_slot(ctx, edges, data.range)?;
        let old_owner = data.children_owner.take();
        Ok(Action::Transition {
            range,
            enclosing: data.enclosing,
            old_owner,
        })
    })?;
    let Action::Transition {
        range,
        enclosing,
        old_owner,
    } = action
    else {
        return Ok(());
    };
    let mut created = None;
    let result = (|| -> js::Result<()> {
        if let Some(owner) = old_owner
            && reactive::is_owner_live(ctx, owner)
        {
            reactive::dispose_owner(ctx, owner)?;
        }
        if !current()? {
            return Ok(());
        }
        if next.is_undefined() {
            return clear_range(host, ctx, &range);
        }
        let range = if range.is_undefined() {
            let range = child_range_value(host, ctx, parent, &Value::new_undefined(ctx.clone()))?;
            if !current()? {
                return Ok(());
            }
            inst.borrow_mut(ctx, |data, edges| {
                if let Some(old) = data.range.take() {
                    edges.remove(ctx, old)?;
                }
                data.range = Some(edges.push(ctx, &range)?);
                Ok(())
            })?;
            range
        } else {
            range
        };
        let start = || -> js::Result<()> {
            let owner = reactive::owner_handle(ctx)?.ok_or(js::Error::Unknown)?;
            created = Some(owner);
            if let Some(enclosing) = enclosing {
                reactive::dispose_with(ctx, owner, enclosing)?;
            }
            if !current()? || !reactive::is_owner_live(ctx, owner) {
                return Ok(());
            }
            inst.borrow_mut(ctx, |data, _| {
                data.children_owner = Some(owner);
                Ok(())
            })?;
            let read = read_children_fn(host, ctx, next)?;
            insert_source_value(host, ctx, &range, &read.into_value(), 0)
        };
        if let Some(enclosing) = enclosing {
            reactive::with_root_under(ctx, enclosing, start)?.1
        } else {
            reactive::with_root(ctx, start)?.1
        }
    })();
    if result.is_ok()
        && current()?
        && created.is_none_or(|owner| reactive::is_owner_live(ctx, owner))
    {
        inst.borrow_mut(ctx, |data, edges| {
            data.has_children_source = true;
            if !next.is_undefined() {
                data.children_source = Some(edges.push(ctx, next)?);
            }
            Ok(())
        })?;
        return Ok(());
    }
    let exception = ctx.has_exception().then(|| ctx.catch());
    if current()? {
        inst.borrow_mut(ctx, |data, _| {
            data.children_owner = None;
            Ok(())
        })?;
    }
    if let Some(owner) = created
        && reactive::is_owner_live(ctx, owner)
        && reactive::dispose_owner(ctx, owner).is_err()
        && ctx.has_exception()
    {
        drop(ctx.catch());
    }
    if current()? {
        let range = inst.borrow(ctx, |data, edges| match data.range {
            Some(s) => edges.get(ctx, s),
            None => Ok(Value::new_undefined(ctx.clone())),
        })?;
        if clear_range(host, ctx, &range).is_err() && ctx.has_exception() {
            drop(ctx.catch());
        }
    }
    if let Some(exception) = exception {
        return Err(ctx.throw(exception));
    }
    result
}

fn clear_range<'js>(host: &Host, ctx: &Ctx<'js>, range: &Value<'js>) -> js::Result<()> {
    if range.is_undefined() {
        return Ok(());
    }
    show_range_value(host, ctx, range, &Value::new_undefined(ctx.clone()), 0)
}

pub(super) fn read_children_fn<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    source: &Value<'js>,
) -> js::Result<Function<'js>> {
    let children_atom = host.dom.fixed_atom(ctx, "children")?;
    bound_fn(
        ctx,
        std::slice::from_ref(source),
        move |ctx, _this, _args, captures| {
            let source = captures.first().ok_or(js::Error::Unknown)?;
            get_atom(ctx, source, &children_atom)
        },
    )
}

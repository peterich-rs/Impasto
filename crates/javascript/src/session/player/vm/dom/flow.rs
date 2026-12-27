//! Safe control-flow reactive helpers: `cond` and keyed `each`.

use std::collections::VecDeque;

use rustc_hash::FxHashMap;

use super::js::{self, Array, Ctx, Function, Value};
use super::kernel::{
    AtomId, ClassBuilder, ClassToken, EdgeMut, EdgeSlot, GcAtom, InstanceHandle, ValueIdentity,
    array_length, bound_fn, define_index, get_index, is_array, is_big_int, to_bool, to_number,
    value_identity,
};
use super::{Host, MAX_VALUES, host_from_ctx, reactive, type_error};

pub(super) fn cond<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    let when = args
        .first()
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    if !when.is_function() {
        return Err(type_error(ctx, "expected a conditional function"));
    }
    let yes = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let no = args
        .get(2)
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let truth = bound_fn(ctx, &[when], |ctx, _this, _args, captures| {
        let func = Function::from_value(captures[0].clone())?;
        let val: Value = func.call(())?;
        Ok(Value::new_bool(ctx.clone(), to_bool(ctx, &val)?))
    })?;
    let condition = reactive::memo_value(ctx, &truth.into_value(), false)?;
    let branch = bound_fn(ctx, &[condition, yes, no], |ctx, _this, _args, captures| {
        let cond_fn = Function::from_value(captures[0].clone())?;
        let val: Value = cond_fn.call(())?;
        let branch = &captures[if val.as_bool().unwrap_or(false) { 1 } else { 2 }];
        if branch.is_undefined() || branch.is_null() {
            return Ok(Value::new_undefined(ctx.clone()));
        }
        reactive::untracked(ctx, || {
            Function::from_value(branch.clone())?.call::<_, Value<'_>>(())
        })?
    })?;
    reactive::memo_value(ctx, &branch.into_value(), false)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum KeyId {
    String(AtomId),
    BigInt(AtomId),
    Number(u64),
    Identity(ValueIdentity),
}

enum Key {
    String(GcAtom),
    BigInt(GcAtom),
    Number(u64),
    Identity(ValueIdentity, EdgeSlot),
}

impl Key {
    fn id(&self) -> KeyId {
        match self {
            Self::String(atom) => KeyId::String(atom.id()),
            Self::BigInt(atom) => KeyId::BigInt(atom.id()),
            Self::Number(bits) => KeyId::Number(*bits),
            Self::Identity(id, _) => KeyId::Identity(*id),
        }
    }

    fn release(self, edges: &mut EdgeMut<'_>, ctx: &Ctx<'_>) -> js::Result<()> {
        if let Self::Identity(_, slot) = self {
            edges.remove(ctx, slot)?;
        }
        Ok(())
    }
}

struct Row {
    key: Key,
    owner: reactive::Owner,
    values: [EdgeSlot; 3],
}

struct EachRowsData {
    owner: reactive::Owner,
    callbacks: [Option<EdgeSlot>; 3],
    revision: u64,
    rows: Vec<Row>,
}

pub(super) fn install(ctx: &Ctx<'_>) -> js::Result<()> {
    ClassBuilder::<EachRowsData>::new("EachRows").build(ctx)?;
    Ok(())
}

pub(super) fn each<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    let owner = reactive::owner_handle(ctx)?
        .ok_or_else(|| type_error(ctx, "<Each> needs a reactive owner"))?;
    let read = args
        .first()
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let render = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let key = args
        .get(2)
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    if !read.is_function()
        || !render.is_function()
        || (!key.is_null() && !key.is_undefined() && !key.is_function())
    {
        return Err(type_error(ctx, "expected <Each> callbacks"));
    }
    let token = ClassToken::<EachRowsData>::of(ctx)?;
    let holder = token.instantiate(
        ctx,
        EachRowsData {
            owner,
            callbacks: [None, None, None],
            revision: 0,
            rows: Vec::new(),
        },
    )?;
    let inst = token
        .instance(ctx, &holder)
        .ok_or_else(|| type_error(ctx, "failed to create EachRows"))?;
    inst.borrow_mut(ctx, |state, edges| {
        state.callbacks = [
            Some(edges.push(ctx, &read)?),
            Some(edges.push(ctx, &render)?),
            (!key.is_null() && !key.is_undefined())
                .then(|| edges.push(ctx, &key))
                .transpose()?,
        ];
        Ok(())
    })?;
    let run = bound_fn(ctx, &[holder], |ctx, _this, _args, captures| {
        let host = host_from_ctx(ctx)?;
        let holder = captures.first().ok_or(js::Error::Unknown)?;
        let token = ClassToken::<EachRowsData>::of(ctx)?;
        let inst = token
            .instance(ctx, holder)
            .ok_or_else(|| type_error(ctx, "invalid Each state"))?;
        host.with_current(ctx, || update(&host, ctx, &inst))
    })?;
    reactive::memo_value(ctx, &run.into_value(), false)
}

enum StagedKey<'js> {
    String(GcAtom),
    BigInt(GcAtom),
    Number(u64),
    Identity(ValueIdentity, Value<'js>),
}

impl StagedKey<'_> {
    fn id(&self) -> KeyId {
        match self {
            Self::String(atom) => KeyId::String(atom.id()),
            Self::BigInt(atom) => KeyId::BigInt(atom.id()),
            Self::Number(bits) => KeyId::Number(*bits),
            Self::Identity(id, _) => KeyId::Identity(*id),
        }
    }

    fn publish(self, ctx: &Ctx<'_>, edges: &mut EdgeMut<'_>) -> js::Result<Key> {
        Ok(match self {
            Self::String(atom) => Key::String(atom),
            Self::BigInt(atom) => Key::BigInt(atom),
            Self::Number(bits) => Key::Number(bits),
            Self::Identity(id, value) => Key::Identity(id, edges.push(ctx, &value)?),
        })
    }
}

struct StagedRow<'js> {
    key: StagedKey<'js>,
    owner: reactive::Owner,
    values: [Value<'js>; 3],
}

fn row_key<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<StagedKey<'js>> {
    if is_big_int(&value) {
        return Ok(StagedKey::BigInt(GcAtom::from_value(ctx, &value)?));
    }
    if value.is_string() {
        return Ok(StagedKey::String(GcAtom::from_value(ctx, &value)?));
    }
    if value.is_number() {
        let number = to_number(ctx, &value)?;
        let bits = if number == 0.0 {
            0
        } else if number.is_nan() {
            f64::NAN.to_bits()
        } else {
            number.to_bits()
        };
        return Ok(StagedKey::Number(bits));
    }
    Ok(StagedKey::Identity(value_identity(&value), value))
}

fn update<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    inst: &InstanceHandle<EachRowsData>,
) -> js::Result<Value<'js>> {
    let (owner, [read, render, key_fn], revision, mut available) =
        inst.borrow_mut(ctx, |state, edges| {
            state.revision = state.revision.wrapping_add(1);
            let mut available = FxHashMap::<KeyId, VecDeque<usize>>::default();
            available
                .try_reserve(state.rows.len())
                .map_err(|_| js::Error::Allocation)?;
            for (index, row) in state.rows.iter().enumerate() {
                available.entry(row.key.id()).or_default().push_back(index);
            }
            let read = edges.get(ctx, state.callbacks[0].ok_or(js::Error::Unknown)?)?;
            let render = edges.get(ctx, state.callbacks[1].ok_or(js::Error::Unknown)?)?;
            let key_fn = match state.callbacks[2] {
                Some(slot) => edges.get(ctx, slot)?,
                None => Value::new_undefined(ctx.clone()),
            };
            Ok((
                state.owner,
                [read, render, key_fn],
                state.revision,
                available,
            ))
        })?;
    let current = || -> js::Result<bool> { inst.borrow(ctx, |s, _| Ok(s.revision == revision)) };
    let ensure_current = || -> js::Result<bool> {
        if reactive::is_owner_live(ctx, owner) {
            current()
        } else {
            Err(type_error(ctx, "<Each> owner was disposed during update"))
        }
    };
    let items: Value = Function::from_value(read)?.call(())?;
    if !ensure_current()? {
        return Ok(Value::new_undefined(ctx.clone()));
    }
    let length = if items.is_undefined() || items.is_null() {
        0
    } else if is_array(ctx, &items) {
        let length_atom = host.dom.fixed_atom(ctx, "length")?;
        array_length(
            ctx,
            &items,
            &length_atom,
            MAX_VALUES,
            "<Each> exceeds the item limit",
        )?
    } else {
        return Err(type_error(ctx, "expected an array from <Each>"));
    };
    let output = Array::new(ctx.clone())?;
    let mut next: Vec<StagedRow<'js>> = Vec::new();
    let mut created = Vec::new();
    let mut writes: Vec<(usize, Value<'js>, Value<'js>)> = Vec::new();
    next.try_reserve(length as usize)
        .map_err(|_| js::Error::Allocation)?;
    created
        .try_reserve(length as usize)
        .map_err(|_| js::Error::Allocation)?;
    writes
        .try_reserve(length as usize)
        .map_err(|_| js::Error::Allocation)?;
    let key_fn_callable = key_fn
        .is_function()
        .then(|| Function::from_value(key_fn))
        .transpose()?;
    let render_fn = Function::from_value(render)?;
    let result = reactive::flush_with(ctx, || -> js::Result<bool> {
        for index in 0..length {
            if host.should_abort() {
                return Err(host.runtime.extension().throw_interrupted(ctx));
            }
            let item = get_index(ctx, &items, index)?;
            if !ensure_current()? {
                return Ok(false);
            }
            let index_i32 = i32::try_from(index).map_err(|_| js::Error::Allocation)?;
            let index_value = Value::new_int(ctx.clone(), index_i32);
            let key_value = if let Some(key_fn) = &key_fn_callable {
                reactive::untracked(ctx, || -> js::Result<Value<'js>> {
                    key_fn.call((item.clone(), index_value.clone()))
                })??
            } else {
                item.clone()
            };
            let staged_key = row_key(ctx, key_value)?;
            if !ensure_current()? {
                return Ok(false);
            }
            let (row_owner, values) = if let Some(prev_idx) = available
                .get_mut(&staged_key.id())
                .and_then(VecDeque::pop_front)
            {
                let (row_owner, values) = inst.borrow(ctx, |state, edges| {
                    let row = &state.rows[prev_idx];
                    Ok((
                        row.owner,
                        [
                            edges.get(ctx, row.values[0])?,
                            edges.get(ctx, row.values[1])?,
                            edges.get(ctx, row.values[2])?,
                        ],
                    ))
                })?;
                writes.push((next.len(), item, index_value));
                (row_owner, values)
            } else {
                let (_, row) = reactive::with_root_under(ctx, owner, || -> js::Result<_> {
                    let row_owner = reactive::owner_handle(ctx)?
                        .ok_or_else(|| type_error(ctx, "list row has no owner"))?;
                    created.push(row_owner);
                    reactive::dispose_with(ctx, row_owner, owner)?;
                    let item_sig = reactive::signal(ctx, &item)?;
                    let idx_sig = reactive::signal(ctx, &index_value)?;
                    let view: Value = render_fn.call((item_sig.clone(), idx_sig.clone()))?;
                    Ok((row_owner, [item_sig, idx_sig, view]))
                })?;
                row?
            };
            if !ensure_current()? {
                return Ok(false);
            }
            define_index(ctx, output.as_value(), index, &values[2])?;
            next.push(StagedRow {
                key: staged_key,
                owner: row_owner,
                values,
            });
        }
        for (index, item, position) in writes {
            if !ensure_current()? {
                return Ok(false);
            }
            let [item_signal, index_signal, _] = &next[index].values;
            reactive::write(ctx, item_signal, &item)?;
            reactive::write(ctx, index_signal, &position)?;
        }
        ensure_current()
    });
    let live = matches!(&result, Ok(Ok(true)));
    if !live {
        let exception = ctx.has_exception().then(|| ctx.catch());
        for row_owner in created {
            if reactive::is_owner_live(ctx, row_owner)
                && reactive::dispose_owner(ctx, row_owner).is_err()
                && ctx.has_exception()
            {
                drop(ctx.catch());
            }
        }
        if !current()? && reactive::is_owner_live(ctx, owner) {
            return Ok(Value::new_undefined(ctx.clone()));
        }
        if let Some(exception) = exception {
            return Err(ctx.throw(exception));
        }
        let _ = result??;
        return Ok(Value::new_undefined(ctx.clone()));
    }
    let old_owners: Vec<reactive::Owner> = inst.borrow_mut(ctx, |state, edges| {
        let mut published = Vec::with_capacity(next.len());
        for staged in next {
            published.push(Row {
                key: staged.key.publish(ctx, edges)?,
                owner: staged.owner,
                values: [
                    edges.push(ctx, &staged.values[0])?,
                    edges.push(ctx, &staged.values[1])?,
                    edges.push(ctx, &staged.values[2])?,
                ],
            });
        }
        let previous = std::mem::replace(&mut state.rows, published);
        let mut removed = available.into_values().flatten().collect::<Vec<_>>();
        removed.sort_unstable();
        let mut owners = Vec::new();
        for (index, row) in previous.into_iter().enumerate() {
            if removed.binary_search(&index).is_ok() {
                owners.push(row.owner);
            }
            row.key.release(edges, ctx)?;
            for slot in row.values {
                edges.remove(ctx, slot)?;
            }
        }
        Ok(owners)
    })?;
    let mut error = None;
    let mut pending = None;
    for row_owner in old_owners {
        if reactive::is_owner_live(ctx, row_owner)
            && let Err(failure) = reactive::dispose_owner(ctx, row_owner)
        {
            let exception = ctx.has_exception().then(|| ctx.catch());
            if error.is_none() {
                pending = exception;
                error = Some(failure);
            }
        }
    }
    if !current()? && reactive::is_owner_live(ctx, owner) {
        return Ok(Value::new_undefined(ctx.clone()));
    }
    // Always publish `output` even when disposing removed row owners threw so
    // removed nodes are not left orphaned as live zombies in `impasto::ui::Tree`.
    if let Some(exception) = pending {
        let _ = host_from_ctx(ctx).map(|host| {
            let err = ctx.throw(exception);
            host.stash_fault(ctx, "reactive", err)
        });
    } else if let Some(failure) = error {
        let _ = host_from_ctx(ctx).map(|host| host.stash_fault(ctx, "reactive", failure));
    }
    Ok(output.into_value())
}

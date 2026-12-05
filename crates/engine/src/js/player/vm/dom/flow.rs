//! Conditional and keyed children. The reactive owner holds each branch and row.

use std::collections::VecDeque;

use rquickjs::{Class, JsLifetime, class::Trace};

use super::*;

pub(super) fn cond<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    when: Function<'js>,
    yes: Value<'js>,
    no: Value<'js>,
) -> rquickjs::Result<Value<'js>> {
    let truth = bound(host, ctx, when, |ctx, This(when), _| {
        let value: Value = Function::from_value(when)?.call(())?;
        let value = Coerced::<bool>::from_js(&ctx, value)?.0;
        value.into_js(&ctx)
    })?;
    let condition = reactive::memo(ctx, &truth)?;
    let branch = bound(host, ctx, vec![condition, yes, no], |ctx, This(data), _| {
        let data = Array::from_js(&ctx, data)?;
        let condition: Function = data.get(0)?;
        let index = if condition.call::<_, bool>(())? { 1 } else { 2 };
        match data.get::<Option<Function>>(index)? {
            Some(render) => reactive::untracked(&ctx, || render.call(()))?,
            None => ().into_js(&ctx),
        }
    })?;
    reactive::memo(ctx, &branch)
}

#[derive(Clone, Trace, JsLifetime)]
struct Row<'js> {
    #[qjs(skip_trace)]
    owner: reactive::Owner,
    #[qjs(skip_trace)]
    disposed: Rc<Cell<bool>>,
    item: Value<'js>,
    index: Value<'js>,
    view: Value<'js>,
}

impl Row<'_> {
    fn dispose(&self, ctx: &Ctx<'_>) -> rquickjs::Result<()> {
        if self.disposed.get() {
            return Ok(());
        }
        reactive::dispose_owner(ctx, self.owner)
    }
}

#[derive(Clone, Trace, JsLifetime)]
enum Key<'js> {
    #[qjs(skip_trace)]
    String(String),
    #[qjs(skip_trace)]
    Number(u64),
    Identity(Value<'js>),
}

impl<'js> Key<'js> {
    fn new(value: Value<'js>) -> rquickjs::Result<Self> {
        if let Some(text) = value.as_string() {
            return Ok(Self::String(text.to_string()?));
        }
        if let Some(number) = value.as_number() {
            return Ok(Self::Number(if number == 0.0 {
                0
            } else if number.is_nan() {
                f64::NAN.to_bits()
            } else {
                number.to_bits()
            }));
        }
        Ok(Self::Identity(value))
    }
}

impl PartialEq for Key<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => a == b,
            (Self::Identity(a), Self::Identity(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Key<'_> {}

impl std::hash::Hash for Key<'_> {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        std::mem::discriminant(self).hash(h);
        match self {
            Self::String(key) => key.hash(h),
            Self::Number(key) => key.hash(h),
            Self::Identity(key) => key.hash(h),
        }
    }
}

#[derive(Clone, Trace, JsLifetime)]
struct KeyedRow<'js> {
    key: Key<'js>,
    row: Row<'js>,
}

#[derive(Trace, JsLifetime)]
#[rquickjs::class]
struct EachRows<'js> {
    rows: Vec<KeyedRow<'js>>,
    #[qjs(skip_trace)]
    owner: reactive::Owner,
    read: Function<'js>,
    render: Function<'js>,
    key: Option<Function<'js>>,
}

pub(super) fn each<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    read: Value<'js>,
    render: Value<'js>,
    key: Value<'js>,
) -> rquickjs::Result<Value<'js>> {
    let owner = reactive::owner_handle(ctx)?
        .ok_or_else(|| type_error(ctx, "<Each> needs a reactive owner"))?;
    let rows = Class::instance(
        ctx.clone(),
        EachRows {
            rows: Vec::new(),
            owner,
            read: Function::from_value(read)?,
            render: Function::from_value(render)?,
            key: Option::<Function>::from_js(ctx, key)?,
        },
    )?;
    let run = bound(host, ctx, rows, update)?;
    reactive::memo(ctx, &run)
}

fn update<'js>(
    ctx: Ctx<'js>,
    This(value): This<Value<'js>>,
    _: Rest<Value<'js>>,
) -> rquickjs::Result<Value<'js>> {
    let rows = Class::<EachRows>::from_js(&ctx, value)?;
    let (owner, read, render, key, previous) = {
        let rows = rows.borrow();
        (
            rows.owner,
            rows.read.clone(),
            rows.render.clone(),
            rows.key.clone(),
            rows.rows.clone(),
        )
    };
    let Some(items) = read.call::<_, Option<Array>>(())? else {
        for KeyedRow { row, .. } in previous {
            row.dispose(&ctx)?;
        }
        rows.borrow_mut().rows.clear();
        return Array::new(ctx).map(Array::into_value);
    };
    let len = array_len(&ctx, &items, MAX_VALUES, "<Each> exceeds the item limit")?;
    let mut available = HashMap::<_, VecDeque<_>>::new();
    for KeyedRow { key, row } in previous {
        available.entry(key).or_default().push_back(row);
    }
    let mut next = Vec::with_capacity(len);
    let output = Array::new(ctx.clone())?;
    let mut created = Vec::new();
    let result = reactive::batch(&ctx, || -> rquickjs::Result<()> {
        let mut updates = Vec::new();
        for index in 0..len {
            let item: Value = items.get(index)?;
            let index_value = index.into_js(&ctx)?;
            let key = match &key {
                Some(key) => {
                    reactive::untracked(&ctx, || key.call((item.clone(), index_value.clone())))??
                }
                None => item.clone(),
            };
            let key = Key::new(key)?;
            let row = if let Some(row) = available.get_mut(&key).and_then(VecDeque::pop_front) {
                updates.push((row.item.clone(), row.index.clone(), item, index_value));
                row
            } else {
                let disposed = Rc::new(Cell::new(false));
                let (_, row) =
                    reactive::with_root_under(&ctx, owner, || -> rquickjs::Result<_> {
                        let root = reactive::owner_handle(&ctx)?
                            .ok_or_else(|| type_error(&ctx, "list row has no owner"))?;
                        created.push((root, Rc::clone(&disposed)));
                        let flag = Rc::clone(&disposed);
                        let cleanup = Function::new(ctx.clone(), move || flag.set(true))?;
                        reactive::on_cleanup(&ctx, &cleanup)?;
                        reactive::dispose_with(&ctx, root, owner)?;
                        let item = reactive::signal(&ctx, &item)?;
                        let index = reactive::signal(&ctx, &index_value)?;
                        let view = render.call((item.clone(), index.clone()))?;
                        Ok(Row {
                            owner: root,
                            disposed,
                            item,
                            index,
                            view,
                        })
                    })?;
                row?
            };
            output.set(index, row.view.clone())?;
            next.push(KeyedRow { key, row });
        }
        for (item_signal, index_signal, item, index) in updates {
            reactive::write(&ctx, &item_signal, &item)?;
            reactive::write(&ctx, &index_signal, &index)?;
        }
        Ok(())
    })
    .and_then(|result| result);
    if let Err(error) = result {
        let exception = error.is_exception().then(|| ctx.catch());
        for (owner, disposed) in created {
            if !disposed.get()
                && reactive::dispose_owner(&ctx, owner).is_err_and(|error| error.is_exception())
            {
                drop(ctx.catch());
            }
        }
        return Err(exception.map_or(error, |exception| ctx.throw(exception)));
    }
    for row in available.into_values().flatten() {
        row.dispose(&ctx)?;
    }
    rows.borrow_mut().rows = next;
    Ok(output.into_value())
}

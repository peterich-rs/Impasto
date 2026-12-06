//! Reactive property spreads. Each effect owns one traced spread state.

use std::ffi::c_int;
use std::ptr::{self, NonNull};

use javascript::runtime::extension::reactive::RawRenderer;
use rquickjs::{Error, Result, qjs};
use rustc_hash::FxHashMap;

use super::{Host, child_range_raw, insert_source_raw, props, raw, reactive, show_range_raw};

struct SpreadData {
    parent: qjs::JSValue,
    source: qjs::JSValue,
    snapshot: qjs::JSValue,
    range: qjs::JSValue,
    children_source: qjs::JSValue,
    enclosing: Option<reactive::Owner>,
    children_owner: Option<reactive::Owner>,
    skip_children: bool,
    multi: bool,
}

impl SpreadData {
    fn edges(&self) -> [qjs::JSValue; 5] {
        [
            self.parent,
            self.source,
            self.snapshot,
            self.range,
            self.children_source,
        ]
    }
}

#[allow(unsafe_code, reason = "releases the class-owned spread state")]
unsafe extern "C" fn finalize(rt: *mut qjs::JSRuntime, value: qjs::JSValue) {
    // SAFETY: this class owns a SpreadData box, which is taken once by the finalizer.
    unsafe {
        let pointer: *mut SpreadData = qjs::JS_GetOpaque(value, qjs::JS_GetClassID(value)).cast();
        if let Some(pointer) = NonNull::new(pointer) {
            let data = Box::from_raw(pointer.as_ptr());
            for edge in data.edges() {
                qjs::JS_FreeValueRT(rt, edge);
            }
        }
    }
}

#[allow(unsafe_code, reason = "traces the class-owned spread edges")]
unsafe extern "C" fn mark(rt: *mut qjs::JSRuntime, value: qjs::JSValue, mark: qjs::JS_MarkFunc) {
    // SAFETY: class registration guarantees the type, and the collector keeps it live.
    unsafe {
        let pointer: *const SpreadData = qjs::JS_GetOpaque(value, qjs::JS_GetClassID(value)).cast();
        if let Some(data) = pointer.as_ref() {
            for edge in data.edges() {
                qjs::JS_MarkValue(rt, edge, mark);
            }
        }
    }
}

#[allow(unsafe_code, reason = "registers the runtime-local SpreadData class")]
pub(super) fn install(host: &Host, context: raw::Context<'_>) -> Result<()> {
    // SAFETY: the context is live and locked during installation.
    unsafe {
        let rt = qjs::JS_GetRuntime(context.cx);
        let mut class = 0;
        qjs::JS_NewClassID(rt, &mut class);
        let descriptor = qjs::JSClassDef {
            class_name: c"Spread".as_ptr(),
            finalizer: Some(finalize),
            gc_mark: Some(mark),
            call: None,
            exotic: ptr::null_mut(),
        };
        if qjs::JS_NewClass(rt, class, &descriptor) < 0 {
            return Err(Error::Allocation);
        }
        host.dom.spread_class.set(class);
    }
    Ok(())
}

#[allow(unsafe_code, reason = "borrows the raw JSX spread call frame")]
pub(super) unsafe extern "C" fn entry(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS lends the active context and argument array to this callback.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            create(
                frame.host,
                frame.context,
                &frame.renderer,
                [frame.arg(0), frame.arg(1), frame.arg(2), frame.arg(3)],
            )
        })
    }
}

#[allow(
    unsafe_code,
    reason = "installation adapters hand borrowed values to the raw spread"
)]
pub(super) fn wrapped<'js>(
    host: &Host,
    ctx: &rquickjs::Ctx<'js>,
    args: &[rquickjs::Value<'js>],
) -> Result<rquickjs::Value<'js>> {
    let context = raw::Context::from_ctx(ctx);
    let args = std::array::from_fn(|i| {
        args.get(i)
            .map_or(qjs::JS_UNDEFINED, rquickjs::Value::as_raw)
    });
    // SAFETY: ctx keeps the primary context locked and args remain rooted by the caller.
    unsafe {
        let value = reactive::with_raw_renderer(context.cx, |renderer| {
            create(host, context, &renderer, args)
        })
        .ok_or(Error::Unknown)??;
        Ok(rquickjs::Value::from_raw(
            ctx.clone(),
            context.owned(value)?.take(),
        ))
    }
}

#[allow(
    unsafe_code,
    reason = "creates and roots the spread holder and raw effect"
)]
pub(super) fn create(
    host: &Host,
    ctx: raw::Context<'_>,
    renderer: &RawRenderer<'_>,
    args: [qjs::JSValue; 4],
) -> Result<qjs::JSValue> {
    let [parent, source, skip_children, multi] = args;
    let class = host.dom.spread_class.get();
    // SAFETY: the holder and every retained JS argument belong to this live frame.
    unsafe {
        fn optional_bool(ctx: raw::Context<'_>, value: qjs::JSValue) -> Result<bool> {
            // SAFETY: value is live on ctx and bool payload is read only for bools.
            unsafe {
                if qjs::JS_IsNull(value) || qjs::JS_IsUndefined(value) {
                    return Ok(false);
                }
                if qjs::JS_IsBool(value) {
                    return Ok(qjs::JS_VALUE_GET_BOOL(value));
                }
            }
            ctx.throw_type(c"expected a spread flag");
            Err(Error::Exception)
        }
        let skip_children = optional_bool(ctx, skip_children)?;
        let multi = optional_bool(ctx, multi)?;
        let snapshot = ctx.null_object()?;
        let holder = ctx.owned(qjs::JS_NewObjectClass(ctx.cx, class))?;
        if qjs::JS_SetPrototype(ctx.cx, holder.raw(), qjs::JS_NULL) < 0 {
            return Err(Error::Exception);
        }
        let data = Box::new(SpreadData {
            parent: ctx.dup(parent),
            source: ctx.dup(source),
            snapshot: snapshot.take(),
            range: qjs::JS_UNDEFINED,
            children_source: qjs::JS_UNDEFINED,
            enclosing: renderer.owner_handle(),
            children_owner: None,
            skip_children,
            multi,
        });
        let pointer = Box::into_raw(data);
        if qjs::JS_SetOpaque(holder.raw(), pointer.cast()) < 0 {
            for edge in Box::from_raw(pointer).edges() {
                qjs::JS_FreeValue(ctx.cx, edge);
            }
            return Err(Error::Allocation);
        }
        let render = ctx.function(effect, 0, &mut [holder.raw()])?;
        Ok(renderer.render_effect(render.raw()))
    }
}

#[allow(
    unsafe_code,
    reason = "uses a class-checked spread holder rooted in function data"
)]
unsafe extern "C" fn effect(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    _argc: c_int,
    _argv: *mut qjs::JSValue,
    _magic: c_int,
    captures: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS roots captures[0] until the call returns.
    unsafe {
        raw::enter(cx, 0, ptr::null_mut(), |frame| {
            let data = qjs::JS_GetOpaque(*captures, frame.host.dom.spread_class.get()).cast();
            if let Some(pointer) = NonNull::new(data) {
                run(&frame, pointer)?;
            }
            Ok(qjs::JS_UNDEFINED)
        })
    }
}

#[allow(
    unsafe_code,
    reason = "reads spread slots and enumerates live objects on the frame context"
)]
fn run(frame: &raw::Frame<'_>, pointer: NonNull<SpreadData>) -> Result<()> {
    let context = frame.context;
    let host = frame.host;
    let renderer = &frame.renderer;
    // SAFETY: the holder roots these immutable edges for the duration of the callback.
    let (parent, source, snapshot, enclosing, skip, multi) = unsafe {
        let data = pointer.as_ref();
        (
            data.parent,
            data.source,
            data.snapshot,
            data.enclosing,
            data.skip_children,
            data.multi,
        )
    };
    let source = if context.is_function(source) {
        context.call(source, qjs::JS_UNDEFINED, &mut [])?
    } else {
        context.owned(context.dup(source))?
    };
    let mut sources = Vec::new();
    // SAFETY: source and indexed values stay rooted as long as their guards live.
    unsafe {
        if multi {
            if qjs::JS_IsArray(source.raw()) {
                let length = context.array_length(
                    source.raw(),
                    host.dom.fixed_atom("length"),
                    1024,
                    c"JSX spreads exceed renderer limits",
                )?;
                sources
                    .try_reserve(length as usize)
                    .map_err(|_| Error::Allocation)?;
                for index in 0..length {
                    let value = context.index(source.raw(), index)?;
                    if qjs::JS_IsObject(value.raw()) {
                        sources.push(value);
                    }
                }
            }
        } else if qjs::JS_IsObject(source.raw()) {
            sources.push(source);
        }
    }
    let children = host.dom.fixed_atom("children");
    let mut children_source = qjs::JS_UNDEFINED;
    let mut tables = Vec::new();
    let mut order = Vec::new();
    let mut winners = FxHashMap::default();
    for source in &sources {
        let properties = properties(context, source.raw())?;
        for atom in properties.atoms() {
            check_deadline(frame)?;
            if atom == children {
                if !skip {
                    children_source = source.raw();
                }
            } else if winners.insert(atom, source.raw()).is_none() {
                order.push(atom);
            }
        }
        tables.push(properties);
    }
    let set = |atom, value| {
        let set = || renderer.untracked(|| props::set_atom(host, context, parent, atom, value));
        if let Some(owner) = enclosing {
            renderer.with_owner(owner, set)?
        } else {
            set()
        }
    };
    for atom in order {
        check_deadline(frame)?;
        let value = context.get(winners[&atom], atom)?;
        let previous = context.get(snapshot, atom)?;
        if !context.equal(value.raw(), previous.raw()) || !context.has(snapshot, atom)? {
            set(atom, value.raw())?;
            context.define(snapshot, atom, value.raw())?;
        }
    }
    for atom in properties(context, snapshot)?.atoms() {
        check_deadline(frame)?;
        if !winners.contains_key(&atom) {
            set(atom, qjs::JS_UNDEFINED)?;
            context.delete(snapshot, atom)?;
        }
    }
    if !skip {
        update_children(frame, pointer, parent, children_source)?;
    }
    Ok(())
}

fn properties(context: raw::Context<'_>, object: qjs::JSValue) -> Result<raw::Properties<'_>> {
    context.properties(object, qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_ENUM_ONLY)
}

fn check_deadline(frame: &raw::Frame<'_>) -> Result<()> {
    if frame.host.past_deadline() {
        return Err(frame
            .context
            .local(|ctx| frame.host.runtime.extension().throw_interrupted(ctx)));
    }
    Ok(())
}

#[allow(
    unsafe_code,
    reason = "replaces independent child owners and owned slots on the rooted spread"
)]
fn update_children(
    frame: &raw::Frame<'_>,
    mut pointer: NonNull<SpreadData>,
    parent: qjs::JSValue,
    next: qjs::JSValue,
) -> Result<()> {
    let context = frame.context;
    let renderer = &frame.renderer;
    let host = frame.host;
    // SAFETY: the C function captures the holder. Copy the fields before calling JS.
    let (previous, range, enclosing) = unsafe {
        let data = pointer.as_ref();
        (data.children_source, data.range, data.enclosing)
    };
    if context.equal(previous, next) {
        return Ok(());
    }
    let range = context.owned(context.dup(range))?;
    // SAFETY: the holder is uniquely accessed for this field replacement.
    let old_owner = unsafe { pointer.as_mut().children_owner.take() };
    let mut created = None;
    let result = (|| {
        if let Some(owner) = old_owner
            && renderer.is_owner_live(owner)
        {
            renderer.dispose_owner(owner)?;
        }
        // SAFETY: next and range are rooted for this call.
        if unsafe { qjs::JS_IsUndefined(next) } {
            return clear_range(frame, range.raw());
        }
        // SAFETY: range is an owned guard on the frame context.
        let range = if unsafe { qjs::JS_IsUndefined(range.raw()) } {
            let range = child_range_raw(host, context, parent, qjs::JS_UNDEFINED)?;
            // SAFETY: the slot was empty and owns a new reference.
            unsafe { pointer.as_mut().range = context.dup(range.raw()) };
            range
        } else {
            range
        };
        let start = || {
            let owner = renderer.owner_handle().ok_or(Error::Unknown)?;
            created = Some(owner);
            if let Some(enclosing) = enclosing {
                renderer.dispose_with(owner, enclosing)?;
            }
            let read = context.function(read_children, 0, &mut [next])?;
            insert_source_raw(host, context, renderer, range.raw(), read.raw(), 0)
        };
        if let Some(enclosing) = enclosing {
            renderer.with_root_under(enclosing, start)?.1
        } else {
            renderer.with_root(start)?.1
        }
    })();
    if let Err(error) = result {
        let exception = context.exception();
        // SAFETY: the data is still live and the taken value is released outside its borrow.
        let (previous, range) = unsafe {
            let data = pointer.as_mut();
            (
                std::mem::replace(&mut data.children_source, qjs::JS_UNDEFINED),
                data.range,
            )
        };
        let _previous = context.owned(previous)?;
        let range = context.owned(context.dup(range))?;
        if let Some(owner) = created
            && renderer.is_owner_live(owner)
            && renderer.dispose_owner(owner).is_err()
        {
            drop(context.exception());
        }
        if clear_range(frame, range.raw()).is_err() {
            drop(context.exception());
        }
        if let Some(exception) = exception {
            context.restore_exception(exception);
        }
        return Err(error);
    }
    // SAFETY: publish the new child snapshot before releasing the displaced edge.
    let previous = unsafe {
        let data = pointer.as_mut();
        data.children_owner = created;
        std::mem::replace(&mut data.children_source, context.dup(next))
    };
    let _previous = context.owned(previous)?;
    Ok(())
}

#[allow(
    unsafe_code,
    reason = "checks the empty child range sentinel on the frame context"
)]
fn clear_range(frame: &raw::Frame<'_>, range: qjs::JSValue) -> Result<()> {
    // SAFETY: range is rooted in the holder or by its caller.
    if unsafe { qjs::JS_IsUndefined(range) } {
        return Ok(());
    }
    show_range_raw(
        frame.host,
        frame.context,
        &frame.renderer,
        range,
        qjs::JS_UNDEFINED,
        0,
    )
}

#[allow(
    unsafe_code,
    reason = "reads a pre-interned children property from rooted function data"
)]
pub(super) unsafe extern "C" fn read_children(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    _argc: c_int,
    _argv: *mut qjs::JSValue,
    _magic: c_int,
    captures: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: captures[0] is the live winning source for this callback.
    unsafe {
        raw::enter(cx, 0, ptr::null_mut(), |frame| {
            frame
                .context
                .get(*captures, frame.host.dom.fixed_atom("children"))
                .map(raw::Owned::take)
        })
    }
}

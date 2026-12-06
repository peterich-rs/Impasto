//! Conditional and keyed children backed by the native reactive graph.

use std::collections::VecDeque;
use std::ffi::c_int;
use std::ptr::{self, NonNull};

use rquickjs::{Error, Result, qjs};
use rustc_hash::FxHashMap;

use super::{Host, MAX_VALUES, raw, reactive};

#[expect(
    unsafe_code,
    reason = "conditional captures and values belong to the native frame"
)]
unsafe extern "C" fn cond_truth(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    _argc: c_int,
    _argv: *mut qjs::JSValue,
    _magic: c_int,
    captures: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the C function owns one capture containing the callable condition.
    unsafe {
        raw::enter(cx, 0, ptr::null_mut(), |frame| {
            let value = frame.context.call(*captures, qjs::JS_UNDEFINED, &mut [])?;
            let truth = qjs::JS_ToBool(cx, value.raw());
            if truth < 0 {
                return Err(Error::Exception);
            }
            Ok(qjs::JS_MKVAL(qjs::JS_TAG_BOOL, truth))
        })
    }
}

#[expect(
    unsafe_code,
    reason = "conditional captures and values belong to the native frame"
)]
unsafe extern "C" fn cond_branch(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    _argc: c_int,
    _argv: *mut qjs::JSValue,
    _magic: c_int,
    captures: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the C function owns [truth memo, yes, no] for the entire call.
    unsafe {
        raw::enter(cx, 0, ptr::null_mut(), |frame| {
            let value = frame.context.call(*captures, qjs::JS_UNDEFINED, &mut [])?;
            let branch = *captures.add(if qjs::JS_VALUE_GET_BOOL(value.raw()) {
                1
            } else {
                2
            });
            if qjs::JS_IsUndefined(branch) || qjs::JS_IsNull(branch) {
                return Ok(qjs::JS_UNDEFINED);
            }
            frame.renderer.untracked(|| {
                frame
                    .context
                    .call(branch, qjs::JS_UNDEFINED, &mut [])
                    .map(raw::Owned::take)
            })
        })
    }
}

#[expect(unsafe_code, reason = "uses the raw memo API on frame-owned callables")]
pub(super) fn cond(frame: &raw::Frame<'_>) -> Result<qjs::JSValue> {
    let context = frame.context;
    let when = frame.arg(0);
    if !context.is_function(when) {
        return Ok(context.throw_type(c"expected a conditional function"));
    }
    let truth = context.function(cond_truth, 0, &mut [when])?;
    // SAFETY: both functions are live callables in this frame.
    unsafe {
        let condition = context.owned(frame.renderer.memo(truth.raw(), false))?;
        let branch = context.function(
            cond_branch,
            0,
            &mut [condition.raw(), frame.arg(1), frame.arg(2)],
        )?;
        Ok(frame.renderer.memo(branch.raw(), false))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    String(qjs::JSAtom),
    BigInt(qjs::JSAtom),
    Number(u64),
    Identity(i32, u64),
}

struct Row {
    key: Key,
    identity: qjs::JSValue,
    owner: reactive::Owner,
    values: [qjs::JSValue; 3],
}

struct EachRowsData {
    owner: reactive::Owner,
    callbacks: [qjs::JSValue; 3],
    revision: u64,
    rows: Vec<Row>,
}

#[expect(
    unsafe_code,
    reason = "takes ownership of Each state from its QuickJS class"
)]
unsafe extern "C" fn finalize(rt: *mut qjs::JSRuntime, value: qjs::JSValue) {
    // SAFETY: QuickJS calls this only for its EachRows class. The finalizer
    // owns the box and releases all values with the class runtime.
    unsafe {
        let pointer: *mut EachRowsData = qjs::JS_GetOpaque(value, qjs::JS_GetClassID(value)).cast();
        if let Some(pointer) = NonNull::new(pointer) {
            let state = Box::from_raw(pointer.as_ptr());
            for callback in state.callbacks {
                qjs::JS_FreeValueRT(rt, callback);
            }
            for row in state.rows {
                for value in [row.identity, row.values[0], row.values[1], row.values[2]] {
                    qjs::JS_FreeValueRT(rt, value);
                }
                if let Key::String(atom) | Key::BigInt(atom) = row.key {
                    qjs::JS_FreeAtomRT(rt, atom);
                }
            }
        }
    }
}

#[expect(unsafe_code, reason = "traces the QuickJS edges owned by Each state")]
unsafe extern "C" fn mark(rt: *mut qjs::JSRuntime, value: qjs::JSValue, mark: qjs::JS_MarkFunc) {
    // SAFETY: this is the EachRows class's mark callback and the opaque data
    // remains live while the runtime visits its owned edges.
    unsafe {
        let pointer: *const EachRowsData =
            qjs::JS_GetOpaque(value, qjs::JS_GetClassID(value)).cast();
        if let Some(state) = pointer.as_ref() {
            for callback in state.callbacks {
                qjs::JS_MarkValue(rt, callback, mark);
            }
            for row in &state.rows {
                for value in [row.identity, row.values[0], row.values[1], row.values[2]] {
                    qjs::JS_MarkValue(rt, value, mark);
                }
            }
        }
    }
}

#[expect(
    unsafe_code,
    reason = "registers the runtime-local EachRows opaque class"
)]
pub(super) fn install(host: &Host, context: raw::Context<'_>) -> Result<()> {
    // SAFETY: installation is on the locked primary context before any Each entry.
    unsafe {
        let runtime = qjs::JS_GetRuntime(context.cx);
        let mut class = 0;
        qjs::JS_NewClassID(runtime, &mut class);
        let definition = qjs::JSClassDef {
            class_name: c"EachRows".as_ptr(),
            finalizer: Some(finalize),
            gc_mark: Some(mark),
            call: None,
            exotic: ptr::null_mut(),
        };
        if qjs::JS_NewClass(runtime, class, &definition) < 0 {
            return Err(Error::Allocation);
        }
        host.dom.each_class.set(class);
    }
    Ok(())
}

#[expect(
    unsafe_code,
    reason = "creates native Each state and links a raw memo to it"
)]
pub(super) fn each(frame: &raw::Frame<'_>) -> Result<qjs::JSValue> {
    let context = frame.context;
    let Some(owner) = frame.renderer.owner_handle() else {
        return Ok(context.throw_type(c"<Each> needs a reactive owner"));
    };
    let callbacks = [frame.arg(0), frame.arg(1), frame.arg(2)];
    let class = frame.host.dom.each_class.get();
    // SAFETY: arguments are borrowed on the current frame and the native
    // class is registered on this context. The state owns duplicated callbacks.
    unsafe {
        let [read, render, key] = callbacks;
        if !context.is_function(read)
            || !context.is_function(render)
            || (!qjs::JS_IsNull(key) && !qjs::JS_IsUndefined(key) && !context.is_function(key))
        {
            return Ok(context.throw_type(c"expected <Each> callbacks"));
        }
        let object = context.owned(qjs::JS_NewObjectClass(context.cx, class))?;
        if qjs::JS_SetPrototype(context.cx, object.raw(), qjs::JS_NULL) < 0 {
            return Err(Error::Exception);
        }
        let state = Box::new(EachRowsData {
            owner,
            callbacks: callbacks.map(|value| context.dup(value)),
            revision: 0,
            rows: Vec::new(),
        });
        let pointer = Box::into_raw(state);
        if qjs::JS_SetOpaque(object.raw(), pointer.cast()) < 0 {
            for value in Box::from_raw(pointer).callbacks {
                qjs::JS_FreeValue(context.cx, value);
            }
            return Err(Error::Allocation);
        }
        let callback = context.function(each_update, 0, &mut [object.raw()])?;
        Ok(frame.renderer.memo(callback.raw(), false))
    }
}

#[expect(
    unsafe_code,
    reason = "resolves the class-checked Each holder from the native callback"
)]
unsafe extern "C" fn each_update(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    _argc: c_int,
    _argv: *mut qjs::JSValue,
    _magic: c_int,
    captures: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: captures[0] roots the holder for the complete update, including
    // calls to user code. The registered class is checked before casting.
    unsafe {
        raw::enter(cx, 0, ptr::null_mut(), |frame| {
            let holder = *captures;
            let pointer = qjs::JS_GetOpaque(holder, frame.host.dom.each_class.get()).cast();
            let Some(pointer) = NonNull::new(pointer) else {
                return Ok(frame.context.throw_type(c"invalid <Each> state"));
            };
            update(&frame, pointer)
        })
    }
}

struct StagedRow<'frame> {
    key: Key,
    atom: Option<raw::OwnedAtom<'frame>>,
    identity: Option<raw::Owned<'frame>>,
    owner: reactive::Owner,
    values: [raw::Owned<'frame>; 3],
}

impl StagedRow<'_> {
    fn publish(self) -> Row {
        if let Some(atom) = self.atom {
            atom.take();
        }
        Row {
            key: self.key,
            identity: self.identity.map_or(qjs::JS_UNDEFINED, raw::Owned::take),
            owner: self.owner,
            values: self.values.map(raw::Owned::take),
        }
    }
}

#[expect(
    unsafe_code,
    reason = "stages keys with the tag and ownership of the source value"
)]
fn row_key<'frame>(
    context: raw::Context<'frame>,
    value: raw::Owned<'frame>,
) -> Result<(
    Key,
    Option<raw::OwnedAtom<'frame>>,
    Option<raw::Owned<'frame>>,
)> {
    // SAFETY: the value remains live while inspecting the tag and payload.
    let tag = unsafe {
        if qjs::JS_IsBigInt(value.raw()) {
            let atom = context.atom(value.raw())?;
            return Ok((Key::BigInt(atom.raw()), Some(atom), None));
        }
        qjs::JS_VALUE_GET_NORM_TAG(value.raw())
    };
    match tag {
        qjs::JS_TAG_STRING => {
            let atom = context.atom(value.raw())?;
            Ok((Key::String(atom.raw()), Some(atom), None))
        }
        qjs::JS_TAG_INT | qjs::JS_TAG_FLOAT64 => {
            let number = context.number(value.raw())?;
            let bits = if number == 0.0 {
                0
            } else if number.is_nan() {
                f64::NAN.to_bits()
            } else {
                number.to_bits()
            };
            Ok((Key::Number(bits), None, None))
        }
        _ => {
            // SAFETY: refcounted values carry a pointer. Immediate values carry a scalar.
            let bits = unsafe {
                if qjs::JS_VALUE_HAS_REF_COUNT(value.raw()) {
                    qjs::JS_VALUE_GET_PTR(value.raw()).addr() as u64
                } else {
                    qjs::JS_VALUE_GET_INT(value.raw()) as u32 as u64
                }
            };
            Ok((Key::Identity(tag, bits), None, Some(value)))
        }
    }
}

#[expect(
    unsafe_code,
    reason = "uses a rooted Each holder and the borrowed reactive frame"
)]
fn update(frame: &raw::Frame<'_>, pointer: NonNull<EachRowsData>) -> Result<qjs::JSValue> {
    let context = frame.context;
    let renderer = &frame.renderer;
    // SAFETY: the C function roots the class instance. End the data borrow
    // before any call that can execute JS, allocate in QuickJS, or drop a value.
    let (owner, [read, render, key_fn], revision, mut available) = unsafe {
        let state = &mut *pointer.as_ptr();
        state.revision = state.revision.wrapping_add(1);
        let mut available = FxHashMap::<_, VecDeque<_>>::default();
        available
            .try_reserve(state.rows.len())
            .map_err(|_| Error::Allocation)?;
        for (index, row) in state.rows.iter().enumerate() {
            available.entry(row.key).or_default().push_back(index);
        }
        (state.owner, state.callbacks, state.revision, available)
    };
    let current = || {
        // SAFETY: the holder remains captured and this check only reads its revision.
        unsafe { pointer.as_ref().revision == revision }
    };
    let ensure_current = || {
        if renderer.is_owner_live(owner) {
            Ok(current())
        } else {
            Err(context.type_error("<Each> owner was disposed during update"))
        }
    };
    let items = context.call(read, qjs::JS_UNDEFINED, &mut [])?;
    if !ensure_current()? {
        return Ok(qjs::JS_UNDEFINED);
    }
    // SAFETY: items remains owned throughout this update.
    let length = unsafe {
        if qjs::JS_IsUndefined(items.raw()) || qjs::JS_IsNull(items.raw()) {
            0
        } else if qjs::JS_IsArray(items.raw()) {
            context.array_length(
                items.raw(),
                frame.host.dom.fixed_atom("length"),
                MAX_VALUES,
                c"<Each> exceeds the item limit",
            )?
        } else {
            return Ok(context.throw_type(c"expected an array from <Each>"));
        }
    };
    // SAFETY: this array is an owned allocation on the live context.
    let output = context.owned(unsafe { qjs::JS_NewArray(context.cx) })?;
    let mut next = Vec::new();
    let mut published = Vec::new();
    let mut created = Vec::new();
    let mut writes = Vec::new();
    next.try_reserve(length as usize)
        .map_err(|_| Error::Allocation)?;
    published
        .try_reserve(length as usize)
        .map_err(|_| Error::Allocation)?;
    created
        .try_reserve(length as usize)
        .map_err(|_| Error::Allocation)?;
    writes
        .try_reserve(length as usize)
        .map_err(|_| Error::Allocation)?;
    let result = renderer
        .flush_with(|| {
            for index in 0..length {
                if frame.host.past_deadline() {
                    return Err(
                        context.local(|ctx| frame.host.runtime.extension().throw_interrupted(ctx))
                    );
                }
                let item = context.index(items.raw(), index)?;
                if !ensure_current()? {
                    return Ok(());
                }
                let index_value = qjs::JS_MKVAL(qjs::JS_TAG_INT, index as i32);
                let key_value = if context.is_function(key_fn) {
                    renderer.untracked(|| {
                        context.call(key_fn, qjs::JS_UNDEFINED, &mut [item.raw(), index_value])
                    })?
                } else {
                    context.owned(context.dup(item.raw()))?
                };
                let (key, atom, identity) = row_key(context, key_value)?;
                if !ensure_current()? {
                    return Ok(());
                }
                let (row_owner, values) =
                    if let Some(previous) = available.get_mut(&key).and_then(VecDeque::pop_front) {
                        // SAFETY: the revision test guarantees the row index still belongs to the same state.
                        let (row_owner, values) = unsafe {
                            let row = &pointer.as_ref().rows[previous];
                            (
                                row.owner,
                                row.values.map(|value| context.owned(context.dup(value))),
                            )
                        };
                        writes.push((next.len(), item, index_value));
                        let [a, b, c] = values;
                        (row_owner, [a?, b?, c?])
                    } else {
                        let (_, row) = renderer.with_root_under(owner, || {
                            let Some(row_owner) = renderer.owner_handle() else {
                                context.throw_type(c"list row has no owner");
                                return Err(Error::Exception);
                            };
                            created.push(row_owner);
                            renderer.dispose_with(row_owner, owner)?;
                            // SAFETY: the two initial values live in the renderer frame.
                            let item = context.owned(unsafe { renderer.signal(item.raw()) })?;
                            // SAFETY: the index is an immediate number in the same frame.
                            let index = context.owned(unsafe { renderer.signal(index_value) })?;
                            let view = context.call(
                                render,
                                qjs::JS_UNDEFINED,
                                &mut [item.raw(), index.raw()],
                            )?;
                            Ok((row_owner, [item, index, view]))
                        })?;
                        row?
                    };
                if !ensure_current()? {
                    return Ok(());
                }
                // SAFETY: the fresh array consumes a duplicate of the rooted view reference.
                let status = unsafe {
                    qjs::JS_DefinePropertyValueUint32(
                        context.cx,
                        output.raw(),
                        index,
                        context.dup(values[2].raw()),
                        qjs::JS_PROP_C_W_E as i32,
                    )
                };
                if status < 0 {
                    return Err(Error::Exception);
                }
                next.push(StagedRow {
                    key,
                    atom,
                    identity,
                    owner: row_owner,
                    values,
                });
            }
            for (index, item, position) in writes {
                if !ensure_current()? {
                    return Ok(());
                }
                let [item_signal, index_signal, _] = &next[index].values;
                // SAFETY: the staged signal and values stay rooted across both writes.
                unsafe {
                    renderer.write(item_signal.raw(), item.raw())?;
                    renderer.write(index_signal.raw(), position)?;
                }
            }
            Ok(())
        })
        .and_then(|result| result)
        .and_then(|()| ensure_current());
    if !matches!(result, Ok(true)) {
        let exception = context.exception();
        for owner in created {
            if renderer.is_owner_live(owner) && renderer.dispose_owner(owner).is_err() {
                drop(context.exception());
            }
        }
        if !current() && renderer.is_owner_live(owner) {
            return Ok(qjs::JS_UNDEFINED);
        }
        if let Some(exception) = exception {
            context.restore_exception(exception);
        }
        return result.map(|_| qjs::JS_UNDEFINED);
    }
    published.extend(next.into_iter().map(StagedRow::publish));
    // SAFETY: same revision and live owner as at the start. Publish before
    // calling cleanup or releasing old values.
    let previous = unsafe { std::mem::replace(&mut (*pointer.as_ptr()).rows, published) };
    let mut removed = available.into_values().flatten().collect::<Vec<_>>();
    removed.sort_unstable();
    let mut error = None;
    let mut pending = None;
    // SAFETY: context is live and locked throughout this callback.
    let runtime = unsafe { qjs::JS_GetRuntime(context.cx) };
    for (index, row) in previous.into_iter().enumerate() {
        if removed.binary_search(&index).is_ok()
            && renderer.is_owner_live(row.owner)
            && let Err(failure) = renderer.dispose_owner(row.owner)
        {
            let exception = context.exception();
            if error.is_none() {
                pending = exception;
                error = Some(failure);
            }
        }
        // SAFETY: each old edge belonged to the replaced vector and is released once.
        unsafe {
            qjs::JS_FreeValue(context.cx, row.identity);
            for value in row.values {
                qjs::JS_FreeValue(context.cx, value);
            }
            if let Key::String(atom) | Key::BigInt(atom) = row.key {
                qjs::JS_FreeAtomRT(runtime, atom);
            }
        }
    }
    if !current() && renderer.is_owner_live(owner) {
        return Ok(qjs::JS_UNDEFINED);
    }
    if let Some(exception) = pending {
        context.restore_exception(exception);
    }
    error.map_or_else(|| Ok(output.take()), Err)
}

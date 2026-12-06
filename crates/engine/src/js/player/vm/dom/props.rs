//! Atom-based JSX property dispatch and reactive prop captures.

use std::ffi::c_int;
use std::ptr;
use std::sync::Arc;

use rquickjs::{Result, qjs};

use crate::tree::ops::Op;

use super::{Host, PropId, bindings, insert_raw, node, protocol, raw, reactive};

#[expect(
    unsafe_code,
    reason = "handles borrows supplied by QuickJS's property call"
)]
pub(super) unsafe extern "C" fn set(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS supplies the live context and a borrowed argument array.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            let name = name_atom(frame.context, frame.arg(1))?;
            if frame.host.dom.prop_id(name.raw()) == Some(PropId::Children) {
                insert_raw(
                    frame.host,
                    frame.context,
                    &frame.renderer,
                    frame.arg(0),
                    frame.arg(2),
                    qjs::JS_UNDEFINED,
                )?;
            } else {
                set_atom(
                    frame.host,
                    frame.context,
                    frame.arg(0),
                    name.raw(),
                    frame.arg(2),
                )?;
            }
            Ok(qjs::JS_UNDEFINED)
        })
    }
}

#[expect(
    unsafe_code,
    reason = "registers a native reactive binding from borrowed QuickJS inputs"
)]
pub(super) unsafe extern "C" fn bind(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS supplies the live context and a borrowed argument array.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            let context = frame.context;
            let host = frame.host;
            let parent = frame.arg(0);
            let getter = frame.arg(2);
            let name = name_atom(context, frame.arg(1))?;
            if host.dom.prop_id(name.raw()) == Some(PropId::Children) {
                insert_raw(
                    host,
                    context,
                    &frame.renderer,
                    parent,
                    getter,
                    qjs::JS_UNDEFINED,
                )?;
                return Ok(qjs::JS_UNDEFINED);
            }
            Ok(frame.renderer.bind(parent, name.raw(), getter, bound))
        })
    }
}

#[expect(unsafe_code, reason = "uses a graph binding's rooted inputs")]
unsafe fn bound(
    cx: *mut qjs::JSContext,
    target: qjs::JSValue,
    name: qjs::JSAtom,
    getter: qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the binding roots all three inputs on the locked context.
    unsafe {
        raw::enter(cx, 0, ptr::null_mut(), |frame| {
            let value = frame.context.call(getter, qjs::JS_UNDEFINED, &mut [])?;
            frame
                .renderer
                .untracked(|| set_atom(frame.host, frame.context, target, name, value.raw()))?;
            Ok(qjs::JS_UNDEFINED)
        })
    }
}

#[expect(unsafe_code, reason = "checks the live prop name tag before coercion")]
fn name_atom(context: raw::Context<'_>, value: qjs::JSValue) -> Result<raw::OwnedAtom<'_>> {
    // SAFETY: the caller roots the name throughout conversion.
    if unsafe { qjs::JS_IsString(value) } {
        context.atom(value)
    } else {
        let value = context.to_string(value)?;
        context.atom(value.raw())
    }
}

pub(super) fn set_atom(
    host: &Host,
    context: raw::Context<'_>,
    parent: qjs::JSValue,
    atom: qjs::JSAtom,
    value: qjs::JSValue,
) -> Result<()> {
    if let Some(prop) = host.dom.prop_id(atom) {
        return protocol::set_prop_raw(host, context, parent, prop, value);
    }
    if let Some(kind) = host.dom.route_kind(atom) {
        return set_route(host, context, parent, kind, value);
    }
    let name = context.atom_string(atom)?;
    let styled = context.with_string(name.raw(), |name| {
        name.strip_prefix("data-").map(|key| {
            let id = node::raw_id(host, context, parent)?;
            if node::lookup_tag(host, id).is_none() {
                return Err(context.type_error("node is not in this tree"));
            }
            let enabled = !context.is_nullish(value) && !is_false(value);
            host.enqueue(Op::SetStyleData {
                id,
                name: Arc::from(key),
                enabled,
            });
            Ok(())
        })
    })?;
    if let Some(result) = styled {
        result
    } else {
        node::set_rare_prop_raw(host, context, parent, atom, value)
    }
}

#[expect(
    unsafe_code,
    reason = "inspects the boolean tag without coercing data-* values"
)]
fn is_false(value: qjs::JSValue) -> bool {
    // SAFETY: the caller roots the argument, and its payload is read only for booleans.
    unsafe { qjs::JS_IsBool(value) && !qjs::JS_VALUE_GET_BOOL(value) }
}

fn set_route(
    host: &Host,
    context: raw::Context<'_>,
    parent: qjs::JSValue,
    kind: i32,
    value: qjs::JSValue,
) -> Result<()> {
    let id = node::raw_id(host, context, parent)?;
    bindings::set_route_raw(host, context, parent, id, kind, value)
}

#[expect(
    unsafe_code,
    reason = "borrows the reference target and value from QuickJS"
)]
pub(super) unsafe extern "C" fn reference(
    cx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: QuickJS supplies the live context and a borrowed argument array.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            let context = frame.context;
            let name = frame.arg(2);
            let run = |name: Option<&str>| {
                apply_ref(
                    frame.host,
                    context,
                    &frame.renderer,
                    frame.arg(0),
                    frame.arg(1),
                    name,
                )
            };
            let changed = if context.is_nullish(name) {
                run(None)?
            } else if qjs::JS_IsString(name) {
                context.with_string(name, |name| run(Some(name)))??
            } else {
                return Err(context.type_error("expected a ref name"));
            };
            Ok(qjs::JS_MKVAL(qjs::JS_TAG_BOOL, i32::from(changed)))
        })
    }
}

pub(super) fn apply_ref(
    host: &Host,
    context: raw::Context<'_>,
    renderer: &reactive::RawRenderer<'_>,
    reference: qjs::JSValue,
    value: qjs::JSValue,
    name: Option<&str>,
) -> Result<bool> {
    if !context.is_function(reference) {
        return if let Some(name) = name {
            Err(context.type_error(&format!("ref {name} must be a signal or callback")))
        } else {
            Ok(false)
        };
    }
    let write = context.get(reference, host.dom.fixed_atom("set"))?;
    if context.is_nullish(write.raw()) {
        renderer.untracked(|| context.call(reference, qjs::JS_UNDEFINED, &mut [value]))?;
    } else {
        context.call(write.raw(), reference, &mut [value])?;
    }
    Ok(true)
}

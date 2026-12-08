//! Atom-based JSX property dispatch and reactive prop captures.

use std::ffi::c_int;
use std::ptr;
use std::sync::Arc;

use rquickjs::{Result, qjs};

use crate::tree::ops::Op;

use super::{Host, PropId, bindings, insert_raw, node, node::NodeFlags, protocol, raw, reactive};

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
            let bind_one = |key, getter| {
                let name = name_atom(context, key)?;
                if host.dom.prop_id(name.raw()) == Some(PropId::Children) {
                    insert_raw(
                        host,
                        context,
                        &frame.renderer,
                        parent,
                        getter,
                        qjs::JS_UNDEFINED,
                    )
                } else {
                    context.owned(frame.renderer.bind(parent, name.raw(), getter, bound))?;
                    Ok(())
                }
            };
            if frame.args().len() <= 3 {
                bind_one(frame.arg(1), frame.arg(2))?;
            } else {
                let pairs = frame.args()[1..].as_chunks::<2>().0;
                for (index, &[key, getter]) in pairs.iter().enumerate() {
                    if index > 0 && host.should_abort() {
                        return Err(
                            context.local(|ctx| host.runtime.extension().throw_interrupted(ctx))
                        );
                    }
                    let name = name_atom(context, key)?;
                    let shadowed = host.dom.prop_id(name.raw()) != Some(PropId::Children)
                        && qjs::JS_IsString(key)
                        && pairs[index + 1..].iter().any(|&[later_key, _]| {
                            qjs::JS_IsString(later_key) && context.equal(key, later_key)
                        });
                    if shadowed {
                        frame
                            .renderer
                            .untracked(|| context.call(getter, qjs::JS_UNDEFINED, &mut []))?;
                        continue;
                    }
                    if host.dom.prop_id(name.raw()) == Some(PropId::Children) {
                        insert_raw(
                            host,
                            context,
                            &frame.renderer,
                            parent,
                            getter,
                            qjs::JS_UNDEFINED,
                        )?;
                    } else {
                        context.owned(frame.renderer.bind(parent, name.raw(), getter, bound))?;
                    }
                }
            }
            Ok(qjs::JS_UNDEFINED)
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
            if frame.context.equal(value.raw(), qjs::JS_UNDEFINED)
                && unset_binding_prop(frame.host, frame.context, target, name)?
            {
                return Ok(qjs::JS_UNDEFINED);
            }
            frame
                .renderer
                .untracked(|| set_atom(frame.host, frame.context, target, name, value.raw()))?;
            Ok(qjs::JS_UNDEFINED)
        })
    }
}

fn unset_binding_prop(
    host: &Host,
    context: raw::Context<'_>,
    target: qjs::JSValue,
    name: qjs::JSAtom,
) -> Result<bool> {
    let written = match host.dom.prop_id(name) {
        Some(PropId::Style) => NodeFlags::STYLE_WRITTEN | NodeFlags::HAS_STYLE_EXTRAS,
        Some(PropId::TestId) => NodeFlags::TEST_ID_WRITTEN,
        _ => return Ok(false),
    };
    // The getter has run. It may have authored the prop itself through a ref.
    // Untouched slots have their creation defaults even if the binding tracks.
    Ok(
        node::flags_raw(host, target).is_some_and(|flags| !flags.intersects(written))
            && node::lookup_tag(host, node::raw_id(host, context, target)?).is_some(),
    )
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
        if prop == PropId::TestId {
            node::set_flag_raw(host, parent, NodeFlags::TEST_ID_WRITTEN, true);
        }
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

#[cfg(test)]
mod tests {
    use crate::js::JsSession;
    use crate::session::{FrameTime, Metrics, Session};
    use crate::text::MonoShaper;

    #[test]
    fn batched_bindings_keep_order_and_stop_at_a_throw() {
        JsSession::open(
            r#"
                import { bindProp, element } from "impasto:rt";
                const node = element("view");
                const log = [];
                const error = new Error("getter failed");
                try {
                    bindProp(node,
                        "testID", () => { log.push("first"); return "first"; },
                        "testID", () => { log.push("second"); throw error; },
                        "testID", () => { log.push("third"); return "third"; },
                    );
                    throw new Error("binding did not throw");
                } catch (caught) {
                    if (caught !== error) throw caught;
                }
                if (log.join(",") !== "first,second") throw new Error(log.join(","));
            "#,
            "bindings.js",
            MonoShaper::default(),
            Box::new(|_, _| {}),
        )
        .unwrap();
    }

    #[test]
    fn undefined_bindings_can_reset_props_and_track_later_values() {
        let mut app = JsSession::open(
            r#"
                import { mount, signal } from "impasto";
                import { bindProp, element, prop } from "impasto:rt";
                const tick = signal(false);
                globalThis.step = value => tick.set(value);
                mount(() => {
                    const root = element("view");
                    const node = element("view");
                    prop(node, "testID", "stale");
                    prop(node, "style", { width: 80 });
                    bindProp(node,
                        "testID", () => undefined,
                        "style", () => undefined,
                    );
                    globalThis.node = node;
                    globalThis.fresh = element("view");
                    bindProp(fresh, "style", () => tick() ? { width: 100 } : undefined);
                    bindProp(fresh, "testID", () => tick() ? "tracked" : undefined);
                    bindProp(root, "testID", () => "root", "children", () => [node, fresh]);
                    return root;
                });
            "#,
            "undefined-bindings.js",
            MonoShaper::default(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        app.metrics(&Metrics::new(320.0, 180.0, 1.0));
        let _ = app.frame(FrameTime::at(0.0));
        let snapshot = app.inspector_snapshot().unwrap();
        assert!(!snapshot.contains("stale"), "{snapshot}");
        app.test_eval(r#"if (node.rect().w === 80) throw Error("stale style");"#)
            .unwrap();

        app.test_eval("step(true)").unwrap();
        let _ = app.frame(FrameTime::at(16.0));
        let snapshot = app.inspector_snapshot().unwrap();
        assert!(snapshot.contains(r#""testID":"tracked""#), "{snapshot}");
        app.test_eval(r#"if (fresh.rect().w !== 100) throw Error("missing style");"#)
            .unwrap();

        app.test_eval("step(false)").unwrap();
        let _ = app.frame(FrameTime::at(32.0));
        let snapshot = app.inspector_snapshot().unwrap();
        assert!(!snapshot.contains("tracked"), "{snapshot}");
        app.test_eval(r#"if (fresh.rect().w === 100) throw Error("stale style");"#)
            .unwrap();
        assert!(app.take_script_error().is_none());
    }

    #[test]
    fn batched_duplicate_reactive_attr_keeps_last_writer_and_eval_order() {
        let mut app = JsSession::open(
            r#"
                import { mount, signal } from "impasto";
                import { element, bindProp } from "impasto:rt";
                const first = signal("first");
                const last = signal("last");
                const order = [];
                globalThis.evalOrder = () => order.join(",");
                globalThis.updateFirst = value => first.set(value);
                globalThis.updateLast = value => last.set(value);
                mount(() => {
                    const node = element("view");
                    bindProp(
                        node,
                        "testID",
                        () => {
                            order.push("first");
                            return first();
                        },
                        "testID",
                        () => {
                            order.push("last");
                            return last();
                        },
                    );
                    return node;
                });
            "#,
            "batched-dup-attr.js",
            MonoShaper::default(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        app.metrics(&Metrics::new(180.0, 180.0, 1.0));
        let _ = app.frame(FrameTime::at(0.0));
        app.test_eval(r#"if (evalOrder() !== "first,last") throw Error(evalOrder());"#)
            .unwrap();
        assert!(
            app.inspector_snapshot()
                .unwrap()
                .contains(r#""testID":"last""#)
        );

        app.test_eval(r#"updateFirst("earlier")"#).unwrap();
        let _ = app.frame(FrameTime::at(16.0));
        let snapshot = app.inspector_snapshot().unwrap();
        assert!(snapshot.contains(r#""testID":"last""#), "{snapshot}");
        assert!(!snapshot.contains("earlier"), "{snapshot}");

        app.test_eval(r#"updateLast("updated")"#).unwrap();
        let _ = app.frame(FrameTime::at(32.0));
        let snapshot = app.inspector_snapshot().unwrap();
        assert!(snapshot.contains(r#""testID":"updated""#), "{snapshot}");
        assert!(app.take_script_error().is_none());
    }
}

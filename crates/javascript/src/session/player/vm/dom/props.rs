//! Atom-based JSX property dispatch and reactive prop captures.

use std::sync::Arc;

use impasto::ui::tree::ops::Op;

use super::js;
use super::kernel::{AtomKey, BorrowedAtom, GcAtom};
use super::{Ctx, Function, Object, Value, host_from_ctx};
use super::{
    Host, PropId, bindings, insert, node, node::NodeFlags, protocol, reactive, type_error,
};

pub(super) fn set<'js>(host: &Host, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
    let target = args
        .first()
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let key = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let value = args
        .get(2)
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let name = name_atom(ctx, &key)?;
    if host.dom.prop_id(name.id()) == Some(PropId::Children) {
        insert(host, ctx, target, value, Value::new_undefined(ctx.clone()))
    } else {
        set_atom(host, ctx, &target, &name, value)
    }
}

pub(super) fn bind<'js>(host: &Host, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
    let parent = args
        .first()
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let bind_one = |key: &Value<'js>, getter: Value<'js>| -> js::Result<()> {
        let name = name_atom(ctx, key)?;
        if host.dom.prop_id(name.id()) == Some(PropId::Children) {
            insert(
                host,
                ctx,
                parent.clone(),
                getter,
                Value::new_undefined(ctx.clone()),
            )
        } else {
            reactive::bind_borrowed(ctx, &parent, &name, &getter, bound_borrowed)
        }
    };
    if args.len() <= 3 {
        let key = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
        let getter = args
            .get(2)
            .cloned()
            .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
        bind_one(&key, getter)
    } else {
        let pairs = args[1..].as_chunks::<2>().0;
        for (index, [key, getter]) in pairs.iter().enumerate() {
            if index > 0 && host.should_abort() {
                return Err(host.runtime.extension().throw_interrupted(ctx));
            }
            let name = name_atom(ctx, key)?;
            let shadowed = host.dom.prop_id(name.id()) != Some(PropId::Children)
                && key.is_string()
                && pairs[index + 1..].iter().any(|[later_key, _]| {
                    later_key.is_string() && super::kernel::strict_eq(ctx, key, later_key)
                });
            if shadowed {
                reactive::untracked(ctx, || -> js::Result<()> {
                    let _: Value = Function::from_value(getter.clone())?.call(())?;
                    Ok(())
                })??;
                continue;
            }
            if host.dom.prop_id(name.id()) == Some(PropId::Children) {
                insert(
                    host,
                    ctx,
                    parent.clone(),
                    getter.clone(),
                    Value::new_undefined(ctx.clone()),
                )?;
            } else {
                reactive::bind_borrowed(ctx, &parent, &name, getter, bound_borrowed)?;
            }
        }
        Ok(())
    }
}

#[allow(
    dead_code,
    reason = "baseline owned-atom binding retained for Track 3B comparison"
)]
fn bound<'js>(
    ctx: &Ctx<'js>,
    target: Value<'js>,
    name: GcAtom,
    getter: Value<'js>,
) -> js::Result<()> {
    apply_bound(ctx, target, &name, getter)
}

fn bound_borrowed<'call, 'js>(
    ctx: &Ctx<'js>,
    target: Value<'js>,
    name: BorrowedAtom<'call, 'js>,
    getter: Value<'js>,
) -> js::Result<()> {
    apply_bound(ctx, target, &name, getter)
}

fn apply_bound<'js>(
    ctx: &Ctx<'js>,
    target: Value<'js>,
    name: &impl AtomKey,
    getter: Value<'js>,
) -> js::Result<()> {
    let host = host_from_ctx(ctx)?;
    let value: Value<'js> = Function::from_value(getter)?.call(())?;
    if value.is_undefined() && unset_binding_prop(&host, ctx, &target, name)? {
        return Ok(());
    }
    reactive::untracked(ctx, || set_atom(&host, ctx, &target, name, value))?
}

fn unset_binding_prop(
    host: &Host,
    ctx: &Ctx<'_>,
    target: &Value<'_>,
    name: &impl AtomKey,
) -> js::Result<bool> {
    let written = match host.dom.prop_id(name.id()) {
        Some(PropId::Style) => NodeFlags::STYLE_WRITTEN | NodeFlags::HAS_STYLE_EXTRAS,
        Some(PropId::TestId) => NodeFlags::TEST_ID_WRITTEN,
        _ => return Ok(false),
    };
    let node_id = node::id(host, ctx, target)?;
    Ok(
        node::flags(host, ctx, target)?.is_some_and(|flags| !flags.intersects(written))
            && node::lookup_tag(host, node_id).is_some(),
    )
}

fn name_atom<'js>(ctx: &Ctx<'js>, value: &Value<'js>) -> js::Result<GcAtom> {
    if value.is_string() {
        GcAtom::from_value(ctx, value)
    } else {
        let string = super::kernel::to_js_string(ctx, value)?;
        GcAtom::from_value(ctx, &string)
    }
}

pub(super) fn set_atom<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: &Value<'js>,
    atom: &impl AtomKey,
    value: Value<'js>,
) -> js::Result<()> {
    if let Some(prop) = host.dom.prop_id(atom.id()) {
        return protocol::set_prop_id(host, ctx, parent, prop, value);
    }
    if let Some(kind) = host.dom.route_kind(atom.id()) {
        return set_route(host, ctx, parent, kind, &value);
    }
    let name = atom.to_js_string(ctx)?;
    let styled = super::kernel::with_string(ctx, &name, |name| {
        name.strip_prefix("data-").map(|key| {
            let id = node::id(host, ctx, parent)?;
            if node::lookup_tag(host, id).is_none() {
                return Err(type_error(ctx, "node is not in this tree"));
            }
            let enabled =
                !value.is_null() && !value.is_undefined() && value.as_bool() != Some(false);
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
        node::set_rare_prop_atom(host, ctx, parent, atom, &value)
    }
}

fn set_route<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: &Value<'js>,
    route: bindings::EventRoute,
    value: &Value<'js>,
) -> js::Result<()> {
    let id = node::id(host, ctx, parent)?;
    bindings::set_route(host, ctx, parent, id, route, value)
}

pub(super) fn reference<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    let reference = args
        .first()
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let target = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let name = args
        .get(2)
        .cloned()
        .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let run = |name: Option<&str>| apply_ref(host, ctx, &reference, &target, name);
    let changed = if name.is_null() || name.is_undefined() {
        run(None)?
    } else if name.is_string() {
        super::kernel::with_string(ctx, &name, |name| run(Some(name)))??
    } else {
        return Err(type_error(ctx, "expected a ref name"));
    };
    Ok(Value::new_bool(ctx.clone(), changed))
}

pub(super) fn apply_ref<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    reference: &Value<'js>,
    value: &Value<'js>,
    name: Option<&str>,
) -> js::Result<bool> {
    if !reference.is_function() {
        return if let Some(name) = name {
            Err(type_error(
                ctx,
                &format!("ref {name} must be a signal or callback"),
            ))
        } else {
            Ok(false)
        };
    }
    let set_atom = host.dom.fixed_atom(ctx, "set")?;
    let write = super::kernel::get_atom(ctx, reference, &set_atom)?;
    if write.is_null() || write.is_undefined() {
        let func = Function::from_value(reference.clone())?;
        reactive::untracked(ctx, || -> js::Result<()> {
            let _: Value = func.call((value.clone(),))?;
            Ok(())
        })??;
    } else {
        let obj = Object::from_value(reference.clone())?;
        let method = Function::from_value(write)?;
        let _: Value = method.call((js::This(obj), value.clone()))?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use crate::session::JsSession;
    use impasto::session::{FrameTime, Metrics, Session};
    use impasto::ui::text::MonoShaper;

    #[test]
    fn batched_bindings_keep_order_and_stop_at_a_throw() {
        let mut session = JsSession::open(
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
                if (log.join(",") !== "first,second") {
                    throw new Error(`unexpected getter order: ${log.join(",")}`);
                }
            "#,
            "props.js",
            MonoShaper::default(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        assert!(session.take_faults().is_empty());
    }

    #[test]
    fn batched_bindings_coalesce_shadowed_string_keys() {
        let mut session = JsSession::open(
            r#"
                import { bindProp, element } from "impasto:rt";
                const node = element("view");
                const log = [];
                let innerRan = false;
                bindProp(node,
                    "testID", () => { log.push("outer"); return "outer"; },
                    "testID", () => { log.push("inner"); innerRan = true; return "inner"; },
                );
                if (log.join(",") !== "outer,inner" || !innerRan) {
                    throw new Error(`unexpected shadowed binding evaluation: ${log.join(",")}`);
                }
            "#,
            "props.js",
            MonoShaper::default(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        assert!(session.take_faults().is_empty());
    }

    #[test]
    fn batched_bindings_flush_the_winning_test_id() {
        let mut session = JsSession::open(
            r#"
                import { mount } from "impasto";
                import { bindProp, element } from "impasto:rt";
                mount(() => {
                    const view = element("view");
                    bindProp(view, "testID", () => "outer", "testID", () => "inner");
                    return view;
                });
            "#,
            "props.js",
            MonoShaper::default(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        session.metrics(&Metrics::new(800.0, 600.0, 1.0));
        let _ = session.frame(FrameTime::at(0.0));
        assert!(session.take_faults().is_empty());
        let snapshot = session.inspector_snapshot().unwrap();
        assert!(
            snapshot.contains("inner") && !snapshot.contains("outer"),
            "unexpected snapshot: {snapshot}"
        );
    }

    #[test]
    fn stringified_prop_keys_preserve_runtime_to_string_behavior() {
        let mut session = JsSession::open(
            r#"
                import { element, prop } from "impasto:rt";
                const node = element("view");
                prop(node, { toString: () => "testID" }, "ok");
                prop(node, "ok", { toString: () => "ignored" });
            "#,
            "props.js",
            MonoShaper::default(),
            Box::new(|_, _| {}),
        )
        .unwrap();
        assert!(session.take_faults().is_empty());
    }
}

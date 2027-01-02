//! QuickJS-owned nodes and the host operations used by compiled JSX.

mod flow;
pub(super) mod list;
#[cfg(test)]
pub(crate) use list::{
    test_last_reclaimed_key_slots, test_set_fail_key_edge_at, test_set_fail_stage3_diff,
    test_take_stage3_publish_log,
};
#[cfg(test)]
pub(crate) use node::test_set_fail_stage_edge;
pub(in crate::session::player) mod motion;
pub(super) mod node;
mod props;
mod public;
mod spread;

use rustc_hash::FxHashSet;

use super::bindings::{commit_read, dispatch, string, value};
use super::js::{self, Array, EvalOptions, Rest};
use super::kernel::{
    ClassBuilder, ClassToken, EdgeSlot, GcAtom, InstanceHandle, array_length, bound_fn,
    define_index, get_atom, get_index, with_string,
};
use super::protocol::PropId;
use super::*;
use impasto::ui::tree::Gesture;
use impasto::ui::tree::ops::{Op, Reply, SyncOp};
use impasto::ui::tree::topology::{InsertPlan, RangePlan, Topology};

use node::Tag;
pub(super) use node::{Dom, id, lookup};
pub(super) use public::{populate_canvas, populate_debug, populate_motion, populate_public};

const MAX_DEPTH: usize = 64;
const MAX_VALUES: usize = 1 << 20;

struct ChildRangeData {
    parent: Option<EdgeSlot>,
    parent_id: impasto::ui::NodeId,
    marker: Option<EdgeSlot>,
    marker_id: Option<impasto::ui::NodeId>,
    previous: Vec<(impasto::ui::NodeId, EdgeSlot)>,
    single_literal: Option<impasto::ui::NodeId>,
    revision: u64,
}

fn invoke_entry<'js>(ctx: Ctx<'js>, args: Rest<Value<'js>>) -> js::Result<Value<'js>> {
    let host = host_from_ctx(&ctx)?;
    host.with_current(&ctx, || invoke_component(&ctx, &args.0))
}

pub(super) fn install<'js>(host: &Host, ctx: &Ctx<'js>) -> js::Result<()> {
    node::install(host, ctx)?;
    drivers::install(host, ctx)?;
    list::install(ctx)?;
    ClassBuilder::<ChildRangeData>::new("ChildRange").build(ctx)?;
    flow::install(ctx)?;
    spread::install(ctx)?;
    let invoke = Function::new(ctx.clone(), invoke_entry)?;
    invoke.set_name("invoke")?;
    host.dom
        .hot_invoke
        .replace(Some(GcRoot::new(ctx, invoke.into_value())?));
    Ok(())
}

fn create_element<'js>(host: &Host, ctx: &Ctx<'js>, tag: Tag) -> js::Result<Value<'js>> {
    if matches!(tag, Tag::Input | Tag::Overlay) {
        node::create(host, ctx, tag, String::new())
    } else {
        node::create_basic(host, ctx, tag, String::new())
    }
}

pub(super) fn set_node_text(
    host: &Host,
    ctx: &Ctx<'_>,
    id: impasto::ui::NodeId,
    text: Arc<str>,
) -> js::Result<()> {
    if !matches!(
        node::lookup_tag(host, id),
        Some(Tag::Text | Tag::Literal | Tag::Input)
    ) {
        return Err(type_error(ctx, "node is not text"));
    }
    host.enqueue(Op::SetText { id, text });
    Ok(())
}

pub(super) fn set_focusable(
    host: &Host,
    ctx: &Ctx<'_>,
    id: impasto::ui::NodeId,
    enabled: bool,
    notice: impasto::ui::tree::ops::FocusNotice,
) -> js::Result<()> {
    let fence = !enabled && host.inner().tree.borrow().focused() == Some(id);
    host.enqueue(Op::Focusable {
        id,
        enabled,
        notice,
    });
    if fence {
        host.commit_pending()
            .map_err(|e| type_error(ctx, &e.to_string()))?;
    }
    Ok(())
}

pub(super) fn set_focus_scope(host: &Host, id: impasto::ui::NodeId, enabled: bool) -> Vec<Gesture> {
    {
        let mut scopes = host.dom.focus_scopes.borrow_mut();
        if enabled {
            if !scopes.iter().any(|(existing, _)| *existing == id) {
                scopes.push((id, false));
            }
        } else if let Some(index) = scopes.iter().position(|(existing, _)| *existing == id) {
            let (_, active) = scopes.remove(index);
            if active {
                host.inner().tree.borrow_mut().remove_focus_scope(id);
            }
        }
    }
    sync_focus_scopes(host)
}

pub(super) fn sync_focus_scopes(host: &Host) -> Vec<Gesture> {
    if host.dom.focus_scopes.borrow().is_empty() {
        return Vec::new();
    }
    let root_id = host.dom.root_id.get();
    let mut scopes = host.dom.focus_scopes.borrow_mut();
    let mut tree = host.inner().tree.borrow_mut();
    let mut gestures = Vec::new();
    scopes.retain_mut(|(id, active)| {
        if !tree.is_live(*id) {
            if *active {
                tree.remove_focus_scope(*id);
            }
            return false;
        }
        let connected = root_id.is_some_and(|root| is_connected_to_root(&tree, *id, root));
        if connected && !*active {
            if let Ok(pushed) = tree.push_focus_scope(*id) {
                *active = true;
                gestures.extend(pushed);
            }
        } else if !connected && *active {
            tree.remove_focus_scope(*id);
            *active = false;
        }
        true
    });
    gestures
}

fn is_connected_to_root(
    tree: &impasto::ui::tree::Tree,
    id: impasto::ui::NodeId,
    root: impasto::ui::NodeId,
) -> bool {
    let mut current = Some(id);
    while let Some(node) = current {
        if node == root {
            return true;
        }
        current = tree.parent(node).ok().flatten();
    }
    false
}

pub(super) fn finish_gestures(
    host: &Host,
    ctx: &Ctx<'_>,
    gestures: Vec<Gesture>,
) -> js::Result<()> {
    if gestures.is_empty() {
        return Ok(());
    }
    host.commit_pending()
        .map_err(|e| type_error(ctx, &e.to_string()))?;
    crate::session::player::nodes::dispatch_gestures(host, gestures)
        .map_err(|e| type_error(ctx, &e))
}

fn bump_structure_epoch(host: &Host) {
    host.dom
        .structure_epoch
        .set(host.dom.structure_epoch.get().wrapping_add(1));
    host.inner().nodes_changed_since_gc.set(true);
}

pub(super) fn insert_node(
    host: &Host,
    ctx: &Ctx<'_>,
    parent: impasto::ui::NodeId,
    child: impasto::ui::NodeId,
    before: Option<impasto::ui::NodeId>,
) -> js::Result<()> {
    let gestures = insert_node_with(host, ctx, parent, child, before, None)?;
    finish_gestures(host, ctx, gestures)
}

fn insert_node_with(
    host: &Host,
    ctx: &Ctx<'_>,
    parent: impasto::ui::NodeId,
    child: impasto::ui::NodeId,
    before: Option<impasto::ui::NodeId>,
    pre_read_inline: Option<Option<node::PreparedInlineObject>>,
) -> js::Result<Vec<Gesture>> {
    let (plan, old_parent) = {
        let tree = host.inner().tree.borrow();
        let plan = tree
            .plan_insert(parent, child, before)
            .map_err(|_| type_error(ctx, "invalid scene mutation"))?;
        let old = tree.parent(child).ok().flatten();
        (plan, old)
    };
    let InsertPlan::Place { mut before } = plan else {
        return Ok(Vec::new());
    };
    let epoch = host.dom.structure_epoch.get();
    let prepared = if let Some(ready) = pre_read_inline {
        ready
    } else if node::lookup_tag(host, parent) == Some(Tag::Text) && old_parent != Some(parent) {
        node::prepare_inline_object(host, ctx, child)?
    } else {
        None
    };
    let old_parent = if host.dom.structure_epoch.get() != epoch {
        let tree = host.inner().tree.borrow();
        let plan = tree
            .plan_insert(parent, child, before)
            .map_err(|_| type_error(ctx, "invalid scene mutation"))?;
        match plan {
            InsertPlan::AlreadyHere => return Ok(Vec::new()),
            InsertPlan::Place {
                before: revalidated,
            } => before = revalidated,
        }
        tree.parent(child).ok().flatten()
    } else {
        old_parent
    };
    let staged = node::StagedInsert::prepare(host, ctx, parent, child, old_parent)?;
    let tree_res = {
        let mut tree = host.inner().tree.borrow_mut();
        let inline_res = if let Some(inline) = &prepared {
            inline
                .apply_to_tree(&mut tree)
                .map_err(|_| type_error(ctx, "invalid scene mutation"))
        } else {
            Ok(())
        };
        inline_res.and_then(|()| {
            tree.insert(parent, child, before)
                .map_err(|_| type_error(ctx, "invalid scene mutation"))
        })
    };
    if let Err(err) = tree_res {
        staged.rollback(ctx);
        return Err(err);
    }
    bump_structure_epoch(host);
    if let Some(inline) = prepared {
        inline.commit_flag(host, ctx)?;
    }
    staged.commit(ctx, before)?;
    Ok(sync_focus_scopes(host))
}

pub(super) fn detach_node(
    host: &Host,
    ctx: &Ctx<'_>,
    parent: impasto::ui::NodeId,
    child: impasto::ui::NodeId,
) -> js::Result<()> {
    let gestures = detach_direct(host, ctx, parent, child)?;
    finish_gestures(host, ctx, gestures)
}

fn detach_direct(
    host: &Host,
    ctx: &Ctx<'_>,
    parent: impasto::ui::NodeId,
    child: impasto::ui::NodeId,
) -> js::Result<Vec<Gesture>> {
    {
        let tree = host.inner().tree.borrow();
        let links = tree
            .links(child)
            .map_err(|_| type_error(ctx, "invalid scene mutation"))?;
        match links.parent {
            None => return Ok(Vec::new()),
            Some(owner) if owner != parent => {
                return Err(type_error(ctx, "invalid scene mutation"));
            }
            Some(_) => {}
        }
    }
    let staged = node::StagedDetach::prepare(host, ctx, parent, child)?;
    let tree_res = {
        let mut tree = host.inner().tree.borrow_mut();
        tree.detach(parent, child)
            .map_err(|_| type_error(ctx, "invalid scene mutation"))
    };
    let gestures = match tree_res {
        Ok(gestures) => gestures,
        Err(err) => {
            staged.rollback(ctx);
            return Err(err);
        }
    };
    bump_structure_epoch(host);
    staged.commit(ctx)?;
    let mut gestures = gestures;
    gestures.extend(sync_focus_scopes(host));
    Ok(gestures)
}

fn queue_range(
    host: &Host,
    ctx: &Ctx<'_>,
    parent: impasto::ui::NodeId,
    previous: &[impasto::ui::NodeId],
    next: &[impasto::ui::NodeId],
    before: Option<impasto::ui::NodeId>,
) -> js::Result<Vec<Gesture>> {
    let plan = {
        let tree = host.inner().tree.borrow();
        tree.plan_range(parent, previous, next, before)
            .map_err(|_| type_error(ctx, "invalid scene mutation"))?
    };
    match plan {
        RangePlan::AlreadyHere => Ok(Vec::new()),
        RangePlan::Fallback { removed } => {
            let mut prepared = rustc_hash::FxHashMap::default();
            if node::lookup_tag(host, parent) == Some(Tag::Text) {
                for &child in next {
                    if node::parent(host, child) != Some(parent)
                        && let Some(inline) = node::prepare_inline_object(host, ctx, child)?
                    {
                        prepared.insert(child, inline);
                    }
                }
            }
            let mut gestures = Vec::new();
            for child in removed {
                gestures.extend(detach_direct(host, ctx, parent, child)?);
            }
            let mut anchor = before;
            for &child in next.iter().rev() {
                let inline = prepared.remove(&child);
                gestures.extend(insert_node_with(
                    host,
                    ctx,
                    parent,
                    child,
                    anchor,
                    Some(inline),
                )?);
                anchor = Some(child);
            }
            Ok(gestures)
        }
        RangePlan::Replace {
            mut desired,
            attached,
            ..
        } => {
            let mut prepared = Vec::new();
            if node::lookup_tag(host, parent) == Some(Tag::Text) && !attached.is_empty() {
                let mut targets = attached;
                loop {
                    let epoch = host.dom.structure_epoch.get();
                    prepared.clear();
                    for child in targets {
                        if let Some(inline) = node::prepare_inline_object(host, ctx, child)? {
                            prepared.push(inline);
                        }
                    }
                    if host.dom.structure_epoch.get() == epoch {
                        break;
                    }
                    let revalidated = {
                        let tree = host.inner().tree.borrow();
                        tree.plan_range(parent, previous, next, before)
                            .map_err(|_| type_error(ctx, "invalid scene mutation"))?
                    };
                    match revalidated {
                        RangePlan::AlreadyHere => return Ok(Vec::new()),
                        RangePlan::Fallback { removed } => {
                            let mut gestures = Vec::new();
                            for child in removed {
                                gestures.extend(detach_direct(host, ctx, parent, child)?);
                            }
                            let mut anchor = before;
                            for &child in next.iter().rev() {
                                gestures.extend(insert_node_with(
                                    host, ctx, parent, child, anchor, None,
                                )?);
                                anchor = Some(child);
                            }
                            return Ok(gestures);
                        }
                        RangePlan::Replace {
                            desired: next_desired,
                            attached: next_attached,
                            ..
                        } => {
                            desired = next_desired;
                            targets = next_attached;
                        }
                    }
                }
            }
            let staged = node::StagedRange::prepare(host, ctx, parent, &desired)?;
            let tree_res = {
                let mut tree = host.inner().tree.borrow_mut();
                let mut res = Ok(());
                for inline in &prepared {
                    if inline.apply_to_tree(&mut tree).is_err() {
                        res = Err(type_error(ctx, "invalid scene mutation"));
                        break;
                    }
                }
                res.and_then(|()| {
                    tree.reconcile_range(parent, previous, next, before)
                        .map_err(|_| type_error(ctx, "invalid scene mutation"))
                })
            };
            let gestures = match tree_res {
                Ok(gestures) => gestures,
                Err(err) => {
                    staged.rollback(ctx);
                    return Err(err);
                }
            };
            bump_structure_epoch(host);
            for inline in prepared {
                inline.commit_flag(host, ctx)?;
            }
            staged.commit(ctx)?;
            let mut gestures = gestures;
            gestures.extend(sync_focus_scopes(host));
            Ok(gestures)
        }
    }
}

fn append_one<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: &Value<'js>,
    child: &Value<'js>,
) -> js::Result<()> {
    if node::tag(host, ctx, child) == Some(Tag::Overlay) && host.dom.overlay.borrow().is_some() {
        let parent = id(host, ctx, parent)?;
        let child = id(host, ctx, child)?;
        return reconcile_ids(host, ctx, parent, &[], &[child], None);
    }
    let parent_id = id(host, ctx, parent)?;
    let child_id = id(host, ctx, child)?;
    let old_parent = node::parent(host, child_id);
    insert_node(host, ctx, parent_id, child_id, None)?;
    if old_parent.is_none() && !host.dom.scroll_controllers.borrow().is_empty() {
        drivers::set_attached(host, ctx, &[child_id], true)?;
    }
    if let Some(old) = old_parent.filter(|&old| old != parent_id) {
        refresh_text_parent(host, old);
    }
    refresh_text_parent(host, parent_id);
    Ok(())
}

fn invoke_component<'js>(ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<Value<'js>> {
    let component = value(ctx, args, 0);
    let prop_arg = value(ctx, args, 1);
    reactive::untracked(ctx, || -> js::Result<Value<'js>> {
        Function::from_value(component)?.call((prop_arg,))
    })?
}

fn runtime_fn<'js>(
    ctx: &Ctx<'js>,
    name: &'static str,
    run: impl for<'a> Fn(&Host, &Ctx<'a>, &[Value<'a>]) -> js::Result<Value<'a>> + 'static,
) -> js::Result<Function<'js>> {
    let func = Function::new(ctx.clone(), move |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
        let host = host_from_ctx(&ctx)?;
        host.with_current(&ctx, || run(&host, &ctx, &args.0))
    })?;
    func.set_name(name)?;
    Ok(func)
}

pub(super) fn populate_runtime<'js>(ctx: &Ctx<'js>, api: &Object<'js>) -> js::Result<()> {
    for &name in crate::api::IMPASTO_RT_EXPORTS {
        let function = match name {
            "element" => runtime_fn(ctx, "element", |host, ctx, args| {
                let tag_name = value(ctx, args, 0);
                let tag = with_string(ctx, &tag_name, Tag::parse)?
                    .ok_or_else(|| type_error(ctx, "unknown JSX host element"))?;
                let node = create_element(host, ctx, tag)?;
                for [key, val] in args.get(1..).unwrap_or_default().as_chunks::<2>().0 {
                    if host.should_abort() {
                        return Err(host.runtime.extension().throw_interrupted(ctx));
                    }
                    let atom = GcAtom::from_value(ctx, key)?;
                    props::set_atom(host, ctx, &node, &atom, val.clone())?;
                }
                Ok(node)
            })?,
            "text" => runtime_fn(ctx, "text", |host, ctx, args| {
                let text = with_string(ctx, &value(ctx, args, 0), str::to_owned)?;
                node::create_basic(host, ctx, Tag::Literal, text)
            })?,
            "append" => runtime_fn(ctx, "append", |host, ctx, args| {
                let parent = value(ctx, args, 0);
                append_one(host, ctx, &parent, &value(ctx, args, 1))?;
                for child in args.get(2..).unwrap_or_default() {
                    if host.should_abort() {
                        return Err(host.runtime.extension().throw_interrupted(ctx));
                    }
                    append_one(host, ctx, &parent, child)?;
                }
                Ok(parent)
            })?,
            "insert" => runtime_fn(ctx, "insert", |host, ctx, args| {
                insert(
                    host,
                    ctx,
                    value(ctx, args, 0),
                    value(ctx, args, 1),
                    value(ctx, args, 2),
                )?;
                Ok(Value::new_undefined(ctx.clone()))
            })?,
            "prop" => runtime_fn(ctx, "prop", |host, ctx, args| {
                props::set(host, ctx, args)?;
                Ok(Value::new_undefined(ctx.clone()))
            })?,
            "bindProp" => runtime_fn(ctx, "bindProp", |host, ctx, args| {
                props::bind(host, ctx, args)?;
                Ok(Value::new_undefined(ctx.clone()))
            })?,
            "component" => runtime_fn(ctx, "component", |host, ctx, args| {
                let component = value(ctx, args, 0);
                if !component.is_function() {
                    return Err(type_error(ctx, "expected a component function"));
                }
                let hot_atom = host.dom.fixed_atom(ctx, "__impasto_hot")?;
                let hot = get_atom(ctx, ctx.globals().as_value(), &hot_atom)?;
                if hot.is_null() || hot.is_undefined() {
                    return invoke_component(ctx, args);
                }
                if !hot.is_object() {
                    return Err(type_error(ctx, "expected a hot reload object"));
                }
                let render_atom = host.dom.fixed_atom(ctx, "render")?;
                let render = get_atom(ctx, &hot, &render_atom)?;
                let invoke = host
                    .dom
                    .hot_invoke
                    .borrow()
                    .clone()
                    .ok_or(js::Error::Unknown)?
                    .restore(ctx)?;
                Function::from_value(render)?.call::<_, Value<'_>>((
                    invoke,
                    component,
                    value(ctx, args, 1),
                ))
            })?,
            "cond" => runtime_fn(ctx, "cond", flow::cond)?,
            "each" => runtime_fn(ctx, "each", flow::each)?,
            "list" => runtime_fn(ctx, "list", |host, ctx, args| {
                public::list(host, ctx, value(ctx, args, 0))
            })?,
            "setup" => runtime_fn(ctx, "setup", |host, ctx, args| {
                let app = value(ctx, args, 0);
                if app.is_function() {
                    mount_value(host, ctx, &app)
                } else {
                    Ok(Value::new_undefined(ctx.clone()))
                }
            })?,
            "merge" => runtime_fn(ctx, "merge", |_host, ctx, args| node::copy_props(ctx, args))?,
            "metaUrl" => runtime_fn(ctx, "metaUrl", |_host, ctx, args| {
                let path = with_string(ctx, &value(ctx, args, 0), |path| {
                    format!("asset:/{}", path.trim_start_matches('/'))
                })?;
                path.into_js(ctx)
            })?,
            "ref" => runtime_fn(ctx, "ref", props::reference)?,
            "spread" => runtime_fn(ctx, "spread", spread::wrapped)?,
            "font" => runtime_fn(ctx, "font", |host, ctx, args| {
                dispatch(host, ctx, "registerFontAsset", &args[..args.len().min(2)])
            })?,
            "vector" => runtime_fn(ctx, "vector", |host, ctx, args| {
                public::vector(host, ctx, &args[..args.len().min(5)])
            })?,
            "compileHotFactory" => runtime_fn(ctx, "compileHotFactory", |_host, ctx, args| {
                let mut options = EvalOptions::default();
                options.filename = Some(with_string(ctx, &value(ctx, args, 0), str::to_owned)?);
                options.strict = false;
                let source = with_string(ctx, &value(ctx, args, 1), |body| {
                    format!("(function(module, exports, require) {{\n{body}\n}})")
                })?;
                ctx.eval_with_options(source, options)
            })?,
            _ => return Err(type_error(ctx, "unknown JSX helper")),
        };
        api.set(name, function)?;
    }
    Ok(())
}

pub(super) fn set_ref<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    reference: Value<'js>,
    value: Value<'js>,
) -> js::Result<()> {
    if reference.is_null() || reference.is_undefined() {
        return Ok(());
    }
    props::apply_ref(host, ctx, &reference, &value, Some("prop"))?;
    Ok(())
}

fn mount_value<'js>(host: &Host, ctx: &Ctx<'js>, app: &Value<'js>) -> js::Result<Value<'js>> {
    let existing = host.dom.root.borrow().clone();
    let root = match existing {
        Some(root) => root.restore(ctx)?,
        None => {
            let root = node::create(host, ctx, Tag::View, String::new())?;
            let id = id(host, ctx, &root)?;
            host.enqueue(Op::SetFill { id });
            host.dom.root_id.set(Some(id));
            host.dom.root.replace(Some(GcRoot::new(ctx, root.clone())?));
            root
        }
    };
    let marker = overlay_root(host, ctx, &root)?;
    mount_range(host, ctx, &root, &marker, app)
}

fn mount_range<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: &Value<'js>,
    marker: &Value<'js>,
    app: &Value<'js>,
) -> js::Result<Value<'js>> {
    let range = child_range_value(host, ctx, parent, marker)?;
    let token = host
        .runtime
        .allocate_timer_id()
        .ok_or_else(|| type_error(ctx, "mount IDs exhausted"))?;
    let token_value = Value::new_float(ctx.clone(), token as f64);
    let dispose = bound_fn(
        ctx,
        &[range.clone(), token_value],
        |ctx, _this, _args, data| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || unmount_range(&host, ctx, &data[0], &data[1]))
        },
    )?;
    let mut created = None;
    let result = reactive::with_root(ctx, || -> js::Result<()> {
        let owner =
            reactive::owner_handle(ctx)?.ok_or_else(|| type_error(ctx, "mount has no owner"))?;
        created = Some(owner);
        let view = reactive::untracked(ctx, || -> js::Result<Value<'js>> {
            Function::from_value(app.clone())?.call(())
        })??;
        insert_source_value(host, ctx, &range, &view, 0)
    })?
    .1;
    if let Err(error) = result {
        let exception = ctx.has_exception().then(|| ctx.catch());
        if let Some(owner) = created
            && reactive::is_owner_live(ctx, owner)
            && reactive::dispose_owner(ctx, owner).is_err()
            && ctx.has_exception()
        {
            drop(ctx.catch());
        }
        if show_range_value(host, ctx, &range, &Value::new_undefined(ctx.clone()), 0).is_err()
            && ctx.has_exception()
        {
            drop(ctx.catch());
        }
        if let Some(exception) = exception {
            return Err(ctx.throw(exception));
        }
        return Err(error);
    }
    let owner = created.ok_or_else(|| type_error(ctx, "mount has no owner"))?;
    host.roots.borrow_mut().push((token, owner));
    Ok(dispose.into_value())
}

fn unmount_range<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    range: &Value<'js>,
    token_value: &Value<'js>,
) -> js::Result<Value<'js>> {
    let token = kernel::to_number(ctx, token_value)?;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the captured root token was an exact timer ID"
    )]
    let token = token as u64;
    let owner = {
        let mut roots = host.roots.borrow_mut();
        roots
            .iter()
            .position(|&(id, _)| id == token)
            .map(|index| roots.remove(index).1)
    };
    if let Some(owner) = owner {
        let cleanup = reactive::dispose_owner(ctx, owner);
        let exception = if cleanup.is_err() && ctx.has_exception() {
            Some(ctx.catch())
        } else {
            None
        };
        let detached = show_range_value(host, ctx, range, &Value::new_undefined(ctx.clone()), 0);
        if let Some(exception) = exception {
            if ctx.has_exception() {
                drop(ctx.catch());
            }
            return Err(ctx.throw(exception));
        }
        cleanup.and(detached)?;
    }
    Ok(Value::new_undefined(ctx.clone()))
}

pub(super) fn insert<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: Value<'js>,
    source: Value<'js>,
    marker: Value<'js>,
) -> js::Result<()> {
    let parent_id = id(host, ctx, &parent)?;
    let marker_id = optional_node(host, ctx, &marker)?;
    if source.is_function() {
        let range = new_range(host, ctx, &parent, parent_id, &marker, marker_id)?;
        return render_insert_effect(ctx, &range, &source, 0);
    }
    let (normalized, dynamic) = normalize(host, ctx, &source, &mut { MAX_VALUES }, 0)?;
    if dynamic {
        let range = new_range(host, ctx, &parent, parent_id, &marker, marker_id)?;
        render_show_effect(ctx, &range, &normalized, 0)
    } else {
        let children = materialize_range(host, ctx, &normalized, &[], 0)?;
        let ids = children.iter().map(|(id, _)| *id).collect::<Vec<_>>();
        reactive::untracked(ctx, || {
            reconcile_ids(host, ctx, parent_id, &[], &ids, marker_id)
        })?
    }
}

fn child_range_value<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: &Value<'js>,
    marker: &Value<'js>,
) -> js::Result<Value<'js>> {
    let parent_id = id(host, ctx, parent)?;
    let marker_id = optional_node(host, ctx, marker)?;
    new_range(host, ctx, parent, parent_id, marker, marker_id)
}

fn new_range<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    parent: &Value<'js>,
    parent_id: impasto::ui::NodeId,
    marker: &Value<'js>,
    marker_id: Option<impasto::ui::NodeId>,
) -> js::Result<Value<'js>> {
    let token = ClassToken::<ChildRangeData>::of(ctx)?;
    let object = token.instantiate(
        ctx,
        ChildRangeData {
            parent: None,
            parent_id,
            marker: None,
            marker_id,
            previous: Vec::new(),
            single_literal: None,
            revision: 0,
        },
    )?;
    let inst = token
        .instance(ctx, &object)
        .ok_or_else(|| type_error(ctx, "failed to create ChildRange"))?;
    inst.borrow_mut(ctx, |data, edges| {
        data.parent = (!parent.is_undefined())
            .then(|| edges.push(ctx, parent))
            .transpose()?;
        data.marker = (!marker.is_undefined())
            .then(|| edges.push(ctx, marker))
            .transpose()?;
        Ok(())
    })?;
    Ok(object)
}

fn child_range_inst(
    ctx: &Ctx<'_>,
    range: &Value<'_>,
) -> js::Result<InstanceHandle<ChildRangeData>> {
    ClassToken::<ChildRangeData>::of(ctx)?
        .instance(ctx, range)
        .ok_or_else(|| type_error(ctx, "expected a ChildRange"))
}

fn run_insert_effect<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    range: &Value<'js>,
    source: &Value<'js>,
    depth: usize,
) -> js::Result<()> {
    let inst = child_range_inst(ctx, range)?;
    let owner = reactive::owner_handle(ctx)?;
    let range_revision = inst.borrow(ctx, |data, _| Ok(data.revision))?;
    let val: Value = Function::from_value(source.clone())?.call(())?;
    if owner.is_some_and(|owner| !reactive::is_owner_live(ctx, owner))
        || inst.borrow(ctx, |data, _| Ok(data.revision))? != range_revision
    {
        return Ok(());
    }
    if val.is_string() || val.is_number() {
        let (parent, literal) =
            inst.borrow(ctx, |data, _| Ok((data.parent_id, data.single_literal)))?;
        if let Some(literal) = literal.filter(|&id| node::single_literal(host, parent) == Some(id))
        {
            let text: Arc<str> = with_string(ctx, &val, |s| Arc::from(s))?;
            host.enqueue(Op::SetSingleLiteralText {
                parent,
                literal,
                text,
            });
            return Ok(());
        }
    }
    insert_source_value(host, ctx, range, &val, depth + 1)
}

fn render_insert_effect<'js>(
    ctx: &Ctx<'js>,
    range: &Value<'js>,
    source: &Value<'js>,
    depth: usize,
) -> js::Result<()> {
    let run = bound_fn(
        ctx,
        &[range.clone(), source.clone()],
        move |ctx, _this, _args, data| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                run_insert_effect(&host, ctx, &data[0], &data[1], depth)?;
                Ok(Value::new_undefined(ctx.clone()))
            })
        },
    )?;
    reactive::render_effect_value(ctx, &run.into_value()).map(drop)
}

fn render_show_effect<'js>(
    ctx: &Ctx<'js>,
    range: &Value<'js>,
    source: &Value<'js>,
    depth: usize,
) -> js::Result<()> {
    let run = bound_fn(
        ctx,
        &[range.clone(), source.clone()],
        move |ctx, _this, _args, data| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                show_range_value(&host, ctx, &data[0], &data[1], depth)?;
                Ok(Value::new_undefined(ctx.clone()))
            })
        },
    )?;
    reactive::render_effect_value(ctx, &run.into_value()).map(drop)
}

fn insert_source_value<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    range: &Value<'js>,
    source: &Value<'js>,
    depth: usize,
) -> js::Result<()> {
    let mut remaining = MAX_VALUES;
    if source.is_function() {
        check_child(host, ctx, &mut remaining, depth)?;
        return render_insert_effect(ctx, range, source, depth);
    }
    let owner = reactive::owner_handle(ctx)?;
    let (normalized, dynamic) = normalize(host, ctx, source, &mut remaining, depth)?;
    if owner.is_some_and(|owner| !reactive::is_owner_live(ctx, owner)) {
        return Ok(());
    }
    if dynamic {
        render_show_effect(ctx, range, &normalized, depth)
    } else {
        show_range_value(host, ctx, range, &normalized, depth)
    }
}

const CHILD_LIMIT: &str = "JSX children exceed renderer limits";

fn check_child(host: &Host, ctx: &Ctx<'_>, remaining: &mut usize, depth: usize) -> js::Result<()> {
    if depth >= MAX_DEPTH || *remaining == 0 {
        return Err(Exception::throw_range(ctx, CHILD_LIMIT));
    }
    if remaining.is_multiple_of(64) && host.past_deadline() {
        return Err(host.runtime.extension().throw_interrupted(ctx));
    }
    *remaining -= 1;
    Ok(())
}

fn normalize<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    source: &Value<'js>,
    remaining: &mut usize,
    depth: usize,
) -> js::Result<(Value<'js>, bool)> {
    check_child(host, ctx, remaining, depth)?;
    if source.is_function() {
        let run = bound_fn(
            ctx,
            std::slice::from_ref(source),
            move |ctx, _this, _args, data| {
                let host = host_from_ctx(ctx)?;
                host.with_current(ctx, || {
                    let val: Value = Function::from_value(data[0].clone())?.call(())?;
                    let (normalized, _) =
                        normalize(&host, ctx, &val, &mut { MAX_VALUES }, depth + 1)?;
                    Ok(normalized)
                })
            },
        )?;
        let memo = reactive::memo_value(ctx, &run.into_value(), false)?;
        return Ok((memo, true));
    }
    if !source.is_array() {
        return Ok((source.clone(), false));
    }
    let length_atom = host.dom.fixed_atom(ctx, "length")?;
    let len = array_length(ctx, source, &length_atom, *remaining, CHILD_LIMIT)?;
    let items = Array::new(ctx.clone())?;
    let mut dynamic = false;
    for index in 0..len {
        let child = get_index(ctx, source, index)?;
        let (child, child_dynamic) = normalize(host, ctx, &child, remaining, depth + 1)?;
        define_index(ctx, items.as_value(), index, &child)?;
        dynamic |= child_dynamic;
    }
    Ok((items.into_value(), dynamic))
}

fn show_range_value<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    range: &Value<'js>,
    source: &Value<'js>,
    depth: usize,
) -> js::Result<()> {
    let inst = child_range_inst(ctx, range)?;
    let (parent, marker, revision, old) = inst.borrow_mut(ctx, |data, edges| {
        data.revision = data.revision.wrapping_add(1);
        data.single_literal = None;
        let mut old = Vec::new();
        old.try_reserve(data.previous.len())
            .map_err(|_| js::Error::Allocation)?;
        for &(id, slot) in &data.previous {
            old.push((id, edges.get(ctx, slot)?));
        }
        Ok((data.parent_id, data.marker_id, data.revision, old))
    })?;
    let owner = reactive::owner_handle(ctx)?;
    let next = materialize_range(host, ctx, source, &old, depth)?;
    if inst.borrow(ctx, |data, _| Ok(data.revision))? != revision
        || owner.is_some_and(|owner| !reactive::is_owner_live(ctx, owner))
    {
        return Ok(());
    }
    let old_ids = old.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let next_ids = next.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let gestures = reactive::untracked(ctx, || {
        queue_reconcile(host, ctx, parent, &old_ids, &next_ids, marker)
    })??;
    let single_literal = match next_ids.as_slice() {
        [id] if marker.is_none() && node::single_literal(host, parent) == Some(*id) => Some(*id),
        _ => None,
    };
    inst.borrow_mut(ctx, |data, edges| {
        let mut next_previous = Vec::new();
        next_previous
            .try_reserve(next.len())
            .map_err(|_| js::Error::Allocation)?;
        let mut added_slots = Vec::new();
        let mut kept = vec![false; data.previous.len()];
        for (id, value) in next {
            if let Some(idx) = data
                .previous
                .iter()
                .enumerate()
                .find(|&(idx, &(prev_id, _))| prev_id == id && !kept[idx])
                .map(|(idx, _)| idx)
            {
                kept[idx] = true;
                next_previous.push(data.previous[idx]);
                continue;
            }
            match edges.push(ctx, &value) {
                Ok(slot) => {
                    added_slots.push(slot);
                    next_previous.push((id, slot));
                }
                Err(err) => {
                    for slot in added_slots {
                        let _ = edges.remove(ctx, slot);
                    }
                    return Err(err);
                }
            }
        }
        let old_previous = std::mem::replace(&mut data.previous, next_previous);
        data.single_literal = single_literal;
        for (idx, (_, slot)) in old_previous.into_iter().enumerate() {
            if !kept[idx] {
                edges.remove(ctx, slot)?;
            }
        }
        Ok(())
    })?;
    finish_gestures(host, ctx, gestures)
}

type Child<'js> = (impasto::ui::NodeId, Value<'js>);

fn materialize_range<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    source: &Value<'js>,
    previous: &[Child<'js>],
    depth: usize,
) -> js::Result<Vec<Child<'js>>> {
    let mut next = Vec::new();
    let mut budget = MAX_VALUES;
    materialize(host, ctx, source, previous, &mut next, &mut budget, depth)?;
    Ok(next)
}

fn materialize<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    previous: &[Child<'js>],
    next: &mut Vec<Child<'js>>,
    remaining: &mut usize,
    depth: usize,
) -> js::Result<()> {
    check_child(host, ctx, remaining, depth)?;
    if value.is_undefined() || value.is_null() || value.is_bool() {
        return Ok(());
    }
    if value.is_function() {
        let called: Value = Function::from_value(value.clone())?.call(())?;
        return materialize(host, ctx, &called, previous, next, remaining, depth + 1);
    }
    if value.is_array() {
        let length_atom = host.dom.fixed_atom(ctx, "length")?;
        let len = array_length(ctx, value, &length_atom, *remaining, CHILD_LIMIT)?;
        for index in 0..len {
            let item = get_index(ctx, value, index)?;
            materialize(host, ctx, &item, previous, next, remaining, depth + 1)?;
        }
        return Ok(());
    }
    next.try_reserve(1).map_err(|_| js::Error::Allocation)?;
    let child = if value.is_string() || value.is_number() {
        let text = with_string(ctx, value, str::to_owned)?;
        if let Some((old_id, old)) = previous.get(next.len())
            && node::tag(host, ctx, old) == Some(Tag::Literal)
        {
            set_node_text(host, ctx, *old_id, Arc::from(text))?;
            (*old_id, old.clone())
        } else {
            let node = node::create_basic(host, ctx, Tag::Literal, text)?;
            (id(host, ctx, &node)?, node)
        }
    } else {
        (id(host, ctx, value)?, value.clone())
    };
    next.push(child);
    Ok(())
}

fn optional_node(
    host: &Host,
    ctx: &Ctx<'_>,
    value: &Value<'_>,
) -> js::Result<Option<impasto::ui::NodeId>> {
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    id(host, ctx, value).map(Some)
}

fn overlay_root<'js>(host: &Host, ctx: &Ctx<'js>, root: &Value<'js>) -> js::Result<Value<'js>> {
    let overlay = host.dom.overlay.borrow().clone();
    if let Some(overlay) = overlay {
        return overlay.restore(ctx);
    }
    let overlay = node::create(host, ctx, Tag::Stack, String::new())?;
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
    reconcile_nodes(host, ctx, root, &[], std::slice::from_ref(&overlay), None)?;
    host.dom.overlay_id.set(Some(id(host, ctx, &overlay)?));
    *host.dom.overlay.borrow_mut() = Some(GcRoot::new(ctx, overlay.clone())?);
    Ok(overlay)
}

fn detach_overlay(host: &Host, ctx: &Ctx<'_>, overlay_id: impasto::ui::NodeId) -> js::Result<()> {
    let root = host.dom.overlay.borrow().clone();
    if let Some(root) = root {
        let root = root.restore(ctx)?;
        let parent = id(host, ctx, &root)?;
        if node::parent(host, overlay_id) == Some(parent) {
            detach_node(host, ctx, parent, overlay_id)?;
            drivers::set_attached(host, ctx, &[overlay_id], false)?;
        }
    }
    Ok(())
}

pub(super) fn top_overlay_event(
    host: &Host,
    name: &str,
    pointer: Option<impasto::ui::input::PointerEvent>,
) -> Result<bool, String> {
    host.commit_pending().map_err(|e| e.to_string())?;
    let Some(root_id) = host.dom.overlay_id.get() else {
        return Ok(false);
    };
    let top = {
        let tree = host.inner().tree.borrow();
        let Some(top) = tree.links(root_id).ok().and_then(|links| links.last) else {
            return Ok(false);
        };
        if let Some(pointer) = pointer
            && tree.scene_rect(top).is_ok_and(|rect| {
                pointer.x >= rect.x
                    && pointer.x <= rect.x + rect.w
                    && pointer.y >= rect.y
                    && pointer.y <= rect.y + rect.h
            })
        {
            return Ok(false);
        }
        top
    };
    let _budget = host.budget("overlay", 0);
    host.with_turn(|ctx| {
        let result = (|| {
            let node = lookup(host, &ctx, top)?;
            if node.is_null() {
                return Ok(false);
            }
            let Some(handler) = node::get_handler(host, &ctx, &node, name)? else {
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

pub(super) fn reconcile<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: &Value<'js>,
    old: &[Value<'js>],
    next: &[Value<'js>],
    before: Option<impasto::ui::NodeId>,
) -> js::Result<()> {
    let parent = id(host, ctx, parent)?;
    let old = old
        .iter()
        .map(|value| id(host, ctx, value))
        .collect::<js::Result<Vec<_>>>()?;
    let next = next
        .iter()
        .map(|value| id(host, ctx, value))
        .collect::<js::Result<Vec<_>>>()?;
    reconcile_ids(host, ctx, parent, &old, &next, before)
}

fn reconcile_ids(
    host: &Host,
    ctx: &Ctx<'_>,
    parent: impasto::ui::NodeId,
    old: &[impasto::ui::NodeId],
    next: &[impasto::ui::NodeId],
    before: Option<impasto::ui::NodeId>,
) -> js::Result<()> {
    let gestures = queue_reconcile(host, ctx, parent, old, next, before)?;
    finish_gestures(host, ctx, gestures)
}

fn queue_reconcile(
    host: &Host,
    ctx: &Ctx<'_>,
    parent: impasto::ui::NodeId,
    old: &[impasto::ui::NodeId],
    next: &[impasto::ui::NodeId],
    before: Option<impasto::ui::NodeId>,
) -> js::Result<Vec<Gesture>> {
    let overlay = host.dom.overlay_id.get();
    let is_overlay = |id| node::lookup_tag(host, id) == Some(Tag::Overlay);
    if let Some(overlay) = overlay
        && parent != overlay
        && old.iter().chain(next).copied().any(is_overlay)
    {
        let (old_overlay, old) = old
            .iter()
            .copied()
            .partition::<Vec<_>, _>(|&id| is_overlay(id));
        let (next_overlay, next) = next
            .iter()
            .copied()
            .partition::<Vec<_>, _>(|&id| is_overlay(id));
        let marker = before.filter(|&id| node::parent(host, id) == Some(parent));
        let mut gestures = queue_reconcile_ids(host, ctx, parent, &old, &next, marker)?;
        gestures.extend(queue_reconcile_ids(
            host,
            ctx,
            overlay,
            &old_overlay,
            &next_overlay,
            None,
        )?);
        return Ok(gestures);
    }
    queue_reconcile_ids(host, ctx, parent, old, next, before)
}

pub(super) fn reconcile_nodes<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    parent: &Value<'js>,
    old: &[Value<'js>],
    next: &[Value<'js>],
    before: Option<impasto::ui::NodeId>,
) -> js::Result<()> {
    let parent = id(host, ctx, parent)?;
    let old = old
        .iter()
        .map(|value| id(host, ctx, value))
        .collect::<js::Result<Vec<_>>>()?;
    let next = next
        .iter()
        .map(|value| id(host, ctx, value))
        .collect::<js::Result<Vec<_>>>()?;
    let gestures = queue_reconcile(host, ctx, parent, &old, &next, before)?;
    finish_gestures(host, ctx, gestures)
}

fn queue_reconcile_ids(
    host: &Host,
    ctx: &Ctx<'_>,
    parent: impasto::ui::NodeId,
    old: &[impasto::ui::NodeId],
    next: &[impasto::ui::NodeId],
    before: Option<impasto::ui::NodeId>,
) -> js::Result<Vec<Gesture>> {
    let already_attached = old == next
        && before.is_none()
        && next
            .iter()
            .all(|&child| node::parent(host, child) == Some(parent));
    let mut gestures = Vec::new();
    if !already_attached {
        let mut moved_text_parents = FxHashSet::default();
        for old in next.iter().filter_map(|&child| node::parent(host, child)) {
            if old != parent && node::lookup_tag(host, old) == Some(Tag::Text) {
                moved_text_parents.insert(old);
            }
        }
        let (removed, added) = if host.dom.scroll_controllers.borrow().is_empty() {
            (Vec::new(), Vec::new())
        } else {
            let next_set = next.iter().copied().collect::<FxHashSet<_>>();
            let removed = old
                .iter()
                .copied()
                .filter(|id| !next_set.contains(id) && node::parent(host, *id) == Some(parent))
                .collect::<Vec<_>>();
            let added = next
                .iter()
                .copied()
                .filter(|id| node::parent(host, *id).is_none())
                .collect::<Vec<_>>();
            (removed, added)
        };
        gestures = queue_range(host, ctx, parent, old, next, before)?;
        for old in moved_text_parents {
            refresh_text_parent(host, old);
        }
        if !removed.is_empty() || !added.is_empty() {
            drivers::set_attached(host, ctx, &removed, false)?;
            drivers::set_attached(host, ctx, &added, true)?;
        }
    }
    refresh_text_parent(host, parent);
    Ok(gestures)
}

fn refresh_text_parent(host: &Host, parent: impasto::ui::NodeId) {
    if node::lookup_tag(host, parent) == Some(Tag::Text) {
        host.enqueue(Op::RefreshParagraphs { from: parent });
    }
}

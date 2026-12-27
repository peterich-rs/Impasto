//! Native scroll controllers and their attachment to live nodes.

use super::dom::node;
use super::js::{self, FromJs};
use super::kernel::{ClassBuilder, ClassToken, EdgeSlot, InstanceHandle};
use super::*;
use impasto::ui::tree::NodeId;
use impasto::ui::tree::ops::{Op, Reply, SyncOp};

pub(super) struct ScrollControllerData {
    node: Cell<Option<NodeId>>,
    binding: Cell<Option<NodeId>>,
    next_phase_listener_id: Cell<u64>,
    phase_listeners: RefCell<Vec<(u64, EdgeSlot)>>,
}

fn bound_node(
    ctx: &Ctx<'_>,
    instance: &InstanceHandle<ScrollControllerData>,
) -> js::Result<Option<NodeId>> {
    instance.borrow(ctx, |state, _| Ok(state.node.get()))
}

pub(super) fn install(_host: &Host, ctx: &Ctx<'_>) -> js::Result<()> {
    ClassBuilder::<ScrollControllerData>::new("ScrollController")
        .method("node", |ctx, instance, _| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let bound = bound_node(ctx, &instance)?;
                match bound {
                    Some(id) => node::lookup(&host, ctx, id),
                    None => Ok(Value::new_null(ctx.clone())),
                }
            })
        })
        .method("offset", |ctx, instance, _| {
            scroll_metric(ctx, &instance, false)
        })
        .method("overscroll", |ctx, instance, _| {
            scroll_metric(ctx, &instance, true)
        })
        .method("phase", |ctx, instance, _| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let Some(node) = bound_node(ctx, &instance)? else {
                    return "idle".into_js(ctx);
                };
                host.commit_pending()
                    .map_err(|error| type_error(ctx, &error.to_string()))?;
                let Reply::ScrollPhase(phase) = host
                    .execute_sync(SyncOp::ScrollPhase(node))
                    .map_err(|error| type_error(ctx, &error.to_string()))?
                else {
                    return Err(type_error(ctx, "scroll phase query failed"));
                };
                phase.name().into_js(ctx)
            })
        })
        .method("onPhaseChange", |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                canvas::side_effect(ctx)?;
                let callback = args
                    .first()
                    .cloned()
                    .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                let callback = Function::from_value(callback)?;
                let dispose = on_phase_change(ctx, &instance, callback)?;
                Ok(dispose.into_value())
            })
        })
        .method("scrollTo", |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                canvas::side_effect(ctx)?;
                let bound = bound_node(ctx, &instance)?;
                let x = args.first().filter(|v| v.is_number()).ok_or_else(|| {
                    type_error(ctx, "invalid ScrollController.scrollTo arguments")
                })?;
                let y = args.get(1).filter(|v| v.is_number()).ok_or_else(|| {
                    type_error(ctx, "invalid ScrollController.scrollTo arguments")
                })?;
                let animate = match args.get(2) {
                    None => false,
                    Some(v) if v.is_null() || v.is_undefined() => false,
                    Some(v) => v.as_bool().ok_or_else(|| {
                        type_error(ctx, "invalid ScrollController.scrollTo arguments")
                    })?,
                };
                let x = impasto::ui::cast::f32_from_f64(kernel::to_number(ctx, x)?);
                let y = impasto::ui::cast::f32_from_f64(kernel::to_number(ctx, y)?);
                if let Some(node) = bound {
                    host.execute_sync(SyncOp::ScrollTo {
                        id: node,
                        target: [x, y],
                        motion: if animate {
                            impasto::ui::motion::JS_PROGRAMMATIC_SCROLL_SPRING
                        } else {
                            impasto::ui::motion::ScrollMotion::Instant
                        },
                    })
                    .map_err(|error| type_error(ctx, &error.to_string()))?;
                    host.wants_frame.set(true);
                }
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .method("scrollToIndex", |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                canvas::side_effect(ctx)?;
                let bound = bound_node(ctx, &instance)?;
                let index_val = args.first().filter(|v| v.is_number()).ok_or_else(|| {
                    type_error(ctx, "invalid ScrollController.scrollToIndex arguments")
                })?;
                let index_num = kernel::to_number(ctx, index_val)?;
                if !index_num.is_finite()
                    || index_num.fract() != 0.0
                    || !(0.0..=f64::from(u32::MAX)).contains(&index_num)
                {
                    return Err(type_error(
                        ctx,
                        "invalid ScrollController.scrollToIndex index",
                    ));
                }
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "validated finite non-negative integer within u32 bounds"
                )]
                let index = index_num as u32;
                let mut align = impasto::ui::tree::list::ListAlign::Start;
                let mut animated = false;
                if let Some(opts) = args.get(1)
                    && !opts.is_undefined()
                    && !opts.is_null()
                {
                    let opts = Object::from_js(ctx, opts.clone())?;
                    if let Some(raw_align) = opts.get::<_, Option<String>>("align")? {
                        align = match raw_align.as_str() {
                            "start" => impasto::ui::tree::list::ListAlign::Start,
                            "center" => impasto::ui::tree::list::ListAlign::Center,
                            "end" => impasto::ui::tree::list::ListAlign::End,
                            _ => return Err(type_error(ctx, "invalid scrollToIndex align")),
                        };
                    }
                    if let Some(anim) = opts.get::<_, Option<bool>>("animated")? {
                        animated = anim;
                    }
                }
                if let Some(viewport) = bound {
                    host.commit_pending()
                        .map_err(|error| type_error(ctx, &error.to_string()))?;
                    host.execute_sync(SyncOp::ListScrollToIndex {
                        viewport,
                        index,
                        align,
                        animated,
                    })
                    .map_err(|error| type_error(ctx, &error.to_string()))?;
                    host.wants_frame.set(true);
                }
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .method("visibleRange", |ctx, instance, _| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let Some(viewport) = bound_node(ctx, &instance)? else {
                    return Ok(Value::new_null(ctx.clone()));
                };
                host.commit_pending()
                    .map_err(|error| type_error(ctx, &error.to_string()))?;
                let range = host.inner().tree.borrow().list_visible_range(viewport);
                match range {
                    Some(range) => {
                        let output = Object::new(ctx.clone())?;
                        output.set("start", range.start)?;
                        output.set("end", range.end)?;
                        Ok(output.into_value())
                    }
                    None => Ok(Value::new_null(ctx.clone())),
                }
            })
        })
        .method("onThreshold", |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                canvas::side_effect(ctx)?;
                let bound = bound_node(ctx, &instance)?;
                let options = args
                    .first()
                    .cloned()
                    .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                let callback = args
                    .get(1)
                    .cloned()
                    .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                let options = Object::from_js(ctx, options)?;
                let callback = Function::from_value(callback)?;
                let dispose = on_threshold(&host, ctx, bound, options, callback)?;
                Ok(dispose.into_value())
            })
        })
        .method("stopScroll", |ctx, instance, _| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                canvas::side_effect(ctx)?;
                if let Some(node) = bound_node(ctx, &instance)? {
                    host.enqueue(Op::StopScroll(node));
                    host.wants_frame.set(true);
                }
                Ok(Value::new_undefined(ctx.clone()))
            })
        })
        .build(ctx)?;
    Ok(())
}

fn scroll_metric<'js>(
    ctx: &Ctx<'js>,
    instance: &InstanceHandle<ScrollControllerData>,
    read_overscroll: bool,
) -> js::Result<Value<'js>> {
    let host = host_from_ctx(ctx)?;
    host.with_current(ctx, || {
        let bound = bound_node(ctx, instance)?;
        host.commit_pending()
            .map_err(|e| type_error(ctx, &e.to_string()))?;
        let (x, y) = bound
            .and_then(|node| {
                let tree = host.inner().tree.borrow();
                if read_overscroll {
                    tree.overscroll(node).ok()
                } else {
                    tree.scroll_offset(node).ok()
                }
            })
            .unwrap_or_default();
        let output = Object::new(ctx.clone())?;
        output.set("x", x)?;
        output.set("y", y)?;
        Ok(output.into_value())
    })
}

pub(super) fn scroll<'js>(_host: &Host, ctx: &Ctx<'js>) -> js::Result<Value<'js>> {
    let token = ClassToken::<ScrollControllerData>::of(ctx)?;
    token.instantiate(
        ctx,
        ScrollControllerData {
            node: Cell::new(None),
            binding: Cell::new(None),
            next_phase_listener_id: Cell::new(0),
            phase_listeners: RefCell::new(Vec::new()),
        },
    )
}

fn on_phase_change<'js>(
    ctx: &Ctx<'js>,
    instance: &InstanceHandle<ScrollControllerData>,
    callback: Function<'js>,
) -> js::Result<Function<'js>> {
    let id = instance.borrow_mut(ctx, |state, edges| {
        let id = state.next_phase_listener_id.get().wrapping_add(1);
        state.next_phase_listener_id.set(id);
        let slot = edges.push(ctx, callback.as_value())?;
        state.phase_listeners.borrow_mut().push((id, slot));
        Ok(id)
    })?;
    let weak = instance.downgrade();
    let dispose = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
        if let Some(controller) = weak.upgrade() {
            let _ = controller.borrow_mut(&ctx, |state, edges| {
                let mut listeners = state.phase_listeners.borrow_mut();
                if let Some(pos) = listeners.iter().position(|(entry, _)| *entry == id) {
                    let (_, slot) = listeners.remove(pos);
                    edges.remove(&ctx, slot)?;
                }
                Ok(())
            });
        }
        Ok::<_, js::Error>(())
    })?;
    if reactive::owner_handle(ctx)?.is_some() {
        reactive::on_cleanup(ctx, &dispose)?;
    }
    Ok(dispose)
}

pub(super) fn snapshot_phase_listeners<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: NodeId,
) -> (
    Option<InstanceHandle<ScrollControllerData>>,
    Vec<(u64, Function<'js>)>,
) {
    let Ok(token) = ClassToken::<ScrollControllerData>::of(ctx) else {
        return (None, Vec::new());
    };
    let Some(value) = node::scroll_controller(host, ctx, node) else {
        return (None, Vec::new());
    };
    let Some(controller) = token.instance(ctx, &value) else {
        return (None, Vec::new());
    };
    let callbacks = controller
        .borrow(ctx, |state, edges| {
            if state.node.get() != Some(node) {
                return Ok(Vec::new());
            }
            let listeners = state.phase_listeners.borrow();
            let mut out = Vec::with_capacity(listeners.len());
            for &(id, slot) in listeners.iter() {
                if let Ok(val) = edges.get(ctx, slot)
                    && let Ok(func) = Function::from_value(val)
                {
                    out.push((id, func));
                }
            }
            Ok(out)
        })
        .unwrap_or_default();
    (Some(controller), callbacks)
}

pub(super) fn has_phase_listener(
    ctx: &Ctx<'_>,
    controller: &InstanceHandle<ScrollControllerData>,
    listener_id: u64,
) -> bool {
    controller
        .borrow(ctx, |state, _| {
            Ok(state
                .phase_listeners
                .borrow()
                .iter()
                .any(|(id, _)| *id == listener_id))
        })
        .unwrap_or(false)
}

fn on_threshold<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: Option<NodeId>,
    options: Object<'js>,
    callback: Function<'js>,
) -> js::Result<Function<'js>> {
    let node = node.ok_or_else(|| type_error(ctx, "scroll controller is not bound"))?;
    let source = match options.get::<_, Option<String>>("axis")?.as_deref() {
        None | Some("y") => impasto::ui::scene::ScrollSource::Y,
        Some("x") => impasto::ui::scene::ScrollSource::X,
        Some("overscrollX") => impasto::ui::scene::ScrollSource::OverscrollX,
        Some("overscrollY") => impasto::ui::scene::ScrollSource::OverscrollY,
        _ => return Err(type_error(ctx, "unknown scroll threshold axis")),
    };
    let rule = impasto::ui::scene::ScrollThreshold {
        source,
        value: options.get("value")?,
        from_end: options.get::<_, Option<bool>>("fromEnd")?.unwrap_or(false),
        hysteresis: options
            .get::<_, Option<f32>>("hysteresis")?
            .unwrap_or_default(),
    };
    let Reply::Threshold(id) = host
        .execute_sync(SyncOp::AddScrollThreshold { id: node, rule })
        .map_err(|error| type_error(ctx, &error.to_string()))?
    else {
        return Err(type_error(ctx, "scroll threshold registration failed"));
    };
    let node_value = node::lookup(host, ctx, node)?;
    node::replace_handler(
        host,
        ctx,
        &node_value,
        node::HandlerId::Threshold(id),
        callback.as_value(),
    )?;
    host.events.borrow_mut().scroll_thresholds.insert(id, node);
    host.wants_frame.set(true);
    let dispose = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
        let host = host_from_ctx(&ctx)?;
        let previous = host.events.borrow_mut().scroll_thresholds.remove(&id);
        if let Some(previous) = previous {
            let node = node::lookup(&host, &ctx, previous)?;
            node::replace_handler(
                &host,
                &ctx,
                &node,
                node::HandlerId::Threshold(id),
                &Value::new_undefined(ctx.clone()),
            )?;
        }
        host.enqueue(Op::RemoveScrollThreshold { id });
        Ok::<_, js::Error>(())
    })?;
    if reactive::owner_handle(ctx)?.is_some() {
        reactive::on_cleanup(ctx, &dispose)?;
    }
    Ok(dispose)
}

pub(super) fn bind_node<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    node: NodeId,
) -> js::Result<()> {
    let token = ClassToken::<ScrollControllerData>::of(ctx)?;
    let next = if value.is_null() || value.is_undefined() {
        None
    } else {
        canvas::side_effect(ctx)?;
        Some(
            token
                .instance(ctx, value)
                .ok_or_else(|| type_error(ctx, "expected a ScrollController"))?,
        )
    };
    if let Some(old) = node::scroll_controller(host, ctx, node) {
        if kernel::strict_eq(ctx, &old, value) {
            return Ok(());
        }
        if let Some(old_data) = token.instance(ctx, &old) {
            old_data.borrow(ctx, |state, _| {
                state.binding.set(None);
                state.node.set(None);
                Ok(())
            })?;
        }
    }
    if let Some(next) = next {
        let previous = next.borrow(ctx, |state, _| {
            let previous = state.binding.replace(Some(node));
            state.node.set(Some(node));
            Ok(previous)
        })?;
        if let Some(previous) = previous
            && previous != node
        {
            host.dom.scroll_controllers.borrow_mut().remove(&previous);
            let undefined = Value::new_undefined(ctx.clone());
            node::set_scroll_controller(host, ctx, previous, &undefined)?;
        }
        host.dom.scroll_controllers.borrow_mut().insert(node);
        node::set_scroll_controller(host, ctx, node, value)?;
    } else {
        host.dom.scroll_controllers.borrow_mut().remove(&node);
        let undefined = Value::new_undefined(ctx.clone());
        node::set_scroll_controller(host, ctx, node, &undefined)?;
    }
    Ok(())
}

enum RootLookup<'a> {
    Small(&'a [NodeId]),
    Large(rustc_hash::FxHashSet<NodeId>),
}

impl<'a> RootLookup<'a> {
    fn new(roots: &'a [NodeId]) -> Self {
        if roots.len() <= 8 {
            Self::Small(roots)
        } else {
            Self::Large(roots.iter().copied().collect())
        }
    }

    #[inline]
    fn contains(&self, id: NodeId) -> bool {
        match self {
            Self::Small(slice) => slice.contains(&id),
            Self::Large(set) => set.contains(&id),
        }
    }
}

pub(super) fn set_attached(
    host: &Host,
    ctx: &Ctx<'_>,
    roots: &[NodeId],
    attached: bool,
) -> js::Result<()> {
    if roots.is_empty() {
        return Ok(());
    }
    let token = ClassToken::<ScrollControllerData>::of(ctx)?;
    let root_lookup = RootLookup::new(roots);
    let controllers = {
        let bindings = host.dom.scroll_controllers.borrow();
        bindings
            .iter()
            .filter_map(|&node| {
                let mut ancestor = Some(node);
                while let Some(id) = ancestor {
                    if root_lookup.contains(id) {
                        return Some(node);
                    }
                    ancestor = node::parent(host, id);
                }
                None
            })
            .collect::<Vec<_>>()
    };
    for node in controllers {
        if let Some(value) = node::scroll_controller(host, ctx, node)
            && let Some(controller) = token.instance(ctx, &value)
        {
            controller.borrow(ctx, |state, _| {
                state.node.set(attached.then_some(node));
                Ok(())
            })?;
        }
    }
    Ok(())
}

pub(super) fn forget_node(host: &Host, node: NodeId) {
    if host.dom.scroll_controllers.borrow_mut().remove(&node) {
        host.with(|ctx| {
            let Ok(token) = ClassToken::<ScrollControllerData>::of(&ctx) else {
                return;
            };
            if let Some(value) = node::scroll_controller(host, &ctx, node)
                && let Some(controller) = token.instance(&ctx, &value)
            {
                let _ = controller.borrow(&ctx, |state, _| {
                    state.binding.set(None);
                    state.node.set(None);
                    Ok(())
                });
                let undefined = Value::new_undefined(ctx.clone());
                let _ = node::set_scroll_controller(host, &ctx, node, &undefined);
            }
        });
    }
}

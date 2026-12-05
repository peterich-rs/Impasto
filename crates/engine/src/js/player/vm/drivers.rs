//! Native scroll controllers release their driver slot when collected.
use super::*;
use crate::tree::NodeId;
use crate::tree::list::DriverId;
use rquickjs::{Class, JsLifetime, class::Trace};

#[derive(Trace, JsLifetime)]
#[rquickjs::class]
pub(super) struct ScrollController {
    #[qjs(skip_trace)]
    node: Cell<Option<NodeId>>,
    #[qjs(skip_trace)]
    binding: Cell<Option<NodeId>>,
    #[qjs(skip_trace)]
    inner: Weak<Inner>,
    #[qjs(skip_trace)]
    id: DriverId,
}

impl Drop for ScrollController {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            inner.drivers.borrow_mut().scroll_release(self.id);
        }
    }
}

pub(super) fn scroll<'js>(host: &Host, ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
    let id = host.inner().drivers.borrow_mut().scroll_create();
    Ok(Class::instance(
        ctx.clone(),
        ScrollController {
            node: Cell::new(None),
            binding: Cell::new(None),
            inner: Rc::downgrade(&host.inner),
            id,
        },
    )?
    .into_value())
}

#[rquickjs::methods]
impl ScrollController {
    pub fn node<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
        let host = host_from_ctx(&ctx)?;
        match self.node.get() {
            Some(id) => dom::lookup(&host, &ctx, id),
            None => Ok(Value::new_null(ctx)),
        }
    }

    #[qjs(rename = "scrollTo")]
    pub fn scroll_to(
        &self,
        ctx: Ctx<'_>,
        x: f32,
        y: f32,
        animated: rquickjs::function::Opt<bool>,
    ) -> rquickjs::Result<()> {
        canvas::side_effect(&ctx)?;
        if let Some(node) = self.node.get() {
            let host = host_from_ctx(&ctx)?;
            let animate = animated.0.unwrap_or(false);
            host.inner()
                .tree
                .borrow_mut()
                .scroll_to(
                    node,
                    x,
                    y,
                    Some(if animate { 250.0 } else { 0.0 }),
                    Some(if animate { 30.0 } else { 0.0 }),
                )
                .map_err(|error| type_error(&ctx, &error.to_string()))?;
            host.wants_frame.set(true);
        }
        Ok(())
    }

    pub fn offset<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Object<'js>> {
        let host = host_from_ctx(&ctx)?;
        let (x, y) = self
            .node
            .get()
            .and_then(|node| host.inner().tree.borrow().scroll_offset(node).ok())
            .unwrap_or_default();
        let offset = Object::new(ctx)?;
        offset.set("x", x)?;
        offset.set("y", y)?;
        Ok(offset)
    }

    #[qjs(rename = "onThreshold")]
    pub fn on_threshold<'js>(
        &self,
        ctx: Ctx<'js>,
        options: Object<'js>,
        callback: Function<'js>,
    ) -> rquickjs::Result<Function<'js>> {
        canvas::side_effect(&ctx)?;
        let host = host_from_ctx(&ctx)?;
        let node = self
            .node
            .get()
            .ok_or_else(|| type_error(&ctx, "scroll controller is not bound"))?;
        let source = match options.get::<_, Option<String>>("axis")?.as_deref() {
            None | Some("y") => crate::scene::ScrollSource::Y,
            Some("x") => crate::scene::ScrollSource::X,
            _ => return Err(type_error(&ctx, "unknown scroll threshold axis")),
        };
        let rule = crate::scene::ScrollThreshold {
            source,
            value: options.get("value")?,
            from_end: options.get::<_, Option<bool>>("fromEnd")?.unwrap_or(false),
            hysteresis: options
                .get::<_, Option<f32>>("hysteresis")?
                .unwrap_or_default(),
        };
        let id = host
            .inner()
            .tree
            .borrow_mut()
            .add_scroll_threshold(node, rule)
            .map_err(|error| type_error(&ctx, &error.to_string()))?;
        host.refs
            .borrow_mut()
            .scroll_thresholds
            .insert(id, Persistent::save(&ctx, callback.into_value()));
        host.wants_frame.set(true);
        let dispose = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
            let host = host_from_ctx(&ctx)?;
            host.refs.borrow_mut().scroll_thresholds.remove(&id);
            host.inner().tree.borrow_mut().remove_scroll_threshold(id);
            Ok::<_, rquickjs::Error>(())
        })?;
        if reactive::owner_handle(&ctx)?.is_some() {
            reactive::on_cleanup(&ctx, &dispose)?;
        }
        Ok(dispose)
    }
}

pub(super) fn bind_node<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    node: NodeId,
) -> rquickjs::Result<()> {
    let next = if value.is_null() || value.is_undefined() {
        None
    } else {
        let controller = Class::<ScrollController>::from_value(value)?;
        canvas::side_effect(ctx)?;
        Some(controller)
    };
    let old = host.dom.scroll_controllers.borrow().get(&node).cloned();
    if let Some(old) = old {
        let old = old.restore(ctx)?;
        if &old == value {
            return Ok(());
        }
        let old = Class::<ScrollController>::from_value(&old)?;
        host.dom.scroll_controllers.borrow_mut().remove(&node);
        let old = old.borrow();
        old.binding.set(None);
        attach_controller(host, &old, None);
    }
    if let Some(next) = next {
        let next = next.borrow();
        if let Some(previous) = next.binding.replace(Some(node)) {
            host.dom.scroll_controllers.borrow_mut().remove(&previous);
        }
        attach_controller(host, &next, Some(node));
        host.dom
            .scroll_controllers
            .borrow_mut()
            .insert(node, Persistent::save(ctx, value.clone()));
    }
    Ok(())
}

fn attach_controller(host: &Host, controller: &ScrollController, node: Option<NodeId>) {
    if controller.node.replace(node) == node {
        return;
    }
    let inner = host.inner();
    let mut drivers = inner.drivers.borrow_mut();
    if let Some(node) = node {
        drivers.scroll_bind(controller.id, Some(node), None, &inner.tree.borrow());
    } else {
        drivers.scroll_unbind(controller.id);
    }
}

pub(super) fn set_attached(
    host: &Host,
    ctx: &Ctx<'_>,
    roots: &[NodeId],
    attached: bool,
) -> rquickjs::Result<()> {
    if roots.is_empty() {
        return Ok(());
    }
    let controllers = {
        let bindings = host.dom.scroll_controllers.borrow();
        if bindings.is_empty() {
            return Ok(());
        }
        let tree = host.inner().tree.borrow();
        bindings
            .iter()
            .filter_map(|(&node, controller)| {
                let mut ancestor = Some(node);
                while let Some(id) = ancestor {
                    if roots.contains(&id) {
                        return Some((node, controller.clone()));
                    }
                    ancestor = tree.parent(id).ok().flatten();
                }
                None
            })
            .collect::<Vec<_>>()
    };
    for (node, saved) in controllers {
        let controller = Class::<ScrollController>::from_value(&saved.restore(ctx)?)?;
        attach_controller(host, &controller.borrow(), attached.then_some(node));
    }
    Ok(())
}

pub(super) fn forget_node(host: &Host, node: NodeId) {
    let saved = host.dom.scroll_controllers.borrow_mut().remove(&node);
    if let Some(saved) = saved {
        host.with(|ctx| {
            if let Ok(value) = saved.restore(&ctx)
                && let Ok(controller) = Class::<ScrollController>::from_value(&value)
            {
                let controller = controller.borrow();
                controller.binding.set(None);
                attach_controller(host, &controller, None);
            }
        });
    }
}

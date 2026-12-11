use super::{
    CanvasError, Cell, Ctx, JsLifetime, NodeId, Object, Trace, Value, binding_at, binding_at_mut,
    host_from_ctx, raise, reactive, release_binding, side_effect_error,
};

#[derive(Trace, JsLifetime)]
#[rquickjs::class(rename = "CanvasController")]
pub(super) struct Controller {
    pub(super) index: u32,
    pub(super) generation: u32,
    #[qjs(skip_trace)]
    pub(super) released: Cell<bool>,
}

#[rquickjs::methods(rename_all = "camelCase")]
impl Controller {
    fn invalidate<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<()> {
        if self.released.get() {
            return Ok(());
        }
        let host = host_from_ctx(&ctx)?;
        if reactive::is_painting(&ctx)? {
            host.inner().canvas.borrow_mut().blocked = true;
            return Err(raise(&ctx, &side_effect_error()));
        }
        let request = {
            let mut session = host.inner().canvas.borrow_mut();
            if let Some(binding) = binding_at_mut(&mut session, self.index, self.generation)
                && binding.alive
            {
                binding.pending = true;
                !binding.snap.offscreen
            } else {
                false
            }
        };
        if request && !host.paused.get() && !host.inner().paused.get() {
            host.wants_frame.set(true);
        }
        Ok(())
    }

    fn to_local<'js>(&self, ctx: Ctx<'js>, point: Value<'js>) -> rquickjs::Result<Value<'js>> {
        if self.released.get() {
            return Ok(Value::new_null(ctx));
        }
        let host = host_from_ctx(&ctx)?;
        let alive = {
            let session = host.inner().canvas.borrow();
            binding_at(&session, self.index, self.generation).is_some_and(|binding| binding.alive)
        };
        if !alive {
            return Ok(Value::new_null(ctx));
        }
        let Some(object) = point.as_object() else {
            return Err(raise(
                &ctx,
                &CanvasError::argument("toLocal", "expected a point"),
            ));
        };
        let x = object
            .get::<_, Value<'_>>("x")
            .ok()
            .and_then(|value| value.as_number());
        let y = object
            .get::<_, Value<'_>>("y")
            .ok()
            .and_then(|value| value.as_number());
        let (Some(x), Some(y)) = (x, y) else {
            return Err(raise(
                &ctx,
                &CanvasError::argument("toLocal", "expected a finite point"),
            ));
        };
        if !x.is_finite() || !y.is_finite() {
            return Err(raise(
                &ctx,
                &CanvasError::argument("toLocal", "expected a finite point"),
            ));
        }
        let node = {
            let session = host.inner().canvas.borrow();
            binding_at(&session, self.index, self.generation).map(|binding| binding.node)
        };
        let Some(node) = node else {
            return Ok(Value::new_null(ctx.clone()));
        };
        super::super::bindings::commit_read(&host, &ctx)?;
        let local = host.inner().tree.borrow().canvas_local(
            NodeId::from_raw(node),
            narrow_f32(x),
            narrow_f32(y),
        );
        let Some((x, y)) = local else {
            return Ok(Value::new_null(ctx));
        };
        let object = Object::new(ctx.clone())?;
        object.set("x", f64::from(x))?;
        object.set("y", f64::from(y))?;
        Ok(object.into_value())
    }

    fn release<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<()> {
        if self.released.get() {
            return Ok(());
        }
        let host = host_from_ctx(&ctx)?;
        if reactive::is_painting(&ctx)? {
            host.inner().canvas.borrow_mut().blocked = true;
            return Err(raise(&ctx, &side_effect_error()));
        }
        self.released.set(true);
        release_binding(&host, self.index, self.generation);
        Ok(())
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "scene points are f32 after a finite check"
)]
fn narrow_f32(value: f64) -> f32 {
    value as f32
}

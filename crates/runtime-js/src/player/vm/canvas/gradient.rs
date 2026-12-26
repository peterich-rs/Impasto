use super::{
    CanvasError, ClassBuilder, ClassToken, Ctx, GRADIENT_NEW, Gradient, Inner, InstanceHandle, Rc,
    STOP_STEP, Value, Weak, host_from_ctx, js, raise, with_js_str,
};

pub(super) struct JsGradient {
    inner: Weak<Inner>,
    gradient: Gradient,
    charged: usize,
}

impl Drop for JsGradient {
    fn drop(&mut self) {
        if self.charged != 0
            && let Some(inner) = self.inner.upgrade()
        {
            inner.canvas_budget.refund(self.charged);
        }
    }
}

pub(super) fn install(ctx: &Ctx<'_>) -> js::Result<()> {
    ClassBuilder::<JsGradient>::new("CanvasGradient")
        .method("addColorStop", |ctx, instance, args| {
            add_color_stop(ctx, &instance, args)?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .build(ctx)?;
    Ok(())
}

pub(super) fn cloned_gradient(ctx: &Ctx<'_>, value: &Value<'_>) -> Option<Gradient> {
    let token = ClassToken::<JsGradient>::of(ctx).ok()?;
    token
        .borrow(ctx, value, |state, _| Ok(state.gradient.clone()))
        .ok()
}

pub(super) fn spawn_gradient<'js>(ctx: &Ctx<'js>, gradient: Gradient) -> js::Result<Value<'js>> {
    let host = host_from_ctx(ctx)?;
    let budget = &host.inner().canvas_budget;
    budget
        .reserve(GRADIENT_NEW)
        .map_err(|error| raise(ctx, &error))?;
    let token = match ClassToken::<JsGradient>::of(ctx) {
        Ok(token) => token,
        Err(error) => {
            budget.refund(GRADIENT_NEW);
            return Err(error);
        }
    };
    token.instantiate(
        ctx,
        JsGradient {
            inner: Rc::downgrade(&host.inner),
            gradient,
            charged: GRADIENT_NEW,
        },
    )
}

fn add_color_stop(
    ctx: &Ctx<'_>,
    instance: &InstanceHandle<JsGradient>,
    args: &[Value<'_>],
) -> js::Result<()> {
    let offset = args.first().and_then(Value::as_number).ok_or_else(|| {
        raise(
            ctx,
            &CanvasError::argument("addColorStop", "expected a number"),
        )
    })?;
    let Some(color_arg) = args.get(1).filter(|v| v.is_string()) else {
        return Err(raise(
            ctx,
            &CanvasError::argument("addColorStop", "expected a color"),
        ));
    };
    let host = host_from_ctx(ctx)?;
    let budget = &host.inner().canvas_budget;
    budget
        .reserve(STOP_STEP)
        .map_err(|error| raise(ctx, &error))?;
    let outcome = with_js_str(ctx, color_arg, |color| {
        instance.borrow_mut(ctx, |state, _| {
            let res = state.gradient.add_color_stop(offset, color);
            if res.is_ok() {
                state.charged = state.charged.saturating_add(STOP_STEP);
            }
            Ok(res)
        })
    });
    match outcome {
        Ok(Some(Ok(Ok(())))) => Ok(()),
        Ok(Some(Ok(Err(error)))) => {
            budget.refund(STOP_STEP);
            Err(raise(ctx, &error))
        }
        Ok(Some(Err(error))) => {
            budget.refund(STOP_STEP);
            Err(error)
        }
        Ok(None) => {
            budget.refund(STOP_STEP);
            Err(raise(
                ctx,
                &CanvasError::argument("addColorStop", "expected a color"),
            ))
        }
        Err(error) => {
            budget.refund(STOP_STEP);
            Err(error)
        }
    }
}

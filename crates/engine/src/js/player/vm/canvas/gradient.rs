use super::{
    CanvasError, Class, Ctx, GRADIENT_NEW, Gradient, Inner, JsLifetime, Rc, RefCell, Rest,
    STOP_STEP, Trace, Value, Weak, host_from_ctx, js_string, raise,
};

struct GradientState {
    gradient: Gradient,
    charged: usize,
}

pub(super) fn cloned_gradient(value: &Value<'_>) -> Option<Gradient> {
    let class = value.as_object()?.into_class::<JsGradient>().ok()?;
    let borrowed = class.try_borrow().ok()?;
    Some(borrowed.state.borrow().gradient.clone())
}

pub(super) fn spawn_gradient<'js>(
    ctx: &Ctx<'js>,
    gradient: Gradient,
) -> rquickjs::Result<Class<'js, JsGradient>> {
    let host = host_from_ctx(ctx)?;
    let budget = &host.inner().canvas_budget;
    budget
        .reserve(GRADIENT_NEW)
        .map_err(|error| raise(ctx, &error))?;
    match Class::instance(
        ctx.clone(),
        JsGradient {
            inner: Rc::downgrade(&host.inner),
            state: RefCell::new(GradientState {
                gradient,
                charged: GRADIENT_NEW,
            }),
        },
    ) {
        Ok(class) => Ok(class),
        Err(error) => {
            budget.refund(GRADIENT_NEW);
            Err(error)
        }
    }
}

#[derive(Trace, JsLifetime)]
#[rquickjs::class(rename = "CanvasGradient")]
pub(super) struct JsGradient {
    #[qjs(skip_trace)]
    inner: Weak<Inner>,
    #[qjs(skip_trace)]
    state: RefCell<GradientState>,
}

impl Drop for JsGradient {
    fn drop(&mut self) {
        let charged = self.state.get_mut().charged;
        if charged != 0
            && let Some(inner) = self.inner.upgrade()
        {
            inner.canvas_budget.refund(charged);
        }
    }
}

#[rquickjs::methods(rename_all = "camelCase")]
impl JsGradient {
    fn add_color_stop<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let offset = args.0.first().and_then(Value::as_number).ok_or_else(|| {
            raise(
                &ctx,
                &CanvasError::argument("addColorStop", "expected a number"),
            )
        })?;
        let color = args.0.get(1).and_then(js_string).ok_or_else(|| {
            raise(
                &ctx,
                &CanvasError::argument("addColorStop", "expected a color"),
            )
        })?;
        let host = host_from_ctx(&ctx)?;
        let budget = &host.inner().canvas_budget;
        budget
            .reserve(STOP_STEP)
            .map_err(|error| raise(&ctx, &error))?;
        let result = {
            let mut state = self.state.borrow_mut();
            let result = state.gradient.add_color_stop(offset, &color);
            if result.is_ok() {
                state.charged = state.charged.saturating_add(STOP_STEP);
            }
            result
        };
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                budget.refund(STOP_STEP);
                Err(raise(&ctx, &error))
            }
        }
    }
}

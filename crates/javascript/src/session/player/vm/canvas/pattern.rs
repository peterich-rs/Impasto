use super::draw_context::matrix_of;
use super::{
    CanvasError, ClassBuilder, ClassToken, Ctx, Inner, InstanceHandle, PATTERN_NEW, Pattern, Rc,
    Value, Weak, host_from_ctx, js, numbers, raise,
};

pub(super) struct JsPattern {
    inner: Weak<Inner>,
    pattern: Pattern,
    charged: usize,
}

impl Drop for JsPattern {
    fn drop(&mut self) {
        if self.charged != 0
            && let Some(inner) = self.inner.upgrade()
        {
            inner.canvas_budget.refund(self.charged);
        }
    }
}

pub(super) fn install(ctx: &Ctx<'_>) -> js::Result<()> {
    ClassBuilder::<JsPattern>::new("CanvasPattern")
        .method("setTransform", |ctx, instance, args| {
            set_transform(ctx, &instance, args)?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .build(ctx)?;
    Ok(())
}

pub(super) fn cloned_pattern(ctx: &Ctx<'_>, value: &Value<'_>) -> Option<Pattern> {
    let token = ClassToken::<JsPattern>::of(ctx).ok()?;
    token
        .borrow(ctx, value, |state, _| Ok(state.pattern.clone()))
        .ok()
}

pub(super) fn spawn_pattern<'js>(ctx: &Ctx<'js>, pattern: Pattern) -> js::Result<Value<'js>> {
    let host = host_from_ctx(ctx)?;
    let budget = &host.inner().canvas_budget;
    budget
        .reserve(PATTERN_NEW)
        .map_err(|error| raise(ctx, &error))?;
    let token = match ClassToken::<JsPattern>::of(ctx) {
        Ok(token) => token,
        Err(error) => {
            budget.refund(PATTERN_NEW);
            return Err(error);
        }
    };
    token.instantiate(
        ctx,
        JsPattern {
            inner: Rc::downgrade(&host.inner),
            pattern,
            charged: PATTERN_NEW,
        },
    )
}

fn set_transform(
    ctx: &Ctx<'_>,
    instance: &InstanceHandle<JsPattern>,
    args: &[Value<'_>],
) -> js::Result<()> {
    let coeffs = match args.first() {
        None => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        Some(value) if value.is_undefined() || value.is_null() => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        Some(value) if value.is_object() => matrix_of(value).ok_or_else(|| {
            raise(
                ctx,
                &CanvasError::argument("setTransform", "expected a matrix"),
            )
        })?,
        Some(_) => numbers::<6>(args, "setTransform").map_err(|error| raise(ctx, &error))?,
    };
    instance
        .borrow_mut(ctx, |state, _| Ok(state.pattern.set_transform(coeffs)))?
        .map_err(|error| raise(ctx, &error))
}

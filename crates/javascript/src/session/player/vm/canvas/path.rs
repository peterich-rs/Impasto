use super::draw_context::{matrix_of, radii_of};
use super::{
    CanvasError, ClassBuilder, ClassToken, Ctx, Inner, InstanceHandle, IntoJs, Object, PATH_NEW,
    PATH_STEP, Path2D, Rc, Value, Weak, host_from_ctx, js, numbers, optional_bool, raise,
    with_js_str,
};

pub(super) struct JsPath {
    inner: Weak<Inner>,
    path: Path2D,
    charged: usize,
}

impl Drop for JsPath {
    fn drop(&mut self) {
        if self.charged != 0
            && let Some(inner) = self.inner.upgrade()
        {
            inner.canvas_budget.refund(self.charged);
        }
    }
}

pub(super) fn is_path(ctx: &Ctx<'_>, value: &Value<'_>) -> bool {
    ClassToken::<JsPath>::of(ctx).is_ok_and(|token| token.is_instance(ctx, value))
}

pub(super) fn cloned_path(ctx: &Ctx<'_>, value: &Value<'_>) -> Option<Path2D> {
    let token = ClassToken::<JsPath>::of(ctx).ok()?;
    token
        .borrow(ctx, value, |state, _| Ok(state.path.clone()))
        .ok()
}

pub(super) fn install<'js>(ctx: &Ctx<'js>) -> js::Result<Value<'js>> {
    let (_, ctor) = ClassBuilder::<JsPath>::new("Path2D")
        .method("addPath", |ctx, instance, args| {
            let Some(path) = args.first().and_then(|v| cloned_path(ctx, v)) else {
                return Err(raise(
                    ctx,
                    &CanvasError::argument("addPath", "expected a path"),
                ));
            };
            let matrix = match args.get(1) {
                None => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                Some(value) if value.is_undefined() || value.is_null() => {
                    [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
                }
                Some(value) => matrix_of(value).ok_or_else(|| {
                    raise(ctx, &CanvasError::argument("addPath", "expected a matrix"))
                })?,
            };
            change(ctx, &instance, |target| target.add_matrix(&path, matrix))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("closePath", |ctx, instance, _| {
            change(ctx, &instance, Path2D::close)?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("moveTo", |ctx, instance, args| {
            let nums = numbers::<2>(args, "moveTo").map_err(|error| raise(ctx, &error))?;
            change(ctx, &instance, |path| path.move_to(nums[0], nums[1]))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("lineTo", |ctx, instance, args| {
            let nums = numbers::<2>(args, "lineTo").map_err(|error| raise(ctx, &error))?;
            change(ctx, &instance, |path| path.line_to(nums[0], nums[1]))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("quadraticCurveTo", |ctx, instance, args| {
            let nums =
                numbers::<4>(args, "quadraticCurveTo").map_err(|error| raise(ctx, &error))?;
            change(ctx, &instance, |path| {
                path.quad_to(nums[0], nums[1], nums[2], nums[3])
            })?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("bezierCurveTo", |ctx, instance, args| {
            let nums = numbers::<6>(args, "bezierCurveTo").map_err(|error| raise(ctx, &error))?;
            change(ctx, &instance, |path| {
                path.cubic_to(nums[0], nums[1], nums[2], nums[3], nums[4], nums[5])
            })?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("rect", |ctx, instance, args| {
            let nums = numbers::<4>(args, "rect").map_err(|error| raise(ctx, &error))?;
            change(ctx, &instance, |path| {
                path.rect(nums[0], nums[1], nums[2], nums[3])
            })?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("roundRect", |ctx, instance, args| {
            let nums = numbers::<4>(args, "roundRect").map_err(|error| raise(ctx, &error))?;
            let radii = radii_of(ctx, args.get(4))?;
            change(ctx, &instance, |path| {
                path.round_rect(nums[0], nums[1], nums[2], nums[3], &radii)
            })?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("arc", |ctx, instance, args| {
            let nums = numbers::<5>(args, "arc").map_err(|error| raise(ctx, &error))?;
            let ccw = optional_bool(args.get(5), "arc").map_err(|error| raise(ctx, &error))?;
            change(ctx, &instance, |path| {
                path.arc(nums[0], nums[1], nums[2], nums[3], nums[4], ccw)
            })?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("arcTo", |ctx, instance, args| {
            let nums = numbers::<5>(args, "arcTo").map_err(|error| raise(ctx, &error))?;
            change(ctx, &instance, |path| {
                path.arc_to(nums[0], nums[1], nums[2], nums[3], nums[4])
            })?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("ellipse", |ctx, instance, args| {
            let nums = numbers::<7>(args, "ellipse").map_err(|error| raise(ctx, &error))?;
            let ccw = optional_bool(args.get(7), "ellipse").map_err(|error| raise(ctx, &error))?;
            change(ctx, &instance, |path| {
                path.ellipse(
                    nums[0], nums[1], nums[2], nums[3], nums[4], nums[5], nums[6], ccw,
                )
            })?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .getter("totalLength", |ctx, instance| {
            instance
                .borrow(ctx, |state, _| Ok(state.path.total_length()))?
                .into_js(ctx)
        })
        .method("pointAt", |ctx, instance, args| {
            let dist = numbers::<1>(args, "pointAt").map_err(|error| raise(ctx, &error))?[0];
            let pt = instance.borrow(ctx, |state, _| Ok(state.path.point_at(dist)))?;
            let Some([x, y, tx, ty]) = pt else {
                return Ok(Value::new_null(ctx.clone()));
            };
            let object = Object::new(ctx.clone())?;
            object.set("x", x)?;
            object.set("y", y)?;
            object.set("tx", tx)?;
            object.set("ty", ty)?;
            Ok(object.into_value())
        })
        .method("trim", |ctx, instance, args| {
            let nums = numbers::<2>(args, "trim").map_err(|error| raise(ctx, &error))?;
            let trimmed = instance
                .borrow(ctx, |state, _| Ok(state.path.trim(nums[0], nums[1])))?
                .map_err(|error| raise(ctx, &error))?;
            spawn_path(ctx, trimmed)
        })
        .build_with_constructor(ctx, |ctx, args| construct(ctx, args.first()))?;
    Ok(ctor)
}

fn spawn_path<'js>(ctx: &Ctx<'js>, path: Path2D) -> js::Result<Value<'js>> {
    let host = host_from_ctx(ctx)?;
    let budget = &host.inner().canvas_budget;
    budget
        .reserve(PATH_NEW)
        .map_err(|error| raise(ctx, &error))?;
    let token = match ClassToken::<JsPath>::of(ctx) {
        Ok(token) => token,
        Err(error) => {
            budget.refund(PATH_NEW);
            return Err(error);
        }
    };
    token.instantiate(
        ctx,
        JsPath {
            inner: Rc::downgrade(&host.inner),
            path,
            charged: PATH_NEW,
        },
    )
}

fn construct(ctx: &Ctx<'_>, source: Option<&Value<'_>>) -> js::Result<JsPath> {
    let host = host_from_ctx(ctx)?;
    let budget = &host.inner().canvas_budget;
    budget
        .reserve(PATH_NEW)
        .map_err(|error| raise(ctx, &error))?;
    let path = match build_path(ctx, source) {
        Ok(path) => path,
        Err(error) => {
            budget.refund(PATH_NEW);
            return Err(raise(ctx, &error));
        }
    };
    Ok(JsPath {
        inner: Rc::downgrade(&host.inner),
        path,
        charged: PATH_NEW,
    })
}

fn change(
    ctx: &Ctx<'_>,
    instance: &InstanceHandle<JsPath>,
    body: impl FnOnce(&mut Path2D) -> Result<(), CanvasError>,
) -> js::Result<()> {
    let host = host_from_ctx(ctx)?;
    let budget = &host.inner().canvas_budget;
    budget
        .reserve(PATH_STEP)
        .map_err(|error| raise(ctx, &error))?;
    let outcome = instance.borrow_mut(ctx, |state, _| {
        let result = body(&mut state.path);
        if result.is_ok() {
            state.charged = state.charged.saturating_add(PATH_STEP);
        }
        Ok(result)
    });
    match outcome {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => {
            budget.refund(PATH_STEP);
            Err(raise(ctx, &error))
        }
        Err(error) => {
            budget.refund(PATH_STEP);
            Err(error)
        }
    }
}

fn build_path(ctx: &Ctx<'_>, source: Option<&Value<'_>>) -> Result<Path2D, CanvasError> {
    match source {
        None => Ok(Path2D::new()),
        Some(value) if value.is_undefined() => Ok(Path2D::new()),
        Some(value) if value.is_string() => Ok(with_js_str(ctx, value, Path2D::from_svg)
            .ok()
            .flatten()
            .unwrap_or_else(Path2D::new)),
        Some(value) if is_path(ctx, value) => cloned_path(ctx, value)
            .ok_or_else(|| CanvasError::argument("Path2D", "expected a path")),
        Some(_) => Err(CanvasError::argument(
            "Path2D",
            "expected a path or an SVG string",
        )),
    }
}

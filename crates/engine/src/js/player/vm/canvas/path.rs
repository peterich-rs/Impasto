use super::draw_context::{matrix_of, radii_of};
use super::{
    CanvasError, Ctx, Inner, JsLifetime, Opt, PATH_NEW, PATH_STEP, Path2D, Rc, RefCell, Rest,
    Trace, Value, Weak, host_from_ctx, js_string, numbers, optional_bool, raise,
};

struct PathState {
    path: Path2D,
    charged: usize,
}

pub(super) fn is_path(value: &Value<'_>) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.instance_of::<JsPath>())
}

pub(super) fn cloned_path(value: &Value<'_>) -> Option<Path2D> {
    let class = value.as_object()?.into_class::<JsPath>().ok()?;
    let borrowed = class.try_borrow().ok()?;
    Some(borrowed.state.borrow().path.clone())
}

#[derive(Trace, JsLifetime)]
#[rquickjs::class(rename = "Path2D")]
pub(super) struct JsPath {
    #[qjs(skip_trace)]
    inner: Weak<Inner>,
    #[qjs(skip_trace)]
    state: RefCell<PathState>,
}

impl Drop for JsPath {
    fn drop(&mut self) {
        let charged = self.state.get_mut().charged;
        if charged != 0
            && let Some(inner) = self.inner.upgrade()
        {
            inner.canvas_budget.refund(charged);
        }
    }
}

impl JsPath {
    fn change(
        &self,
        ctx: &Ctx<'_>,
        body: impl FnOnce(&mut Path2D) -> Result<(), CanvasError>,
    ) -> rquickjs::Result<()> {
        let host = host_from_ctx(ctx)?;
        let budget = &host.inner().canvas_budget;
        budget
            .reserve(PATH_STEP)
            .map_err(|error| raise(ctx, &error))?;
        let result = {
            let mut state = self.state.borrow_mut();
            let result = body(&mut state.path);
            if result.is_ok() {
                state.charged = state.charged.saturating_add(PATH_STEP);
            }
            result
        };
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                budget.refund(PATH_STEP);
                Err(raise(ctx, &error))
            }
        }
    }
}

#[rquickjs::methods(rename_all = "camelCase")]
impl JsPath {
    #[qjs(constructor)]
    fn new(ctx: Ctx<'_>, source: Opt<Value<'_>>) -> rquickjs::Result<Self> {
        let host = host_from_ctx(&ctx)?;
        let budget = &host.inner().canvas_budget;
        budget
            .reserve(PATH_NEW)
            .map_err(|error| raise(&ctx, &error))?;
        let path = match build_path(&source.0) {
            Ok(path) => path,
            Err(error) => {
                budget.refund(PATH_NEW);
                return Err(raise(&ctx, &error));
            }
        };
        Ok(Self {
            inner: Rc::downgrade(&host.inner),
            state: RefCell::new(PathState {
                path,
                charged: PATH_NEW,
            }),
        })
    }

    fn add_path<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let Some(path) = args.0.first().and_then(cloned_path) else {
            return Err(raise(
                &ctx,
                &CanvasError::argument("addPath", "expected a path"),
            ));
        };
        let matrix = match args.0.get(1) {
            None => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            Some(value) if value.is_undefined() || value.is_null() => {
                [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
            }
            Some(value) => matrix_of(value).ok_or_else(|| {
                raise(&ctx, &CanvasError::argument("addPath", "expected a matrix"))
            })?,
        };
        self.change(&ctx, |target| target.add_matrix(&path, matrix))
    }

    fn close_path(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
        self.change(&ctx, Path2D::close)
    }

    fn move_to<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<2>(&args.0, "moveTo").map_err(|error| raise(&ctx, &error))?;
        self.change(&ctx, |path| path.move_to(nums[0], nums[1]))
    }

    fn line_to<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<2>(&args.0, "lineTo").map_err(|error| raise(&ctx, &error))?;
        self.change(&ctx, |path| path.line_to(nums[0], nums[1]))
    }

    fn quadratic_curve_to<'js>(
        &self,
        ctx: Ctx<'js>,
        args: Rest<Value<'js>>,
    ) -> rquickjs::Result<()> {
        let nums =
            numbers::<4>(&args.0, "quadraticCurveTo").map_err(|error| raise(&ctx, &error))?;
        self.change(&ctx, |path| {
            path.quad_to(nums[0], nums[1], nums[2], nums[3])
        })
    }

    fn bezier_curve_to<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<6>(&args.0, "bezierCurveTo").map_err(|error| raise(&ctx, &error))?;
        self.change(&ctx, |path| {
            path.cubic_to(nums[0], nums[1], nums[2], nums[3], nums[4], nums[5])
        })
    }

    fn rect<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<4>(&args.0, "rect").map_err(|error| raise(&ctx, &error))?;
        self.change(&ctx, |path| path.rect(nums[0], nums[1], nums[2], nums[3]))
    }

    fn round_rect<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<4>(&args.0, "roundRect").map_err(|error| raise(&ctx, &error))?;
        let radii = radii_of(&ctx, args.0.get(4))?;
        self.change(&ctx, |path| {
            path.round_rect(nums[0], nums[1], nums[2], nums[3], &radii)
        })
    }

    fn arc<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<5>(&args.0, "arc").map_err(|error| raise(&ctx, &error))?;
        let ccw = optional_bool(args.0.get(5), "arc").map_err(|error| raise(&ctx, &error))?;
        self.change(&ctx, |path| {
            path.arc(nums[0], nums[1], nums[2], nums[3], nums[4], ccw)
        })
    }

    fn arc_to<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<5>(&args.0, "arcTo").map_err(|error| raise(&ctx, &error))?;
        self.change(&ctx, |path| {
            path.arc_to(nums[0], nums[1], nums[2], nums[3], nums[4])
        })
    }

    fn ellipse<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<7>(&args.0, "ellipse").map_err(|error| raise(&ctx, &error))?;
        let ccw = optional_bool(args.0.get(7), "ellipse").map_err(|error| raise(&ctx, &error))?;
        self.change(&ctx, |path| {
            path.ellipse(
                nums[0], nums[1], nums[2], nums[3], nums[4], nums[5], nums[6], ccw,
            )
        })
    }
}

fn build_path(source: &Option<Value<'_>>) -> Result<Path2D, CanvasError> {
    match source {
        None => Ok(Path2D::new()),
        Some(value) if value.is_undefined() => Ok(Path2D::new()),
        Some(value) if value.is_string() => {
            Ok(Path2D::from_svg(&js_string(value).unwrap_or_default()))
        }
        Some(value) if is_path(value) => {
            cloned_path(value).ok_or_else(|| CanvasError::argument("Path2D", "expected a path"))
        }
        Some(_) => Err(CanvasError::argument(
            "Path2D",
            "expected a path or an SVG string",
        )),
    }
}

use super::offscreen::cloned_offscreen_id;
use super::{
    ActiveDraw, Array, CanvasComposite, CanvasError, ClassBuilder, Ctx, FromJs, GcRoot, Gradient,
    Inner, IntoJs, LineCap, LineJoin, Object, PaintLabel, Pattern, PatternRepeat, Rc, Recorder,
    TextAlign, TextBaseline, TextDirection, TypedArray, Value, Weak, cloned_gradient, cloned_path,
    cloned_pattern, closed_error, host_from_ctx, is_path, js, numbers, optional_bool, raise,
    rule_at, spawn_gradient, spawn_pattern, with_js_str,
};

enum DrawTarget {
    Session { epoch: u64 },
    Offscreen(Rc<std::cell::RefCell<Option<ActiveDraw>>>),
}

pub(super) struct DrawContext {
    inner: Weak<Inner>,
    target: DrawTarget,
    scratch_f64: std::cell::Cell<Vec<f64>>,
}

pub(super) fn install(ctx: &Ctx<'_>) -> js::Result<()> {
    ClassBuilder::<DrawContext>::new("CanvasRenderingContext2D")
        .getter("canvas", |ctx, inst| {
            inst.borrow(ctx, |d, _| d.get_canvas(ctx).map(Object::into_value))
        })
        .accessor(
            "fillStyle",
            |ctx, inst| inst.borrow(ctx, |d, _| d.paint_label(ctx, false)?.restore(ctx)),
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.assign_style(ctx, v, false)),
        )
        .accessor(
            "strokeStyle",
            |ctx, inst| inst.borrow(ctx, |d, _| d.paint_label(ctx, true)?.restore(ctx)),
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.assign_style(ctx, v, true)),
        )
        .accessor(
            "lineWidth",
            |ctx, inst| {
                inst.borrow(ctx, |d, _| d.view(ctx, |a| a.recorder.line_width()))?
                    .into_js(ctx)
            },
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.set_line_width(ctx, v)),
        )
        .accessor(
            "lineCap",
            |ctx, inst| {
                inst.borrow(ctx, |d, _| {
                    d.view(ctx, |a| cap_name(a.recorder.author().cap))
                })?
                .into_js(ctx)
            },
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.set_line_cap(ctx, v)),
        )
        .accessor(
            "lineJoin",
            |ctx, inst| {
                inst.borrow(ctx, |d, _| {
                    d.view(ctx, |a| join_name(a.recorder.author().join))
                })?
                .into_js(ctx)
            },
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.set_line_join(ctx, v)),
        )
        .accessor(
            "miterLimit",
            |ctx, inst| {
                inst.borrow(ctx, |d, _| d.view(ctx, |a| a.recorder.author().miter_limit))?
                    .into_js(ctx)
            },
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.set_miter_limit(ctx, v)),
        )
        .accessor(
            "globalAlpha",
            |ctx, inst| {
                inst.borrow(ctx, |d, _| d.view(ctx, |a| a.recorder.global_alpha()))?
                    .into_js(ctx)
            },
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.set_global_alpha(ctx, v)),
        )
        .accessor(
            "globalCompositeOperation",
            |ctx, inst| {
                inst.borrow(ctx, |d, _| {
                    d.view(ctx, |a| composite_name(a.recorder.author().composite))
                })?
                .into_js(ctx)
            },
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.set_composite(ctx, v)),
        )
        .accessor(
            "lineDashOffset",
            |ctx, inst| {
                inst.borrow(ctx, |d, _| d.view(ctx, |a| a.recorder.author().dash_offset))?
                    .into_js(ctx)
            },
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.set_line_dash_offset(ctx, v)),
        )
        .accessor(
            "font",
            |ctx, inst| {
                inst.borrow(ctx, |d, _| d.view(ctx, |a| a.labels.font.clone()))?
                    .restore(ctx)
            },
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.set_font(ctx, v)),
        )
        .accessor(
            "textAlign",
            |ctx, inst| {
                inst.borrow(ctx, |d, _| {
                    d.view(ctx, |a| align_name(a.recorder.author().align))
                })?
                .into_js(ctx)
            },
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.set_text_align(ctx, v)),
        )
        .accessor(
            "textBaseline",
            |ctx, inst| {
                inst.borrow(ctx, |d, _| {
                    d.view(ctx, |a| baseline_name(a.recorder.author().baseline))
                })?
                .into_js(ctx)
            },
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.set_text_baseline(ctx, v)),
        )
        .accessor(
            "direction",
            |ctx, inst| {
                inst.borrow(ctx, |d, _| {
                    d.view(ctx, |a| direction_name(a.recorder.author().direction))
                })?
                .into_js(ctx)
            },
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.set_direction(ctx, v)),
        )
        .accessor(
            "imageSmoothingEnabled",
            |ctx, inst| {
                inst.borrow(ctx, |d, _| d.view(ctx, |a| a.recorder.author().smoothing))?
                    .into_js(ctx)
            },
            |ctx, inst, v| inst.borrow(ctx, |d, _| d.set_smoothing(ctx, v)),
        )
        .method("save", |ctx, inst, _| {
            inst.borrow(ctx, |d, _| d.save(ctx))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("restore", |ctx, inst, _| {
            inst.borrow(ctx, |d, _| d.restore(ctx))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("beginPath", |ctx, inst, _| {
            inst.borrow(ctx, |d, _| d.begin_path(ctx))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("closePath", |ctx, inst, _| {
            inst.borrow(ctx, |d, _| d.close_path(ctx))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("moveTo", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.move_to(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("lineTo", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.line_to(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("polyline", |ctx, inst, args| {
            let arg = args
                .first()
                .cloned()
                .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
            let points = TypedArray::<f64>::from_js(ctx, arg)?;
            inst.borrow(ctx, |d, _| d.polyline(ctx, points))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("lineSegments", |ctx, inst, args| {
            let arg = args
                .first()
                .cloned()
                .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
            let points = TypedArray::<f64>::from_js(ctx, arg)?;
            inst.borrow(ctx, |d, _| d.line_segments(ctx, points))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("fillRects", |ctx, inst, args| {
            let arg = args
                .first()
                .cloned()
                .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
            let rects = TypedArray::<f64>::from_js(ctx, arg)?;
            inst.borrow(ctx, |d, _| d.fill_rects(ctx, rects))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("quadraticCurveTo", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.quadratic_curve_to(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("bezierCurveTo", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.bezier_curve_to(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("arcTo", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.arc_to(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("rect", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.rect(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("roundRect", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.round_rect(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("arc", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.arc(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("ellipse", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.ellipse(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("translate", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.translate(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("rotate", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.rotate(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("scale", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.scale(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("transform", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.transform(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("setTransform", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.set_transform(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("resetTransform", |ctx, inst, _| {
            inst.borrow(ctx, |d, _| d.reset_transform(ctx))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("getTransform", |ctx, inst, _| {
            inst.borrow(ctx, |d, _| d.get_transform(ctx).map(Object::into_value))
        })
        .method("setLineDash", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.set_line_dash(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("getLineDash", |ctx, inst, _| {
            inst.borrow(ctx, |d, _| d.get_line_dash(ctx).map(Array::into_value))
        })
        .method("fill", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.fill(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("stroke", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.stroke(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("clip", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.clip(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("fillRect", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.fill_rect(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("strokeRect", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.stroke_rect(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("clearRect", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.clear_rect(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("fillText", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.fill_text(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("strokeText", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.stroke_text(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("measureText", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| {
                d.measure_text(ctx, args).map(Object::into_value)
            })
        })
        .method("drawImage", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.draw_image(ctx, args))?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("createLinearGradient", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.create_linear_gradient(ctx, args))
        })
        .method("createRadialGradient", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.create_radial_gradient(ctx, args))
        })
        .method("createConicGradient", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.create_conic_gradient(ctx, args))
        })
        .method("createPattern", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.create_pattern(ctx, args))
        })
        .method("isPointInPath", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.is_point_in_path(ctx, args))?
                .into_js(ctx)
        })
        .method("isPointInStroke", |ctx, inst, args| {
            inst.borrow(ctx, |d, _| d.is_point_in_stroke(ctx, args))?
                .into_js(ctx)
        })
        .build(ctx)?;
    Ok(())
}

impl DrawContext {
    pub(super) fn new(inner: &Rc<Inner>, epoch: u64) -> Self {
        Self {
            inner: Rc::downgrade(inner),
            target: DrawTarget::Session { epoch },
            scratch_f64: std::cell::Cell::new(Vec::new()),
        }
    }

    pub(super) fn offscreen(
        inner: &Rc<Inner>,
        active: Rc<std::cell::RefCell<Option<ActiveDraw>>>,
    ) -> Self {
        Self {
            inner: Rc::downgrade(inner),
            target: DrawTarget::Offscreen(active),
            scratch_f64: std::cell::Cell::new(Vec::new()),
        }
    }

    fn edit<T>(
        &self,
        ctx: &Ctx<'_>,
        body: impl FnOnce(&mut ActiveDraw) -> Result<T, CanvasError>,
    ) -> js::Result<T> {
        let inner = self
            .inner
            .upgrade()
            .ok_or_else(|| raise(ctx, &closed_error()))?;
        let outcome = match &self.target {
            DrawTarget::Session { epoch } => {
                let mut session = inner.canvas.borrow_mut();
                match session.active.as_mut() {
                    Some(active) if active.epoch == *epoch => body(active),
                    _ => Err(closed_error()),
                }
            }
            DrawTarget::Offscreen(slot) => {
                let mut slot = slot.borrow_mut();
                match slot.as_mut() {
                    Some(active) => body(active),
                    None => Err(closed_error()),
                }
            }
        };
        outcome.map_err(|error| raise(ctx, &error))
    }

    fn batch<'js>(
        &self,
        ctx: &Ctx<'js>,
        array: &TypedArray<'js, f64>,
        api: &'static str,
        edit: impl FnOnce(&mut Recorder, &[f64]) -> Result<(), CanvasError>,
    ) -> js::Result<()> {
        self.view(ctx, |_| ())?;
        let mut scratch = self.scratch_f64.take();
        if let Err(error) =
            javascript::runtime::extension::copy_f64_typed_array_into(ctx, array, &mut scratch)
        {
            self.scratch_f64.set(scratch);
            if error.is_exception() {
                let exception = ctx.catch();
                if javascript::runtime::extension::is_uncatchable_error(&exception) {
                    return Err(ctx.throw(exception));
                }
            }
            return Err(raise(
                ctx,
                &CanvasError::argument(api, "detached coordinate buffer"),
            ));
        }
        let result = self.edit(ctx, |active| edit(&mut active.recorder, &scratch));
        self.scratch_f64.set(scratch);
        result
    }

    fn view<T>(&self, ctx: &Ctx<'_>, body: impl FnOnce(&ActiveDraw) -> T) -> js::Result<T> {
        self.edit(ctx, |active| Ok(body(active)))
    }

    fn paint_label(&self, ctx: &Ctx<'_>, stroke: bool) -> js::Result<PaintLabel> {
        self.view(ctx, |active| {
            if stroke {
                active.labels.stroke.clone()
            } else {
                active.labels.fill.clone()
            }
        })
    }

    fn assign_style<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>, stroke: bool) -> js::Result<()> {
        let old = if value.is_string() {
            let changed = with_js_str(ctx, &value, |text| {
                self.edit(ctx, |active| {
                    let changed = if stroke {
                        let before = active.recorder.stroke_color();
                        active.recorder.set_stroke_style(text);
                        before != active.recorder.stroke_color()
                    } else {
                        let before = active.recorder.fill_color();
                        active.recorder.set_fill_style(text);
                        before != active.recorder.fill_color()
                    };
                    Ok(changed)
                })
            })?
            .transpose()?
            .unwrap_or(false);
            if changed {
                let authored = PaintLabel::Authored(GcRoot::new(ctx, value)?);
                self.edit(ctx, |active| {
                    let label = if stroke {
                        &mut active.labels.stroke
                    } else {
                        &mut active.labels.fill
                    };
                    Ok(Some(std::mem::replace(label, authored)))
                })?
            } else {
                None
            }
        } else if let Some(gradient) = cloned_gradient(ctx, &value) {
            let authored = PaintLabel::Authored(GcRoot::new(ctx, value)?);
            self.edit(ctx, |active| {
                let label = if stroke {
                    active.recorder.set_stroke_gradient(&gradient);
                    &mut active.labels.stroke
                } else {
                    active.recorder.set_fill_gradient(&gradient);
                    &mut active.labels.fill
                };
                Ok(Some(std::mem::replace(label, authored)))
            })?
        } else if let Some(pattern) = cloned_pattern(ctx, &value) {
            let authored = PaintLabel::Authored(GcRoot::new(ctx, value)?);
            self.edit(ctx, |active| {
                let label = if stroke {
                    active.recorder.set_stroke_pattern(&pattern);
                    &mut active.labels.stroke
                } else {
                    active.recorder.set_fill_pattern(&pattern);
                    &mut active.labels.fill
                };
                Ok(Some(std::mem::replace(label, authored)))
            })?
        } else {
            None
        };
        drop(old);
        Ok(())
    }
}

impl DrawContext {
    fn get_canvas<'js>(&self, ctx: &Ctx<'js>) -> js::Result<Object<'js>> {
        let size = self.view(ctx, |active| active.recorder.size())?;
        let object = Object::new(ctx.clone())?;
        object.set("width", size.width)?;
        object.set("height", size.height)?;
        Ok(object)
    }

    fn set_line_width<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<()> {
        let Some(width) = value.as_number() else {
            return Ok(());
        };
        self.edit(ctx, |active| {
            active.recorder.set_line_width(width);
            Ok(())
        })
    }

    fn set_line_cap<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<()> {
        let Some(cap) = with_js_str(ctx, &value, parse_cap)?.flatten() else {
            return Ok(());
        };
        self.edit(ctx, |active| {
            active.recorder.set_line_cap(cap);
            Ok(())
        })
    }

    fn set_line_join<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<()> {
        let Some(join) = with_js_str(ctx, &value, parse_join)?.flatten() else {
            return Ok(());
        };
        self.edit(ctx, |active| {
            active.recorder.set_line_join(join);
            Ok(())
        })
    }

    fn set_miter_limit<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<()> {
        let Some(limit) = value.as_number() else {
            return Ok(());
        };
        self.edit(ctx, |active| {
            active.recorder.set_miter_limit(limit);
            Ok(())
        })
    }

    fn set_global_alpha<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<()> {
        let Some(alpha) = value.as_number() else {
            return Ok(());
        };
        self.edit(ctx, |active| {
            active.recorder.set_global_alpha(alpha);
            Ok(())
        })
    }

    fn set_composite<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<()> {
        let Some(composite) = with_js_str(ctx, &value, parse_composite)?.flatten() else {
            return Ok(());
        };
        self.edit(ctx, |active| {
            active.recorder.set_composite(composite);
            Ok(())
        })
    }

    fn set_line_dash_offset<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<()> {
        let Some(offset) = value.as_number() else {
            return Ok(());
        };
        self.edit(ctx, |active| {
            active.recorder.set_line_dash_offset(offset);
            Ok(())
        })
    }

    fn set_font<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<()> {
        if !value.is_string() {
            return Ok(());
        }
        let changed = with_js_str(ctx, &value, |text| {
            self.edit(ctx, |active| {
                let before = active.recorder.font().clone();
                active.recorder.set_font(text);
                Ok(active.recorder.font() != &before)
            })
        })?
        .transpose()?
        .unwrap_or(false);
        let old = if changed {
            let authored = PaintLabel::Authored(GcRoot::new(ctx, value)?);
            self.edit(ctx, |active| {
                Ok(Some(std::mem::replace(&mut active.labels.font, authored)))
            })?
        } else {
            None
        };
        drop(old);
        Ok(())
    }

    fn set_text_align<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<()> {
        let Some(align) = with_js_str(ctx, &value, parse_align)?.flatten() else {
            return Ok(());
        };
        self.edit(ctx, |active| {
            active.recorder.set_text_align(align);
            Ok(())
        })
    }

    fn set_text_baseline<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<()> {
        let Some(baseline) = with_js_str(ctx, &value, parse_baseline)?.flatten() else {
            return Ok(());
        };
        self.edit(ctx, |active| {
            active.recorder.set_text_baseline(baseline);
            Ok(())
        })
    }

    fn set_direction<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<()> {
        let Some(direction) = with_js_str(ctx, &value, parse_direction)?.flatten() else {
            return Ok(());
        };
        self.edit(ctx, |active| {
            active.recorder.set_direction(direction);
            Ok(())
        })
    }

    fn set_smoothing<'js>(&self, ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<()> {
        let Some(enabled) = value.as_bool() else {
            return Err(raise(
                ctx,
                &CanvasError::argument("imageSmoothingEnabled", "expected a boolean"),
            ));
        };
        self.edit(ctx, |active| {
            active.recorder.set_image_smoothing(enabled);
            Ok(())
        })
    }

    fn save(&self, ctx: &Ctx<'_>) -> js::Result<()> {
        self.edit(ctx, |active| {
            active.recorder.save()?;
            active.stack.push(active.labels.clone());
            Ok(())
        })
    }

    fn restore(&self, ctx: &Ctx<'_>) -> js::Result<()> {
        self.edit(ctx, |active| {
            if let Some(labels) = active.stack.pop() {
                active.labels = labels;
            }
            active.recorder.restore();
            Ok(())
        })
    }

    fn begin_path(&self, ctx: &Ctx<'_>) -> js::Result<()> {
        self.edit(ctx, |active| {
            active.recorder.begin_path();
            Ok(())
        })
    }

    fn close_path(&self, ctx: &Ctx<'_>) -> js::Result<()> {
        self.edit(ctx, |active| active.recorder.close_path())
    }

    fn move_to<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<2>(args, "moveTo").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| active.recorder.move_to(nums[0], nums[1]))
    }

    fn line_to<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<2>(args, "lineTo").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| active.recorder.line_to(nums[0], nums[1]))
    }

    fn polyline<'js>(&self, ctx: &Ctx<'js>, points: TypedArray<'js, f64>) -> js::Result<()> {
        self.batch(ctx, &points, "polyline", |recorder, values| {
            recorder.polyline(values)
        })
    }

    fn line_segments<'js>(&self, ctx: &Ctx<'js>, points: TypedArray<'js, f64>) -> js::Result<()> {
        self.batch(ctx, &points, "lineSegments", |recorder, values| {
            recorder.line_segments(values)
        })
    }

    fn fill_rects<'js>(&self, ctx: &Ctx<'js>, rects: TypedArray<'js, f64>) -> js::Result<()> {
        self.batch(ctx, &rects, "fillRects", |recorder, values| {
            recorder.fill_rects(values)
        })
    }

    fn quadratic_curve_to<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<4>(args, "quadraticCurveTo").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active.recorder.quad_to(nums[0], nums[1], nums[2], nums[3])
        })
    }

    fn bezier_curve_to<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<6>(args, "bezierCurveTo").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active
                .recorder
                .cubic_to(nums[0], nums[1], nums[2], nums[3], nums[4], nums[5])
        })
    }

    fn arc_to<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<5>(args, "arcTo").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active
                .recorder
                .arc_to(nums[0], nums[1], nums[2], nums[3], nums[4])
        })
    }

    fn rect<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<4>(args, "rect").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active.recorder.rect(nums[0], nums[1], nums[2], nums[3])
        })
    }

    fn round_rect<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<4>(args, "roundRect").map_err(|error| raise(ctx, &error))?;
        let radii = radii_of(ctx, args.get(4))?;
        self.edit(ctx, |active| {
            active
                .recorder
                .round_rect(nums[0], nums[1], nums[2], nums[3], &radii)
        })
    }

    fn arc<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<5>(args, "arc").map_err(|error| raise(ctx, &error))?;
        let ccw = optional_bool(args.get(5), "arc").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active
                .recorder
                .arc(nums[0], nums[1], nums[2], nums[3], nums[4], ccw)
        })
    }

    fn ellipse<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<7>(args, "ellipse").map_err(|error| raise(ctx, &error))?;
        let ccw = optional_bool(args.get(7), "ellipse").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active.recorder.ellipse(
                nums[0], nums[1], nums[2], nums[3], nums[4], nums[5], nums[6], ccw,
            )
        })
    }

    fn translate<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<2>(args, "translate").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active.recorder.translate(nums[0], nums[1]);
            Ok(())
        })
    }

    fn rotate<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<1>(args, "rotate").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active.recorder.rotate(nums[0]);
            Ok(())
        })
    }

    fn scale<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<2>(args, "scale").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active.recorder.scale(nums[0], nums[1]);
            Ok(())
        })
    }

    fn transform<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<6>(args, "transform").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active
                .recorder
                .transform(nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]);
            Ok(())
        })
    }

    fn set_transform<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<6>(args, "setTransform").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active
                .recorder
                .set_transform(nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]);
            Ok(())
        })
    }

    fn reset_transform(&self, ctx: &Ctx<'_>) -> js::Result<()> {
        self.edit(ctx, |active| {
            active.recorder.reset_transform();
            Ok(())
        })
    }

    fn get_transform<'js>(&self, ctx: &Ctx<'js>) -> js::Result<Object<'js>> {
        let coeffs = self.view(ctx, |active| active.recorder.get_transform())?;
        let object = Object::new(ctx.clone())?;
        object.set("a", coeffs[0])?;
        object.set("b", coeffs[1])?;
        object.set("c", coeffs[2])?;
        object.set("d", coeffs[3])?;
        object.set("e", coeffs[4])?;
        object.set("f", coeffs[5])?;
        Ok(object)
    }

    fn set_line_dash<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let Some(array) = args.first().and_then(Value::as_array) else {
            return Err(raise(
                ctx,
                &CanvasError::argument("setLineDash", "expected an array"),
            ));
        };
        let Some(len) = small_array_len(array)?.filter(|len| {
            *len <= engine::canvas::MAX_DASH
                && (len % 2 == 0 || *len <= engine::canvas::MAX_DASH / 2)
        }) else {
            return Err(raise(ctx, &CanvasError::limit("setLineDash")));
        };
        self.view(ctx, |_| ())?;
        let mut segments = [0.0; engine::canvas::MAX_DASH];
        let segments = &mut segments[..len];
        for (index, segment) in segments.iter_mut().enumerate() {
            let item: Value<'_> = array.get(index)?;
            let Some(number) = item.as_number() else {
                return Err(raise(
                    ctx,
                    &CanvasError::argument("setLineDash", "expected a number"),
                ));
            };
            *segment = number;
        }
        self.edit(ctx, |active| active.recorder.set_line_dash(segments))
    }

    fn get_line_dash<'js>(&self, ctx: &Ctx<'js>) -> js::Result<Array<'js>> {
        let segments = self.view(ctx, |active| active.recorder.line_dash().to_vec())?;
        let array = Array::new(ctx.clone())?;
        for (index, value) in segments.iter().copied().enumerate() {
            array.set(index, value)?;
        }
        Ok(array)
    }

    fn fill<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        if args.first().is_some_and(|v| is_path(ctx, v)) {
            let Some(path) = args.first().and_then(|v| cloned_path(ctx, v)) else {
                return Err(raise(
                    ctx,
                    &CanvasError::argument("fill", "expected a path"),
                ));
            };
            let rule = rule_at(ctx, args, 1, "fill")?;
            self.edit(ctx, |active| active.recorder.fill_path(&path, rule))
        } else {
            let rule = rule_at(ctx, args, 0, "fill")?;
            self.edit(ctx, |active| active.recorder.fill(rule))
        }
    }

    fn stroke<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        if args.first().is_some_and(|v| is_path(ctx, v)) {
            let Some(path) = args.first().and_then(|v| cloned_path(ctx, v)) else {
                return Err(raise(
                    ctx,
                    &CanvasError::argument("stroke", "expected a path"),
                ));
            };
            self.edit(ctx, |active| active.recorder.stroke_path(&path))
        } else if args.first().is_some_and(|value| !value.is_undefined()) {
            Err(raise(
                ctx,
                &CanvasError::argument("stroke", "expected a path"),
            ))
        } else {
            self.edit(ctx, |active| active.recorder.stroke())
        }
    }

    fn clip<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        if args.first().is_some_and(|v| is_path(ctx, v)) {
            let Some(path) = args.first().and_then(|v| cloned_path(ctx, v)) else {
                return Err(raise(
                    ctx,
                    &CanvasError::argument("clip", "expected a path"),
                ));
            };
            let rule = rule_at(ctx, args, 1, "clip")?;
            self.edit(ctx, |active| active.recorder.clip_path(&path, rule))
        } else {
            let rule = rule_at(ctx, args, 0, "clip")?;
            self.edit(ctx, |active| active.recorder.clip(rule))
        }
    }

    fn fill_rect<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<4>(args, "fillRect").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active
                .recorder
                .fill_rect(nums[0], nums[1], nums[2], nums[3])
        })
    }

    fn stroke_rect<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<4>(args, "strokeRect").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active
                .recorder
                .stroke_rect(nums[0], nums[1], nums[2], nums[3])
        })
    }

    fn clear_rect<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let nums = numbers::<4>(args, "clearRect").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |active| {
            active
                .recorder
                .clear_rect(nums[0], nums[1], nums[2], nums[3])
        })
    }

    fn fill_text<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        self.record_text(ctx, args, "fillText", false)
    }

    fn stroke_text<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        self.record_text(ctx, args, "strokeText", true)
    }

    fn record_text<'js>(
        &self,
        ctx: &Ctx<'js>,
        args: &[Value<'js>],
        api: &'static str,
        stroke: bool,
    ) -> js::Result<()> {
        let Some(first) = args.first().filter(|v| v.is_string()) else {
            return Err(raise(ctx, &CanvasError::argument(api, "expected a string")));
        };
        let nums = numbers::<2>(&args[1..], api).map_err(|error| raise(ctx, &error))?;
        let max_width = match args.get(3) {
            None => None,
            Some(value) if value.is_undefined() => None,
            Some(value) => Some(
                value
                    .as_number()
                    .ok_or_else(|| CanvasError::argument(api, "expected a number"))
                    .map_err(|error| raise(ctx, &error))?,
            ),
        };
        with_js_str(ctx, first, |text| {
            self.edit(ctx, |active| {
                if stroke {
                    active
                        .recorder
                        .stroke_text(text, nums[0], nums[1], max_width)
                } else {
                    active.recorder.fill_text(text, nums[0], nums[1], max_width)
                }
            })
        })?
        .transpose()?
        .ok_or_else(|| raise(ctx, &CanvasError::argument(api, "expected a string")))
    }

    fn measure_text<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<Object<'js>> {
        let Some(first) = args.first().filter(|v| v.is_string()) else {
            return Err(raise(
                ctx,
                &CanvasError::argument("measureText", "expected a string"),
            ));
        };
        let (font, rtl) = self.view(ctx, |active| {
            (active.recorder.font().clone(), active.recorder.text_rtl())
        })?;
        let host = host_from_ctx(ctx)?;
        let metrics = with_js_str(ctx, first, |text| {
            host.inner()
                .tree
                .borrow_mut()
                .canvas_text_metrics(text, &font, rtl)
                .map_err(|error| raise(ctx, &error))
        })?
        .transpose()?
        .ok_or_else(|| {
            raise(
                ctx,
                &CanvasError::argument("measureText", "expected a string"),
            )
        })?;
        let object = Object::new(ctx.clone())?;
        object.set("width", metrics.width)?;
        object.set("fontBoundingBoxAscent", metrics.font_bounding_box_ascent)?;
        object.set("fontBoundingBoxDescent", metrics.font_bounding_box_descent)?;
        Ok(object)
    }

    fn draw_image<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<()> {
        let Some(first) = args.first() else {
            return Err(raise(
                ctx,
                &CanvasError::argument("drawImage", "expected a source"),
            ));
        };
        if let Some(source) = cloned_offscreen_id(ctx, first) {
            let parsed = parse_image(args, &source).map_err(|error| raise(ctx, &error))?;
            return self.edit(ctx, |active| {
                active
                    .recorder
                    .draw_image(&source, parsed.src, parsed.x, parsed.y, parsed.w, parsed.h)
            });
        }
        with_js_str(ctx, first, |source| {
            let parsed = parse_image(args, source).map_err(|error| raise(ctx, &error))?;
            self.edit(ctx, |active| {
                active
                    .recorder
                    .draw_image(source, parsed.src, parsed.x, parsed.y, parsed.w, parsed.h)
            })
        })?
        .transpose()?
        .ok_or_else(|| {
            raise(
                ctx,
                &CanvasError::argument("drawImage", "expected a source"),
            )
        })
    }

    fn create_pattern<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<Value<'js>> {
        let Some(source) = args.first().and_then(|v| image_source_of(ctx, v)) else {
            return Err(raise(
                ctx,
                &CanvasError::argument("createPattern", "expected a source"),
            ));
        };
        let repeat = match args.get(1) {
            None => PatternRepeat::Repeat,
            Some(v) if v.is_undefined() || v.is_null() => PatternRepeat::Repeat,
            Some(v) => with_js_str(ctx, v, |text| match text {
                "" | "repeat" => Some(PatternRepeat::Repeat),
                "repeat-x" => Some(PatternRepeat::RepeatX),
                "repeat-y" => Some(PatternRepeat::RepeatY),
                "no-repeat" => Some(PatternRepeat::NoRepeat),
                _ => None,
            })?
            .flatten()
            .ok_or_else(|| {
                raise(
                    ctx,
                    &CanvasError::argument("createPattern", "invalid repetition"),
                )
            })?,
        };
        self.edit(ctx, |_| Ok(()))?;
        spawn_pattern(ctx, Pattern::new(source, repeat))
    }

    fn create_linear_gradient<'js>(
        &self,
        ctx: &Ctx<'js>,
        args: &[Value<'js>],
    ) -> js::Result<Value<'js>> {
        let nums =
            numbers::<4>(args, "createLinearGradient").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |_| Ok(()))?;
        let gradient = Gradient::linear(nums[0], nums[1], nums[2], nums[3])
            .map_err(|error| raise(ctx, &error))?;
        spawn_gradient(ctx, gradient)
    }

    fn create_radial_gradient<'js>(
        &self,
        ctx: &Ctx<'js>,
        args: &[Value<'js>],
    ) -> js::Result<Value<'js>> {
        let nums =
            numbers::<6>(args, "createRadialGradient").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |_| Ok(()))?;
        let gradient = Gradient::radial(nums[0], nums[1], nums[2], nums[3], nums[4], nums[5])
            .map_err(|error| raise(ctx, &error))?;
        spawn_gradient(ctx, gradient)
    }

    fn create_conic_gradient<'js>(
        &self,
        ctx: &Ctx<'js>,
        args: &[Value<'js>],
    ) -> js::Result<Value<'js>> {
        let nums = numbers::<3>(args, "createConicGradient").map_err(|error| raise(ctx, &error))?;
        self.edit(ctx, |_| Ok(()))?;
        let gradient =
            Gradient::conic(nums[0], nums[1], nums[2]).map_err(|error| raise(ctx, &error))?;
        spawn_gradient(ctx, gradient)
    }

    fn is_point_in_path<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<bool> {
        if args.first().is_some_and(|v| is_path(ctx, v)) {
            let Some(path) = args.first().and_then(|v| cloned_path(ctx, v)) else {
                return Err(raise(
                    ctx,
                    &CanvasError::argument("isPointInPath", "expected a path"),
                ));
            };
            let nums =
                numbers::<2>(&args[1..], "isPointInPath").map_err(|error| raise(ctx, &error))?;
            let rule = rule_at(ctx, args, 3, "isPointInPath")?;
            self.view(ctx, |active| {
                active
                    .recorder
                    .is_point_in_path_of(&path, nums[0], nums[1], rule)
            })
        } else {
            let nums = numbers::<2>(args, "isPointInPath").map_err(|error| raise(ctx, &error))?;
            let rule = rule_at(ctx, args, 2, "isPointInPath")?;
            self.view(ctx, |active| {
                active.recorder.is_point_in_path(nums[0], nums[1], rule)
            })
        }
    }

    fn is_point_in_stroke<'js>(&self, ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<bool> {
        let host = host_from_ctx(ctx)?;
        let deadline = host.inner().canvas.borrow().deadline;
        if args.first().is_some_and(|v| is_path(ctx, v)) {
            let Some(path) = args.first().and_then(|v| cloned_path(ctx, v)) else {
                return Err(raise(
                    ctx,
                    &CanvasError::argument("isPointInStroke", "expected a path"),
                ));
            };
            let nums =
                numbers::<2>(&args[1..], "isPointInStroke").map_err(|error| raise(ctx, &error))?;
            self.edit(ctx, |active| {
                active
                    .recorder
                    .is_point_in_stroke_of(&path, nums[0], nums[1], &deadline)
            })
        } else {
            let nums = numbers::<2>(args, "isPointInStroke").map_err(|error| raise(ctx, &error))?;
            self.edit(ctx, |active| {
                active
                    .recorder
                    .is_point_in_stroke(nums[0], nums[1], &deadline)
            })
        }
    }
}

struct ImageArgs {
    src: Option<[f64; 4]>,
    x: f64,
    y: f64,
    w: Option<f64>,
    h: Option<f64>,
}

fn parse_image(args: &[Value<'_>], _source: &str) -> Result<ImageArgs, CanvasError> {
    match args.len() {
        3 => {
            let nums = numbers::<2>(&args[1..], "drawImage")?;
            Ok(ImageArgs {
                src: None,
                x: nums[0],
                y: nums[1],
                w: None,
                h: None,
            })
        }
        5 => {
            let nums = numbers::<4>(&args[1..], "drawImage")?;
            Ok(ImageArgs {
                src: None,
                x: nums[0],
                y: nums[1],
                w: Some(nums[2]),
                h: Some(nums[3]),
            })
        }
        9 => {
            let nums = numbers::<8>(&args[1..], "drawImage")?;
            Ok(ImageArgs {
                src: Some([nums[0], nums[1], nums[2], nums[3]]),
                x: nums[4],
                y: nums[5],
                w: Some(nums[6]),
                h: Some(nums[7]),
            })
        }
        _ => Err(CanvasError::argument(
            "drawImage",
            "expected 3, 5, or 9 arguments",
        )),
    }
}

fn small_array_len(array: &Array<'_>) -> js::Result<Option<usize>> {
    // rquickjs Array::len() asserts that length fits a JS int. Sparse arrays
    // may use a double for larger lengths, which these APIs can reject early.
    let length: Value<'_> = array.as_object().get("length")?;
    Ok(length.as_int().and_then(|len| usize::try_from(len).ok()))
}

pub(super) fn radii_of(ctx: &Ctx<'_>, value: Option<&Value<'_>>) -> js::Result<Vec<f64>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_undefined() || value.is_null() {
        return Ok(Vec::new());
    }
    if let Some(radius) = value.as_number() {
        return Ok(vec![radius]);
    }
    let Some(array) = value.as_array() else {
        return Err(raise(
            ctx,
            &CanvasError::argument("roundRect", "radii must be a number or an array"),
        ));
    };
    let Some(len) = small_array_len(array)?.filter(|len| (1..=4).contains(len)) else {
        return Err(raise(
            ctx,
            &CanvasError::argument("roundRect", "radii length must be 1..=4"),
        ));
    };
    let mut radii = Vec::with_capacity(len);
    for index in 0..len {
        let item: Value<'_> = array.get(index)?;
        let Some(radius) = item.as_number() else {
            return Err(raise(
                ctx,
                &CanvasError::argument("roundRect", "expected a number"),
            ));
        };
        radii.push(radius);
    }
    Ok(radii)
}

fn cap_name(cap: LineCap) -> &'static str {
    match cap {
        LineCap::Butt => "butt",
        LineCap::Round => "round",
        LineCap::Square => "square",
    }
}

fn parse_cap(text: &str) -> Option<LineCap> {
    match text {
        "butt" => Some(LineCap::Butt),
        "round" => Some(LineCap::Round),
        "square" => Some(LineCap::Square),
        _ => None,
    }
}

fn join_name(join: LineJoin) -> &'static str {
    match join {
        LineJoin::Miter => "miter",
        LineJoin::Round => "round",
        LineJoin::Bevel => "bevel",
    }
}

fn parse_join(text: &str) -> Option<LineJoin> {
    match text {
        "miter" => Some(LineJoin::Miter),
        "round" => Some(LineJoin::Round),
        "bevel" => Some(LineJoin::Bevel),
        _ => None,
    }
}

fn composite_name(composite: CanvasComposite) -> &'static str {
    match composite {
        CanvasComposite::SourceOver => "source-over",
        CanvasComposite::DestinationOver => "destination-over",
        CanvasComposite::DestinationOut => "destination-out",
        CanvasComposite::Multiply => "multiply",
        CanvasComposite::Screen => "screen",
        CanvasComposite::Lighter => "lighter",
        CanvasComposite::Xor => "xor",
    }
}

fn parse_composite(text: &str) -> Option<CanvasComposite> {
    match text {
        "source-over" => Some(CanvasComposite::SourceOver),
        "destination-over" => Some(CanvasComposite::DestinationOver),
        "destination-out" => Some(CanvasComposite::DestinationOut),
        "multiply" => Some(CanvasComposite::Multiply),
        "screen" => Some(CanvasComposite::Screen),
        "lighter" => Some(CanvasComposite::Lighter),
        "xor" => Some(CanvasComposite::Xor),
        _ => None,
    }
}

fn align_name(align: TextAlign) -> &'static str {
    match align {
        TextAlign::Left => "left",
        TextAlign::Right => "right",
        TextAlign::Center => "center",
        TextAlign::Start => "start",
        TextAlign::End => "end",
    }
}

fn parse_align(text: &str) -> Option<TextAlign> {
    match text {
        "left" => Some(TextAlign::Left),
        "right" => Some(TextAlign::Right),
        "center" => Some(TextAlign::Center),
        "start" => Some(TextAlign::Start),
        "end" => Some(TextAlign::End),
        _ => None,
    }
}

fn baseline_name(baseline: TextBaseline) -> &'static str {
    match baseline {
        TextBaseline::Alphabetic => "alphabetic",
        TextBaseline::Ideographic => "ideographic",
        TextBaseline::Top => "top",
        TextBaseline::Middle => "middle",
        TextBaseline::Bottom => "bottom",
    }
}

fn parse_baseline(text: &str) -> Option<TextBaseline> {
    match text {
        "alphabetic" => Some(TextBaseline::Alphabetic),
        "ideographic" => Some(TextBaseline::Ideographic),
        "top" => Some(TextBaseline::Top),
        "middle" => Some(TextBaseline::Middle),
        "bottom" => Some(TextBaseline::Bottom),
        _ => None,
    }
}

fn direction_name(direction: TextDirection) -> &'static str {
    match direction {
        TextDirection::Inherit => "inherit",
        TextDirection::Ltr => "ltr",
        TextDirection::Rtl => "rtl",
    }
}

fn parse_direction(text: &str) -> Option<TextDirection> {
    match text {
        "inherit" => Some(TextDirection::Inherit),
        "ltr" => Some(TextDirection::Ltr),
        "rtl" => Some(TextDirection::Rtl),
        _ => None,
    }
}

pub(super) fn image_source_of(ctx: &Ctx<'_>, value: &Value<'_>) -> Option<String> {
    cloned_offscreen_id(ctx, value)
        .or_else(|| with_js_str(ctx, value, str::to_owned).ok().flatten())
}

pub(super) fn matrix_of(value: &Value<'_>) -> Option<[f64; 6]> {
    let object = value.as_object()?;
    let component = |key| {
        object
            .get::<_, Value<'_>>(key)
            .ok()
            .and_then(|item| item.as_number())
    };
    Some([
        component("a")?,
        component("b")?,
        component("c")?,
        component("d")?,
        component("e")?,
        component("f")?,
    ])
}

use super::{
    ActiveDraw, Array, CanvasComposite, CanvasError, Class, Ctx, Gradient, Inner, JsLifetime,
    LineCap, LineJoin, Object, PaintLabel, Persistent, Rc, Recorder, Rest, TextAlign, TextBaseline,
    TextDirection, Trace, TypedArray, Value, Weak, cloned_gradient, cloned_path, closed_error,
    host_from_ctx, is_path, js_string, numbers, optional_bool, raise, rule_at, spawn_gradient,
};

#[derive(Trace, JsLifetime)]
#[rquickjs::class(rename = "CanvasRenderingContext2D")]
pub(super) struct DrawContext {
    #[qjs(skip_trace)]
    inner: Weak<Inner>,
    epoch: u64,
}

impl DrawContext {
    pub(super) fn new(inner: &Rc<Inner>, epoch: u64) -> Self {
        Self {
            inner: Rc::downgrade(inner),
            epoch,
        }
    }

    fn edit<T>(
        &self,
        ctx: &Ctx<'_>,
        body: impl FnOnce(&mut ActiveDraw) -> Result<T, CanvasError>,
    ) -> rquickjs::Result<T> {
        let inner = self
            .inner
            .upgrade()
            .ok_or_else(|| raise(ctx, &closed_error()))?;
        let outcome = {
            let mut session = inner.canvas.borrow_mut();
            match session.active.as_mut() {
                Some(active) if active.epoch == self.epoch => body(active),
                _ => Err(closed_error()),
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
    ) -> rquickjs::Result<()> {
        self.view(ctx, |_| ())?;
        let view =
            match javascript::runtime::extension::fixed_byte_view(ctx, array.as_value().clone()) {
                Ok(view) => view,
                Err(error) => {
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
            };
        self.edit(ctx, |active| {
            let raw = view
                .as_raw()
                .ok_or_else(|| CanvasError::argument(api, "detached coordinate buffer"))?;
            let count = raw.len() / size_of::<f64>();
            if count == 0 {
                return edit(&mut active.recorder, &[]);
            }
            let aligned_ptr = raw.cast::<f64>().as_ptr();
            if aligned_ptr.is_aligned() {
                #[expect(
                    unsafe_code,
                    reason = "synchronous read from an aligned native Float64Array view"
                )]
                // SAFETY: `view` is a fixed-range byte view over a live non-shared buffer,
                // `aligned_ptr` is aligned for `f64`, and no JS runs while `edit` borrows it.
                let values = unsafe { std::slice::from_raw_parts(aligned_ptr, count) };
                return edit(&mut active.recorder, values);
            }
            #[expect(
                unsafe_code,
                reason = "synchronous byte copy from an unaligned Float64Array view"
            )]
            // SAFETY: `view` is a live byte view and no JS runs while decoding coordinates.
            let bytes = unsafe { view.as_bytes() }
                .ok_or_else(|| CanvasError::argument(api, "detached coordinate buffer"))?;
            let (chunks, _) = bytes.as_chunks::<{ size_of::<f64>() }>();
            let values = chunks
                .iter()
                .copied()
                .map(f64::from_ne_bytes)
                .collect::<Vec<_>>();
            edit(&mut active.recorder, &values)
        })
    }

    fn view<T>(&self, ctx: &Ctx<'_>, body: impl FnOnce(&ActiveDraw) -> T) -> rquickjs::Result<T> {
        self.edit(ctx, |active| Ok(body(active)))
    }

    fn paint_label(&self, ctx: &Ctx<'_>, stroke: bool) -> rquickjs::Result<PaintLabel> {
        self.view(ctx, |active| {
            if stroke {
                active.labels.stroke.clone()
            } else {
                active.labels.fill.clone()
            }
        })
    }

    fn assign_style<'js>(
        &self,
        ctx: &Ctx<'js>,
        value: Value<'js>,
        stroke: bool,
    ) -> rquickjs::Result<()> {
        let old = if let Some(text) = js_string(&value) {
            self.edit(ctx, |active| {
                let label = if stroke {
                    let before = active.recorder.stroke_color();
                    active.recorder.set_stroke_style(&text);
                    (before != active.recorder.stroke_color()).then_some(&mut active.labels.stroke)
                } else {
                    let before = active.recorder.fill_color();
                    active.recorder.set_fill_style(&text);
                    (before != active.recorder.fill_color()).then_some(&mut active.labels.fill)
                };
                Ok(label.map(|label| {
                    std::mem::replace(label, PaintLabel::Authored(Persistent::save(ctx, value)))
                }))
            })?
        } else if let Some(gradient) = cloned_gradient(&value) {
            self.edit(ctx, |active| {
                let label = if stroke {
                    active.recorder.set_stroke_gradient(&gradient);
                    &mut active.labels.stroke
                } else {
                    active.recorder.set_fill_gradient(&gradient);
                    &mut active.labels.fill
                };
                Ok(Some(std::mem::replace(
                    label,
                    PaintLabel::Authored(Persistent::save(ctx, value)),
                )))
            })?
        } else {
            None
        };
        drop(old);
        Ok(())
    }
}

#[rquickjs::methods(rename_all = "camelCase")]
impl DrawContext {
    #[qjs(get, rename = "canvas")]
    fn get_canvas<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Object<'js>> {
        let size = self.view(&ctx, |active| active.recorder.size())?;
        let object = Object::new(ctx)?;
        object.set("width", size.width)?;
        object.set("height", size.height)?;
        Ok(object)
    }

    #[qjs(get, rename = "fillStyle")]
    fn get_fill_style<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
        self.paint_label(&ctx, false)?.restore(&ctx)
    }

    #[qjs(set, rename = "fillStyle")]
    fn set_fill_style<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        self.assign_style(&ctx, value, false)
    }

    #[qjs(get, rename = "strokeStyle")]
    fn get_stroke_style<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
        self.paint_label(&ctx, true)?.restore(&ctx)
    }

    #[qjs(set, rename = "strokeStyle")]
    fn set_stroke_style<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        self.assign_style(&ctx, value, true)
    }

    #[qjs(get, rename = "lineWidth")]
    fn get_line_width(&self, ctx: Ctx<'_>) -> rquickjs::Result<f64> {
        self.view(&ctx, |active| active.recorder.line_width())
    }

    #[qjs(set, rename = "lineWidth")]
    fn set_line_width<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        let Some(width) = value.as_number() else {
            return Ok(());
        };
        self.edit(&ctx, |active| {
            active.recorder.set_line_width(width);
            Ok(())
        })
    }

    #[qjs(get, rename = "lineCap")]
    fn get_line_cap(&self, ctx: Ctx<'_>) -> rquickjs::Result<String> {
        self.view(&ctx, |active| {
            cap_name(active.recorder.author().cap).to_owned()
        })
    }

    #[qjs(set, rename = "lineCap")]
    fn set_line_cap<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        let Some(cap) = js_string(&value).and_then(|text| parse_cap(&text)) else {
            return Ok(());
        };
        self.edit(&ctx, |active| {
            active.recorder.set_line_cap(cap);
            Ok(())
        })
    }

    #[qjs(get, rename = "lineJoin")]
    fn get_line_join(&self, ctx: Ctx<'_>) -> rquickjs::Result<String> {
        self.view(&ctx, |active| {
            join_name(active.recorder.author().join).to_owned()
        })
    }

    #[qjs(set, rename = "lineJoin")]
    fn set_line_join<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        let Some(join) = js_string(&value).and_then(|text| parse_join(&text)) else {
            return Ok(());
        };
        self.edit(&ctx, |active| {
            active.recorder.set_line_join(join);
            Ok(())
        })
    }

    #[qjs(get, rename = "miterLimit")]
    fn get_miter_limit(&self, ctx: Ctx<'_>) -> rquickjs::Result<f64> {
        self.view(&ctx, |active| active.recorder.author().miter_limit)
    }

    #[qjs(set, rename = "miterLimit")]
    fn set_miter_limit<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        let Some(limit) = value.as_number() else {
            return Ok(());
        };
        self.edit(&ctx, |active| {
            active.recorder.set_miter_limit(limit);
            Ok(())
        })
    }

    #[qjs(get, rename = "globalAlpha")]
    fn get_global_alpha(&self, ctx: Ctx<'_>) -> rquickjs::Result<f64> {
        self.view(&ctx, |active| active.recorder.global_alpha())
    }

    #[qjs(set, rename = "globalAlpha")]
    fn set_global_alpha<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        let Some(alpha) = value.as_number() else {
            return Ok(());
        };
        self.edit(&ctx, |active| {
            active.recorder.set_global_alpha(alpha);
            Ok(())
        })
    }

    #[qjs(get, rename = "globalCompositeOperation")]
    fn get_composite(&self, ctx: Ctx<'_>) -> rquickjs::Result<String> {
        self.view(&ctx, |active| {
            composite_name(active.recorder.author().composite).to_owned()
        })
    }

    #[qjs(set, rename = "globalCompositeOperation")]
    fn set_composite<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        let Some(composite) = js_string(&value).and_then(|text| parse_composite(&text)) else {
            return Ok(());
        };
        self.edit(&ctx, |active| {
            active.recorder.set_composite(composite);
            Ok(())
        })
    }

    #[qjs(get, rename = "lineDashOffset")]
    fn get_line_dash_offset(&self, ctx: Ctx<'_>) -> rquickjs::Result<f64> {
        self.view(&ctx, |active| active.recorder.author().dash_offset)
    }

    #[qjs(set, rename = "lineDashOffset")]
    fn set_line_dash_offset<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        let Some(offset) = value.as_number() else {
            return Ok(());
        };
        self.edit(&ctx, |active| {
            active.recorder.set_line_dash_offset(offset);
            Ok(())
        })
    }

    #[qjs(get, rename = "font")]
    fn get_font<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Value<'js>> {
        self.view(&ctx, |active| active.labels.font.clone())?
            .restore(&ctx)
    }

    #[qjs(set, rename = "font")]
    fn set_font<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        let Some(text) = js_string(&value) else {
            return Ok(());
        };
        let old = self.edit(&ctx, |active| {
            let before = active.recorder.font().clone();
            active.recorder.set_font(&text);
            Ok((active.recorder.font() != &before).then(|| {
                std::mem::replace(
                    &mut active.labels.font,
                    PaintLabel::Authored(Persistent::save(&ctx, value)),
                )
            }))
        })?;
        drop(old);
        Ok(())
    }

    #[qjs(get, rename = "textAlign")]
    fn get_text_align(&self, ctx: Ctx<'_>) -> rquickjs::Result<String> {
        self.view(&ctx, |active| {
            align_name(active.recorder.author().align).to_owned()
        })
    }

    #[qjs(set, rename = "textAlign")]
    fn set_text_align<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        let Some(align) = js_string(&value).and_then(|text| parse_align(&text)) else {
            return Ok(());
        };
        self.edit(&ctx, |active| {
            active.recorder.set_text_align(align);
            Ok(())
        })
    }

    #[qjs(get, rename = "textBaseline")]
    fn get_text_baseline(&self, ctx: Ctx<'_>) -> rquickjs::Result<String> {
        self.view(&ctx, |active| {
            baseline_name(active.recorder.author().baseline).to_owned()
        })
    }

    #[qjs(set, rename = "textBaseline")]
    fn set_text_baseline<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        let Some(baseline) = js_string(&value).and_then(|text| parse_baseline(&text)) else {
            return Ok(());
        };
        self.edit(&ctx, |active| {
            active.recorder.set_text_baseline(baseline);
            Ok(())
        })
    }

    #[qjs(get, rename = "direction")]
    fn get_direction(&self, ctx: Ctx<'_>) -> rquickjs::Result<String> {
        self.view(&ctx, |active| {
            direction_name(active.recorder.author().direction).to_owned()
        })
    }

    #[qjs(set, rename = "direction")]
    fn set_direction<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        let Some(direction) = js_string(&value).and_then(|text| parse_direction(&text)) else {
            return Ok(());
        };
        self.edit(&ctx, |active| {
            active.recorder.set_direction(direction);
            Ok(())
        })
    }

    #[qjs(get, rename = "imageSmoothingEnabled")]
    fn get_smoothing(&self, ctx: Ctx<'_>) -> rquickjs::Result<bool> {
        self.view(&ctx, |active| active.recorder.author().smoothing)
    }

    #[qjs(set, rename = "imageSmoothingEnabled")]
    fn set_smoothing<'js>(&self, ctx: Ctx<'js>, value: Value<'js>) -> rquickjs::Result<()> {
        let Some(enabled) = value.as_bool() else {
            return Err(raise(
                &ctx,
                &CanvasError::argument("imageSmoothingEnabled", "expected a boolean"),
            ));
        };
        self.edit(&ctx, |active| {
            active.recorder.set_image_smoothing(enabled);
            Ok(())
        })
    }

    fn save(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
        self.edit(&ctx, |active| {
            active.recorder.save()?;
            active.stack.push(active.labels.clone());
            Ok(())
        })
    }

    fn restore(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
        self.edit(&ctx, |active| {
            if let Some(labels) = active.stack.pop() {
                active.labels = labels;
            }
            active.recorder.restore();
            Ok(())
        })
    }

    fn begin_path(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
        self.edit(&ctx, |active| {
            active.recorder.begin_path();
            Ok(())
        })
    }

    fn close_path(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
        self.edit(&ctx, |active| active.recorder.close_path())
    }

    fn move_to<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<2>(&args.0, "moveTo").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| active.recorder.move_to(nums[0], nums[1]))
    }

    fn line_to<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<2>(&args.0, "lineTo").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| active.recorder.line_to(nums[0], nums[1]))
    }

    fn polyline<'js>(&self, ctx: Ctx<'js>, points: TypedArray<'js, f64>) -> rquickjs::Result<()> {
        self.batch(&ctx, &points, "polyline", |recorder, values| {
            recorder.polyline(values)
        })
    }

    fn line_segments<'js>(
        &self,
        ctx: Ctx<'js>,
        points: TypedArray<'js, f64>,
    ) -> rquickjs::Result<()> {
        self.batch(&ctx, &points, "lineSegments", |recorder, values| {
            recorder.line_segments(values)
        })
    }

    fn fill_rects<'js>(&self, ctx: Ctx<'js>, rects: TypedArray<'js, f64>) -> rquickjs::Result<()> {
        self.batch(&ctx, &rects, "fillRects", |recorder, values| {
            recorder.fill_rects(values)
        })
    }

    fn quadratic_curve_to<'js>(
        &self,
        ctx: Ctx<'js>,
        args: Rest<Value<'js>>,
    ) -> rquickjs::Result<()> {
        let nums =
            numbers::<4>(&args.0, "quadraticCurveTo").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active.recorder.quad_to(nums[0], nums[1], nums[2], nums[3])
        })
    }

    fn bezier_curve_to<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<6>(&args.0, "bezierCurveTo").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active
                .recorder
                .cubic_to(nums[0], nums[1], nums[2], nums[3], nums[4], nums[5])
        })
    }

    fn arc_to<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<5>(&args.0, "arcTo").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active
                .recorder
                .arc_to(nums[0], nums[1], nums[2], nums[3], nums[4])
        })
    }

    fn rect<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<4>(&args.0, "rect").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active.recorder.rect(nums[0], nums[1], nums[2], nums[3])
        })
    }

    fn round_rect<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<4>(&args.0, "roundRect").map_err(|error| raise(&ctx, &error))?;
        let radii = radii_of(&ctx, args.0.get(4))?;
        self.edit(&ctx, |active| {
            active
                .recorder
                .round_rect(nums[0], nums[1], nums[2], nums[3], &radii)
        })
    }

    fn arc<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<5>(&args.0, "arc").map_err(|error| raise(&ctx, &error))?;
        let ccw = optional_bool(args.0.get(5), "arc").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active
                .recorder
                .arc(nums[0], nums[1], nums[2], nums[3], nums[4], ccw)
        })
    }

    fn ellipse<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<7>(&args.0, "ellipse").map_err(|error| raise(&ctx, &error))?;
        let ccw = optional_bool(args.0.get(7), "ellipse").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active.recorder.ellipse(
                nums[0], nums[1], nums[2], nums[3], nums[4], nums[5], nums[6], ccw,
            )
        })
    }

    fn translate<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<2>(&args.0, "translate").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active.recorder.translate(nums[0], nums[1]);
            Ok(())
        })
    }

    fn rotate<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<1>(&args.0, "rotate").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active.recorder.rotate(nums[0]);
            Ok(())
        })
    }

    fn scale<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<2>(&args.0, "scale").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active.recorder.scale(nums[0], nums[1]);
            Ok(())
        })
    }

    fn transform<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<6>(&args.0, "transform").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active
                .recorder
                .transform(nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]);
            Ok(())
        })
    }

    fn set_transform<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<6>(&args.0, "setTransform").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active
                .recorder
                .set_transform(nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]);
            Ok(())
        })
    }

    fn reset_transform(&self, ctx: Ctx<'_>) -> rquickjs::Result<()> {
        self.edit(&ctx, |active| {
            active.recorder.reset_transform();
            Ok(())
        })
    }

    fn get_transform<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Object<'js>> {
        let coeffs = self.view(&ctx, |active| active.recorder.get_transform())?;
        let object = Object::new(ctx)?;
        object.set("a", coeffs[0])?;
        object.set("b", coeffs[1])?;
        object.set("c", coeffs[2])?;
        object.set("d", coeffs[3])?;
        object.set("e", coeffs[4])?;
        object.set("f", coeffs[5])?;
        Ok(object)
    }

    fn set_line_dash<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let Some(array) = args.0.first().and_then(Value::as_array) else {
            return Err(raise(
                &ctx,
                &CanvasError::argument("setLineDash", "expected an array"),
            ));
        };
        let Some(len) = small_array_len(array)?.filter(|len| {
            *len <= crate::canvas::MAX_DASH && (len % 2 == 0 || *len <= crate::canvas::MAX_DASH / 2)
        }) else {
            return Err(raise(&ctx, &CanvasError::limit("setLineDash")));
        };
        self.view(&ctx, |_| ())?;
        let mut segments = [0.0; crate::canvas::MAX_DASH];
        let segments = &mut segments[..len];
        for (index, segment) in segments.iter_mut().enumerate() {
            let item: Value<'_> = array.get(index)?;
            let Some(number) = item.as_number() else {
                return Err(raise(
                    &ctx,
                    &CanvasError::argument("setLineDash", "expected a number"),
                ));
            };
            *segment = number;
        }
        self.edit(&ctx, |active| active.recorder.set_line_dash(segments))
    }

    fn get_line_dash<'js>(&self, ctx: Ctx<'js>) -> rquickjs::Result<Array<'js>> {
        let segments = self.view(&ctx, |active| active.recorder.line_dash().to_vec())?;
        let array = Array::new(ctx)?;
        for (index, value) in segments.iter().copied().enumerate() {
            array.set(index, value)?;
        }
        Ok(array)
    }

    fn fill<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        if args.0.first().is_some_and(is_path) {
            let Some(path) = args.0.first().and_then(cloned_path) else {
                return Err(raise(
                    &ctx,
                    &CanvasError::argument("fill", "expected a path"),
                ));
            };
            let rule = rule_at(&args.0, 1, "fill").map_err(|error| raise(&ctx, &error))?;
            self.edit(&ctx, |active| active.recorder.fill_path(&path, rule))
        } else {
            let rule = rule_at(&args.0, 0, "fill").map_err(|error| raise(&ctx, &error))?;
            self.edit(&ctx, |active| active.recorder.fill(rule))
        }
    }

    fn stroke<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        if args.0.first().is_some_and(is_path) {
            let Some(path) = args.0.first().and_then(cloned_path) else {
                return Err(raise(
                    &ctx,
                    &CanvasError::argument("stroke", "expected a path"),
                ));
            };
            self.edit(&ctx, |active| active.recorder.stroke_path(&path))
        } else if args.0.first().is_some_and(|value| !value.is_undefined()) {
            Err(raise(
                &ctx,
                &CanvasError::argument("stroke", "expected a path"),
            ))
        } else {
            self.edit(&ctx, |active| active.recorder.stroke())
        }
    }

    fn clip<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        if args.0.first().is_some_and(is_path) {
            let Some(path) = args.0.first().and_then(cloned_path) else {
                return Err(raise(
                    &ctx,
                    &CanvasError::argument("clip", "expected a path"),
                ));
            };
            let rule = rule_at(&args.0, 1, "clip").map_err(|error| raise(&ctx, &error))?;
            self.edit(&ctx, |active| active.recorder.clip_path(&path, rule))
        } else {
            let rule = rule_at(&args.0, 0, "clip").map_err(|error| raise(&ctx, &error))?;
            self.edit(&ctx, |active| active.recorder.clip(rule))
        }
    }

    fn fill_rect<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<4>(&args.0, "fillRect").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active
                .recorder
                .fill_rect(nums[0], nums[1], nums[2], nums[3])
        })
    }

    fn stroke_rect<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<4>(&args.0, "strokeRect").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active
                .recorder
                .stroke_rect(nums[0], nums[1], nums[2], nums[3])
        })
    }

    fn clear_rect<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let nums = numbers::<4>(&args.0, "clearRect").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active
                .recorder
                .clear_rect(nums[0], nums[1], nums[2], nums[3])
        })
    }

    fn fill_text<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let Some(text) = args.0.first().and_then(js_string) else {
            return Err(raise(
                &ctx,
                &CanvasError::argument("fillText", "expected a string"),
            ));
        };
        let nums = numbers::<2>(&args.0[1..], "fillText").map_err(|error| raise(&ctx, &error))?;
        let max_width = match args.0.get(3) {
            None => None,
            Some(value) if value.is_undefined() => None,
            Some(value) => Some(
                value
                    .as_number()
                    .ok_or_else(|| CanvasError::argument("fillText", "expected a number"))
                    .map_err(|error| raise(&ctx, &error))?,
            ),
        };
        self.edit(&ctx, |active| {
            active
                .recorder
                .fill_text(&text, nums[0], nums[1], max_width)
        })
    }

    fn measure_text<'js>(
        &self,
        ctx: Ctx<'js>,
        args: Rest<Value<'js>>,
    ) -> rquickjs::Result<Object<'js>> {
        let Some(text) = args.0.first().and_then(js_string) else {
            return Err(raise(
                &ctx,
                &CanvasError::argument("measureText", "expected a string"),
            ));
        };
        let (font, rtl) = self.view(&ctx, |active| {
            (active.recorder.font().clone(), active.recorder.text_rtl())
        })?;
        let host = host_from_ctx(&ctx)?;
        let metrics = host
            .inner()
            .tree
            .borrow_mut()
            .canvas_text_metrics(&text, &font, rtl)
            .map_err(|error| raise(&ctx, &error))?;
        let object = Object::new(ctx)?;
        object.set("width", metrics.width)?;
        object.set("fontBoundingBoxAscent", metrics.font_bounding_box_ascent)?;
        object.set("fontBoundingBoxDescent", metrics.font_bounding_box_descent)?;
        Ok(object)
    }

    fn draw_image<'js>(&self, ctx: Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<()> {
        let Some(source) = args.0.first().and_then(js_string) else {
            return Err(raise(
                &ctx,
                &CanvasError::argument("drawImage", "expected a source"),
            ));
        };
        let parsed = parse_image(&args.0, &source).map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |active| {
            active
                .recorder
                .draw_image(&source, parsed.src, parsed.x, parsed.y, parsed.w, parsed.h)
        })
    }

    fn create_linear_gradient<'js>(
        &self,
        ctx: Ctx<'js>,
        args: Rest<Value<'js>>,
    ) -> rquickjs::Result<Value<'js>> {
        let nums =
            numbers::<4>(&args.0, "createLinearGradient").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |_| Ok(()))?;
        let gradient = Gradient::linear(nums[0], nums[1], nums[2], nums[3])
            .map_err(|error| raise(&ctx, &error))?;
        spawn_gradient(&ctx, gradient).map(Class::into_value)
    }

    fn create_radial_gradient<'js>(
        &self,
        ctx: Ctx<'js>,
        args: Rest<Value<'js>>,
    ) -> rquickjs::Result<Value<'js>> {
        let nums =
            numbers::<6>(&args.0, "createRadialGradient").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |_| Ok(()))?;
        let gradient = Gradient::radial(nums[0], nums[1], nums[2], nums[3], nums[4], nums[5])
            .map_err(|error| raise(&ctx, &error))?;
        spawn_gradient(&ctx, gradient).map(Class::into_value)
    }

    fn create_conic_gradient<'js>(
        &self,
        ctx: Ctx<'js>,
        args: Rest<Value<'js>>,
    ) -> rquickjs::Result<Value<'js>> {
        let nums =
            numbers::<3>(&args.0, "createConicGradient").map_err(|error| raise(&ctx, &error))?;
        self.edit(&ctx, |_| Ok(()))?;
        let gradient =
            Gradient::conic(nums[0], nums[1], nums[2]).map_err(|error| raise(&ctx, &error))?;
        spawn_gradient(&ctx, gradient).map(Class::into_value)
    }

    fn is_point_in_path<'js>(
        &self,
        ctx: Ctx<'js>,
        args: Rest<Value<'js>>,
    ) -> rquickjs::Result<bool> {
        if args.0.first().is_some_and(is_path) {
            let Some(path) = args.0.first().and_then(cloned_path) else {
                return Err(raise(
                    &ctx,
                    &CanvasError::argument("isPointInPath", "expected a path"),
                ));
            };
            let nums =
                numbers::<2>(&args.0[1..], "isPointInPath").map_err(|error| raise(&ctx, &error))?;
            let rule = rule_at(&args.0, 3, "isPointInPath").map_err(|error| raise(&ctx, &error))?;
            self.view(&ctx, |active| {
                active
                    .recorder
                    .is_point_in_path_of(&path, nums[0], nums[1], rule)
            })
        } else {
            let nums =
                numbers::<2>(&args.0, "isPointInPath").map_err(|error| raise(&ctx, &error))?;
            let rule = rule_at(&args.0, 2, "isPointInPath").map_err(|error| raise(&ctx, &error))?;
            self.view(&ctx, |active| {
                active.recorder.is_point_in_path(nums[0], nums[1], rule)
            })
        }
    }

    fn is_point_in_stroke<'js>(
        &self,
        ctx: Ctx<'js>,
        args: Rest<Value<'js>>,
    ) -> rquickjs::Result<bool> {
        let host = host_from_ctx(&ctx)?;
        let deadline = host.inner().canvas.borrow().deadline;
        if args.0.first().is_some_and(is_path) {
            let Some(path) = args.0.first().and_then(cloned_path) else {
                return Err(raise(
                    &ctx,
                    &CanvasError::argument("isPointInStroke", "expected a path"),
                ));
            };
            let nums = numbers::<2>(&args.0[1..], "isPointInStroke")
                .map_err(|error| raise(&ctx, &error))?;
            self.edit(&ctx, |active| {
                active
                    .recorder
                    .is_point_in_stroke_of(&path, nums[0], nums[1], &deadline)
            })
        } else {
            let nums =
                numbers::<2>(&args.0, "isPointInStroke").map_err(|error| raise(&ctx, &error))?;
            self.edit(&ctx, |active| {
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

fn small_array_len(array: &Array<'_>) -> rquickjs::Result<Option<usize>> {
    // rquickjs Array::len() asserts that length fits a JS int. Sparse arrays
    // may use a double for larger lengths, which these APIs can reject early.
    let length: Value<'_> = array.as_object().get("length")?;
    Ok(length.as_int().and_then(|len| usize::try_from(len).ok()))
}

pub(super) fn radii_of(ctx: &Ctx<'_>, value: Option<&Value<'_>>) -> rquickjs::Result<Vec<f64>> {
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

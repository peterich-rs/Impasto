//! Native QuickJS bindings for `MotionGraph`, `MotionTimeline`, and `MotionBinding`.

use super::js::{self, Array, FromJs, Function, Object, Opt, Value};
use super::*;
use impasto::ui::motion::{
    AnimProp, DerivedOp, Easing, Extrapolate, KeyframeStop, MotionEndReason, RestThreshold,
    StartPolicy, TimelineId, TimelineSpec, ValueId,
};
use impasto::ui::tree::{MotionBindingId, ScrollValueSource};

struct OwnedMotionGuard<'a> {
    host: &'a Host,
    values: Vec<ValueId>,
    bindings: Vec<MotionBindingId>,
}

impl<'a> OwnedMotionGuard<'a> {
    fn new(host: &'a Host) -> Self {
        Self {
            host,
            values: Vec::new(),
            bindings: Vec::new(),
        }
    }

    fn disarm(mut self) -> (Vec<ValueId>, Vec<MotionBindingId>) {
        let values = std::mem::take(&mut self.values);
        let bindings = std::mem::take(&mut self.bindings);
        (values, bindings)
    }
}

impl Drop for OwnedMotionGuard<'_> {
    fn drop(&mut self) {
        if self.values.is_empty() && self.bindings.is_empty() {
            return;
        }
        let mut tree = self.host.inner().tree.borrow_mut();
        for b in self.bindings.drain(..) {
            tree.unbind_motion(b);
        }
        for v in self.values.drain(..) {
            tree.release_motion_value(v);
        }
    }
}

fn parse_play_options<'js>(
    ctx: &Ctx<'js>,
    opts: Option<&Value<'js>>,
) -> js::Result<(StartPolicy, Option<f32>)> {
    let Some(opts) = opts else {
        return Ok((StartPolicy::FirstDisplayFrame, None));
    };
    if opts.is_undefined() || opts.is_null() {
        return Ok((StartPolicy::FirstDisplayFrame, None));
    }
    let obj = Object::from_value(opts.clone())
        .map_err(|_| type_error(ctx, "playTimeline options must be an object"))?;
    let raw_policy: Value<'js> = obj.get("startPolicy")?;
    let start_policy = if raw_policy.is_undefined() || raw_policy.is_null() {
        StartPolicy::FirstDisplayFrame
    } else {
        let policy_str = String::from_js(ctx, raw_policy)?;
        match policy_str.as_str() {
            "firstDisplayFrame" => StartPolicy::FirstDisplayFrame,
            "absoluteTime" => StartPolicy::AbsoluteTime,
            "continueFromPrevious" => StartPolicy::ContinueFromPrevious,
            _ => {
                return Err(type_error(
                    ctx,
                    &format!("unknown startPolicy: {policy_str}"),
                ));
            }
        }
    };
    let frame_rate_hz = opt_f32(ctx, &obj, "frameRate")?;
    if let Some(fps) = frame_rate_hz
        && (!fps.is_finite() || fps <= 0.0)
    {
        return Err(Exception::throw_range(
            ctx,
            "playTimeline frameRate must be a positive finite number",
        ));
    }
    Ok((start_policy, frame_rate_hz))
}

fn parse_prop(ctx: &Ctx<'_>, name: &str) -> js::Result<AnimProp> {
    if let Some(rest) = name.strip_prefix("uniform:") {
        let index: u8 = rest
            .parse()
            .map_err(|_| type_error(ctx, "shader uniform index must be 0..31"))?;
        if usize::from(index) >= impasto::ui::scene::MAX_SHADER_UNIFORM_BYTES / size_of::<f32>() {
            return Err(type_error(ctx, "shader uniform index out of range (0..31)"));
        }
        return Ok(AnimProp::ShaderUniform(index));
    }
    match name {
        "translateX" => Ok(AnimProp::TranslateX),
        "translateY" => Ok(AnimProp::TranslateY),
        "scale" => Ok(AnimProp::Scale),
        "scaleX" => Ok(AnimProp::ScaleX),
        "scaleY" => Ok(AnimProp::ScaleY),
        "rotate" => Ok(AnimProp::Rotate),
        "opacity" => Ok(AnimProp::Opacity),
        "borderRadius" => Ok(AnimProp::BorderRadius),
        _ => Err(type_error(ctx, &format!("unsupported motion prop: {name}"))),
    }
}

fn parse_easing<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<Easing> {
    if value.is_undefined() || value.is_null() {
        return Ok(Easing::EaseInOut);
    }
    if let Some(s) = value.as_string() {
        let text = s.to_string()?;
        return match text.as_str() {
            "linear" => Ok(Easing::Linear),
            "easeIn" | "ease-in" => Ok(Easing::EaseIn),
            "easeOut" | "ease-out" => Ok(Easing::EaseOut),
            "easeInOut" | "ease-in-out" => Ok(Easing::EaseInOut),
            _ => Err(type_error(ctx, &format!("unknown easing: {text}"))),
        };
    }
    if let Some(arr) = value.as_array()
        && arr.len() == 4
    {
        let pts = [
            f32::from_js(ctx, arr.get(0)?)?,
            f32::from_js(ctx, arr.get(1)?)?,
            f32::from_js(ctx, arr.get(2)?)?,
            f32::from_js(ctx, arr.get(3)?)?,
        ];
        let easing = Easing::CubicBezier(pts);
        if easing.is_valid() {
            return Ok(easing);
        }
    }
    Err(type_error(ctx, "invalid easing specification"))
}

fn parse_extrapolate<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<Extrapolate> {
    let text = String::from_js(ctx, value)?;
    match text.as_str() {
        "extend" => Ok(Extrapolate::Extend),
        "clamp" => Ok(Extrapolate::Clamp),
        "identity" => Ok(Extrapolate::Identity),
        _ => Err(type_error(
            ctx,
            &format!("unknown extrapolate mode: {text}"),
        )),
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "validated exact JavaScript integer handle (< 2^53)"
)]
fn decode_value_id(ctx: &Ctx<'_>, raw: f64) -> js::Result<ValueId> {
    if !(0.0..9_007_199_254_740_992.0).contains(&raw) || raw.fract() != 0.0 {
        return Err(type_error(ctx, "invalid motion value handle"));
    }
    Ok(ValueId::from_raw(raw as u64))
}

fn decode_target_value<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    obj: &Object<'js>,
    default_from: Option<f32>,
    owned_values: &mut Vec<ValueId>,
    owned_bindings: &mut Vec<MotionBindingId>,
) -> js::Result<(ValueId, Option<AnimProp>)> {
    let value_id: Value<'js> = obj.get("valueId")?;
    if !value_id.is_undefined() && !value_id.is_null() {
        let raw = f64::from_js(ctx, value_id)?;
        return Ok((decode_value_id(ctx, raw)?, None));
    }
    let node_val: Value<'js> = obj.get("node")?;
    let prop_name: String = obj.get("prop")?;
    let prop = parse_prop(ctx, &prop_name)?;
    let node = id(host, ctx, &node_val)?;
    let mut tree = host.inner().tree.borrow_mut();
    let initial = default_from.unwrap_or_else(|| tree.read_motion_prop(node, prop));
    let val_id = tree.create_motion_value(initial);
    let binding_id = tree
        .bind_motion(val_id, node, prop)
        .map_err(|e| type_error(ctx, &e.to_string()))?;
    owned_values.push(val_id);
    owned_bindings.push(binding_id);
    Ok((val_id, Some(prop)))
}

fn opt_f32<'js>(ctx: &Ctx<'js>, obj: &Object<'js>, key: &str) -> js::Result<Option<f32>> {
    let val: Value<'js> = obj.get(key)?;
    if val.is_undefined() || val.is_null() {
        Ok(None)
    } else {
        Ok(Some(f32::from_js(ctx, val)?))
    }
}

fn decode_spec<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    spec_val: Value<'js>,
    owned_values: &mut Vec<ValueId>,
    owned_bindings: &mut Vec<MotionBindingId>,
) -> js::Result<TimelineSpec> {
    let obj = Object::from_js(ctx, spec_val)?;
    let kind: String = obj.get("kind")?;
    let delay_ms: f64 = {
        let v: Value<'js> = obj.get("delay")?;
        if v.is_undefined() || v.is_null() {
            0.0
        } else {
            f64::from_js(ctx, v)?.max(0.0)
        }
    };
    let core = match kind.as_str() {
        "timing" => {
            let from = opt_f32(ctx, &obj, "from")?;
            let to: f32 = obj.get("to")?;
            let duration_ms: f64 = obj.get("duration")?;
            if !to.is_finite()
                || from.is_some_and(|v| !v.is_finite())
                || !duration_ms.is_finite()
                || duration_ms < 0.0
            {
                return Err(Exception::throw_range(
                    ctx,
                    "timing requires finite from/to and a non-negative finite duration",
                ));
            }
            let easing = parse_easing(ctx, obj.get("easing")?)?;
            let (target, _) =
                decode_target_value(host, ctx, &obj, from, owned_values, owned_bindings)?;
            TimelineSpec::Timing {
                target,
                from,
                to,
                duration_ms: duration_ms.max(0.0),
                easing,
            }
        }
        "spring" => {
            let from = opt_f32(ctx, &obj, "from")?;
            let to: f32 = obj.get("to")?;
            let stiffness: f32 = obj.get("stiffness")?;
            let damping: f32 = obj.get("damping")?;
            let mass: f32 = obj.get("mass")?;
            let velocity = opt_f32(ctx, &obj, "velocity")?;
            let rest_disp = opt_f32(ctx, &obj, "restDisplacement")?;
            let rest_vel = opt_f32(ctx, &obj, "restVelocity")?;
            if !to.is_finite()
                || from.is_some_and(|v| !v.is_finite())
                || velocity.is_some_and(|v| !v.is_finite())
                || !stiffness.is_finite()
                || stiffness <= 0.0
                || !damping.is_finite()
                || damping <= 0.0
                || !mass.is_finite()
                || mass <= 0.0
            {
                return Err(Exception::throw_range(
                    ctx,
                    "spring requires finite targets and positive finite stiffness, damping, and mass",
                ));
            }
            let (target, prop) =
                decode_target_value(host, ctx, &obj, from, owned_values, owned_bindings)?;
            let mut threshold = prop
                .map(RestThreshold::for_normalized_prop)
                .unwrap_or(RestThreshold::UNIT);
            if let Some(d) = rest_disp {
                threshold.displacement = d;
            }
            if let Some(v) = rest_vel {
                threshold.velocity = v / 1000.0;
            }
            if !threshold.is_valid() {
                return Err(Exception::throw_range(
                    ctx,
                    "spring restDisplacement and restVelocity must be positive finite numbers",
                ));
            }
            TimelineSpec::Spring {
                target,
                from,
                to,
                stiffness,
                damping,
                mass,
                velocity,
                threshold,
            }
        }
        "decay" => {
            let from = opt_f32(ctx, &obj, "from")?;
            let velocity = opt_f32(ctx, &obj, "velocity")?;
            let deceleration: f64 = obj.get("deceleration")?;
            let bounce: bool = obj.get("bounce")?;
            if from.is_some_and(|v| !v.is_finite())
                || velocity.is_some_and(|v| !v.is_finite())
                || !deceleration.is_finite()
                || deceleration <= 0.0
                || deceleration >= 1.0
            {
                return Err(Exception::throw_range(
                    ctx,
                    "decay requires finite from/velocity and deceleration strictly between 0 and 1",
                ));
            }
            let clamp_val: Value<'js> = obj.get("clamp")?;
            let clamp = if let Some(arr) = clamp_val.as_array()
                && arr.len() == 2
            {
                let min = f32::from_js(ctx, arr.get(0)?)?;
                let max = f32::from_js(ctx, arr.get(1)?)?;
                if !min.is_finite() || !max.is_finite() || min > max {
                    return Err(Exception::throw_range(
                        ctx,
                        "decay clamp must be a finite [min, max] pair with min <= max",
                    ));
                }
                Some([min, max])
            } else {
                None
            };
            let (target, prop) =
                decode_target_value(host, ctx, &obj, from, owned_values, owned_bindings)?;
            let threshold = prop
                .map(RestThreshold::for_normalized_prop)
                .unwrap_or(RestThreshold::POINTS);
            TimelineSpec::Decay {
                target,
                from,
                velocity,
                deceleration,
                clamp,
                bounce,
                threshold,
            }
        }
        "keyframes" => {
            let duration_ms: f64 = obj.get("duration")?;
            let stops_arr: Array<'js> = obj.get("stops")?;
            let mut stops = Vec::with_capacity(stops_arr.len());
            for i in 0..stops_arr.len() {
                let stop_obj: Object<'js> = stops_arr.get(i)?;
                stops.push(KeyframeStop {
                    offset: stop_obj.get("offset")?,
                    value: stop_obj.get("value")?,
                    easing: parse_easing(ctx, stop_obj.get("easing")?)?,
                });
            }
            let initial = stops.first().map(|s| s.value);
            let (target, _) =
                decode_target_value(host, ctx, &obj, initial, owned_values, owned_bindings)?;
            TimelineSpec::Keyframes {
                target,
                duration_ms: duration_ms.max(0.0),
                stops,
            }
        }
        "delay" => {
            let duration: f64 = obj.get("duration")?;
            return Ok(TimelineSpec::Delay {
                duration_ms: duration.max(0.0),
            });
        }
        "sequence" => {
            let arr: Array<'js> = obj.get("children")?;
            let mut steps = Vec::with_capacity(arr.len());
            for i in 0..arr.len() {
                steps.push(decode_spec(
                    host,
                    ctx,
                    arr.get(i)?,
                    owned_values,
                    owned_bindings,
                )?);
            }
            TimelineSpec::Sequence(steps)
        }
        "parallel" => {
            let arr: Array<'js> = obj.get("children")?;
            let mut children = Vec::with_capacity(arr.len());
            for i in 0..arr.len() {
                children.push(decode_spec(
                    host,
                    ctx,
                    arr.get(i)?,
                    owned_values,
                    owned_bindings,
                )?);
            }
            TimelineSpec::Parallel(children)
        }
        "stagger" => {
            let step_delay: f64 = obj.get("delay")?;
            let arr: Array<'js> = obj.get("children")?;
            let mut children = Vec::with_capacity(arr.len());
            for i in 0..arr.len() {
                children.push(decode_spec(
                    host,
                    ctx,
                    arr.get(i)?,
                    owned_values,
                    owned_bindings,
                )?);
            }
            return Ok(TimelineSpec::Stagger {
                delay_ms: step_delay.max(0.0),
                children,
            });
        }
        "loop" => {
            let body = decode_spec(host, ctx, obj.get("body")?, owned_values, owned_bindings)?;
            let iters_val: Value<'js> = obj.get("iterations")?;
            let iterations = if iters_val.is_undefined() || iters_val.is_null() {
                None
            } else {
                Some(u32::from_js(ctx, iters_val)?)
            };
            TimelineSpec::Loop {
                body: Box::new(body),
                iterations,
            }
        }
        _ => {
            return Err(type_error(
                ctx,
                &format!("unknown AnimationSpec kind: {kind}"),
            ));
        }
    };
    if delay_ms > 0.0 {
        Ok(TimelineSpec::Sequence(vec![
            TimelineSpec::Delay {
                duration_ms: delay_ms,
            },
            core,
        ]))
    } else {
        Ok(core)
    }
}

/// Drains engine timeline termination events and settles each JS `AnimationHandle.finished`
/// Promise **exactly once**, immediately dropping its GC root.
pub(in crate::session::player) fn settle_timelines<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
) -> js::Result<()> {
    let events = host.inner().tree.borrow_mut().take_timeline_end_events();
    if events.is_empty() {
        return Ok(());
    }
    for event in events {
        let resolver = host.dom.timeline_resolvers.borrow_mut().remove(&event.id);
        if let Some(saved) = resolver {
            let func = Function::from_value(saved.restore(ctx)?)?;
            let result = Object::new(ctx.clone())?;
            result.set("finished", event.finished)?;
            result.set("reason", event.reason.script_name())?;
            let _: Value<'js> = func.call((result,))?;
        }
    }
    Ok(())
}

/// Settles any pending `AnimationHandle.finished` Promises on runtime teardown so no Promise
/// leaks or remains pending forever.
pub(in crate::session::player) fn dispose_all_timelines<'js>(host: &Host, ctx: &Ctx<'js>) {
    let pending: Vec<_> = host.dom.timeline_resolvers.borrow_mut().drain().collect();
    for (_, saved) in pending {
        if let Ok(val) = saved.restore(ctx)
            && let Ok(func) = Function::from_value(val)
            && let Ok(result) = Object::new(ctx.clone())
        {
            let _ = result.set("finished", false);
            let _ = result.set("reason", MotionEndReason::RuntimeDisposed.script_name());
            let _ = func.call::<_, Value<'js>>((result,));
        }
    }
}

pub(super) fn motion_api<'js>(host: &Host, ctx: &Ctx<'js>) -> js::Result<Object<'js>> {
    if let Some(saved) = host.dom.motion_api.borrow().clone() {
        return saved.restore(ctx).and_then(Object::from_value);
    }
    let native = Object::new(ctx.clone())?;

    native.set(
        "createValue",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, initial: f32| {
            let host = host_from_ctx(&ctx)?;
            let id = host.inner().tree.borrow_mut().create_motion_value(initial);
            Ok::<_, js::Error>(id.to_raw() as f64)
        })?,
    )?;

    native.set(
        "createDerived",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, kind: String, args: Array<'js>| {
                let host = host_from_ctx(&ctx)?;
                let arg_id = |index: usize| -> js::Result<ValueId> {
                    decode_value_id(&ctx, args.get::<f64>(index)?)
                };
                let op = match kind.as_str() {
                    "add" => DerivedOp::Add(arg_id(0)?, arg_id(1)?),
                    "addConst" => DerivedOp::AddConst(arg_id(0)?, args.get(1)?),
                    "sub" => DerivedOp::Sub(arg_id(0)?, arg_id(1)?),
                    "subConst" => DerivedOp::SubConst(arg_id(0)?, args.get(1)?),
                    "constSub" => DerivedOp::ConstSub(args.get(0)?, arg_id(1)?),
                    "mul" => DerivedOp::Mul(arg_id(0)?, arg_id(1)?),
                    "mulConst" => DerivedOp::MulConst(arg_id(0)?, args.get(1)?),
                    "div" => DerivedOp::Div(arg_id(0)?, arg_id(1)?),
                    "divConst" => DerivedOp::DivConst(arg_id(0)?, args.get(1)?),
                    "constDiv" => DerivedOp::ConstDiv(args.get(0)?, arg_id(1)?),
                    "mod" => DerivedOp::Mod(arg_id(0)?, args.get(1)?),
                    "clamp" => DerivedOp::Clamp {
                        input: arg_id(0)?,
                        min: args.get(1)?,
                        max: args.get(2)?,
                    },
                    "interpolate" => {
                        let input = arg_id(0)?;
                        let in_arr: Array<'js> = args.get(1)?;
                        let out_arr: Array<'js> = args.get(2)?;
                        let mut input_range = Vec::with_capacity(in_arr.len());
                        for i in 0..in_arr.len() {
                            input_range.push(in_arr.get::<f32>(i)?);
                        }
                        let mut output_range = Vec::with_capacity(out_arr.len());
                        for i in 0..out_arr.len() {
                            output_range.push(out_arr.get::<f32>(i)?);
                        }
                        let extrapolate_left = parse_extrapolate(&ctx, args.get(3)?)?;
                        let extrapolate_right = parse_extrapolate(&ctx, args.get(4)?)?;
                        DerivedOp::Interpolate {
                            input,
                            input_range,
                            output_range,
                            extrapolate_left,
                            extrapolate_right,
                        }
                    }
                    "diffClamp" => DerivedOp::DiffClamp {
                        input: arg_id(0)?,
                        min: args.get(1)?,
                        max: args.get(2)?,
                        state: 0.0,
                        last_input: None,
                    },
                    _ => return Err(type_error(&ctx, "unknown derived motion op")),
                };
                let id = host
                    .inner()
                    .tree
                    .borrow_mut()
                    .create_derived_value(op)
                    .ok_or_else(|| type_error(&ctx, "invalid derived motion inputs"))?;
                Ok::<_, js::Error>(id.to_raw() as f64)
            },
        )?,
    )?;

    native.set(
        "releaseValue",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, raw: f64| {
            let host = host_from_ctx(&ctx)?;
            let value_id = decode_value_id(&ctx, raw)?;
            host.inner()
                .tree
                .borrow_mut()
                .release_motion_value(value_id);
            settle_timelines(&host, &ctx)?;
            Ok::<_, js::Error>(())
        })?,
    )?;

    native.set(
        "getValue",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, raw: f64| {
            let host = host_from_ctx(&ctx)?;
            let value_id = decode_value_id(&ctx, raw)?;
            Ok::<_, js::Error>(
                host.inner()
                    .tree
                    .borrow()
                    .motion_value_get(value_id)
                    .unwrap_or(0.0),
            )
        })?,
    )?;

    native.set(
        "setValue",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, raw: f64, v: f32| {
            let host = host_from_ctx(&ctx)?;
            let value_id = decode_value_id(&ctx, raw)?;
            host.inner().tree.borrow_mut().motion_value_set(value_id, v);
            Ok::<_, js::Error>(())
        })?,
    )?;

    native.set(
        "setOffset",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, raw: f64, offset: f32| {
            let host = host_from_ctx(&ctx)?;
            let value_id = decode_value_id(&ctx, raw)?;
            host.inner()
                .tree
                .borrow_mut()
                .motion_value_set_offset(value_id, offset);
            Ok::<_, js::Error>(())
        })?,
    )?;

    native.set(
        "flattenOffset",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, raw: f64| {
            let host = host_from_ctx(&ctx)?;
            let value_id = decode_value_id(&ctx, raw)?;
            host.inner()
                .tree
                .borrow_mut()
                .motion_value_flatten_offset(value_id);
            Ok::<_, js::Error>(())
        })?,
    )?;

    native.set(
        "extractOffset",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, raw: f64| {
            let host = host_from_ctx(&ctx)?;
            let value_id = decode_value_id(&ctx, raw)?;
            host.inner()
                .tree
                .borrow_mut()
                .motion_value_extract_offset(value_id);
            Ok::<_, js::Error>(())
        })?,
    )?;

    native.set(
        "bindNode",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, value_raw: f64, node_val: Value<'js>, prop_name: String| {
                let host = host_from_ctx(&ctx)?;
                let value_id = decode_value_id(&ctx, value_raw)?;
                let prop = parse_prop(&ctx, &prop_name)?;
                let node = id(&host, &ctx, &node_val)?;
                host.commit_pending()
                    .map_err(|e| type_error(&ctx, &e.to_string()))?;
                let id = host
                    .inner()
                    .tree
                    .borrow_mut()
                    .bind_motion(value_id, node, prop)
                    .map_err(|e| type_error(&ctx, &e.to_string()))?;
                Ok::<_, js::Error>(id.0 as f64)
            },
        )?,
    )?;

    native.set(
        "unbind",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, binding_raw: f64| {
            let host = host_from_ctx(&ctx)?;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "binding IDs are small positive integers"
            )]
            let id = MotionBindingId(binding_raw as u64);
            host.inner().tree.borrow_mut().unbind_motion(id);
            Ok::<_, js::Error>(())
        })?,
    )?;

    native.set(
        "bindScroll",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>,
             scroll_val: Value<'js>,
             axis_str: String,
             include_overscroll: bool,
             target_raw: f64| {
                let host = host_from_ctx(&ctx)?;
                let target_id = decode_value_id(&ctx, target_raw)?;
                let source = match (axis_str.as_str(), include_overscroll) {
                    ("x" | "horizontal", false) => ScrollValueSource::OffsetX,
                    ("y" | "vertical", false) => ScrollValueSource::OffsetY,
                    ("x" | "horizontal", true) | ("paintX", _) => ScrollValueSource::PaintX,
                    ("y" | "vertical", true) | ("paintY", _) => ScrollValueSource::PaintY,
                    ("overscrollX", false) => ScrollValueSource::OverscrollX,
                    ("overscrollY", false) => ScrollValueSource::OverscrollY,
                    ("overscrollX" | "overscrollY", true) => {
                        return Err(type_error(
                            &ctx,
                            "bindScroll cannot combine includeOverscroll: true with overscrollX/overscrollY; use axis: \"x\"|\"y\" with includeOverscroll: true or \"paintX\"|\"paintY\"",
                        ));
                    }
                    _ => {
                        return Err(type_error(
                            &ctx,
                            "bindScroll axis must be \"x\", \"y\", \"overscrollX\", \"overscrollY\", \"paintX\", or \"paintY\"",
                        ));
                    }
                };
                let node = id(&host, &ctx, &scroll_val)?;
                host.commit_pending()
                    .map_err(|e| type_error(&ctx, &e.to_string()))?;
                let id = host
                    .inner()
                    .tree
                    .borrow_mut()
                    .bind_scroll_value(node, source, target_id)
                    .map_err(|e| type_error(&ctx, &e.to_string()))?;
                Ok::<_, js::Error>(id.0 as f64)
            },
        )?,
    )?;

    native.set(
        "playTimeline",
        Function::new(
            ctx.clone(),
            |ctx: Ctx<'js>, spec_val: Value<'js>, opts: Opt<Value<'js>>| {
                let host = host_from_ctx(&ctx)?;
                host.commit_pending()
                    .map_err(|e| type_error(&ctx, &e.to_string()))?;
                let (start_policy, frame_rate_hz) = parse_play_options(&ctx, opts.0.as_ref())?;
                let (promise, resolve, _reject) = ctx.promise()?;
                let resolver_root = GcRoot::new(&ctx, resolve.into_value())?;
                let mut owned = OwnedMotionGuard::new(&host);
                let spec = decode_spec(
                    &host,
                    &ctx,
                    spec_val,
                    &mut owned.values,
                    &mut owned.bindings,
                )?;
                let (owned_values, owned_bindings) = owned.disarm();
                let id = host.inner().tree.borrow_mut().play_timeline(
                    spec,
                    start_policy,
                    frame_rate_hz,
                    owned_values,
                    owned_bindings,
                );
                host.dom
                    .timeline_resolvers
                    .borrow_mut()
                    .insert(id, resolver_root);
                if host.inner().reduce_motion.get() {
                    host.inner()
                        .tree
                        .borrow_mut()
                        .finish_motions_with(MotionEndReason::ReducedMotion);
                }
                settle_timelines(&host, &ctx)?;
                let out = Object::new(ctx.clone())?;
                out.set("id", id.0 as f64)?;
                out.set("finished", promise)?;
                Ok::<_, js::Error>(out)
            },
        )?,
    )?;

    native.set(
        "stopTimeline",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, raw: f64| {
            let host = host_from_ctx(&ctx)?;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "timeline IDs are small positive integers"
            )]
            let id = TimelineId(raw as u64);
            host.inner().tree.borrow_mut().stop_timeline(id);
            settle_timelines(&host, &ctx)?;
            Ok::<_, js::Error>(())
        })?,
    )?;

    native.set(
        "finishTimeline",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, raw: f64| {
            let host = host_from_ctx(&ctx)?;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "timeline IDs are small positive integers"
            )]
            let id = TimelineId(raw as u64);
            host.inner().tree.borrow_mut().finish_timeline(id);
            settle_timelines(&host, &ctx)?;
            Ok::<_, js::Error>(())
        })?,
    )?;

    native.set(
        "onCleanup",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, callback: Function<'js>| {
            reactive::on_cleanup(&ctx, &callback)?;
            Ok::<_, js::Error>(())
        })?,
    )?;

    let factory: Function = ctx.eval(include_str!("motion.js"))?;
    let api: Object = factory.call((native,))?;
    *host.dom.motion_api.borrow_mut() = Some(GcRoot::new(ctx, api.clone().into_value())?);
    Ok(api)
}

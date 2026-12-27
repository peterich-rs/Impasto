//! Scroll physics, spring parameter, and snap-grid decoding.

use super::super::js;
use super::super::*;

fn plain_object<'js>(ctx: &Ctx<'js>, value: &Value<'js>, message: &str) -> js::Result<Object<'js>> {
    if value.is_array() || value.is_function() {
        return Err(type_error(ctx, message));
    }
    value
        .as_object()
        .cloned()
        .ok_or_else(|| type_error(ctx, message))
}

fn positive_f32(ctx: &Ctx<'_>, value: &Value<'_>, message: &str) -> js::Result<f32> {
    let number = value.as_number().ok_or_else(|| type_error(ctx, message))?;
    let number = impasto::ui::cast::f32_from_f64(number);
    if !number.is_finite() || number <= 0.0 {
        return Err(type_error(ctx, message));
    }
    Ok(number)
}

fn parse_spring_pair<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    message: &str,
) -> js::Result<(f32, f32)> {
    let obj = plain_object(ctx, value, message)?;
    let stiffness = positive_f32(ctx, &obj.get::<_, Value>("stiffness")?, message)?;
    let damping = positive_f32(ctx, &obj.get::<_, Value>("damping")?, message)?;
    Ok((stiffness, damping))
}

fn parse_snap_grid<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> js::Result<Option<impasto::ui::motion::SnapGrid>> {
    use impasto::ui::motion::{SnapAlign, SnapGrid};
    if value.is_null() || value.is_undefined() {
        return Ok(None);
    }
    let obj = plain_object(ctx, value, "invalid scroll snap grid")?;
    let interval = obj
        .get::<_, Value>("interval")?
        .as_number()
        .map(impasto::ui::cast::f32_from_f64)
        .filter(|interval| interval.is_finite() && *interval >= 0.0)
        .ok_or_else(|| type_error(ctx, "invalid scroll snap interval"))?;
    let align_val: Value = obj.get("align")?;
    let align = if align_val.is_null() || align_val.is_undefined() {
        SnapAlign::Start
    } else {
        match align_val
            .as_string()
            .map(|text| text.to_string())
            .transpose()?
            .as_deref()
        {
            Some("start") => SnapAlign::Start,
            Some("center") => SnapAlign::Center,
            Some("end") => SnapAlign::End,
            _ => return Err(type_error(ctx, "invalid scroll snap align")),
        }
    };
    Ok((interval > 0.0).then_some(SnapGrid { interval, align }))
}

pub(super) fn parse_scroll_physics<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> js::Result<(impasto::ui::motion::ScrollPhysics, bool)> {
    use impasto::ui::motion::{Band, Decay, OverscrollMode, ScrollAccept, ScrollPhysics};

    let mut physics = ScrollPhysics {
        accept: ScrollAccept::Overflow,
        ..ScrollPhysics::BOUNCING
    };
    let mut chain = true;
    if value.is_null() || value.is_undefined() {
        return Ok((physics, chain));
    }
    if let Some(preset) = value.as_string() {
        return match preset.to_string()?.as_str() {
            "bouncing" => Ok((physics, true)),
            "clamping" => Ok((
                ScrollPhysics {
                    overscroll: OverscrollMode::Clamp,
                    ..physics
                },
                true,
            )),
            _ => Err(type_error(ctx, "invalid scroll physics preset")),
        };
    }

    let obj = plain_object(ctx, value, "invalid scroll physics")?;

    let overscroll: Value = obj.get("overscroll")?;
    if !overscroll.is_null() && !overscroll.is_undefined() {
        physics.overscroll = match overscroll
            .as_string()
            .map(|text| text.to_string())
            .transpose()?
            .as_deref()
        {
            Some("rubber") => OverscrollMode::RubberBand,
            Some("clamp") => OverscrollMode::Clamp,
            _ => return Err(type_error(ctx, "invalid scroll overscroll mode")),
        };
    }

    let accept: Value = obj.get("accept")?;
    if !accept.is_null() && !accept.is_undefined() {
        physics.accept = match accept
            .as_string()
            .map(|text| text.to_string())
            .transpose()?
            .as_deref()
        {
            Some("content") => ScrollAccept::Content,
            Some("always") => ScrollAccept::Always,
            Some("never") => ScrollAccept::Never,
            Some("overflow") => ScrollAccept::Overflow,
            _ => return Err(type_error(ctx, "invalid scroll accept mode")),
        };
    }

    let chain_val: Value = obj.get("chain")?;
    if !chain_val.is_null() && !chain_val.is_undefined() {
        chain = chain_val
            .as_bool()
            .ok_or_else(|| type_error(ctx, "invalid scroll chain"))?;
    }

    let decay: Value = obj.get("decay")?;
    if !decay.is_null() && !decay.is_undefined() {
        let decay_obj = plain_object(ctx, &decay, "invalid scroll decay")?;
        let tau: Value = decay_obj.get("tau")?;
        let rate: Value = decay_obj.get("rate")?;
        let has_tau = !tau.is_null() && !tau.is_undefined();
        let has_rate = !rate.is_null() && !rate.is_undefined();
        physics.decay = match (has_tau, has_rate) {
            (true, false) => {
                let tau = tau
                    .as_number()
                    .filter(|tau| tau.is_finite() && *tau > 0.0)
                    .ok_or_else(|| type_error(ctx, "invalid scroll decay tau"))?;
                Decay::Tau(tau)
            }
            (false, true) => {
                let rate = rate
                    .as_number()
                    .filter(|rate| rate.is_finite() && *rate > 0.0 && *rate < 1.0)
                    .ok_or_else(|| type_error(ctx, "invalid scroll decay rate"))?;
                Decay::Rate(rate)
            }
            _ => return Err(type_error(ctx, "invalid scroll decay")),
        };
    }

    let band: Value = obj.get("band")?;
    if !band.is_null() && !band.is_undefined() {
        let band_obj = plain_object(ctx, &band, "invalid scroll band")?;
        let curve: Value = band_obj.get("curve")?;
        let linear: Value = band_obj.get("linear")?;
        let max_dim: Value = band_obj.get("maxDimension")?;
        let has_curve = !curve.is_null() && !curve.is_undefined();
        let has_linear = !linear.is_null() && !linear.is_undefined();
        let has_max_dim = !max_dim.is_null() && !max_dim.is_undefined();
        match (has_curve, has_linear) {
            (true, false) => {
                let c = positive_f32(ctx, &curve, "invalid scroll band curve")?;
                let max_dimension = if has_max_dim {
                    Some(positive_f32(
                        ctx,
                        &max_dim,
                        "invalid scroll band maxDimension",
                    )?)
                } else {
                    None
                };
                physics.band = Some(Band::Curve { c, max_dimension });
            }
            (false, true) if !has_max_dim => {
                let factor = linear
                    .as_number()
                    .map(impasto::ui::cast::f32_from_f64)
                    .filter(|factor| factor.is_finite() && *factor >= 0.0)
                    .ok_or_else(|| type_error(ctx, "invalid scroll band linear"))?;
                physics.band = Some(Band::Linear { factor });
            }
            _ => return Err(type_error(ctx, "invalid scroll band")),
        }
    }

    let spring: Value = obj.get("spring")?;
    if !spring.is_null() && !spring.is_undefined() {
        let (stiffness, damping) = parse_spring_pair(ctx, &spring, "invalid scroll spring")?;
        physics.overscroll_stiffness = Some(stiffness);
        physics.overscroll_damping = Some(damping);
    }

    let snap: Value = obj.get("snap")?;
    if !snap.is_null() && !snap.is_undefined() {
        let (stiffness, damping) = parse_spring_pair(ctx, &snap, "invalid scroll snap spring")?;
        physics.snap_stiffness = stiffness;
        physics.snap_damping = damping;
    }

    physics.snap_x = parse_snap_grid(ctx, &obj.get::<_, Value>("snapX")?)?;
    physics.snap_y = parse_snap_grid(ctx, &obj.get::<_, Value>("snapY")?)?;

    Ok((physics, chain))
}

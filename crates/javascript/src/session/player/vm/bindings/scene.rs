//! Named scene reads and operations. Argument coercion runs before borrowing the tree.

use super::super::js::{
    self, Array, Coerced, Ctx, Exception, FromJs, Function, IntoJs, Object, TypedArray, Value,
};
use super::{boolean, commit_read, decode_handle, live_node, num, read_bytes_bounded, value};
use crate::session::player::{bridge, commit};
use impasto::ui::input::{
    DOUBLE_TAP_SLOP, DoubleTapConfig, DragAxis, PointerMask, RecognizerSet, SwipeConfig,
    SwipeDirection,
};
use impasto::ui::scene::{
    MAX_SHADER_TEXTURES, MAX_SHADER_UNIFORM_BYTES, ShaderClock, ShaderEffect, ShaderProgramId,
};
use impasto::ui::tree::ops::{Op, Reply, SyncOp};
use impasto::ui::{NodeId, Rect};
use std::sync::Arc;

use super::super::{Host, array_len, type_error};

pub(super) const NAMES: &[&str] = &[
    "rect",
    "pointerPosition",
    "sceneRect",
    "selectionRects",
    "focus",
    "blur",
    "scrollTo",
    "fling",
    "animate",
    "setAnchor",
    "compositionCapabilities",
    "setRecognizers",
    "setHitSlop",
    "registerFontAsset",
    "registerShaderProgram",
    "setShaderEffect",
];

pub(super) fn call<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &str,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    scene_call(host, ctx, name, None, args)
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "scene geometry crosses from JavaScript f64 to engine f32"
)]
pub(super) fn scene_call<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &str,
    receiver: Option<NodeId>,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    let inner = host.inner();
    let tree = &inner.tree;
    let node = || receiver.map_or_else(|| scene_node(ctx, args, 0), Ok);
    let base = usize::from(receiver.is_none());
    let error = || Exception::throw_message(ctx, &format!("{name} failed"));
    let check = |ok: bool| if ok { Ok(()) } else { Err(error()) };
    let sync = |op| host.execute_sync(op).map_err(|_| error());
    let numeric = |index| num(ctx, args, index).map(|n| n as f32);

    match name {
        "rect" => {
            let node = node()?;
            check(commit::commit_geometry(host))?;
            let rect = tree.borrow().rect(node).map_err(|_| error())?;
            return Ok(rect_object(ctx, rect)?.into_value());
        }
        "sceneRect" => {
            let node = node()?;
            check(commit::commit_geometry(host))?;
            let Ok(rect) = tree.borrow().scene_rect(node) else {
                return Ok(Value::new_null(ctx.clone()));
            };
            return Ok(rect_object(ctx, rect)?.into_value());
        }
        "pointerPosition" => {
            let (x, y) = tree.borrow().pointer_position();
            return pair(ctx, ("x", x), ("y", y));
        }
        "selectionRects" => {
            let node = node()?;
            let start = unit(ctx, args, base)?;
            let end = unit(ctx, args, base + 1)?;
            commit_read(host, ctx)?;
            let rects = tree
                .borrow_mut()
                .selection_rects(node, start, end)
                .map_err(|_| error())?;
            let result = Array::new(ctx.clone())?;
            for (index, rect) in rects.into_iter().enumerate() {
                result.set(index, rect_object(ctx, rect)?)?;
            }
            return Ok(result.into_value());
        }
        "focus" => {
            sync(SyncOp::Focus(node()?))?;
        }
        "blur" => {
            sync(SyncOp::Blur { only_if: receiver })?;
        }
        "scrollTo" => {
            let node = node()?;
            let (x, y) = (numeric(base)?, numeric(base + 1)?);
            let motion = if boolean(ctx, args, base + 2)? {
                impasto::ui::motion::JS_PROGRAMMATIC_SCROLL_SPRING
            } else {
                impasto::ui::motion::ScrollMotion::Instant
            };
            sync(SyncOp::ScrollTo {
                id: node,
                target: [x, y],
                motion,
            })?;
        }
        "fling" => {
            let node = node()?;
            let (vx, vy) = (numeric(base)?, numeric(base + 1)?);
            sync(SyncOp::Fling {
                id: node,
                velocity: [vx, vy],
            })?;
        }
        "animate" => {
            let node = node()?;
            let values = [
                num(ctx, args, 2)?,
                num(ctx, args, 3)?,
                num(ctx, args, 4)?,
                num(ctx, args, 5)?,
            ];
            let retarget = boolean(ctx, args, 6)?;
            let prop = text_arg(ctx, args, 1)?;
            let prop = bridge::anim_prop(&prop).ok_or_else(error)?;
            if !values.into_iter().all(f64::is_finite) {
                return Err(error());
            }
            let [from, to, stiffness, damping] = values.map(|value| value as f32);
            let Reply::Motion(track) = sync(SyncOp::Animate {
                id: node,
                prop,
                from,
                to,
                stiffness,
                damping,
                retarget,
            })?
            else {
                return Err(error());
            };
            host.wants_frame.set(true);
            return (track.0 as f64).into_js(ctx);
        }
        "setAnchor" => {
            use impasto::ui::tree::{
                AnchorAlign, AnchorBoundary, AnchorConstraint, Constraint, Side,
            };
            let panel = node()?;
            let spec = value(ctx, args, 1);
            let constraint = if spec.is_null() || spec.is_undefined() {
                None
            } else {
                let obj = spec.as_object().ok_or_else(error)?;
                let handle = |key: &str| -> js::Result<NodeId> {
                    decode_handle(ctx, obj.get(key)?).map(NodeId::from_raw)
                };
                let length = |key: &str, fallback: f32| -> js::Result<f32> {
                    let n = obj.get::<_, Option<f32>>(key)?.unwrap_or(fallback);
                    if n.is_finite() { Ok(n) } else { Err(error()) }
                };
                let placement = obj
                    .get::<_, Option<String>>("placement")?
                    .unwrap_or_else(|| "bottom-start".into());
                let (side, align) = placement.split_once('-').unwrap_or((&placement, "center"));
                let side = match side {
                    "top" => Side::Top,
                    "bottom" => Side::Bottom,
                    "left" => Side::Left,
                    "right" => Side::Right,
                    _ => return Err(error()),
                };
                let align = match align {
                    "start" => AnchorAlign::Start,
                    "center" => AnchorAlign::Center,
                    "end" => AnchorAlign::End,
                    _ => return Err(error()),
                };
                let boundary = obj.get::<_, Value>("boundary")?;
                let boundary = if let Some(id) = boundary.as_number() {
                    AnchorBoundary::Node(NodeId::from_raw(decode_handle(ctx, id)?))
                } else if Option::<String>::from_js(ctx, boundary)?.as_deref() == Some("viewport") {
                    AnchorBoundary::Viewport
                } else {
                    AnchorBoundary::SafeArea
                };
                let target = obj.get::<_, Value>("anchor")?;
                let anchor = if let Some(point) = target.as_object() {
                    let x: f32 = point.get("x")?;
                    let y: f32 = point.get("y")?;
                    if !x.is_finite() || !y.is_finite() {
                        return Err(error());
                    }
                    impasto::ui::tree::AnchorTarget::Point { x, y }
                } else {
                    impasto::ui::tree::AnchorTarget::Node(handle("anchor")?)
                };
                Some(Constraint::Anchor(AnchorConstraint {
                    anchor,
                    side,
                    align,
                    boundary,
                    offset: [length("offsetX", 0.0)?, length("offsetY", 0.0)?],
                    flip: obj.get::<_, Option<bool>>("flip")?.unwrap_or(true),
                    shift: obj.get::<_, Option<bool>>("shift")?.unwrap_or(true),
                    match_width: obj.get::<_, Option<bool>>("matchWidth")?.unwrap_or(false),
                }))
            };
            sync(SyncOp::SetAnchor {
                id: panel,
                constraint,
            })?;
        }
        "setHitSlop" => {
            let node = node()?;
            let value = value(ctx, args, 1);
            let edges = if let Some(object) = value.as_object() {
                let edge = |name| -> js::Result<f32> {
                    Ok(object.get::<_, Option<f32>>(name)?.unwrap_or_default())
                };
                [edge("top")?, edge("right")?, edge("bottom")?, edge("left")?]
            } else {
                [Option::<f32>::from_js(ctx, value)?.unwrap_or_default(); 4]
            };
            live_node(host, ctx, node)?;
            if edges.iter().any(|edge| !edge.is_finite() || *edge < 0.0) {
                return Err(error());
            }
            host.enqueue(Op::SetHitSlop { id: node, edges });
        }
        "compositionCapabilities" => {
            let kind = optional_text(ctx, args, 0)?.unwrap_or_default();
            let caps = inner
                .config
                .platform_view_capabilities
                .as_ref()
                .map_or_else(Default::default, |query| query(&kind));
            let obj = Object::new(ctx.clone())?;
            obj.set("rectOverlay", caps.rect_overlay)?;
            obj.set("sceneComposited", caps.scene_composited)?;
            obj.set("accessible", caps.accessible)?;
            obj.set("interactive", caps.interactive)?;
            return Ok(obj.into_value());
        }
        "setRecognizers" => {
            if !boolean(ctx, args, 1)? {
                return Err(Exception::throw_message(ctx, "setRecognizers(node, spec)"));
            }
            let node = node()?;
            let set = recognizers(ctx, &value(ctx, args, 1))?;
            live_node(host, ctx, node)?;
            host.enqueue(Op::SetRecognizers {
                id: node,
                set: Box::new(set),
            });
        }
        "registerFontAsset" => {
            require_args(ctx, args, 2, "registerFontAsset(family, asset_uri)")?;
            let family = text_arg(ctx, args, 0)?;
            let source = text_arg(ctx, args, 1)?;
            let relative = source
                .strip_prefix("asset:")
                .ok_or_else(|| type_error(ctx, "font requires a packaged asset URI"))?;
            let relative = impasto::session::document_relative(relative)
                .map_err(|message| type_error(ctx, &message))?;
            if !(relative.ends_with(".ttf") || relative.ends_with(".otf")) {
                return Err(type_error(ctx, "expected a TTF or OTF asset"));
            }
            let read = inner
                .config
                .asset_reader
                .as_ref()
                .ok_or_else(|| type_error(ctx, "the host has no packaged asset reader"))?;
            let bytes =
                read(&relative, impasto::ui::text::MAX_APP_FONT_BYTES).map_err(|message| {
                    type_error(ctx, &format!("could not read font {source}: {message}"))
                })?;
            #[cfg(debug_assertions)]
            inner
                .dev_fonts
                .borrow_mut()
                .insert(relative, family.clone());
            inner
                .fonts
                .borrow_mut()
                .enqueue(family, bytes)
                .map_err(|()| error())?;
        }
        "registerShaderProgram" => {
            let source = String::from_js(ctx, value(ctx, args, 0))?;
            let clock = match Option::<bool>::from_js(ctx, value(ctx, args, 1))? {
                Some(true) => ShaderClock::Frame,
                _ => ShaderClock::Static,
            };
            let Reply::Shader(id) = host
                .execute_sync(SyncOp::RegisterShader { source, clock })
                .map_err(|error| type_error(ctx, &error.to_string()))?
            else {
                return Err(error());
            };
            host.shaders.borrow_mut().ids.insert(id);
            return (id.0 as f64).into_js(ctx);
        }
        "setShaderEffect" => {
            let node = node()?;
            let effect = shader_effect(ctx, args)?;
            live_node(host, ctx, node)?;
            if let Some(effect) = &effect {
                effect
                    .validate()
                    .map_err(|error| type_error(ctx, &error.to_string()))?;
                if !host.shaders.borrow().ids.contains(&effect.shader) {
                    return Err(type_error(
                        ctx,
                        &impasto::ui::scene::ShaderError::UnknownProgram.to_string(),
                    ));
                }
            }
            host.enqueue(Op::SetShaderEffect {
                id: node,
                effect: effect.map(Box::new),
            });
        }
        _ => return Err(type_error(ctx, "unknown scene operation")),
    }
    Ok(Value::new_undefined(ctx.clone()))
}

fn shader_effect<'js>(ctx: &Ctx<'js>, args: &[Value<'js>]) -> js::Result<Option<ShaderEffect>> {
    let id = value(ctx, args, 1);
    if id.is_null() || id.is_undefined() {
        return Ok(None);
    }
    let id = id
        .as_number()
        .ok_or_else(|| type_error(ctx, "expected a shader program handle"))?;
    let shader = ShaderProgramId(decode_handle(ctx, id)?);
    let uniforms = match Option::<TypedArray<u8>>::from_js(ctx, value(ctx, args, 2))? {
        None => Arc::from([]),
        Some(array) => Arc::from(
            read_bytes_bounded(
                ctx,
                array.as_value(),
                MAX_SHADER_UNIFORM_BYTES,
                "shader uniform data exceeds the byte limit",
            )?
            .unwrap_or_default(),
        ),
    };
    let textures = match Option::<Array>::from_js(ctx, value(ctx, args, 3))? {
        None => Arc::from([]),
        Some(array) => {
            let len = array_len(
                ctx,
                &array,
                MAX_SHADER_TEXTURES,
                "shader texture count exceeds the limit",
            )?;
            let mut list = Vec::with_capacity(len);
            for index in 0..len {
                list.push(Arc::<str>::from(array.get::<String>(index)?));
            }
            Arc::from(list)
        }
    };
    Ok(Some(ShaderEffect {
        shader,
        uniforms,
        textures,
    }))
}

fn require_args(ctx: &Ctx<'_>, args: &[Value<'_>], count: usize, message: &str) -> js::Result<()> {
    if args.len() < count {
        Err(Exception::throw_message(ctx, message))
    } else {
        Ok(())
    }
}

fn scene_node<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> js::Result<NodeId> {
    decode_handle(ctx, num(ctx, args, index)?).map(NodeId::from_raw)
}

fn int<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> js::Result<i32> {
    Coerced::<i32>::from_js(ctx, value(ctx, args, index)).map(|number| number.0)
}

fn unit<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> js::Result<u32> {
    Ok(u32::try_from(int(ctx, args, index)?).unwrap_or_default())
}

fn text<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> js::Result<String> {
    if value.is_symbol() {
        // Explicit String(symbol) is valid even though implicit coercion throws.
        return ctx.globals().get::<_, Function>("String")?.call((value,));
    }
    Coerced::<String>::from_js(ctx, value).map(|text| text.0)
}

fn text_arg<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> js::Result<String> {
    text(ctx, value(ctx, args, index))
}

fn optional_text<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
    index: usize,
) -> js::Result<Option<String>> {
    let value = value(ctx, args, index);
    if value.is_null() || value.is_undefined() {
        Ok(None)
    } else {
        text(ctx, value).map(Some)
    }
}

fn pair<'js, T: IntoJs<'js>>(
    ctx: &Ctx<'js>,
    (first, a): (&str, T),
    (second, b): (&str, T),
) -> js::Result<Value<'js>> {
    let out = Object::new(ctx.clone())?;
    out.set(first, a)?;
    out.set(second, b)?;
    Ok(out.into_value())
}

fn set_rect(out: &Object<'_>, rect: Rect) -> js::Result<()> {
    out.set("x", rect.x)?;
    out.set("y", rect.y)?;
    out.set("w", rect.w)?;
    out.set("h", rect.h)?;
    out.set("width", rect.w)?;
    out.set("height", rect.h)
}

fn rect_object<'js>(ctx: &Ctx<'js>, rect: Rect) -> js::Result<Object<'js>> {
    let out = Object::new(ctx.clone())?;
    set_rect(&out, rect)?;
    Ok(out)
}

fn property<'js>(ctx: &Ctx<'js>, value: &Value<'js>, key: &str) -> js::Result<Value<'js>> {
    value.as_object().map_or_else(
        || Ok(Value::new_undefined(ctx.clone())),
        |object| object.get(key),
    )
}

fn string_property<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    key: &str,
) -> js::Result<Option<String>> {
    property(ctx, value, key)?
        .as_string()
        .map(|text| text.to_string())
        .transpose()
}

pub(super) fn pointer_mask(ctx: &Ctx<'_>, name: Option<&str>) -> js::Result<PointerMask> {
    match name {
        None | Some("all") => Ok(PointerMask::ALL),
        Some("non-touch") => Ok(PointerMask::NON_TOUCH),
        Some("touch") => Ok(PointerMask::TOUCH),
        _ => Err(type_error(ctx, "unknown pointer mask")),
    }
}

fn swipe_direction_word(word: &str) -> Option<SwipeDirection> {
    match word {
        "left" => Some(SwipeDirection::LEFT),
        "right" => Some(SwipeDirection::RIGHT),
        "up" => Some(SwipeDirection::UP),
        "down" => Some(SwipeDirection::DOWN),
        "all" => Some(SwipeDirection::ALL),
        _ => None,
    }
}

fn recognizers<'js>(ctx: &Ctx<'js>, spec: &Value<'js>) -> js::Result<RecognizerSet> {
    let drag = match string_property(ctx, spec, "drag")?.as_deref() {
        Some("free") => Some(DragAxis::Free),
        Some("horizontal") => Some(DragAxis::Horizontal),
        Some("vertical") => Some(DragAxis::Vertical),
        _ => None,
    };
    let tap = Coerced::<bool>::from_js(ctx, property(ctx, spec, "tap")?)?.0;
    let long_press = Coerced::<bool>::from_js(ctx, property(ctx, spec, "longPress")?)?.0;
    let window_ms = Coerced::<f64>::from_js(ctx, property(ctx, spec, "doubleTapMs")?)?.0;
    let double_tap = (window_ms.is_finite() && window_ms > 0.0).then_some(DoubleTapConfig {
        slop: DOUBLE_TAP_SLOP,
        window_ms,
    });
    let swipe_prop = property(ctx, spec, "swipe")?;
    let swipe = if swipe_prop.is_null() || swipe_prop.is_undefined() {
        None
    } else if let Some(flag) = swipe_prop.as_bool() {
        flag.then(SwipeConfig::default)
    } else if let Some(obj) = swipe_prop.as_object() {
        let mut cfg = SwipeConfig::default();
        if let Ok(min_dist) = obj.get::<_, f32>("minDistance")
            && min_dist.is_finite()
            && min_dist >= 0.0
        {
            cfg.min_distance = min_dist;
        }
        if let Ok(min_vel) = obj.get::<_, f32>("minVelocity")
            && min_vel.is_finite()
            && min_vel >= 0.0
        {
            cfg.min_velocity = min_vel;
        }
        if let Ok(dirs) = obj.get::<_, Value<'_>>("directions") {
            if let Some(word) = dirs.as_string().and_then(|s| s.to_string().ok()) {
                cfg.directions = swipe_direction_word(&word).unwrap_or(SwipeDirection::ALL);
            } else if let Some(arr) = dirs.as_array() {
                let len = array_len(ctx, arr, 64, "swipe directions exceed the limit")?;
                let mut mask = SwipeDirection::empty();
                for index in 0..len {
                    let entry: String = arr.get(index)?;
                    if let Some(flag) = swipe_direction_word(&entry) {
                        mask |= flag;
                    }
                }
                if !mask.is_empty() {
                    cfg.directions = mask;
                }
            }
        }
        Some(cfg)
    } else {
        None
    };
    let rotate = Coerced::<bool>::from_js(ctx, property(ctx, spec, "rotate")?)?.0;
    Ok(RecognizerSet {
        tap,
        long_press,
        long_press_pointers: pointer_mask(
            ctx,
            string_property(ctx, spec, "longPressPointers")?.as_deref(),
        )?,
        drag,
        drag_pointers: pointer_mask(ctx, string_property(ctx, spec, "dragPointers")?.as_deref())?,
        double_tap,
        swipe,
        rotate,
    })
}

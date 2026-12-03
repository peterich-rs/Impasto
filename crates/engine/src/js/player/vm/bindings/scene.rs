//! Named scene reads and operations. Argument coercion runs before borrowing the tree.

use super::{boolean, decode_handle, num, read_bytes, value};
use crate::input::{
    DOUBLE_TAP_SLOP, DoubleTapConfig, DragAxis, GestureRecognizerKind, GestureRelation,
    PointerMask, RecognizerRef, RecognizerSet, SwipeConfig, SwipeDirection,
};
use crate::js::player::{bridge, mutation, nodes};
use crate::motion::{Band, Decay, Easing, OverscrollMode, ScrollAccept, ScrollPhysics};
use crate::scene::{
    MAX_SHADER_TEXTURES, MAX_SHADER_UNIFORM_BYTES, ShaderClock, ShaderEffect, ShaderProgramId,
    TextStyle,
};
use crate::semantics::{AutofillField, LiveRegion, SemanticsHint};
use crate::text::{TextEditingValue, grapheme_count, grapheme_index, grapheme_unit};
use crate::tree::{FocusDirection, PanelAlign, ScrollEdge, SubtreeSpace};
use crate::{NodeId, Rect};
use rquickjs::{
    Array, Coerced, Ctx, Exception, FromJs, Function, IntoJs, Object, TypedArray, Value,
};
use std::sync::Arc;

use super::super::{Host, canvas, host_from_ctx, type_error};

pub(super) const NAMES: &[&str] = &[
    "parent",
    "firstChild",
    "nextSibling",
    "isText",
    "hasNode",
    "rect",
    "scrollOffset",
    "overscroll",
    "metrics",
    "measureText",
    "caretAt",
    "caretSceneRect",
    "textOrigin",
    "platformName",
    "scrollLimits",
    "caretAtUnit",
    "wordRange",
    "focused",
    "isFocusable",
    "isFocusVisible",
    "pointerPosition",
    "pointerKind",
    "pointerId",
    "sceneRect",
    "visibleSceneRect",
    "scrollAncestor",
    "copyTextRange",
    "textLength",
    "textGraphemeStep",
    "setTextInlineBoxes",
    "textScale",
    "reduceMotion",
    "layerTreeStats",
    "flingTarget",
    "graphemeIndex",
    "graphemeCount",
    "graphemeUnit",
    "selectionRects",
    "copyText",
    "focus",
    "blur",
    "setBlurOnOutsideTap",
    "focusStep",
    "pushFocusScope",
    "popFocusScope",
    "scrollTo",
    "fling",
    "stopScroll",
    "animate",
    "animateTiming",
    "animateColor",
    "cancelAnimation",
    "scrollIntoView",
    "placePanel",
    "setAnchor",
    "setBoundsLink",
    "observeRect",
    "unobserveRect",
    "setPageAnchor",
    "textEdit",
    "textCommand",
    "setImeEnabled",
    "setImeText",
    "setImeConfig",
    "setImeState",
    "setSemantics",
    "setPlatformView",
    "compositionCapabilities",
    "setRecognizers",
    "setGestureRelations",
    "setHitSlop",
    "setScrollPhysics",
    "setScrollChainMode",
    "setLayoutSpec",
    "registerFont",
    "registerFontAsset",
    "registerShaderProgram",
    "setShaderEffect",
    "animateShaderUniform",
    "reload",
    "measurePanel",
    "setTextScale",
];

#[expect(
    clippy::cast_possible_truncation,
    reason = "live node handles are exact numbers in the validated range"
)]
pub(super) fn install_node_check<'js>(ctx: &Ctx<'js>, scene: &Object<'js>) -> rquickjs::Result<()> {
    let check = Function::new(
        ctx.clone(),
        |ctx: Ctx<'js>, value: Value<'js>| -> rquickjs::Result<bool> {
            let host = host_from_ctx(&ctx)?;
            super::super::super::frame::bump(&host.inner().marks.ffi_calls);
            let Some(n) = value
                .as_number()
                .filter(|n| (4294967296.0..9007199254740992.0).contains(n) && n.fract() == 0.0)
            else {
                return Ok(false);
            };
            host.with_current(&ctx, || {
                canvas::check_side_effect(&host, &ctx)?;
                Ok(host
                    .inner()
                    .tree
                    .borrow()
                    .has_node(NodeId::from_raw(n as u64)))
            })
        },
    )?;
    check.set_name("_isNode")?;
    scene.set("_isNode", check)
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "scene geometry crosses from JavaScript f64 to engine f32"
)]
pub(super) fn call<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &str,
    args: &[Value<'js>],
) -> rquickjs::Result<Value<'js>> {
    let inner = host.inner();
    let tree = &inner.tree;
    let node = || scene_node(ctx, args, 0);
    let error = || Exception::throw_message(ctx, &format!("{name} failed"));
    let check = |ok: bool| if ok { Ok(()) } else { Err(error()) };
    let numeric = |index| num(ctx, args, index).map(|n| n as f32);

    match name {
        "parent" | "firstChild" | "nextSibling" => {
            if args.is_empty() {
                return Err(Exception::throw_message(ctx, &format!("{name}(node)")));
            }
            let node = node()?;
            let relative = {
                let tree = tree.borrow();
                match name {
                    "parent" => tree.parent(node),
                    "firstChild" => tree.first_child(node),
                    _ => tree.next_sibling(node),
                }
            }
            .map_err(|_| error())?;
            return node_value(ctx, relative);
        }
        "isText" | "isFocusable" => {
            if name == "isText" {
                require_args(ctx, args, 1, "isText(node)")?;
            }
            let node = node()?;
            let result = {
                let tree = tree.borrow();
                if name == "isText" {
                    tree.is_text(node)
                } else {
                    tree.is_focusable(node)
                }
            };
            return result.map_err(|_| error())?.into_js(ctx);
        }
        "hasNode" => return tree.borrow().has_node(node()?).into_js(ctx),
        "rect" => {
            let node = node()?;
            check(mutation::flush_for_read(host))?;
            let rect = tree.borrow().rect(node).map_err(|_| error())?;
            return Ok(rect_object(ctx, rect)?.into_value());
        }
        "sceneRect" | "visibleSceneRect" => {
            let node = node()?;
            check(mutation::flush_for_read(host))?;
            let tree = tree.borrow();
            let rect = if name == "sceneRect" {
                tree.scene_rect(node)
            } else {
                tree.visible_scene_rect(node)
            };
            return Ok(rect_object(ctx, rect.map_err(|_| error())?)?.into_value());
        }
        "scrollAncestor" => return node_value(ctx, tree.borrow().scroll_ancestor(node()?)),
        "textLength" => {
            let node = node()?;
            check(mutation::flush_for_read(host))?;
            return tree
                .borrow()
                .text_len(node)
                .map_err(|_| error())?
                .into_js(ctx);
        }
        "textGraphemeStep" => {
            let node = node()?;
            let start = unit(ctx, args, 1)?;
            let forward = bool::from_js(ctx, value(ctx, args, 2))?;
            check(mutation::flush_for_read(host))?;
            return tree
                .borrow()
                .text_grapheme_step(node, start, forward)
                .map_err(|_| error())?
                .into_js(ctx);
        }
        "copyTextRange" => {
            let node = node()?;
            let start = unit(ctx, args, 1)?;
            let end = unit(ctx, args, 2)?;
            check(mutation::flush_for_read(host))?;
            return tree
                .borrow()
                .text_plain_copy(node, start, end)
                .map_err(|_| error())?
                .into_js(ctx);
        }
        "setTextInlineBoxes" => {
            let node = node()?;
            let list = Array::from_js(ctx, value(ctx, args, 1))?;
            let mut anchors = Vec::with_capacity(list.len());
            for item in list.iter::<Object<'js>>() {
                let item = item?;
                let child = decode_handle(ctx, item.get::<_, f64>("node")?)?;
                let align = match item.get::<_, Option<String>>("align")?.as_deref() {
                    None | Some("baseline") => crate::text::InlineAlign::Baseline,
                    Some("middle") => crate::text::InlineAlign::Middle,
                    Some("top") => crate::text::InlineAlign::Top,
                    Some("bottom") => crate::text::InlineAlign::Bottom,
                    Some("text-top") => crate::text::InlineAlign::TextTop,
                    Some("text-bottom") => crate::text::InlineAlign::TextBottom,
                    _ => return Err(type_error(ctx, "unknown inline box alignment")),
                };
                anchors.push(crate::tree::InlineAnchor {
                    node: NodeId::from_raw(child),
                    utf16_index: item.get("utf16Index")?,
                    align,
                    alt_text: item.get::<_, Option<String>>("alt")?.unwrap_or_default(),
                });
            }
            mutation::mutate(host, mutation::Mutation::InlineBoxes { id: node, anchors })
                .map_err(|_| error())?;
        }
        "scrollOffset" | "overscroll" => {
            let node = node()?;
            let (x, y) = {
                let tree = tree.borrow();
                if name == "scrollOffset" {
                    tree.scroll_offset(node)
                } else {
                    tree.overscroll(node)
                }
            }
            .map_err(|_| error())?;
            return pair(ctx, ("x", x), ("y", y));
        }
        "metrics" => {
            let (width, height) = tree.borrow().viewport_size();
            let metrics = Object::new(ctx.clone())?;
            metrics.set("width", width)?;
            metrics.set("height", height)?;
            metrics.set(
                "viewInsets",
                super::window_insets(ctx, inner.window_metrics.get().view_insets)?,
            )?;
            return Ok(metrics.into_value());
        }
        "measureText" => {
            let font_size = query_number(numeric(1)?);
            let max_width = query_number(numeric(2)?);
            let text = text_arg(ctx, args, 0)?;
            let color = color(ctx, value(ctx, args, 3))?;
            let size = tree.borrow_mut().measure_text(
                &text,
                font_size,
                max_width,
                color,
                &TextStyle::default(),
            );
            return pair(ctx, ("w", size.width), ("h", size.height));
        }
        "platformName" => return std::env::consts::OS.into_js(ctx),
        "scrollLimits" => {
            let (x, y) = tree.borrow().scroll_limits(node()?);
            return pair(ctx, ("x", x), ("y", y));
        }
        "textOrigin" => {
            let (x, y) = tree.borrow().text_origin(node()?).map_err(|_| error())?;
            return pair(ctx, ("x", x), ("y", y));
        }
        "caretSceneRect" => {
            let rect = tree
                .borrow_mut()
                .caret_scene_rect(node()?, unit(ctx, args, 1)?, boolean(ctx, args, 2)?)
                .map_err(|_| error())?;
            return Ok(rect_object(ctx, rect)?.into_value());
        }
        "caretAt" | "caretAtUnit" => {
            let point = name == "caretAt";
            if point {
                require_args(ctx, args, 3, "caretAt(node, x, y)")?;
            }
            let node = node()?;
            let caret = if point {
                let x = query_number(numeric(1)?);
                let y = query_number(numeric(2)?);
                tree.borrow_mut().caret_at(node, x, y)
            } else {
                let unit = unit(ctx, args, 1)?;
                tree.borrow_mut().caret_at_unit(node, unit)
            }
            .map_err(|_| error())?;
            let out = Object::new(ctx.clone())?;
            if point {
                out.set("unit", caret.unit)?;
            }
            set_rect(
                &out,
                Rect {
                    x: caret.x,
                    y: caret.y,
                    w: caret.w,
                    h: caret.h,
                },
            )?;
            return Ok(out.into_value());
        }
        "wordRange" => {
            let node = node()?;
            let unit = unit(ctx, args, 1)?;
            let (start, end) = tree
                .borrow_mut()
                .word_range(node, unit)
                .map_err(|_| error())?;
            return pair(ctx, ("start", start), ("end", end));
        }
        "isFocusVisible" => {
            return tree
                .borrow()
                .node_state(node()?)
                .map_err(|_| error())?
                .contains(crate::tree::NodeState::FOCUS_VISIBLE)
                .into_js(ctx);
        }
        "focused" => return node_value(ctx, tree.borrow().focused()),
        "pointerPosition" => {
            let (x, y) = tree.borrow().pointer_position();
            return pair(ctx, ("x", x), ("y", y));
        }
        "pointerKind" => {
            return tree
                .borrow()
                .pointer_sample()
                .map_or("mouse", |sample| sample.kind.name())
                .into_js(ctx);
        }
        "pointerId" => {
            return tree
                .borrow()
                .pointer_sample()
                .map_or(0, |sample| sample.pointer.0)
                .to_string()
                .into_js(ctx);
        }
        "textScale" => return inner.text_scale.get().into_js(ctx),
        "reduceMotion" => return inner.reduce_motion.get().into_js(ctx),
        "layerTreeStats" => {
            let (epoch, layers, pictures) = tree.borrow().layer_tree_stats();
            let out = Object::new(ctx.clone())?;
            out.set("epoch", epoch as f64)?;
            out.set("layers", u32::try_from(layers).unwrap_or(u32::MAX))?;
            out.set("pictures", u32::try_from(pictures).unwrap_or(u32::MAX))?;
            return Ok(out.into_value());
        }
        "flingTarget" => {
            let node = node()?;
            let target = tree.borrow().fling_target(node);
            return match target {
                Some((x, y)) => pair(ctx, ("x", x), ("y", y)),
                None => Ok(Value::new_null(ctx.clone())),
            };
        }
        "graphemeIndex" | "graphemeCount" | "graphemeUnit" => {
            let unit = if name == "graphemeCount" {
                0
            } else {
                unit(ctx, args, 1)?
            };
            let text = text_arg(ctx, args, 0)?;
            let result = match name {
                "graphemeIndex" => grapheme_index(&text, unit),
                "graphemeUnit" => grapheme_unit(&text, unit),
                _ => grapheme_count(&text),
            };
            return result.into_js(ctx);
        }
        "selectionRects" => {
            let node = node()?;
            let start = unit(ctx, args, 1)?;
            let end = unit(ctx, args, 2)?;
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
        "copyText" => {
            *inner.clipboard.borrow_mut() = Some(text_arg(ctx, args, 0)?);
        }
        "focus" => check(bridge::focus_node(host, node()?))?,
        "blur" => check(bridge::blur_node(host))?,
        "focusStep" => {
            let direction = match text_arg(ctx, args, 0)?.as_str() {
                "next" => FocusDirection::Next,
                "previous" => FocusDirection::Previous,
                "left" => FocusDirection::Left,
                "right" => FocusDirection::Right,
                "up" => FocusDirection::Up,
                "down" => FocusDirection::Down,
                _ => return Err(Exception::throw_message(ctx, "focus direction")),
            };
            check(bridge::focus_step(host, direction))?;
        }
        "pushFocusScope" => check(bridge::push_focus_scope(host, node()?))?,
        "popFocusScope" => {
            let raw = if args.first().is_none_or(Value::is_undefined) {
                0
            } else {
                node()?.to_raw()
            };
            let active = {
                let mut tree = tree.borrow_mut();
                if raw == 0 {
                    tree.pop_focus_scope()
                } else {
                    tree.remove_focus_scope(NodeId::from_raw(raw))
                }
            };
            return active.into_js(ctx);
        }
        "scrollTo" => {
            let node = node()?;
            let (x, y) = (numeric(1)?, numeric(2)?);
            let (stiffness, damping) = (numeric(3)?, numeric(4)?);
            tree.borrow_mut()
                .scroll_to(
                    node,
                    x,
                    y,
                    (stiffness > 0.0).then_some(stiffness),
                    (damping > 0.0).then_some(damping),
                )
                .map_err(|_| error())?;
        }
        "fling" => {
            let node = node()?;
            let (vx, vy) = (numeric(1)?, numeric(2)?);
            tree.borrow_mut()
                .arm_fling(node, vx, vy)
                .map_err(|_| error())?;
        }
        "stopScroll" => {
            let node = node()?;
            tree.borrow_mut().stop_scroll(node).map_err(|_| error())?;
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
            let Some(track) = bridge::animate(host, node, &prop, values, retarget) else {
                return Err(error());
            };
            host.wants_frame.set(true);
            return (track as f64).into_js(ctx);
        }
        "animateTiming" => {
            let node = node()?;
            let prop = bridge::anim_prop(&text_arg(ctx, args, 1)?)
                .ok_or_else(|| type_error(ctx, "invalid timing property"))?;
            let (mut from, mut to) = (numeric(2)?, numeric(3)?);
            if prop == crate::motion::AnimProp::Opacity {
                from *= 255.0;
                to *= 255.0;
            }
            let duration_ms = num(ctx, args, 4)?;
            let easing = parse_easing(ctx, value(ctx, args, 5))?;
            let delay = Option::<f64>::from_js(ctx, value(ctx, args, 6))?.unwrap_or_default();
            let callback = if value(ctx, args, 7).is_undefined() {
                None
            } else {
                Some(super::saved_function(ctx, args, 7)?)
            };
            let track = tree
                .borrow_mut()
                .animate_timing(
                    node,
                    prop,
                    crate::motion::Tween {
                        from,
                        to,
                        duration_ms,
                        easing,
                    },
                    delay,
                )
                .map_err(|_| error())?;
            if let Some(callback) = callback {
                host.refs.borrow_mut().timing_end.push((track, callback));
            }
            host.wants_frame.set(true);
            return (track.0 as f64).into_js(ctx);
        }
        "animateColor" => {
            let node = node()?;
            let prop = bridge::anim_prop(&text_arg(ctx, args, 1)?)
                .filter(|prop| prop.is_color())
                .ok_or_else(|| type_error(ctx, "invalid color animation property"))?;
            let from = parse_color_arg(ctx, value(ctx, args, 2), node, &tree.borrow())?;
            let to = parse_color_arg(ctx, value(ctx, args, 3), node, &tree.borrow())?;
            let duration_ms = num(ctx, args, 4)?;
            let easing = parse_easing(ctx, value(ctx, args, 5))?;
            let delay = Option::<f64>::from_js(ctx, value(ctx, args, 6))?.unwrap_or_default();
            let callback = if value(ctx, args, 7).is_undefined() {
                None
            } else {
                Some(super::saved_function(ctx, args, 7)?)
            };
            let track = tree
                .borrow_mut()
                .animate_color(node, prop, from, to, duration_ms, easing, delay)
                .map_err(|_| error())?;
            if let Some(callback) = callback {
                host.refs.borrow_mut().timing_end.push((track, callback));
            }
            host.wants_frame.set(true);
            return (track.0 as f64).into_js(ctx);
        }
        "cancelAnimation" => {
            let id = decode_handle(ctx, num(ctx, args, 0)?)?;
            tree.borrow_mut()
                .cancel_motion(crate::scene::CompositorTrackId(id));
            host.wants_frame.set(true);
        }
        "scrollIntoView" => {
            let node = node()?;
            let edge = match int(ctx, args, 1)? {
                1 => ScrollEdge::End,
                2 => ScrollEdge::Nearest,
                _ => ScrollEdge::Start,
            };
            tree.borrow_mut()
                .scroll_into_view(node, edge)
                .map_err(|_| Exception::throw_message(ctx, "scrollIntoView"))?;
        }
        "setPageAnchor" => {
            let id = node()?;
            let page = Option::<u32>::from_js(ctx, value(ctx, args, 1))?;
            tree.borrow_mut()
                .set_page_anchor(id, page)
                .map_err(|_| error())?;
        }
        "observeRect" | "unobserveRect" => {
            let id = node()?;
            if name == "observeRect" {
                tree.borrow_mut().observe_rect(id).map_err(|_| error())?;
            } else {
                tree.borrow_mut().unobserve_rect(id);
            }
        }
        "setAnchor" | "setBoundsLink" => {
            use crate::tree::{
                AnchorAlign, AnchorBoundary, AnchorConstraint, BoundsLink, BoundsLinkMode,
                Constraint, Side,
            };
            let panel = node()?;
            let spec = value(ctx, args, 1);
            let constraint = if spec.is_null() || spec.is_undefined() {
                None
            } else {
                let obj = spec.as_object().ok_or_else(error)?;
                let handle = |key: &str| -> rquickjs::Result<NodeId> {
                    decode_handle(ctx, obj.get(key)?).map(NodeId::from_raw)
                };
                let length = |key: &str, fallback: f32| -> rquickjs::Result<f32> {
                    let n = obj.get::<_, Option<f32>>(key)?.unwrap_or(fallback);
                    if n.is_finite() { Ok(n) } else { Err(error()) }
                };
                if name == "setAnchor" {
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
                    } else if Option::<String>::from_js(ctx, boundary)?.as_deref()
                        == Some("viewport")
                    {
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
                        crate::tree::AnchorTarget::Point { x, y }
                    } else {
                        crate::tree::AnchorTarget::Node(handle("anchor")?)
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
                } else {
                    let mode = match obj.get::<_, Option<String>>("mode")?.as_deref() {
                        Some("underline") => BoundsLinkMode::Underline {
                            height: length("height", 2.0)?.max(0.0),
                            inset_x: length("inset", 0.0)?,
                        },
                        Some("fill") => BoundsLinkMode::Fill {
                            inset: length("inset", 0.0)?,
                        },
                        Some("match-rect") | None => BoundsLinkMode::MatchRect,
                        _ => return Err(error()),
                    };
                    let animate = obj
                        .get::<_, Option<Object>>("animate")?
                        .map(|spring| -> rquickjs::Result<_> {
                            let k: f32 = spring.get("stiffness")?;
                            let d: f32 = spring.get("damping")?;
                            if !k.is_finite() || !d.is_finite() || k <= 0. || d <= 0. {
                                return Err(error());
                            }
                            Ok((k, d))
                        })
                        .transpose()?;
                    Some(Constraint::Bounds(BoundsLink {
                        animate,
                        target: handle("target")?,
                        space: handle("space")?,
                        mode,
                    }))
                }
            };
            let pager = if name == "setBoundsLink" {
                spec.as_object()
                    .map(|obj| obj.get::<_, Option<Object>>("pager"))
                    .transpose()?
                    .flatten()
                    .map(|binding| -> rquickjs::Result<_> {
                        let scroll = decode_handle(ctx, binding.get("node")?)?;
                        let targets: Vec<f64> = binding.get("targets")?;
                        let nodes = targets
                            .into_iter()
                            .map(|id| decode_handle(ctx, id).map(NodeId::from_raw))
                            .collect::<rquickjs::Result<Vec<_>>>()?;
                        Ok((NodeId::from_raw(scroll), nodes))
                    })
                    .transpose()?
            } else {
                None
            };
            let mut tree = tree.borrow_mut();
            tree.set_bounds_pager(panel, pager).map_err(|_| error())?;
            tree.set_constraint(panel, constraint)
                .map_err(|_| error())?;
        }
        "placePanel" => {
            let panel = node()?;
            let anchor = scene_node(ctx, args, 1)?;
            let align = match int(ctx, args, 2)? {
                1 => PanelAlign::BelowEnd,
                2 => PanelAlign::BelowCenter,
                3 => PanelAlign::AboveStart,
                _ => PanelAlign::BelowStart,
            };
            tree.borrow_mut()
                .place_panel(panel, anchor, align)
                .map_err(|_| error())?;
        }
        "textEdit" => {
            require_args(ctx, args, 2, "textEdit(node, op, text)")?;
            let node = node()?;
            let op = int(ctx, args, 1)?;
            let text = optional_text(ctx, args, 2)?.unwrap_or_default();
            let edited = nodes::text_edit(inner, node, op, text).ok_or_else(error)?;
            return editing_value(ctx, edited);
        }
        "textCommand" => {
            require_args(ctx, args, 2, "textCommand(node, name, extra)")?;
            let extra = optional_text(ctx, args, 2)?.unwrap_or_default();
            let node = node()?;
            let command = text_arg(ctx, args, 1)?;
            let record_undo = boolean(ctx, args, 3)?;
            let edited =
                nodes::text_command(inner, node, &command, extra, record_undo).ok_or_else(error)?;
            return editing_value(ctx, edited);
        }
        "setImeEnabled" => {
            let shown = boolean(ctx, args, 0)?;
            let mut ime = inner.ime.borrow_mut();
            ime.shown = shown;
            ime.dirty = true;
        }
        "setImeText" => bridge::set_ime_text(inner, &text_arg(ctx, args, 0)?),
        "setHitSlop" => {
            let node = node()?;
            let value = value(ctx, args, 1);
            let edges = if let Some(object) = value.as_object() {
                let edge = |name| -> rquickjs::Result<f32> {
                    Ok(object.get::<_, Option<f32>>(name)?.unwrap_or_default())
                };
                [edge("top")?, edge("right")?, edge("bottom")?, edge("left")?]
            } else {
                [Option::<f32>::from_js(ctx, value)?.unwrap_or_default(); 4]
            };
            tree.borrow_mut()
                .set_hit_slop(node, edges)
                .map_err(|_| error())?;
        }
        "setBlurOnOutsideTap" => {
            let enabled = boolean(ctx, args, 0)?;
            tree.borrow_mut().set_blur_on_outside_tap(enabled);
        }
        "setImeConfig" => {
            use crate::session::{AutoCapitalize, ImeOptions, TextInputAction};

            let keyboard = nodes::keyboard_type(int(ctx, args, 0)?);
            let action = TextInputAction::from_code(int(ctx, args, 1)?);
            let mut options = ImeOptions::for_keyboard(keyboard);
            if let Some(data) = value(ctx, args, 2).as_object() {
                options.multiline = data
                    .get::<_, Option<bool>>("multiline")?
                    .unwrap_or(options.multiline);
                options.secure = data
                    .get::<_, Option<bool>>("secure")?
                    .unwrap_or(options.secure);
                options.autocorrect = data
                    .get::<_, Option<bool>>("autocorrect")?
                    .unwrap_or(options.autocorrect && !options.secure);
                options.spellcheck = data
                    .get::<_, Option<bool>>("spellcheck")?
                    .unwrap_or(options.spellcheck && !options.secure);
                let capitalization = data.get::<_, Option<String>>("autocapitalize")?;
                options.autocapitalize = match capitalization.as_deref() {
                    Some("none") => AutoCapitalize::None,
                    Some("sentences") => AutoCapitalize::Sentences,
                    Some("words") => AutoCapitalize::Words,
                    Some("characters") => AutoCapitalize::Characters,
                    None if options.secure => AutoCapitalize::None,
                    None => options.autocapitalize,
                    Some(_) => return Err(type_error(ctx, "invalid autocapitalize value")),
                };
            }
            let mut ime = inner.ime.borrow_mut();
            ime.state.keyboard = keyboard;
            ime.state.action = action;
            ime.state.options = options;
            ime.dirty = true;
        }
        "setImeState" => {
            if let Some(text) = optional_text(ctx, args, 0)? {
                let selection = (unit(ctx, args, 1)?, unit(ctx, args, 2)?);
                let composing = (int(ctx, args, 3)?, int(ctx, args, 4)?);
                let caret = Rect {
                    x: numeric(5)?,
                    y: numeric(6)?,
                    w: numeric(7)?,
                    h: numeric(8)?,
                };
                check(bridge::set_ime_state(
                    inner, &text, selection, composing, caret,
                ))?;
            } else {
                bridge::hide_ime(inner);
            }
        }
        "setSemantics" => {
            require_args(ctx, args, 2, "setSemantics(node, role)")?;
            let node = node()?;
            let hint = semantics_hint(ctx, args)?;
            tree.borrow_mut()
                .set_semantics(node, hint)
                .map_err(|_| error())?;
        }
        "setPlatformView" => {
            let kind = optional_text(ctx, args, 1)?.unwrap_or_default();
            if kind.contains('\0') {
                return Err(type_error(ctx, "Invalid platform view kind"));
            }
            let path = optional_text(ctx, args, 2)?;
            let node = node()?;
            tree.borrow_mut()
                .set_platform_view_with_path(node, &kind, path.as_deref())
                .map_err(|_| error())?;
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
            tree.borrow_mut()
                .set_recognizers(node, set)
                .map_err(|_| Exception::throw_message(ctx, "setRecognizers"))?;
        }
        "setGestureRelations" => {
            require_args(ctx, args, 2, "setGestureRelations(scopeNode, relations)")?;
            let scope = node()?;
            let raw = value(ctx, args, 1);
            let relations = parse_gesture_relations(ctx, &raw)?;
            tree.borrow_mut()
                .set_gesture_relations(scope, relations)
                .map_err(|_| Exception::throw_message(ctx, "invalid gesture relations"))?;
        }
        "setScrollPhysics" => {
            require_args(
                ctx,
                args,
                10,
                "setScrollPhysics(node, tau, mode, stiffness, damping, factor, snapX, alignX, snapY, alignY)",
            )?;
            let node = node()?;
            let physics = scroll_physics(ctx, args)?;
            tree.borrow_mut()
                .set_scroll_physics(node, physics)
                .map_err(|_| error())?;
        }
        "setScrollChainMode" => {
            require_args(
                ctx,
                args,
                2,
                "setScrollChainMode(node, mode, min?, max?, axis?)",
            )?;
            let node = node()?;
            let mode_name = text_arg(ctx, args, 1)?;
            let mode = match mode_name.as_str() {
                "default" => crate::tree::ScrollChainMode::Default,
                "none" => crate::tree::ScrollChainMode::None,
                "preScroll" => {
                    let min = if args.len() > 2 {
                        num(ctx, args, 2)? as f32
                    } else {
                        0.0
                    };
                    let max = if args.len() > 3 {
                        num(ctx, args, 3)? as f32
                    } else {
                        0.0
                    };
                    let axis = match optional_text(ctx, args, 4)?.as_deref() {
                        Some("x") | Some("horizontal") => crate::motion::ScrollAxis::Horizontal,
                        Some("both") => crate::motion::ScrollAxis::Both,
                        _ => crate::motion::ScrollAxis::Vertical,
                    };
                    crate::tree::ScrollChainMode::PreScroll { min, max, axis }
                }
                _ => return Err(type_error(ctx, "unknown scroll chain mode")),
            };
            tree.borrow_mut()
                .set_scroll_chain_mode(node, mode)
                .map_err(|_| error())?;
        }
        "setLayoutSpec" => {
            require_args(ctx, args, 2, "setLayoutSpec(node, spec)")?;
            let node = node()?;
            let raw = value(ctx, args, 1);
            let spec = if raw.is_null() || raw.is_undefined() {
                None
            } else {
                let obj = raw
                    .into_object()
                    .ok_or_else(|| Exception::throw_type(ctx, "layout spec must be an object"))?;
                let kind: String = obj
                    .get("kind")
                    .map_err(|_| Exception::throw_type(ctx, "layout spec requires kind"))?;
                match kind.as_str() {
                    "masonry" => {
                        let columns: f64 = obj.get("columns").map_err(|_| {
                            Exception::throw_type(ctx, "masonry layout requires columns")
                        })?;
                        let cap = crate::tree::MAX_MASONRY_COLUMNS;
                        if !(1.0..=f64::from(cap)).contains(&columns) || columns.fract() != 0.0 {
                            return Err(Exception::throw_range(
                                ctx,
                                &format!("masonry columns must be an integer in 1..={cap}"),
                            ));
                        }
                        let column_gap = match obj.get::<_, Option<f32>>("columnGap") {
                            Ok(Some(v)) => v,
                            Ok(None) => 0.0,
                            Err(_) => {
                                return Err(Exception::throw_type(
                                    ctx,
                                    "columnGap must be a number",
                                ));
                            }
                        };
                        let row_gap = match obj.get::<_, Option<f32>>("rowGap") {
                            Ok(Some(v)) => v,
                            Ok(None) => 0.0,
                            Err(_) => {
                                return Err(Exception::throw_type(ctx, "rowGap must be a number"));
                            }
                        };
                        Some(crate::tree::LayoutSpec::Masonry {
                            columns: columns as u32,
                            column_gap,
                            row_gap,
                        })
                    }
                    _ => {
                        return Err(Exception::throw_type(ctx, "unsupported layout spec kind"));
                    }
                }
            };
            tree.borrow_mut()
                .set_layout_spec(node, spec)
                .map_err(|_| error())?;
        }
        "registerFont" => {
            require_args(ctx, args, 2, "registerFont(family, bytes)")?;
            let family = text_arg(ctx, args, 0)?;
            let bytes = read_bytes(ctx, &value(ctx, args, 1))?.unwrap_or_default();
            inner
                .fonts
                .borrow_mut()
                .enqueue(family, bytes.into())
                .map_err(|()| error())?;
        }
        "registerFontAsset" => {
            require_args(ctx, args, 2, "registerFontAsset(family, asset_uri)")?;
            let family = text_arg(ctx, args, 0)?;
            let source = text_arg(ctx, args, 1)?;
            let relative = source
                .strip_prefix("asset:")
                .ok_or_else(|| type_error(ctx, "font requires a packaged asset URI"))?;
            let relative = crate::session::document_relative(relative)
                .map_err(|message| type_error(ctx, &message))?;
            if !(relative.ends_with(".ttf") || relative.ends_with(".otf")) {
                return Err(type_error(ctx, "expected a TTF or OTF asset"));
            }
            let read = inner
                .config
                .asset_reader
                .as_ref()
                .ok_or_else(|| type_error(ctx, "the host has no packaged asset reader"))?;
            let bytes = read(&relative, crate::text::MAX_APP_FONT_BYTES).map_err(|message| {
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
            let id = tree
                .borrow_mut()
                .register_shader_program(&source, clock)
                .map_err(|error| type_error(ctx, &error.to_string()))?;
            return (id.0 as f64).into_js(ctx);
        }
        "setShaderEffect" => {
            let node = node()?;
            let effect = shader_effect(ctx, args)?;
            tree.borrow_mut()
                .set_shader_effect(node, effect)
                .map_err(|error| type_error(ctx, &error.to_string()))?;
        }
        "animateShaderUniform" => {
            let node = node()?;
            let index = u8::try_from(decode_handle(ctx, num(ctx, args, 1)?)?)
                .map_err(|_| type_error(ctx, "invalid shader uniform index"))?;
            let target = numeric(2)?;
            let duration = num(ctx, args, 3)?;
            let easing = match Option::<String>::from_js(ctx, value(ctx, args, 4))?.as_deref() {
                None | Some("ease-in-out") => Easing::EaseInOut,
                Some("linear") => Easing::Linear,
                _ => return Err(type_error(ctx, "unknown shader uniform easing")),
            };
            tree.borrow_mut()
                .animate_shader_uniform(node, index, target, duration, easing)
                .map_err(|error| type_error(ctx, &error.to_string()))?;
            host.wants_frame.set(true);
        }
        "reload" => {
            if !boolean(ctx, args, 0)? {
                return Err(Exception::throw_message(ctx, "reload(source)"));
            }
            let source = text_arg(ctx, args, 0)?;
            check(!source.is_empty())?;
            inner.reloads.borrow_mut().push(source);
        }
        "measurePanel" => {
            let node = node()?;
            let mode = int(ctx, args, 1)?;
            let (width, height) = (numeric(2)?, numeric(3)?);
            let space = match mode {
                0 => SubtreeSpace::MaxContent,
                1 => SubtreeSpace::CappedMax(width),
                2 => SubtreeSpace::Definite {
                    width,
                    height: height.is_finite().then_some(height),
                },
                _ => return Err(error()),
            };
            let (width, height) = tree
                .borrow_mut()
                .measure_panel(node, space)
                .map_err(|_| error())?;
            return pair(ctx, ("w", width), ("h", height));
        }
        "setTextScale" => {
            let scale = numeric(0)?;
            inner.text_scale.set(scale);
            tree.borrow_mut()
                .set_text_scale(scale)
                .map_err(|_| error())?;
        }
        _ => return Err(type_error(ctx, "unknown scene operation")),
    }
    Ok(Value::new_undefined(ctx.clone()))
}

fn shader_effect<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
) -> rquickjs::Result<Option<ShaderEffect>> {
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
        Some(array) if array.len() <= MAX_SHADER_UNIFORM_BYTES => {
            Arc::from(read_bytes(ctx, array.as_value())?.unwrap_or_default())
        }
        Some(_) => {
            return Err(type_error(
                ctx,
                "shader uniform data exceeds the byte limit",
            ));
        }
    };
    let textures = match Option::<Array>::from_js(ctx, value(ctx, args, 3))? {
        None => Arc::from([]),
        Some(array) if array.len() <= MAX_SHADER_TEXTURES => Arc::from(
            array
                .iter::<String>()
                .map(|source| source.map(Arc::<str>::from))
                .collect::<rquickjs::Result<Vec<_>>>()?,
        ),
        Some(_) => return Err(type_error(ctx, "shader texture count exceeds the limit")),
    };
    Ok(Some(ShaderEffect {
        shader,
        uniforms,
        textures,
    }))
}

fn require_args(
    ctx: &Ctx<'_>,
    args: &[Value<'_>],
    count: usize,
    message: &str,
) -> rquickjs::Result<()> {
    if args.len() < count {
        Err(Exception::throw_message(ctx, message))
    } else {
        Ok(())
    }
}

fn scene_node<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> rquickjs::Result<NodeId> {
    decode_handle(ctx, num(ctx, args, index)?).map(NodeId::from_raw)
}

fn node_value<'js>(ctx: &Ctx<'js>, node: Option<NodeId>) -> rquickjs::Result<Value<'js>> {
    (node.map_or(0, NodeId::to_raw) as f64).into_js(ctx)
}

fn int<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> rquickjs::Result<i32> {
    Coerced::<i32>::from_js(ctx, value(ctx, args, index)).map(|number| number.0)
}

fn unit<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> rquickjs::Result<u32> {
    Ok(u32::try_from(int(ctx, args, index)?).unwrap_or_default())
}

fn query_number(number: f32) -> f32 {
    if number.is_nan() || number == 0.0 {
        0.0
    } else {
        number
    }
}

fn text<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<String> {
    if value.is_symbol() {
        // Explicit String(symbol) is valid even though implicit coercion throws.
        return ctx.globals().get::<_, Function>("String")?.call((value,));
    }
    Coerced::<String>::from_js(ctx, value).map(|text| text.0)
}

fn text_arg<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> rquickjs::Result<String> {
    text(ctx, value(ctx, args, index))
}

fn optional_text<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
    index: usize,
) -> rquickjs::Result<Option<String>> {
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
) -> rquickjs::Result<Value<'js>> {
    let out = Object::new(ctx.clone())?;
    out.set(first, a)?;
    out.set(second, b)?;
    Ok(out.into_value())
}

fn set_rect(out: &Object<'_>, rect: Rect) -> rquickjs::Result<()> {
    out.set("x", rect.x)?;
    out.set("y", rect.y)?;
    out.set("w", rect.w)?;
    out.set("h", rect.h)
}

fn rect_object<'js>(ctx: &Ctx<'js>, rect: Rect) -> rquickjs::Result<Object<'js>> {
    let out = Object::new(ctx.clone())?;
    set_rect(&out, rect)?;
    Ok(out)
}

fn editing_value<'js>(ctx: &Ctx<'js>, edited: TextEditingValue) -> rquickjs::Result<Value<'js>> {
    let out = Object::new(ctx.clone())?;
    out.set("text", edited.text)?;
    out.set("start", edited.selection.base)?;
    out.set("end", edited.selection.extent)?;
    Ok(out.into_value())
}

fn color<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<[u8; 4]> {
    let invalid = || type_error(ctx, "bad color");
    let mut rgba = [0, 0, 0, 255];
    if let Some(text) = value.as_string() {
        let text = text.to_string()?;
        let hex = text.strip_prefix('#').unwrap_or(&text);
        if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let (channels, _) = hex.as_bytes().as_chunks::<2>();
        for (channel, digits) in rgba.iter_mut().zip(channels) {
            let digits = std::str::from_utf8(digits).map_err(|_| invalid())?;
            *channel = u8::from_str_radix(digits, 16).map_err(|_| invalid())?;
        }
    } else {
        let invalid_length = || Exception::throw_message(ctx, "color must be [r,g,b,a]");
        let object = value.as_object().ok_or_else(invalid_length)?;
        if object.get::<_, Value>("length")?.as_number() != Some(4.0) {
            return Err(invalid_length());
        }
        for (index, channel) in (0u32..4).zip(&mut rgba) {
            let coerced: Coerced<i32> = object.get(index)?;
            *channel = u8::try_from(coerced.0).map_err(|_| invalid())?;
        }
    }
    Ok(rgba)
}

fn property<'js>(ctx: &Ctx<'js>, value: &Value<'js>, key: &str) -> rquickjs::Result<Value<'js>> {
    value.as_object().map_or_else(
        || Ok(Value::new_undefined(ctx.clone())),
        |object| object.get(key),
    )
}

fn string_property<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
    key: &str,
) -> rquickjs::Result<Option<String>> {
    property(ctx, value, key)?
        .as_string()
        .map(|text| text.to_string())
        .transpose()
}

fn semantics_hint<'js>(ctx: &Ctx<'js>, args: &[Value<'js>]) -> rquickjs::Result<SemanticsHint> {
    let hint = value(ctx, args, 11);
    let autofill = property(ctx, &hint, "autofill")?;
    let autofill_kind = match string_property(ctx, &autofill, "hint")?.as_deref() {
        Some("username") => Some("username"),
        Some("password") => Some("password"),
        Some("newUsername") => Some("newUsername"),
        Some("newPassword") => Some("newPassword"),
        Some("emailAddress") => Some("emailAddress"),
        _ => None,
    };
    let autofill = if let Some(hint) = autofill_kind {
        let value = property(ctx, &autofill, "value")?;
        let value = if value.is_null() || value.is_undefined() {
            String::new()
        } else {
            text(ctx, value)?
        };
        Some(AutofillField { hint, value })
    } else {
        None
    };
    let label = |index| -> rquickjs::Result<Option<String>> {
        if !boolean(ctx, args, index)? {
            return Ok(None);
        }
        let text = text_arg(ctx, args, index)?;
        Ok((!text.is_empty()).then_some(text))
    };
    let optional_int = |index| -> rquickjs::Result<i32> {
        if args.get(index).is_none_or(Value::is_undefined) {
            Ok(-1)
        } else {
            int(ctx, args, index)
        }
    };
    let password = property(ctx, &hint, "password")?.as_bool() == Some(true);
    let selection = u32::try_from(optional_int(5)?)
        .ok()
        .zip(u32::try_from(optional_int(6)?).ok())
        .filter(|(start, end)| start <= end);
    let (order, live) = if hint.is_object() && !hint.is_function() {
        let order = property(ctx, &hint, "order")?;
        let order = if order.is_null() || order.is_undefined() {
            None
        } else {
            Some(Coerced::<i32>::from_js(ctx, order)?.0)
        };
        let live = match string_property(ctx, &hint, "live")?.as_deref() {
            Some("off") => Some(LiveRegion::Off),
            Some("polite") => Some(LiveRegion::Polite),
            Some("assertive") => Some(LiveRegion::Assertive),
            _ => None,
        };
        (order, live)
    } else {
        (None, None)
    };
    Ok(SemanticsHint {
        role: bridge::role_of(int(ctx, args, 1)?),
        label: label(2)?,
        value: if password { None } else { label(3)? },
        checked: bridge::tri_state(optional_int(4)?),
        selection,
        disabled: bridge::tri_state(optional_int(7)?),
        editable: bridge::tri_state(optional_int(8)?),
        read_only: bridge::tri_state(optional_int(9)?),
        password,
        description: label(10)?,
        autofill,
        order,
        live,
    })
}

pub(super) fn pointer_mask(ctx: &Ctx<'_>, name: Option<&str>) -> rquickjs::Result<PointerMask> {
    match name {
        None | Some("all") => Ok(PointerMask::ALL),
        Some("non-touch") => Ok(PointerMask::NON_TOUCH),
        Some("touch") => Ok(PointerMask::TOUCH),
        _ => Err(type_error(ctx, "unknown pointer mask")),
    }
}

fn parse_recognizer_kind<'js>(
    ctx: &Ctx<'js>,
    kind: &str,
) -> rquickjs::Result<GestureRecognizerKind> {
    match kind {
        "tap" => Ok(GestureRecognizerKind::Tap),
        "doubleTap" => Ok(GestureRecognizerKind::DoubleTap),
        "longPress" => Ok(GestureRecognizerKind::LongPress),
        "drag" => Ok(GestureRecognizerKind::Drag),
        "scroll" => Ok(GestureRecognizerKind::Scroll),
        "swipe" => Ok(GestureRecognizerKind::Swipe),
        "rotate" => Ok(GestureRecognizerKind::Rotate),
        _ => Err(type_error(ctx, "unknown gesture recognizer kind")),
    }
}

fn parse_recognizer_ref<'js>(
    ctx: &Ctx<'js>,
    value: &Value<'js>,
) -> rquickjs::Result<RecognizerRef> {
    let obj = value
        .as_object()
        .ok_or_else(|| type_error(ctx, "recognizer ref must be an object"))?;
    let raw: f64 = obj
        .get("node")
        .map_err(|_| type_error(ctx, "recognizer ref requires node"))?;
    let node = NodeId::from_raw(decode_handle(ctx, raw)?);
    let kind_str: String = obj
        .get("kind")
        .map_err(|_| type_error(ctx, "recognizer ref requires kind"))?;
    Ok(RecognizerRef {
        node,
        kind: parse_recognizer_kind(ctx, &kind_str)?,
    })
}

fn parse_gesture_relations<'js>(
    ctx: &Ctx<'js>,
    raw: &Value<'js>,
) -> rquickjs::Result<Vec<GestureRelation>> {
    if raw.is_null() || raw.is_undefined() {
        return Ok(Vec::new());
    }
    let arr = raw
        .as_array()
        .ok_or_else(|| type_error(ctx, "gesture relations must be an array"))?;
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr.iter::<Value<'_>>() {
        let item = entry?;
        let obj = item
            .as_object()
            .ok_or_else(|| type_error(ctx, "gesture relation entry must be an object"))?;
        let rel_type: String = obj
            .get("type")
            .map_err(|_| type_error(ctx, "gesture relation requires type"))?;
        let rel = match rel_type.as_str() {
            "simultaneous" => GestureRelation::Simultaneous(
                parse_recognizer_ref(ctx, &obj.get::<_, Value<'_>>("a")?)?,
                parse_recognizer_ref(ctx, &obj.get::<_, Value<'_>>("b")?)?,
            ),
            "exclusive" => GestureRelation::Exclusive(
                parse_recognizer_ref(ctx, &obj.get::<_, Value<'_>>("a")?)?,
                parse_recognizer_ref(ctx, &obj.get::<_, Value<'_>>("b")?)?,
            ),
            "requireFailure" => {
                let dep = obj
                    .get::<_, Value<'_>>("dependent")
                    .or_else(|_| obj.get::<_, Value<'_>>("a"))?;
                let tgt = obj
                    .get::<_, Value<'_>>("target")
                    .or_else(|_| obj.get::<_, Value<'_>>("b"))?;
                GestureRelation::RequireFailure {
                    dependent: parse_recognizer_ref(ctx, &dep)?,
                    target: parse_recognizer_ref(ctx, &tgt)?,
                }
            }
            _ => return Err(type_error(ctx, "unknown gesture relation type")),
        };
        out.push(rel);
    }
    Ok(out)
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

fn recognizers<'js>(ctx: &Ctx<'js>, spec: &Value<'js>) -> rquickjs::Result<RecognizerSet> {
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
                let mut mask = SwipeDirection::empty();
                for entry in arr.iter::<String>() {
                    if let Some(flag) = swipe_direction_word(&entry?) {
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

#[expect(
    clippy::cast_possible_truncation,
    reason = "JavaScript numbers decode to scroll physics fields"
)]
fn scroll_physics<'js>(ctx: &Ctx<'js>, args: &[Value<'js>]) -> rquickjs::Result<ScrollPhysics> {
    let numeric = |index| num(ctx, args, index).map(|n| n as f32);
    let optional = |index| -> rquickjs::Result<f64> {
        if boolean(ctx, args, index)? {
            num(ctx, args, index)
        } else {
            Ok(0.0)
        }
    };
    let tau = f64::from(numeric(1)?);
    let mode = int(ctx, args, 2)?;
    let stiffness = numeric(3)?;
    let damping = numeric(4)?;
    let factor = numeric(5)?;
    let snap_x = nodes::snap_grid(numeric(6)?, int(ctx, args, 7)?);
    let snap_y = nodes::snap_grid(numeric(8)?, int(ctx, args, 9)?);
    let accept = ScrollAccept::from_code(optional(10)? as i32);
    let decay = if optional(11)? as i32 == 1 {
        Decay::Rate(tau)
    } else {
        Decay::Tau(tau)
    };
    let snap_stiffness = optional(12)? as f32;
    let snap_damping = optional(13)? as f32;
    let band = if optional(14)? as i32 == 1 {
        Band::Curve {
            c: factor,
            max_dimension: None,
        }
    } else {
        Band::Linear { factor }
    };
    Ok(ScrollPhysics {
        decay,
        band,
        overscroll: if mode == 1 {
            OverscrollMode::Clamp
        } else {
            OverscrollMode::RubberBand
        },
        overscroll_stiffness: stiffness,
        overscroll_damping: damping,
        overscroll_factor: factor,
        snap_stiffness,
        snap_damping,
        snap_x,
        snap_y,
        accept,
    })
}

fn parse_easing<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<Easing> {
    if value.is_undefined() {
        return Ok(Easing::EaseInOut);
    }
    if value.is_array() {
        let data = Array::from_js(ctx, value)?;
        if data.len() != 4 {
            return Err(type_error(
                ctx,
                "Bezier easing requires four control coordinates",
            ));
        }
        return Ok(Easing::CubicBezier([
            data.get(0)?,
            data.get(1)?,
            data.get(2)?,
            data.get(3)?,
        ]));
    }
    match String::from_js(ctx, value)?.as_str() {
        "linear" => Ok(Easing::Linear),
        "ease-in" => Ok(Easing::EaseIn),
        "ease-out" => Ok(Easing::EaseOut),
        "ease-in-out" => Ok(Easing::EaseInOut),
        _ => Err(type_error(ctx, "invalid easing")),
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "packed RGBA range and integrality are verified before cast"
)]
fn parse_color_arg<'js>(
    ctx: &Ctx<'js>,
    value: Value<'js>,
    node: NodeId,
    tree: &crate::tree::Tree,
) -> rquickjs::Result<[u8; 4]> {
    if value.is_number() {
        let packed = f64::from_js(ctx, value)?;
        if !(0.0..=f64::from(u32::MAX)).contains(&packed) || packed.fract() != 0.0 {
            return Err(type_error(ctx, "expected a packed RGBA integer"));
        }
        return Ok((packed as u32).to_be_bytes());
    }
    let decoded = super::decode_style(ctx, value, 0, &mut 0)?;
    let decls = crate::style::codec::declarations("color", &decoded)
        .map_err(|err| type_error(ctx, &err.to_string()))?;
    let Some(crate::style::Declaration::Set(crate::style::Property::Color(paint_color))) =
        decls.first()
    else {
        return Err(type_error(ctx, "expected a color value"));
    };
    let env = tree.effective_style_env(node);
    env.resolve_color(paint_color)
        .map_err(|err| type_error(ctx, &err.to_string()))
}

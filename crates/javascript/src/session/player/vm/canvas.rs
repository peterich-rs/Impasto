//! Screen canvas session. One paint turn re-records every invalidated canvas
//! after the final layout and installs the result with `SetCanvas`.
//!
//! Path2D and gradients charge the session budget directly. The active recorder
//! borrows that budget for the draw and refunds on drop. JavaScript values are
//! not dropped while the session `RefCell` is borrowed.

use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use super::js::{self, Array, Ctx, FromJs, Function, IntoJs, Object, Rest, TypedArray, Value};
use super::kernel::{ClassBuilder, ClassToken, GcRoot, InstanceHandle};
use super::reactive;
use super::{Host, Inner, exception_text, host_from_ctx, type_error};
use impasto::ui::tree::ops::Op;

mod controller;
mod draw_context;
mod gradient;
mod offscreen;
mod path;
mod pattern;

use impasto::ui::canvas::{
    CanvasError, CanvasErrorCode, CanvasSize, Deadline, FillRule, Gradient, LineCap, LineJoin,
    PaintEnv, Path2D, Pattern, Recorder, TextAlign, TextBaseline, TextDirection,
};
use impasto::ui::scene::{CanvasComposite, CanvasOp, PatternRepeat};
use impasto::ui::tree::NodeId;

use super::super::frame::elapsed_ms;
use controller::Controller;
use draw_context::DrawContext;
use gradient::{cloned_gradient, spawn_gradient};
use path::{cloned_path, is_path};
use pattern::{cloned_pattern, spawn_pattern};

const PATH_NEW: usize = 256;
const PATH_STEP: usize = 64;
const GRADIENT_NEW: usize = 128;
const PATTERN_NEW: usize = 128;
const STOP_STEP: usize = 32;
const MAX_PENDING: usize = 32;

fn binding_index(index: u32) -> usize {
    usize::try_from(index).unwrap_or(usize::MAX)
}

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::session::player) struct CanvasStats {
    pub(in crate::session::player) record_ms: f64,
    pub(in crate::session::player) prepare_ms: f64,
    pub(in crate::session::player) ops: u32,
    pub(in crate::session::player) segments: u32,
    pub(in crate::session::player) redraws: u32,
    pub(in crate::session::player) callbacks: u32,
    pub(in crate::session::player) preparations: u32,
    pub(in crate::session::player) reused: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Snap {
    width: f32,
    height: f32,
    ratio: f32,
    scale: f32,
    reduce: bool,
    rtl: bool,
    hidden: bool,
    present: bool,
    offscreen: bool,
}

struct Binding {
    generation: u32,
    node: u64,
    owner: Option<reactive::Owner>,
    revision: Option<GcRoot>,
    alive: bool,
    pending: bool,
    geometry_epoch: Option<(u64, bool)>,
    defer_when_offscreen: bool,
    snap: Snap,
    serial: f64,
    draw: Option<GcRoot>,
    on_error: Option<GcRoot>,
}

#[derive(Clone)]
pub(super) struct Labels {
    pub(super) fill: PaintLabel,
    pub(super) stroke: PaintLabel,
    pub(super) font: PaintLabel,
}

impl Labels {
    pub(super) fn fresh() -> Self {
        Self {
            fill: PaintLabel::Default("#000000"),
            stroke: PaintLabel::Default("#000000"),
            font: PaintLabel::Default("10px Sans"),
        }
    }
}

pub(super) struct ActiveDraw {
    pub(super) index: u32,
    pub(super) generation: u32,
    pub(super) epoch: u64,
    pub(super) node: u64,
    pub(super) deadline: Deadline,
    pub(super) recorder: Recorder,
    pub(super) labels: Labels,
    pub(super) stack: Vec<Labels>,
}

struct PendingError {
    index: u32,
    generation: u32,
    code: String,
    api: Option<String>,
    message: String,
}

struct Bump {
    index: u32,
    generation: u32,
    revision: GcRoot,
    serial: f64,
}

pub(in crate::session::player) struct CanvasSession {
    bindings: Vec<Binding>,
    free: Vec<u32>,
    active: Option<ActiveDraw>,
    recorder: Option<Recorder>,
    epoch: u64,
    stop: bool,
    retried: bool,
    closed: bool,
    blocked: bool,
    pending_errors: Vec<PendingError>,
    deadline: Deadline,
    stats: CanvasStats,
    parked: Vec<Labels>,
}

impl CanvasSession {
    pub(in crate::session::player) fn new() -> Self {
        Self {
            bindings: Vec::new(),
            free: Vec::new(),
            active: None,
            recorder: None,
            epoch: 0,
            stop: false,
            retried: false,
            closed: false,
            blocked: false,
            pending_errors: Vec::new(),
            deadline: Deadline::after(Duration::from_millis(128)),
            stats: CanvasStats::default(),
            parked: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub(super) enum PaintLabel {
    Default(&'static str),
    Authored(GcRoot),
}

impl PaintLabel {
    fn restore<'js>(self, ctx: &Ctx<'js>) -> js::Result<Value<'js>> {
        match self {
            Self::Default(text) => text.into_js(ctx),
            Self::Authored(value) => value.restore(ctx),
        }
    }
}

fn code_name(code: CanvasErrorCode) -> &'static str {
    match code {
        CanvasErrorCode::InvalidArgument => "InvalidArgument",
        CanvasErrorCode::LimitExceeded => "LimitExceeded",
        CanvasErrorCode::ContextClosed => "ContextClosed",
        CanvasErrorCode::DrawSideEffect => "DrawSideEffect",
        CanvasErrorCode::AsyncDraw => "AsyncDraw",
        CanvasErrorCode::TextUnavailable => "TextUnavailable",
        CanvasErrorCode::Unsupported => "Unsupported",
        CanvasErrorCode::Interrupted => "Interrupted",
    }
}

fn closed_error() -> CanvasError {
    CanvasError::new(
        CanvasErrorCode::ContextClosed,
        "canvas",
        "canvas context is closed",
    )
}

fn side_effect_error() -> CanvasError {
    CanvasError::new(
        CanvasErrorCode::DrawSideEffect,
        "canvas",
        "draw cannot change the scene or reactive graph",
    )
}

fn raise(ctx: &Ctx<'_>, error: &CanvasError) -> js::Error {
    if error.code == CanvasErrorCode::Interrupted {
        mark_interrupted(ctx);
    }
    let object = match Object::new(ctx.clone()) {
        Ok(object) => object,
        Err(error) => return error,
    };
    if object.set("name", "CanvasError").is_err()
        || object.set("code", code_name(error.code)).is_err()
        || object.set("message", error.message.as_str()).is_err()
    {
        return type_error(ctx, &error.message);
    }
    if let Some(api) = error.api {
        let _ = object.set("api", api);
    }
    ctx.throw(object.into_value())
}

fn mark_interrupted(ctx: &Ctx<'_>) {
    let Ok(host) = host_from_ctx(ctx) else {
        return;
    };
    let mut session = host.inner().canvas.borrow_mut();
    let slot = session
        .active
        .as_ref()
        .map(|active| (active.index, active.generation));
    session.stop = true;
    if let Some((index, generation)) = slot
        && let Some(binding) = session.bindings.get_mut(binding_index(index))
        && binding.generation == generation
    {
        binding.pending = true;
    }
}

pub(super) fn with_js_str<R>(
    ctx: &Ctx<'_>,
    value: &Value<'_>,
    f: impl FnOnce(&str) -> R,
) -> js::Result<Option<R>> {
    if !value.is_string() {
        return Ok(None);
    }
    super::kernel::with_string(ctx, value, f).map(Some)
}

fn numbers<const N: usize>(args: &[Value<'_>], api: &'static str) -> Result<[f64; N], CanvasError> {
    if args.len() < N {
        return Err(CanvasError::argument(api, "missing numeric argument"));
    }
    let mut out = [0.0; N];
    for (output, value) in out.iter_mut().zip(args) {
        *output = value
            .as_number()
            .ok_or_else(|| CanvasError::argument(api, "expected a number"))?;
    }
    Ok(out)
}

fn optional_bool(value: Option<&Value<'_>>, api: &'static str) -> Result<bool, CanvasError> {
    match value {
        None => Ok(false),
        Some(value) if value.is_undefined() || value.is_null() => Ok(false),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| CanvasError::argument(api, "expected a boolean")),
    }
}

fn rule_at(
    ctx: &Ctx<'_>,
    args: &[Value<'_>],
    index: usize,
    api: &'static str,
) -> js::Result<FillRule> {
    let Some(value) = args.get(index) else {
        return Ok(FillRule::NonZero);
    };
    if value.is_undefined() || value.is_null() {
        return Ok(FillRule::NonZero);
    }
    with_js_str(ctx, value, |text| match text {
        "nonzero" => Some(FillRule::NonZero),
        "evenodd" => Some(FillRule::EvenOdd),
        _ => None,
    })?
    .flatten()
    .ok_or_else(|| raise(ctx, &CanvasError::argument(api, "invalid fill rule")))
}

fn is_thenable(value: &Value<'_>) -> bool {
    value
        .as_object()
        .and_then(|object| object.get::<_, Value<'_>>("then").ok())
        .is_some_and(|then| then.is_function())
}

fn is_stop(code: &str, message: &str) -> bool {
    code == "Interrupted"
        || message.contains("interrupted")
        || message.contains("canvas draw exceeded")
        || message.to_ascii_lowercase().contains("out of memory")
}

fn pixel_ratio(ratio: f32) -> f64 {
    let ratio = f64::from(ratio);
    if ratio.is_finite() && ratio > 0.0 {
        ratio
    } else {
        1.0e-4
    }
}

fn is_drawable(snap: Snap) -> bool {
    snap.present && !snap.hidden && !snap.offscreen && snap.width > 0.0 && snap.height > 0.0
}

fn binding_at(session: &CanvasSession, index: u32, generation: u32) -> Option<&Binding> {
    session
        .bindings
        .get(binding_index(index))
        .filter(|binding| binding.generation == generation)
}

fn binding_at_mut(
    session: &mut CanvasSession,
    index: u32,
    generation: u32,
) -> Option<&mut Binding> {
    session
        .bindings
        .get_mut(binding_index(index))
        .filter(|binding| binding.generation == generation)
}

fn read_snap(inner: &Inner, tree: &impasto::ui::tree::Tree, binding: &Binding) -> Snap {
    let mut snap = binding.snap;
    if binding.geometry_epoch != Some((tree.canvas_geometry_epoch(), tree.motion_active())) {
        let node = NodeId::from_raw(binding.node);
        snap = match tree.canvas_surface(node) {
            Some(surface) => Snap {
                width: surface.width,
                height: surface.height,
                rtl: surface.rtl,
                hidden: surface.hidden,
                present: true,
                offscreen: binding.defer_when_offscreen && tree.canvas_should_defer(node),
                ..Snap::default()
            },
            None => Snap {
                hidden: true,
                ..Snap::default()
            },
        };
    }
    snap.ratio = tree.pixel_scale();
    snap.scale = inner.text_scale.get();
    snap.reduce = inner.reduce_motion.get();
    snap
}

fn push_error(session: &mut CanvasSession, error: PendingError) {
    if session.pending_errors.len() < MAX_PENDING {
        session.pending_errors.push(error);
    }
}

fn queue_parts(
    host: &Host,
    index: u32,
    generation: u32,
    code: &str,
    api: Option<&str>,
    message: &str,
    stop: bool,
) {
    let paused = host.is_paused();
    {
        let mut session = host.inner().canvas.borrow_mut();
        if stop {
            session.stop = true;
            if let Some(binding) = binding_at_mut(&mut session, index, generation) {
                binding.pending = true;
            }
        }
        push_error(
            &mut session,
            PendingError {
                index,
                generation,
                code: code.to_owned(),
                api: api.map(str::to_owned),
                message: message.to_owned(),
            },
        );
    }
    if stop || paused {
        return;
    }
    host.wants_frame.set(true);
}

fn queue_canvas(host: &Host, index: u32, generation: u32, error: &CanvasError) {
    let stop = is_stop(code_name(error.code), &error.message);
    queue_parts(
        host,
        index,
        generation,
        code_name(error.code),
        error.api,
        &error.message,
        stop,
    );
}

fn add_ms(slot: &mut f64, value: f64) {
    *slot += value;
}

fn note_record(host: &Host, millis: f64) {
    add_ms(
        &mut host.inner().canvas.borrow_mut().stats.record_ms,
        millis,
    );
}

fn note_prepare(host: &Host, millis: f64) {
    add_ms(
        &mut host.inner().canvas.borrow_mut().stats.prepare_ms,
        millis,
    );
}

fn note_redraw(host: &Host, ops: u32, segments: u32) {
    let stats = &mut host.inner().canvas.borrow_mut().stats;
    stats.redraws = stats.redraws.saturating_add(1);
    stats.ops = stats.ops.saturating_add(ops);
    stats.segments = stats.segments.saturating_add(segments);
}

fn tally(list: &impasto::ui::scene::CanvasList) -> (u32, u32) {
    let ops = u32::try_from(list.ops().len()).unwrap_or(u32::MAX);
    let mut segments = 0_usize;
    for op in list.ops() {
        match op {
            CanvasOp::Clip { path } | CanvasOp::Fill { path, .. } => {
                segments = segments.saturating_add(path.verbs.len());
            }
            _ => {}
        }
    }
    (ops, u32::try_from(segments).unwrap_or(u32::MAX))
}

fn clear_picture(host: &Host, node: u64) {
    if node == 0 {
        return;
    }
    host.enqueue(Op::SetCanvas {
        id: NodeId::from_raw(node),
        list: None,
    });
}

fn release_binding(host: &Host, index: u32, generation: u32) {
    let inner = host.inner();
    let (node, owner, callbacks) = {
        let mut session = inner.canvas.borrow_mut();
        let Some(binding) = binding_at_mut(&mut session, index, generation) else {
            return;
        };
        if !binding.alive {
            return;
        }
        binding.alive = false;
        binding.pending = false;
        let node = std::mem::take(&mut binding.node);
        let owner = binding.owner.take();
        let callbacks = [
            binding.revision.take(),
            binding.draw.take(),
            binding.on_error.take(),
        ];
        session.free.push(index);
        (node, owner, callbacks)
    };
    drop(callbacks);
    if let Some(owner) = owner {
        host.with(|ctx| {
            if let Err(error) = reactive::dispose_owner(&ctx, owner)
                && error.is_exception()
            {
                drop(ctx.catch());
            }
        });
    }
    clear_picture(host, node);
}

fn abandon_slot(inner: &Inner, index: u32) {
    inner.canvas.borrow_mut().free.push(index);
}

struct SlotGuard<'a> {
    inner: &'a Inner,
    index: u32,
    keep: bool,
}

impl Drop for SlotGuard<'_> {
    fn drop(&mut self) {
        if !self.keep {
            abandon_slot(self.inner, self.index);
        }
    }
}

fn allocate_slot(
    inner: &Inner,
    node: u64,
    defer_when_offscreen: bool,
) -> Result<SlotGuard<'_>, CanvasError> {
    let (index, leftover) = {
        let mut session = inner.canvas.borrow_mut();
        if let Some(index) = session.free.pop() {
            let Some(binding) = session.bindings.get_mut(binding_index(index)) else {
                return Err(CanvasError::limit("bindCanvas"));
            };
            let draw = binding.draw.take();
            let on_error = binding.on_error.take();
            binding.generation = binding.generation.wrapping_add(1).max(1);
            binding.node = node;
            binding.owner = None;
            binding.revision = None;
            binding.alive = false;
            binding.pending = false;
            binding.geometry_epoch = None;
            binding.defer_when_offscreen = defer_when_offscreen;
            binding.snap = Snap::default();
            binding.serial = 0.0;
            (index, (draw, on_error))
        } else {
            let index = u32::try_from(session.bindings.len())
                .map_err(|_| CanvasError::limit("bindCanvas"))?;
            session.bindings.push(Binding {
                generation: 1,
                node,
                owner: None,
                revision: None,
                alive: false,
                pending: false,
                geometry_epoch: None,
                defer_when_offscreen,
                snap: Snap::default(),
                serial: 0.0,
                draw: None,
                on_error: None,
            });
            (index, (None, None))
        }
    };
    drop(leftover);
    Ok(SlotGuard {
        inner,
        index,
        keep: false,
    })
}

fn plan_sync(host: &Host) -> Vec<Bump> {
    let mut session = host.inner().canvas.borrow_mut();
    let tree = host.inner().tree.borrow();
    let epoch = (tree.canvas_geometry_epoch(), tree.motion_active());
    let mut planned = Vec::new();
    for (index, binding) in session.bindings.iter_mut().enumerate() {
        let Some(revision) = binding.revision.clone().filter(|_| binding.alive) else {
            continue;
        };
        let first = binding.geometry_epoch.is_none();
        let before = binding.snap;
        let snap = read_snap(host.inner(), &tree, binding);
        binding.geometry_epoch = Some(epoch);
        binding.snap = snap;
        let needs_paint = if is_drawable(snap) {
            first || binding.pending || before != snap
        } else {
            // Run the effect once on exit so it drops the author's
            // dependencies and keeps only the internal revision.
            first || is_drawable(before)
        };
        if !needs_paint {
            continue;
        }
        let Ok(index) = u32::try_from(index) else {
            continue;
        };
        planned.push(Bump {
            index,
            generation: binding.generation,
            revision,
            serial: binding.serial + 1.0,
        });
    }
    planned
}

fn sync_revisions(host: &Host, ctx: &Ctx<'_>) {
    let planned = plan_sync(host);
    for bump in planned {
        let Ok(value) = bump.serial.into_js(ctx) else {
            continue;
        };
        let Ok(revision) = bump.revision.restore(ctx) else {
            continue;
        };
        let _ = reactive::write(ctx, &revision, &value);
        let mut session = host.inner().canvas.borrow_mut();
        if let Some(binding) = binding_at_mut(&mut session, bump.index, bump.generation)
            && binding.alive
        {
            binding.serial = bump.serial;
            binding.pending = false;
        }
    }
}

fn finish_turn(host: &Host) -> CanvasStats {
    let (stats, request) = {
        let mut session = host.inner().canvas.borrow_mut();
        let request = if session.stop && !session.retried {
            session.retried = true;
            true
        } else {
            if !session.stop {
                session.retried = false;
            }
            false
        };
        session.stop = false;
        let alive = session
            .bindings
            .iter()
            .filter(|binding| binding.alive)
            .count();
        let alive = u32::try_from(alive).unwrap_or(u32::MAX);
        session.stats.reused = alive.saturating_sub(session.stats.redraws);
        (session.stats, request)
    };
    if request && !host.is_paused() {
        host.wants_frame.set(true);
    }
    let _ = host.inner().canvas_budget.used();
    stats
}

fn take_active(host: &Host) -> Option<ActiveDraw> {
    host.inner().canvas.borrow_mut().active.take()
}

fn still_alive(host: &Host, index: u32, generation: u32) -> bool {
    host.inner()
        .canvas
        .borrow()
        .bindings
        .get(binding_index(index))
        .is_some_and(|binding| binding.alive && binding.generation == generation)
}

fn commit(host: &Host, index: u32, generation: u32) {
    if !still_alive(host, index, generation) {
        drop(take_active(host));
        return;
    }
    let Some(mut active) = take_active(host) else {
        return;
    };
    let node = active.node;
    let deadline = active.deadline;
    let started = std::time::Instant::now();
    host.inner().canvas.borrow_mut().stats.preparations += 1;
    let prepare_trace = tracing::debug_span!(target: "impasto::canvas", "canvas_prepare").entered();
    let prepared = host
        .inner()
        .tree
        .borrow_mut()
        .prepare_reusable_canvas(&mut active.recorder, &deadline);
    host.inner().canvas.borrow_mut().recorder = Some(active.recorder);
    drop(prepare_trace);
    note_prepare(host, elapsed_ms(started));
    match prepared {
        Ok(list) => {
            let (ops, segments) = tally(&list);
            host.enqueue(Op::SetCanvas {
                id: NodeId::from_raw(node),
                list: Some(list),
            });
            match host.commit_pending() {
                Ok(_) => {
                    note_redraw(host, ops, segments);
                    let height = {
                        let tree = host.inner().tree.borrow();
                        tree.canvas_surface(NodeId::from_raw(node))
                            .map_or(0.0, |surface| surface.height)
                    };
                    tracing::debug!(
                        target: "impasto::canvas",
                        node,
                        height,
                        ops,
                        "canvas_commit"
                    );
                }
                Err(error) => queue_parts(
                    host,
                    index,
                    generation,
                    "Unsupported",
                    Some("canvas"),
                    &error.to_string(),
                    false,
                ),
            }
        }
        Err(error) => queue_canvas(host, index, generation, &error),
    }
}

fn classify_exception(ctx: &Ctx<'_>, error: js::Error) -> (String, Option<String>, String) {
    if !error.is_exception() {
        let message = error.to_string();
        let code = if is_stop("", &message) {
            "Interrupted"
        } else {
            "Unsupported"
        };
        return (code.to_owned(), None, message);
    }
    let value = ctx.catch();
    let code = value
        .as_object()
        .and_then(|object| object.get::<_, String>("code").ok());
    let api = value
        .as_object()
        .and_then(|object| object.get::<_, String>("api").ok());
    let (message, _) = exception_text(ctx, value);
    let code = match code {
        Some(code) if !code.is_empty() => code,
        _ if is_stop("", &message) => "Interrupted".to_owned(),
        _ => "Unsupported".to_owned(),
    };
    (code, api, message)
}

fn paint_binding(host: &Host, ctx: &Ctx<'_>, index: u32, generation: u32) {
    let revision = {
        let session = host.inner().canvas.borrow();
        let Some(binding) = binding_at(&session, index, generation) else {
            return;
        };
        if !binding.alive {
            return;
        }
        binding.revision.clone()
    };
    if let Some(revision) = revision
        .and_then(|v| v.restore(ctx).ok())
        .and_then(Value::into_function)
    {
        let _ = reactive::read(ctx, &revision);
    }
    if host.inner().canvas.borrow().stop {
        let mut session = host.inner().canvas.borrow_mut();
        if let Some(binding) = binding_at_mut(&mut session, index, generation) {
            binding.pending = true;
        }
        return;
    }
    let ready = {
        let session = host.inner().canvas.borrow();
        let Some(binding) = binding_at(&session, index, generation) else {
            return;
        };
        if !binding.alive {
            return;
        }
        is_drawable(binding.snap).then(|| (binding.node, binding.snap, binding.draw.clone()))
    };
    let Some((node, snap, draw)) = ready else {
        return;
    };
    let Some(draw) = draw else {
        return;
    };
    let epoch = {
        let mut session = host.inner().canvas.borrow_mut();
        session.epoch = session.epoch.wrapping_add(1).max(1);
        session.blocked = false;
        let epoch = session.epoch;
        let ratio = pixel_ratio(snap.ratio);
        let size = CanvasSize {
            width: f64::from(snap.width),
            height: f64::from(snap.height),
        };
        let env = PaintEnv {
            pixel_ratio: ratio,
            direction_rtl: snap.rtl,
        };
        let recorder = if let Some(mut recorder) = session.recorder.take() {
            recorder.reset(size, env);
            recorder
        } else {
            Recorder::new(size, env, Rc::clone(&host.inner().canvas_budget))
        };
        session.active = Some(ActiveDraw {
            index,
            generation,
            epoch,
            node,
            deadline: session.deadline,
            recorder,
            labels: Labels::fresh(),
            stack: Vec::new(),
        });
        epoch
    };
    let _ = reactive::take_paint_blocked(ctx);
    host.retarget("canvas", node);
    let started = std::time::Instant::now();
    host.inner().canvas.borrow_mut().stats.callbacks += 1;
    let draw_trace = tracing::debug_span!(target: "impasto::canvas", "canvas_draw").entered();
    let called = (|| -> js::Result<Value<'_>> {
        let function = Function::from_value(draw.restore(ctx)?)?;
        let context = ClassToken::<DrawContext>::of(ctx)?
            .instantiate(ctx, DrawContext::new(&host.inner, epoch))?;
        let size = Object::new(ctx.clone())?;
        size.set("width", f64::from(snap.width))?;
        size.set("height", f64::from(snap.height))?;
        size.set("pixelRatio", pixel_ratio(snap.ratio))?;
        size.set("textScale", f64::from(snap.scale))?;
        size.set("reduceMotion", snap.reduce)?;
        function.call((context, size))
    })();
    drop(draw_trace);
    note_record(host, elapsed_ms(started));
    let blocked =
        host.inner().canvas.borrow().blocked || reactive::take_paint_blocked(ctx).unwrap_or(false);
    let stop = host.inner().canvas.borrow().stop;
    match called {
        Ok(value) if is_thenable(&value) => {
            drop(take_active(host));
            queue_parts(
                host,
                index,
                generation,
                "AsyncDraw",
                Some("draw"),
                "draw must be synchronous",
                false,
            );
        }
        Ok(_) if blocked || stop => {
            drop(take_active(host));
            if blocked {
                queue_canvas(host, index, generation, &side_effect_error());
            } else {
                queue_parts(
                    host,
                    index,
                    generation,
                    "Interrupted",
                    None,
                    "canvas draw exceeded its time budget",
                    true,
                );
            }
        }
        Ok(_) => commit(host, index, generation),
        Err(error) => {
            drop(take_active(host));
            let (code, api, message) = classify_exception(ctx, error);
            let stop = is_stop(&code, &message);
            queue_parts(
                host,
                index,
                generation,
                &code,
                api.as_deref(),
                &message,
                stop,
            );
        }
    }
}

pub(in crate::session::player) fn compositor_observer(
    inner: &Inner,
    tree: &impasto::ui::tree::Tree,
) -> Option<NodeId> {
    inner
        .canvas
        .borrow()
        .bindings
        .iter()
        .filter(|binding| {
            binding.alive
                && binding.defer_when_offscreen
                && (binding.snap.offscreen || binding.pending)
        })
        .map(|binding| NodeId::from_raw(binding.node))
        .find(|&node| tree.observes_compositor_motion(node))
}

/// Run invalidated screen canvases. A paused or closed session does not paint.
pub(in crate::session::player) fn paint(host: &Host) -> CanvasStats {
    if host.is_paused() || host.inner().canvas.borrow().closed || host.commit_pending().is_err() {
        return CanvasStats::default();
    }
    let _turn = host.budget("canvas", 0);
    {
        let mut session = host.inner().canvas.borrow_mut();
        session.deadline = Deadline::after(Duration::from_millis(128));
        session.stats = CanvasStats::default();
        session.blocked = false;
    }
    let guard = host.enter_turn();
    host.with(|ctx| {
        let _ = reactive::take_paint_blocked(&ctx);
        sync_revisions(host, &ctx);
        if let Err(error) = reactive::run_paints(&ctx) {
            host.stash(&ctx, error);
            host.report("canvas");
        }
    });
    let _ = guard.finish();
    finish_turn(host)
}

/// Drop the active recorder before owner cleanup so its charge is refunded.
pub(in crate::session::player) fn begin_shutdown(inner: &Inner) {
    let active = {
        let mut session = inner.canvas.borrow_mut();
        session.closed = true;
        session.active.take()
    };
    if let Some(active) = active {
        let ActiveDraw {
            recorder,
            labels,
            stack,
            ..
        } = active;
        drop(recorder);
        let mut session = inner.canvas.borrow_mut();
        session.parked.push(labels);
        session.parked.extend(stack);
    }
}

pub(in crate::session::player::vm) fn invalidate_node(host: &Host, node: u64) -> bool {
    let mut found = false;
    {
        let mut session = host.inner().canvas.borrow_mut();
        for binding in &mut session.bindings {
            if binding.alive && binding.node == node {
                binding.pending = true;
                found = true;
            }
        }
    }
    if found && !host.is_paused() {
        host.wants_frame.set(true);
    }
    found
}

/// Drop saved callbacks and clear pictures that no owner cleanup released.
pub(in crate::session::player) fn finish_shutdown(host: &Host) {
    let inner = host.inner();
    let (parked, bindings) = {
        let mut session = inner.canvas.borrow_mut();
        let parked = std::mem::take(&mut session.parked);
        session.pending_errors.clear();
        let bindings = session
            .bindings
            .iter()
            .enumerate()
            .filter_map(|(index, binding)| {
                binding
                    .alive
                    .then(|| {
                        u32::try_from(index)
                            .ok()
                            .map(|index| (index, binding.generation))
                    })
                    .flatten()
            })
            .collect::<Vec<_>>();
        (parked, bindings)
    };
    drop(parked);
    for (index, generation) in bindings {
        release_binding(host, index, generation);
    }
}

pub(super) fn forget_nodes(host: &Host, ids: &super::RetiredIds<'_>) {
    let inner = host.inner();
    let matched: Vec<(u32, u32)> = {
        let session = inner.canvas.borrow();
        session
            .bindings
            .iter()
            .enumerate()
            .filter_map(|(index, binding)| {
                if binding.alive && ids.contains(binding.node) {
                    u32::try_from(index)
                        .ok()
                        .map(|index| (index, binding.generation))
                } else {
                    None
                }
            })
            .collect()
    };
    for (index, generation) in matched {
        release_binding(host, index, generation);
    }
}

pub(in crate::session::player) fn deliver_errors(host: &Host) -> Vec<String> {
    let pending = {
        let mut session = host.inner().canvas.borrow_mut();
        std::mem::take(&mut session.pending_errors)
    };
    if pending.is_empty() {
        return Vec::new();
    }
    let _budget = host.budget("canvas-error", 0);
    host.with(|ctx| {
        let mut notes = Vec::new();
        let mut deferred = Vec::new();
        let mut rest = pending.into_iter();
        while let Some(error) = rest.next() {
            let looked = {
                let session = host.inner().canvas.borrow();
                binding_at(&session, error.index, error.generation)
                    .filter(|binding| binding.alive)
                    .map(|binding| (binding.node, binding.on_error.clone()))
            };
            let Some((node, callback)) = looked else {
                continue;
            };
            if host.should_abort() {
                deferred.push(error);
                deferred.extend(rest);
                host.wants_frame.set(true);
                break;
            }
            host.retarget("canvas-error", node);
            let delivered =
                callback.map_or(Ok(false), |saved| invoke_error(host, &ctx, saved, &error));
            let message = match delivered {
                Ok(true) => continue,
                Ok(false) => format!("{}: {}", error.code, error.message),
                Err(message) => message,
            };
            notes.push(record_canvas_fault(host, node, &message));
        }
        if !deferred.is_empty() {
            let mut session = host.inner().canvas.borrow_mut();
            let fresh = std::mem::take(&mut session.pending_errors);
            let available = MAX_PENDING.saturating_sub(deferred.len());
            deferred.extend(fresh.into_iter().take(available));
            session.pending_errors = deferred;
        }
        notes
    })
}

fn record_canvas_fault(host: &Host, node: u64, message: &str) -> String {
    let message = format!("canvas node {node}: {message}");
    host.inner()
        .faults
        .borrow_mut()
        .push(impasto::session::ScriptFault {
            source: "canvas",
            message: message.clone(),
            stack: String::new(),
        });
    message
}

fn invoke_error(
    host: &Host,
    ctx: &Ctx<'_>,
    callback: GcRoot,
    error: &PendingError,
) -> Result<bool, String> {
    host.runtime
        .extension()
        .with_current(ctx, || {
            let function = match callback.restore(ctx).and_then(Function::from_value) {
                Ok(function) => function,
                Err(failure) => return Err(failure.to_string()),
            };
            let object = match Object::new(ctx.clone()) {
                Ok(object) => object,
                Err(failure) => return Err(failure.to_string()),
            };
            if object.set("name", "CanvasError").is_err()
                || object.set("code", error.code.as_str()).is_err()
                || object.set("message", error.message.as_str()).is_err()
            {
                return Err(error.message.clone());
            }
            if let Some(api) = &error.api {
                let _ = object.set("api", api.as_str());
            }
            let result = function.call::<_, Value<'_>>((object,));
            if host.should_abort() {
                if ctx.has_exception() {
                    drop(ctx.catch());
                }
                return Err("Interrupted: onDrawError exceeded its time budget".into());
            }
            match result {
                Ok(value) => {
                    if ctx.has_exception() {
                        let (message, _) = exception_text(ctx, ctx.catch());
                        Err(message)
                    } else {
                        Ok(value.as_bool() != Some(false))
                    }
                }
                Err(failure) => {
                    if failure.is_exception() {
                        let (message, _) = exception_text(ctx, ctx.catch());
                        Err(message)
                    } else {
                        Err(failure.to_string())
                    }
                }
            }
        })
        .map_err(|failure| failure.to_string())?
}

pub(super) fn side_effect(ctx: &Ctx<'_>) -> js::Result<()> {
    if !reactive::is_painting(ctx)? {
        return Ok(());
    }
    let host = host_from_ctx(ctx)?;
    host.inner().canvas.borrow_mut().blocked = true;
    Err(raise(ctx, &side_effect_error()))
}

pub(super) fn check_side_effect(host: &Host, ctx: &Ctx<'_>) -> js::Result<()> {
    if !reactive::is_painting(ctx)? {
        return Ok(());
    }
    host.inner().canvas.borrow_mut().blocked = true;
    Err(raise(ctx, &side_effect_error()))
}

fn install_exports<'js>(ctx: &Ctx<'js>) -> js::Result<(Value<'js>, Value<'js>)> {
    draw_context::install(ctx)?;
    gradient::install(ctx)?;
    pattern::install(ctx)?;
    offscreen::install(ctx)?;
    controller::install(ctx)?;
    let constructor = path::install(ctx)?;
    let offscreen_fn = Function::new(ctx.clone(), |ctx: Ctx<'js>, args: Rest<Value<'js>>| {
        offscreen::create_offscreen_canvas(&ctx, &args.0)
    })?;
    offscreen_fn.set_name("createOffscreenCanvas")?;
    Ok((constructor, offscreen_fn.into_value()))
}

struct OwnerGuard<'a, 'js> {
    ctx: &'a Ctx<'js>,
    owner: Option<reactive::Owner>,
}

impl<'a, 'js> OwnerGuard<'a, 'js> {
    fn new(ctx: &'a Ctx<'js>, owner: Option<reactive::Owner>) -> Self {
        Self { ctx, owner }
    }

    fn disarm(&mut self) -> Option<reactive::Owner> {
        self.owner.take()
    }
}

impl Drop for OwnerGuard<'_, '_> {
    fn drop(&mut self) {
        let Some(owner) = self.owner.take() else {
            return;
        };
        let saved = self.ctx.has_exception().then(|| self.ctx.catch());
        if reactive::is_owner_live(self.ctx, owner)
            && reactive::dispose_owner(self.ctx, owner).is_err()
            && self.ctx.has_exception()
        {
            drop(self.ctx.catch());
        }
        if let Some(exc) = saved {
            drop(self.ctx.throw(exc));
        }
    }
}

pub(super) fn ensure_exports<'js>(host: &Host, ctx: &Ctx<'js>) -> js::Result<()> {
    if host.dom.path_constructor.borrow().is_some()
        && host.dom.offscreen_constructor.borrow().is_some()
    {
        return Ok(());
    }
    let (path, offscreen) = install_exports(ctx)?;
    let path_root = GcRoot::new(ctx, path)?;
    let offscreen_root = GcRoot::new(ctx, offscreen)?;
    *host.dom.path_constructor.borrow_mut() = Some(path_root);
    *host.dom.offscreen_constructor.borrow_mut() = Some(offscreen_root);
    Ok(())
}

pub(super) fn bind_canvas<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    ensure_exports(host, ctx)?;
    if host.inner().canvas.borrow().closed {
        return Err(raise(
            ctx,
            &CanvasError::new(
                CanvasErrorCode::ContextClosed,
                "bindCanvas",
                "canvas is closed",
            ),
        ));
    }
    if reactive::is_painting(ctx)? {
        host.inner().canvas.borrow_mut().blocked = true;
        return Err(raise(ctx, &side_effect_error()));
    }
    let node = node_of(args.first()).map_err(|error| raise(ctx, &error))?;
    let draw = args
        .get(1)
        .cloned()
        .filter(|value| value.is_function())
        .ok_or_else(|| {
            raise(
                ctx,
                &CanvasError::argument("bindCanvas", "draw must be a function"),
            )
        })?;
    let on_error = match args.get(2) {
        None => None,
        Some(value) if value.is_undefined() || value.is_null() => None,
        Some(value) if value.is_function() => Some(value.clone()),
        Some(_) => {
            return Err(raise(
                ctx,
                &CanvasError::argument("bindCanvas", "onDrawError must be a function"),
            ));
        }
    };
    let defer_when_offscreen = match args.get(3) {
        None => true,
        Some(value) if value.is_undefined() || value.is_null() => true,
        value => optional_bool(value, "bindCanvas").map_err(|error| raise(ctx, &error))?,
    };
    let mut guard = allocate_slot(host.inner(), node, defer_when_offscreen)
        .map_err(|error| raise(ctx, &error))?;
    let index = guard.index;
    let generation = {
        let session = host.inner().canvas.borrow();
        session.bindings[binding_index(index)].generation
    };
    let paint_fn = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'_>, _: Rest<Value<'_>>| -> js::Result<()> {
            let host = host_from_ctx(&ctx)?;
            host.with_current(&ctx, || {
                paint_binding(&host, &ctx, index, generation);
                Ok(())
            })?;
            Ok(())
        },
    )?;
    let draw_saved = GcRoot::new(ctx, draw)?;
    let error_saved = on_error.map(|value| GcRoot::new(ctx, value)).transpose()?;
    let revision = reactive::signal(ctx, &0.0_f64.into_js(ctx)?)?;
    let parent = reactive::owner_handle(ctx)?;
    let (owner, result) = reactive::with_root(ctx, || reactive::paint_effect(ctx, &paint_fn))?;
    let mut owner_guard = OwnerGuard::new(ctx, owner);
    result?;
    let revision_root = GcRoot::new(ctx, revision)?;
    let controller = ClassToken::<Controller>::of(ctx)?.instantiate(
        ctx,
        Controller {
            index,
            generation,
            released: Cell::new(false),
        },
    )?;
    if let (Some(owner_id), Some(parent)) = (owner_guard.owner, parent) {
        let cleanup = Function::new(ctx.clone(), move |ctx: Ctx<'_>| {
            let host = host_from_ctx(&ctx)?;
            host.with_current(&ctx, || {
                release_binding(&host, index, generation);
                Ok(())
            })?;
            Ok::<_, js::Error>(())
        })?;
        reactive::with_owner(ctx, parent, || reactive::on_cleanup(ctx, &cleanup))??;
        reactive::dispose_with(ctx, owner_id, parent)?;
    }
    {
        let mut session = host.inner().canvas.borrow_mut();
        let binding = &mut session.bindings[binding_index(index)];
        binding.revision = Some(revision_root);
        binding.owner = owner_guard.disarm();
        binding.draw = Some(draw_saved);
        binding.on_error = error_saved;
        binding.alive = true;
    }
    guard.keep = true;
    Ok(controller)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "node ids are finite integers inside the JavaScript safe integer range"
)]
fn node_of(value: Option<&Value<'_>>) -> Result<u64, CanvasError> {
    let Some(number) = value.and_then(Value::as_number) else {
        return Err(CanvasError::argument("bindCanvas", "expected a node id"));
    };
    if number.is_finite()
        && number >= 0.0
        && number.fract() == 0.0
        && number < 9_007_199_254_740_992.0
    {
        Ok(number as u64)
    } else {
        Err(CanvasError::argument("bindCanvas", "expected a node id"))
    }
}

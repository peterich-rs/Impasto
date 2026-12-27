use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use impasto::ui::scene::{OffscreenCanvasSpec, image::OFFSCREEN_TEXTURE_PREFIX};

use super::draw_context::DrawContext;
use super::{
    ActiveDraw, CanvasError, CanvasSize, ClassBuilder, ClassToken, Ctx, Deadline, Inner,
    InstanceHandle, IntoJs, Labels, PaintEnv, Recorder, Value, host_from_ctx, js, numbers, raise,
    with_js_str,
};

static NEXT_OFFSCREEN_ID: AtomicU64 = AtomicU64::new(1);

const MAX_OFFSCREEN_DIM: f64 = 4096.0;

pub(super) struct JsOffscreenCanvas {
    inner: Weak<Inner>,
    id: Arc<str>,
    width: u32,
    height: u32,
    generation: u64,
    active: Rc<RefCell<Option<ActiveDraw>>>,
    disposed: bool,
}

impl Drop for JsOffscreenCanvas {
    fn drop(&mut self) {
        if !self.disposed
            && let Some(inner) = self.inner.upgrade()
        {
            *self.active.borrow_mut() = None;
            inner.tree.borrow_mut().remove_offscreen_canvas(&self.id);
        }
    }
}

pub(super) fn install(ctx: &Ctx<'_>) -> js::Result<()> {
    ClassBuilder::<JsOffscreenCanvas>::new("OffscreenCanvas")
        .getter("id", |ctx, instance| {
            instance.borrow(ctx, |state, _| state.id.as_ref().into_js(ctx))
        })
        .getter("width", |ctx, instance| {
            instance
                .borrow(ctx, |state, _| Ok(f64::from(state.width)))?
                .into_js(ctx)
        })
        .getter("height", |ctx, instance| {
            instance
                .borrow(ctx, |state, _| Ok(f64::from(state.height)))?
                .into_js(ctx)
        })
        .method("getContext", |ctx, instance, args| {
            let is_2d = match args.first() {
                Some(arg) => with_js_str(ctx, arg, |kind| kind == "2d")?.unwrap_or(false),
                None => false,
            };
            if !is_2d {
                return Err(raise(
                    ctx,
                    &CanvasError::argument("getContext", "only \"2d\" context is supported"),
                ));
            }
            get_context_2d(ctx, &instance)
        })
        .method("commit", |ctx, instance, _| {
            commit_offscreen(ctx, &instance)?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .method("dispose", |ctx, instance, _| {
            dispose_offscreen(ctx, &instance)?;
            Ok(Value::new_undefined(ctx.clone()))
        })
        .build(ctx)?;
    Ok(())
}

pub(super) fn cloned_offscreen_id(ctx: &Ctx<'_>, value: &Value<'_>) -> Option<String> {
    let token = ClassToken::<JsOffscreenCanvas>::of(ctx).ok()?;
    token
        .borrow(ctx, value, |state, _| Ok(state.id.to_string()))
        .ok()
}

pub(super) fn create_offscreen_canvas<'js>(
    ctx: &Ctx<'js>,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    let nums = numbers::<2>(args, "createOffscreenCanvas").map_err(|error| raise(ctx, &error))?;
    let width = parse_dim(nums[0]).ok_or_else(|| {
        raise(
            ctx,
            &CanvasError::argument(
                "createOffscreenCanvas",
                "width must be an integer in 1..=4096",
            ),
        )
    })?;
    let height = parse_dim(nums[1]).ok_or_else(|| {
        raise(
            ctx,
            &CanvasError::argument(
                "createOffscreenCanvas",
                "height must be an integer in 1..=4096",
            ),
        )
    })?;
    let host = host_from_ctx(ctx)?;
    let n = NEXT_OFFSCREEN_ID.fetch_add(1, Ordering::Relaxed);
    let id: Arc<str> = Arc::from(format!("{OFFSCREEN_TEXTURE_PREFIX}{n}"));
    let token = ClassToken::<JsOffscreenCanvas>::of(ctx)?;
    token.instantiate(
        ctx,
        JsOffscreenCanvas {
            inner: Rc::downgrade(&host.inner),
            id,
            width,
            height,
            generation: 0,
            active: Rc::new(RefCell::new(None)),
            disposed: false,
        },
    )
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "dimension is validated to be a finite integer in 1..=4096"
)]
fn parse_dim(value: f64) -> Option<u32> {
    if !value.is_finite() || value < 1.0 || value > MAX_OFFSCREEN_DIM || value.fract() != 0.0 {
        return None;
    }
    Some(value as u32)
}

fn get_context_2d<'js>(
    ctx: &Ctx<'js>,
    instance: &InstanceHandle<JsOffscreenCanvas>,
) -> js::Result<Value<'js>> {
    let host = host_from_ctx(ctx)?;
    let (width, height, active_slot) = instance
        .borrow(ctx, |state, _| {
            if state.disposed {
                return Ok(Err(super::closed_error()));
            }
            Ok(Ok((state.width, state.height, Rc::clone(&state.active))))
        })?
        .map_err(|error| raise(ctx, &error))?;

    if active_slot.borrow().is_none() {
        let recorder = Recorder::new(
            CanvasSize {
                width: f64::from(width),
                height: f64::from(height),
            },
            PaintEnv::default(),
            Rc::clone(&host.inner().canvas_budget),
        );
        *active_slot.borrow_mut() = Some(ActiveDraw {
            index: 0,
            generation: 0,
            epoch: 0,
            node: 0,
            deadline: Deadline::after(Duration::from_millis(128)),
            recorder,
            labels: Labels::fresh(),
            stack: Vec::new(),
        });
    }
    let token = ClassToken::<DrawContext>::of(ctx)?;
    token.instantiate(ctx, DrawContext::offscreen(&host.inner, active_slot))
}

fn commit_offscreen(ctx: &Ctx<'_>, instance: &InstanceHandle<JsOffscreenCanvas>) -> js::Result<()> {
    let host = host_from_ctx(ctx)?;
    let (id, width, height, active_slot, mut taken) = instance
        .borrow_mut(ctx, |state, _| {
            if state.disposed {
                return Ok(Err(super::closed_error()));
            }
            let taken = state.active.borrow_mut().take();
            Ok(Ok((
                Arc::clone(&state.id),
                state.width,
                state.height,
                Rc::clone(&state.active),
                taken,
            )))
        })?
        .map_err(|error| raise(ctx, &error))?;

    let deadline = Deadline::after(Duration::from_millis(128));
    let (prepared, active_back) = if let Some(mut active) = taken.take() {
        let prepared = host
            .inner()
            .tree
            .borrow_mut()
            .prepare_reusable_canvas(&mut active.recorder, &deadline);
        active.deadline = deadline;
        active.labels = Labels::fresh();
        active.stack.clear();
        (prepared, Some(active))
    } else {
        let mut recorder = Recorder::new(
            CanvasSize {
                width: f64::from(width),
                height: f64::from(height),
            },
            PaintEnv::default(),
            Rc::clone(&host.inner().canvas_budget),
        );
        let prepared = host
            .inner()
            .tree
            .borrow_mut()
            .prepare_reusable_canvas(&mut recorder, &deadline);
        (prepared, None)
    };
    *active_slot.borrow_mut() = active_back;
    let list = prepared.map_err(|error| raise(ctx, &error))?;

    let generation = instance.borrow_mut(ctx, |state, _| {
        state.generation = state.generation.wrapping_add(1).max(1);
        Ok(state.generation)
    })?;
    host.inner()
        .tree
        .borrow_mut()
        .set_offscreen_canvas(OffscreenCanvasSpec {
            id,
            width,
            height,
            generation,
            body: list.body,
        });
    if host.inner().canvas.borrow().active.is_none() {
        host.wants_frame.set(true);
    }
    Ok(())
}

fn dispose_offscreen(
    ctx: &Ctx<'_>,
    instance: &InstanceHandle<JsOffscreenCanvas>,
) -> js::Result<()> {
    let host = host_from_ctx(ctx)?;
    let id = instance.borrow_mut(ctx, |state, _| {
        if state.disposed {
            return Ok(None);
        }
        state.disposed = true;
        *state.active.borrow_mut() = None;
        Ok(Some(Arc::clone(&state.id)))
    })?;
    if let Some(id) = id {
        host.inner().tree.borrow_mut().remove_offscreen_canvas(&id);
        if host.inner().canvas.borrow().active.is_none() {
            host.wants_frame.set(true);
        }
    }
    Ok(())
}

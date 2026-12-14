//! Console, clock, and timeout/interval bindings shared by every runtime.
//!
//! Animation frames stay in the UI adapter. This module does not know about a
//! session or a canvas.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use rquickjs::class::Trace;
use rquickjs::function::{Args, Rest};
use rquickjs::{Class, Coerced, Ctx, FromJs, Function, JsLifetime, Object, Value};

use crate::runtime::State;
use crate::runtime::quickjs::{Saved, Timer};

mod encoding;
pub(crate) mod events;
pub(crate) mod native_stream;
mod primitives;
mod profile;
mod streams;
mod structured_clone;
mod url;
mod web;

pub use primitives::{EntropySource, SystemEntropy};
pub use profile::{StandardModule, StandardProfile};
pub use web::install_web;
pub(crate) use web::install_with_entropy;

/// TypeScript contract fixture covering the standard runtime surface.
pub const STANDARD_FIXTURE: &str = include_str!("../../tests/fixtures/standard.ts");

pub fn install_console<'js>(
    ctx: &Ctx<'js>,
    log: impl Fn(u8, &str) + Clone + 'static,
) -> rquickjs::Result<()> {
    let console = Object::new(ctx.clone())?;
    for (name, level) in [
        ("log", 0u8),
        ("info", 1),
        ("warn", 2),
        ("error", 3),
        ("debug", 4),
        ("trace", 4),
    ] {
        let log = log.clone();
        let function = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, args: Rest<Value<'js>>| -> rquickjs::Result<()> {
                let mut parts = Vec::new();
                for arg in args.0 {
                    let text = Coerced::<String>::from_js(&ctx, arg)?;
                    parts.push(text.0);
                }
                if name == "trace"
                    && let Some(stack) =
                        rquickjs::Exception::from_message(ctx.clone(), "trace")?.stack()
                {
                    parts.push(stack);
                }
                log(level, &parts.join(" "));
                Ok(())
            },
        )?;
        console.set(name, function)?;
    }
    ctx.globals().set("console", console)
}

/// Installs the User Timing subset using the runtime's public clock.
pub fn install_performance<'js>(
    ctx: &Ctx<'js>,
    now: impl Fn() -> f64 + 'static,
) -> rquickjs::Result<()> {
    install_user_timing(ctx, now, None)
}

#[derive(Trace, JsLifetime)]
#[rquickjs::class]
struct PerformanceState {}

fn ensure_performance<'js>(
    ctx: &Ctx<'js>,
    pending: &Rc<RefCell<Option<crate::runtime::UserTimingHook>>>,
    epoch: Option<std::time::Instant>,
) -> rquickjs::Result<Object<'js>> {
    let state = Class::<PerformanceState>::prototype(ctx)?.ok_or(rquickjs::Error::Unknown)?;
    if let Some(real) = state.get::<_, Option<Object>>("impl")? {
        return Ok(real);
    }
    let install: Function = ctx.eval(include_str!("performance.js"))?;
    let now: Function = state.get("now")?;
    let hook = pending.borrow_mut().take();
    let (clock, notify) = if let Some(hook) = hook {
        let epoch = epoch.unwrap_or_else(std::time::Instant::now);
        let clock = Function::new(ctx.clone(), move || epoch.elapsed().as_secs_f64() * 1_000.0)?;
        let notify = Function::new(
            ctx.clone(),
            move |name: String, mark: bool, start: f64, end: f64| {
                let to_instant = |ms: f64| {
                    let duration =
                        std::time::Duration::try_from_secs_f64(ms.abs() / 1_000.0).ok()?;
                    if ms < 0.0 {
                        epoch.checked_sub(duration)
                    } else {
                        epoch.checked_add(duration)
                    }
                };
                if let (Some(start), Some(end)) = (to_instant(start), to_instant(end)) {
                    let kind = if mark {
                        crate::runtime::UserTimingKind::Mark
                    } else {
                        crate::runtime::UserTimingKind::Measure
                    };
                    hook(crate::runtime::UserTiming {
                        name: &name,
                        kind,
                        start,
                        end,
                    });
                }
            },
        )?;
        (Some(clock), Some(notify))
    } else {
        (None, None)
    };
    let intrinsics: Object = state.get("intrinsics")?;
    let real: Object = install.call((now, clock, notify, intrinsics))?;
    state.set("impl", real.clone())?;
    Ok(real)
}

pub(crate) fn install_user_timing<'js>(
    ctx: &Ctx<'js>,
    now: impl Fn() -> f64 + 'static,
    hook: Option<crate::runtime::UserTimingHook>,
) -> rquickjs::Result<()> {
    let now = Function::new(ctx.clone(), now)?;
    let performance = Object::new(ctx.clone())?;
    performance.set("now", now.clone())?;
    let state = Class::<PerformanceState>::prototype(ctx)?.ok_or(rquickjs::Error::Unknown)?;
    state.set_prototype(None)?;
    state.set("now", now)?;
    let globals = ctx.globals();
    let intrinsics = Object::new_proto(ctx.clone(), None)?;
    for name in ["String", "Number", "TypeError"] {
        intrinsics.set(name, globals.get::<_, Function>(name)?)?;
    }
    let dom_exception: Value = globals.get("DOMException")?;
    if let Some(dom_exception) = dom_exception.into_function() {
        intrinsics.set("DOMException", dom_exception)?;
    }
    let object: Object = globals.get("Object")?;
    intrinsics.set("freeze", object.get::<_, Function>("freeze")?)?;
    let number: Object = globals.get("Number")?;
    intrinsics.set("isFinite", number.get::<_, Function>("isFinite")?)?;
    intrinsics.set(
        "clone",
        Function::new(ctx.clone(), structured_clone::structured_clone)?,
    )?;
    state.set("intrinsics", intrinsics)?;
    let epoch = hook.as_ref().map(|_| std::time::Instant::now());
    let pending = Rc::new(RefCell::new(hook));
    for method in [
        "mark",
        "measure",
        "getEntries",
        "getEntriesByName",
        "getEntriesByType",
        "clearMarks",
        "clearMeasures",
    ] {
        let pending = Rc::clone(&pending);
        let wrapper = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, args: Rest<Value<'js>>| -> rquickjs::Result<Value<'js>> {
                let real = ensure_performance(&ctx, &pending, epoch)?;
                let func: Function = real.get(method)?;
                let mut call_args = Args::new(ctx, args.0.len());
                call_args.this(real)?;
                call_args.push_args(args.0)?;
                func.call_arg(call_args)
            },
        )?
        .with_name(method)?;
        performance.set(method, wrapper)?;
    }
    ctx.globals().set("performance", performance)
}

/// Register timeout and interval on the global object.
///
/// `kind` is 0 for timeout and 1 for interval. Clearing one kind does not
/// cancel the other. A negative delay is treated as zero. The callback becomes
/// eligible on the next timer turn.
pub(crate) fn install_timers<'js>(
    ctx: &Ctx<'js>,
    state: Weak<State>,
    limit: usize,
    on_zero_delay: impl Fn() + Clone + 'static,
) -> rquickjs::Result<()> {
    for (name, kind) in [("setTimeout", 0i32), ("setInterval", 1)] {
        let on_zero_delay = on_zero_delay.clone();
        let state = Weak::clone(&state);
        let function = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, args: Rest<Value<'js>>| -> rquickjs::Result<f64> {
                let Some(callback) = args.0.first() else {
                    return Err(rquickjs::Exception::throw_type(
                        &ctx,
                        "callback must be a function",
                    ));
                };
                if !callback.is_function() {
                    return Err(rquickjs::Exception::throw_type(
                        &ctx,
                        "callback must be a function",
                    ));
                }
                let delay = number_arg(args.0.get(1))?.max(0);
                let extra = args
                    .0
                    .iter()
                    .skip(2)
                    .take(8)
                    .cloned()
                    .map(|value| rquickjs::Persistent::save(&ctx, value))
                    .collect();
                let state = state
                    .upgrade()
                    .filter(|state| state.is_open())
                    .ok_or_else(|| rquickjs::Exception::throw_type(&ctx, "runtime is closing"))?;
                let scheduler = &state.scheduler;
                let mut timers = scheduler.timers.borrow_mut();
                if timers.len() >= limit {
                    return Err(rquickjs::Exception::throw_range(
                        &ctx,
                        "timer limit exceeded",
                    ));
                }
                let id = scheduler
                    .allocate_id()
                    .ok_or_else(|| rquickjs::Exception::throw_range(&ctx, "timer IDs exhausted"))?;
                timers.push(schedule_timer(
                    id,
                    kind,
                    delay,
                    scheduler.mono.get(),
                    scheduler.turn.get(),
                    rquickjs::Persistent::save(&ctx, callback.clone()),
                    extra,
                ));
                scheduler.peak.set(scheduler.peak.get().max(timers.len()));
                drop(timers);
                if delay == 0 {
                    on_zero_delay();
                }
                Ok(crate::runtime::resources::number(id))
            },
        )?;
        ctx.globals().set(name, function)?;
    }
    for (name, kind) in [("clearTimeout", 0i32), ("clearInterval", 1)] {
        let state = Weak::clone(&state);
        let function = Function::new(
            ctx.clone(),
            move |args: Rest<Value<'js>>| -> rquickjs::Result<()> {
                let id = u64::try_from(number_arg(args.0.first())?).unwrap_or(0);
                if let Some(state) = state.upgrade() {
                    clear_timer(&mut state.scheduler.timers.borrow_mut(), id, kind);
                }
                Ok(())
            },
        )?;
        ctx.globals().set(name, function)?;
    }
    Ok(())
}

pub fn schedule_timer(
    id: u64,
    kind: i32,
    delay: i64,
    mono: i64,
    turn: u64,
    function: Saved,
    extra: Vec<Saved>,
) -> Timer {
    let delay = delay.max(0);
    Timer {
        id,
        due: if kind == 2 {
            mono
        } else {
            mono.saturating_add(delay)
        },
        interval: if kind == 1 { delay } else { 0 },
        eligible_turn: turn.saturating_add(1),
        kind,
        function,
        extra,
        active: true,
    }
}

pub fn clear_timer(timers: &mut Vec<Timer>, id: u64, kind: i32) {
    timers.retain(|timer| timer.id != id || timer.kind != kind);
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "timer delays arrive as JavaScript numbers, matching the existing host conversion"
)]
fn number_arg(value: Option<&Value<'_>>) -> rquickjs::Result<i64> {
    let Some(value) = value else { return Ok(0) };
    let Coerced(number) = Coerced::<f64>::from_js(value.ctx(), value.clone())?;
    Ok(if number.is_finite() { number as i64 } else { 0 })
}

pub(super) const CONSOLE_DECLARATIONS: &str = r#"
declare const console: {
  log(...values: unknown[]): void;
  info(...values: unknown[]): void;
  warn(...values: unknown[]): void;
  error(...values: unknown[]): void;
  debug(...values: unknown[]): void;
  trace(...values: unknown[]): void;
  time(label?: string): void;
  timeLog(label?: string): void;
  timeEnd(label?: string): void;
};
"#;

pub(super) const TIMER_DECLARATIONS: &str = r#"
declare function setTimeout<Args extends unknown[]>(callback: (...args: Args) => void, delay?: number, ...args: Args): number;
declare function clearTimeout(id?: number): void;
declare function setInterval<Args extends unknown[]>(callback: (...args: Args) => void, delay?: number, ...args: Args): number;
declare function clearInterval(id?: number): void;
"#;

pub(super) const PERFORMANCE_DECLARATIONS: &str = r#"
interface ImpastoPerformanceEntry {
  readonly name: string;
  readonly entryType: "mark" | "measure";
  readonly startTime: number;
  readonly duration: number;
  readonly detail: unknown;
}
declare const performance: {
  now(): number;
  mark(name: string, options?: { startTime?: number; detail?: unknown }): ImpastoPerformanceEntry;
  measure(name: string, startMark?: string, endMark?: string): ImpastoPerformanceEntry;
  measure(name: string, options: { start?: string | number; end?: string | number; duration?: number; detail?: unknown }): ImpastoPerformanceEntry;
  getEntries(): ImpastoPerformanceEntry[];
  getEntriesByName(name: string, type?: string): ImpastoPerformanceEntry[];
  getEntriesByType(type: string): ImpastoPerformanceEntry[];
  clearMarks(name?: string): void;
  clearMeasures(name?: string): void;
};
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_user_timing_propagates_throwing_dom_exception_getter() {
        let rt = rquickjs::Runtime::new().unwrap();
        let ctx = rquickjs::Context::full(&rt).unwrap();
        ctx.with(|ctx| {
            ctx.eval::<(), _>(
                r#"Object.defineProperty(globalThis, "DOMException", {
                    get() { throw new Error("boom"); }
                });"#,
            )
            .unwrap();
            let err = install_user_timing(&ctx, || 0.0, None).unwrap_err();
            assert!(matches!(err, rquickjs::Error::Exception));
            let caught = ctx.catch();
            assert!(
                caught
                    .into_object()
                    .and_then(|o| o.get::<_, String>("message").ok())
                    .is_some_and(|m| m == "boom")
            );
        });
    }
}

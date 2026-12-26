//! Pure-data native animation timeline (`MotionTimeline`).
//!
//! Supports `Timing`, `Spring`, `Decay`, `Keyframes`, `Delay`, `Sequence`, `Parallel`,
//! `Stagger`, and `Loop`, with `StartPolicy` first-frame stall alignment, exact zero-loss
//! stage transitions, velocity inheritance, and deterministic `earliest_deadline_ms`.
//!
//! Zero dependency on `Tree` or QuickJS: UI and Raster (`CompositorProgram`) execute this
//! exact same Rust evaluator.

use super::graph::{MotionGraph, ValueId};
use super::{DecaySimulation, Easing, MotionEndReason, RestThreshold, Simulation, Spring, Tween};

/// Unique identifier for an active timeline run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TimelineId(pub u64);

/// Timeline-level start alignment strategy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum StartPolicy {
    /// Shifts the timeline start forward after an unusually long initial stall (`> 48ms`),
    /// preserving ~1 frame (`16ms`) of progress without breaking delays or retargeted springs.
    #[default]
    FirstDisplayFrame,
    /// Uses the exact logical start timestamp without stall adjustment.
    AbsoluteTime,
    /// Continues from a predecessor's exact end timestamp / velocity (sequence steps, retargets).
    ContinueFromPrevious,
}

/// One stop in a normalized `Keyframes` animation (`offset` in `0.0..=1.0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyframeStop {
    pub offset: f32,
    pub value: f32,
    pub easing: Easing,
}

/// Immutable animation tree specification (`AnimationSpec` in JS).
#[derive(Clone, Debug, PartialEq)]
pub enum TimelineSpec {
    Timing {
        target: ValueId,
        from: Option<f32>,
        to: f32,
        duration_ms: f64,
        easing: Easing,
    },
    Spring {
        target: ValueId,
        from: Option<f32>,
        to: f32,
        stiffness: f32,
        damping: f32,
        mass: f32,
        velocity: Option<f32>,
        threshold: RestThreshold,
    },
    Decay {
        target: ValueId,
        from: Option<f32>,
        velocity: Option<f32>,
        deceleration: f64,
        clamp: Option<[f32; 2]>,
        bounce: bool,
        threshold: RestThreshold,
    },
    Keyframes {
        target: ValueId,
        duration_ms: f64,
        stops: Vec<KeyframeStop>,
    },
    Delay {
        duration_ms: f64,
    },
    Sequence(Vec<TimelineSpec>),
    Parallel(Vec<TimelineSpec>),
    Stagger {
        delay_ms: f64,
        children: Vec<TimelineSpec>,
    },
    Loop {
        body: Box<TimelineSpec>,
        /// `None` means infinite loop.
        iterations: Option<u32>,
    },
}

impl TimelineSpec {
    /// Returns true if this timeline tree contains an infinite loop.
    pub fn is_infinite(&self) -> bool {
        match self {
            Self::Loop {
                iterations: None, ..
            } => true,
            Self::Loop { body, .. } => body.is_infinite(),
            Self::Sequence(items)
            | Self::Parallel(items)
            | Self::Stagger {
                children: items, ..
            } => items.iter().any(Self::is_infinite),
            _ => false,
        }
    }

    /// Collects all target `ValueId`s written by this spec.
    pub fn collect_targets(&self, out: &mut Vec<ValueId>) {
        match self {
            Self::Timing { target, .. }
            | Self::Spring { target, .. }
            | Self::Decay { target, .. }
            | Self::Keyframes { target, .. } => {
                if !out.contains(target) {
                    out.push(*target);
                }
            }
            Self::Delay { .. } => {}
            Self::Sequence(items)
            | Self::Parallel(items)
            | Self::Stagger {
                children: items, ..
            } => {
                for item in items {
                    item.collect_targets(out);
                }
            }
            Self::Loop { body, .. } => body.collect_targets(out),
        }
    }

    pub fn remap_value_ids(&mut self, map: &mut impl FnMut(ValueId) -> ValueId) {
        match self {
            Self::Timing { target, .. }
            | Self::Spring { target, .. }
            | Self::Decay { target, .. }
            | Self::Keyframes { target, .. } => *target = map(*target),
            Self::Delay { .. } => {}
            Self::Sequence(items)
            | Self::Parallel(items)
            | Self::Stagger {
                children: items, ..
            } => {
                for item in items {
                    item.remap_value_ids(map);
                }
            }
            Self::Loop { body, .. } => body.remap_value_ids(map),
        }
    }

    /// Conservative finite duration upper bound in milliseconds (`None` for infinite loops).
    pub fn upper_bound_duration_ms(&self) -> Option<f64> {
        match self {
            Self::Timing { duration_ms, .. }
            | Self::Keyframes { duration_ms, .. }
            | Self::Delay { duration_ms } => Some(duration_ms.max(0.0)),
            Self::Spring { .. } => Some(30_000.0),
            Self::Decay {
                deceleration,
                threshold,
                velocity,
                ..
            } => {
                let tau = super::Decay::Rate(*deceleration).tau_ms().max(1.0);
                let v0 = velocity.unwrap_or(1000.0).abs() / 1000.0;
                let v_min = threshold.velocity.max(1e-5);
                Some((tau * f64::from((v0.max(v_min) / v_min).ln()) + 1.0).min(30_000.0))
            }
            Self::Sequence(items) => {
                let mut total = 0.0;
                for item in items {
                    total += item.upper_bound_duration_ms()?;
                }
                Some(total)
            }
            Self::Parallel(items) => {
                let mut max_ms = 0.0_f64;
                for item in items {
                    max_ms = max_ms.max(item.upper_bound_duration_ms()?);
                }
                Some(max_ms)
            }
            Self::Stagger { delay_ms, children } => {
                let mut max_ms = 0.0_f64;
                for (index, item) in children.iter().enumerate() {
                    let start = delay_ms.max(0.0) * (index as f64);
                    max_ms = max_ms.max(start + item.upper_bound_duration_ms()?);
                }
                Some(max_ms)
            }
            Self::Loop {
                body,
                iterations: Some(count),
            } => Some(body.upper_bound_duration_ms()? * f64::from(*count)),
            Self::Loop {
                iterations: None, ..
            } => None,
        }
    }
}

/// Result of advancing a running timeline node.
#[derive(Clone, Copy, Debug, PartialEq)]
enum StepOutcome {
    Running,
    /// Completed at exact logical timestamp `end_ms` (may be `< now_ms` so subsequent
    /// `Sequence` steps start immediately with zero accumulated time loss).
    Completed {
        end_ms: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
enum ActiveNode {
    Timing {
        target: ValueId,
        from: Option<f32>,
        to: f32,
        duration_ms: f64,
        easing: Easing,
        started: Option<(f64, Tween)>,
    },
    Spring {
        target: ValueId,
        from: Option<f32>,
        to: f32,
        stiffness: f32,
        damping: f32,
        mass: f32,
        velocity: Option<f32>,
        threshold: RestThreshold,
        started: Option<(f64, Spring)>,
        completed_end_ms: Option<f64>,
    },
    Decay {
        target: ValueId,
        from: Option<f32>,
        velocity: Option<f32>,
        deceleration: f64,
        clamp: Option<[f32; 2]>,
        bounce: bool,
        threshold: RestThreshold,
        started: Option<(f64, DecaySimulation)>,
        completed_end_ms: Option<f64>,
    },
    Keyframes {
        target: ValueId,
        duration_ms: f64,
        stops: Vec<KeyframeStop>,
        started_ms: Option<f64>,
    },
    Delay {
        duration_ms: f64,
        started_ms: Option<f64>,
    },
    Sequence {
        steps: Vec<ActiveNode>,
        current: usize,
        next_start_ms: Option<f64>,
    },
    Parallel {
        children: Vec<ActiveNode>,
        completed_end_ms: Vec<Option<f64>>,
    },
    Stagger {
        delay_ms: f64,
        children: Vec<ActiveNode>,
        completed_end_ms: Vec<Option<f64>>,
        started_ms: Option<f64>,
    },
    Loop {
        template: TimelineSpec,
        iterations: Option<u32>,
        completed_iters: u32,
        current: Box<ActiveNode>,
        iter_start_ms: Option<f64>,
    },
}

impl ActiveNode {
    fn from_spec(spec: &TimelineSpec) -> Self {
        match spec {
            TimelineSpec::Timing {
                target,
                from,
                to,
                duration_ms,
                easing,
            } => Self::Timing {
                target: *target,
                from: *from,
                to: *to,
                duration_ms: duration_ms.max(0.0),
                easing: *easing,
                started: None,
            },
            TimelineSpec::Spring {
                target,
                from,
                to,
                stiffness,
                damping,
                mass,
                velocity,
                threshold,
            } => Self::Spring {
                target: *target,
                from: *from,
                to: *to,
                stiffness: *stiffness,
                damping: *damping,
                mass: *mass,
                velocity: *velocity,
                threshold: *threshold,
                started: None,
                completed_end_ms: None,
            },
            TimelineSpec::Decay {
                target,
                from,
                velocity,
                deceleration,
                clamp,
                bounce,
                threshold,
            } => Self::Decay {
                target: *target,
                from: *from,
                velocity: *velocity,
                deceleration: *deceleration,
                clamp: *clamp,
                bounce: *bounce,
                threshold: *threshold,
                started: None,
                completed_end_ms: None,
            },
            TimelineSpec::Keyframes {
                target,
                duration_ms,
                stops,
            } => Self::Keyframes {
                target: *target,
                duration_ms: duration_ms.max(0.0),
                stops: stops.clone(),
                started_ms: None,
            },
            TimelineSpec::Delay { duration_ms } => Self::Delay {
                duration_ms: duration_ms.max(0.0),
                started_ms: None,
            },
            TimelineSpec::Sequence(items) => Self::Sequence {
                steps: items.iter().map(Self::from_spec).collect(),
                current: 0,
                next_start_ms: None,
            },
            TimelineSpec::Parallel(items) => {
                let len = items.len();
                Self::Parallel {
                    children: items.iter().map(Self::from_spec).collect(),
                    completed_end_ms: vec![None; len],
                }
            }
            TimelineSpec::Stagger { delay_ms, children } => {
                let len = children.len();
                Self::Stagger {
                    delay_ms: delay_ms.max(0.0),
                    children: children.iter().map(Self::from_spec).collect(),
                    completed_end_ms: vec![None; len],
                    started_ms: None,
                }
            }
            TimelineSpec::Loop { body, iterations } => Self::Loop {
                template: (**body).clone(),
                iterations: *iterations,
                completed_iters: 0,
                current: Box::new(Self::from_spec(body)),
                iter_start_ms: None,
            },
        }
    }

    /// Resets per-iteration runtime state in place so `Loop` wraparounds reuse existing
    /// child `Box`/`Vec` allocations with zero heap allocations.
    fn reset_for_loop(&mut self) {
        match self {
            Self::Timing { started, .. } => {
                *started = None;
            }
            Self::Spring {
                started,
                completed_end_ms,
                ..
            } => {
                *started = None;
                *completed_end_ms = None;
            }
            Self::Decay {
                started,
                completed_end_ms,
                ..
            } => {
                *started = None;
                *completed_end_ms = None;
            }
            Self::Keyframes { started_ms, .. } | Self::Delay { started_ms, .. } => {
                *started_ms = None;
            }
            Self::Sequence {
                steps,
                current,
                next_start_ms,
            } => {
                *current = 0;
                *next_start_ms = None;
                for step in steps {
                    step.reset_for_loop();
                }
            }
            Self::Parallel {
                children,
                completed_end_ms,
            } => {
                completed_end_ms.fill(None);
                for child in children {
                    child.reset_for_loop();
                }
            }
            Self::Stagger {
                children,
                completed_end_ms,
                started_ms,
                ..
            } => {
                *started_ms = None;
                completed_end_ms.fill(None);
                for child in children {
                    child.reset_for_loop();
                }
            }
            Self::Loop {
                completed_iters,
                current,
                iter_start_ms,
                ..
            } => {
                *completed_iters = 0;
                *iter_start_ms = None;
                current.reset_for_loop();
            }
        }
    }

    fn shift_start(&mut self, delta_ms: f64) {
        match self {
            Self::Timing { started, .. } => {
                if let Some((start, _)) = started {
                    *start += delta_ms;
                }
            }
            Self::Spring {
                started,
                completed_end_ms,
                ..
            } => {
                if let Some((start, _)) = started {
                    *start += delta_ms;
                }
                if let Some(end) = completed_end_ms {
                    *end += delta_ms;
                }
            }
            Self::Decay {
                started,
                completed_end_ms,
                ..
            } => {
                if let Some((start, _)) = started {
                    *start += delta_ms;
                }
                if let Some(end) = completed_end_ms {
                    *end += delta_ms;
                }
            }
            Self::Keyframes { started_ms, .. } | Self::Delay { started_ms, .. } => {
                if let Some(start) = started_ms {
                    *start += delta_ms;
                }
            }
            Self::Sequence {
                steps,
                next_start_ms,
                ..
            } => {
                if let Some(start) = next_start_ms {
                    *start += delta_ms;
                }
                for step in steps {
                    step.shift_start(delta_ms);
                }
            }
            Self::Parallel { children, .. } => {
                for child in children {
                    child.shift_start(delta_ms);
                }
            }
            Self::Stagger {
                children,
                started_ms,
                ..
            } => {
                if let Some(start) = started_ms {
                    *start += delta_ms;
                }
                for child in children {
                    child.shift_start(delta_ms);
                }
            }
            Self::Loop {
                current,
                iter_start_ms,
                ..
            } => {
                if let Some(start) = iter_start_ms {
                    *start += delta_ms;
                }
                current.shift_start(delta_ms);
            }
        }
    }

    fn tick(&mut self, start_ms: f64, now_ms: f64, graph: &mut MotionGraph) -> StepOutcome {
        if now_ms < start_ms {
            return StepOutcome::Running;
        }
        match self {
            Self::Timing {
                target,
                from,
                to,
                duration_ms,
                easing,
                started,
            } => {
                let (s_ms, tween) = *started.get_or_insert_with(|| {
                    let x0 = from.unwrap_or_else(|| graph.get(*target).unwrap_or(0.0));
                    (
                        start_ms,
                        Tween {
                            from: x0,
                            to: *to,
                            duration_ms: *duration_ms,
                            easing: *easing,
                        },
                    )
                });
                let elapsed = (now_ms - s_ms).max(0.0);
                if tween.done(elapsed) {
                    graph.set_with_velocity(*target, tween.to, 0.0);
                    StepOutcome::Completed {
                        end_ms: s_ms + tween.duration_ms,
                    }
                } else {
                    let x = tween.x(elapsed);
                    let v_per_sec = tween.dx(elapsed) * 1000.0;
                    graph.set_with_velocity(*target, x, v_per_sec);
                    StepOutcome::Running
                }
            }
            Self::Spring {
                target,
                from,
                to,
                stiffness,
                damping,
                mass,
                velocity,
                threshold,
                started,
                completed_end_ms,
            } => {
                if let Some(end_ms) = *completed_end_ms {
                    return StepOutcome::Completed { end_ms };
                }
                let (s_ms, spring) = *started.get_or_insert_with(|| {
                    let x0 = from.unwrap_or_else(|| graph.get(*target).unwrap_or(0.0));
                    let v0_per_sec = velocity.unwrap_or_else(|| graph.velocity(*target));
                    (
                        start_ms,
                        Spring::from_params(
                            x0, v0_per_sec, *to, *stiffness, *damping, *mass, *threshold,
                        ),
                    )
                });
                let elapsed = (now_ms - s_ms).max(0.0);
                if !elapsed.is_finite()
                    || elapsed >= Spring::MAX_DURATION_MS
                    || spring.done(elapsed)
                {
                    graph.set_with_velocity(*target, spring.target, 0.0);
                    *completed_end_ms = Some(now_ms);
                    StepOutcome::Completed { end_ms: now_ms }
                } else {
                    let x = spring.x(elapsed);
                    let v_per_sec = spring.dx(elapsed) * 1000.0;
                    graph.set_with_velocity(*target, x, v_per_sec);
                    StepOutcome::Running
                }
            }
            Self::Decay {
                target,
                from,
                velocity,
                deceleration,
                clamp,
                bounce,
                threshold,
                started,
                completed_end_ms,
            } => {
                if let Some(end_ms) = *completed_end_ms {
                    return StepOutcome::Completed { end_ms };
                }
                let (s_ms, decay) = *started.get_or_insert_with(|| {
                    let x0 = from.unwrap_or_else(|| graph.get(*target).unwrap_or(0.0));
                    let v0_per_sec = velocity.unwrap_or_else(|| graph.velocity(*target));
                    (
                        start_ms,
                        DecaySimulation::from_params(
                            x0,
                            v0_per_sec,
                            *deceleration,
                            *clamp,
                            *bounce,
                            *threshold,
                        ),
                    )
                });
                let elapsed = (now_ms - s_ms).max(0.0);
                let (x, v_per_ms, done) = decay.sample_all(elapsed);
                if done {
                    graph.set_with_velocity(*target, x, 0.0);
                    *completed_end_ms = Some(now_ms);
                    StepOutcome::Completed { end_ms: now_ms }
                } else {
                    graph.set_with_velocity(*target, x, v_per_ms * 1000.0);
                    StepOutcome::Running
                }
            }
            Self::Keyframes {
                target,
                duration_ms,
                stops,
                started_ms,
            } => {
                let s_ms = *started_ms.get_or_insert(start_ms);
                if stops.is_empty() {
                    return StepOutcome::Completed {
                        end_ms: s_ms + *duration_ms,
                    };
                }
                let elapsed = (now_ms - s_ms).max(0.0);
                if *duration_ms <= 0.0 || elapsed >= *duration_ms {
                    let last = stops.last().map_or(0.0, |s| s.value);
                    graph.set_with_velocity(*target, last, 0.0);
                    return StepOutcome::Completed {
                        end_ms: s_ms + *duration_ms,
                    };
                }
                let progress = crate::cast::f32_from_f64((elapsed / *duration_ms).clamp(0.0, 1.0));
                let (val, vel_per_sec) = sample_keyframes(stops, progress, *duration_ms);
                graph.set_with_velocity(*target, val, vel_per_sec);
                StepOutcome::Running
            }
            Self::Delay {
                duration_ms,
                started_ms,
            } => {
                let s_ms = *started_ms.get_or_insert(start_ms);
                let end_ms = s_ms + *duration_ms;
                if now_ms >= end_ms {
                    StepOutcome::Completed { end_ms }
                } else {
                    StepOutcome::Running
                }
            }
            Self::Sequence {
                steps,
                current,
                next_start_ms,
            } => {
                let mut cursor_start = *next_start_ms.get_or_insert(start_ms);
                while *current < steps.len() {
                    match steps[*current].tick(cursor_start, now_ms, graph) {
                        StepOutcome::Running => {
                            *next_start_ms = Some(cursor_start);
                            return StepOutcome::Running;
                        }
                        StepOutcome::Completed { end_ms } => {
                            *current += 1;
                            cursor_start = end_ms;
                            *next_start_ms = Some(cursor_start);
                        }
                    }
                }
                StepOutcome::Completed {
                    end_ms: cursor_start,
                }
            }
            Self::Parallel {
                children,
                completed_end_ms,
            } => {
                if children.is_empty() {
                    return StepOutcome::Completed { end_ms: start_ms };
                }
                let mut all_done = true;
                let mut max_end = start_ms;
                for (child, end_slot) in children.iter_mut().zip(completed_end_ms.iter_mut()) {
                    if let Some(end_ms) = *end_slot {
                        max_end = max_end.max(end_ms);
                        continue;
                    }
                    match child.tick(start_ms, now_ms, graph) {
                        StepOutcome::Running => {
                            all_done = false;
                        }
                        StepOutcome::Completed { end_ms } => {
                            *end_slot = Some(end_ms);
                            max_end = max_end.max(end_ms);
                        }
                    }
                }
                if all_done {
                    StepOutcome::Completed { end_ms: max_end }
                } else {
                    StepOutcome::Running
                }
            }
            Self::Stagger {
                delay_ms,
                children,
                completed_end_ms,
                started_ms,
            } => {
                let base_start = *started_ms.get_or_insert(start_ms);
                if children.is_empty() {
                    return StepOutcome::Completed { end_ms: base_start };
                }
                let mut all_done = true;
                let mut max_end = base_start;
                for (index, (child, end_slot)) in children
                    .iter_mut()
                    .zip(completed_end_ms.iter_mut())
                    .enumerate()
                {
                    if let Some(end_ms) = *end_slot {
                        max_end = max_end.max(end_ms);
                        continue;
                    }
                    let child_start = base_start + *delay_ms * (index as f64);
                    if now_ms < child_start {
                        all_done = false;
                        continue;
                    }
                    match child.tick(child_start, now_ms, graph) {
                        StepOutcome::Running => {
                            all_done = false;
                        }
                        StepOutcome::Completed { end_ms } => {
                            *end_slot = Some(end_ms);
                            max_end = max_end.max(end_ms);
                        }
                    }
                }
                if all_done {
                    StepOutcome::Completed { end_ms: max_end }
                } else {
                    StepOutcome::Running
                }
            }
            Self::Loop {
                template,
                iterations,
                completed_iters,
                current,
                iter_start_ms,
            } => {
                if *iterations == Some(0) {
                    return StepOutcome::Completed { end_ms: start_ms };
                }
                let mut cursor_start = *iter_start_ms.get_or_insert(start_ms);
                // Guard against zero-duration infinite loops spinning forever in one frame.
                const MAX_SPINS_PER_FRAME: u32 = 32;
                let mut spins = 0;
                loop {
                    match current.tick(cursor_start, now_ms, graph) {
                        StepOutcome::Running => {
                            *iter_start_ms = Some(cursor_start);
                            return StepOutcome::Running;
                        }
                        StepOutcome::Completed { end_ms } => {
                            *completed_iters = completed_iters.saturating_add(1);
                            if let Some(limit) = *iterations
                                && *completed_iters >= limit
                            {
                                return StepOutcome::Completed { end_ms };
                            }
                            let advanced = end_ms > cursor_start;
                            cursor_start = end_ms;
                            *iter_start_ms = Some(cursor_start);
                            let _ = template;
                            current.reset_for_loop();
                            spins += 1;
                            if !advanced || spins >= MAX_SPINS_PER_FRAME {
                                // Yield until the next frame to prevent single-frame infinite spin.
                                return StepOutcome::Running;
                            }
                        }
                    }
                }
            }
        }
    }

    fn remap_value_ids(&mut self, map: &mut impl FnMut(ValueId) -> ValueId) {
        match self {
            Self::Timing { target, .. }
            | Self::Spring { target, .. }
            | Self::Decay { target, .. }
            | Self::Keyframes { target, .. } => *target = map(*target),
            Self::Delay { .. } => {}
            Self::Sequence { steps, .. } => {
                for step in steps {
                    step.remap_value_ids(map);
                }
            }
            Self::Parallel { children, .. } | Self::Stagger { children, .. } => {
                for child in children {
                    child.remap_value_ids(map);
                }
            }
            Self::Loop {
                template, current, ..
            } => {
                template.remap_value_ids(map);
                current.remap_value_ids(map);
            }
        }
    }

    fn snap_to_end(&self, graph: &mut MotionGraph) {
        match self {
            Self::Timing { target, to, .. } | Self::Spring { target, to, .. } => {
                graph.set_with_velocity(*target, *to, 0.0);
            }
            Self::Decay {
                target,
                from,
                velocity,
                deceleration,
                clamp,
                bounce,
                threshold,
                started,
                ..
            } => {
                let terminal = if let Some((_, decay)) = started {
                    decay.terminal()
                } else {
                    let x0 = from.unwrap_or_else(|| graph.get(*target).unwrap_or(0.0));
                    let v0 = velocity.unwrap_or_else(|| graph.velocity(*target));
                    DecaySimulation::from_params(x0, v0, *deceleration, *clamp, *bounce, *threshold)
                        .terminal()
                };
                graph.set_with_velocity(*target, terminal, 0.0);
            }
            Self::Keyframes { target, stops, .. } => {
                if let Some(last) = stops.last() {
                    graph.set_with_velocity(*target, last.value, 0.0);
                }
            }
            Self::Delay { .. } => {}
            Self::Sequence { steps, current, .. } => {
                for step in steps.iter().skip(*current) {
                    step.snap_to_end(graph);
                }
            }
            Self::Parallel {
                children,
                completed_end_ms,
            }
            | Self::Stagger {
                children,
                completed_end_ms,
                ..
            } => {
                for (child, done) in children.iter().zip(completed_end_ms.iter()) {
                    if done.is_none() {
                        child.snap_to_end(graph);
                    }
                }
            }
            Self::Loop {
                current,
                iterations: Some(limit),
                completed_iters,
                ..
            } if *completed_iters < *limit => {
                current.snap_to_end(graph);
            }
            Self::Loop { .. } => {}
        }
    }
}

fn sample_keyframes(stops: &[KeyframeStop], progress: f32, duration_ms: f64) -> (f32, f32) {
    if stops.len() == 1 || progress <= stops[0].offset {
        return (stops[0].value, 0.0);
    }
    let last = stops.len() - 1;
    if progress >= stops[last].offset {
        return (stops[last].value, 0.0);
    }
    for i in 0..last {
        let a = stops[i];
        let b = stops[i + 1];
        if progress <= b.offset {
            let span = (b.offset - a.offset).max(1e-6);
            let local_t = ((progress - a.offset) / span).clamp(0.0, 1.0);
            let tween = Tween {
                from: a.value,
                to: b.value,
                duration_ms: duration_ms * f64::from(span),
                easing: b.easing,
            };
            let local_ms = f64::from(local_t) * tween.duration_ms;
            return (tween.x(local_ms), tween.dx(local_ms) * 1000.0);
        }
    }
    (stops[last].value, 0.0)
}

/// Live running timeline instance.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveTimeline {
    pub id: TimelineId,
    pub start_policy: StartPolicy,
    pub started_ms: f64,
    pub frame_rate_hz: Option<f32>,
    pub is_infinite: bool,
    pub targets: Vec<ValueId>,
    expected_end_ms: Option<f64>,
    first_frame_checked: bool,
    root: ActiveNode,
}

/// Result of ticking an [`ActiveTimeline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimelineTick {
    Running,
    Completed,
}

impl ActiveTimeline {
    /// Threshold above which a first display frame is treated as a layout/setup stall.
    const FIRST_FRAME_STALL_MS: f64 = 48.0;
    /// Nominal single-frame progress preserved when aligning after a first-frame stall.
    const FIRST_FRAME_PRESERVE_MS: f64 = 16.0;

    pub fn new(
        id: TimelineId,
        spec: &TimelineSpec,
        started_ms: f64,
        start_policy: StartPolicy,
        frame_rate_hz: Option<f32>,
    ) -> Self {
        let mut targets = Vec::new();
        spec.collect_targets(&mut targets);
        let is_infinite = spec.is_infinite();
        let expected_end_ms = spec.upper_bound_duration_ms().map(|d| started_ms + d);
        Self {
            id,
            start_policy,
            started_ms,
            frame_rate_hz: frame_rate_hz.filter(|hz| hz.is_finite() && *hz > 0.0),
            is_infinite,
            targets,
            expected_end_ms,
            first_frame_checked: start_policy != StartPolicy::FirstDisplayFrame,
            root: ActiveNode::from_spec(spec),
        }
    }

    /// Remaps every [`ValueId`] stored in `targets` and the active node tree in place.
    pub fn remap_value_ids(&mut self, mut map: impl FnMut(ValueId) -> ValueId) {
        for target in &mut self.targets {
            *target = map(*target);
        }
        self.root.remap_value_ids(&mut map);
    }

    /// Advances the timeline to `now_ms`, writing updated values into `graph`.
    pub fn tick(&mut self, now_ms: f64, graph: &mut MotionGraph) -> TimelineTick {
        if !now_ms.is_finite() {
            self.root.snap_to_end(graph);
            return TimelineTick::Completed;
        }
        if !self.first_frame_checked {
            self.first_frame_checked = true;
            let lag = now_ms - self.started_ms;
            if lag > Self::FIRST_FRAME_STALL_MS {
                let shift = lag - Self::FIRST_FRAME_PRESERVE_MS;
                self.started_ms += shift;
                if let Some(end) = &mut self.expected_end_ms {
                    *end += shift;
                }
                self.root.shift_start(shift);
            }
        }
        match self.root.tick(self.started_ms, now_ms, graph) {
            StepOutcome::Running => TimelineTick::Running,
            StepOutcome::Completed { .. } => TimelineTick::Completed,
        }
    }

    /// Forces the timeline to settle. Returns `finished` boolean for `AnimationHandle`.
    pub fn finish(&mut self, graph: &mut MotionGraph, reason: MotionEndReason) -> bool {
        match reason {
            MotionEndReason::Completed => {
                if !self.is_infinite {
                    self.root.snap_to_end(graph);
                    true
                } else {
                    false
                }
            }
            MotionEndReason::ReducedMotion => {
                if self.is_infinite {
                    false
                } else {
                    self.root.snap_to_end(graph);
                    true
                }
            }
            MotionEndReason::Cancelled
            | MotionEndReason::Interrupted
            | MotionEndReason::TargetRemoved
            | MotionEndReason::RuntimeDisposed => false,
        }
    }

    /// Earliest conservative deadline for finite timelines; `None` for infinite loops.
    pub fn deadline_ms(&self) -> Option<f64> {
        if self.is_infinite {
            None
        } else {
            self.expected_end_ms
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_transitions_with_zero_time_loss_across_multiple_short_steps() {
        let mut graph = MotionGraph::new();
        let x = graph.create_value(0.0);
        let spec = TimelineSpec::Sequence(vec![
            TimelineSpec::Timing {
                target: x,
                from: Some(0.0),
                to: 10.0,
                duration_ms: 10.0,
                easing: Easing::Linear,
            },
            TimelineSpec::Timing {
                target: x,
                from: Some(10.0),
                to: 30.0,
                duration_ms: 20.0,
                easing: Easing::Linear,
            },
        ]);
        let mut tl =
            ActiveTimeline::new(TimelineId(1), &spec, 100.0, StartPolicy::AbsoluteTime, None);

        // Jumping directly to 120ms (10ms into stage 2) must land cleanly at x = 20.0!
        assert_eq!(tl.tick(120.0, &mut graph), TimelineTick::Running);
        assert!((graph.get(x).unwrap() - 20.0).abs() < 1e-4);

        // At 130ms, completes cleanly at 30.0.
        assert_eq!(tl.tick(130.0, &mut graph), TimelineTick::Completed);
        assert!((graph.get(x).unwrap() - 30.0).abs() < 1e-4);
    }

    #[test]
    fn first_frame_stall_preserves_one_frame_progress_and_infinite_loop_has_no_deadline() {
        let mut graph = MotionGraph::new();
        let x = graph.create_value(0.0);
        let spec = TimelineSpec::Timing {
            target: x,
            from: Some(0.0),
            to: 100.0,
            duration_ms: 160.0,
            easing: Easing::Linear,
        };
        let mut tl = ActiveTimeline::new(
            TimelineId(2),
            &spec,
            0.0,
            StartPolicy::FirstDisplayFrame,
            None,
        );
        // First display frame arrives 120ms late -> shifts start to 104ms, preserving 16ms (10%).
        assert_eq!(tl.tick(120.0, &mut graph), TimelineTick::Running);
        assert!((graph.get(x).unwrap() - 10.0).abs() < 1e-3);

        // Infinite loop reports no deadline and stops cleanly on ReducedMotion.
        let loop_spec = TimelineSpec::Loop {
            body: Box::new(TimelineSpec::Timing {
                target: x,
                from: Some(0.0),
                to: 1.0,
                duration_ms: 0.0,
                easing: Easing::Linear,
            }),
            iterations: None,
        };
        let mut infinite = ActiveTimeline::new(
            TimelineId(3),
            &loop_spec,
            0.0,
            StartPolicy::AbsoluteTime,
            None,
        );
        assert!(infinite.deadline_ms().is_none());
        // Zero-duration infinite loop does not hang!
        assert_eq!(infinite.tick(16.0, &mut graph), TimelineTick::Running);
        assert!(!infinite.finish(&mut graph, MotionEndReason::ReducedMotion));
    }

    #[test]
    fn sampling_matches_across_60_90_and_120_hz() {
        let make_run = |step_ms: f64| {
            let mut graph = MotionGraph::new();
            let v = graph.create_value(0.0);
            let spec = TimelineSpec::Spring {
                target: v,
                from: Some(0.0),
                to: 1.0,
                stiffness: 300.0,
                damping: 24.0,
                mass: 1.0,
                velocity: Some(0.0),
                threshold: RestThreshold::UNIT,
            };
            let mut tl =
                ActiveTimeline::new(TimelineId(4), &spec, 0.0, StartPolicy::AbsoluteTime, None);
            let mut t = step_ms;
            while t < 360.0 {
                tl.tick(t, &mut graph);
                t += step_ms;
            }
            tl.tick(360.0, &mut graph);
            graph.get(v).unwrap()
        };
        let at_60 = make_run(1000.0 / 60.0);
        let at_90 = make_run(1000.0 / 90.0);
        let at_120 = make_run(1000.0 / 120.0);
        assert!((at_60 - at_90).abs() < 1e-5);
        assert!((at_60 - at_120).abs() < 1e-5);
    }
}

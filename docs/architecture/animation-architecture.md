# Animation Architecture (v2)

> Status: Adopted design baseline (replaces single-property `CompositorTrack`-only animation expansion).
> Scope: `crates/engine/src/motion`, `crates/engine/src/scene`, `crates/runtime-js`, `crates/embedder`, `crates/impasto-api`, `packages/`.

## 1. Motivation & Design Principles

Impasto already has a strong rendering and scheduling foundation—Rust-backed Solid2 reactivity, Taffy layout, Skia/SkSL rendering, and an off-thread Raster `CompositorMode` formally verified with TLA+ (`just vsync-check`). However, UI animations written in JS previously had to fall back to per-frame `onFrame` / `requestAnimationFrame` loops mutating stringified CSS `transform` styles on the UI thread, which caused:

1. Passive `onFrame` confusion (forgetting `requestFrame()` froze animations; active `onFrame` subscriptions triggered `CompositorBlockReason::GlobalFrameHook`, disabling off-thread compositor scrolling).
2. `requestAnimationFrame` lacking a standard frame-synchronized timestamp argument aligned with `performance.now()`.
3. Per-frame string formatting + Rust CSS transform parsing + UI-thread wakeups for pure visual motions.
4. No way to express shared, derived physics (e.g., `useSquashy`'s `sx = (1 + (1 - y) * wide) * p`, `sy = y * p`) or multi-stage compositions (`sequence`, `parallel`, `stagger`, `loop`, `keyframes`) natively without JS per-frame callbacks.

This architecture centers on **three clear abstractions** backed by one shared pure-data Rust evaluation kernel:

```text
  TSX / Rust API:  createMotion / Presets / animate() (convenience sugar)
                          │  builds immutable AnimationSpec (construction != execution)
                          ▼
  MotionTimeline   Sequence / Parallel / Stagger / Delay / Loop / Keyframes
                   StartPolicy + unified MotionEndReason + single-fire Promise
                          │  drives leaf scalar simulations (Spring / Tween / Decay + RestThreshold)
                          ▼
  MotionGraph      MotionValue / DerivedValue (Interpolate / Arithmetic / DiffClamp)
                   static topological evaluation + dirty propagation (zero Solid2 / zero JS)
                          │
                          ▼
  MotionBinding    View (2D/Opacity/Color/Radius) │ Shader (32×f32 uniform) │ Scroll/Gesture │ Canvas
                          │
            ┌─────────────┴─────────────┐
            ▼                           ▼
      UI Thread Eval            Raster CompositorProgram
   (non-compositable /         (immutable subgraph snapshot;
    fallback properties)        zero UI wakeups across stages)
```

**Core invariants:**
- **No Solid2 reactive nodes for per-frame animation values.** `MotionGraph` stays purely native and thread-agnostic so it never pulls in UI-thread effects or JS cross-thread dependencies.
- **One evaluation kernel shared by UI and Raster.** `MotionGraph` and `MotionTimeline` have zero dependency on `Tree` or QuickJS; Raster evaluates an `Arc<CompiledProgram>` using the exact same Rust `eval(t_ms)` code as UI—zero drift between UI and Raster sampling.
- **Construction is separated from execution.** `timing()`, `spring()`, `decay()`, `keyframes()`, `sequence()`, `parallel()`, `stagger()`, `delay()`, `loop()` return immutable `AnimationSpec` data. Only `play(spec)` (and sugar `animate(node, targets, opts)`) starts a run and returns an `AnimationHandle`.
- **Every termination path settles once.** All completions, cancellations, replacements, node removals, `reduceMotion` snaps, and runtime disposals funnel through a single `MotionEndReason` pipeline.

---

## 2. Clocks, Units & Precision Contracts

Unifying clocks and units upfront prevents cross-layer drift:

| Dimension | Public JS API Unit | Internal Engine Representation | Conversion / Alignment Rule |
|---|---|---|---|
| **rAF timestamp** | `performance.now()` ms (`f64`) | `runtime.performance_now()` (relative to runtime `origin_ms`) | Sampled **once** at `fire_raf()` entry; shared by every callback in the batch |
| **`onFrame` delta** | Real elapsed `dtMs` (`f64`) | `mono_ms - last_frame_mono_ms` | Reset only on first frame & lifecycle resume (`set_paused(false)`); real stalls are reported truthfully, clamping belongs to `createAnimationLoop` / physics |
| **Motion clock** | `ms` (duration / delay) | Explicit `MotionClock` aligned with `target_ms` | Single conversion seam between `mono_ms` and `target_ms` |
| **Velocity** | **units / second** | Unified **units / second** at API boundary | Eliminates mismatch between internal `unit/ms` and JS physics `unit/s` |
| **Opacity** | `0.0 ..= 1.0` | `0.0 ..= 1.0` in `MotionGraph`; mapped via `compositor_alpha(v.clamp(0.0, 1.0) * 255.0)` only at layer write | Prevents `opacity: 1` turning into `1/255` |
| **Rotate** | `number` (rad) or `"45deg"` / `"0.5turn"` | `f32` radians | Normalized in decoder |
| **Spring rest threshold** | Per-`AnimProp` `RestThreshold { displacement, velocity }` | Shared by `Spring::done` and `MotionCurve::sample` | Translation `0.25pt`, angle `0.002rad`, scale/opacity `0.001` (fixes `0.5` premature termination on `Scale`/`Opacity`) |
| **Shader uniforms** | `uniform:<0..31>` or `uniformIndex.<name>` | `AnimProp::ShaderUniform(u8)` (up to 32 `f32` slots) | Reuses existing bundler `uniformIndex` and Raster override path |

---

## 3. Core Subsystem Specifications

### 3.1 `MotionGraph` (Native Value & Derived Graph)
- **Primitives**:
  - `MotionValue`: mutable native scalar slot (`motionValue(initial)`), readable asynchronously (`getValue()`) and settable (`set`, `setOffset`, `flattenOffset`, `extractOffset`).
  - `DerivedValue`: pure native nodes (`add`, `subtract`, `multiply`, `divide`, `modulo`, `interpolate` with number/color/angle output & clamp/extend/identity extrapolation, `diffClamp(min, max, { snap })`).
- **Evaluation**: Static topological order with dirty bit propagation. Supports shared multi-spring physics (e.g., Sakuga's `useSquashy` `sx`/`sy` expressions) natively without per-frame JS execution.
- **Anonymous values**: `animate(node, targets, opts)` creates anonymous `MotionValue`s bound to `(node, prop)` and reclaims them automatically when the handle terminates, so `animate()` and `MotionValue` share one engine path from day one.

### 3.2 `MotionTimeline` & `AnimationSpec` vs `AnimationHandle`
- **Pure data specs**:
  ```ts
  export interface AnimationSpec { /* immutable serializable timeline tree */ }
  export interface AnimationHandle {
    readonly id: number;
    readonly finished: Promise<{ finished: boolean; reason: MotionEndReason }>;
    stop(): void;
    finish(): void;
  }
  ```
- **Combinators**: `timing`, `spring`, `decay` (with `clamp` & `bounce`), `keyframes`, `delay`, `sequence`, `parallel`, `stagger(delayMs, items, { from?: "first" | "last" | "center" | number })`, `loop(spec, { iterations? })`.
- **Stage transitions**: `Sequence` steps begin at the exact logical `end_ms` of the prior step (zero frame gap, multiple short steps can advance within one frame). Zero-duration infinite loops are guarded against single-frame infinite spins.
- **Start policy** (timeline-level, not per-leaf blind reset):
  ```rust
  pub enum StartPolicy {
      /// Aligns entrance timeline after a long first-frame layout stall (a la `first_frame_stall`),
      /// preserving ~1 frame of progress without breaking delays or retargeted springs.
      FirstDisplayFrame,
      /// Uses exact logical start timestamp (deadlines, synced clocks).
      AbsoluteTime,
      /// Continues from predecessor's exact end timestamp / velocity (sequence steps, retargets, flings).
      ContinueFromPrevious,
  }
  ```
- **Unified termination (`MotionEndReason`)**:
  ```rust
  pub enum MotionEndReason {
      Completed,       // finished: true
      Cancelled,       // finished: false (stop())
      Interrupted,     // finished: false (replaced on conflicting target)
      TargetRemoved,   // finished: false (node removed / value released)
      ReducedMotion,   // finite -> snaps to end (finished: true); infinite loop -> stops (finished: false)
      RuntimeDisposed, // finished: false (session teardown)
  }
  ```
  Every removal path (`start_motion_entry`, `cancel_motion`, node release, shader replacement, style transition cancel, unstarted `Sequence` child removal) routes through one handler that resolves the handle's Promise exactly once and releases all JS GC roots & native slots.

### 3.3 `CompositorTrack` vs `CompositorProgram` (Off-Thread Raster Execution)
- **`CompositorTrack`** remains the fast path for single-curve scalar properties and existing scroll coast/bounce tracks.
- **`CompositorProgram`** carries an `Arc<CompiledProgram>` containing a self-contained compositable subgraph (active `Sequence`/`Stagger`/`Loop`/`Keyframes` + `DerivedValue` nodes + bound `LayerId`/`CompositorProp` targets). Raster evaluates stage transitions autonomously without waking UI on every phase boundary.
- **Admission**: Replace all-or-nothing silent clearing with explicit eligibility classification; UI re-enters only on cancellation, interruption, pointer input, non-compositable bindings (`borderRadius`, text `color`, 3D transforms until supported), or final completion.
- **Frame-rate hints**: Each leaf/timeline may specify `frameRate?: number` (Hz); active programs fold their highest requested Hz into `FrameCadence` / `CADisplayLink`.

### 3.4 Deadline Settlement & Lifecycle Protocol
Distinguish four host states explicitly:
1. **Visible & ticking**: Advance on vsync (`CompositorMode` or UI `on_frame`).
2. **Occluded / display-link stalled while runtime active**: Schedule a single timer at `earliest_deadline + grace_ms` (e.g., 50ms grace, skipped whenever frames are ticking) calling a dedicated `Session::advance_motion_deadline(time) -> MotionInvalidation` entry point.
   - Coordinates with `CompositorMode` ownership & latest snapshot before settling.
   - Never triggers `rAF`, `onFrame`, or unrelated layout; submits zero GPU frames when invisible.
   - Infinite loops never arm background deadline timers.
3. **App `Hidden` / `Paused`**: Respect existing lifecycle pause (`next_wake_ms() == None`); settle elapsed finite animations on resume.
4. **OS process suspended**: Settle by logical elapsed time on resume.

All changes to `WakeTimer` / `CompositorMode` / `advance_motion_deadline` must extend [VsyncOwnership.tla](../../tools/vsync-ownership/VsyncOwnership.tla) and pass `just vsync-check`.

### 3.5 Shared `FrameClock` for JS-Driven Loops (Canvas / Particles / Custom Physics)
- For animations that inherently require per-frame JS work (e.g., Sakuga's dynamic particle VFX, custom charts), provide a shared `FrameClock` + `createAnimationLoop` built on the standardized `requestAnimationFrame(nowMs)`:
  - Multiple loops share one rAF registration (no per-spring rAF explosion).
  - Supports deterministic manual stepping (`pause` / `advance`) for GPU frame-sheet tests.
  - Automatically acquires/releases `requestFrameRate("high")` and sleeps at 0 FPS when idle.
  - Never touches global `onFrame` (zero `GlobalFrameHook` interference).

---

## 4. Six-Phase Implementation Roadmap

Estimated total effort: **25–44 engineering days** across six independently verifiable phases.

| Phase | Scope | Est. Effort | Primary Targets |
|---|---|---:|---|
| **Phase 1** | Standard `rAF(performance_now)`, truthful `onFrame` elapsed `dt`, shared `FrameClock` + `createAnimationLoop`, `declarations.rs` globals, clock tests | 1–2 d | `crates/runtime-js`, `crates/javascript`, `crates/impasto-api`, `packages/sakuga`, `packages/glisse` |
| **Phase 2** | `RestThreshold` & unified UI/Raster `Spring` + `mass`/velocity unit normalization, `MotionEndReason` unification, `AnimationSpec` vs `play() -> AnimationHandle`, velocity-preserving retarget, `Opacity` 0..1 fix, minimal `MotionValue` slot foundation | 3–5 d | `crates/engine/src/motion`, `crates/engine/src/tree`, `crates/runtime-js` |
| **Phase 3** | Full `MotionGraph` (`DerivedValue`, `Interpolate`, `Arithmetic`, `DiffClamp`), `bindMotion` for View + 32-slot `ShaderUniform` (`uniformIndex`) + exposed `ScrollBinding` | 4–7 d | `crates/engine/src/motion`, `crates/engine/src/scene`, `crates/runtime-js` |
| **Phase 4** | `MotionTimeline` (`Sequence`, `Parallel`, `Stagger`, `Delay`, `Loop`, `Keyframes`), `StartPolicy` (`FirstDisplayFrame` / `first_frame_stall`), `createMotion` + presets + `reduceMotion` + per-animation `frameRate` | 5–8 d | `crates/engine/src/motion`, `crates/runtime-js`, `packages/` |
| **Phase 5** | `CompositorProgram` autonomous Raster execution, `advance_motion_deadline` (occluded grace timer vs paused lifecycle), TLA+ model extension (`just vsync-check`) | 5–10 d | `crates/engine/src/scene`, `crates/engine/src/host`, `tools/vsync-ownership` |
| **Phase 6** | `canvas.invalidate()`, staged Canvas native bindings (layer transform/opacity → draw group → path trim/geometry with bounds/damage/`PictureCache`), progressive migration of `glisse` & `sakuga` | 7–12 d | `crates/engine/src/canvas`, `crates/engine/src/raster`, `packages/glisse`, `packages/sakuga` |

### MVP v1 Convergence Scope
First milestone focuses on four closed-loop validation scenarios before migrating complex 3D/particle widgets:
1. Glisse `Spinner` (`Loop` + `Rotate`)
2. Standard spring button (`Spring` + retarget velocity inheritance + `RestThreshold`)
3. `Toast` enter/hold/exit (`Sequence` + `Delay` + single-fire `finished` Promise)
4. `ShaderEffect` progress ripple (`uniformIndex` + `ShaderUniform` off-thread)

---

## 5. Verification & Acceptance Criteria

Performance verification must report **three distinct metrics** (never conflating UI-thread native Rust motion with off-thread Raster execution):

| Metric | Definition |
|---|---|
| **Zero JS callbacks** | 0 JS invocations per frame during steady-state animation sampling |
| **Zero UI frame work** | 0 UI-thread frame executions while Raster owns active tracks/programs |
| **Raster autonomous** | Raster executes full multi-stage `CompositorProgram` without UI stage handoffs |

Required regression tests across phases:
- Same timestamp yields identical samples at 60Hz, 90Hz, and 120Hz.
- Multi-stage `Sequence` transitions incur zero accumulated time loss.
- Small-amplitude `Scale` (`1.05 -> 1.0`) and `Opacity` (`0 -> 1`) springs never terminate on `t = 0`.
- Interruption/retargeting preserves both position and velocity continuity.
- Completion, cancellation, interruption, and target node removal each resolve `finished` **exactly once**.
- Tracks still build cleanly when initial `opacity === 0` or `transform === identity`.
- Infinite `Loop` arms zero background deadline timers when occluded/hidden.
- Concurrent `Deadline` and Raster handoff never double-settle a completion.
- Toggling `reduceMotion` mid-flight cleanly settles finite runs and stops infinite loops.
- Post-animation heap check confirms `ActiveMotion`, Promise GC roots, and native value slots drop to zero.

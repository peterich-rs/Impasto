# Animation & Motion System (v2)

Canonical sources:
- Architecture spec: [`docs/architecture/animation-architecture.md`](../../../../docs/architecture/animation-architecture.md)
- Public TS declarations: [`crates/javascript/src/session/declarations.rs`](../../../../crates/javascript/src/session/declarations.rs)
- JS wrappers: [`crates/javascript/src/session/player/vm/dom/motion.js`](../../../../crates/javascript/src/session/player/vm/dom/motion.js), [`crates/javascript/src/session/player/vm/dom/frame_clock.js`](../../../../crates/javascript/src/session/player/vm/dom/frame_clock.js)
- QuickJS native bridge: [`crates/javascript/src/session/player/vm/dom/motion.rs`](../../../../crates/javascript/src/session/player/vm/dom/motion.rs), [`crates/javascript/src/session/player/vm/dom/public.rs`](../../../../crates/javascript/src/session/player/vm/dom/public.rs)
- Engine kernel & Raster programs: [`crates/engine/src/motion/graph.rs`](../../../../crates/engine/src/motion/graph.rs), [`crates/engine/src/motion/timeline.rs`](../../../../crates/engine/src/motion/timeline.rs), [`crates/engine/src/tree/motion_graph.rs`](../../../../crates/engine/src/tree/motion_graph.rs), [`crates/engine/src/scene/compositor_program.rs`](../../../../crates/engine/src/scene/compositor_program.rs)

---

## 1. Choosing the Right Animation Layer

Always pick the lowest-overhead tier that covers the visual requirement:

| Tier | API | Execution | Use When |
|---|---|---|---|
| **1. Native Motion Graph & Timelines (Default)** | `motionValue`, `bindMotion`, `bindScroll`, `timing`, `spring`, `decay`, `keyframes`, `sequence`, `parallel`, `stagger`, `loop`, `play`, `animate(node, targets, opts)`, `createMotion` | **0 JS callbacks/frame**; off-thread **Raster `CompositorProgram`** for `opacity`, 2D transforms, and leaf `<ShaderEffect>` uniforms; native UI-thread Rust for `borderRadius` | Interactive springs with velocity inheritance, derived physics (squash-and-stretch), multi-stage choreography (toast/modal/stagger), spinners/loops, scroll-linked parallax/headers, shader uniform animations |
| **2. Declarative Style Transitions** | `transitionProperty`, `transitionDuration`, `transitionDelay`, `transitionTimingFunction` (including `spring(...)`) | Native Rust style transition engine | Simple two-state hover/active/checked/theme transitions, especially for colors (`backgroundColor`, `borderColor`, `color`) |
| **3. Demand-Driven JS Frame Loop** | `createAnimationLoop` / `createFrameClock` + `invalidateCanvas(node)` | Shared single `rAF` on UI thread (never triggers `GlobalFrameHook`; sleeps at 0 FPS when idle) | Per-frame JS work that cannot be expressed as scalar graph bindings: Canvas 2D particles/VFX, dynamic charts, procedural paths, software 3D meshes |
| **Avoid / Legacy** | `onFrame` + `requestFrame()`, hand-rolled `rAF` spring loops mutating `transform` strings, legacy 6-arg `animate(node, prop, from, to, k, d)` + `stopAnimation(id)` | Blocks compositor scrolling (`GlobalFrameHook`), allocates strings/re-parses CSS every frame, lacks `MotionEndReason` & velocity graph | Only keep legacy 6-arg `animate()` if animating `backgroundColor`/`borderColor`/`color`/`scrollX`/`scrollY` imperatively when CSS transitions don't fit |

---

## 2. Units, Clocks & Precision Contracts

- **`requestAnimationFrame(nowMs)`**: Receives `performance.now()` ms (`f64`), sampled once at batch entry and shared across all callbacks in the frame.
- **`onFrame(dtMs)`**: Passive observer (does **not** schedule frames on its own; triggers `CompositorBlockReason::GlobalFrameHook`). Reports truthful real elapsed ms without stall clamping.
- **Motion clock & velocity**: Durations/delays are in **ms**; spring/decay velocities (`velocity`, `restVelocity`) are in **units / second**.
- **Opacity**: Always normalized **`0.0 ..= 1.0`** in `MotionGraph` / `animate(node, { opacity })` (mapped to `0..255` alpha internally at layer write).
- **Rotate**: Accepts radians (`number`) or angle strings (`"45deg"`, `"0.5turn"`, `"1.57rad"`).
- **Shader uniforms**: Target `"uniform:<0..31>"` (prefer `` `uniform:${uniformIndex.progress}` `` from `.sksl` imports).
- **Per-property `RestThreshold`** (shared identically between UI and Raster):
  - `translateX`, `translateY`, `borderRadius`: `0.25pt` displacement / `20 pt/s` velocity
  - `rotate`: `0.002rad` / `0.5 rad/s`
  - `scale`, `scaleX`, `scaleY`, `opacity` (`0..1`), `uniform:*`: `0.001` / `0.5 unit/s`
  - `scrollX`, `scrollY`, `overscrollX`, `overscrollY`: `0.5pt` / `20 pt/s`

---

## 3. `MotionGraph`: Native Values, Derived Math & Bindings

`MotionGraph` evaluates scalar slots and derived DAG expressions purely in Rust (no Solid2 signals, no JS per-frame callbacks).

### Creating & Composing Values
- **`motionValue(initial = 0): MotionValue`**:
  - Methods: `.get()`, `.set(v)`, `.setOffset(offset)`, `.flattenOffset()`, `.extractOffset()`, `.dispose()`.
  - Chainable math: `.add(other)`, `.sub(other)`, `.mul(other)`, `.div(other)`, `.mod(divisor)`, `.clamp(min, max)`, `.interpolate(config)`, `.diffClamp(min, max)`.
- **Standalone operators** (accept `MotionReadable | number` where applicable):
  - `add(a, b)`, `subtract(a, b)`, `multiply(a, b)`, `divide(a, b)`, `modulo(a, divisor)`
  - `interpolate(input, { inputRange, outputRange, extrapolate?, extrapolateLeft?, extrapolateRight? })` (`"extend" | "clamp" | "identity"`; `outputRange` accepts numbers or angle strings; `inputRange` must be strictly increasing with `length >= 2`)
  - `diffClamp(input, min, max)` — tracks scroll deltas clamped to `[min, max]` (e.g., collapsible headers that reveal immediately on upward scroll)

### Binding to Views, Shaders & Scroll Containers
- **`bindMotion(node, bindings): Dispose`**:
  - Supported `MotionPropKey`s: `"translateX"`, `"translateY"`, `"scale"`, `"scaleX"`, `"scaleY"`, `"rotate"`, `"opacity"`, `"borderRadius"`, `` `uniform:${number}` `` (`0..31`).
  - Auto-registers cleanup on the active reactive owner.
  - Marks `MotionLayers` immediately so bound nodes emit compositable transform/opacity layers even when initial `opacity === 0` or `transform === identity`.
- **`bindScroll(scrollNode, targetMotionValue, { axis?: "x" | "y" | "overscrollX" | "overscrollY" | "paintX" | "paintY", includeOverscroll?: boolean }): Dispose`**:
  - Pipes live native scroll offset, pure rubber-band overscroll, or continuous painted scroll position (`offset + overscroll` via `includeOverscroll: true` or `"paintX"`/`"paintY"`) directly into a mutable `MotionValue` with zero JS `onScroll` listeners and off-thread `CompositorScrollProgram` support. Auto-registers cleanup on the active reactive owner.

### Derived Physics Example (Volume-Preserving Squash & Stretch)
```tsx
const squash = motionValue(1);
const pop = motionValue(1);
const sx = add(1, multiply(subtract(1, squash), 0.55)).mul(pop);
const sy = multiply(squash, pop);

// Inside component with node ref:
bindMotion(node, { scaleX: sx, scaleY: sy });
cleanup(() => { sx.dispose(); sy.dispose(); squash.dispose(); pop.dispose(); });

// On press / release (zero JS frames; retargeting inherits live velocity automatically):
play(spring(squash, 0.82, { stiffness: 520, damping: 15 }));
```

### Scroll-Linked Header Example
```tsx
const scrollY = motionValue(0);
const headerShift = diffClamp(scrollY, 0, 56).mul(-1);
const heroOpacity = scrollY.interpolate({
  inputRange: [0, 120],
  outputRange: [1, 0],
  extrapolate: "clamp",
});
bindScroll(scrollNode, scrollY, { axis: "y" });
bindMotion(headerNode, { translateY: headerShift });
bindMotion(heroNode, { opacity: heroOpacity });
cleanup(() => { heroOpacity.dispose(); headerShift.dispose(); scrollY.dispose(); });
```

> **Ownership & Leak Rule:** `bindMotion` and `bindScroll` auto-clean up on reactive owner disposal, and anonymous values created by `timing(node, ...)` / `spring(node, ...)` / `keyframes(node, ...)` / `animate(node, targets, opts)` are auto-reclaimed when the timeline settles or the node unmounts. Explicitly created `motionValue(...)` and derived values MUST be `.dispose()`d in `cleanup(...)` (disposing a `MotionValue` also cleanly terminates any timeline targeting it with `reason: "targetRemoved"`).

---

## 4. `MotionTimeline`: Pure-Data Specs & `AnimationHandle`

Construction is separated from execution: builders return frozen immutable `AnimationSpec` trees; only `play(spec, opts?)` (or sugar `animate(node, targets, opts?)`) starts a run.

### Leaf Builders
All leaf builders (except `decay`, which takes a mutable `MotionValue`) accept either `(value: MotionValue, toOrRange, opts?)` or `(node: Node, { prop: toOrRange, ... }, opts?)` where `toOrRange` is `to` or `[from, to]`:
- **`timing(target, toOrRange, { duration = 300, easing = "easeInOut", delay = 0, from?, frameRate? })`**
  - `easing`: `"linear" | "easeIn" | "easeOut" | "easeInOut" | [x1, y1, x2, y2]`
- **`spring(target, toOrRange, { stiffness = 280, damping = 24, mass = 1, velocity?, restDisplacement?, restVelocity?, delay = 0, from?, frameRate? })`**
  - Omitting `from` reads the current live value; omitting `velocity` inherits the live `MotionValue` velocity (seamless interruption/retargeting).
- **`decay(motionValue, { from?, velocity?, deceleration = 0.998, clamp?: [min, max], bounce = false, frameRate? })`**
- **`keyframes(target, stopsOrMap, { duration = 300, delay = 0, frameRate? })`**
  - Stop entry: `number | string | { offset?: number, value: number | string, easing?: MotionEasing }` (at least 2 stops).

### Combinators & Presets
- **`delay(durationMs)`**
- **`sequence(...specs)`**: Exact zero-loss stage handoff (`next_start_ms = prev.end_ms`; multiple short steps can advance within one frame).
- **`parallel(...specs)`**
- **`stagger(delayMs, specs, { from?: "first" | "last" | "center" | number })`**
- **`loop(spec, { iterations? })`**: Omit `iterations` for infinite loop (never arms background deadline timers; guarded against zero-duration spin).
- **`createMotion(customPresets?)`**: Returns `{ fadeIn, fadeOut, scaleIn, slideIn, springPop, ...customPresets, play, animate, timing, spring, decay, keyframes, delay, sequence, parallel, stagger, loop }`.

### Execution & Unified Lifecycle (`AnimationHandle`)
- **`play(spec, { startPolicy?: "firstDisplayFrame" | "absoluteTime" | "continueFromPrevious", frameRate?: number }): AnimationHandle`**
  - `startPolicy` defaults to `"firstDisplayFrame"` (absorbs >48ms initial layout stalls without losing delays or retargeted momentum); use `"absoluteTime"` for synced clocks/deadlines/tests.
  - `frameRate` (Hz) folds the highest requested Hz across active timelines into `FrameCadence` / `CADisplayLink`.
- **`animate(node, targets, { type?: "timing" | "spring" | "keyframes", startPolicy?, ... }): AnimationHandle`**: Convenience sugar (`type` defaults to `"timing"` when `duration` is provided, else `"spring"`).
- **`AnimationHandle`**: `{ readonly id, readonly finished: Promise<{ finished: boolean, reason: MotionEndReason }>, stop(), finish() }`.
- **`MotionEndReason`** (every handle resolves `finished` **exactly once**):
  - `"completed"` -> `finished: true`
  - `"cancelled"` -> `finished: false` (`handle.stop()`)
  - `"interrupted"` -> `finished: false` (replaced by a newer timeline targeting the same `MotionValue`)
  - `"targetRemoved"` -> `finished: false` (target `Node` unmounted or `MotionValue` disposed)
  - `"reducedMotion"` -> finite timelines snap to terminal value (`finished: true`); infinite loops stop cleanly (`finished: false`)
  - `"runtimeDisposed"` -> `finished: false`

### Multi-Stage Toast & Infinite Spinner Examples
```tsx
// Autonomous off-thread infinite spinner (0 JS callbacks, 0 UI frames):
const spin = play(loop(timing(spinnerNode, { rotate: [0, "1turn"] }, { duration: 900, easing: "linear" })));
cleanup(() => spin.stop());

// Multi-stage toast enter -> hold -> exit with single-fire finished Promise:
const motion = createMotion();
const toast = play(
  sequence(
    parallel(motion.fadeIn(toastNode, { duration: 180 }), timing(toastNode, { translateY: [16, 0] }, { duration: 180, easing: "easeOut" })),
    delay(2400),
    motion.fadeOut(toastNode, { duration: 150 }),
  ),
);
toast.finished.then(({ finished }) => { if (finished) removeToast(); });
```

---

## 5. Off-Thread `CompositorProgram` Rules

Raster executes eligible active timelines autonomously without waking UI on stage boundaries (`Sequence`, `Stagger`, `Loop`, `Keyframes`, and `DerivedValue` subgraphs):
- **Eligible bindings**: `opacity`, `translateX`, `translateY`, `rotate`, `scale`, `scaleX`, `scaleY`, and **leaf** `<ShaderEffect>` `uniform:0..31` (the `<ShaderEffect>` node must have **no children**).
- **UI-thread fallback (still 0 JS callbacks)**: `borderRadius`, `<ShaderEffect>` with children, unbound `MotionValue`s, or scenes with a `PlatformView` conflict.
- **Batch rule**: If *any* concurrently active timeline targets a non-compositable binding, all active timelines sample on UI thread until that non-compositable timeline finishes. Keep layout/borderRadius animations separate from long-running infinite loops if you want off-thread Raster ownership.
- **Occluded/hidden lifecycle**: Occluded visible windows settle finite timelines via `advance_motion_deadline` without running UI frames or `rAF`. Hidden/paused apps settle elapsed finite timelines on resume. Infinite loops never arm background timers.

---

## 6. Shared `FrameClock`, `createAnimationLoop` & `invalidateCanvas`

For animations that genuinely need per-frame JS execution (Canvas 2D particles, custom charts, procedural vectors, 3D projection):

- **`createAnimationLoop(step, options?)`**:
  - `step: (dtMs: number, nowMs: number) => boolean | void` — return `false` to auto-stop once settled.
  - `options`: `{ maxDtMs = 50, frameRate = "high", respectReduceMotion = true, clock? }`.
  - Multiplexes onto a single runtime-shared `FrameClock` (one `rAF`), auto-acquires/releases `requestFrameRate`, stops when `reduceMotion` is enabled (unless `respectReduceMotion: false`), sleeps at 0 FPS when stopped, and **auto-stops on reactive owner cleanup**.
- **`createFrameClock({ maxDtMs = Infinity, frameRate = false })`**:
  - Independent controllable clock (`subscribe`, `running`, `size`, `pause()`, `resume()`, `step(dtMs)`, `dispose()`). Ideal for deterministic GPU frame-sheet tests (`clock.pause(); clock.step(16.67);`).
- **`invalidateCanvas(node)`**:
  - Marks a single `<Canvas>` dirty for redraw on the next frame **without triggering layout, Solid2 signal invalidation, or sibling repaints**. Prefer `invalidateCanvas(canvasNode)` over dummy `tick = signal(0)` redraw triggers!

```tsx
let canvasNode: Node | null = null;
const loop = createAnimationLoop((dtMs) => {
  const stillMoving = stepParticles(dtMs / 1000);
  if (canvasNode) invalidateCanvas(canvasNode);
  return stillMoving;
});
// Call loop.start() when particles spawn; auto-stops when settled or owner unmounts.
```

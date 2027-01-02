import {
  cleanup,
  createAnimationLoop,
  platformSettings,
  type Accessor,
  type AnimationHandle,
  type MotionValue,
} from "impasto";
import { motionValue, play, spring } from "impasto/motion";

export interface NativeSpringSetOptions {
  instant?: boolean;
  velocity?: number;
  stiffness?: number;
  damping?: number;
  restDisplacement?: number;
  restVelocity?: number;
  onComplete?: (finished: boolean) => void;
}

export interface NativeSpringHandle {
  readonly value: MotionValue;
  get(): number;
  target(): number;
  tune(stiffness: number, damping: number): void;
  set(target: number, options?: NativeSpringSetOptions): AnimationHandle | null;
  stop(): void;
  dispose(): void;
}

function isReducedMotion(override?: Accessor<boolean>): boolean {
  if (override?.()) return true;
  try {
    return platformSettings().reduceMotion;
  } catch {
    return false;
  }
}

/**
 * Native Rust `MotionValue` + `MotionTimeline` spring controller.
 * Runs with zero per-frame JS callbacks and offloads to Raster `CompositorProgram`
 * when bound via `bindMotion`. Automatically disposes its native slot on owner cleanup.
 */
export function createMotionSpring(
  initial: number,
  stiffness: number,
  damping: number,
  reducedMotion?: Accessor<boolean>,
): NativeSpringHandle {
  const mv = motionValue(initial);
  let curStiffness = stiffness;
  let curDamping = damping;
  let curTarget = initial;
  let activeHandle: AnimationHandle | null = null;
  let disposed = false;

  const stop = () => {
    if (activeHandle) {
      const h = activeHandle;
      activeHandle = null;
      h.stop();
    }
  };

  const dispose = () => {
    if (disposed) return;
    disposed = true;
    stop();
    mv.dispose();
  };

  try {
    cleanup(dispose);
  } catch {
    // Allow standalone unit tests outside a reactive owner (caller calls dispose()).
  }

  return {
    value: mv,
    get: () => mv.get(),
    target: () => curTarget,
    tune(nextStiffness: number, nextDamping: number) {
      curStiffness = nextStiffness;
      curDamping = nextDamping;
    },
    set(target: number, options?: NativeSpringSetOptions) {
      if (disposed) return null;
      curTarget = target;
      const k = options?.stiffness ?? curStiffness;
      const d = options?.damping ?? curDamping;
      curStiffness = k;
      curDamping = d;
      if (options?.instant || isReducedMotion(reducedMotion)) {
        stop();
        mv.set(target);
        options?.onComplete?.(true);
        return null;
      }
      stop();
      const handle = play(
        spring(mv, target, {
          stiffness: k,
          damping: d,
          velocity: options?.velocity,
          restDisplacement: options?.restDisplacement,
          restVelocity: options?.restVelocity,
        }),
      );
      activeHandle = handle;
      if (options?.onComplete) {
        const cb = options.onComplete;
        void handle.finished.then(({ finished }) => {
          if (activeHandle === handle) activeHandle = null;
          cb(finished);
        });
      } else {
        void handle.finished.then(() => {
          if (activeHandle === handle) activeHandle = null;
        });
      }
      return handle;
    },
    stop,
    dispose,
  };
}

export interface LayoutSpringState {
  value: number;
  target: number;
  velocity: number;
  stiffness: number;
  damping: number;
}

export interface LayoutSpringHandle {
  get: () => number;
  target: () => number;
  set: (target: number, instant?: boolean, velocity?: number) => void;
  tune: (stiffness: number, damping: number) => void;
  stop: () => void;
}

/** Advances an analytical damped harmonic oscillator by `dt` seconds. */
export function advanceAnalyticalSpring(s: LayoutSpringState, dt: number): void {
  const x = s.value - s.target;
  const v = s.velocity;
  const half = s.damping / 2;
  const discriminant = half * half - s.stiffness;

  if (Math.abs(discriminant) < 1e-4) {
    const decay = Math.exp(-half * dt);
    const b = v + half * x;
    s.value = s.target + decay * (x + b * dt);
    s.velocity = decay * (v - half * b * dt);
  } else if (discriminant > 0) {
    const root = Math.sqrt(discriminant);
    const r1 = -half + root;
    const r2 = -half - root;
    const denom = r1 - r2;
    const a = denom !== 0 ? (v - r2 * x) / denom : x;
    const b = x - a;
    const e1 = Math.exp(r1 * dt);
    const e2 = Math.exp(r2 * dt);
    s.value = s.target + a * e1 + b * e2;
    s.velocity = a * r1 * e1 + b * r2 * e2;
  } else {
    const omega = Math.sqrt(-discriminant);
    const decay = Math.exp(-half * dt);
    const cos = Math.cos(omega * dt);
    const sin = Math.sin(omega * dt);
    s.value = s.target + decay * (x * cos + ((v + half * x) / omega) * sin);
    s.velocity = decay * (v * cos - ((half * v + s.stiffness * x) / omega) * sin);
  }
}

/**
 * Shared `FrameClock`-backed analytical spring for the rare layout/Canvas properties
 * (such as desktop Sidebar width reflow or LiquidIslandShell bridge geometry) that
 * cannot be bound directly to a `MotionValue` transform.
 */
export function createLayoutSpring(
  initial: number,
  stiffness: number,
  damping: number,
  onValue: (value: number) => void,
  reducedMotion?: Accessor<boolean>,
): LayoutSpringHandle {
  const state: LayoutSpringState = {
    value: initial,
    target: initial,
    velocity: 0,
    stiffness,
    damping,
  };

  const loop = createAnimationLoop(
    (dtMs) => {
      if (isReducedMotion(reducedMotion)) {
        state.value = state.target;
        state.velocity = 0;
        onValue(state.value);
        return false;
      }
      const dt = Math.min(0.1, Math.max(0.001, (dtMs > 0 ? dtMs : 16.6667) / 1000));
      advanceAnalyticalSpring(state, dt);
      if (Math.abs(state.value - state.target) < 1e-4 && Math.abs(state.velocity) < 1e-3) {
        state.value = state.target;
        state.velocity = 0;
        onValue(state.value);
        return false;
      }
      onValue(state.value);
      return true;
    },
    { maxDtMs: 50, frameRate: "high", respectReduceMotion: false },
  );

  return {
    get: () => state.value,
    target: () => state.target,
    set(target: number, instant = false, velocity?: number) {
      state.target = target;
      if (velocity !== undefined) {
        state.velocity = velocity;
      }
      if (
        instant ||
        isReducedMotion(reducedMotion) ||
        (Math.abs(state.value - target) < 1e-4 && Math.abs(state.velocity) < 1e-3)
      ) {
        loop.stop();
        state.value = target;
        state.velocity = 0;
        onValue(target);
        return;
      }
      loop.start();
    },
    tune(nextStiffness: number, nextDamping: number) {
      state.stiffness = nextStiffness;
      state.damping = nextDamping;
    },
    stop() {
      loop.stop();
    },
  };
}

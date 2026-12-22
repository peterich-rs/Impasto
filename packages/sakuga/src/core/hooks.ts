import {
  type AnimationHandle,
  type DerivedMotionValue,
  type Dispose,
  type MotionValue,
  type Node,
  type ViewStyle,
  add,
  bindMotion,
  cleanup,
  motionValue,
  multiply,
  play,
  spring,
  subtract,
} from "impasto";
import { isCalm, registerFrame, resolveLayerOrigin, type SakugaLayer } from "./clock.ts";
import { tune, type SakugaShadowValue } from "./theme.ts";

/** Typed helper for multi-function dynamic transform strings. */
export function skTransform(value: string | undefined): ViewStyle["transform"] {
  return (value ?? "none") as ViewStyle["transform"];
}

/** Typed helper for dynamic box-shadow tokens without triggering TS2590 union explosion. */
export function skShadow(value: string): SakugaShadowValue | "none" {
  return value as SakugaShadowValue | "none";
}

/** Typed helper for dynamic clip-path strings. */
export function skClip(value: string): ViewStyle["clipPath"] {
  return value as ViewStyle["clipPath"];
}

/** Formats a numeric percentage with `${number}%` type preserved. */
export function skPct(n: number): `${number}%` {
  return `${Math.round(n * 100) / 100}%`;
}

export interface ScenePoint {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface LayerPoint extends ScenePoint {
  readonly valid: boolean;
}

/** Returns a scene-space point at fractional `(fx, fy)` inside a host `Node`. */
export function at(node: Node | null | undefined, fx = 0.5, fy = 0.5): ScenePoint {
  const r = node?.sceneRect();
  if (!r) return { x: 0, y: 0, w: 0, h: 0 };
  return {
    x: r.x + r.width * fx,
    y: r.y + r.height * fy,
    w: r.width,
    h: r.height,
  };
}

/** Returns a layer-local point at fractional `(fx, fy)` inside a host `Node`. */
export function atInLayer(
  node: Node | null | undefined,
  layer: SakugaLayer,
  fx = 0.5,
  fy = 0.5,
  cachedOrigin?: { x: number; y: number } | null,
): LayerPoint {
  const r = node?.sceneRect();
  const origin = cachedOrigin !== undefined ? cachedOrigin : resolveLayerOrigin(layer);
  if (!r || !origin) {
    return { x: 0, y: 0, w: r?.width ?? 0, h: r?.height ?? 0, valid: false };
  }
  return {
    x: r.x + r.width * fx - origin.x,
    y: r.y + r.height * fy - origin.y,
    w: r.width,
    h: r.height,
    valid: true,
  };
}

export interface LayerAnchor {
  readonly origin: { x: number; y: number } | null;
  point(node: Node | null | undefined, fx?: number, fy?: number): LayerPoint;
  fromScene(x: number, y: number): { x: number; y: number; valid: boolean };
}

/** Resolves a layer's origin once for a batch of anchored particle spawns. */
export function createLayerAnchor(layer: SakugaLayer): LayerAnchor {
  const origin = resolveLayerOrigin(layer);
  return {
    origin,
    point(node: Node | null | undefined, fx = 0.5, fy = 0.5): LayerPoint {
      return atInLayer(node, layer, fx, fy, origin);
    },
    fromScene(x: number, y: number): { x: number; y: number; valid: boolean } {
      if (!origin) return { x: 0, y: 0, valid: false };
      return { x: x - origin.x, y: y - origin.y, valid: true };
    },
  };
}

/** Live stiffness multiplier clamped to `[0.25, 3]`, matching `createSakugaSpring`. */
export function getEffectiveStiffnessScale(): number {
  return Math.min(3, Math.max(0.25, tune.stiffness > 0 ? tune.stiffness : 1));
}

/**
 * Registers a demand-driven per-frame callback on the shared Sakuga FrameClock.
 *
 * Does not start the clock on mount. Call the returned `wake()` function whenever
 * an interaction or state transition needs per-frame Canvas/VFX work; return `true`
 * while still moving and `false` once settled so the clock returns to 0 FPS idle.
 */
export function useSakugaFrame(fn: (dt: number) => boolean): () => void {
  let stop: (() => void) | null = null;
  let woken = false;
  const step = (dt: number): boolean => {
    woken = false;
    const keepRunning = fn(dt) || woken;
    if (!keepRunning) {
      stop = null;
    }
    return keepRunning;
  };
  const wake = (): void => {
    woken = true;
    if (!stop) {
      stop = registerFrame(step);
    }
  };
  cleanup(() => {
    if (stop) {
      stop();
      stop = null;
    }
  });
  return wake;
}

export interface SakugaNativeSpring {
  readonly value: MotionValue;
  get(): number;
  target(): number;
  snap(v: number): void;
  to(
    target: number,
    options?: {
      stiffness?: number;
      damping?: number;
      velocity?: number;
      from?: number;
      delay?: number;
      restDisplacement?: number;
      restVelocity?: number;
      onComplete?: (finished: boolean) => void;
    },
  ): AnimationHandle | null;
  impulse(velocity: number, target?: number): AnimationHandle | null;
  stop(): void;
  dispose(): void;
}

/**
 * Native Rust `MotionValue` + `MotionTimeline` spring respecting Sakuga's `tune.stiffnessScale`
 * and `isCalm()` reduced-motion mode, with zero per-frame JS callbacks and automatic owner cleanup.
 */
export function createSakugaSpring(
  initial: number,
  stiffness = 380,
  damping = 18,
): SakugaNativeSpring {
  const mv = motionValue(initial);
  let curTarget = initial;
  let active: AnimationHandle | null = null;
  let disposed = false;

  const stop = () => {
    if (active) {
      const h = active;
      active = null;
      h.stop();
    }
  };

  const dispose = () => {
    if (disposed) return;
    disposed = true;
    stop();
    mv.dispose();
  };

  cleanup(dispose);

  const to: SakugaNativeSpring["to"] = (target, options) => {
    if (disposed) return null;
    curTarget = target;
    stop();
    if (isCalm()) {
      mv.set(target);
      options?.onComplete?.(true);
      return null;
    }
    const hasDelay = typeof options?.delay === "number" && options.delay > 0;
    if (!hasDelay && options?.from !== undefined) {
      mv.set(options.from);
    }
    const scale = getEffectiveStiffnessScale();
    const k = (options?.stiffness ?? stiffness) * scale;
    const d = (options?.damping ?? damping) * Math.sqrt(scale);
    const handle = play(
      spring(mv, target, {
        stiffness: k,
        damping: d,
        velocity: options?.velocity,
        from: hasDelay ? options?.from : undefined,
        delay: hasDelay ? options.delay : undefined,
        restDisplacement: options?.restDisplacement,
        restVelocity: options?.restVelocity,
      }),
    );
    active = handle;
    void handle.finished.then(({ finished }) => {
      if (active === handle) active = null;
      options?.onComplete?.(finished);
    });
    return handle;
  };

  return {
    value: mv,
    get: () => mv.get(),
    target: () => curTarget,
    snap(v: number) {
      if (disposed) return;
      stop();
      curTarget = v;
      mv.set(v);
    },
    to,
    impulse(velocity: number, target?: number) {
      return to(target ?? curTarget, { velocity });
    },
    stop,
    dispose,
  };
}

export interface SquashyOptions {
  low?: number;
  k?: number;
  d?: number;
  wide?: number;
}

export interface SquashyController {
  readonly squash: SakugaNativeSpring;
  readonly pop: SakugaNativeSpring;
  readonly tilt: SakugaNativeSpring;
  readonly scaleX: DerivedMotionValue;
  readonly scaleY: DerivedMotionValue;
  readonly rotateRad: DerivedMotionValue;
  bind(node: Node): Dispose;
  press(disabled?: boolean): void;
  release(): void;
  impulse(popVel?: number, tiltVel?: number): void;
}

/**
 * Native `MotionGraph` volume-preserving squash-and-stretch spring controller matching
 * `squashy()` in sakuga-vfx. Evaluates `sx = (1 + (1 - squash) * wide) * pop`,
 * `sy = squash * pop`, and `rotate = tilt * π / 180` entirely in Rust/Raster with
 * zero per-frame JS callbacks or CSS transform string formatting.
 */
export function useSquashy({
  low = 0.82,
  k = 520,
  d = 15,
  wide = 0.55,
}: SquashyOptions = {}): SquashyController {
  const squash = createSakugaSpring(1, k, d);
  const pop = createSakugaSpring(1, 300, 12);
  const tilt = createSakugaSpring(0, 260, 10);

  const oneMinusSquash = subtract(1, squash.value);
  const spread = multiply(oneMinusSquash, wide);
  const widened = add(1, spread);
  const scaleX = multiply(widened, pop.value);
  const scaleY = multiply(squash.value, pop.value);
  const rotateRad = multiply(tilt.value, Math.PI / 180);

  let activeUnbind: Dispose | null = null;

  cleanup(() => {
    activeUnbind?.();
    activeUnbind = null;
    rotateRad.dispose();
    scaleY.dispose();
    scaleX.dispose();
    widened.dispose();
    spread.dispose();
    oneMinusSquash.dispose();
  });

  return {
    squash,
    pop,
    tilt,
    scaleX,
    scaleY,
    rotateRad,
    bind(node: Node): Dispose {
      activeUnbind?.();
      activeUnbind = bindMotion(node, {
        scaleX,
        scaleY,
        rotate: rotateRad,
      });
      return () => {
        activeUnbind?.();
        activeUnbind = null;
      };
    },
    press(disabled = false) {
      if (disabled) return;
      squash.to(low);
    },
    release() {
      squash.to(1);
    },
    impulse(popVel = 0, tiltVel = 0) {
      if (popVel !== 0) pop.impulse(popVel, 1);
      if (tiltVel !== 0) tilt.impulse(tiltVel, 0);
    },
  };
}

export type SakugaHapticKind = "light" | "medium" | "heavy";
type HapticHandler = (kind: SakugaHapticKind) => void;

let hapticHandler: HapticHandler | null = null;

/** Optional hook to wire `@impasto/haptics` into Sakuga hit frames. */
export function setSakugaHapticHandler(handler: HapticHandler | null): void {
  hapticHandler = handler;
}

export function triggerHaptic(kind: SakugaHapticKind): void {
  if (!tune.haptics || !hapticHandler) return;
  try {
    hapticHandler(kind);
  } catch {
    // Ignore unsupported platforms/headless hosts.
  }
}

type ClipboardWriteHandler = (text: string) => void | Promise<void>;
let clipboardWriter: ClipboardWriteHandler | null = null;

/** Optional hook to wire `@impasto/clipboard` into `<SakugaCopy>`. */
export function setSakugaClipboardWriter(writer: ClipboardWriteHandler | null): void {
  clipboardWriter = writer;
}

export function writeSakugaClipboard(text: string): void {
  if (!clipboardWriter) return;
  try {
    void clipboardWriter(text);
  } catch {
    // Ignore unsupported headless hosts.
  }
}

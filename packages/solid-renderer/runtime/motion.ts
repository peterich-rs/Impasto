import { animate } from "../src/guard.ts";
import type { NodeHandle } from "../src/scene.ts";
import { onFrame } from "./frames.ts";
import { scene } from "./scene.ts";

/** Per-second UI spring. Not the list rubber band (`2500` / `100`). */
export const SPRING = { stiffness: 170, damping: 26 };

export type EasingName = "linear" | "ease-in" | "ease-out" | "ease-in-out"
  | readonly [x1: number, y1: number, x2: number, y2: number];
export type ScalarAnimProp = "opacity" | "translateX" | "translateY" | "rotate" | "scale"
  | "scaleX" | "scaleY" | "borderRadius" | "scrollX" | "scrollY" | "overscrollX" | "overscrollY";
export type ColorAnimProp = "backgroundColor" | "borderColor" | "color";
export type ColorAnimValue = string | readonly [number, number, number, number] | number;
export type AnimationStatus = "finished" | "cancelled";
export type AnimationHandle = { cancel(): void; readonly finished: Promise<AnimationStatus> };
type AnimationStep = () => AnimationHandle;

export function timing(options: {
  id: NodeHandle;
  prop: ScalarAnimProp;
  from: number;
  to: number;
  durationMs: number;
  delayMs?: number;
  easing?: EasingName;
}): AnimationHandle {
  const { id, prop, from, to, durationMs, delayMs, easing } = options;
  let motion = 0;
  const finished = new Promise<AnimationStatus>((resolve) => {
    motion = scene.animateTiming(id, prop, from, to, durationMs, easing, delayMs, resolve);
  });
  return {
    cancel() {
      if (motion !== 0) scene.cancelAnimation(motion);
      motion = 0;
    },
    finished,
  };
}

export function timingColor(options: {
  id: NodeHandle;
  prop: ColorAnimProp;
  from: ColorAnimValue;
  to: ColorAnimValue;
  durationMs: number;
  delayMs?: number;
  easing?: EasingName;
}): AnimationHandle {
  const { id, prop, from, to, durationMs, delayMs, easing } = options;
  let motion = 0;
  const finished = new Promise<AnimationStatus>((resolve) => {
    motion = scene.animateColor(id, prop, from, to, durationMs, easing, delayMs, resolve);
  });
  return {
    cancel() {
      if (motion !== 0) scene.cancelAnimation(motion);
      motion = 0;
    },
    finished,
  };
}

export function sequence(steps: readonly AnimationStep[]): AnimationHandle {
  let current: AnimationHandle | undefined;
  let cancelled = false;
  const finished = (async (): Promise<AnimationStatus> => {
    for (const step of steps) {
      if (cancelled) return "cancelled";
      current = step();
      if (await current.finished === "cancelled") return "cancelled";
    }
    return cancelled ? "cancelled" : "finished";
  })();
  return {
    cancel() {
      cancelled = true;
      current?.cancel();
    },
    finished,
  };
}

export function parallel(steps: readonly AnimationStep[]): AnimationHandle {
  const active: AnimationHandle[] = [];
  const cancel = () => { for (const motion of active) motion.cancel(); };
  const finished = (async (): Promise<AnimationStatus> => {
    try {
      for (const step of steps) active.push(step());
      const results = await Promise.all(active.map((motion) => motion.finished));
      return results.includes("cancelled") ? "cancelled" : "finished";
    } catch (error) {
      cancel();
      throw error;
    }
  })();
  return { cancel, finished };
}

export function stagger(delayMs: number, steps: readonly AnimationStep[]): AnimationHandle {
  return parallel(steps.map((step, index) => () => {
    if (index === 0) return step();
    let motion: AnimationHandle | undefined;
    let stop = () => {};
    const finished = new Promise<AnimationStatus>((resolve, reject) => {
      const timer = setTimeout(() => {
        try {
          motion = step();
          motion.finished.then(resolve, reject);
        } catch (error) {
          reject(error);
        }
      }, Math.max(0, delayMs) * index);
      stop = () => {
        clearTimeout(timer);
        if (motion) motion.cancel();
        else resolve("cancelled");
      };
    });
    return { cancel: () => stop(), finished };
  }));
}

const pending = new Set<() => void>();

/** Runs completions queued by a spring that has no scene `animate`. */
export function flushMotion(): void {
  const batch = [...pending];
  pending.clear();
  for (const done of batch) {
    done();
  }
}

function reduced(): boolean {
  if (typeof scene.reduceMotion !== "function") {
    return false;
  }
  return scene.reduceMotion();
}

function motionEnd(id: number, prop: string, fn: () => void): number {
  const core = scene as {
    onMotionEnd?: (id: number, prop: string, fn: () => void) => number;
  };
  if (typeof core.onMotionEnd !== "function") {
    return 0;
  }
  return core.onMotionEnd(id, prop, fn);
}

function motionOff(id: number): void {
  const core = scene as { offMotionEnd?: (id: number) => void };
  if (typeof core.offMotionEnd === "function" && id !== 0) {
    core.offMotionEnd(id);
  }
}

/**
 * Springs one property. `onDone` runs when that motion ends.
 * Without `animate`, completion is the next frame. The returned function
 * unsubscribes the completion callback.
 */
export function spring(options: {
  id: NodeHandle;
  prop: string;
  from: number;
  to: number;
  stiffness?: number;
  damping?: number;
  retarget?: boolean;
  write?: (value: number) => void;
  onDone?: () => void;
}): () => void {
  const stiffness = options.stiffness ?? SPRING.stiffness;
  const damping = options.damping ?? SPRING.damping;
  let active = true;
  const finish = () => {
    if (!active) return;
    active = false;
    options.onDone?.();
  };
  const linked = typeof scene.animate === "function";
  if (reduced() || !linked) {
    options.write?.(options.to);
    if (!options.onDone) {
      scene.requestFrame();
      return () => {};
    }
    pending.add(finish);
    const stop = onFrame(() => {
      stop();
      flushMotion();
    });
    scene.requestFrame();
    return () => {
      active = false;
      pending.delete(finish);
      stop();
    };
  }
  const track = animate(
    options.id,
    options.prop,
    options.from,
    options.to,
    stiffness,
    damping,
    options.retarget,
  );
  let token = 0;
  if (options.onDone) {
    token = motionEnd(options.id, options.prop, () => {
      motionOff(token);
      finish();
    });
  }
  return () => {
    if (!active) return;
    active = false;
    if (token !== 0) motionOff(token);
    if (track !== 0 && typeof scene.cancelAnimation === "function") {
      scene.cancelAnimation(track);
    }
  };
}

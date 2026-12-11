import { platformSettings, type Accessor } from "impasto";

interface SpringEntry {
  value: number;
  target: number;
  velocity: number;
  stiffness: number;
  damping: number;
  paint: (value: number) => void;
}

export interface SpringHandle {
  get: () => number;
  target: () => number;
  paint: () => void;
  set: (target: number, instant?: boolean, velocity?: number) => void;
  tune: (stiffness: number, damping: number) => void;
  stop: () => void;
}

const activeSprings = new Set<SpringEntry>();
let rafId = 0;
let lastTimeMs = 0;

/** Advances an analytical damped harmonic oscillator by `dt` seconds. */
export function advanceSpring(s: SpringEntry, dt: number): void {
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

function tickSprings(): void {
  rafId = 0;
  const now = performance.now();
  const dt = Math.min(0.1, Math.max(0.001, (now - lastTimeMs) / 1000));
  lastTimeMs = now;

  for (const s of [...activeSprings]) {
    advanceSpring(s, dt);
    if (Math.abs(s.value - s.target) < 1e-4 && Math.abs(s.velocity) < 1e-3) {
      s.value = s.target;
      s.velocity = 0;
      activeSprings.delete(s);
    }
    s.paint(s.value);
  }

  if (activeSprings.size > 0) {
    rafId = requestAnimationFrame(tickSprings);
  }
}

function scheduleTick(): void {
  if (!rafId) {
    lastTimeMs = performance.now();
    rafId = requestAnimationFrame(tickSprings);
  }
}

function isReducedMotion(override?: Accessor<boolean>): boolean {
  if (override?.()) return true;
  try {
    return platformSettings().reduceMotion;
  } catch {
    return false;
  }
}

/** Creates an analytical spring driver backed by requestAnimationFrame. */
export function createSpring(
  initial: number,
  stiffness: number,
  damping: number,
  paint: (value: number) => void,
  reducedMotion?: Accessor<boolean>,
): SpringHandle {
  const entry: SpringEntry = {
    value: initial,
    target: initial,
    velocity: 0,
    stiffness,
    damping,
    paint,
  };

  return {
    get: () => entry.value,
    target: () => entry.target,
    paint: () => entry.paint(entry.value),
    set(target: number, instant = false, velocity?: number) {
      entry.target = target;
      if (velocity !== undefined) {
        entry.velocity = velocity;
      }
      if (instant || isReducedMotion(reducedMotion)) {
        entry.value = target;
        entry.velocity = 0;
        activeSprings.delete(entry);
        entry.paint(target);
        return;
      }
      if (Math.abs(entry.value - target) < 1e-4 && Math.abs(entry.velocity) < 1e-3) {
        entry.value = target;
        entry.velocity = 0;
        activeSprings.delete(entry);
        entry.paint(target);
        return;
      }
      activeSprings.add(entry);
      scheduleTick();
    },
    tune(nextStiffness: number, nextDamping: number) {
      entry.stiffness = nextStiffness;
      entry.damping = nextDamping;
    },
    stop() {
      activeSprings.delete(entry);
      if (activeSprings.size === 0 && rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
    },
  };
}

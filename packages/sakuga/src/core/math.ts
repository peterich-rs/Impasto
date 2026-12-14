// Core math, easing curves, and critically-damped sub-stepped Spring physics for @impasto/sakuga.

export const TAU = Math.PI * 2;

export function clamp(v: number, a = 0, b = 1): number {
  return Math.min(b, Math.max(a, v));
}

export function lerp(a: number, b: number, t: number): number {
  return a + (b - a) * t;
}

export function rnd(a = 1, b?: number): number {
  return b === undefined ? Math.random() * a : a + Math.random() * (b - a);
}

export function out(t: number): number {
  return 1 - (1 - t) ** 3;
}

export function inn(t: number): number {
  return t * t * t;
}

export function back(t: number): number {
  return 1 + 2.70158 * (t - 1) ** 3 + 1.70158 * (t - 1) ** 2;
}

let stiffnessScale = 1.0;

export function setSpringStiffnessScale(scale: number): void {
  stiffnessScale = clamp(scale, 0.25, 3.0);
}

export function getSpringStiffnessScale(): number {
  return stiffnessScale;
}

/**
 * Sub-stepped damped harmonic spring matching sakuga-vfx's Spring.
 * Scales stiffness and damping smoothly from the live Feel stiffness multiplier.
 */
export class Spring {
  x: number;
  v: number;
  to: number;
  k: number;
  d: number;

  constructor(x = 0, k = 300, d = 20) {
    this.x = x;
    this.v = 0;
    this.to = x;
    this.k = k;
    this.d = d;
  }

  step(dt: number): number {
    if (!(dt > 0)) return this.x;
    const km = stiffnessScale;
    const dm = Math.sqrt(km);
    const k = this.k * km;
    const d = this.d * dm;
    const steps = Math.max(1, Math.ceil(dt / 0.008));
    const h = dt / steps;
    for (let i = 0; i < steps; i++) {
      this.v += (-k * (this.x - this.to) - d * this.v) * h;
      this.x += this.v * h;
    }
    return this.x;
  }

  snap(value: number): void {
    this.x = value;
    this.to = value;
    this.v = 0;
  }

  isSettled(epsPos = 0.001, epsVel = 0.01): boolean {
    return Math.abs(this.x - this.to) < epsPos && Math.abs(this.v) < epsVel;
  }
}

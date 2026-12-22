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

export interface SpringSample {
  x: number;
  v: number;
}

/**
 * Exact closed-form evaluation of a unit-mass damped harmonic spring:
 *   x'' + d * x' + k * (x - target) = 0
 * Covers underdamped, critically damped, and overdamped regimes.
 */
export function sampleDampedSpring(
  x0: number,
  v0: number,
  target: number,
  stiffness: number,
  damping: number,
  tSec: number,
): SpringSample {
  if (!(tSec > 0) || !(stiffness > 0)) {
    return { x: x0, v: v0 };
  }
  const u0 = x0 - target;
  const k = stiffness;
  const d = Math.max(0, damping);
  const w0 = Math.sqrt(k);
  const zeta = d / (2 * w0);

  if (zeta < 1 - 1e-6) {
    const wd = w0 * Math.sqrt(1 - zeta * zeta);
    const sigma = zeta * w0;
    const e = Math.exp(-sigma * tSec);
    const A = u0;
    const B = (v0 + sigma * u0) / wd;
    const c = Math.cos(wd * tSec);
    const s = Math.sin(wd * tSec);
    const u = e * (A * c + B * s);
    const v = e * ((B * wd - sigma * A) * c - (A * wd + sigma * B) * s);
    return { x: target + u, v };
  }

  if (Math.abs(zeta - 1) <= 1e-6) {
    const e = Math.exp(-w0 * tSec);
    const A = u0;
    const B = v0 + w0 * u0;
    const u = e * (A + B * tSec);
    const v = e * (B - w0 * (A + B * tSec));
    return { x: target + u, v };
  }

  const s = w0 * Math.sqrt(zeta * zeta - 1);
  const r1 = -zeta * w0 + s;
  const r2 = -zeta * w0 - s;
  const c1 = (v0 - r2 * u0) / (r1 - r2);
  const c2 = u0 - c1;
  const e1 = Math.exp(r1 * tSec);
  const e2 = Math.exp(r2 * tSec);
  const u = c1 * e1 + c2 * e2;
  const v = c1 * r1 * e1 + c2 * r2 * e2;
  return { x: target + u, v };
}

export interface SpringArrivalParams {
  from: number;
  to: number;
  stiffness: number;
  damping: number;
  velocity?: number;
  stiffnessScale?: number;
  threshold?: number;
}

/**
 * Exact earliest time (ms) when a damped spring starting at `from` with optional initial
 * `velocity` first enters `|x(t) - to| <= threshold`.
 * Uses closed-form extremum / first-zero bracketing followed by 24 iterations of bisection.
 */
export function estimateSpringArrivalMs(params: SpringArrivalParams): number {
  const threshold = Math.max(1e-6, params.threshold ?? 1);
  const rawU0 = params.from - params.to;
  if (Math.abs(rawU0) <= threshold) return 0;

  const scale = clamp(params.stiffnessScale ?? stiffnessScale, 0.25, 3.0);
  const k = params.stiffness * scale;
  const d = Math.max(0, params.damping * Math.sqrt(scale));
  if (!(k > 0)) return 0;

  // Normalize by symmetry so u0 < -threshold and we seek the first t where u(t) >= -threshold.
  const sign = rawU0 < 0 ? 1 : -1;
  const u0 = rawU0 * sign;
  const v0 = (params.velocity ?? 0) * sign;

  const evalU = (tSec: number): number => sampleDampedSpring(u0, v0, 0, k, d, tSec).x;
  const w0 = Math.sqrt(k);
  const zeta = d / (2 * w0);

  let lo = 0;
  let hi = 0;

  if (zeta < 1 - 1e-6) {
    const wd = w0 * Math.sqrt(1 - zeta * zeta);
    const sigma = zeta * w0;
    const A = u0;
    const B = (v0 + sigma * u0) / wd;
    let tZero = Math.atan2(-A, B) / wd;
    const halfPeriod = Math.PI / wd;
    while (tZero <= 0) tZero += halfPeriod;
    hi = tZero;

    if (v0 < 0) {
      const C = B * wd - sigma * A;
      const D = -(A * wd + sigma * B);
      let tTurn = Math.atan2(-C, D) / wd;
      while (tTurn <= 0) tTurn += halfPeriod;
      if (tTurn < tZero) lo = tTurn;
    }
  } else if (Math.abs(zeta - 1) <= 1e-6) {
    const A = u0;
    const B = v0 + w0 * u0;
    if (B > 0) {
      hi = -A / B;
    } else {
      if (v0 < 0 && B < 0) {
        const tTurn = v0 / (w0 * B);
        if (tTurn > 0) lo = tTurn;
      }
      let dt = 1 / w0;
      hi = lo + dt;
      for (let i = 0; i < 64 && evalU(hi) < -threshold; i++) {
        dt *= 2;
        hi = lo + dt;
      }
    }
  } else {
    const s = w0 * Math.sqrt(zeta * zeta - 1);
    const r1 = -zeta * w0 + s;
    const r2 = -zeta * w0 - s;
    const c1 = (v0 - r2 * u0) / (r1 - r2);
    const c2 = u0 - c1;
    const zeroRatio = c1 !== 0 ? -c2 / c1 : -1;
    if (zeroRatio > 1) {
      hi = Math.log(zeroRatio) / (r1 - r2);
    } else {
      if (v0 < 0 && c1 * r1 !== 0) {
        const turnRatio = (-c2 * r2) / (c1 * r1);
        if (turnRatio > 1) {
          lo = Math.log(turnRatio) / (r1 - r2);
        }
      }
      let dt = 1 / Math.abs(r1);
      hi = lo + dt;
      for (let i = 0; i < 64 && evalU(hi) < -threshold; i++) {
        dt *= 2;
        hi = lo + dt;
      }
    }
  }

  for (let i = 0; i < 24; i++) {
    const mid = (lo + hi) * 0.5;
    if (evalU(mid) >= -threshold) {
      hi = mid;
    } else {
      lo = mid;
    }
  }

  return hi * 1000;
}

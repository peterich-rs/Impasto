import { Path2D } from "impasto/canvas";
import { add } from "./clock.ts";
import { animeBolt } from "./fx-v2-energy.ts";
import { shape, type LayerOption } from "./fx-v1.ts";
import { back, clamp, inn, lerp, out, rnd, TAU } from "./math.ts";
import {
  drawPoly3D,
  MESH_CUBE,
  MESH_FRUSTUM,
  MESH_PYRAMID,
  oblique,
  type Mesh3D,
} from "./mesh3d.ts";
import { P, tune } from "./theme.ts";

export interface YutaponCubesOptions extends LayerOption {
  n?: number;
  speed?: number;
  size?: number;
  life?: number;
  grav?: number;
  spread?: number;
  dir?: number;
  arc?: number;
  focal?: number;
  depth?: "all" | "back";
}

export function yutaponCubes(
  x: number,
  y: number,
  {
    n = 12,
    speed = 260,
    size = 16,
    life = 0.88,
    grav = 380,
    spread = 32,
    dir = -Math.PI / 2,
    arc = TAU,
    focal = 200,
    depth = "all",
    layer,
  }: YutaponCubesOptions = {},
): void {
  const scaledSize = size * tune.fxScale;
  const shapes: readonly [Mesh3D, readonly [number, number, number]][] = [
    [MESH_CUBE, [1.0, 1.0, 1.0]],
    [MESH_CUBE, [1.38, 0.76, 0.86]],
    [MESH_CUBE, [0.76, 1.35, 0.88]],
    [MESH_FRUSTUM, [1.05, 0.96, 1.02]],
    [MESH_PYRAMID, [0.95, 1.15, 0.92]],
  ];
  for (let i = 0; i < n; i++) {
    const a =
      arc >= TAU - 0.01
        ? (i / n) * TAU + rnd(-0.24, 0.24)
        : dir + rnd(-arc / 2, arc / 2);
    const tier = depth === "back" ? 2 : i % 4 === 0 ? 0 : i % 4 === 3 ? 2 : 1;
    const [mesh, ratio] =
      tier === 0
        ? shapes[i % 4]
        : tier === 2
          ? shapes[4]
          : shapes[i % shapes.length];
    const tierScale =
      tier === 0
        ? rnd(1.18, 1.56)
        : tier === 1
          ? rnd(0.76, 1.08)
          : rnd(0.46, 0.72);
    const baseS = scaledSize * tierScale;
    const v =
      speed *
      (tier === 0
        ? rnd(0.75, 1.12)
        : tier === 2
          ? rnd(1.05, 1.48)
          : rnd(0.58, 1.12));
    const vz =
      depth === "back"
        ? -rnd(45, 95)
        : tier === 0
          ? rnd(55, 92)
          : tier === 1
            ? rnd(-10, 42)
            : rnd(-25, 25);
    const ox = Math.cos(a) * rnd(8, spread);
    const oy = Math.sin(a) * rnd(8, spread);
    const rx0 = oblique();
    const ry0 = oblique();
    const rz0 = rnd(TAU);
    const wrx = rnd(-5.8, 5.8);
    const wry = rnd(-5.8, 5.8);
    const wrz = rnd(-4.6, 4.6);
    const lLife = life * (tier === 0 ? rnd(0.88, 1.08) : rnd(0.72, 1.0));
    const accent = tier === 2 && depth !== "back" && i % 8 === 7;
    add(
      lLife,
      (g, k, t) => {
        const qt = tune.onTwos ? Math.floor(t * 16) / 16 : t;
        const sc = back(clamp(t / 0.1)) * (1 - inn(clamp((k - 0.62) / 0.38)));
        if (sc < 0.08) return;
        const travel = out(k) * lLife * 0.62;
        const zOff = vz * out(k);
        const pBoost = focal ? focal / Math.max(70, focal - zOff) : 1;
        const px = x + (ox + Math.cos(a) * v * travel) * (0.72 + 0.28 * pBoost);
        const py =
          y +
          (oy + Math.sin(a) * v * travel) * (0.72 + 0.28 * pBoost) +
          grav * t * t * 0.44;
        const s = baseS * sc * 0.56;
        drawPoly3D(
          g,
          px,
          py,
          mesh,
          [s * ratio[0], s * ratio[1], s * ratio[2]],
          [rx0 + wrx * qt, ry0 + wry * qt, rz0 + wrz * qt],
          Math.max(1.25, 2.1 * Math.min(1, sc)),
          { focal, zOff, accent },
        );
      },
      layer,
    );
  }
}

export interface SmokePlumeOptions extends LayerOption {
  ang?: number;
  startR?: number;
  len?: number;
  headR?: number;
  life?: number;
}

export function smokePlume(
  x: number,
  y: number,
  {
    ang = -0.76,
    startR = 62,
    len = 136,
    headR = 34,
    life = 0.78,
    layer,
  }: SmokePlumeOptions = {},
): void {
  const sStartR = startR * tune.fxScale;
  const sLen = len * tune.fxScale;
  const sHeadR = headR * tune.fxScale;
  const seed = rnd(TAU);
  const lobes = [
    { u: 0.0, v: 0.0, r: 0.96 },
    { u: 0.54, v: -0.46, r: 0.76 },
    { u: 0.48, v: 0.52, r: 0.66 },
    { u: -0.36, v: -0.48, r: 0.58 },
    { u: -0.42, v: 0.44, r: 0.62 },
    { u: 0.9, v: -0.06, r: 0.5 },
    { u: 0.76, v: 0.34, r: 0.44 },
  ];
  add(
    life,
    (g, k, t) => {
      const enter = out(clamp(k / 0.28));
      const exit = inn(clamp((k - 0.52) / 0.48));
      const s = back(clamp(t / 0.12)) * (1 - exit);
      if (s < 0.08) return;
      const L = sStartR + (sLen - sStartR) * (0.34 + 0.74 * enter);
      const R = sHeadR * (0.48 + 0.6 * enter) * (1 - exit * 0.85);
      const stalkAlive = 1 - inn(clamp((k - 0.14) / 0.34));
      const ca = Math.cos(ang);
      const sa = Math.sin(ang);
      const nx = -sa;
      const ny = ca;
      const hx = x + ca * L;
      const hy = y + sa * L;

      const u = new Path2D();
      if (stalkAlive > 0.08) {
        const nNeck = 3;
        for (let i = 0; i < nNeck; i++) {
          const f = (i + 0.35) / nNeck;
          const d = lerp(sStartR * (1 + (1 - stalkAlive) * 0.45), L - R * 0.4, f);
          const rr = R * lerp(0.24, 0.54, f) * stalkAlive;
          const wobOff = Math.sin(f * 5 + seed) * R * 0.16;
          const cx = x + ca * d + nx * wobOff;
          const cy = y + sa * d + ny * wobOff;
          if (rr > 2) {
            u.moveTo(cx + rr, cy);
            u.arc(cx, cy, rr, 0, TAU);
          }
        }
      }
      const pts: [number, number, number][] = [];
      for (const lb of lobes) {
        const cx = hx + ca * (lb.u * R * 0.74) + nx * (lb.v * R * 0.74);
        const cy = hy + sa * (lb.u * R * 0.74) + ny * (lb.v * R * 0.74);
        const rr = R * lb.r * (1 + 0.06 * Math.sin(t * 7 + lb.u * 4 + seed));
        pts.push([cx, cy, rr]);
        u.moveTo(cx + rr, cy);
        u.arc(cx, cy, rr, 0, TAU);
      }

      g.save();
      g.lineWidth = 4.2 * Math.min(1, s + 0.2);
      g.strokeStyle = P.ink;
      g.stroke(u);
      g.restore();

      g.save();
      g.clip(u);
      g.fillStyle = P.shade;
      g.fillRect(-1e4, -1e4, 2e4, 2e4);
      g.save();
      g.translate(-R * 0.24, -R * 0.3);
      g.fillStyle = P.fill;
      g.fill(u);
      g.restore();
      g.strokeStyle = P.line;
      g.lineWidth = 1.4;
      g.beginPath();
      for (let i = 0; i < 5; i++) {
        const [cx, cy, rr] = pts[i];
        if (rr > 6) {
          g.moveTo(cx + Math.cos(-2.45) * rr * 0.78, cy + Math.sin(-2.45) * rr * 0.78);
          g.arc(cx, cy, rr * 0.78, -2.45, -0.45);
        }
      }
      g.stroke();
      g.restore();
    },
    layer,
  );
}

export interface ImpactRaysOptions extends LayerOption {
  innerR?: number;
  outerR?: number;
  life?: number;
}

export function impactRays(
  x: number,
  y: number,
  { innerR = 64, outerR = 196, life = 0.44, layer }: ImpactRaysOptions = {},
): void {
  const sInner = innerR * tune.fxScale;
  const sOuter = outerR * tune.fxScale;
  const wedges = [
    { a: -2.42, hw: 0.085, l: 1.06 },
    { a: -0.72, hw: 0.095, l: 1.14 },
    { a: 0.68, hw: 0.09, l: 1.1 },
    { a: 2.36, hw: 0.082, l: 1.02 },
    { a: 1.62, hw: 0.068, l: 0.96 },
  ];
  const spikes = Array.from({ length: 22 }, (_, i) => ({
    a: (i / 22) * TAU + rnd(-0.07, 0.07),
    r0: sInner * rnd(0.84, 1.1),
    r1: sOuter * rnd(0.86, 1.28),
    w: rnd(0.012, 0.034),
    pink: i % 3 === 0,
  }));
  add(
    life,
    (g, k) => {
      const enter = out(clamp(k / 0.22));
      const exit = inn(clamp((k - 0.34) / 0.66));
      if (exit > 0.96) return;
      for (const w of wedges) {
        const r0 = sInner * (0.76 + 0.65 * exit);
        const r1 = sOuter * w.l * (0.42 + 0.68 * enter);
        if (r1 - r0 < 12) continue;
        const hw = w.hw * (1 - exit * 0.82);
        const p = new Path2D();
        p.moveTo(x + Math.cos(w.a - hw) * r0, y + Math.sin(w.a - hw) * r0);
        p.lineTo(x + Math.cos(w.a) * r1, y + Math.sin(w.a) * r1);
        p.lineTo(x + Math.cos(w.a + hw) * r0, y + Math.sin(w.a + hw) * r0);
        p.closePath();
        g.fillStyle = P.fill;
        g.fill(p);
        g.strokeStyle = P.ink;
        g.lineWidth = 1.65 * (1 - exit * 0.6);
        g.stroke(p);
      }
      for (const sp of spikes) {
        const r0 = sp.r0 + (sp.r1 - sp.r0) * exit * 0.85;
        const r1 = sp.r0 + (sp.r1 - sp.r0) * enter;
        if (r1 - r0 < 6) continue;
        const hw = sp.w * (1 - exit * 0.75);
        g.beginPath();
        g.moveTo(x + Math.cos(sp.a) * r1, y + Math.sin(sp.a) * r1);
        g.lineTo(x + Math.cos(sp.a - hw) * r0, y + Math.sin(sp.a - hw) * r0);
        g.lineTo(x + Math.cos(sp.a + hw) * r0, y + Math.sin(sp.a + hw) * r0);
        g.closePath();
        g.fillStyle = sp.pink ? P.accent : P.ink;
        g.fill();
      }
    },
    layer,
  );
}

export interface ImpactFlashOptions extends LayerOption {
  r?: number;
  life?: number;
}

export function impactFlash(
  x: number,
  y: number,
  { r = 92, life = 0.34, layer }: ImpactFlashOptions = {},
): void {
  const sR = r * tune.fxScale;
  const pts = Array.from({ length: 24 }, (_, i) => ({
    a: (i / 24) * TAU + (i % 2 ? 0 : rnd(-0.06, 0.06)),
    m: i % 2 ? rnd(0.32, 0.46) : rnd(0.82, 1.24),
  }));
  const slashes = [
    { a: -0.78, off: -16, len: 1.55, w: 4.5 },
    { a: -0.78, off: 0, len: 1.75, w: 6.2 },
    { a: -0.78, off: 14, len: 1.38, w: 3.4 },
    { a: -0.78 + Math.PI, off: -12, len: 1.48, w: 4.2 },
    { a: -0.78 + Math.PI, off: 6, len: 1.65, w: 5.5 },
    { a: -0.78 + Math.PI, off: 18, len: 1.25, w: 2.8 },
  ];
  add(
    life,
    (g, k) => {
      const enter = back(clamp(k / 0.24));
      const exit = inn(clamp((k - 0.38) / 0.62));
      const R = sR * enter * (1 - exit * 0.92);
      if (R < 4) return;
      const p = new Path2D();
      pts.forEach((q, i) => {
        const rr = R * (i % 2 ? q.m * (1 + exit * 0.85) : q.m);
        const px = x + Math.cos(q.a) * rr * 1.15;
        const py = y + Math.sin(q.a) * rr * 0.86;
        if (i === 0) p.moveTo(px, py);
        else p.lineTo(px, py);
      });
      p.closePath();
      g.fillStyle = P.accent;
      g.fill(p);

      for (const s of slashes) {
        const ca = Math.cos(s.a);
        const sa = Math.sin(s.a);
        const nx = -sa;
        const ny = ca;
        const r0 = R * (0.28 + 0.85 * exit);
        const r1 = R * s.len * (0.65 + 0.45 * out(k));
        if (r1 - r0 < 6) continue;
        const w = s.w * (1 - exit * 0.85);
        const bx = x + nx * s.off;
        const by = y + ny * s.off;
        const rMid = lerp(r0, r1, 0.35);
        g.beginPath();
        g.moveTo(bx + ca * r0, by + sa * r0);
        g.lineTo(bx + ca * rMid + nx * w * 0.5, by + sa * rMid + ny * w * 0.5);
        g.lineTo(bx + ca * r1, by + sa * r1);
        g.lineTo(bx + ca * rMid - nx * w * 0.5, by + sa * rMid - ny * w * 0.5);
        g.closePath();
        g.fillStyle = P.ink;
        g.fill();
      }
    },
    layer,
  );
}

export interface InkBurstOptions extends LayerOption {
  r?: number;
  spikes?: number;
  life?: number;
  doubleLayer?: boolean;
}

export function inkBurst(
  x: number,
  y: number,
  { r = 138, spikes = 16, life = 0.38, doubleLayer = false, layer }: InkBurstOptions = {},
): void {
  const sR = r * tune.fxScale;
  const pts = Array.from({ length: spikes * 2 }, (_, i) => ({
    a: (i / (spikes * 2)) * TAU + (i % 2 ? 0 : rnd(-0.04, 0.04)),
    m: i % 2 ? rnd(0.42, 0.54) : rnd(0.84, 1.18),
  }));
  const innerPts = Array.from({ length: spikes * 2 }, (_, i) => ({
    a: (i / (spikes * 2)) * TAU + 0.14,
    m: i % 2 ? rnd(0.3, 0.4) : rnd(0.62, 0.84),
  }));
  add(
    life,
    (g, k, t) => {
      const sc = back(clamp(t / 0.07)) * (1 - inn(clamp((k - 0.52) / 0.48)));
      if (sc < 0.08) return;
      if (doubleLayer) {
        const p1 = new Path2D();
        pts.forEach((q, i) => {
          const px = x + Math.cos(q.a) * sR * q.m * sc;
          const py = y + Math.sin(q.a) * sR * q.m * 0.92 * sc;
          if (i === 0) p1.moveTo(px, py);
          else p1.lineTo(px, py);
        });
        p1.closePath();
        g.fillStyle = P.shade;
        g.fill(p1);
        const p2 = new Path2D();
        innerPts.forEach((q, i) => {
          const px = x + Math.cos(q.a) * sR * q.m * sc;
          const py = y + Math.sin(q.a) * sR * q.m * 0.88 * sc;
          if (i === 0) p2.moveTo(px, py);
          else p2.lineTo(px, py);
        });
        p2.closePath();
        g.fillStyle = P.accent;
        g.fill(p2);
      } else {
        for (let i = 0; i < spikes; i++) {
          const q0 = pts[(i * 2 + spikes * 2 - 1) % (spikes * 2)];
          const tip = pts[i * 2];
          const q1 = pts[(i * 2 + 1) % (spikes * 2)];
          const sp = new Path2D();
          sp.moveTo(x, y);
          sp.lineTo(x + Math.cos(q0.a) * sR * q0.m * sc, y + Math.sin(q0.a) * sR * q0.m * 0.82 * sc);
          sp.lineTo(x + Math.cos(tip.a) * sR * tip.m * sc, y + Math.sin(tip.a) * sR * tip.m * 0.82 * sc);
          sp.lineTo(x + Math.cos(q1.a) * sR * q1.m * sc, y + Math.sin(q1.a) * sR * q1.m * 0.82 * sc);
          sp.closePath();
          g.fillStyle = i % 2 === 0 ? P.accent : P.shade;
          g.fill(sp);
          g.strokeStyle = P.ink;
          g.lineWidth = 2.6 * Math.min(1, sc + 0.2);
          g.lineJoin = "miter";
          g.stroke(sp);
        }
      }
    },
    layer,
  );
}

export interface GroundSlamSmokeOptions extends LayerOption {
  halfW?: number;
  height?: number;
  life?: number;
  bolts?: boolean;
}

export function groundSlamSmoke(
  x: number,
  y: number,
  {
    halfW = 128,
    height = 112,
    life = 0.66,
    bolts = true,
    layer,
  }: GroundSlamSmokeOptions = {},
): void {
  const sHalfW = halfW * tune.fxScale;
  const sHeight = height * tune.fxScale;
  const lobes = [
    { ox: 0.36, oy: 0.02, r: 0.72 },
    { ox: 0.74, oy: -0.06, r: 0.92 },
    { ox: 1.14, oy: -0.02, r: 0.78 },
    { ox: 1.34, oy: -0.26, r: 0.68 },
    { ox: 1.06, oy: -0.52, r: 1.04 },
    { ox: 0.86, oy: -0.92, r: 0.96 },
    { ox: 0.56, oy: -1.1, r: 0.76 },
    { ox: 0.34, oy: -0.82, r: 0.58 },
  ];
  for (const side of [-1, 1] as const) {
    add(
      life,
      (g, k, t) => {
        const roll = out(clamp(k / 0.24));
        const exit = inn(clamp((k - 0.56) / 0.44));
        const s = back(clamp(t / 0.07)) * (1 - exit);
        if (s < 0.08) return;
        const baseR = 35 * tune.fxScale * (0.58 + 0.54 * roll) * (1 - exit * 0.85);
        const u = new Path2D();
        const pts: [number, number, number][] = [];
        for (const lb of lobes) {
          const cx = x + side * (sHalfW * 0.24 + lb.ox * sHalfW * (0.48 + 0.52 * roll));
          const cy = y + lb.oy * sHeight * (0.42 + 0.74 * roll) - exit * 12;
          const rr = baseR * lb.r * (1 + 0.05 * Math.sin(t * 7 + lb.ox * 5));
          pts.push([cx, cy, rr]);
          u.moveTo(cx + rr, cy);
          u.arc(cx, cy, rr, 0, TAU);
        }
        g.save();
        g.lineWidth = 4.4 * Math.min(1, s + 0.2);
        g.strokeStyle = P.ink;
        g.stroke(u);
        g.restore();

        g.save();
        g.clip(u);
        g.fillStyle = P.shade;
        g.fillRect(-1e4, -1e4, 2e4, 2e4);
        g.save();
        g.translate(-side * baseR * 0.22, -baseR * 0.34);
        g.fillStyle = P.fill;
        g.fill(u);
        g.restore();
        g.strokeStyle = P.line;
        g.lineWidth = 1.45;
        g.beginPath();
        for (let i = 0; i < 6; i++) {
          const [cx, cy, rr] = pts[i];
          if (rr > 7) {
            g.moveTo(cx + Math.cos(-2.45) * rr * 0.76, cy + Math.sin(-2.45) * rr * 0.76);
            g.arc(cx, cy, rr * 0.76, -2.45, -0.4);
          }
        }
        g.stroke();
        g.restore();

        if (bolts && exit < 0.55) {
          const bSc = (1 - exit / 0.55) * back(clamp(t / 0.08));
          g.save();
          g.translate(x + side * sHalfW * 0.22, y - sHeight * 0.44);
          g.scale(side * bSc, bSc);
          g.fillStyle = P.accent;
          g.beginPath();
          g.moveTo(-4, 6);
          g.lineTo(14, -36);
          g.lineTo(2, -30);
          g.lineTo(26, -86);
          g.lineTo(0, -18);
          g.lineTo(12, -22);
          g.closePath();
          g.fill();
          g.restore();

          g.save();
          g.translate(x + side * sHalfW * 0.34, y + 8);
          g.scale(side * bSc, bSc);
          g.fillStyle = P.accent;
          g.beginPath();
          g.moveTo(0, 0);
          g.lineTo(48, 22);
          g.lineTo(26, 6);
          g.lineTo(62, 12);
          g.lineTo(14, -4);
          g.closePath();
          g.fill();
          g.restore();
        }
      },
      layer,
    );
  }
}

export interface MechaExhaustOptions extends LayerOption {
  life?: number;
}

export function mechaExhaust(
  x: number,
  y: number,
  halfW = 108,
  { life = 0.34, layer }: MechaExhaustOptions = {},
): void {
  const sc = tune.fxScale;
  const lobes = [
    { ox: 0.0, oy: 0.0, r: 1.0 },
    { ox: 0.46, oy: -0.4, r: 0.72 },
    { ox: 0.54, oy: 0.34, r: 0.68 },
    { ox: -0.25, oy: -0.32, r: 0.58 },
  ];
  add(
    life,
    (g, k, t) => {
      const shoot = out(clamp(k / 0.28));
      const exit = inn(clamp((k - 0.5) / 0.5));
      const s = back(clamp(t / 0.06)) * (1 - exit);
      if (s < 0.08) return;

      for (const sx of [-1, 1] as const) {
        for (const sy of [-1, 1] as const) {
          const bx = x + sx * (halfW - 6);
          const by = y + sy * 20;
          const baseA = Math.atan2(sy * 0.85, sx * 0.9);
          for (const [da, L, W] of [
            [-0.22, 42, 11],
            [0.16, 30, 8.5],
          ] as const) {
            const a = baseA + da;
            const ca = Math.cos(a);
            const sa = Math.sin(a);
            const nx = -sa;
            const ny = ca;
            const x1 = bx + ca * L * sc * s;
            const y1 = by + sa * L * sc * s;
            g.beginPath();
            g.moveTo(bx, by);
            g.lineTo(x1 + nx * W * 0.5 * sc * s, y1 + ny * W * 0.5 * sc * s);
            g.lineTo(x1 - nx * W * 0.5 * sc * s, y1 - ny * W * 0.5 * sc * s);
            g.closePath();
            g.fillStyle = P.accent;
            g.fill();
          }
        }
      }

      for (const side of [-1, 1] as const) {
        for (const oy of [-10, 12]) {
          const x0 = x + side * (halfW - 2);
          const y0 = y + oy * sc;
          const jetLen = (34 + 30 * shoot) * sc;
          const hx = x0 + side * jetLen;
          const cone = new Path2D();
          cone.moveTo(x0, y0 - 4 * sc * s);
          cone.lineTo(hx, y0 - 11 * sc * s);
          cone.lineTo(hx, y0 + 11 * sc * s);
          cone.lineTo(x0, y0 + 4 * sc * s);
          cone.closePath();
          shape(g, cone, 1.3, 2.2, P.fill, P.ink);

          const baseR = 13 * sc * (0.55 + 0.52 * shoot) * (1 - exit * 0.85);
          const cu = new Path2D();
          for (const lb of lobes) {
            const cx = hx + side * lb.ox * baseR * 0.72;
            const cy = y0 + lb.oy * baseR * 0.72;
            const rr = baseR * lb.r;
            cu.moveTo(cx + rr, cy);
            cu.arc(cx, cy, rr, 0, TAU);
          }
          g.save();
          g.lineWidth = 3.2 * Math.min(1, s + 0.2);
          g.strokeStyle = P.ink;
          g.stroke(cu);
          g.restore();

          g.save();
          g.clip(cu);
          g.fillStyle = P.shade;
          g.fillRect(-1e4, -1e4, 2e4, 2e4);
          g.save();
          g.translate(-side * 3 * sc, -5 * sc);
          g.fillStyle = P.fill;
          g.fill(cu);
          g.restore();
          g.restore();
        }
      }
    },
    layer,
  );
}

export interface DialBackfireOptions extends LayerOption {
  life?: number;
  big?: boolean;
}

export function dialBackfire(
  x: number,
  y: number,
  rx = 74,
  { life = 0.42, big = true, layer }: DialBackfireOptions = {},
): void {
  const sc = tune.fxScale * (big ? 1.18 : 1.0);
  smokePlume(x - rx * 0.28, y - 6, {
    ang: -2.26,
    startR: 16,
    len: 142 * (big ? 1.1 : 1),
    headR: 34 * (big ? 1.12 : 1),
    life,
    layer,
  });
  smokePlume(x + rx * 0.28, y - 6, {
    ang: -0.88,
    startR: 16,
    len: 142 * (big ? 1.1 : 1),
    headR: 34 * (big ? 1.12 : 1),
    life,
    layer,
  });
  if (big) {
    smokePlume(x - rx * 0.62, y + 18, {
      ang: 2.86,
      startR: 10,
      len: 92,
      headR: 22,
      life: life * 0.88,
      layer,
    });
    smokePlume(x + rx * 0.62, y + 18, {
      ang: 0.28,
      startR: 10,
      len: 92,
      headR: 22,
      life: life * 0.88,
      layer,
    });
    add(
      life * 0.8,
      (g, k) => {
        const r0 = rx * (0.98 + 1.05 * out(k));
        const lw = 7.5 * (1 - inn(k));
        if (lw < 0.7) return;
        g.save();
        g.beginPath();
        g.arc(x, y, r0, 0, TAU);
        g.strokeStyle = P.accent;
        g.lineWidth = lw + 2.4;
        g.stroke();
        g.beginPath();
        g.arc(x, y, r0 * 0.92, 0, TAU);
        g.strokeStyle = P.ink;
        g.lineWidth = Math.max(1.2, lw * 0.45);
        g.stroke();
        g.restore();
      },
      layer,
    );
    animeBolt(x - rx * 0.72, y - rx * 0.48, x - rx * 1.55, y - rx * 1.18, {
      width: 13,
      color: "pink",
      life: life * 0.76,
      layer,
    });
    animeBolt(x + rx * 0.72, y - rx * 0.48, x + rx * 1.55, y - rx * 1.18, {
      width: 13,
      color: "pink",
      life: life * 0.76,
      layer,
    });
    animeBolt(x - rx * 0.22, y - rx * 0.84, x - rx * 0.54, y - rx * 1.65, {
      width: 11,
      color: "lav",
      life: life * 0.72,
      layer,
    });
    animeBolt(x + rx * 0.22, y - rx * 0.84, x + rx * 0.54, y - rx * 1.65, {
      width: 11,
      color: "lav",
      life: life * 0.72,
      layer,
    });
  }
  add(
    life * 0.85,
    (g, k, t) => {
      const fSc = back(clamp(t / 0.06)) * (1 - inn(clamp((k - 0.46) / 0.54)));
      if (fSc < 0.08) return;
      for (const side of [-1, 1] as const) {
        g.save();
        g.translate(x + side * (rx - 4), y + 4);
        g.scale(side * fSc * sc, fSc * sc);
        const fl = new Path2D();
        fl.moveTo(0, -14);
        fl.lineTo(42, -26);
        fl.lineTo(24, -6);
        fl.lineTo(56, 2);
        fl.lineTo(22, 10);
        fl.lineTo(36, 22);
        fl.lineTo(0, 14);
        fl.closePath();
        g.fillStyle = P.accent;
        g.fill(fl);
        g.strokeStyle = P.ink;
        g.lineWidth = 2.0;
        g.stroke(fl);
        const fc = new Path2D();
        fc.moveTo(0, -5);
        fc.lineTo(26, -14);
        fc.lineTo(14, 2);
        fc.lineTo(32, 9);
        fc.lineTo(0, 9);
        fc.closePath();
        g.fillStyle = P.fill;
        g.fill(fc);
        g.restore();
      }
    },
    layer,
  );
}

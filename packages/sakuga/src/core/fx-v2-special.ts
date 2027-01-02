import { type CanvasRenderingContext2D } from "impasto";
import { Path2D } from "impasto/canvas";
import { add, isCalm, laterSynced, registerFrame, type SakugaLayer } from "./clock.ts";
import { shape, ticks, type LayerOption } from "./fx-v1.ts";
import { back, clamp, inn, lerp, out, rnd, TAU } from "./math.ts";
import { drawPoly3D, MESH_CUBE, MESH_FRUSTUM, MESH_PYRAMID, oblique } from "./mesh3d.ts";
import { P, tune } from "./theme.ts";

export interface SplashCrownOptions extends LayerOption {
  w?: number;
  h?: number;
  life?: number;
}

export function splashCrown(
  x: number,
  y: number,
  { w = 132, h = 58, life = 0.68, layer }: SplashCrownOptions = {},
): void {
  const sw = w * tune.fxScale;
  const sh = h * tune.fxScale;
  const tongues = [
    { u: -0.5, hm: 0.95, lean: -0.55 },
    { u: -0.32, hm: 0.65, lean: -0.25 },
    { u: -0.14, hm: 0.88, lean: -0.1 },
    { u: 0.08, hm: 0.55, lean: 0.08 },
    { u: 0.28, hm: 0.92, lean: 0.24 },
    { u: 0.48, hm: 1.0, lean: 0.52 },
  ];
  add(
    life,
    (g, k) => {
      const rise = back(clamp(k / 0.28)) * (1 - inn(clamp((k - 0.58) / 0.42)));
      if (rise < 0.04) return;
      const hw = sw * 0.5 * (0.72 + 0.34 * out(k));
      const p = new Path2D();
      p.moveTo(x - hw * 0.72, y);
      p.quadraticCurveTo(
        x - hw * 1.02,
        y - sh * 0.35 * rise,
        x + tongues[0].u * sw + tongues[0].lean * sh * 0.55 * rise,
        y - tongues[0].hm * sh * rise,
      );
      for (let i = 0; i < tongues.length - 1; i++) {
        const a = tongues[i];
        const b = tongues[i + 1];
        const ax = x + a.u * sw + a.lean * sh * 0.55 * rise;
        const bx = x + b.u * sw + b.lean * sh * 0.55 * rise;
        const by = y - b.hm * sh * rise;
        p.quadraticCurveTo((ax + bx) * 0.5, y - sh * 0.22 * rise, bx, by);
      }
      p.quadraticCurveTo(x + hw * 1.02, y - sh * 0.35 * rise, x + hw * 0.72, y);
      p.quadraticCurveTo(x, y + 11 * rise, x - hw * 0.72, y);
      p.closePath();
      g.save();
      g.lineWidth = 3.2;
      g.strokeStyle = P.ink;
      g.stroke(p);
      g.fillStyle = P.shade;
      g.fill(p);
      g.restore();
      g.save();
      g.clip(p);
      g.translate(0, -sh * 0.14 * rise);
      g.fillStyle = P.fill;
      g.fill(p);
      g.restore();
      g.beginPath();
      g.ellipse(x, y + 4, hw * 0.7, 5.5 * rise, 0, 0, TAU);
      g.strokeStyle = P.line;
      g.lineWidth = 1.6;
      g.stroke();
    },
    layer,
  );
  for (let i = 0; i < 9; i++) {
    const u = i / 8 - 0.5;
    const a = -Math.PI / 2 + u * 2.15 + rnd(-0.14, 0.14);
    const v = rnd(145, 250) * tune.fxScale;
    const r0 = rnd(3.2, 5.6) * tune.fxScale;
    add(
      life * rnd(0.85, 1.15),
      (g, k, t) => {
        const px = x + u * sw * 0.75 + Math.cos(a) * v * t;
        const py = y - 16 + Math.sin(a) * v * t + 540 * t * t;
        const r = r0 * (1 - inn(clamp((k - 0.58) / 0.42)));
        if (r < 0.6) return;
        const ang = Math.atan2(Math.sin(a) * v + 1080 * t, Math.cos(a) * v);
        const d = new Path2D();
        g.translate(px, py);
        g.rotate(ang);
        d.moveTo(-r * 2.5, 0);
        d.quadraticCurveTo(-r * 0.6, -r * 1.05, r * 0.5, -r * 0.9);
        d.arc(r * 0.4, 0, r * 0.95, -1.4, 1.4);
        d.quadraticCurveTo(-r * 0.6, r * 1.05, -r * 2.5, 0);
        shape(g, d, 1.4, r * 0.45, P.fill, P.ink);
      },
      layer,
    );
  }
  for (const side of [-1, 1] as const) {
    add(
      life * 0.7,
      (g, k) => {
        const sc = out(clamp(k / 0.25)) * (1 - inn(clamp((k - 0.45) / 0.55)));
        if (sc < 0.08) return;
        g.save();
        g.translate(x + side * sw * 0.34, y - sh * 0.75);
        g.scale(side * sc, sc);
        g.fillStyle = P.accent;
        g.beginPath();
        g.moveTo(0, 10);
        g.lineTo(14, -14);
        g.lineTo(6, -10);
        g.lineTo(22, -26);
        g.lineTo(14, 0);
        g.lineTo(8, -4);
        g.closePath();
        g.fill();
        g.restore();
      },
      layer,
    );
  }
}

export interface LiquidBurstOptions extends LayerOption {
  halfW?: number;
  topH?: number;
  life?: number;
}

export function liquidBurst(
  x: number,
  y: number,
  { halfW = 128, topH = 46, life = 0.72, layer }: LiquidBurstOptions = {},
): void {
  const sc = tune.fxScale;
  const drawPlume = (
    g: CanvasRenderingContext2D,
    ox: number,
    oy: number,
    ang: number,
    bend: number,
    L: number,
    thick: number,
    u0: number,
    u1: number,
    decay: number,
    lw: number,
  ) => {
    const span = u1 - u0;
    if (span < 0.04 || thick * decay < 0.7) return;
    const ca = Math.cos(ang);
    const sa = Math.sin(ang);
    const nx = -sa;
    const ny = ca;
    const N = 20;
    const outer: [number, number][] = [];
    const inner: [number, number][] = [];
    for (let i = 0; i <= N; i++) {
      const s = i / N;
      const u = lerp(u0, u1, s);
      const lx = L * u;
      const ly = bend * L * u * u;
      const ty = 2 * bend * u;
      const tLen = Math.hypot(1, ty) || 1;
      const pnx = -ty / tLen;
      const pny = 1 / tLen;
      const wx = x + ox + ca * lx + nx * ly;
      const wy = y + oy + sa * lx + ny * ly;
      const wnx = ca * pnx + nx * pny;
      const wny = sa * pnx + ny * pny;
      const env = Math.pow(s, 1.05) * Math.pow(1 - s, 0.78) * 3.25 * decay;
      const ripple = 1 + 0.08 * Math.sin(s * Math.PI * 3 - 0.5);
      const wOut = thick * env * 1.15 * ripple;
      const wIn = thick * env * 0.62 * (1 - 0.24 * Math.sin(s * Math.PI));
      const sign = bend >= 0 ? -1 : 1;
      outer.push([wx + wnx * wOut * sign, wy + wny * wOut * sign]);
      inner.push([wx - wnx * wIn * sign, wy - wny * wIn * sign]);
    }
    const p = new Path2D();
    p.moveTo(outer[0][0], outer[0][1]);
    for (let i = 1; i < N; i++) {
      p.quadraticCurveTo(
        outer[i][0],
        outer[i][1],
        (outer[i][0] + outer[i + 1][0]) * 0.5,
        (outer[i][1] + outer[i + 1][1]) * 0.5,
      );
    }
    p.lineTo(outer[N][0], outer[N][1]);
    for (let i = N - 1; i >= 1; i--) {
      p.quadraticCurveTo(
        inner[i][0],
        inner[i][1],
        (inner[i][0] + inner[i - 1][0]) * 0.5,
        (inner[i][1] + inner[i - 1][1]) * 0.5,
      );
    }
    p.closePath();
    shape(g, p, lw, Math.min(2.8, thick * decay * 0.28), P.fill, P.ink);
  };

  const plumes = [
    { ox: -halfW - 6, oy: 2, ang: Math.PI + 0.28, bend: -0.34, len: 74, thick: 11.5, delay: 0.0, dur: 0.48, lw: 1.35 },
    { ox: -halfW - 7, oy: 15, ang: Math.PI - 0.24, bend: -0.26, len: 50, thick: 7.8, delay: 0.02, dur: 0.44, lw: 1.25 },
    { ox: -halfW - 10, oy: -12, ang: Math.PI + 0.52, bend: -0.22, len: 56, thick: 3.8, delay: 0.01, dur: 0.38, lw: 1.05 },
    { ox: halfW + 6, oy: 0, ang: -0.24, bend: 0.36, len: 78, thick: 12.0, delay: 0.01, dur: 0.49, lw: 1.35 },
    { ox: halfW + 7, oy: 14, ang: 0.26, bend: 0.24, len: 48, thick: 7.6, delay: 0.03, dur: 0.43, lw: 1.25 },
    { ox: halfW + 10, oy: -13, ang: -0.48, bend: 0.2, len: 58, thick: 3.9, delay: 0.02, dur: 0.39, lw: 1.05 },
    { ox: -halfW + 6, oy: -topH - 11, ang: -2.28, bend: -0.35, len: 54, thick: 5.8, delay: 0.02, dur: 0.42, lw: 1.2 },
    { ox: halfW - 6, oy: -topH - 11, ang: -0.84, bend: 0.37, len: 56, thick: 6.0, delay: 0.02, dur: 0.43, lw: 1.2 },
  ];
  for (const pl of plumes) {
    add(
      pl.delay + pl.dur,
      (g, _, t) => {
        if (t < pl.delay) return;
        const kk = clamp((t - pl.delay) / pl.dur);
        const u1 = 0.22 + 0.88 * out(clamp(kk / 0.56));
        const u0 = 0.02 + 0.94 * inn(clamp((kk - 0.1) / 0.9));
        const decay = back(clamp(kk / 0.2)) * (1 - inn(clamp((kk - 0.38) / 0.62)));
        drawPlume(g, pl.ox, pl.oy, pl.ang, pl.bend, pl.len * sc, pl.thick * sc, u0, u1, decay, pl.lw);
      },
      layer,
    );
  }

  const dropSpecs = [
    { ox: -halfW - 14, oy: -28, a: -2.48, v: 215, r: 4.5 },
    { ox: -halfW - 12, oy: -42, a: -2.18, v: 200, r: 3.8 },
    { ox: -halfW - 14, oy: 28, a: 2.66, v: 205, r: 4.8 },
    { ox: -halfW - 10, oy: 48, a: 2.38, v: 160, r: 3.6 },
    { ox: -halfW - 2, oy: -topH - 14, a: -2.3, v: 215, r: 3.8 },
    { ox: halfW + 14, oy: -28, a: -0.66, v: 218, r: 4.6 },
    { ox: halfW + 12, oy: -42, a: -0.96, v: 200, r: 3.8 },
    { ox: halfW + 14, oy: 28, a: 0.48, v: 205, r: 4.8 },
    { ox: halfW + 10, oy: 48, a: 0.76, v: 160, r: 3.6 },
    { ox: halfW + 2, oy: -topH - 14, a: -0.84, v: 215, r: 3.8 },
  ];
  for (const ds of dropSpecs) {
    const v = ds.v * rnd(0.88, 1.12) * sc;
    const r0 = ds.r * rnd(0.86, 1.14) * sc;
    const a = ds.a + rnd(-0.07, 0.07);
    add(
      life * rnd(0.84, 1.08),
      (g, k, t) => {
        const vx = Math.cos(a) * v;
        const vy = Math.sin(a) * v + 760 * t;
        const px = x + ds.ox + vx * t;
        const py = y + ds.oy + Math.sin(a) * v * t + 380 * t * t;
        const r = r0 * back(clamp(t / 0.08)) * (1 - inn(clamp((k - 0.56) / 0.44)));
        if (r < 0.6) return;
        const ang = Math.atan2(vy, vx);
        const spd = Math.hypot(vx, vy);
        const tail = lerp(1.5, 2.8, clamp(spd / 240));
        const d = new Path2D();
        g.translate(px, py);
        g.rotate(ang);
        d.moveTo(-r * tail, 0);
        d.quadraticCurveTo(-r * 0.55, -r * 1.02, r * 0.45, -r * 0.88);
        d.arc(r * 0.38, 0, r * 0.9, -1.42, 1.42);
        d.quadraticCurveTo(-r * 0.55, r * 1.02, -r * tail, 0);
        shape(g, d, 1.3, r * 0.48, P.fill, P.ink);
      },
      layer,
    );
  }
  ticks(x - halfW - 14, y - 4, { dir: Math.PI + 0.14, n: 3, r: 9, len: 13, fan: 0.78, life: 0.28, layer });
  ticks(x + halfW + 14, y - 4, { dir: -0.14, n: 3, r: 9, len: 13, fan: 0.78, life: 0.28, layer });
}

export interface PebbleOptions extends LayerOption {
  size?: number;
  vy?: number;
  life?: number;
  drift?: number;
}

export function pebble(
  x: number,
  y: number,
  { size = 7.5, vy = -44, life = 0.85, drift = 10, layer }: PebbleOptions = {},
): void {
  const sSize = size * tune.fxScale;
  const pick = Math.random();
  const mesh = pick < 0.52 ? MESH_CUBE : pick < 0.82 ? MESH_FRUSTUM : MESH_PYRAMID;
  const sx = sSize * rnd(0.84, 1.12);
  const sy = sSize * rnd(0.82, 1.1);
  const sz = sSize * rnd(0.82, 1.08);
  const rx0 = oblique();
  const ry0 = oblique();
  const rz0 = rnd(-0.55, 0.55);
  const wrx = rnd(-2.2, 2.2);
  const wry = rnd(-2.6, 2.6);
  const wrz = rnd(-1.6, 1.6);
  const vx = rnd(-drift, drift);
  add(
    life,
    (g, k, t) => {
      const qt = tune.onTwos ? Math.floor(t * 14) / 14 : t;
      const sc = back(clamp(t / 0.16)) * (1 - inn(clamp((k - 0.64) / 0.36)));
      if (sc < 0.12) return;
      const px = x + vx * t;
      const py = y + vy * out(k) * life;
      drawPoly3D(
        g,
        px,
        py,
        mesh,
        [sx * sc * 0.86, sy * sc * 0.86, sz * sc * 0.86],
        [rx0 + wrx * qt, ry0 + wry * qt, rz0 + wrz * qt],
        Math.max(1.2, Math.min(2.0, sSize * 0.19 * sc)),
      );
    },
    layer,
  );
}

export interface AfterimageRollOptions extends LayerOption {
  dir?: number;
  dist?: number;
  life?: number;
  font?: string;
}

export function afterimageRoll(
  x: number,
  y: number,
  fromTxt: string,
  toTxt: string,
  { dir = -1, dist = 94, life = 0.46, font = "900 34px Sans", layer }: AfterimageRollOptions = {},
): void {
  const sDist = dist * tune.fxScale;
  add(
    life,
    (g, k) => {
      const p = out(clamp(k / 0.38));
      const fade = 1 - inn(clamp((k - 0.56) / 0.44));
      if (fade < 0.06) return;
      const lineH = sDist * (0.95 * p) * fade;
      if (lineH > 12) {
        g.strokeStyle = P.ink;
        g.lineCap = "round";
        for (const [ox, u0, u1, lw] of [
          [-29, 0.08, 0.96, 1.8],
          [-35, 0.24, 0.84, 1.15],
          [29, 0.06, 0.94, 1.8],
          [35, 0.22, 0.8, 1.15],
        ] as const) {
          g.lineWidth = lw * fade;
          g.beginPath();
          g.moveTo(x + ox, y + dir * sDist * u0 * p);
          g.lineTo(x + ox, y + dir * sDist * u1 * p);
          g.stroke();
        }
      }
      g.font = font;
      g.textAlign = "center";
      g.textBaseline = "middle";
      const steps = [
        { u: 0.14, col: "#eceaff", sc: 0.84 },
        { u: 0.34, col: "#dcd8ff", sc: 0.89 },
        { u: 0.54, col: "#c7c2ff", sc: 0.94 },
        { u: 0.74, col: "#ada8fb", sc: 0.99 },
        { u: 0.92, col: "#9590f5", sc: 1.03 },
      ];
      for (const s of steps) {
        if (p < s.u * 0.38) continue;
        const py = y + dir * sDist * (s.u * p);
        const sc = s.sc * fade;
        g.save();
        g.translate(x, py);
        g.scale(sc, sc * (1 + (1 - p) * 0.14));
        g.fillStyle = s.col;
        g.fillText(fromTxt, 0, 0);
        g.restore();
      }
      const topY = y + dir * sDist * (1.2 * p + 0.14);
      const topSc = back(clamp(k / 0.22)) * (1 - inn(clamp((k - 0.66) / 0.34)));
      if (topSc > 0.1) {
        g.save();
        g.translate(x, topY);
        g.scale(topSc * 1.06, topSc * 1.06);
        g.lineWidth = 5.0;
        g.strokeStyle = P.fill;
        g.strokeText(toTxt, 0, 0);
        g.fillStyle = P.ink;
        g.fillText(toTxt, 0, 0);
        g.restore();
      }
    },
    layer,
  );
}

export interface AfterimageDashOptions extends LayerOption {
  w?: number;
  h?: number;
  r?: number;
  steps?: number;
  life?: number;
}

export function afterimageDash(
  x0: number,
  x1: number,
  y: number,
  { w = 68, h = 34, r = 17, steps = 0, life = 0.32, layer }: AfterimageDashOptions = {},
): void {
  const dir = x1 >= x0 ? 1 : -1;
  const cols = ["#eceaff", "#cfcaff", "#a39ef8"];
  add(
    life,
    (g, k) => {
      const head = out(clamp(k / 0.34));
      const tail = inn(clamp((k - 0.14) / 0.86));
      if (head - tail < 0.03) return;
      const shrink = 1 - inn(clamp((k - 0.44) / 0.56));
      for (let i = 0; i < steps; i++) {
        const u = (i + 0.35) / (steps + 0.35);
        if (head < u * 0.6 || tail > u + 0.18) continue;
        const cx = lerp(x0, x1, u);
        const cw = w * (1 + 0.28 * (1 - tail)) * shrink;
        const ch = h * (0.78 + 0.18 * (i / steps)) * shrink;
        if (cw < 4 || ch < 3) continue;
        const rr = Math.min(r * shrink, ch / 2, cw / 2);
        g.beginPath();
        g.roundRect(cx - cw / 2, y - ch / 2, cw, ch, rr);
        g.fillStyle = cols[Math.min(cols.length - 1, i)];
        g.fill();
      }
      const span = Math.max(120, Math.abs(x1 - x0) + 74);
      const mid = (x0 + x1) * 0.5;
      const xStart = mid - dir * (span * 0.56);
      const xEnd = mid + dir * (span * 0.56);
      const xA = lerp(xStart, xEnd, tail);
      const xB = lerp(xStart, xEnd, head);
      if (Math.abs(xB - xA) < 10) return;
      for (const side of [-1, 1] as const) {
        for (const [dy, thM, leadOff] of [
          [h * 0.5 + 9, 2.8, 12],
          [h * 0.5 + 15, 1.9, -8],
        ] as const) {
          const ly = y + side * dy;
          const th = thM * (1 - tail * 0.82);
          const lx0 = xA - dir * 10;
          const lx1 = xB + dir * leadOff;
          const lMid = lerp(lx0, lx1, 0.72);
          g.beginPath();
          g.moveTo(lx0, ly);
          g.lineTo(lMid, ly - th * 0.5);
          g.lineTo(lx1, ly);
          g.lineTo(lMid, ly + th * 0.5);
          g.closePath();
          g.fillStyle = P.ink;
          g.fill();
        }
        const py = y + side * (h * 0.5 + 22);
        const finH = 11.5 * tune.fxScale * (1 - tail * 0.78);
        for (const [u0, u1] of [
          [0.06, 0.56],
          [0.46, 0.96],
        ] as const) {
          const fx0 = lerp(xA, xB, u0);
          const fx1 = lerp(xA, xB, u1);
          if (Math.abs(fx1 - fx0) < 8) continue;
          g.beginPath();
          g.moveTo(fx0, py + side * 1.5);
          g.lineTo(fx0 + dir * 4, py + side * finH);
          g.lineTo(fx1 + dir * 16, py);
          g.closePath();
          g.fillStyle = P.accent;
          g.fill();
        }
      }
    },
    layer,
  );
}

export interface ItanoContrailOptions extends LayerOption {
  width?: number;
  life?: number;
  flightFrac?: number;
  cardLabel?: string;
  flames?: boolean;
  cardW?: number;
  cardH?: number;
  endW?: number | null;
  endH?: number | null;
  startScale?: number;
  alignStart?: boolean;
  alignEnd?: boolean;
  bankScale?: number;
  onArrive?: (() => void) | null;
  trailLayer?: SakugaLayer | null;
}

export function itanoContrail(
  evalPt: (u: number) => readonly [number, number],
  {
    width = 16,
    life = 0.56,
    flightFrac = 0.62,
    cardLabel = "",
    flames = false,
    cardW = 224,
    cardH = 40,
    endW = null,
    endH = null,
    startScale = 1,
    alignStart = false,
    alignEnd = false,
    bankScale = 0.56,
    onArrive = null,
    trailLayer = null,
    layer,
  }: ItanoContrailOptions = {},
): void {
  if (isCalm()) {
    onArrive?.();
    return;
  }
  const sc = tune.fxScale;
  const N = 46;
  const targetW = endW ?? cardW;
  const targetH = endH ?? cardH;
  // Arrival can update the UI or spawn more particles, even if drawing is deferred.
  if (onArrive) {
    laterSynced(life * flightFrac * 1000, () => {
      if (!layer || layer.connected) onArrive();
    });
  }

  const drawRibbon = (g: CanvasRenderingContext2D, k: number, t: number) => {
    const fk = clamp(k / flightFrac);
    const head = fk < 1 ? 0.5 - 0.5 * Math.cos(fk * Math.PI) : 1;
    const tail = inn(clamp((k - 0.16) / 0.84));
    const exit = inn(clamp((k - flightFrac) / Math.max(0.01, 1 - flightFrac)));
    if (head - tail < 0.025 || exit > 0.96) return;
    const pts: (readonly [number, number])[] = [];
    for (let i = 0; i <= N; i++) pts.push(evalPt(lerp(tail, head, i / N)));
    const top: [number, number][] = [];
    const bot: [number, number][] = [];
    for (let i = 0; i < pts.length; i++) {
      const f = i / (pts.length - 1);
      const p = pts[i];
      const prev = pts[Math.max(0, i - 1)];
      const next = pts[Math.min(pts.length - 1, i + 1)];
      const dx = next[0] - prev[0];
      const dy = next[1] - prev[1];
      const l = Math.hypot(dx, dy) || 1;
      const nx = -dy / l;
      const ny = dx / l;
      const billow = 1 + 0.22 * Math.sin(f * 20 + t * 6);
      const env =
        Math.pow(f, 0.45) *
        (0.4 + 0.65 * Math.sin(f * Math.PI * 0.88)) *
        (1 - exit * 0.94);
      const hw = width * sc * env * billow * 0.52;
      top.push([p[0] + nx * hw, p[1] + ny * hw]);
      bot.push([p[0] - nx * hw, p[1] - ny * hw]);
    }
    const ribbon = new Path2D();
    ribbon.moveTo(top[0][0], top[0][1]);
    for (let i = 1; i < top.length; i++) ribbon.lineTo(top[i][0], top[i][1]);
    for (let i = bot.length - 1; i >= 0; i--) ribbon.lineTo(bot[i][0], bot[i][1]);
    ribbon.closePath();
    shape(g, ribbon, 1.45, 2.8 * (1 - exit * 0.5), P.fill, P.ink);
  };

  if (trailLayer && trailLayer !== layer) {
    add(life, (g, k, t) => drawRibbon(g, k, t), trailLayer);
  }

  add(
    life,
    (g, k, t) => {
      const fk = clamp(k / flightFrac);
      const head = fk < 1 ? 0.5 - 0.5 * Math.cos(fk * Math.PI) : 1;

      if (!trailLayer || trailLayer === layer) drawRibbon(g, k, t);

      if (k < flightFrac) {
        const tip = evalPt(head);
        const du = 0.005;
        const pA = evalPt(Math.max(0, head - du));
        const pB = evalPt(Math.min(1, head + du));
        const vx = pB[0] - pA[0];
        const vy = pB[1] - pA[1];
        const vl = Math.hypot(vx, vy) || 1;
        const ux = vx / vl;
        const uy = vy / vl;
        const velAng = Math.atan2(vy, vx);

        let ang = clamp(ux * uy * 1.48, -bankScale, bankScale);
        if (alignStart) ang *= out(clamp(fk / 0.28));
        if (alignEnd) ang *= 1 - inn(clamp((fk - 0.56) / 0.44));

        const morph = out(fk);
        const cSc = lerp(startScale, 1, out(clamp(fk / 0.42)));
        const cw = lerp(cardW, targetW, morph) * cSc;
        const ch = lerp(cardH, targetH, morph) * cSc;
        const rr = 12 * cSc;

        if (flames) {
          const fSc = out(clamp(fk / 0.16));
          const ca = Math.cos(ang);
          const sa = Math.sin(ang);
          const trailOff =
            Math.abs(ux * ca + uy * sa) * cw * 0.44 +
            Math.abs(-ux * sa + uy * ca) * ch * 0.44;
          g.save();
          g.translate(tip[0] - ux * trailOff, tip[1] - uy * trailOff);
          g.rotate(velAng);
          const fLen = 38 * sc * fSc;
          const fl = new Path2D();
          fl.moveTo(4, 0);
          fl.lineTo(-fLen * 0.68, -11.5 * sc * fSc);
          fl.lineTo(-fLen * 0.36, -3.8 * sc * fSc);
          fl.lineTo(-fLen * 1.08, 0);
          fl.lineTo(-fLen * 0.36, 3.8 * sc * fSc);
          fl.lineTo(-fLen * 0.68, 11.5 * sc * fSc);
          fl.closePath();
          g.fillStyle = P.accent;
          g.fill(fl);
          g.restore();
        }

        g.save();
        g.translate(tip[0], tip[1]);
        g.rotate(ang);
        g.beginPath();
        g.roundRect(-cw * 0.5 + 4, -ch * 0.5 + 5, cw, ch, rr);
        g.fillStyle = P.shade;
        g.fill();
        g.beginPath();
        g.roundRect(-cw * 0.5, -ch * 0.5, cw, ch, rr);
        g.fillStyle = P.fill;
        g.fill();
        g.strokeStyle = P.ink;
        g.lineWidth = 3.2;
        g.stroke();
        if (cardLabel && cw > 56) {
          g.save();
          g.beginPath();
          g.roundRect(
            -cw * 0.5 + 4,
            -ch * 0.5 + 2,
            cw - 8,
            ch - 4,
            Math.max(4, rr - 3),
          );
          g.clip();
          g.font = `800 ${(13.5 * cSc).toFixed(1)}px Sans`;
          g.fillStyle = P.ink;
          g.textAlign = "left";
          g.textBaseline = "middle";
          g.fillText(cardLabel, -cw * 0.5 + 14 * cSc, 0.5);
          if (cw > 145) {
            g.font = `800 ${(13 * cSc).toFixed(1)}px Sans`;
            g.fillStyle = "#7e79a8";
            g.textAlign = "right";
            g.fillText("×", cw * 0.5 - 14 * cSc, 0.5);
          }
          g.restore();
        }
        g.restore();
      }
    },
    layer,
  );
}

export interface ScrollAnimOptions extends LayerOption {
  life?: number;
  startP?: number;
  onStep?: (p: number) => void;
  onDone?: () => void;
  isAlive?: () => boolean;
}

export function scrollUnfurl(
  x: number,
  y: number,
  w = 164,
  h = 128,
  { life = 0.34, startP = 0, onStep, onDone, isAlive, layer }: ScrollAnimOptions = {},
): void {
  if (isCalm()) {
    onStep?.(1);
    onDone?.();
    return;
  }
  const sc = tune.fxScale;
  if (onStep || onDone) {
    let elapsed = 0;
    let done = false;
    const stop = registerFrame((dt) => {
      if (isAlive && !isAlive()) {
        stop();
        return;
      }
      elapsed += dt;
      const k = clamp(elapsed / life);
      const uk = clamp(k / 0.84);
      const p = lerp(startP, 1, out(uk));
      onStep?.(p);
      if (!done && k >= 0.94) {
        done = true;
        onDone?.();
        stop();
      }
    });
  }
  add(
    life,
    (g, k, t) => {
      if (isAlive && !isAlive()) return;
      const uk = clamp(k / 0.84);
      const p = lerp(startP, 1, out(uk));
      const tuck = inn(clamp((k - 0.8) / 0.2));

      const ry = y + h * p + tuck * 5 * sc;
      const rSc = back(clamp(t / 0.055)) * (1 - tuck);
      if (rSc > 0.06) {
        g.save();
        g.translate(x, ry);
        const rw = (w + 14) * rSc;
        const rh = (18 - 4.5 * p) * sc * rSc;
        const cyl = new Path2D();
        cyl.roundRect(-rw * 0.5, -rh * 0.5, rw, rh, rh * 0.5);
        g.fillStyle = P.shade;
        g.fill(cyl);
        g.save();
        g.clip(cyl);
        g.fillStyle = P.fill;
        g.fillRect(-rw * 0.5, -rh * 0.5, rw, rh * 0.44);
        const bandY = (((p * 3.4) % 1) - 0.5) * rh * 0.9;
        g.strokeStyle = P.line;
        g.lineWidth = 1.4 * rSc;
        g.beginPath();
        g.moveTo(-rw * 0.42, bandY);
        g.lineTo(rw * 0.42, bandY);
        g.stroke();
        g.restore();
        g.strokeStyle = P.ink;
        g.lineWidth = 2.8 * rSc;
        g.stroke(cyl);
        for (const side of [-1, 1] as const) {
          const cx = side * rw * 0.45;
          g.beginPath();
          g.ellipse(cx, 0, 5.2 * sc * rSc, rh * 0.46, 0, 0, TAU);
          g.fillStyle = P.ink;
          g.fill();
          g.beginPath();
          g.arc(cx, 0, 2.0 * sc * rSc, 0, TAU);
          g.fillStyle = P.fill;
          g.fill();
        }
        g.restore();
      }

      const wEnter = out(clamp((k - 0.08) / 0.24));
      const wFade = wEnter * (1 - inn(clamp((k - 0.62) / 0.38)));
      if (wFade > 0.06) {
        const hw = w * 0.5;
        for (const side of [-1, 1] as const) {
          const wr = new Path2D();
          const bx = x + side * (hw + 2);
          const by = y + h * p * 0.44;
          const reach = (18 + 32 * p) * sc * wFade;
          wr.moveTo(bx, by);
          wr.bezierCurveTo(
            bx + side * reach * 0.9,
            by + 10 * sc,
            bx + side * reach * 0.25,
            by + 40 * sc,
            bx + side * reach * 1.12,
            by + 30 * sc,
          );
          wr.quadraticCurveTo(
            bx + side * reach * 1.38,
            by + 20 * sc,
            bx + side * reach * 1.15,
            by + 11 * sc,
          );
          wr.quadraticCurveTo(
            bx + side * reach * 0.92,
            by + 20 * sc,
            bx + side * reach * 0.72,
            by + 24 * sc,
          );
          wr.bezierCurveTo(
            bx + side * reach * 0.12,
            by + 28 * sc,
            bx + side * reach * 0.6,
            by + 10 * sc,
            bx,
            by + 6.5 * sc,
          );
          wr.closePath();
          shape(g, wr, 1.3, 2.1 * wFade, P.fill, P.ink);
        }
      }
    },
    layer,
  );
}

export function scrollRollShut(
  x: number,
  y: number,
  w = 164,
  h = 128,
  { life = 0.4, startP = 1, onStep, onDone, isAlive, layer }: ScrollAnimOptions = {},
): void {
  if (isCalm()) {
    onStep?.(0);
    onDone?.();
    return;
  }
  const sc = tune.fxScale;
  const ringLobes = Array.from({ length: 8 }, (_, i) => {
    const a = (i / 8) * TAU;
    return { ox: Math.cos(a) * 34, oy: Math.sin(a) * 21, r: i % 2 ? 18 : 15 };
  });
  if (onStep || onDone) {
    let elapsed = 0;
    let done = false;
    const stop = registerFrame((dt) => {
      if (isAlive && !isAlive()) {
        stop();
        return;
      }
      elapsed += dt;
      const k = clamp(elapsed / life);
      const rollK = clamp(k / 0.52);
      const easeRoll = 0.5 - 0.5 * Math.cos(rollK * Math.PI);
      const p = lerp(startP, 0, easeRoll);
      onStep?.(p);
      if (!done && k >= 0.94) {
        done = true;
        onDone?.();
        stop();
      }
    });
  }
  add(
    life,
    (g, k, t) => {
      if (isAlive && !isAlive()) return;
      const rollK = clamp(k / 0.52);
      const easeRoll = 0.5 - 0.5 * Math.cos(rollK * Math.PI);
      const p = lerp(startP, 0, easeRoll);

      const poofK = clamp((k - 0.44) / 0.56);
      const sy0 = y + h * p + 6 * sc;

      if (poofK > 0.01) {
        const bloom = out(clamp(poofK / 0.36));
        const vanish = inn(clamp((poofK - 0.48) / 0.52));
        const cSc = bloom * (1 - vanish);
        if (cSc > 0.06) {
          const expand = 0.5 + 0.72 * out(poofK);
          const cy0 = y + (44 + 14 * out(poofK)) * sc;
          const outer = new Path2D();
          for (const lb of ringLobes) {
            const cx = x + lb.ox * sc * expand;
            const cy = cy0 + lb.oy * sc * expand;
            const rr = lb.r * sc * cSc;
            if (rr > 1.2) {
              outer.moveTo(cx + rr, cy);
              outer.arc(cx, cy, rr, 0, TAU);
            }
          }
          g.save();
          g.lineWidth = 4.0 * Math.min(1, cSc + 0.15);
          g.strokeStyle = P.ink;
          g.stroke(outer);
          g.save();
          g.clip(outer);
          g.fillStyle = P.shade;
          g.fillRect(-1e4, -1e4, 2e4, 2e4);
          g.save();
          g.translate(-4 * sc, -7 * sc);
          g.fillStyle = P.fill;
          g.fill(outer);
          g.restore();
          g.restore();

          const holeExpand = 0.42 + 0.85 * out(poofK);
          g.beginPath();
          g.ellipse(
            x,
            cy0 - 2 * sc,
            21 * sc * holeExpand * Math.min(1, bloom * 1.2),
            13 * sc * holeExpand * Math.min(1, bloom * 1.2),
            0,
            0,
            TAU,
          );
          g.fillStyle = P.fill;
          g.fill();
          g.strokeStyle = P.ink;
          g.lineWidth = 2.3 * cSc;
          g.stroke();
          g.restore();
        }
      }

      const popOut = inn(clamp((k - 0.56) / 0.22));
      const popPulse =
        k > 0.48 && k < 0.62
          ? 1 + 0.1 * Math.sin(((k - 0.48) / 0.14) * Math.PI)
          : 1;
      const cylSc = back(clamp(t / 0.045)) * popPulse * (1 - popOut);
      const grow = 1 - p;
      const rw = lerp(w + 10, 108, grow) * cylSc;
      const rh = lerp(14, 32, grow) * sc * cylSc;
      if (cylSc > 0.06 && rw > 6 && rh > 3) {
        const cyLift = sy0 - popOut * 10 * sc;
        g.save();
        const cyl = new Path2D();
        cyl.roundRect(x - rw * 0.5, cyLift - rh * 0.5, rw, rh, rh * 0.48);
        g.fillStyle = P.shade;
        g.fill(cyl);
        g.save();
        g.clip(cyl);
        g.fillStyle = P.fill;
        g.fillRect(x - rw * 0.5, cyLift - rh * 0.5, rw, rh * 0.46);
        const bandY = cyLift + (0.5 - ((grow * 3.8) % 1)) * rh * 0.85;
        g.strokeStyle = P.line;
        g.lineWidth = 1.4 * cylSc;
        g.beginPath();
        g.moveTo(x - rw * 0.26, bandY);
        g.lineTo(x + rw * 0.44, bandY);
        g.stroke();
        g.restore();
        g.strokeStyle = P.ink;
        g.lineWidth = 2.8 * cylSc;
        g.stroke(cyl);

        const capX = x - rw * 0.38;
        g.beginPath();
        g.ellipse(capX, cyLift, rh * 0.34, rh * 0.48, 0, 0, TAU);
        g.fillStyle = P.shade;
        g.fill();
        g.strokeStyle = P.ink;
        g.lineWidth = 2.4 * cylSc;
        g.stroke();
        g.beginPath();
        g.ellipse(capX, cyLift, rh * 0.2, rh * 0.28, 0, 0, TAU);
        g.fillStyle = P.ink;
        g.fill();
        g.beginPath();
        g.ellipse(capX, cyLift, rh * 0.08, rh * 0.11, 0, 0, TAU);
        g.fillStyle = P.fill;
        g.fill();

        if (grow > 0.14) {
          g.strokeStyle = P.ink;
          g.lineWidth = 2.0 * cylSc;
          g.lineCap = "round";
          g.beginPath();
          g.arc(x - rw * 0.5 - 5 * sc, cyLift, rh * 0.7, 2.55, 3.7);
          g.stroke();
          g.beginPath();
          g.arc(x + rw * 0.5 + 5 * sc, cyLift, rh * 0.66, -0.55, 0.55);
          g.stroke();
        }
        g.restore();
      }
    },
    layer,
  );
}

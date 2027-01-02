import { type CanvasRenderingContext2D, type Path } from "impasto";
import { Path2D } from "impasto/canvas";
import { add, type SakugaLayer } from "./clock.ts";
import { back, clamp, inn, lerp, out, rnd, TAU } from "./math.ts";
import { drawPoly3D, MESH_CUBE, MESH_FRUSTUM, MESH_PYRAMID, oblique } from "./mesh3d.ts";
import { P, tune } from "./theme.ts";

export interface LayerOption {
  layer?: SakugaLayer | null;
}

export function blob(
  g: CanvasRenderingContext2D,
  cs: readonly (readonly [number, number, number])[],
  lw = 1.5,
  { lx = -1, arcs = false, deep = 1 } = {},
): void {
  const u = new Path2D();
  for (const [x, y, r] of cs) {
    if (r > 0.3) {
      u.moveTo(x + r, y);
      u.arc(x, y, r, 0, TAU);
    }
  }
  g.save();
  g.lineWidth = lw * 2;
  g.strokeStyle = P.line;
  g.stroke(u);
  g.restore();

  g.save();
  g.clip(u);
  g.fillStyle = P.shade;
  g.fillRect(-1e4, -1e4, 2e4, 2e4);
  const r = cs[0] ? cs[0][2] : 8;
  g.save();
  g.translate(lx * r * 0.2 * deep, -r * 0.26 * deep);
  g.fillStyle = P.fill;
  g.fill(u);
  g.restore();
  if (arcs) {
    g.strokeStyle = P.line;
    g.lineWidth = lw * 0.75;
    g.beginPath();
    for (const [x, y, rr] of cs) {
      if (rr > 3) {
        g.moveTo(x + Math.cos(-2.7) * rr, y + Math.sin(-2.7) * rr);
        g.arc(x, y, rr, -2.7, -0.5);
      }
    }
    g.stroke();
  }
  g.restore();
}

export function shape(
  g: CanvasRenderingContext2D,
  path: Path,
  lw = 1.5,
  off = 3,
  fill: string = P.fill,
  stroke: string = P.line,
): void {
  g.save();
  g.lineWidth = lw * 2;
  g.strokeStyle = stroke;
  g.stroke(path);
  g.restore();

  g.save();
  g.clip(path);
  g.fillStyle = P.shade;
  g.fillRect(-1e4, -1e4, 2e4, 2e4);
  g.translate(-off * 0.7, -off);
  g.fillStyle = fill;
  g.fill(path);
  g.restore();
}

export interface PuffOptions extends LayerOption {
  n?: number;
  size?: number;
  vx?: number;
  vy?: number;
  life?: number;
  spread?: number;
}

export function puff(
  x: number,
  y: number,
  { n = 5, size = 13, vx = 0, vy = -18, life = 0.8, spread = 1, layer }: PuffOptions = {},
): void {
  const s = size * tune.fxScale;
  const lobes = Array.from({ length: n }, (_, i) => ({
    a: (i / n) * TAU + rnd(0.6),
    d: rnd(0.25, 0.9) * s * spread,
    r: rnd(0.55, 1) * s,
    ph: rnd(TAU),
    sp: rnd(0.6, 1.3),
  }));
  lobes.unshift({ a: 0, d: 0, r: s, ph: 0, sp: 1 });
  add(
    life,
    (g, k, t) => {
      const grow = back(clamp(t / 0.22));
      const die = 1 - inn(clamp((k - 0.55) / 0.45));
      const px = x + vx * out(k) * life;
      const py = y + vy * out(k) * life;
      blob(
        g,
        lobes.map((l) => [
          px + Math.cos(l.a + t * 0.9 * l.sp) * l.d * (0.5 + out(k) * 0.9),
          py + Math.sin(l.a + t * 0.9 * l.sp) * l.d * (0.5 + out(k) * 0.9) - out(k) * 5 * l.sp,
          l.r * grow * die * (1 + Math.sin(t * 9 + l.ph) * 0.05),
        ]),
        1.5,
        { lx: 0.5, arcs: s > 6.5, deep: 1.5 },
      );
    },
    layer,
  );
}

export interface BurstOptions extends LayerOption {
  r?: number;
  spikes?: number;
  life?: number;
}

export function burst(
  x: number,
  y: number,
  { r = 44, spikes = 13, life = 0.34, layer }: BurstOptions = {},
): void {
  const rad = r * tune.fxScale;
  const j = Array.from({ length: spikes * 2 }, (_, i) =>
    i % 2 ? rnd(0.34, 0.5) : rnd(0.75, 1.15),
  );
  const rot = rnd(TAU);
  const pins = Array.from({ length: 8 }, (_, i) => ({
    a: (i / 8) * TAU + rnd(0.5),
    l: rnd(1.25, 1.75),
    w: rnd(0.03, 0.055),
  }));
  const star = (R: number, turn: number, inner = 1): Path => {
    const p = new Path2D();
    j.forEach((m, i) => {
      const a = rot + turn + (i / j.length) * TAU;
      const rr = R * (i % 2 ? m * inner : m);
      if (i === 0) p.moveTo(x + Math.cos(a) * rr, y + Math.sin(a) * rr);
      else p.lineTo(x + Math.cos(a) * rr, y + Math.sin(a) * rr);
    });
    p.closePath();
    return p;
  };
  add(
    life,
    (g, k) => {
      const R = rad * out(clamp(k / 0.3));
      const hollowFactor = 1 + inn(clamp((k - 0.35) / 0.65)) * 1.3;
      const r0 = R * 0.6 * Math.min(1.9, hollowFactor);
      g.save();
      g.fillStyle = P.accent;
      g.beginPath();
      for (const n of pins) {
        const l = R * n.l;
        if (l <= r0) continue;
        g.moveTo(x + Math.cos(n.a - n.w) * r0, y + Math.sin(n.a - n.w) * r0);
        g.lineTo(x + Math.cos(n.a) * l, y + Math.sin(n.a) * l);
        g.lineTo(x + Math.cos(n.a + n.w) * r0, y + Math.sin(n.a + n.w) * r0);
      }
      g.fill();
      g.restore();

      const big = star(R * 1.16, 0.19, hollowFactor);
      g.save();
      g.fillStyle = P.shade;
      g.fill(big);
      g.strokeStyle = P.line;
      g.lineWidth = 1.2;
      g.stroke(big);
      g.restore();

      shape(g, star(R * 0.84, 0, hollowFactor), 1.4, 3);
    },
    layer,
  );
}

export interface ShardsOptions extends LayerOption {
  n?: number;
  speed?: number;
  size?: number;
  life?: number;
  dir?: number;
  arc?: number;
  grav?: number;
}

export function shards(
  x: number,
  y: number,
  {
    n = 7,
    speed = 190,
    size = 5,
    life = 0.75,
    dir = -Math.PI / 2,
    arc = Math.PI,
    grav = 420,
    layer,
  }: ShardsOptions = {},
): void {
  const baseSize = size * tune.fxScale;
  for (let i = 0; i < n; i++) {
    const a = dir + rnd(-arc, arc) / 2;
    const v = speed * rnd(0.5, 1.15);
    const s = baseSize * rnd(0.85, 1.38);
    const pick = Math.random();
    const mesh =
      pick < 0.45 ? MESH_PYRAMID : pick < 0.8 ? MESH_FRUSTUM : MESH_CUBE;
    const rx0 = oblique();
    const ry0 = oblique();
    const rz0 = rnd(TAU);
    const wrx = rnd(-6.2, 6.2);
    const wry = rnd(-6.2, 6.2);
    const wrz = rnd(-5.0, 5.0);
    const stretch: readonly [number, number, number] =
      mesh === MESH_PYRAMID ? [1.05, 1.15, 0.92] : [1.08, 0.88, 0.92];
    add(
      life * rnd(0.72, 1.04),
      (g, k, t) => {
        const qt = tune.onTwos ? Math.floor(t * 16) / 16 : t;
        const px = x + Math.cos(a) * v * t;
        const py = y + Math.sin(a) * v * t + grav * t * t;
        const sc = s * back(clamp(t / 0.1)) * (1 - inn(clamp((k - 0.58) / 0.42)));
        if (sc < 1.2) return;
        drawPoly3D(
          g,
          px,
          py,
          mesh,
          [sc * stretch[0], sc * stretch[1], sc * stretch[2]],
          [rx0 + wrx * qt, ry0 + wry * qt, rz0 + wrz * qt],
          Math.max(1.1, Math.min(1.85, sc * 0.21)),
        );
      },
      layer,
    );
  }
}

export interface RingOptions extends LayerOption {
  rx?: number;
  ry?: number;
  rot?: number;
  life?: number;
  w?: number;
  col?: string;
  stroke?: string;
}

export function ring(
  x: number,
  y: number,
  { rx = 40, ry = 12, rot = 0, life = 0.5, w = 5, col, stroke, layer }: RingOptions = {},
): void {
  const sRx = rx * tune.fxScale;
  const sRy = ry * tune.fxScale;
  const sW = w * tune.fxScale;
  add(
    life,
    (g, k) => {
      const s = out(k);
      const lw = sW * (1 - inn(clamp((k - 0.25) / 0.75)));
      if (lw < 0.3) return;
      g.beginPath();
      g.ellipse(x, y, sRx * (0.28 + s), sRy * (0.28 + s), rot, 0, TAU);
      g.strokeStyle = stroke ?? P.ink;
      g.lineWidth = lw + 3.2;
      g.stroke();
      g.strokeStyle = col ?? P.fill;
      g.lineWidth = lw;
      g.stroke();
    },
    layer,
  );
}

export interface SplashOptions extends LayerOption {
  w?: number;
  h?: number;
  life?: number;
}

export function splash(
  x: number,
  y: number,
  { w = 34, h = 26, life = 0.7, layer }: SplashOptions = {},
): void {
  const sw = w * tune.fxScale;
  const sh = h * tune.fxScale;
  const n = 7;
  const ts = Array.from({ length: n }, (_, i) => ({
    u: i / (n - 1) - 0.5,
    h: sh * rnd(0.55, 1.1) * (1 - Math.abs(i / (n - 1) - 0.5) * 0.7),
    lean: rnd(-0.4, 0.4),
    d: rnd(0, 0.14),
  }));
  add(
    life,
    (g, k) => {
      const p = new Path2D();
      const tips: [number, number, number][] = [];
      p.moveTo(x - sw * 0.62, y);
      for (const s of ts) {
        const kk = clamp((k - s.d) / 0.8);
        const up = Math.sin(kk * Math.PI) * s.h * (1 - kk * 0.25);
        const bx = x + s.u * sw;
        const half = (sw / n) * 0.62;
        const tx = bx + (s.u * 1.6 + s.lean) * up * 0.5;
        tips.push([tx, y - up, up]);
        p.quadraticCurveTo(bx - half, y - up * 0.25, tx, y - up);
        p.quadraticCurveTo(bx + half * 0.5, y - up * 0.3, bx + half, y);
      }
      p.lineTo(x + sw * 0.62, y);
      p.closePath();
      g.save();
      g.lineWidth = 2.8;
      g.strokeStyle = P.line;
      g.stroke(p);
      g.restore();
      g.fillStyle = P.shade;
      g.fill(p);
      g.save();
      g.clip(p);
      g.fillStyle = P.fill;
      for (const [tx, ty, up] of tips) {
        if (up > 4) {
          g.beginPath();
          g.ellipse(tx, ty + up * 0.2, up * 0.2 + 1.4, up * 0.34, 0, 0, TAU);
          g.fill();
        }
      }
      g.restore();
    },
    layer,
  );
  for (let i = 0; i < 7; i++) {
    const a = -Math.PI / 2 + rnd(-1.1, 1.1);
    const v = rnd(100, 210);
    const r0 = rnd(2, 4) * tune.fxScale;
    add(
      life * rnd(0.8, 1.15),
      (g, k, t) => {
        const px = x + Math.cos(a) * v * t;
        const py = y - 6 + Math.sin(a) * v * t + 520 * t * t;
        const r = r0 * (1 - inn(clamp((k - 0.6) / 0.4)));
        if (r <= 0.5) return;
        const ang = Math.atan2(Math.sin(a) * v + 1040 * t, Math.cos(a) * v);
        const d = new Path2D();
        g.translate(px, py);
        g.rotate(ang);
        d.moveTo(-r * 2.6, 0);
        d.quadraticCurveTo(-r * 0.6, -r * 1.05, r * 0.5, -r * 0.9);
        d.arc(r * 0.4, 0, r * 0.95, -1.4, 1.4);
        d.quadraticCurveTo(-r * 0.6, r * 1.05, -r * 2.6, 0);
        shape(g, d, 1, r * 0.5);
      },
      layer,
    );
  }
}

export interface SlashOptions extends LayerOption {
  len?: number;
  ang?: number;
  life?: number;
  thick?: number;
  col?: string;
  flip?: number;
}

export function slash(
  x: number,
  y: number,
  { len = 110, ang = -0.5, life = 0.42, thick = 15, col, flip = 1, layer }: SlashOptions = {},
): void {
  const sLen = len * tune.fxScale;
  const sThick = thick * tune.fxScale;
  const R = sLen * 0.9;
  const cx = x - Math.cos(ang - (Math.PI / 2) * flip) * R * 0.86;
  const cy = y - Math.sin(ang - (Math.PI / 2) * flip) * R * 0.86;
  const a0 = ang - (Math.PI / 2) * flip - 0.66 * flip;
  const sweep = 1.32 * flip;
  const c = col ?? P.accent;
  add(
    life,
    (g, k) => {
      const head = out(clamp(k / 0.42));
      const tail = inn(clamp((k - 0.22) / 0.78));
      if (head - tail < 0.01) return;
      const cres = (T: number): Path => {
        const p = new Path2D();
        const N = 28;
        for (let i = 0; i <= N; i++) {
          const u = lerp(tail, head, i / N);
          const a = a0 + sweep * u;
          if (i === 0) p.moveTo(cx + Math.cos(a) * R, cy + Math.sin(a) * R);
          else p.lineTo(cx + Math.cos(a) * R, cy + Math.sin(a) * R);
        }
        for (let i = N; i >= 0; i--) {
          const q = i / N;
          const u = lerp(tail, head, q);
          const a = a0 + sweep * u;
          const rr = R - T * Math.sin(q * Math.PI) ** 0.7;
          p.lineTo(cx + Math.cos(a) * rr, cy + Math.sin(a) * rr);
        }
        p.closePath();
        return p;
      };
      g.save();
      g.fillStyle = c;
      g.fill(cres(sThick));
      g.restore();
      g.fillStyle = P.fill;
      g.fill(cres(sThick * 0.44));
      g.strokeStyle = P.ink;
      g.lineWidth = 1.8;
      g.stroke(cres(sThick));
    },
    layer,
  );
}

export interface LinesOptions extends LayerOption {
  n?: number;
  dir?: number;
  len?: number;
  spread?: number;
  life?: number;
  col?: string;
}

export function lines(
  x: number,
  y: number,
  { n = 7, dir = Math.PI, len = 46, spread = 26, life = 0.3, col, layer }: LinesOptions = {},
): void {
  const sLen = len * tune.fxScale;
  for (let i = 0; i < n; i++) {
    const o = rnd(-spread, spread);
    const l = sLen * rnd(0.5, 1.3);
    const d = rnd(0, 0.25);
    const w = rnd(1.1, 2.6);
    add(
      life,
      (g, k) => {
        const kk = clamp((k - d) / (1 - d));
        const a = out(kk);
        const b = inn(kk);
        const px = x - Math.sin(dir) * o;
        const py = y + Math.cos(dir) * o;
        const lw = w * (1 - b);
        if (kk <= 0 || lw <= 0.2) return;
        g.strokeStyle = col ?? P.ink;
        g.lineWidth = lw;
        g.beginPath();
        g.moveTo(px + Math.cos(dir) * l * b * 1.4, py + Math.sin(dir) * l * b * 1.4);
        g.lineTo(
          px + Math.cos(dir) * l * (0.2 + a * 1.2),
          py + Math.sin(dir) * l * (0.2 + a * 1.2),
        );
        g.stroke();
      },
      layer,
    );
  }
}

export interface TicksOptions extends LayerOption {
  n?: number;
  r?: number;
  len?: number;
  dir?: number;
  life?: number;
  fan?: number;
  col?: string;
}

export function ticks(
  x: number,
  y: number,
  { n = 3, r = 16, len = 9, dir = -0.9, life = 0.4, fan = 0.42, col, layer }: TicksOptions = {},
): void {
  const sLen = len * tune.fxScale;
  add(
    life,
    (g, k) => {
      const a = out(clamp(k / 0.5));
      const b = inn(clamp((k - 0.4) / 0.6));
      g.save();
      g.fillStyle = col ?? P.accent;
      g.beginPath();
      for (let i = 0; i < n; i++) {
        const an = dir + (i - (n - 1) / 2) * fan;
        const r0 = r + sLen * b * 1.25;
        const r1 = r + sLen * a * 1.25;
        const hw = 0.07 + 2.2 / (r1 + 8);
        if (r1 - r0 < 0.6) continue;
        g.moveTo(x + Math.cos(an) * r0, y + Math.sin(an) * r0);
        g.lineTo(x + Math.cos(an - hw) * r1, y + Math.sin(an - hw) * r1);
        g.lineTo(x + Math.cos(an + hw) * r1, y + Math.sin(an + hw) * r1);
        g.closePath();
      }
      g.fill();
      g.restore();
    },
    layer,
  );
}

export interface DonutOptions extends LayerOption {
  r?: number;
  vx?: number;
  vy?: number;
  life?: number;
  tilt?: number;
}

export function donut(
  x: number,
  y: number,
  { r = 20, vx = 30, vy = -50, life = 1, tilt = -0.25, layer }: DonutOptions = {},
): void {
  const sR = r * tune.fxScale;
  const ph = rnd(TAU);
  add(
    life,
    (g, k, t) => {
      const s = back(clamp(t / 0.22)) * (1 - inn(clamp((k - 0.6) / 0.4)));
      if (s < 0.03) return;
      const px = x + vx * out(k) * life;
      const py = y + vy * out(k) * life;
      const hole = 0.42 + 0.22 * k;
      const p = new Path2D();
      for (const [m, bump] of [
        [1, 0.09],
        [hole, 0.05],
      ] as const) {
        for (let i = 0; i <= 48; i++) {
          const a = (i / 48) * TAU;
          const rr = sR * s * m * (1 + bump * Math.sin(a * 9 + ph + t * 2));
          const ex = Math.cos(a) * rr;
          const ey = Math.sin(a) * rr * 0.52;
          const tx = px + ex * Math.cos(tilt) - ey * Math.sin(tilt);
          const ty = py + ex * Math.sin(tilt) + ey * Math.cos(tilt);
          if (i === 0) p.moveTo(tx, ty);
          else p.lineTo(tx, ty);
        }
      }
      g.save();
      g.lineWidth = 3;
      g.strokeStyle = P.line;
      g.stroke(p);
      g.restore();

      g.save();
      g.clip(p, "evenodd");
      g.fillStyle = P.shade;
      g.fillRect(-1e4, -1e4, 2e4, 2e4);
      g.translate(sR * 0.06, -sR * 0.2);
      g.fillStyle = P.fill;
      g.fill(p, "evenodd");
      g.restore();
    },
    layer,
  );
}

export interface WobOptions extends LayerOption {
  dir?: number;
  r?: number;
  life?: number;
}

export function wob(
  x: number,
  y: number,
  { dir = 1, r = 16, life = 0.45, layer }: WobOptions = {},
): void {
  add(
    life,
    (g, k) => {
      const lw = 2.2 * (1 - k);
      if (lw < 0.2) return;
      g.strokeStyle = P.ink;
      g.lineWidth = lw;
      g.beginPath();
      for (const d of [0, 7]) {
        const rr = r + d + out(k) * 8;
        const c = dir > 0 ? 0 : Math.PI;
        g.moveTo(
          x - dir * r + Math.cos(c - 0.45) * rr,
          y + Math.sin(c - 0.45) * rr,
        );
        g.arc(x - dir * r, y, rr, c - 0.45, c + 0.45);
      }
      g.stroke();
    },
    layer,
  );
}

export interface KiraOptions extends LayerOption {
  r?: number;
  life?: number;
  col?: string;
  edge?: string;
}

export function kira(
  x: number,
  y: number,
  { r = 9, life = 0.6, col, edge, layer }: KiraOptions = {},
): void {
  const sR = r * tune.fxScale;
  add(
    life,
    (g, k, t) => {
      const s = sR * Math.sin(k * Math.PI) ** 0.6;
      if (s < 0.4) return;
      const q = s * 0.16;
      const p = new Path2D();
      g.translate(x, y);
      g.rotate(Math.sin(t * 3) * 0.18);
      p.moveTo(0, -s);
      p.quadraticCurveTo(q, -q, s * 0.72, 0);
      p.quadraticCurveTo(q, q, 0, s);
      p.quadraticCurveTo(-q, q, -s * 0.72, 0);
      p.quadraticCurveTo(-q, -q, 0, -s);
      g.save();
      g.fillStyle = col ?? P.accent;
      g.fill(p);
      g.restore();
      g.strokeStyle = edge ?? P.accent;
      g.lineWidth = 1.6;
      g.stroke(p);
    },
    layer,
  );
}

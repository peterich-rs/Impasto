import { type Path } from "impasto";
import { Path2D } from "impasto/canvas";
import { add, type SakugaLayer } from "./clock.ts";
import { shape, type LayerOption } from "./fx-v1.ts";
import { back, clamp, inn, lerp, out, rnd, TAU } from "./math.ts";
import { P, tune } from "./theme.ts";

export interface WindRibbonOptions extends LayerOption {
  len?: number;
  ang?: number;
  curl?: number;
  thick?: number;
  life?: number;
}

export function windRibbon(
  x: number,
  y: number,
  { len = 135, ang = 0, curl = 1, thick = 11, life = 0.48, layer }: WindRibbonOptions = {},
): void {
  const sLen = len * tune.fxScale;
  const sThick = thick * tune.fxScale;
  add(
    life,
    (g, k) => {
      const head = out(clamp(k / 0.46));
      const tail = inn(clamp((k - 0.18) / 0.82));
      if (head - tail < 0.02) return;
      const N = 26;
      const pts: [number, number, number][] = [];
      for (let i = 0; i <= N; i++) {
        const u = lerp(tail, head, i / N);
        const px = (u - 0.45) * sLen;
        const wave =
          Math.sin(u * Math.PI * 1.45) * 20 * curl +
          (u > 0.72 ? -Math.pow((u - 0.72) / 0.28, 2) * 26 * curl : 0);
        pts.push([px, wave, Math.sin((i / N) * Math.PI) ** 0.65 * sThick * (1 - tail * 0.4)]);
      }
      const build = (scale: number, dyOff = 0): Path => {
        const top: [number, number][] = [];
        const bot: [number, number][] = [];
        for (let i = 0; i < pts.length; i++) {
          const p = pts[i];
          const prev = pts[Math.max(0, i - 1)];
          const next = pts[Math.min(pts.length - 1, i + 1)];
          const dx = next[0] - prev[0];
          const dy = next[1] - prev[1];
          const l = Math.hypot(dx, dy) || 1;
          const nx = -dy / l;
          const ny = dx / l;
          const hw = p[2] * scale;
          top.push([p[0] + nx * hw, p[1] + ny * hw + dyOff]);
          bot.push([p[0] - nx * hw, p[1] - ny * hw + dyOff]);
        }
        const path = new Path2D();
        path.moveTo(top[0][0], top[0][1]);
        for (let i = 1; i < top.length; i++) path.lineTo(top[i][0], top[i][1]);
        for (let i = bot.length - 1; i >= 0; i--) path.lineTo(bot[i][0], bot[i][1]);
        path.closePath();
        return path;
      };
      g.translate(x, y);
      g.rotate(ang);
      const outer = build(1);
      const inner = build(0.45, -sThick * 0.22);
      g.fillStyle = P.shade;
      g.fill(outer);
      g.fillStyle = P.fill;
      g.fill(inner);
      g.strokeStyle = P.ink;
      g.lineWidth = 2;
      g.stroke(outer);
    },
    layer,
  );
}

export interface SmearTrailOptions extends LayerOption {
  dir?: number;
  tail?: number;
  travel?: number;
  life?: number;
  vertical?: boolean;
}

export function smearTrail(
  x: number,
  y: number,
  w: number,
  h: number,
  { dir = 1, tail = 130, travel = 110, life = 0.34, vertical = false, layer }: SmearTrailOptions = {},
): void {
  const sTail = tail * tune.fxScale;
  const sTravel = travel * tune.fxScale;
  const streaks = [
    { u: -0.44, len: 1.05, th: 5.5, off: 0.05, fill: true },
    { u: -0.32, len: 0.72, th: 3.2, off: 0.14, fill: false },
    { u: -0.2, len: 1.18, th: 7.5, off: 0.0, fill: true },
    { u: -0.06, len: 0.85, th: 4.5, off: 0.12, fill: true },
    { u: 0.08, len: 0.62, th: 2.8, off: 0.2, fill: false },
    { u: 0.22, len: 1.12, th: 7.0, off: 0.02, fill: true },
    { u: 0.34, len: 0.78, th: 3.6, off: 0.1, fill: false },
    { u: 0.44, len: 0.96, th: 5.0, off: 0.06, fill: true },
  ].map((s) => ({ ...s, len: s.len * rnd(0.86, 1.14), th: s.th * tune.fxScale }));

  add(
    life,
    (g, k) => {
      const head = out(clamp(k / 0.34));
      const tailK = inn(clamp((k - 0.18) / 0.82));
      const span = head - tailK;
      if (span < 0.02) return;
      const shift = dir * sTravel * out(clamp(k / 0.65));
      for (const s of streaks) {
        const L = sTail * s.len * span;
        if (L < 4) continue;
        const th = s.th * (1 - tailK * 0.85) * out(clamp(k / 0.16));
        if (th < 0.35) continue;
        if (!vertical) {
          const sy = y + s.u * h * 0.88;
          const xLead = x + shift + dir * (w * 0.12 - s.off * w * 0.25);
          const xTip = xLead - dir * L;
          const xMid = lerp(xLead, xTip, 0.35);
          if (s.fill) {
            const p = new Path2D();
            p.moveTo(xLead + dir * th * 1.4, sy);
            p.quadraticCurveTo(xMid, sy - th, xTip, sy - th * 0.08);
            p.quadraticCurveTo(xMid, sy + th * 0.95, xLead + dir * th * 1.4, sy);
            p.closePath();
            g.save();
            g.fillStyle = P.shade;
            g.fill(p);
            g.save();
            g.clip(p);
            g.translate(0, -th * 0.38);
            g.fillStyle = P.fill;
            g.fill(p);
            g.restore();
            g.strokeStyle = P.ink;
            g.lineWidth = Math.max(1.1, 1.8 * (1 - tailK * 0.6));
            g.stroke(p);
            g.restore();
          } else {
            const p = new Path2D();
            p.moveTo(xLead, sy);
            p.quadraticCurveTo(xMid, sy - th * 0.55, xTip, sy);
            p.quadraticCurveTo(xMid, sy + th * 0.55, xLead, sy);
            p.closePath();
            g.fillStyle = P.ink;
            g.fill(p);
          }
        } else {
          const sx = x + s.u * w * 0.88;
          const yLead = y + shift + dir * (h * 0.12 - s.off * h * 0.25);
          const yTip = yLead - dir * L;
          const yMid = lerp(yLead, yTip, 0.35);
          if (s.fill) {
            const p = new Path2D();
            p.moveTo(sx, yLead + dir * th * 1.4);
            p.quadraticCurveTo(sx - th, yMid, sx - th * 0.08, yTip);
            p.quadraticCurveTo(sx + th * 0.95, yMid, sx, yLead + dir * th * 1.4);
            p.closePath();
            g.save();
            g.fillStyle = P.shade;
            g.fill(p);
            g.save();
            g.clip(p);
            g.translate(-th * 0.38, 0);
            g.fillStyle = P.fill;
            g.fill(p);
            g.restore();
            g.strokeStyle = P.ink;
            g.lineWidth = Math.max(1.1, 1.8 * (1 - tailK * 0.6));
            g.stroke(p);
            g.restore();
          } else {
            const p = new Path2D();
            p.moveTo(sx, yLead);
            p.quadraticCurveTo(sx - th * 0.55, yMid, sx, yTip);
            p.quadraticCurveTo(sx + th * 0.55, yMid, sx, yLead);
            p.closePath();
            g.fillStyle = P.ink;
            g.fill(p);
          }
        }
      }
    },
    layer,
  );
}

export interface CapeVortexOptions extends LayerOption {
  dir?: number;
  scale?: number;
  life?: number;
}

export function capeVortex(
  x: number,
  y: number,
  { dir = 1, scale = 1, life = 0.3, layer }: CapeVortexOptions = {},
): void {
  const sc = scale * tune.fxScale;
  const lobes = [
    { ox: 0.0, oy: 0.0, r: 0.96 },
    { ox: 0.56, oy: -0.34, r: 0.76 },
    { ox: 0.62, oy: 0.34, r: 0.66 },
    { ox: -0.48, oy: 0.22, r: 0.68 },
    { ox: -0.34, oy: -0.44, r: 0.58 },
  ];
  add(
    life,
    (g, k, t) => {
      const enter = out(clamp(k / 0.22));
      const exit = inn(clamp((k - 0.54) / 0.46));
      const s = back(clamp(t / 0.06)) * (1 - exit);
      if (s < 0.08) return;
      const cx0 = x + dir * (46 + 26 * enter) * sc;
      const cy0 = y + (40 + 20 * enter) * sc;

      const stemS = (1 - exit * 0.9) * out(clamp(k / 0.18));
      if (stemS > 0.1) {
        const sx0 = x - dir * 18 * sc;
        const sy0 = y - 10 * sc;
        const sx1 = cx0 - dir * 8 * sc;
        const sy1 = cy0 - 6 * sc;
        const mx = lerp(sx0, sx1, 0.48) - dir * 4 * sc;
        const my = lerp(sy0, sy1, 0.52) + 8 * sc;
        const sp = new Path2D();
        sp.moveTo(sx0, sy0);
        sp.quadraticCurveTo(mx - dir * 5 * sc, my - 7 * sc, sx1 + dir * 5 * sc, sy1 - 9 * sc);
        sp.lineTo(sx1 - dir * 9 * sc, sy1 + 9 * sc);
        sp.quadraticCurveTo(mx + dir * 9 * sc, my + 7 * sc, sx0 - dir * 2 * sc, sy0 + 4 * sc);
        sp.closePath();
        shape(g, sp, 1.4, 2.8, P.fill, P.ink);
      }

      const head = out(clamp(k / 0.26));
      const tail = inn(clamp((k - 0.34) / 0.66));
      if (head - tail > 0.04) {
        const N = 26;
        const outer: [number, number, number][] = [];
        for (let i = 0; i <= N; i++) {
          const f = i / N;
          const u = lerp(tail, head, f);
          let px: number;
          let py: number;
          if (u < 0.46) {
            const q = u / 0.46;
            px = x + dir * (-8 + 56 * q) * sc;
            py = y + (-8 + 20 * Math.pow(q, 1.05)) * sc;
          } else {
            const q = (u - 0.46) / 0.54;
            const a = Math.PI * 0.5 - q * Math.PI * 1.62;
            const rad = lerp(26, 8, q) * sc;
            const scx = x + dir * 50 * sc;
            const scy = y - 14 * sc;
            px = scx + dir * Math.cos(a) * rad;
            py = scy + Math.sin(a) * rad;
          }
          const env = Math.pow(f, 0.65) * Math.pow(1 - f, 0.6) * 3.1 * (1 - exit * 0.85);
          outer.push([px, py, 13.0 * sc * env]);
        }
        const top: [number, number][] = [];
        const bot: [number, number][] = [];
        for (let i = 0; i < outer.length; i++) {
          const p = outer[i];
          const prev = outer[Math.max(0, i - 1)];
          const next = outer[Math.min(outer.length - 1, i + 1)];
          const dx = next[0] - prev[0];
          const dy = next[1] - prev[1];
          const l = Math.hypot(dx, dy) || 1;
          const nx = -dy / l;
          const ny = dx / l;
          const hw = p[2];
          top.push([p[0] + nx * hw, p[1] + ny * hw]);
          bot.push([p[0] - nx * hw, p[1] - ny * hw]);
        }
        const sp = new Path2D();
        sp.moveTo(top[0][0], top[0][1]);
        for (let i = 1; i < top.length; i++) sp.lineTo(top[i][0], top[i][1]);
        for (let i = bot.length - 1; i >= 0; i--) sp.lineTo(bot[i][0], bot[i][1]);
        sp.closePath();
        shape(g, sp, 1.5, 3.2, P.fill, P.ink);
      }

      const baseR = 26 * sc * (0.54 + 0.54 * enter) * (1 - exit * 0.85);
      const cu = new Path2D();
      const pts: [number, number, number][] = [];
      for (const lb of lobes) {
        const lx = cx0 + dir * lb.ox * baseR * 0.78;
        const ly = cy0 + lb.oy * baseR * 0.78;
        const rr = baseR * lb.r * (1 + 0.05 * Math.sin(t * 8 + lb.ox * 4));
        pts.push([lx, ly, rr]);
        cu.moveTo(lx + rr, ly);
        cu.arc(lx, ly, rr, 0, TAU);
      }
      g.save();
      g.lineWidth = 4.2 * Math.min(1, s + 0.2);
      g.strokeStyle = P.ink;
      g.stroke(cu);
      g.restore();

      g.save();
      g.clip(cu);
      g.fillStyle = P.shade;
      g.fillRect(-1e4, -1e4, 2e4, 2e4);
      g.save();
      g.translate(-dir * baseR * 0.18, -baseR * 0.3);
      g.fillStyle = P.fill;
      g.fill(cu);
      g.restore();
      g.strokeStyle = P.line;
      g.lineWidth = 1.3;
      g.beginPath();
      for (let i = 0; i < 4; i++) {
        const [lx, ly, rr] = pts[i];
        if (rr > 5) {
          g.moveTo(lx + Math.cos(-2.4) * rr * 0.75, ly + Math.sin(-2.4) * rr * 0.75);
          g.arc(lx, ly, rr * 0.75, -2.4, -0.45);
        }
      }
      g.stroke();
      g.restore();
    },
    layer,
  );
}

export interface WindSpearOptions extends LayerOption {
  dir?: number;
  len?: number;
  thick?: number;
  life?: number;
}

export function windSpear(
  x: number,
  y: number,
  { dir = 1, len = 112, thick = 7.5, life = 0.28, layer }: WindSpearOptions = {},
): void {
  const sLen = len * tune.fxScale;
  const sThick = thick * tune.fxScale;
  add(
    life,
    (g, k) => {
      const head = out(clamp(k / 0.34));
      const tail = inn(clamp((k - 0.16) / 0.84));
      if (head - tail < 0.03) return;
      const x0 = x + dir * sLen * tail * 0.65;
      const x1 = x + dir * sLen * (0.28 + 0.82 * head);
      const xm = lerp(x0, x1, 0.38);
      const th = sThick * (1 - tail * 0.85);
      const p = new Path2D();
      p.moveTo(x0, y);
      p.quadraticCurveTo(xm, y - th, x1, y);
      p.quadraticCurveTo(xm, y + th * 0.85, x0, y);
      p.closePath();
      shape(g, p, 1.25, 2.2, P.fill, P.ink);

      const ly = y + 9 * tune.fxScale;
      const l0 = x0 + dir * 10;
      const l1 = x1 - dir * 12;
      if (Math.abs(l1 - l0) > 8) {
        g.beginPath();
        g.moveTo(l0, ly);
        g.lineTo(lerp(l0, l1, 0.5), ly - 1.4 * (1 - tail));
        g.lineTo(l1, ly);
        g.lineTo(lerp(l0, l1, 0.5), ly + 1.4 * (1 - tail));
        g.closePath();
        g.fillStyle = P.ink;
        g.fill();
      }
    },
    layer,
  );
}

export interface BrakeDustOptions extends LayerOption {
  dir?: number;
  scale?: number;
  life?: number;
}

export function brakeDust(
  x: number,
  y: number,
  { dir = 1, scale = 1, life = 0.52, layer }: BrakeDustOptions = {},
): void {
  const sc = scale * tune.fxScale;
  const backDir = -dir;
  const lobes = [
    { ox: 0.0, oy: 0.0, r: 0.95 },
    { ox: 0.68, oy: 0.16, r: 0.78 },
    { ox: 1.22, oy: 0.24, r: 0.56 },
    { ox: 0.42, oy: -0.52, r: 0.72 },
    { ox: 0.94, oy: -0.34, r: 0.58 },
    { ox: -0.45, oy: 0.2, r: 0.62 },
  ];
  add(
    life,
    (g, k, t) => {
      const enter = out(clamp(k / 0.18));
      const exit = inn(clamp((k - 0.54) / 0.46));
      const s = back(clamp(t / 0.05)) * (1 - exit);
      if (s < 0.08) return;
      const baseR = 21 * sc * (0.62 + 0.46 * enter) * (1 - exit * 0.85);
      const bx = x + backDir * (18 + 18 * enter) * sc;
      const by = y + 3 * sc;
      const u = new Path2D();
      for (const lb of lobes) {
        const cx = bx + backDir * lb.ox * baseR * 0.92;
        const cy = by + lb.oy * baseR * 0.82 - enter * 4 * sc;
        const rr = baseR * lb.r * (1 + 0.05 * Math.sin(t * 8 + lb.ox * 5));
        u.moveTo(cx + rr, cy);
        u.arc(cx, cy, rr, 0, TAU);
      }
      g.save();
      g.lineWidth = 3.8 * Math.min(1, s + 0.2);
      g.strokeStyle = P.ink;
      g.stroke(u);
      g.restore();

      g.save();
      g.clip(u);
      g.fillStyle = P.shade;
      g.fillRect(-1e4, -1e4, 2e4, 2e4);
      g.save();
      g.translate(dir * baseR * 0.18, -baseR * 0.36);
      g.fillStyle = P.fill;
      g.fill(u);
      g.restore();
      const sx = bx + backDir * baseR * 0.98;
      const sy = by + baseR * 0.04;
      g.strokeStyle = P.ink;
      g.lineWidth = 1.85;
      g.beginPath();
      for (let i = 0; i <= 18; i++) {
        const a = (i / 18) * Math.PI * 2.15;
        const rr = baseR * (0.38 - 0.3 * (i / 18));
        const px = sx + backDir * Math.cos(a) * rr;
        const py = sy + Math.sin(a) * rr;
        if (i === 0) g.moveTo(px, py);
        else g.lineTo(px, py);
      }
      g.stroke();
      g.restore();

      for (const dy of [-2, 4]) {
        const lx0 = x + dir * 10 * sc;
        const lx1 = x + backDir * (44 + 28 * enter) * sc;
        g.strokeStyle = P.ink;
        g.lineWidth = 2.1 * (1 - exit * 0.85);
        g.beginPath();
        g.moveTo(lx0, y + (11 + dy) * sc);
        g.lineTo(lx1, y + (11 + dy) * sc);
        g.stroke();
      }
    },
    layer,
  );
}

export interface ZipTailOptions extends LayerOption {
  height?: number;
  width?: number;
  life?: number;
}

export function zipTail(
  x: number,
  y: number,
  { height = 175, width = 34, life = 0.38, layer }: ZipTailOptions = {},
): void {
  const sH = height * tune.fxScale;
  const sW = width * tune.fxScale;
  const ringLobes = Array.from({ length: 9 }, (_, i) => {
    const a = (i / 9) * TAU;
    return { ox: Math.cos(a) * 52, oy: Math.sin(a) * 16, r: rnd(15, 22) };
  });
  add(
    life,
    (g, k, t) => {
      const zip = out(clamp(k / 0.34));
      const exit = inn(clamp((k - 0.34) / 0.66));
      const s = back(clamp(t / 0.08)) * (1 - exit);
      if (s < 0.06) return;

      const cu = new Path2D();
      for (const lb of ringLobes) {
        const cx = x + lb.ox * (0.58 + 0.56 * zip) * tune.fxScale;
        const cy = y + 48 * tune.fxScale + lb.oy * (0.58 + 0.56 * zip) * tune.fxScale;
        const rr = lb.r * tune.fxScale * s;
        if (rr > 1.5) {
          cu.moveTo(cx + rr, cy);
          cu.arc(cx, cy, rr, 0, TAU);
        }
      }
      g.save();
      g.lineWidth = 3.8 * Math.min(1, s + 0.2);
      g.strokeStyle = P.ink;
      g.stroke(cu);
      g.restore();

      g.save();
      g.clip(cu);
      g.fillStyle = P.shade;
      g.fillRect(-1e4, -1e4, 2e4, 2e4);
      g.save();
      g.translate(-4, -8);
      g.fillStyle = P.fill;
      g.fill(cu);
      g.restore();
      g.restore();

      const yBot = y + 46 * tune.fxScale;
      const yTop = yBot - sH * (0.35 + 0.85 * zip);
      const wTop = sW * (1 - exit * 0.92);
      if (wTop > 1.5) {
        const p = new Path2D();
        p.moveTo(x - wTop * 0.68, yTop);
        p.quadraticCurveTo(x - wTop * 0.22, lerp(yTop, yBot, 0.52), x, yBot);
        p.quadraticCurveTo(x + wTop * 0.22, lerp(yTop, yBot, 0.52), x + wTop * 0.68, yTop);
        p.closePath();
        shape(g, p, 1.4, 3.2, P.fill, P.ink);
      }

      for (const side of [-1, 1] as const) {
        const tx = x + side * 68 * tune.fxScale;
        g.strokeStyle = P.ink;
        g.lineWidth = 2.0 * (1 - exit);
        g.beginPath();
        g.moveTo(tx, y + 32 * tune.fxScale);
        g.lineTo(tx + side * 6, y + 12 * tune.fxScale);
        g.moveTo(tx + side * 12, y + 40 * tune.fxScale);
        g.lineTo(tx + side * 18, y + 26 * tune.fxScale);
        g.stroke();
      }
    },
    layer,
  );
}

export interface DialogZipDismissOptions extends LayerOption {
  bladeW?: number;
  bladeH?: number;
  tailH?: number;
  life?: number;
}

export function dialogZipDismiss(
  x: number,
  y: number,
  { bladeW = 54, bladeH = 128, tailH = 148, life = 0.4, layer }: DialogZipDismissOptions = {},
): void {
  const sc = tune.fxScale;
  const ringLobes = [
    { a: -0.05, rx: 1.0, ry: 0.96, r: 24 },
    { a: 0.48, rx: 1.04, ry: 1.02, r: 22 },
    { a: 1.05, rx: 0.98, ry: 1.08, r: 25 },
    { a: 1.62, rx: 0.96, ry: 1.12, r: 26 },
    { a: 2.2, rx: 1.02, ry: 1.04, r: 23 },
    { a: 2.76, rx: 1.05, ry: 0.96, r: 24 },
    { a: 3.32, rx: 1.02, ry: 0.94, r: 22 },
    { a: 3.96, rx: 0.96, ry: 0.92, r: 20 },
    { a: 4.68, rx: 0.92, ry: 0.9, r: 19 },
    { a: 5.38, rx: 0.98, ry: 0.92, r: 21 },
  ];
  add(
    life,
    (g, k, t) => {
      const zip = out(clamp(k / 0.34));
      const exit = inn(clamp((k - 0.42) / 0.58));
      const s = back(clamp(t / 0.06)) * (1 - exit);
      if (s < 0.06) return;

      const ringY = y + 54 * sc;
      const Rx = 56 * sc * (0.64 + 0.44 * zip);
      const Ry = 21 * sc * (0.64 + 0.44 * zip);

      const outer = new Path2D();
      for (const lb of ringLobes) {
        const cx = x + Math.cos(lb.a) * Rx * lb.rx;
        const cy = ringY + Math.sin(lb.a) * Ry * lb.ry;
        const rr = lb.r * sc * s;
        if (rr > 1.5) {
          outer.moveTo(cx + rr, cy);
          outer.arc(cx, cy, rr, 0, TAU);
        }
      }
      g.save();
      g.lineWidth = 4.6 * Math.min(1, s + 0.2);
      g.strokeStyle = P.ink;
      g.stroke(outer);
      g.save();
      g.clip(outer);
      g.fillStyle = P.shade;
      g.fillRect(-1e4, -1e4, 2e4, 2e4);
      g.save();
      g.translate(-4 * sc, -9 * sc);
      g.fillStyle = P.fill;
      g.fill(outer);
      g.restore();
      g.restore();

      const hole = new Path2D();
      const hRx = Rx * 0.6;
      const hRy = Ry * 0.64;
      for (let i = 0; i <= 36; i++) {
        const a = (i / 36) * TAU;
        const wobR = 1 + 0.09 * Math.sin(a * 7 + 0.6);
        const px = x + Math.cos(a) * hRx * wobR;
        const py = ringY - 2 * sc + Math.sin(a) * hRy * wobR;
        if (i === 0) hole.moveTo(px, py);
        else hole.lineTo(px, py);
      }
      hole.closePath();
      g.fillStyle = P.fill;
      g.fill(hole);
      g.strokeStyle = P.ink;
      g.lineWidth = 2.6 * Math.min(1, s + 0.2);
      g.stroke(hole);
      g.restore();

      const tickSpecs: readonly [number, number, number, number, number][] = [
        [-64, -16, -78, -38, 2.4],
        [-52, -22, -60, -34, 1.8],
        [-74, -4, -84, -12, 1.6],
        [48, -22, 58, -42, 2.5],
        [60, -18, 72, -32, 1.9],
        [72, -10, 82, -18, 1.5],
      ];
      g.save();
      g.strokeStyle = P.ink;
      g.lineCap = "round";
      for (const [x0, y0, x1, y1, lw] of tickSpecs) {
        g.lineWidth = lw * (1 - exit * 0.85);
        g.beginPath();
        g.moveTo(x + x0 * sc, ringY + y0 * sc);
        g.lineTo(x + x1 * sc, ringY + y1 * sc);
        g.stroke();
      }
      g.restore();

      const tipY = ringY - 4 * sc;
      const bH = bladeH * sc * (0.82 + 0.22 * zip);
      const bW = bladeW * sc * (1 - exit * 0.72);
      const cardBotY = tipY - tailH * sc * (0.64 + 0.36 * zip);
      const cardTopY = cardBotY - bH;
      const slant = 16 * sc;
      const thick3D = 10 * sc * (1 - exit * 0.65);

      if (bW > 3) {
        const lx = x - bW * 0.5;
        const rx = x + bW * 0.5;
        const tailL = x - bW * 0.34;
        const tailR = x + bW * 0.34;
        const r = 10 * sc;

        const edge3D = new Path2D();
        edge3D.moveTo(rx - 3, cardTopY - slant);
        edge3D.lineTo(rx + thick3D, cardTopY - slant + 4 * sc);
        edge3D.quadraticCurveTo(
          rx + thick3D + 2,
          cardTopY - slant + 12 * sc,
          rx + thick3D,
          cardTopY - slant + 22 * sc,
        );
        edge3D.lineTo(rx + thick3D, cardBotY - slant * 0.55);
        edge3D.quadraticCurveTo(
          rx + thick3D,
          cardBotY - slant * 0.55 + 12 * sc,
          rx - 2,
          cardBotY - slant * 0.25,
        );
        edge3D.closePath();
        g.save();
        g.fillStyle = P.shade;
        g.fill(edge3D);
        g.strokeStyle = P.ink;
        g.lineWidth = 2.8 * (1 - exit * 0.45);
        g.lineJoin = "round";
        g.stroke(edge3D);
        g.restore();

        const body = new Path2D();
        body.moveTo(lx, cardTopY + r);
        body.quadraticCurveTo(lx, cardTopY, lx + r, cardTopY - slant * 0.25);
        body.lineTo(rx - r * 0.7, cardTopY - slant);
        body.quadraticCurveTo(rx, cardTopY - slant - 2, rx, cardTopY - slant + r);
        body.lineTo(rx, cardBotY - slant * 0.35);
        body.quadraticCurveTo(rx, cardBotY - slant * 0.1, tailR, cardBotY + 2 * sc);
        body.quadraticCurveTo(
          lerp(tailR, x, 0.38),
          lerp(cardBotY, tipY, 0.55),
          x,
          tipY,
        );
        body.quadraticCurveTo(
          lerp(tailL, x, 0.38),
          lerp(cardBotY, tipY, 0.55),
          tailL,
          cardBotY + 8 * sc,
        );
        body.quadraticCurveTo(lx, cardBotY + 6 * sc, lx, cardBotY - 4 * sc);
        body.closePath();

        g.save();
        g.fillStyle = P.fill;
        g.fill(body);
        g.save();
        g.clip(body);

        const sh = new Path2D();
        sh.moveTo(tailL - 4, cardBotY - 8 * sc);
        sh.quadraticCurveTo(x - bW * 0.04, lerp(cardBotY, tipY, 0.46), x, tipY);
        sh.lineTo(x + 6 * sc, tipY);
        sh.quadraticCurveTo(tailR + 2, lerp(cardBotY, tipY, 0.6), tailL - 4, cardBotY - 8 * sc);
        sh.closePath();
        g.fillStyle = P.shade;
        g.fill(sh);

        const core = new Path2D();
        core.moveTo(x - bW * 0.16, cardBotY - 22 * sc);
        core.lineTo(x + bW * 0.16, cardBotY - 26 * sc);
        core.lineTo(x + 1.5 * sc, tipY - 8 * sc);
        core.closePath();
        g.fillStyle = P.fill;
        g.fill(core);

        g.beginPath();
        g.moveTo(x + bW * 0.08, cardTopY - slant * 0.55);
        g.lineTo(x + bW * 0.16, cardTopY - slant * 0.65);
        g.lineTo(x + bW * 0.06, cardTopY + bH * 0.42);
        g.closePath();
        g.fillStyle = P.shade;
        g.fill();

        g.strokeStyle = P.ink;
        g.lineCap = "round";
        for (const [fx0, yA, yB, lw] of [
          [-0.22, cardBotY - 12 * sc, lerp(cardBotY, tipY, 0.72), 1.6],
          [0.24, cardBotY - 20 * sc, lerp(cardBotY, tipY, 0.68), 1.7],
          [0.04, cardBotY + 14 * sc, lerp(cardBotY, tipY, 0.92), 1.5],
        ] as const) {
          g.lineWidth = lw * (1 - exit * 0.6);
          g.beginPath();
          g.moveTo(x + bW * fx0, yA);
          g.lineTo(x + bW * fx0 * 0.22, yB);
          g.stroke();
        }
        g.restore();

        g.strokeStyle = P.ink;
        g.lineWidth = 3.0 * (1 - exit * 0.45);
        g.lineJoin = "round";
        g.stroke(body);
        g.restore();
      }
    },
    layer,
  );
}

export interface SlashWrapOptions {
  life?: number;
  backLayer?: SakugaLayer | null;
  frontLayer?: SakugaLayer | null;
}

export function slashWrap(
  x: number,
  y: number,
  w: number,
  h: number,
  { life = 0.36, backLayer, frontLayer }: SlashWrapOptions = {},
): void {
  const sc = tune.fxScale;
  const rx = w * 0.62;
  const ry = h * 0.38;

  add(
    life,
    (g, k) => {
      const head = out(clamp(k / 0.34));
      const tail = inn(clamp((k - 0.22) / 0.78));
      if (head - tail < 0.04) return;
      const a0 = lerp(-0.95, 0.38, tail);
      const a1 = lerp(-0.95, 0.38, head);
      const p = new Path2D();
      for (let i = 0; i <= 22; i++) {
        const f = i / 22;
        const a = lerp(a0, a1, f);
        const th = Math.sin(f * Math.PI) * 14 * sc * (1 - tail * 0.7);
        const px = x + Math.cos(a) * (rx + th) - Math.sin(a) * 16;
        const py = y + Math.sin(a) * (ry + th) - 10;
        if (i === 0) p.moveTo(px, py);
        else p.lineTo(px, py);
      }
      for (let i = 22; i >= 0; i--) {
        const f = i / 22;
        const a = lerp(a0, a1, f);
        const th = Math.sin(f * Math.PI) * 6 * sc * (1 - tail * 0.7);
        const px = x + Math.cos(a) * (rx - th) - Math.sin(a) * 16;
        const py = y + Math.sin(a) * (ry - th) - 10;
        p.lineTo(px, py);
      }
      p.closePath();
      g.save();
      g.fillStyle = P.accent;
      g.fill(p);
      g.strokeStyle = P.ink;
      g.lineWidth = 2.6;
      g.stroke(p);
      g.restore();
    },
    backLayer,
  );

  add(life, (g, k) => {
    const head = out(clamp(k / 0.32));
    const tail = inn(clamp((k - 0.22) / 0.78));
    if (head - tail < 0.04) return;
    const a0 = lerp(0.18, 2.95, tail);
    const a1 = lerp(0.18, 2.95, head);
    const p = new Path2D();
    const hi = new Path2D();
    for (let i = 0; i <= 26; i++) {
      const f = i / 26;
      const a = lerp(a0, a1, f);
      const env = Math.pow(Math.sin(f * Math.PI), 0.78) * (1 - tail * 0.72);
      const px = x + Math.cos(a) * (rx + 14 * env * sc);
      const py = y + 8 + Math.sin(a) * (ry + 12 * env * sc) - Math.cos(a) * 18;
      if (i === 0) p.moveTo(px, py);
      else p.lineTo(px, py);
      const hx = x + Math.cos(a) * (rx + 5 * env * sc);
      const hy = y + 8 + Math.sin(a) * (ry + 4 * env * sc) - Math.cos(a) * 18;
      if (i === 0) hi.moveTo(hx, hy);
      else hi.lineTo(hx, hy);
    }
    for (let i = 26; i >= 0; i--) {
      const f = i / 26;
      const a = lerp(a0, a1, f);
      const env = Math.pow(Math.sin(f * Math.PI), 0.78) * (1 - tail * 0.72);
      const px = x + Math.cos(a) * (rx - 9 * env * sc);
      const py = y + 8 + Math.sin(a) * (ry - 7 * env * sc) - Math.cos(a) * 18;
      p.lineTo(px, py);
    }
    p.closePath();
    g.save();
    g.fillStyle = P.accent;
    g.fill(p);
    g.strokeStyle = P.fill;
    g.lineWidth = 3.2 * (1 - tail * 0.7);
    g.lineCap = "round";
    g.stroke(hi);
    g.strokeStyle = P.ink;
    g.lineWidth = 2.6 * (1 - tail * 0.5);
    g.lineJoin = "round";
    g.stroke(p);
    g.restore();
  }, frontLayer);

  const crystals = [
    { ox: -w * 0.3, oy: -h * 0.62, vx: -58, vy: -82, len: 30, wid: 13, rot: -0.68, pink: false },
    { ox: w * 0.36, oy: h * 0.44, vx: 72, vy: 46, len: 24, wid: 10, rot: 0.52, pink: false },
    { ox: w * 0.16, oy: h * 0.66, vx: 36, vy: 78, len: 28, wid: 12, rot: 1.15, pink: false },
    { ox: -w * 0.56, oy: -h * 0.24, vx: -84, vy: -32, len: 18, wid: 8, rot: -0.95, pink: false },
    { ox: -w * 0.16, oy: -h * 0.74, vx: -24, vy: -76, len: 16, wid: 7, rot: -0.35, pink: true },
    { ox: w * 0.5, oy: h * 0.62, vx: 68, vy: 64, len: 15, wid: 6, rot: 0.75, pink: true },
    { ox: -w * 0.42, oy: h * 0.66, vx: -62, vy: 68, len: 16, wid: 6, rot: -1.1, pink: true },
  ];
  for (const cr of crystals) {
    add(life * 1.15, (g, k, t) => {
      const s = back(clamp(t / 0.08)) * (1 - inn(clamp((k - 0.52) / 0.48)));
      if (s < 0.1) return;
      const px = x + cr.ox + cr.vx * out(k) * 0.45;
      const py = y + cr.oy + cr.vy * out(k) * 0.45;
      const L = cr.len * sc * s;
      const W = cr.wid * sc * s;
      g.save();
      g.translate(px, py);
      g.rotate(cr.rot + k * 0.35);
      if (cr.pink) {
        g.beginPath();
        g.moveTo(0, -L * 0.65);
        g.lineTo(W * 0.55, L * 0.45);
        g.lineTo(-W * 0.55, L * 0.45);
        g.closePath();
        g.fillStyle = P.accent;
        g.fill();
        g.strokeStyle = P.ink;
        g.lineWidth = 1.8;
        g.stroke();
      } else {
        g.beginPath();
        g.moveTo(0, -L);
        g.lineTo(W, -L * 0.1);
        g.lineTo(0, L);
        g.lineTo(-W, -L * 0.1);
        g.closePath();
        g.fillStyle = P.fill;
        g.fill();
        g.beginPath();
        g.moveTo(0, -L);
        g.lineTo(W, -L * 0.1);
        g.lineTo(0, L);
        g.closePath();
        g.fillStyle = P.shade;
        g.fill();
        g.beginPath();
        g.moveTo(0, -L);
        g.lineTo(W, -L * 0.1);
        g.lineTo(0, L);
        g.lineTo(-W, -L * 0.1);
        g.closePath();
        g.strokeStyle = P.ink;
        g.lineWidth = 2.0;
        g.lineJoin = "round";
        g.stroke();
      }
      g.restore();
    }, frontLayer);
  }
}

export interface SeamSlashOptions extends LayerOption {
  life?: number;
}

export function seamSlash(
  x: number,
  y: number,
  w = 200,
  { life = 0.16, layer }: SeamSlashOptions = {},
): void {
  const sc = tune.fxScale;
  add(
    life,
    (g, k, t) => {
      const head = out(clamp(k / 0.34));
      const tail = inn(clamp((k - 0.32) / 0.68));
      if (head - tail < 0.04) return;
      const s = back(clamp(t / 0.05)) * (1 - tail * 0.85);

      const belly = new Path2D();
      belly.moveTo(x - w * 0.46, y - 10 * sc);
      belly.quadraticCurveTo(x, y + 30 * sc * s, x + w * 0.46, y - 10 * sc);
      belly.quadraticCurveTo(x, y + 10 * sc * s, x - w * 0.46, y - 10 * sc);
      belly.closePath();
      g.save();
      g.fillStyle = P.accent;
      g.fill(belly);
      g.strokeStyle = P.ink;
      g.lineWidth = 2.6 * s;
      g.stroke(belly);
      g.restore();

      const x0 = x - w * 0.68;
      const y0 = y + 46 * sc;
      const x1 = x + w * 0.66;
      const y1 = y - 28 * sc;
      const blade = new Path2D();
      blade.moveTo(x0, y0);
      blade.quadraticCurveTo(x + w * 0.14, y + 66 * sc, x1, y1);
      blade.quadraticCurveTo(x + w * 0.04, y + 36 * sc, x0, y0);
      blade.closePath();
      g.save();
      g.save();
      g.translate(0, 4.5 * sc * s);
      g.fillStyle = P.accent;
      g.fill(blade);
      g.restore();
      g.fillStyle = P.shade;
      g.fill(blade);
      g.save();
      g.clip(blade);
      g.translate(-4 * sc, -6 * sc);
      g.fillStyle = P.fill;
      g.fill(blade);
      g.restore();
      g.strokeStyle = P.ink;
      g.lineWidth = 2.8 * s;
      g.lineJoin = "round";
      g.stroke(blade);
      g.restore();
    },
    layer,
  );
}

export interface DryBrushFangsOptions extends LayerOption {
  dir?: number;
  len?: number;
  life?: number;
}

export function dryBrushFangs(
  x: number,
  y: number,
  h = 148,
  { dir = 1, len = 138, life = 0.24, layer }: DryBrushFangsOptions = {},
): void {
  const sc = tune.fxScale;
  const rows = [
    { u: -0.45, m: 1.08, th: 7.2, off: 14, fill: true },
    { u: -0.33, m: 0.92, th: 4.5, off: -8, fill: false },
    { u: -0.21, m: 1.04, th: 9.2, off: 20, fill: true },
    { u: -0.07, m: 0.8, th: 5.8, off: -4, fill: true },
    { u: 0.07, m: 0.98, th: 9.8, off: 16, fill: true },
    { u: 0.21, m: 0.72, th: 4.2, off: -12, fill: false },
    { u: 0.33, m: 0.9, th: 8.4, off: 10, fill: true },
    { u: 0.45, m: 0.68, th: 3.8, off: -6, fill: false },
  ];
  add(
    life,
    (g, k) => {
      const head = out(clamp(k / 0.26));
      const tail = inn(clamp((k - 0.3) / 0.7));
      const span = head - tail;
      if (span < 0.04) return;
      const shift = dir * 105 * out(clamp(k / 0.65));
      for (const r of rows) {
        const sy = y + r.u * h * 0.94;
        const L = len * sc * r.m * span;
        const th = r.th * sc * (1 - tail * 0.85);
        const xLead = x + shift + dir * r.off * sc;
        const xTip = xLead - dir * L;
        const xMid = lerp(xLead, xTip, 0.28);
        const p = new Path2D();
        p.moveTo(xLead + dir * th * 1.3, sy);
        p.quadraticCurveTo(xMid, sy - th * 0.62, xTip, sy);
        p.quadraticCurveTo(xMid, sy + th * 0.62, xLead + dir * th * 1.3, sy);
        p.closePath();
        if (r.fill) {
          g.save();
          g.fillStyle = P.shade;
          g.fill(p);
          g.save();
          g.clip(p);
          g.translate(0, -th * 0.34);
          g.fillStyle = P.fill;
          g.fill(p);
          g.restore();
          g.strokeStyle = P.ink;
          g.lineWidth = 1.8 * (1 - tail * 0.5);
          g.stroke(p);
          g.restore();
        } else {
          g.fillStyle = P.ink;
          g.fill(p);
        }
      }
    },
    layer,
  );
}

export interface ZSlashOptions extends LayerOption {
  life?: number;
}

export function zSlash(
  x: number,
  y: number,
  w = 196,
  h = 54,
  { life = 0.24, layer }: ZSlashOptions = {},
): void {
  const sc = tune.fxScale;
  const hw = w * 0.52;
  const hh = h * 0.88;
  const pts: readonly [number, number][] = [
    [x - hw * 1.1, y - hh * 0.42],
    [x + hw * 1.06, y - hh * 1.28],
    [x - hw * 1.02, y + hh * 1.26],
    [x + hw * 1.14, y + hh * 0.36],
  ];
  const crystals = [
    { ox: -hw * 0.82, oy: -hh * 1.05, len: 24, wid: 9.5, rot: -0.72 },
    { ox: -hw * 0.24, oy: -hh * 0.82, len: 18, wid: 7.5, rot: -0.28 },
    { ox: hw * 0.96, oy: -hh * 0.88, len: 26, wid: 10.5, rot: 0.65 },
    { ox: -hw * 0.92, oy: hh * 0.84, len: 18, wid: 7.5, rot: -1.15 },
    { ox: hw * 0.28, oy: hh * 1.05, len: 20, wid: 8.0, rot: 0.12 },
    { ox: hw * 0.84, oy: hh * 0.92, len: 24, wid: 9.5, rot: 0.88 },
  ];
  add(
    life,
    (g, k, t) => {
      const enter = back(clamp(t / 0.05));
      const exit = inn(clamp((k - 0.52) / 0.48));
      const s = enter * (1 - exit);
      if (s < 0.08) return;
      const drawZPoly = (halfW: number, col: string, strokeW: number) => {
        const p = new Path2D();
        const [p0, p1, p2, p3] = pts;
        p.moveTo(p0[0], p0[1]);
        p.lineTo(p1[0] + halfW * 1.4, p1[1] - halfW * 0.9);
        p.lineTo(p2[0] + halfW * 1.6, p2[1] - halfW * 0.5);
        p.lineTo(p3[0], p3[1]);
        p.lineTo(p2[0] - halfW * 1.4, p2[1] + halfW * 0.9);
        p.lineTo(p1[0] - halfW * 1.6, p1[1] + halfW * 0.5);
        p.closePath();
        if (strokeW > 0) {
          g.strokeStyle = P.ink;
          g.lineWidth = strokeW;
          g.lineJoin = "miter";
          g.stroke(p);
        }
        g.fillStyle = col;
        g.fill(p);
      };
      g.save();
      drawZPoly(8.2 * sc * s, P.accent, 2.8 * s);
      drawZPoly(3.4 * sc * s, P.fill, 0);
      g.restore();

      for (const cr of crystals) {
        const L = cr.len * sc * s;
        const W = cr.wid * sc * s;
        const px = x + cr.ox * (0.84 + 0.28 * out(k));
        const py = y + cr.oy * (0.84 + 0.28 * out(k));
        g.save();
        g.translate(px, py);
        g.rotate(cr.rot);
        g.beginPath();
        g.moveTo(0, -L);
        g.lineTo(W, -L * 0.1);
        g.lineTo(0, L);
        g.lineTo(-W, -L * 0.1);
        g.closePath();
        g.fillStyle = P.fill;
        g.fill();
        g.beginPath();
        g.moveTo(0, -L);
        g.lineTo(W, -L * 0.1);
        g.lineTo(0, L);
        g.closePath();
        g.fillStyle = P.shade;
        g.fill();
        g.beginPath();
        g.moveTo(0, -L);
        g.lineTo(W, -L * 0.1);
        g.lineTo(0, L);
        g.lineTo(-W, -L * 0.1);
        g.closePath();
        g.strokeStyle = P.ink;
        g.lineWidth = 2.0 * s;
        g.lineJoin = "round";
        g.stroke();
        g.restore();
      }
    },
    layer,
  );
}

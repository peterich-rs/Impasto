import { type CanvasRenderingContext2D } from "impasto";
import { Path2D } from "impasto/canvas";
import { add } from "./clock.ts";
import { shape, type LayerOption } from "./fx-v1.ts";
import { back, clamp, inn, lerp, out, rnd, TAU } from "./math.ts";
import { P, tune } from "./theme.ts";

function buildBoltPoly(
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  segs: number,
  jag: number,
): [number, number][] {
  const pts: [number, number][] = [[x1, y1]];
  const dx = x2 - x1;
  const dy = y2 - y1;
  const len = Math.hypot(dx, dy) || 1;
  const nx = -dy / len;
  const ny = dx / len;
  for (let i = 1; i < segs; i++) {
    const u = i / segs;
    const off = (i % 2 ? 1 : -1) * rnd(0.35, 1) * jag * Math.sin(u * Math.PI);
    pts.push([x1 + dx * u + nx * off, y1 + dy * u + ny * off]);
  }
  pts.push([x2, y2]);
  return pts;
}

function drawTaperedBolt(
  g: CanvasRenderingContext2D,
  pts: readonly [number, number][],
  w: number,
  fill: string,
  stroke: string,
): void {
  if (pts.length < 2 || w < 0.3) return;
  const left: [number, number][] = [];
  const right: [number, number][] = [];
  for (let i = 0; i < pts.length; i++) {
    const u = i / (pts.length - 1);
    const prev = pts[Math.max(0, i - 1)];
    const next = pts[Math.min(pts.length - 1, i + 1)];
    const dx = next[0] - prev[0];
    const dy = next[1] - prev[1];
    const l = Math.hypot(dx, dy) || 1;
    const nx = -dy / l;
    const ny = dx / l;
    const half =
      w *
      (0.2 + 0.8 * Math.sin(u * Math.PI) ** 0.55) *
      (i === 0 || i === pts.length - 1 ? 0.08 : 1);
    left.push([pts[i][0] + nx * half, pts[i][1] + ny * half]);
    right.push([pts[i][0] - nx * half, pts[i][1] - ny * half]);
  }
  const p = new Path2D();
  p.moveTo(left[0][0], left[0][1]);
  for (let i = 1; i < left.length; i++) p.lineTo(left[i][0], left[i][1]);
  for (let i = right.length - 1; i >= 0; i--) p.lineTo(right[i][0], right[i][1]);
  p.closePath();
  g.save();
  g.strokeStyle = stroke;
  g.lineWidth = Math.max(1.6, w * 0.62);
  g.lineJoin = "miter";
  g.miterLimit = 3;
  g.stroke(p);
  g.fillStyle = fill;
  g.fill(p);
  g.restore();
}

export interface KutsunaBoltOptions extends LayerOption {
  width?: number;
  jag?: number;
  branches?: number;
  life?: number;
  stepHz?: number;
  pinkSparks?: boolean;
}

export function kutsunaBolt(
  x1: number,
  y1: number,
  x2: number,
  y2: number,
  {
    width = 9,
    jag = 22,
    branches = 2,
    life = 0.42,
    stepHz = 14,
    pinkSparks = true,
    layer,
  }: KutsunaBoltOptions = {},
): void {
  const sW = width * tune.fxScale;
  const sJag = jag * tune.fxScale;
  let lastStep = -1;
  let main: [number, number][] = [];
  let forks: [number, number][][] = [];
  const regen = (): void => {
    main = buildBoltPoly(x1, y1, x2, y2, 6, sJag);
    forks = [];
    for (let i = 0; i < branches; i++) {
      const idx = 1 + Math.floor(rnd(main.length - 2));
      const [bx, by] = main[idx];
      const ang =
        Math.atan2(y2 - y1, x2 - x1) + (i % 2 ? 1 : -1) * rnd(0.45, 1.05);
      const bl = Math.hypot(x2 - x1, y2 - y1) * rnd(0.26, 0.48);
      forks.push(
        buildBoltPoly(
          bx,
          by,
          bx + Math.cos(ang) * bl,
          by + Math.sin(ang) * bl,
          4,
          sJag * 0.55,
        ),
      );
    }
  };
  regen();
  add(
    life,
    (g, k, t) => {
      const step = tune.onTwos ? Math.floor(t * stepHz) : Math.floor(t * 24);
      if (step !== lastStep) {
        lastStep = step;
        regen();
      }
      const w = sW * back(clamp(t / 0.06)) * (1 - inn(clamp((k - 0.35) / 0.65)));
      if (w < 0.4) return;
      g.save();
      g.translate(2.5, 2.5);
      drawTaperedBolt(g, main, w * 1.08, P.shade, P.line);
      g.restore();
      drawTaperedBolt(g, main, w, P.fill, P.line);
      for (const f of forks) {
        drawTaperedBolt(
          g,
          f,
          w * 0.62,
          pinkSparks ? P.fill : P.shade,
          pinkSparks ? P.accent : P.line,
        );
      }
    },
    layer,
  );
}

export interface AnimeBoltOptions extends LayerOption {
  width?: number;
  color?: "lav" | "pink";
  life?: number;
}

export function animeBolt(
  x0: number,
  y0: number,
  x1: number,
  y1: number,
  { width = 13, color = "lav", life = 0.34, layer }: AnimeBoltOptions = {},
): void {
  const sc = tune.fxScale;
  const dx = x1 - x0;
  const dy = y1 - y0;
  const L = Math.hypot(dx, dy) || 1;
  const ux = dx / L;
  const uy = dy / L;
  const nx = -uy;
  const ny = ux;
  const W = width * sc;
  const zig: readonly (readonly [number, number, number])[] = [
    [0.0, 0.0, 0.22],
    [0.34, -0.22, 0.95],
    [0.28, 0.14, 0.65],
    [0.64, -0.18, 0.8],
    [0.56, 0.16, 0.5],
    [1.0, 0.0, 0.0],
  ];
  add(
    life,
    (g, k, t) => {
      const enter = back(clamp(t / 0.06));
      const exit = inn(clamp((k - 0.56) / 0.44));
      const s = enter * (1 - exit);
      if (s < 0.08) return;
      const left: [number, number][] = [];
      const right: [number, number][] = [];
      for (const [u, off, wm] of zig) {
        const bx = x0 + ux * L * u + nx * L * off * 0.45;
        const by = y0 + uy * L * u + ny * L * off * 0.45;
        const hw = W * wm * 0.5 * s;
        left.push([bx + nx * hw, by + ny * hw]);
        right.push([bx - nx * hw, by - ny * hw]);
      }
      const p = new Path2D();
      p.moveTo(left[0][0], left[0][1]);
      for (let i = 1; i < left.length; i++) p.lineTo(left[i][0], left[i][1]);
      for (let i = right.length - 1; i >= 0; i--) p.lineTo(right[i][0], right[i][1]);
      p.closePath();
      g.save();
      if (color === "pink") {
        g.strokeStyle = P.accent;
        g.lineWidth = 5.4 * s;
        g.lineJoin = "miter";
        g.stroke(p);
        g.fillStyle = P.fill;
        g.fill(p);
      } else {
        g.strokeStyle = P.ink;
        g.lineWidth = 4.2 * s;
        g.lineJoin = "miter";
        g.stroke(p);
        g.fillStyle = P.shade;
        g.fill(p);
        g.save();
        g.clip(p);
        g.translate(-2 * sc, -2 * sc);
        g.fillStyle = P.fill;
        g.fill(p);
        g.restore();
      }
      g.restore();
    },
    layer,
  );
}

export interface FocusLinesOptions extends LayerOption {
  rx?: number;
  ry?: number;
  outer?: number;
  n?: number;
  life?: number;
  stepHz?: number;
}

export function focusLines(
  cx: number,
  cy: number,
  { rx = 180, ry = 120, outer = 520, n = 48, life = 0.46, stepHz = 12, layer }: FocusLinesOptions = {},
): void {
  const sOuter = outer * tune.fxScale;
  const makeSpokes = () =>
    Array.from({ length: n }, (_, i) => ({
      a: (i / n) * TAU + rnd(-0.04, 0.04),
      inScale: rnd(0.88, 1.24),
      w: rnd(0.008, 0.026),
      heavy: Math.random() < 0.48,
      pink: Math.random() < 0.08,
    }));
  let spokes = makeSpokes();
  let lastStep = -1;
  add(
    life,
    (g, k, t) => {
      const step = tune.onTwos ? Math.floor(t * stepHz) : Math.floor(t * 24);
      if (step !== lastStep) {
        lastStep = step;
        spokes = makeSpokes();
      }
      const enter = out(clamp(k / 0.22));
      const exit = inn(clamp((k - 0.42) / 0.58));
      for (const s of spokes) {
        const ca = Math.cos(s.a);
        const sa = Math.sin(s.a);
        const rInnerBase = Math.hypot(rx * ca, ry * sa) * s.inScale;
        const r0 = lerp(sOuter * 0.85, rInnerBase, enter) + (sOuter - rInnerBase) * exit;
        const r1 = sOuter * (1 + exit * 0.25);
        if (r1 - r0 < 4) continue;
        const hw = s.w * (1 - exit * 0.7);
        g.beginPath();
        g.moveTo(cx + ca * r0, cy + sa * r0);
        g.lineTo(cx + Math.cos(s.a - hw) * r1, cy + Math.sin(s.a - hw) * r1);
        g.lineTo(cx + Math.cos(s.a + hw) * r1, cy + Math.sin(s.a + hw) * r1);
        g.closePath();
        g.fillStyle = s.pink ? P.accent : s.heavy ? P.ink : P.line;
        g.fill();
      }
    },
    layer,
  );
}

export interface AuraSwirlOptions extends LayerOption {
  life?: number;
}

export function auraSwirl(
  x: number,
  y: number,
  halfW = 92,
  { life = 0.72, layer }: AuraSwirlOptions = {},
): void {
  const sc = tune.fxScale;
  const rLobes = [
    { ox: 0.78, oy: 0.14, r: 19 },
    { ox: 1.02, oy: 0.02, r: 16 },
    { ox: 0.94, oy: 0.34, r: 14 },
    { ox: 0.56, oy: 0.36, r: 13 },
  ];
  const lLobes = [
    { ox: -0.92, oy: 0.04, r: 18 },
    { ox: -1.06, oy: -0.14, r: 14 },
    { ox: -0.78, oy: 0.26, r: 14 },
  ];
  add(
    life,
    (g, k, t) => {
      const enter = out(clamp(k / 0.24));
      const exit = inn(clamp((k - 0.58) / 0.42));
      const s = back(clamp(t / 0.1)) * (1 - exit);
      if (s < 0.08) return;

      const sweep = new Path2D();
      sweep.moveTo(x - halfW * 1.02, y - 4 * sc);
      sweep.bezierCurveTo(
        x - halfW * 1.15,
        y + 36 * sc,
        x - halfW * 0.1,
        y + 48 * sc,
        x + halfW * 0.28,
        y + 34 * sc,
      );
      sweep.quadraticCurveTo(x - halfW * 0.34, y + 34 * sc, x - halfW * 0.74, y + 10 * sc);
      sweep.closePath();
      shape(g, sweep, 1.4, 2.8, P.fill, P.ink);

      const sweepR = new Path2D();
      sweepR.moveTo(x + halfW * 0.98, y + 8 * sc);
      sweepR.bezierCurveTo(
        x + halfW * 0.92,
        y + 44 * sc,
        x + halfW * 0.14,
        y + 48 * sc,
        x - halfW * 0.18,
        y + 38 * sc,
      );
      sweepR.quadraticCurveTo(x + halfW * 0.42, y + 34 * sc, x + halfW * 0.68, y + 12 * sc);
      sweepR.closePath();
      shape(g, sweepR, 1.4, 2.8, P.fill, P.ink);

      for (const [lobes, side] of [
        [lLobes, -1],
        [rLobes, 1],
      ] as const) {
        const cu = new Path2D();
        for (const lb of lobes) {
          const cx = x + lb.ox * halfW * (0.86 + 0.16 * enter);
          const cy = y + lb.oy * 36 * sc;
          const rr = lb.r * sc * s;
          cu.moveTo(cx + rr, cy);
          cu.arc(cx, cy, rr, 0, TAU);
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
        g.translate(-side * 4 * sc, -7 * sc);
        g.fillStyle = P.fill;
        g.fill(cu);
        g.restore();
        g.restore();
      }
    },
    layer,
  );
}

export interface SuctionLinesOptions extends LayerOption {
  n?: number;
  len?: number;
  life?: number;
}

export function suctionLines(
  x: number,
  y: number,
  rx = 86,
  ry = 32,
  { n = 16, len = 44, life = 0.22, layer }: SuctionLinesOptions = {},
): void {
  const sc = tune.fxScale;
  const rays = Array.from({ length: n }, (_, i) => ({
    a: (i / n) * TAU + rnd(-0.07, 0.07),
    L: len * rnd(0.74, 1.24) * sc,
    w: rnd(1.4, 2.3),
  }));
  add(
    life,
    (g, k) => {
      const pull = out(k);
      const fade = 1 - inn(clamp((k - 0.55) / 0.45));
      if (fade < 0.08) return;
      g.save();
      g.strokeStyle = P.ink;
      g.lineCap = "round";
      for (const r of rays) {
        const ca = Math.cos(r.a);
        const sa = Math.sin(r.a);
        const bx = x + ca * (rx + 10 * sc);
        const by = y + sa * (ry + 10 * sc);
        const shift = (1 - pull) * 26 * sc;
        const x0 = bx + ca * (shift + r.L * (1 - 0.25 * pull));
        const y0 = by + sa * (shift + r.L * (1 - 0.25 * pull));
        const x1 = bx + ca * shift;
        const y1 = by + sa * shift;
        g.lineWidth = r.w * fade;
        g.beginPath();
        g.moveTo(x0, y0);
        g.lineTo(x1, y1);
        g.stroke();
      }
      g.restore();
    },
    layer,
  );
}

export interface IgnitionFlareOptions extends LayerOption {
  r?: number;
  life?: number;
}

export function ignitionFlare(
  x: number,
  y: number,
  { r = 74, life = 0.22, layer }: IgnitionFlareOptions = {},
): void {
  const sR = r * tune.fxScale;
  const needles = Array.from({ length: 14 }, (_, i) => ({
    a: (i / 14) * TAU + rnd(-0.08, 0.08),
    r0: sR * rnd(0.54, 0.72),
    r1: sR * rnd(0.95, 1.32),
    w: rnd(1.8, 3.0),
  }));
  add(
    life,
    (g, k) => {
      const enter = back(clamp(k / 0.34));
      const exit = inn(clamp((k - 0.56) / 0.44));
      const s = enter * (1 - exit * 0.9);
      if (s < 0.08) return;
      for (const nd of needles) {
        const ca = Math.cos(nd.a);
        const sa = Math.sin(nd.a);
        const nx = -sa;
        const ny = ca;
        const d0 = nd.r0 * (1.1 - 0.25 * out(k));
        const d1 = nd.r1 * (1.08 - 0.22 * out(k));
        const w = nd.w * (1 - exit * 0.8);
        const dm = lerp(d0, d1, 0.5);
        g.beginPath();
        g.moveTo(x + ca * d0, y + sa * d0);
        g.lineTo(x + ca * dm + nx * w * 0.45, y + sa * dm + ny * w * 0.45);
        g.lineTo(x + ca * d1, y + sa * d1);
        g.lineTo(x + ca * dm - nx * w * 0.45, y + sa * dm - ny * w * 0.45);
        g.closePath();
        g.fillStyle = P.ink;
        g.fill();
      }
      const drawStar = (R: number, innerR: number, rotOff: number, col: string) => {
        const p = new Path2D();
        for (let i = 0; i < 16; i++) {
          const a = rotOff + (i / 16) * TAU;
          const rr = i % 2 ? innerR : i % 4 === 0 ? R : R * 0.84;
          if (i === 0) p.moveTo(x + Math.cos(a) * rr, y + Math.sin(a) * rr);
          else p.lineTo(x + Math.cos(a) * rr, y + Math.sin(a) * rr);
        }
        p.closePath();
        g.fillStyle = col;
        g.fill(p);
      };
      drawStar(sR * s, sR * 0.16 * s, 0, P.accent);
      drawStar(sR * 0.42 * s, sR * 0.1 * s, 0, P.fill);
    },
    layer,
  );
}

export interface BeamJetOptions extends LayerOption {
  height?: number;
  width?: number;
  life?: number;
  drawOrb?: boolean;
}

export function beamJet(
  x: number,
  y: number,
  { height = 148, width = 34, life = 0.46, drawOrb = true, layer }: BeamJetOptions = {},
): void {
  const sH = height * tune.fxScale;
  const sW = width * tune.fxScale;
  const baseLobes = [
    { ox: 0.42, oy: 0.08, r: 0.78 },
    { ox: 0.88, oy: -0.1, r: 0.96 },
    { ox: 1.32, oy: 0.04, r: 0.74 },
    { ox: 1.12, oy: -0.44, r: 0.64 },
    { ox: 0.68, oy: -0.42, r: 0.58 },
  ];
  add(
    life,
    (g, k, t) => {
      const shoot = out(clamp(k / 0.28));
      const exit = inn(clamp((k - 0.36) / 0.64));
      const H = sH * (0.3 + 0.78 * shoot);
      const W = sW * back(clamp(t / 0.08)) * (1 - exit * 0.95);
      if (W < 1.4) return;
      const yBase = y + 8;
      const yTop = y - H;

      const cloudR = 23 * tune.fxScale * (0.5 + 0.56 * shoot) * (1 - exit * 0.85);
      for (const side of [-1, 1] as const) {
        const cu = new Path2D();
        const pts: [number, number, number][] = [];
        for (const lb of baseLobes) {
          const cx = x + side * (W * 0.42 + lb.ox * 52 * tune.fxScale * (0.55 + 0.52 * shoot));
          const cy = yBase + lb.oy * 38 * tune.fxScale * (0.45 + 0.62 * shoot);
          const rr = cloudR * lb.r * (1 + 0.05 * Math.sin(t * 7 + lb.ox * 5));
          pts.push([cx, cy, rr]);
          cu.moveTo(cx + rr, cy);
          cu.arc(cx, cy, rr, 0, TAU);
        }
        g.save();
        g.lineWidth = 4.0 * (1 - exit * 0.5);
        g.strokeStyle = P.ink;
        g.stroke(cu);
        g.restore();

        g.save();
        g.clip(cu);
        g.fillStyle = P.shade;
        g.fillRect(-1e4, -1e4, 2e4, 2e4);
        g.save();
        g.translate(-side * cloudR * 0.16, -cloudR * 0.28);
        g.fillStyle = P.fill;
        g.fill(cu);
        g.restore();
        g.strokeStyle = P.line;
        g.lineWidth = 1.3;
        g.beginPath();
        for (let i = 0; i < 4; i++) {
          const [cx, cy, rr] = pts[i];
          if (rr > 5) {
            g.moveTo(cx + Math.cos(-2.4) * rr * 0.75, cy + Math.sin(-2.4) * rr * 0.75);
            g.arc(cx, cy, rr * 0.75, -2.4, -0.45);
          }
        }
        g.stroke();
        g.restore();
      }

      const pedW = W * 0.96;
      const pedH = 11 * tune.fxScale * (1 - exit * 0.85);
      g.save();
      g.beginPath();
      g.ellipse(x, yBase + 4, pedW, pedH, 0, 0, TAU);
      g.fillStyle = P.shadeDeep;
      g.fill();
      g.strokeStyle = P.ink;
      g.lineWidth = 2.6 * (1 - exit * 0.5);
      g.stroke();
      g.beginPath();
      g.ellipse(x, yBase - 2, pedW * 0.92, pedH * 0.82, 0, 0, TAU);
      g.fillStyle = P.shade;
      g.fill();
      g.strokeStyle = P.ink;
      g.lineWidth = 2.2 * (1 - exit * 0.5);
      g.stroke();
      g.restore();

      const ringY = lerp(yBase, yTop, 0.52);
      const rRx = 78 * tune.fxScale * (0.42 + 0.68 * shoot);
      const rRy = 18 * tune.fxScale * (0.42 + 0.68 * shoot);
      const rLw = 6.5 * tune.fxScale * (1 - exit * 0.9);
      if (rLw > 0.5) {
        g.save();
        g.beginPath();
        g.ellipse(x, ringY, rRx, rRy, 0, Math.PI, TAU);
        g.strokeStyle = P.ink;
        g.lineWidth = rLw + 3.2;
        g.stroke();
        g.strokeStyle = P.shade;
        g.lineWidth = rLw;
        g.stroke();
        g.restore();
      }

      const p = new Path2D();
      p.moveTo(x - W * 0.78, yBase - 2);
      p.lineTo(x - W * 0.3, yTop);
      p.lineTo(x + W * 0.3, yTop);
      p.lineTo(x + W * 0.78, yBase - 2);
      p.quadraticCurveTo(x, yBase + pedH * 0.55, x - W * 0.78, yBase - 2);
      p.closePath();
      g.save();
      g.lineWidth = 3.4 * (1 - exit * 0.5);
      g.strokeStyle = P.ink;
      g.stroke(p);
      g.fillStyle = P.shade;
      g.fill(p);
      g.save();
      g.clip(p);
      const core = new Path2D();
      core.moveTo(x - W * 0.46, yBase + 4);
      core.lineTo(x - W * 0.16, yTop);
      core.lineTo(x + W * 0.16, yTop);
      core.lineTo(x + W * 0.46, yBase + 4);
      core.closePath();
      g.fillStyle = P.fill;
      g.fill(core);
      g.strokeStyle = P.line;
      g.lineWidth = 1.3;
      g.beginPath();
      g.moveTo(x - W * 0.22, yBase - 6);
      g.lineTo(x - W * 0.08, yTop + 18);
      g.moveTo(x + W * 0.24, yBase - 12);
      g.lineTo(x + W * 0.1, yTop + 26);
      g.stroke();
      g.restore();

      if (rLw > 0.5) {
        g.beginPath();
        g.ellipse(x, ringY, rRx, rRy, 0, 0, Math.PI);
        g.strokeStyle = P.ink;
        g.lineWidth = rLw + 3.2;
        g.stroke();
        g.strokeStyle = P.fill;
        g.lineWidth = rLw;
        g.stroke();
      }

      if (exit < 0.74) {
        const fSc = (1 - exit / 0.74) * back(clamp(t / 0.07));
        const fy = yTop + 4;
        const fl = new Path2D();
        fl.moveTo(x - W * 0.96 * fSc, fy + 22 * fSc);
        fl.lineTo(x - W * 0.48 * fSc, fy - 4 * fSc);
        fl.lineTo(x - W * 0.34 * fSc, fy + 32 * fSc);
        fl.lineTo(x - W * 0.14 * fSc, fy + 4 * fSc);
        fl.lineTo(x, fy + 42 * fSc);
        fl.lineTo(x + W * 0.14 * fSc, fy + 4 * fSc);
        fl.lineTo(x + W * 0.34 * fSc, fy + 32 * fSc);
        fl.lineTo(x + W * 0.48 * fSc, fy - 4 * fSc);
        fl.lineTo(x + W * 0.96 * fSc, fy + 22 * fSc);
        fl.lineTo(x + W * 0.54 * fSc, fy - 14 * fSc);
        fl.lineTo(x - W * 0.54 * fSc, fy - 14 * fSc);
        fl.closePath();
        g.fillStyle = P.accent;
        g.fill(fl);

        const fc = new Path2D();
        fc.moveTo(x - W * 0.36 * fSc, fy + 10 * fSc);
        fc.lineTo(x, fy + 24 * fSc);
        fc.lineTo(x + W * 0.36 * fSc, fy + 10 * fSc);
        fc.lineTo(x, fy - 8 * fSc);
        fc.closePath();
        g.fillStyle = P.fill;
        g.fill(fc);
      }

      if (drawOrb && exit < 0.8) {
        const orbR = 19 * tune.fxScale * (1 - inn(clamp((k - 0.56) / 0.44)));
        if (orbR > 3) {
          const oy = yTop - orbR * 0.82;
          g.beginPath();
          g.arc(x, oy, orbR, 0, TAU);
          g.fillStyle = P.ink;
          g.fill();
          g.strokeStyle = P.fill;
          g.lineWidth = 2.8;
          g.stroke();
          const ar = orbR * 0.46;
          g.beginPath();
          g.moveTo(x, oy + ar);
          g.lineTo(x, oy - ar);
          g.moveTo(x - ar * 0.85, oy - ar * 0.15);
          g.lineTo(x, oy - ar);
          g.lineTo(x + ar * 0.85, oy - ar * 0.15);
          g.strokeStyle = P.fill;
          g.lineWidth = Math.max(2.2, orbR * 0.16);
          g.lineCap = "round";
          g.lineJoin = "round";
          g.stroke();
        }
      }
      g.restore();
    },
    layer,
  );
}

export interface SmokeRingWispOptions extends LayerOption {
  r?: number;
  life?: number;
}

export function smokeRingWisp(
  x: number,
  y: number,
  { r = 28, life = 0.96, layer }: SmokeRingWispOptions = {},
): void {
  const sR = r * tune.fxScale;
  const ph = rnd(TAU);
  add(
    life,
    (g, k, t) => {
      const enter = out(clamp(k / 0.32));
      const exit = inn(clamp((k - 0.58) / 0.42));
      const s = back(clamp(t / 0.18)) * (1 - exit);
      if (s < 0.06) return;
      const rx = x - 14 * enter * tune.fxScale;
      const ry = y - (24 + 34 * enter) * tune.fxScale;
      const tailAlive = 1 - inn(clamp((k - 0.24) / 0.56));
      if (tailAlive > 0.08) {
        const tp = new Path2D();
        const y0 = y - 6 * (1 - tailAlive);
        const y1 = ry + sR * 0.36;
        const w0 = 2.0 * tailAlive;
        const w1 = 9.5 * tailAlive * s;
        tp.moveTo(x + 6, y0);
        tp.bezierCurveTo(
          x + 22,
          lerp(y0, y1, 0.35),
          rx - 22,
          lerp(y0, y1, 0.68),
          rx + w1,
          y1,
        );
        tp.lineTo(rx - w1 * 0.6, y1);
        tp.bezierCurveTo(
          rx - 30,
          lerp(y0, y1, 0.68),
          x + 12,
          lerp(y0, y1, 0.35),
          x + 6 - w0,
          y0,
        );
        tp.closePath();
        shape(g, tp, 1.15, 2.2, P.fill, P.line);
      }
      const hole = 0.44 + 0.18 * k;
      const p = new Path2D();
      for (const [m, bump] of [
        [1, 0.11],
        [hole, 0.06],
      ] as const) {
        for (let i = 0; i <= 48; i++) {
          const a = (i / 48) * TAU;
          const rr = sR * s * m * (1 + bump * Math.sin(a * 6 + ph + t * 2));
          const ex = Math.cos(a) * rr * 1.15;
          const ey = Math.sin(a) * rr * 0.48;
          if (i === 0) p.moveTo(rx + ex, ry + ey);
          else p.lineTo(rx + ex, ry + ey);
        }
      }
      g.save();
      g.lineWidth = 2.8;
      g.strokeStyle = P.line;
      g.stroke(p);
      g.restore();

      g.save();
      g.clip(p, "evenodd");
      g.fillStyle = P.shade;
      g.fillRect(-1e4, -1e4, 2e4, 2e4);
      g.translate(-sR * 0.08, -sR * 0.22);
      g.fillStyle = P.fill;
      g.fill(p, "evenodd");
      g.restore();
    },
    layer,
  );
}

export interface StarNovaOptions extends LayerOption {
  r?: number;
  life?: number;
}

export function starNova(
  x: number,
  y: number,
  { r = 84, life = 0.34, layer }: StarNovaOptions = {},
): void {
  const sc = tune.fxScale;
  const miniStars = [
    { ox: -36, oy: -54, r: 9.5 },
    { ox: -98, oy: 52, r: 10.5 },
  ];
  add(
    life,
    (g, k, t) => {
      const enter = back(clamp(t / 0.06));
      const exit = inn(clamp((k - 0.54) / 0.46));
      const s = enter * (1 - exit);
      if (s < 0.08) return;
      const R = r * sc * s;
      const drawCross = (
        RadV: number,
        RadH: number,
        diagR: number,
        waist: number,
        col: string,
        strokeW: number,
      ) => {
        const p = new Path2D();
        const pts: readonly [number, number][] = [
          [0, -RadV],
          [waist, -waist],
          [diagR, -diagR],
          [waist * 1.15, -waist * 0.45],
          [RadH, 0],
          [waist * 1.15, waist * 0.45],
          [diagR, diagR],
          [waist, waist],
          [0, RadV],
          [-waist, waist],
          [-diagR, diagR],
          [-waist * 1.15, waist * 0.45],
          [-RadH, 0],
          [-waist * 1.15, -waist * 0.45],
          [-diagR, -diagR],
          [-waist, -waist],
        ];
        pts.forEach(([px, py], i) => {
          if (i === 0) p.moveTo(x + px, y + py);
          else p.lineTo(x + px, y + py);
        });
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
      drawCross(R * 1.12, R * 0.9, R * 0.46, R * 0.16, P.accent, 3.0 * s);
      drawCross(R * 0.68, R * 0.54, R * 0.24, R * 0.09, P.fill, 0);

      for (const ms of miniStars) {
        const mx = x + ms.ox * sc * (0.88 + 0.24 * out(k));
        const my = y + ms.oy * sc * (0.88 + 0.24 * out(k));
        const mr = ms.r * sc * s;
        const sp = new Path2D();
        for (let i = 0; i < 10; i++) {
          const a = -Math.PI / 2 + (i / 10) * TAU;
          const rr = i % 2 ? mr * 0.44 : mr;
          if (i === 0) sp.moveTo(mx + Math.cos(a) * rr, my + Math.sin(a) * rr);
          else sp.lineTo(mx + Math.cos(a) * rr, my + Math.sin(a) * rr);
        }
        sp.closePath();
        g.fillStyle = P.accent;
        g.fill(sp);
        g.strokeStyle = P.ink;
        g.lineWidth = 2.0 * s;
        g.stroke(sp);
      }
    },
    layer,
  );
}

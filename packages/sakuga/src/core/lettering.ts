import { type OffscreenCanvas, type Path } from "impasto";
import { Path2D, createOffscreenCanvas } from "impasto/canvas";
import { add, type SakugaLayer } from "./clock.ts";
import { clamp, inn, Spring, TAU } from "./math.ts";
import { onPaletteInvalidated, P, tune } from "./theme.ts";
import {
  SAKUGA_WORDS,
  type SakugaWordName,
  type SakugaWordTuple,
} from "./words-data.ts";

interface WordShape {
  w: number;
  h: number;
  p: Path;
}

export const MAX_BAKED_WORDS = 32;
export const MAX_HALFTONE_TILES = 16;

export class OffscreenLruCache<K> {
  private readonly entries = new Map<K, OffscreenCanvas>();

  constructor(readonly maxEntries: number) {}

  get size(): number {
    return this.entries.size;
  }

  get(key: K): OffscreenCanvas | undefined {
    const value = this.entries.get(key);
    if (value === undefined) return undefined;
    this.entries.delete(key);
    this.entries.set(key, value);
    return value;
  }

  set(key: K, canvas: OffscreenCanvas): void {
    const existing = this.entries.get(key);
    if (existing !== undefined) {
      if (existing !== canvas) {
        existing.dispose();
      }
      this.entries.delete(key);
    }
    this.entries.set(key, canvas);
    while (this.entries.size > this.maxEntries) {
      const oldest = this.entries.keys().next();
      if (oldest.done) break;
      const evicted = this.entries.get(oldest.value);
      this.entries.delete(oldest.value);
      evicted?.dispose();
    }
  }

  clear(): void {
    for (const canvas of this.entries.values()) {
      canvas.dispose();
    }
    this.entries.clear();
  }
}

const wordRegistry: Record<string, SakugaWordTuple> = {};
const shapeCache = new Map<string, WordShape>();
const bakedCache = new OffscreenLruCache<string>(MAX_BAKED_WORDS);
const halftoneCache = new OffscreenLruCache<string>(MAX_HALFTONE_TILES);

export function registerWords(dict: Record<string, SakugaWordTuple>): void {
  for (const [key, val] of Object.entries(dict)) {
    wordRegistry[key] = val;
    shapeCache.delete(key);
  }
}

export function getWordShape(name: string): WordShape | null {
  const cached = shapeCache.get(name);
  if (cached) return cached;
  const entry =
    wordRegistry[name] ??
    (Object.prototype.hasOwnProperty.call(SAKUGA_WORDS, name)
      ? SAKUGA_WORDS[name as SakugaWordName]
      : undefined);
  if (!entry) return null;
  const shape: WordShape = {
    w: entry[0],
    h: entry[1],
    p: new Path2D(entry[2]),
  };
  shapeCache.set(name, shape);
  return shape;
}

export function clearBakedWords(): void {
  bakedCache.clear();
  halftoneCache.clear();
}

onPaletteInvalidated(() => {
  clearBakedWords();
});

function getHalftoneTile(dotColor: string): OffscreenCanvas {
  const existing = halftoneCache.get(dotColor);
  if (existing) return existing;
  const tile = createOffscreenCanvas(22, 44);
  const y = tile.getContext("2d");
  y.fillStyle = "#ffffff";
  y.fillRect(0, 0, 22, 44);
  y.fillStyle = dotColor;
  y.beginPath();
  for (const [px, py] of [
    [0, 0],
    [22, 0],
    [0, 44],
    [22, 44],
    [11, 22],
  ] as const) {
    y.moveTo(px + 5.2, py);
    y.arc(px, py, 5.2, 0, TAU);
  }
  y.fill();
  tile.commit();
  halftoneCache.set(dotColor, tile);
  return tile;
}

export function bakeWord(
  name: string,
  fillColor: string,
  outlineColor: string,
  dots: boolean,
): OffscreenCanvas | null {
  const key = `${name}|${fillColor}|${outlineColor}|${dots ? "1" : "0"}`;
  const cached = bakedCache.get(key);
  if (cached) return cached;
  const s = getWordShape(name);
  if (!s) return null;

  const pad = 28;
  const edge = s.w * 0.036;
  const width = Math.ceil(s.w + pad * 2);
  const height = Math.ceil(s.h + pad * 2);
  const tile = dots ? getHalftoneTile(outlineColor) : null;

  const off = createOffscreenCanvas(width, height);
  const x = off.getContext("2d");
  x.translate(pad, pad);
  x.lineJoin = "round";
  x.strokeStyle = outlineColor;
  x.fillStyle = outlineColor;
  x.lineWidth = edge * 2;
  x.stroke(s.p);
  x.fill(s.p);

  if (tile) {
    const pattern = x.createPattern(tile, "repeat");
    x.fillStyle = pattern ?? fillColor;
  } else {
    x.fillStyle = fillColor;
  }
  x.fill(s.p);
  off.commit();

  bakedCache.set(key, off);
  return off;
}

export interface SfxOptions {
  size?: number;
  rot?: number;
  life?: number;
  col?: string;
  edge?: string;
  dots?: boolean;
  layer?: SakugaLayer | null;
}

export function hollow(): Pick<SfxOptions, "col" | "edge"> {
  return { col: "#ffffff", edge: P.ink };
}

export function dotted(): Pick<SfxOptions, "dots" | "edge"> {
  return { dots: true, edge: P.ink };
}

export function paintWord(
  name: SakugaWordName | string,
  opts: { col?: string; edge?: string; dots?: boolean } = {},
): OffscreenCanvas | null {
  return bakeWord(
    name,
    opts.col ?? P.sfx[0],
    opts.edge ?? P.sfx[1],
    Boolean(opts.dots),
  );
}

/** Spawns a spring-popping brushed katakana sound-effect word on the VFX layer. */
export function sfx(
  name: SakugaWordName | string,
  x: number,
  y: number,
  { size = 68, rot = -0.12, life = 0.95, col, edge, dots, layer }: SfxOptions = {},
): void {
  const shape = getWordShape(name);
  if (!shape) return;
  const scaledSize = size * tune.sfxSize * tune.fxScale;
  const sp = new Spring(0.2, 520, 17);
  sp.to = 1;
  let lastT = 0;
  const baked = bakeWord(name, col ?? P.sfx[0], edge ?? P.sfx[1], Boolean(dots));
  if (!baked) return;
  const k0 = scaledSize / shape.w;
  add(
    life,
    (g, k, t) => {
      const sc = sp.step(t - lastT) * (1 - inn(clamp((k - 0.85) / 0.15))) * k0;
      lastT = t;
      if (sc <= 0.001) return;
      g.translate(x + Math.sin(t * 31) * 0.8, y + Math.cos(t * 27) * 0.8);
      g.rotate(rot + Math.sin(t * 6) * 0.03);
      g.drawImage(
        baked,
        (-baked.width / 2) * sc,
        (-baked.height / 2) * sc,
        baked.width * sc,
        baked.height * sc,
      );
    },
    layer,
  );
}

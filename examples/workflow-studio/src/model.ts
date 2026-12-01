import { STUDIO } from "./theme.ts";

export type StudioTier = "1x" | "2x" | "4x";
export type StudioMode = "interactive" | "bezier" | "camera" | "typography" | "tour";
export type NodeKind = "media" | "spline" | "typography" | "composite";

export interface StudioPort {
  id: string;
  label: string;
  offsetY: number;
  color: string;
}

export interface StudioNode {
  id: number;
  title: string;
  subtitle: string;
  kind: NodeKind;
  stage: number;
  x: number;
  y: number;
  width: number;
  height: number;
  accent: string;
  imageSource: string;
  secondaryHash: string;
  metricValue: string;
  metricDelta: string;
  curveSeed: number;
  inputs: readonly StudioPort[];
  outputs: readonly StudioPort[];
  hubAnimated: boolean;
}

export interface StudioWire {
  id: number;
  fromNode: number;
  fromPort: number;
  toNode: number;
  toPort: number;
  colorA: string;
  colorB: string;
  bandwidth: string;
  active: boolean;
}

export interface StudioGraph {
  tier: StudioTier;
  nodes: StudioNode[];
  wires: StudioWire[];
}

function splitMix32(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x9e3779b9) >>> 0;
    let z = state;
    z = Math.imul(z ^ (z >>> 16), 0x85ebca6b) >>> 0;
    z = Math.imul(z ^ (z >>> 13), 0xc2b2ae35) >>> 0;
    return ((z ^ (z >>> 16)) >>> 0) / 4294967296;
  };
}

const NODE_META: Record<
  NodeKind,
  { titles: readonly string[]; subtitles: readonly string[]; accent: string; width: number; height: number }
> = {
  media: {
    titles: ["Plate Decoder", "LUT Scope", "Mip Calibration", "Key Matte"],
    subtitles: ["RGBA8 · Mipmap", "16-bit Scope", "Linear UV Grid", "Alpha Pre-Mult"],
    accent: STUDIO.wireCyan,
    width: 244,
    height: 196,
  },
  spline: {
    titles: ["Cubic Transfer", "Tone Envelope", "Bezier Remap", "Gamma Knee"],
    subtitles: ["C2 Hermite", "ACES Filmic", "Bezier LUT", "Highlight Roll"],
    accent: STUDIO.wireAmber,
    width: 244,
    height: 184,
  },
  typography: {
    titles: ["Locale Typeset", "Diff Captioner", "Bidi Subtitles", "Glyph Telemetry"],
    subtitles: ["CJK + RTL + Mono", "SpanGradient", "Parley Wrap", "Tabular Runs"],
    accent: STUDIO.wireTeal,
    width: 264,
    height: 204,
  },
  composite: {
    titles: ["Optical Merge", "Stage Output", "Chroma Grade", "Final Bus"],
    subtitles: ["ColorFilter", "Premult Over", "120Hz Target", "Surface Out"],
    accent: STUDIO.wireRose,
    width: 236,
    height: 180,
  },
};

const IMAGES = [
  "asset:render-preview.png",
  "asset:lut-wheel.png",
  "asset:uv-grid.png",
  "asset:portrait-card.png",
] as const;
const HASHES = [
  "blurhash:LEHV6nWB2yk8pyo0adR*.7kCMdnj",
  "thumbhash:XWmGEooooIeSiIigkgjad3B3hoiHeHg=",
] as const;

export function createStudioGraph(tier: StudioTier): StudioGraph {
  const rng = splitMix32(tier === "1x" ? 101 : tier === "2x" ? 202 : 404);
  const stageCount = tier === "1x" ? 5 : tier === "2x" ? 6 : 8;
  const rowsPerStage = tier === "1x" ? [3, 4, 4, 4, 3] : tier === "2x" ? [5, 6, 7, 7, 6, 5] : [8, 9, 10, 10, 10, 9, 8, 8];
  const kinds: readonly NodeKind[] = ["media", "spline", "typography", "composite"];
  const nodes: StudioNode[] = [];

  for (let stage = 0; stage < stageCount; stage++) {
    const count = rowsPerStage[stage] ?? 4;
    for (let row = 0; row < count; row++) {
      const id = nodes.length;
      const kind = stage === 0
        ? (row % 2 === 0 ? "media" : "typography")
        : stage === stageCount - 1
          ? "composite"
          : kinds[(stage + row) % kinds.length]!;
      const meta = NODE_META[kind];
      const title = `${meta.titles[(id + row) % meta.titles.length]} ${String(id + 1).padStart(2, "0")}`;
      const jitterX = (rng() - 0.5) * 32;
      const jitterY = (rng() - 0.5) * 24;
      const x = 44 + stage * 308 + jitterX;
      const y = 64 + row * 226 + (stage % 2 === 1 ? 64 : 0) + jitterY;
      const inCount = stage === 0 ? 0 : 2;
      const outCount = stage === stageCount - 1 ? 1 : 2;
      const inputs: StudioPort[] = Array.from({ length: inCount }, (_, portIdx) => ({
        id: `in-${id}-${portIdx}`,
        label: portIdx === 0 ? "rgba" : "ctrl",
        offsetY: 48 + portIdx * 28,
        color: portIdx === 0 ? meta.accent : STUDIO.wireViolet,
      }));
      const outputs: StudioPort[] = Array.from({ length: outCount }, (_, portIdx) => ({
        id: `out-${id}-${portIdx}`,
        label: portIdx === 0 ? "out" : "aux",
        offsetY: 48 + portIdx * 28,
        color: portIdx === 0 ? meta.accent : STUDIO.wireAmber,
      }));
      const hubAnimated = (stage >= 1 && stage <= stageCount - 2) && id % 3 === 1;
      nodes.push({
        id,
        title,
        subtitle: meta.subtitles[(id + stage) % meta.subtitles.length]!,
        kind,
        stage,
        x: Math.round(x),
        y: Math.round(y),
        width: meta.width,
        height: meta.height,
        accent: meta.accent,
        imageSource: IMAGES[id % IMAGES.length]!,
        secondaryHash: HASHES[id % HASHES.length]!,
        metricValue: `${(118.2 + (id % 7) * 0.25).toFixed(1)} fps`,
        metricDelta: `+${(1.4 + (id % 5) * 0.3).toFixed(1)} ms`,
        curveSeed: (id % 9) + 1,
        inputs,
        outputs,
        hubAnimated,
      });
    }
  }

  const byStage: StudioNode[][] = Array.from({ length: stageCount }, () => []);
  for (const node of nodes) byStage[node.stage]!.push(node);

  const wires: StudioWire[] = [];
  for (let stage = 0; stage < stageCount - 1; stage++) {
    const left = byStage[stage]!;
    const right = byStage[stage + 1]!;
    for (let i = 0; i < left.length; i++) {
      const src = left[i]!;
      const primaryDst = right[i % right.length]!;
      wires.push({
        id: wires.length,
        fromNode: src.id,
        fromPort: 0,
        toNode: primaryDst.id,
        toPort: 0,
        colorA: src.accent,
        colorB: primaryDst.accent,
        bandwidth: `${4 + (wires.length % 4) * 2}K · 16f`,
        active: src.hubAnimated || primaryDst.hubAnimated || wires.length % 4 === 0,
      });
      if (src.outputs.length > 1 && right.length > 1) {
        const auxDst = right[(i + 1) % right.length]!;
        wires.push({
          id: wires.length,
          fromNode: src.id,
          fromPort: 1,
          toNode: auxDst.id,
          toPort: Math.min(1, auxDst.inputs.length - 1),
          colorA: STUDIO.wireAmber,
          colorB: auxDst.accent,
          bandwidth: `bezier · ${((wires.length % 7) + 1) * 12} Hz`,
          active: auxDst.hubAnimated || wires.length % 5 === 0,
        });
      }
    }
  }

  return { tier, nodes, wires };
}

export function cubicPoint(
  p0x: number,
  p0y: number,
  c1x: number,
  c1y: number,
  c2x: number,
  c2y: number,
  p3x: number,
  p3y: number,
  t: number,
): { x: number; y: number; angle: number } {
  const mt = 1 - t;
  const x = mt * mt * mt * p0x + 3 * mt * mt * t * c1x + 3 * mt * t * t * c2x + t * t * t * p3x;
  const y = mt * mt * mt * p0y + 3 * mt * mt * t * c1y + 3 * mt * t * t * c2y + t * t * t * p3y;
  const dx = 3 * mt * mt * (c1x - p0x) + 6 * mt * t * (c2x - c1x) + 3 * t * t * (p3x - c2x);
  const dy = 3 * mt * mt * (c1y - p0y) + 6 * mt * t * (c2y - c1y) + 3 * t * t * (p3y - c2y);
  return { x, y, angle: Math.atan2(dy, dx) };
}

import { registerShaderProgram } from "impasto/canvas";
import { AURORA_PRESETS, GLASS_SPEC, type AuroraPresetName } from "./tokens";

export interface FeatherGradientConfig {
  /** Preset interpolation factor in `[0.2, 0.8]` (higher = clearer, lower = darker). */
  degree?: number;
  /** Top starting blackness opacity `[0..1]`. Default `1.0`. */
  startOpacity?: number;
  /** Bottom floor dark tint opacity `[0..0.55]`. Default `0.18`. */
  floorOpacity?: number;
  /** Ratio of shell height from the top that holds `startOpacity`. */
  anchorLength?: number;
  /** Ratio of shell height over which `startOpacity` feathers to `floorOpacity`. */
  featherLength?: number;
  /** Hermite smoothstep power curve exponent (`>= 0.25`). */
  curveSteepness?: number;
}

export interface ResolvedFeatherGradient {
  startOpacity: number;
  floorOpacity: number;
  anchorLength: number;
  featherLength: number;
  curveSteepness: number;
}

const clamp01 = (v: number) => Math.max(0, Math.min(1, v));

/**
 * Resolves parametric top-to-bottom dark feather curve parameters (`liquid-glass.md §2.4`).
 * Interpolates across the spec reference points `(0.8, 0.45, 0.2)` when `degree` is used,
 * while honoring any explicit parameter override and ensuring `anchorLength + featherLength <= 1`.
 */
export function resolveFeatherGradient(config?: FeatherGradientConfig): ResolvedFeatherGradient {
  const deg = Math.max(
    GLASS_SPEC.islandDegree.min,
    Math.min(GLASS_SPEC.islandDegree.max, config?.degree ?? GLASS_SPEC.islandDegree.default),
  );

  let autoAnchor: number;
  let autoFeather: number;
  let autoSteep: number;
  if (deg >= 0.45) {
    const t = (deg - 0.45) / (0.8 - 0.45);
    autoAnchor = 0.369 + (0.06 - 0.369) * t;
    autoFeather = 0.486 + (0.62 - 0.486) * t;
    autoSteep = 1.65 + (2.0 - 1.65) * t;
  } else {
    const t = (deg - 0.2) / (0.45 - 0.2);
    autoAnchor = 0.70 + (0.369 - 0.70) * t;
    autoFeather = 0.28 + (0.486 - 0.28) * t;
    autoSteep = 1.40 + (1.65 - 1.40) * t;
  }

  const startOpacity = clamp01(config?.startOpacity ?? 1.0);
  const floorOpacity = Math.max(
    GLASS_SPEC.islandFloorTint.min,
    Math.min(
      GLASS_SPEC.islandFloorTint.max,
      config?.floorOpacity ?? GLASS_SPEC.islandFloorTint.default,
    ),
  );
  const anchorLength = clamp01(config?.anchorLength ?? autoAnchor);
  const maxFeather = Math.max(0.01, 1 - anchorLength);
  const featherLength = Math.max(0.01, Math.min(maxFeather, config?.featherLength ?? autoFeather));
  const curveSteepness = Math.max(0.25, config?.curveSteepness ?? autoSteep);

  return {
    startOpacity,
    floorOpacity,
    anchorLength,
    featherLength,
    curveSteepness,
  };
}

/**
 * Samples the feather gradient opacity at normalized vertical coordinate `yNorm in [0, 1]`
 * for fallback CSS multi-stop gradients.
 */
export function sampleFeatherOpacity(resolved: ResolvedFeatherGradient, yNorm: number): number {
  const yn = clamp01(yNorm);
  const rawT = clamp01((yn - resolved.anchorLength) / Math.max(resolved.featherLength, 0.001));
  const s = rawT * rawT * (3 - 2 * rawT);
  const keep = Math.pow(Math.max(0, 1 - s), resolved.curveSteepness);
  return resolved.floorOpacity + (resolved.startOpacity - resolved.floorOpacity) * keep;
}

/** Builds a smooth multi-stop CSS linear-gradient string for material fallback shells. */
export function buildFeatherCssGradient(config?: FeatherGradientConfig, stops = 10): string {
  const resolved = resolveFeatherGradient(config);
  const list: string[] = [];
  for (let i = 0; i <= stops; i++) {
    const pct = i / stops;
    const op = sampleFeatherOpacity(resolved, pct);
    list.push(`rgba(0, 0, 0, ${op.toFixed(3)}) ${(pct * 100).toFixed(1)}%`);
  }
  return `linear-gradient(to bottom, ${list.join(", ")})`;
}

export const LIQUID_GLASS_SKSL = `
uniform float2 iResolution;
uniform shader iBackdrop;

uniform float radius;
uniform float curve;
uniform float depth;
uniform float bend;
uniform float split;
uniform float zoom;
uniform float saturation;
uniform float gain;
uniform float4 tint;
uniform float rim_width;
uniform float rim_shine;
uniform float glow_reach;
uniform float rim_mode;
uniform float4 edge_col;
uniform float2 ptr;
uniform float press_glow;
uniform float dark_mode;
uniform float top_shade;
uniform float refract_enabled;
uniform float feather_start;
uniform float feather_floor;
uniform float feather_anchor;
uniform float feather_len;
uniform float feather_steep;
uniform float packed31;

half4 sample_backdrop(float2 uv, float2 sz) {
  float2 c = clamp(uv * sz, float2(0.5), max(sz - float2(0.5), float2(0.5)));
  half4 s = iBackdrop.eval(c);
  float a = float(s.a);
  return half4(half3(float3(s.rgb) / max(a, 1e-5)), s.a);
}

half4 main(float2 pos) {
  float2 size = max(iResolution, float2(1.0));
  float curve_v = max(curve, 2.0);
  float depth_v = max(depth, 0.001);
  float zoom_v = max(zoom, 0.2);
  float rim_w = max(rim_width, 0.5);
  float glow_r = max(glow_reach, 1.0);

  bool separates_tint = packed31 >= 1.5;
  float sheen = max(0.0, packed31 - (separates_tint ? 2.0 : 0.0));

  float2 eps2 = float2(1e-5);
  float3 one3 = float3(1.0);
  float2 half_size = size * 0.5;
  float max_r = max(0.5, min(half_size.x, half_size.y));
  float r = min(radius, max_r);
  float2 offset = pos - half_size;

  float sx = offset.x >= 0.0 ? 1.0 : -1.0;
  float sy = offset.y >= 0.0 ? 1.0 : -1.0;
  float2 corner = abs(offset) - half_size + float2(r);
  float edge;
  float2 rim_n;
  if (curve_v <= 2.01 || r <= 0.5 || corner.x <= 0.0 || corner.y <= 0.0) {
    edge = length(max(corner, float2(0.0))) + min(max(corner.x, corner.y), 0.0) - r;
    if (corner.x > 0.0 && corner.y > 0.0) {
      rim_n = normalize(corner);
    } else {
      rim_n = corner.x > corner.y ? float2(1.0, 0.0) : float2(0.0, 1.0);
    }
  } else {
    float2 at = max(corner / r, eps2);
    float m = max(at.x, at.y);
    float2 s = at / m;
    float2 p = pow(max(s, eps2), float2(curve_v));
    float k = pow(p.x + p.y, 1.0 / curve_v);
    float2 g = pow(max(s / k, eps2), float2(curve_v - 1.0));
    edge = (m * k - 1.0) / max(length(g), 1e-5) * r;
    rim_n = normalize(max(g, eps2));
  }
  float2 rim_dir = float2(sx, sy) * rim_n;

  float turn = clamp(max(r, depth_v), 0.5, max_r);
  float2 rc = abs(offset) - half_size + float2(turn);
  float2 out_dir;
  if (rc.x > 0.0 && rc.y > 0.0) {
    if (curve_v <= 2.01) {
      out_dir = float2(sx, sy) * normalize(rc);
    } else {
      float rm = max(max(rc.x, rc.y), 1e-5);
      float2 np = pow(max(rc / rm, eps2), float2(curve_v - 1.0));
      out_dir = float2(sx, sy) * normalize(max(np, eps2));
    }
  } else if (rc.x > rc.y) {
    out_dir = float2(sx, 0.0);
  } else {
    out_dir = float2(0.0, sy);
  }

  float2 inv_size = 1.0 / size;
  float x = clamp(-edge / depth_v, 0.0, 1.0);
  float pull = bend * (1.0 - sqrt(max(0.0, (2.0 - x) * x)));
  float2 uv0 = (half_size + offset / zoom_v - out_dir * pull) * inv_size;
  float spread_px = pull * split;

  float4 shown;
  if (abs(spread_px) < 0.2) {
    shown = float4(sample_backdrop(clamp(uv0, 0.0, 1.0), size));
  } else {
    float2 duv = out_dir * spread_px * inv_size;
    float4 t0 = float4(sample_backdrop(clamp(uv0 + duv, 0.0, 1.0), size));
    float4 t1 = float4(sample_backdrop(clamp(uv0, 0.0, 1.0), size));
    float4 t2 = float4(sample_backdrop(clamp(uv0 - duv, 0.0, 1.0), size));
    shown = float4(
      t0.r * 0.65 + t1.r * 0.35,
      t1.g,
      t1.b * 0.35 + t2.b * 0.65,
      (t0.a + t1.a + t2.a) * 0.333333
    );
  }

  float3 rgb = shown.rgb;
  float3 scaled = clamp(rgb * gain, 0.0, 1.0);
  float luma = dot(scaled, float3(0.2126, 0.7152, 0.0722));
  rgb = clamp(mix(float3(luma), scaled, saturation), 0.0, 1.0);

  float tint_a = clamp(tint.a, 0.0, 1.0);
  float out_a = clamp(shown.a + (1.0 - shown.a) * tint_a, 0.0, 1.0);
  rgb = mix(rgb * (separates_tint ? 0.94 : 1.0), tint.rgb, tint_a);

  float yn = clamp(pos.y * inv_size.y, 0.0, 1.0);
  if (sheen > 0.001) {
    float top_glaze = min(0.16, sheen * pow(max(1.0 - yn, 1e-5), 2.1));
    rgb = mix(rgb, one3, top_glaze);
  }

  if (press_glow > 0.0005) {
    float2 uv = pos * inv_size;
    float d_ptr = length((uv - ptr) * float2(size.x * inv_size.y, 1.0));
    rgb = mix(rgb, one3, min(0.24, exp(-3.4 * d_ptr * d_ptr) * press_glow));
  }

  float inside = max(0.0, -edge);
  float cover = clamp(0.5 - edge, 0.0, 1.0);

  float rim_t = 0.0;
  if (rim_shine > 0.001) {
    if (rim_mode < 0.5) {
      float diag_x = abs(rim_dir.x + rim_dir.y);
      float rw = rim_w * sqrt(max(1.0, diag_x));
      if (inside < rw) {
        float sr = inside / max(rw, 0.5);
        rim_t = rim_shine * pow(max(clamp(diag_x, 0.0, 1.0), 1e-5), 1.5) * (1.0 - pow(max(sr, 1e-5), 1.5));
      }
    } else if (rim_mode < 1.5) {
      float yf = abs(rim_dir.y);
      float line_a = inside < rim_w ? 1.0 - pow(max(inside / rim_w, 1e-5), 1.5) : 0.0;
      float soft_a = 0.31 * exp(-inside / 2.1) * clamp(1.0 - inside / 7.0, 0.0, 1.0);
      rim_t = rim_shine * (yf * yf * yf) * max(line_a, soft_a);
    } else {
      float line_a = clamp(1.0 - inside / rim_w, 0.0, 1.0);
      float glow_a = clamp(1.0 - inside / glow_r, 0.0, 1.0);
      float key_l = clamp(dot(rim_dir, float2(-0.7071, -0.7071)), 0.0, 1.0);
      float fill_l = clamp(dot(rim_dir, float2(0.7071, 0.7071)), 0.0, 1.0);
      rim_t = rim_shine * (0.3 + 0.7 * max(key_l, 0.6 * fill_l)) * max(line_a * line_a, 0.45 * glow_a * glow_a);
    }
  }

  float edge_w = (edge_col.a > 0.001 && inside < 0.75) ? clamp(1.0 - inside / 0.75, 0.0, 1.0) * edge_col.a : 0.0;
  float rim_cov = clamp(rim_t, 0.0, 1.0);
  float ea = edge_w * (1.0 - rim_cov);
  if (rim_cov + ea > 0.001) {
    rgb = rgb * (1.0 - rim_cov - ea) + one3 * rim_cov + edge_col.rgb * ea;
    out_a = clamp(out_a + (1.0 - out_a) * (rim_cov + ea), 0.0, 1.0);
  }

  if (feather_start > 0.001 || feather_floor > 0.001) {
    float smooth_t = smoothstep(0.0, 1.0, (yn - feather_anchor) / max(feather_len, 0.001));
    float keep = pow(max(1.0 - smooth_t, 1e-5), max(feather_steep, 0.25));
    float feather_a = clamp(mix(feather_floor, feather_start, keep), 0.0, 1.0);
    rgb = rgb * (1.0 - feather_a);
    out_a = clamp(out_a + (1.0 - out_a) * feather_a, 0.0, 1.0);
  }

  float final_a = clamp(out_a * cover, 0.0, 1.0);
  return half4(half3(clamp(rgb, float3(0.0), float3(1.0)) * final_a), half(final_a));
}
`;

export const AURORA_SKSL = `
uniform float2 iResolution;
uniform float iTime;

uniform float3 stop0;
uniform float3 stop1;
uniform float3 stop2;
uniform float3 radial_rgb;
uniform float radial_opacity;
uniform float2 scrim_top;
uniform float2 scrim_bot;
uniform float radius;
uniform float curve;
uniform float border_w;
uniform float border_top_a;
uniform float border_mid_a;
uniform float border_bot_a;
uniform float animate;
uniform float aurora_intensity;

half4 main(float2 pos) {
  float2 size = max(iResolution, float2(1.0));
  float curve_v = max(curve, 2.0);
  float2 inv_size = float2(1.0) / size;
  float2 uv = pos * inv_size;

  float cover = 1.0;
  float inside = 100.0;
  if (radius > 0.5) {
    float2 half_size = size * 0.5;
    float max_r = max(0.5, min(half_size.x, half_size.y));
    float r = min(radius, max_r);
    float2 offset = pos - half_size;
    float2 z2 = float2(0.0);
    float2 corner = abs(offset) - half_size + float2(r);
    float edge;
    if (curve_v <= 2.01 || r <= 0.5 || corner.x <= 0.0 || corner.y <= 0.0) {
      edge = length(max(corner, z2)) + min(max(corner.x, corner.y), 0.0) - r;
    } else {
      float2 at = max(corner / r, float2(1e-5));
      float m = max(at.x, at.y);
      float2 s = at / m;
      float2 p = pow(max(s, float2(1e-5)), float2(curve_v));
      float k = pow(p.x + p.y, 1.0 / curve_v);
      float2 g = pow(max(s / k, float2(1e-5)), float2(curve_v - 1.0));
      edge = (m * k - 1.0) / max(length(g), 1e-5) * r;
    }
    cover = clamp(0.5 - edge, 0.0, 1.0);
    inside = max(0.0, -edge);
  }

  float base_luma = mix(scrim_top.x, scrim_bot.x, uv.y);
  float3 rgb = float3(base_luma);
  float out_a = mix(scrim_top.y, scrim_bot.y, uv.y);

  if (aurora_intensity > 0.001) {
    float t = iTime * 0.35 * animate;
    float w1 = 0.5 + 0.5 * sin(uv.x * 3.1 - uv.y * 2.4 + t * 0.8);
    float w2 = 0.5 + 0.5 * cos(uv.x * 2.2 + uv.y * 3.7 - t * 0.55);
    float ribbon = exp(-3.4 * pow(uv.y - (0.28 + 0.14 * (w1 - 0.5)), 2.0));
    float plume = exp(-2.8 * pow(uv.x - (0.52 + 0.18 * (w2 - 0.5)), 2.0)) * (1.0 - uv.y * 0.65);

    float3 aurora_col = mix(stop0, stop1, w1 * 0.72) * ribbon * 0.24
      + mix(stop2, stop1, w2 * 0.5) * plume * 0.16;

    float aspect = size.x / size.y;
    float d_top = length((uv - float2(0.5, 0.02)) * float2(aspect, 1.0));
    float halo = exp(-4.5 * d_top * d_top) * radial_opacity;

    rgb = rgb + (aurora_col + radial_rgb * halo) * aurora_intensity;
  }

  if (border_w > 0.01 && inside < border_w + 0.5) {
    float b_cov = clamp(1.0 - inside / max(border_w, 0.5), 0.0, 1.0);
    float b_top_mid = mix(border_top_a, border_mid_a, smoothstep(0.0, 0.42, uv.y));
    float b_alpha = mix(b_top_mid, border_bot_a, smoothstep(0.42, 1.0, uv.y)) * b_cov;
    rgb = mix(rgb, float3(1.0), b_alpha);
    out_a = max(out_a, b_alpha);
  }

  float final_a = clamp(out_a, 0.0, 1.0) * cover;
  return half4(half3(clamp(rgb, float3(0.0), float3(1.0)) * final_a), half(final_a));
}
`;

let cachedProgramId: number | null = null;
let cachedAuroraStaticId: number | null = null;
let cachedAuroraAnimatedId: number | null = null;

/** Lazily registers the SkSL Liquid Glass shader program. */
export function getLiquidGlassShader(): number {
  if (cachedProgramId === null) {
    try {
      cachedProgramId = registerShaderProgram("glisse-liquid-glass", LIQUID_GLASS_SKSL, false);
    } catch {
      cachedProgramId = -1;
    }
  }
  return cachedProgramId;
}

/** Lazily registers the dark micro-aurora SkSL shader program. */
export function getAuroraShader(animated = true): number {
  if (animated) {
    if (cachedAuroraAnimatedId === null) {
      try {
        cachedAuroraAnimatedId = registerShaderProgram("glisse-aurora-live", AURORA_SKSL, true);
      } catch {
        cachedAuroraAnimatedId = -1;
      }
    }
    return cachedAuroraAnimatedId;
  }
  if (cachedAuroraStaticId === null) {
    try {
      cachedAuroraStaticId = registerShaderProgram("glisse-aurora-static", AURORA_SKSL, false);
    } catch {
      cachedAuroraStaticId = -1;
    }
  }
  return cachedAuroraStaticId;
}

export interface LiquidGlassUniformInput {
  radius: number;
  curve: number;
  depth: number;
  bend: number;
  split: number;
  zoom: number;
  saturation: number;
  gain: number;
  tint: readonly [number, number, number, number];
  rimWidth: number;
  rimShine: number;
  glowReach: number;
  rimMode: 0 | 1 | 2;
  edgeColor: readonly [number, number, number, number];
  pointerX: number;
  pointerY: number;
  pressGlow: number;
  darkMode: boolean;
  topShade: number;
  refractEnabled: boolean;
  feather?: ResolvedFeatherGradient;
  separatesTint?: boolean;
  sheen?: number;
}

/** Packs Liquid Glass optical parameters into a 128-byte little-endian Float32 uniform array. */
export function packGlassUniforms(input: LiquidGlassUniformInput): Uint8Array {
  const buf = new ArrayBuffer(128);
  const f32 = new Float32Array(buf);
  const finite = (v: number, fallback = 0) => (Number.isFinite(v) ? v : fallback);

  f32[0] = finite(input.radius, 0);
  f32[1] = finite(input.curve, 2);
  f32[2] = finite(input.depth, 8);
  f32[3] = input.refractEnabled ? finite(input.bend, 0) : 0;
  f32[4] = finite(input.split, 0);
  f32[5] = finite(input.zoom, 1);
  f32[6] = finite(input.saturation, 1.5);
  f32[7] = finite(input.gain, 1.0);

  f32[8] = finite(input.tint[0]);
  f32[9] = finite(input.tint[1]);
  f32[10] = finite(input.tint[2]);
  f32[11] = finite(input.tint[3]);

  f32[12] = finite(input.rimWidth, 1.25);
  f32[13] = finite(input.rimShine, 0.65);
  f32[14] = finite(input.glowReach, 7.0);
  f32[15] = input.rimMode;

  f32[16] = finite(input.edgeColor[0]);
  f32[17] = finite(input.edgeColor[1]);
  f32[18] = finite(input.edgeColor[2]);
  f32[19] = finite(input.edgeColor[3]);

  f32[20] = finite(input.pointerX, 0.5);
  f32[21] = finite(input.pointerY, 0.5);
  f32[22] = finite(input.pressGlow, 0) * (input.darkMode ? 0.30 : 0.22);
  f32[23] = input.darkMode ? 1 : 0;
  f32[24] = finite(input.topShade, 0);
  f32[25] = input.refractEnabled ? 1 : 0;

  if (input.feather) {
    f32[26] = finite(input.feather.startOpacity, 0);
    f32[27] = finite(input.feather.floorOpacity, 0);
    f32[28] = finite(input.feather.anchorLength, 0);
    f32[29] = finite(input.feather.featherLength, 0.5);
    f32[30] = finite(input.feather.curveSteepness, 1.65);
  }

  const sheen = Math.max(0, Math.min(0.95, finite(input.sheen ?? 0, 0)));
  f32[31] = (input.separatesTint ? 2.0 : 0.0) + sheen;

  return new Uint8Array(buf);
}

export interface AuroraUniformInput {
  preset: AuroraPresetName;
  radius?: number;
  curve?: number;
  borderWidth?: number;
  highContrast?: boolean;
  reduceTransparency?: boolean;
  reduceMotion?: boolean;
  scrimOpacityScale?: number;
}

/** Packs dark micro-aurora & top-lit window border uniforms into 128 bytes. */
export function packAuroraUniforms(input: AuroraUniformInput): Uint8Array {
  const buf = new ArrayBuffer(128);
  const f32 = new Float32Array(buf);
  const p = AURORA_PRESETS[input.preset];
  const reduceT = Boolean(input.reduceTransparency);
  const hc = Boolean(input.highContrast);
  const scrimScale = input.scrimOpacityScale ?? 1.0;

  f32[0] = p.stop0[0];
  f32[1] = p.stop0[1];
  f32[2] = p.stop0[2];
  f32[3] = p.stop1[0];
  f32[4] = p.stop1[1];
  f32[5] = p.stop1[2];
  f32[6] = p.stop2[0];
  f32[7] = p.stop2[1];
  f32[8] = p.stop2[2];
  f32[9] = p.radialRgb[0];
  f32[10] = p.radialRgb[1];
  f32[11] = p.radialRgb[2];
  f32[12] = p.radialOpacity;

  f32[13] = 0.062;
  f32[14] = reduceT ? 0.98 : Math.min(1, 0.84 * scrimScale);
  f32[15] = 0.080;
  f32[16] = reduceT ? 0.98 : Math.min(1, 0.90 * scrimScale);

  f32[17] = input.radius ?? 0;
  f32[18] = input.curve ?? 5.0;
  f32[19] = input.borderWidth ?? 0.75;
  f32[20] = hc ? 0.44 : 0.24;
  f32[21] = hc ? 0.20 : 0.08;
  f32[22] = 0.04;
  f32[23] = input.reduceMotion ? 0 : 1;
  f32[24] = reduceT ? 0 : 1;

  return new Uint8Array(buf);
}

import { registerShaderProgram } from "impasto";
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

export const LIQUID_GLASS_WGSL = `
fn effect_main(pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
  let radius = effect_uniform(0u);
  let curve = max(effect_uniform(1u), 2.0);
  let depth = max(effect_uniform(2u), 0.001);
  let bend = effect_uniform(3u);
  let split = effect_uniform(4u);
  let zoom = max(effect_uniform(5u), 0.2);
  let saturation = effect_uniform(6u);
  let gain = effect_uniform(7u);

  let tint = vec4<f32>(
    effect_uniform(8u),
    effect_uniform(9u),
    effect_uniform(10u),
    effect_uniform(11u)
  );
  let rim_width = max(effect_uniform(12u), 0.5);
  let rim_shine = effect_uniform(13u);
  let glow_reach = max(effect_uniform(14u), 1.0);
  let rim_mode = effect_uniform(15u);

  let edge_col = vec4<f32>(
    effect_uniform(16u),
    effect_uniform(17u),
    effect_uniform(18u),
    effect_uniform(19u)
  );

  let ptr = vec2<f32>(effect_uniform(20u), effect_uniform(21u));
  let press_glow = effect_uniform(22u);

  let feather_start = effect_uniform(26u);
  let feather_floor = effect_uniform(27u);
  let feather_anchor = effect_uniform(28u);
  let feather_len = effect_uniform(29u);
  let feather_steep = effect_uniform(30u);

  let packed31 = effect_uniform(31u);
  let separates_tint = packed31 >= 1.5;
  let sheen = max(0.0, packed31 - select(0.0, 2.0, separates_tint));

  let eps2 = vec2<f32>(1e-5);
  let one3 = vec3<f32>(1.0);
  let half_size = size * 0.5;
  let max_r = max(0.5, min(half_size.x, half_size.y));
  let r = min(radius, max_r);
  let offset = pos - half_size;

  let sx = select(-1.0, 1.0, offset.x >= 0.0);
  let sy = select(-1.0, 1.0, offset.y >= 0.0);
  let corner = abs(offset) - half_size + vec2<f32>(r);
  var edge: f32;
  var rim_n: vec2<f32>;
  if (curve <= 2.01 || r <= 0.5 || corner.x <= 0.0 || corner.y <= 0.0) {
    edge = length(max(corner, vec2<f32>(0.0))) + min(max(corner.x, corner.y), 0.0) - r;
    if (corner.x > 0.0 && corner.y > 0.0) {
      rim_n = normalize(corner);
    } else {
      rim_n = select(vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), corner.x > corner.y);
    }
  } else {
    let at = max(corner / r, eps2);
    let m = max(at.x, at.y);
    let s = at / m;
    let p = pow(max(s, eps2), vec2<f32>(curve));
    let k = pow(p.x + p.y, 1.0 / curve);
    let g = pow(max(s / k, eps2), vec2<f32>(curve - 1.0));
    edge = (m * k - 1.0) / max(length(g), 1e-5) * r;
    rim_n = normalize(max(g, eps2));
  }
  let rim_dir = vec2<f32>(sx, sy) * rim_n;

  let turn = clamp(max(r, depth), 0.5, max_r);
  let rc = abs(offset) - half_size + vec2<f32>(turn);
  var out_dir: vec2<f32>;
  if (rc.x > 0.0 && rc.y > 0.0) {
    if (curve <= 2.01) {
      out_dir = vec2<f32>(sx, sy) * normalize(rc);
    } else {
      let rm = max(max(rc.x, rc.y), 1e-5);
      let np = pow(max(rc / rm, eps2), vec2<f32>(curve - 1.0));
      out_dir = vec2<f32>(sx, sy) * normalize(max(np, eps2));
    }
  } else if (rc.x > rc.y) {
    out_dir = vec2<f32>(sx, 0.0);
  } else {
    out_dir = vec2<f32>(0.0, sy);
  }

  let inv_size = 1.0 / max(size, vec2<f32>(1.0));
  let x = saturate(-edge / depth);
  let pull = bend * (1.0 - sqrt(max(0.0, (2.0 - x) * x)));
  let uv0 = (half_size + offset / zoom - out_dir * pull) * inv_size;
  let spread_px = pull * split;

  var shown: vec4<f32>;
  if (abs(spread_px) < 0.2) {
    shown = effect_sample(0u, saturate(uv0));
  } else {
    let duv = out_dir * spread_px * inv_size;
    let t0 = effect_sample(0u, saturate(uv0 + duv));
    let t1 = effect_sample(0u, saturate(uv0));
    let t2 = effect_sample(0u, saturate(uv0 - duv));
    shown = vec4<f32>(
      t0.r * 0.65 + t1.r * 0.35,
      t1.g,
      t1.b * 0.35 + t2.b * 0.65,
      (t0.a + t1.a + t2.a) * 0.333333
    );
  }

  var rgb = pow(max(shown.rgb, vec3<f32>(1e-6)), vec3<f32>(1.0 / 2.2));
  let scaled = saturate(rgb * gain);
  let luma = dot(scaled, vec3<f32>(0.2126, 0.7152, 0.0722));
  rgb = saturate(mix(vec3<f32>(luma), scaled, saturation));

  let tint_a = saturate(tint.a);
  var out_a = saturate(shown.a + (1.0 - shown.a) * tint_a);
  rgb = mix(rgb * select(1.0, 0.94, separates_tint), tint.rgb, tint_a);

  let yn = saturate(pos.y * inv_size.y);
  if (sheen > 0.001) {
    let top_glaze = min(0.16, sheen * pow(max(1.0 - yn, 1e-5), 2.1));
    rgb = mix(rgb, one3, top_glaze);
  }

  if (press_glow > 0.0005) {
    let uv = pos * inv_size;
    let d_ptr = length((uv - ptr) * vec2<f32>(size.x * inv_size.y, 1.0));
    rgb = mix(rgb, one3, min(0.24, exp(-3.4 * d_ptr * d_ptr) * press_glow));
  }

  let inside = max(0.0, -edge);
  let cover = saturate(0.5 - edge);

  var rim_t = 0.0;
  if (rim_shine > 0.001) {
    if (rim_mode < 0.5) {
      let diag_x = abs(rim_dir.x + rim_dir.y);
      let rw = rim_width * sqrt(max(1.0, diag_x));
      if (inside < rw) {
        let sr = inside / max(rw, 0.5);
        rim_t = rim_shine * pow(max(saturate(diag_x), 1e-5), 1.5) * (1.0 - pow(max(sr, 1e-5), 1.5));
      }
    } else if (rim_mode < 1.5) {
      let yf = abs(rim_dir.y);
      let line_a = select(0.0, 1.0 - pow(max(inside / rim_width, 1e-5), 1.5), inside < rim_width);
      let soft_a = 0.31 * exp(-inside / 2.1) * saturate(1.0 - inside / 7.0);
      rim_t = rim_shine * (yf * yf * yf) * max(line_a, soft_a);
    } else {
      let line_a = saturate(1.0 - inside / rim_width);
      let glow_a = saturate(1.0 - inside / glow_reach);
      let key_l = saturate(dot(rim_dir, vec2<f32>(-0.7071, -0.7071)));
      let fill_l = saturate(dot(rim_dir, vec2<f32>(0.7071, 0.7071)));
      rim_t = rim_shine * (0.3 + 0.7 * max(key_l, 0.6 * fill_l)) * max(line_a * line_a, 0.45 * glow_a * glow_a);
    }
  }

  let edge_w = select(0.0, saturate(1.0 - inside / 0.75) * edge_col.a, edge_col.a > 0.001 && inside < 0.75);
  let rim_cov = saturate(rim_t);
  let ea = edge_w * (1.0 - rim_cov);
  if (rim_cov + ea > 0.001) {
    rgb = rgb * (1.0 - rim_cov - ea) + one3 * rim_cov + edge_col.rgb * ea;
    out_a = saturate(out_a + (1.0 - out_a) * (rim_cov + ea));
  }

  if (feather_start > 0.001 || feather_floor > 0.001) {
    let smooth_t = smoothstep(0.0, 1.0, (yn - feather_anchor) / max(feather_len, 0.001));
    let keep = pow(max(1.0 - smooth_t, 1e-5), max(feather_steep, 0.25));
    let feather_a = saturate(mix(feather_floor, feather_start, keep));
    rgb = rgb * (1.0 - feather_a);
    out_a = saturate(out_a + (1.0 - out_a) * feather_a);
  }

  let out_lin = pow(max(saturate(rgb), vec3<f32>(1e-6)), vec3<f32>(2.2));
  return vec4<f32>(out_lin, out_a * cover);
}
`;

export const AURORA_WGSL = `
fn effect_main(pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
  let stop0 = vec3<f32>(effect_uniform(0u), effect_uniform(1u), effect_uniform(2u));
  let stop1 = vec3<f32>(effect_uniform(3u), effect_uniform(4u), effect_uniform(5u));
  let stop2 = vec3<f32>(effect_uniform(6u), effect_uniform(7u), effect_uniform(8u));
  let radial_rgb = vec3<f32>(effect_uniform(9u), effect_uniform(10u), effect_uniform(11u));
  let radial_opacity = effect_uniform(12u);

  let scrim_top = vec2<f32>(effect_uniform(13u), effect_uniform(14u));
  let scrim_bot = vec2<f32>(effect_uniform(15u), effect_uniform(16u));

  let radius = effect_uniform(17u);
  let curve = max(effect_uniform(18u), 2.0);
  let border_w = effect_uniform(19u);
  let border_top_a = effect_uniform(20u);
  let border_mid_a = effect_uniform(21u);
  let border_bot_a = effect_uniform(22u);
  let animate = effect_uniform(23u);
  let aurora_intensity = effect_uniform(24u);

  let inv_size = vec2<f32>(1.0) / max(size, vec2<f32>(1.0));
  let uv = pos * inv_size;

  var cover = 1.0;
  var inside = 100.0;
  if (radius > 0.5) {
    let half_size = size * 0.5;
    let max_r = max(0.5, min(half_size.x, half_size.y));
    let r = min(radius, max_r);
    let offset = pos - half_size;
    let z2 = vec2<f32>(0.0);
    let corner = abs(offset) - half_size + vec2<f32>(r);
    var edge: f32;
    if (curve <= 2.01 || r <= 0.5 || corner.x <= 0.0 || corner.y <= 0.0) {
      edge = length(max(corner, z2)) + min(max(corner.x, corner.y), 0.0) - r;
    } else {
      let at = max(corner / r, vec2<f32>(1e-5));
      let m = max(at.x, at.y);
      let s = at / m;
      let p = pow(max(s, vec2<f32>(1e-5)), vec2<f32>(curve));
      let k = pow(p.x + p.y, 1.0 / curve);
      let g = pow(max(s / k, vec2<f32>(1e-5)), vec2<f32>(curve - 1.0));
      edge = (m * k - 1.0) / max(length(g), 1e-5) * r;
    }
    cover = clamp(0.5 - edge, 0.0, 1.0);
    inside = max(0.0, -edge);
  }

  let base_luma = mix(scrim_top.x, scrim_bot.x, uv.y);
  var rgb = vec3<f32>(base_luma);
  var out_a = mix(scrim_top.y, scrim_bot.y, uv.y);

  if (aurora_intensity > 0.001) {
    let t = effect_time() * 0.35 * animate;
    let w1 = 0.5 + 0.5 * sin(uv.x * 3.1 - uv.y * 2.4 + t * 0.8);
    let w2 = 0.5 + 0.5 * cos(uv.x * 2.2 + uv.y * 3.7 - t * 0.55);
    let ribbon = exp(-3.4 * pow(uv.y - (0.28 + 0.14 * (w1 - 0.5)), 2.0));
    let plume = exp(-2.8 * pow(uv.x - (0.52 + 0.18 * (w2 - 0.5)), 2.0)) * (1.0 - uv.y * 0.65);

    let aurora_col = mix(stop0, stop1, w1 * 0.72) * ribbon * 0.24
      + mix(stop2, stop1, w2 * 0.5) * plume * 0.16;

    let aspect = size.x / max(size.y, 1.0);
    let d_top = length((uv - vec2<f32>(0.5, 0.02)) * vec2<f32>(aspect, 1.0));
    let halo = exp(-4.5 * d_top * d_top) * radial_opacity;

    rgb = rgb + (aurora_col + radial_rgb * halo) * aurora_intensity;
  }

  if (border_w > 0.01 && inside < border_w + 0.5) {
    let b_cov = clamp(1.0 - inside / max(border_w, 0.5), 0.0, 1.0);
    let b_top_mid = mix(border_top_a, border_mid_a, smoothstep(0.0, 0.42, uv.y));
    let b_alpha = mix(b_top_mid, border_bot_a, smoothstep(0.42, 1.0, uv.y)) * b_cov;
    rgb = mix(rgb, vec3<f32>(1.0), b_alpha);
    out_a = max(out_a, b_alpha);
  }

  return vec4<f32>(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), clamp(out_a, 0.0, 1.0) * cover);
}
`;

let cachedProgramId: number | null = null;
let cachedAuroraStaticId: number | null = null;
let cachedAuroraAnimatedId: number | null = null;

/** Lazily registers the Naga-validated WGSL Liquid Glass shader program. */
export function getLiquidGlassShader(): number {
  if (cachedProgramId === null) {
    try {
      cachedProgramId = registerShaderProgram("glisse-liquid-glass", LIQUID_GLASS_WGSL, false);
    } catch {
      cachedProgramId = -1;
    }
  }
  return cachedProgramId;
}

/** Lazily registers the Naga-validated dark micro-aurora WGSL shader program. */
export function getAuroraShader(animated = true): number {
  if (animated) {
    if (cachedAuroraAnimatedId === null) {
      try {
        cachedAuroraAnimatedId = registerShaderProgram("glisse-aurora-live", AURORA_WGSL, true);
      } catch {
        cachedAuroraAnimatedId = -1;
      }
    }
    return cachedAuroraAnimatedId;
  }
  if (cachedAuroraStaticId === null) {
    try {
      cachedAuroraStaticId = registerShaderProgram("glisse-aurora-static", AURORA_WGSL, false);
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

function srgbFloatToLinear(c: number): number {
  const clamped = Math.max(0, Math.min(1, c));
  return clamped <= 0.04045 ? clamped / 12.92 : Math.pow((clamped + 0.055) / 1.055, 2.4);
}

/** Packs dark micro-aurora & top-lit window border uniforms into 128 bytes. */
export function packAuroraUniforms(input: AuroraUniformInput): Uint8Array {
  const buf = new ArrayBuffer(128);
  const f32 = new Float32Array(buf);
  const p = AURORA_PRESETS[input.preset];
  const reduceT = Boolean(input.reduceTransparency);
  const hc = Boolean(input.highContrast);
  const scrimScale = input.scrimOpacityScale ?? 1.0;

  f32[0] = srgbFloatToLinear(p.stop0[0]);
  f32[1] = srgbFloatToLinear(p.stop0[1]);
  f32[2] = srgbFloatToLinear(p.stop0[2]);
  f32[3] = srgbFloatToLinear(p.stop1[0]);
  f32[4] = srgbFloatToLinear(p.stop1[1]);
  f32[5] = srgbFloatToLinear(p.stop1[2]);
  f32[6] = srgbFloatToLinear(p.stop2[0]);
  f32[7] = srgbFloatToLinear(p.stop2[1]);
  f32[8] = srgbFloatToLinear(p.stop2[2]);
  f32[9] = srgbFloatToLinear(p.radialRgb[0]);
  f32[10] = srgbFloatToLinear(p.radialRgb[1]);
  f32[11] = srgbFloatToLinear(p.radialRgb[2]);
  f32[12] = p.radialOpacity;

  f32[13] = srgbFloatToLinear(0.062);
  f32[14] = reduceT ? 0.98 : Math.min(1, 0.84 * scrimScale);
  f32[15] = srgbFloatToLinear(0.080);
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

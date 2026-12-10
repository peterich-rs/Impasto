import { computed, registerShaderProgram, ShaderEffect, type StyleProp, type ViewStyle } from "impasto";

export type WallpaperId = "studio" | "blades" | "aurora" | "ventura" | "sonoma" | "ipad" | "sky";

const STUDIO_WGSL = `
fn effect_main(pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
  let dark = effect_uniform(0u);
  let cell = pos - floor(pos / 20.0) * 20.0;
  let d = length(cell - vec2<f32>(10.0, 10.0));
  let dot_a = 1.0 - smoothstep(0.65, 1.35, d);
  let dark_col = mix(vec3<f32>(0.043, 0.043, 0.050), vec3<f32>(0.22, 0.22, 0.25), dot_a);
  let light_col = mix(vec3<f32>(0.96, 0.965, 0.975), vec3<f32>(0.76, 0.77, 0.80), dot_a);
  let srgb = mix(light_col, dark_col, dark);
  return vec4<f32>(pow(max(srgb, vec3<f32>(1e-6)), vec3<f32>(2.2)), 1.0);
}
`;

const BLADES_WGSL = `
fn effect_main(pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
  let uv = pos / max(size, vec2<f32>(1.0));
  let dark = effect_uniform(0u);
  let animate = effect_uniform(1u);
  let t = effect_time() * 0.12 * animate;
  let aspect = size.x / max(size.y, 1.0);
  let rel = vec2<f32>((uv.x - 0.94) * aspect, uv.y - 1.12);
  let rad = length(rel);
  let ang = atan2(-rel.y, -rel.x);

  let ripple = 0.24 * sin(rad * 14.0 - t * 1.4 + ang * 2.0);
  let tier_a = sin(ang * 14.0 + rad * 5.2 + ripple);
  let tier_b = sin(ang * 14.0 + rad * 5.2 + 1.9 + ripple * 0.6);

  let blade_a = smoothstep(-0.22, 0.65, tier_a) * (1.0 - smoothstep(0.65, 0.98, tier_a) * 0.18);
  let spec_a = pow(saturate((tier_a - 0.18) / 0.82), 2.2);
  let crest_b = smoothstep(0.10, 0.85, tier_b) * (1.0 - smoothstep(0.15, 0.60, tier_a));

  let valley = vec3<f32>(0.008, 0.018, 0.035);
  let teal = vec3<f32>(0.06, 0.36, 0.50);
  let ice = vec3<f32>(0.76, 0.94, 1.00);
  let col = valley
    + teal * blade_a * 0.85
    + ice * spec_a * 0.88
    + mix(teal, ice, 0.45) * crest_b * 0.52;

  let srgb = clamp(mix(col, col * 0.88, dark), vec3<f32>(0.0), vec3<f32>(1.0));
  return vec4<f32>(pow(max(srgb, vec3<f32>(1e-6)), vec3<f32>(2.2)), 1.0);
}
`;

const AURORA_WP_WGSL = `
fn effect_main(pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
  let uv = pos / max(size, vec2<f32>(1.0));
  let dark = effect_uniform(0u);
  let animate = effect_uniform(1u);
  let t = effect_time() * 0.24 * animate;

  let w1 = sin(uv.x * 3.2 + uv.y * 2.1 + t * 0.7);
  let w2 = cos(uv.x * 2.4 - uv.y * 3.4 - t * 0.5);
  let arc1 = exp(-14.0 * pow(uv.y - (0.34 + 0.14 * w1), 2.0));
  let arc2 = exp(-10.0 * pow(uv.y - (0.62 + 0.12 * w2), 2.0));
  let sweep = 0.5 + 0.5 * sin(uv.x * 4.0 - uv.y * 2.8 + t * 0.4);

  let dark_base = mix(vec3<f32>(0.045, 0.062, 0.125), vec3<f32>(0.082, 0.058, 0.165), uv.y);
  let dark_c1 = vec3<f32>(0.10, 0.34, 0.88);
  let dark_c2 = vec3<f32>(0.14, 0.68, 0.86);
  let dark_c3 = vec3<f32>(0.36, 0.22, 0.84);
  let dark_col = dark_base
    + mix(dark_c1, dark_c2, sweep) * arc1 * 0.46
    + mix(dark_c3, dark_c1, uv.x) * arc2 * 0.38;

  let light_base = mix(vec3<f32>(0.72, 0.82, 0.96), vec3<f32>(0.88, 0.84, 0.96), uv.y);
  let light_col = light_base
    + vec3<f32>(0.18, 0.46, 0.92) * arc1 * 0.48
    + vec3<f32>(0.54, 0.34, 0.90) * arc2 * 0.36;

  let srgb = clamp(mix(light_col, dark_col, dark), vec3<f32>(0.0), vec3<f32>(1.0));
  return vec4<f32>(pow(max(srgb, vec3<f32>(1e-6)), vec3<f32>(2.2)), 1.0);
}
`;

const VENTURA_WGSL = `
fn effect_main(pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
  let uv = pos / max(size, vec2<f32>(1.0));
  let dark = effect_uniform(0u);
  let animate = effect_uniform(1u);
  let t = effect_time() * 0.22 * animate;
  let fold1 = sin(uv.x * 3.4 + uv.y * 2.1 + t * 0.6);
  let fold2 = cos(uv.x * 2.2 - uv.y * 3.8 - t * 0.4);
  let ridge = smoothstep(0.30, 0.70, uv.y + 0.14 * fold1 + 0.08 * fold2);

  let sky_light = mix(vec3<f32>(0.08, 0.30, 0.78), vec3<f32>(0.86, 0.42, 0.20), smoothstep(0.15, 0.85, uv.y + fold1 * 0.08));
  let petal_light = mix(vec3<f32>(0.96, 0.66, 0.16), vec3<f32>(0.88, 0.18, 0.36), smoothstep(0.2, 0.85, uv.x + fold2 * 0.14));
  let light_col = mix(sky_light, petal_light, ridge);

  let sky_dark = mix(vec3<f32>(0.02, 0.05, 0.16), vec3<f32>(0.24, 0.08, 0.22), smoothstep(0.1, 0.9, uv.y + fold1 * 0.08));
  let petal_dark = mix(vec3<f32>(0.76, 0.28, 0.10), vec3<f32>(0.48, 0.09, 0.28), smoothstep(0.2, 0.85, uv.x + fold2 * 0.14));
  let dark_col = mix(sky_dark, petal_dark, ridge);

  let srgb = clamp(mix(light_col, dark_col, dark), vec3<f32>(0.0), vec3<f32>(1.0));
  return vec4<f32>(pow(max(srgb, vec3<f32>(1e-6)), vec3<f32>(2.2)), 1.0);
}
`;

const SONOMA_WGSL = `
fn effect_main(pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
  let uv = pos / max(size, vec2<f32>(1.0));
  let dark = effect_uniform(0u);
  let animate = effect_uniform(1u);
  let t = effect_time() * 0.20 * animate;
  let wave = sin(uv.x * 4.2 + t * 0.5) * 0.12 + cos(uv.y * 3.0 - t * 0.35) * 0.09;
  let hill = smoothstep(0.35, 0.78, uv.y + wave);
  let mist = exp(-6.0 * pow(uv.y - 0.52 + wave * 0.6, 2.0));

  let light_sky = mix(vec3<f32>(0.18, 0.52, 0.90), vec3<f32>(0.44, 0.80, 0.74), uv.x);
  let light_hill = mix(vec3<f32>(0.08, 0.40, 0.30), vec3<f32>(0.18, 0.62, 0.42), uv.x);
  let light_col = mix(light_sky, light_hill, hill) + vec3<f32>(0.20, 0.24, 0.18) * mist;

  let dark_sky = mix(vec3<f32>(0.03, 0.09, 0.20), vec3<f32>(0.06, 0.20, 0.28), uv.x);
  let dark_hill = mix(vec3<f32>(0.02, 0.14, 0.12), vec3<f32>(0.05, 0.28, 0.22), uv.x);
  let dark_col = mix(dark_sky, dark_hill, hill) + vec3<f32>(0.05, 0.14, 0.16) * mist;

  let srgb = clamp(mix(light_col, dark_col, dark), vec3<f32>(0.0), vec3<f32>(1.0));
  return vec4<f32>(pow(max(srgb, vec3<f32>(1e-6)), vec3<f32>(2.2)), 1.0);
}
`;

const IPAD_WGSL = `
fn effect_main(pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
  let uv = pos / max(size, vec2<f32>(1.0));
  let dark = effect_uniform(0u);
  let animate = effect_uniform(1u);
  let t = effect_time() * 0.24 * animate;

  let flow1 = uv.x * 1.15 - uv.y * 0.85
    + 0.14 * sin(uv.y * 5.2 + t * 0.8)
    + 0.10 * cos(uv.x * 4.4 - t * 0.6);
  let flow2 = uv.x * 0.72 + uv.y * 1.10
    + 0.16 * cos(uv.x * 3.8 - uv.y * 2.6 + t * 0.55);

  let r1 = exp(-7.5 * pow(sin(flow1 * 3.4), 2.0));
  let r2 = exp(-6.0 * pow(cos(flow2 * 2.9), 2.0));
  let sweep = smoothstep(0.10, 0.90, uv.x * 0.7 + uv.y * 0.3);

  let valley = vec3<f32>(0.05, 0.09, 0.24);
  let sapphire = vec3<f32>(0.14, 0.40, 0.94);
  let cyan = vec3<f32>(0.08, 0.72, 0.92);
  let violet = vec3<f32>(0.56, 0.24, 0.92);
  let magenta = vec3<f32>(0.92, 0.26, 0.56);

  let ribbon1 = mix(sapphire, cyan, sweep) * r1 * 0.85;
  let ribbon2 = mix(violet, magenta, uv.y) * r2 * 0.78;
  let light_col = valley + ribbon1 + ribbon2;
  let dark_col = valley * 0.72 + ribbon1 * 0.72 + ribbon2 * 0.68;

  let srgb = clamp(mix(light_col, dark_col, dark), vec3<f32>(0.0), vec3<f32>(1.0));
  return vec4<f32>(pow(max(srgb, vec3<f32>(1e-6)), vec3<f32>(2.2)), 1.0);
}
`;

const SKY_WGSL = `
fn effect_main(pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
  let uv = pos / max(size, vec2<f32>(1.0));
  let dark = effect_uniform(0u);
  let animate = effect_uniform(1u);
  let t = effect_time() * 0.18 * animate;
  let sun_pos = vec2<f32>(0.76, 0.24);
  let sun_dist = length((uv - sun_pos) * vec2<f32>(size.x / max(size.y, 1.0), 1.0));
  let halo = exp(-4.5 * sun_dist);
  let cloud = 0.5 + 0.5 * sin(uv.x * 6.0 + t) * cos(uv.y * 5.0 - t * 0.7);

  let light_col = mix(vec3<f32>(0.16, 0.52, 0.94), vec3<f32>(0.68, 0.84, 0.96), uv.y)
    + vec3<f32>(0.98, 0.84, 0.56) * halo * 0.55
    + vec3<f32>(0.08, 0.10, 0.14) * cloud;

  let dark_col = mix(vec3<f32>(0.02, 0.05, 0.16), vec3<f32>(0.08, 0.16, 0.34), uv.y)
    + vec3<f32>(0.36, 0.32, 0.68) * halo * 0.52
    + vec3<f32>(0.04, 0.06, 0.12) * cloud;

  let srgb = clamp(mix(light_col, dark_col, dark), vec3<f32>(0.0), vec3<f32>(1.0));
  return vec4<f32>(pow(max(srgb, vec3<f32>(1e-6)), vec3<f32>(2.2)), 1.0);
}
`;

let animatedPrograms: Record<WallpaperId, number> | null = null;
let staticPrograms: Record<WallpaperId, number> | null = null;

function getPrograms(animated: boolean): Record<WallpaperId, number> {
  if (animated) {
    if (!animatedPrograms) {
      animatedPrograms = {
        studio: registerShaderProgram("glisse-wp-studio-live", STUDIO_WGSL, false),
        blades: registerShaderProgram("glisse-wp-blades-live", BLADES_WGSL, true),
        aurora: registerShaderProgram("glisse-wp-aurora-live", AURORA_WP_WGSL, true),
        ventura: registerShaderProgram("glisse-wp-ventura-live", VENTURA_WGSL, true),
        sonoma: registerShaderProgram("glisse-wp-sonoma-live", SONOMA_WGSL, true),
        ipad: registerShaderProgram("glisse-wp-ipad-live", IPAD_WGSL, true),
        sky: registerShaderProgram("glisse-wp-sky-live", SKY_WGSL, true),
      };
    }
    return animatedPrograms;
  }
  if (!staticPrograms) {
    staticPrograms = {
      studio: registerShaderProgram("glisse-wp-studio-static", STUDIO_WGSL, false),
      blades: registerShaderProgram("glisse-wp-blades-static", BLADES_WGSL, false),
      aurora: registerShaderProgram("glisse-wp-aurora-static", AURORA_WP_WGSL, false),
      ventura: registerShaderProgram("glisse-wp-ventura-static", VENTURA_WGSL, false),
      sonoma: registerShaderProgram("glisse-wp-sonoma-static", SONOMA_WGSL, false),
      ipad: registerShaderProgram("glisse-wp-ipad-static", IPAD_WGSL, false),
      sky: registerShaderProgram("glisse-wp-sky-static", SKY_WGSL, false),
    };
  }
  return staticPrograms;
}

export function WallpaperBackdrop(props: {
  wallpaper: WallpaperId;
  dark: boolean;
  reduceMotion?: boolean;
  style?: StyleProp<ViewStyle>;
}) {
  const uniforms = computed(() => {
    const buf = new ArrayBuffer(16);
    const f32 = new Float32Array(buf);
    f32[0] = props.dark ? 1 : 0;
    f32[1] = props.reduceMotion ? 0 : 1;
    return new Uint8Array(buf);
  });

  const shaderId = () => getPrograms(!props.reduceMotion)[props.wallpaper];

  return (
    <ShaderEffect
      pointerEvents="none"
      shader={shaderId()}
      uniforms={uniforms()}
      style={[
        {
          position: "absolute",
          top: 0,
          right: 0,
          bottom: 0,
          left: 0,
        },
        props.style,
      ]}
    />
  );
}

import { computed, ShaderEffect, type StyleProp, type ViewStyle } from "impasto";
import { registerShaderProgram } from "impasto/canvas";

export type WallpaperId = "studio" | "blades" | "aurora" | "ventura" | "sonoma" | "ipad" | "sky";

const STUDIO_SKSL = `
uniform float dark;

half4 main(float2 pos) {
  float2 cell = pos - floor(pos / 20.0) * 20.0;
  float d = length(cell - float2(10.0, 10.0));
  float dot_a = 1.0 - smoothstep(0.65, 1.35, d);
  float3 dark_col = mix(float3(0.043, 0.043, 0.050), float3(0.22, 0.22, 0.25), dot_a);
  float3 light_col = mix(float3(0.96, 0.965, 0.975), float3(0.76, 0.77, 0.80), dot_a);
  float3 srgb = mix(light_col, dark_col, dark);
  return half4(half3(srgb), 1.0);
}
`;

const BLADES_SKSL = `
uniform float2 iResolution;
uniform float iTime;
uniform float dark;
uniform float animate;

half4 main(float2 pos) {
  float2 size = max(iResolution, float2(1.0));
  float2 uv = pos / size;
  float t = iTime * 0.12 * animate;
  float aspect = size.x / size.y;
  float2 rel = float2((uv.x - 0.94) * aspect, uv.y - 1.12);
  float rad = length(rel);
  float ang = atan(-rel.y, -rel.x);

  float ripple = 0.24 * sin(rad * 14.0 - t * 1.4 + ang * 2.0);
  float tier_a = sin(ang * 14.0 + rad * 5.2 + ripple);
  float tier_b = sin(ang * 14.0 + rad * 5.2 + 1.9 + ripple * 0.6);

  float blade_a = smoothstep(-0.22, 0.65, tier_a) * (1.0 - smoothstep(0.65, 0.98, tier_a) * 0.18);
  float spec_a = pow(clamp((tier_a - 0.18) / 0.82, 0.0, 1.0), 2.2);
  float crest_b = smoothstep(0.10, 0.85, tier_b) * (1.0 - smoothstep(0.15, 0.60, tier_a));

  float3 valley = float3(0.008, 0.018, 0.035);
  float3 teal = float3(0.06, 0.36, 0.50);
  float3 ice = float3(0.76, 0.94, 1.00);
  float3 col = valley
    + teal * blade_a * 0.85
    + ice * spec_a * 0.88
    + mix(teal, ice, 0.45) * crest_b * 0.52;

  float3 srgb = clamp(mix(col, col * 0.88, dark), float3(0.0), float3(1.0));
  return half4(half3(srgb), 1.0);
}
`;

const AURORA_WP_SKSL = `
uniform float2 iResolution;
uniform float iTime;
uniform float dark;
uniform float animate;

half4 main(float2 pos) {
  float2 size = max(iResolution, float2(1.0));
  float2 uv = pos / size;
  float t = iTime * 0.24 * animate;

  float w1 = sin(uv.x * 3.2 + uv.y * 2.1 + t * 0.7);
  float w2 = cos(uv.x * 2.4 - uv.y * 3.4 - t * 0.5);
  float arc1 = exp(-14.0 * pow(uv.y - (0.34 + 0.14 * w1), 2.0));
  float arc2 = exp(-10.0 * pow(uv.y - (0.62 + 0.12 * w2), 2.0));
  float sweep = 0.5 + 0.5 * sin(uv.x * 4.0 - uv.y * 2.8 + t * 0.4);

  float3 dark_base = mix(float3(0.045, 0.062, 0.125), float3(0.082, 0.058, 0.165), uv.y);
  float3 dark_c1 = float3(0.10, 0.34, 0.88);
  float3 dark_c2 = float3(0.14, 0.68, 0.86);
  float3 dark_c3 = float3(0.36, 0.22, 0.84);
  float3 dark_col = dark_base
    + mix(dark_c1, dark_c2, sweep) * arc1 * 0.46
    + mix(dark_c3, dark_c1, uv.x) * arc2 * 0.38;

  float3 light_base = mix(float3(0.72, 0.82, 0.96), float3(0.88, 0.84, 0.96), uv.y);
  float3 light_col = light_base
    + float3(0.18, 0.46, 0.92) * arc1 * 0.48
    + float3(0.54, 0.34, 0.90) * arc2 * 0.36;

  float3 srgb = clamp(mix(light_col, dark_col, dark), float3(0.0), float3(1.0));
  return half4(half3(srgb), 1.0);
}
`;

const VENTURA_SKSL = `
uniform float2 iResolution;
uniform float iTime;
uniform float dark;
uniform float animate;

half4 main(float2 pos) {
  float2 size = max(iResolution, float2(1.0));
  float2 uv = pos / size;
  float t = iTime * 0.22 * animate;
  float fold1 = sin(uv.x * 3.4 + uv.y * 2.1 + t * 0.6);
  float fold2 = cos(uv.x * 2.2 - uv.y * 3.8 - t * 0.4);
  float ridge = smoothstep(0.30, 0.70, uv.y + 0.14 * fold1 + 0.08 * fold2);

  float3 sky_light = mix(float3(0.08, 0.30, 0.78), float3(0.86, 0.42, 0.20), smoothstep(0.15, 0.85, uv.y + fold1 * 0.08));
  float3 petal_light = mix(float3(0.96, 0.66, 0.16), float3(0.88, 0.18, 0.36), smoothstep(0.2, 0.85, uv.x + fold2 * 0.14));
  float3 light_col = mix(sky_light, petal_light, ridge);

  float3 sky_dark = mix(float3(0.02, 0.05, 0.16), float3(0.24, 0.08, 0.22), smoothstep(0.1, 0.9, uv.y + fold1 * 0.08));
  float3 petal_dark = mix(float3(0.76, 0.28, 0.10), float3(0.48, 0.09, 0.28), smoothstep(0.2, 0.85, uv.x + fold2 * 0.14));
  float3 dark_col = mix(sky_dark, petal_dark, ridge);

  float3 srgb = clamp(mix(light_col, dark_col, dark), float3(0.0), float3(1.0));
  return half4(half3(srgb), 1.0);
}
`;

const SONOMA_SKSL = `
uniform float2 iResolution;
uniform float iTime;
uniform float dark;
uniform float animate;

half4 main(float2 pos) {
  float2 size = max(iResolution, float2(1.0));
  float2 uv = pos / size;
  float t = iTime * 0.20 * animate;
  float wave = sin(uv.x * 4.2 + t * 0.5) * 0.12 + cos(uv.y * 3.0 - t * 0.35) * 0.09;
  float hill = smoothstep(0.35, 0.78, uv.y + wave);
  float mist = exp(-6.0 * pow(uv.y - 0.52 + wave * 0.6, 2.0));

  float3 light_sky = mix(float3(0.18, 0.52, 0.90), float3(0.44, 0.80, 0.74), uv.x);
  float3 light_hill = mix(float3(0.08, 0.40, 0.30), float3(0.18, 0.62, 0.42), uv.x);
  float3 light_col = mix(light_sky, light_hill, hill) + float3(0.20, 0.24, 0.18) * mist;

  float3 dark_sky = mix(float3(0.03, 0.09, 0.20), float3(0.06, 0.20, 0.28), uv.x);
  float3 dark_hill = mix(float3(0.02, 0.14, 0.12), float3(0.05, 0.28, 0.22), uv.x);
  float3 dark_col = mix(dark_sky, dark_hill, hill) + float3(0.05, 0.14, 0.16) * mist;

  float3 srgb = clamp(mix(light_col, dark_col, dark), float3(0.0), float3(1.0));
  return half4(half3(srgb), 1.0);
}
`;

const IPAD_SKSL = `
uniform float2 iResolution;
uniform float iTime;
uniform float dark;
uniform float animate;

half4 main(float2 pos) {
  float2 size = max(iResolution, float2(1.0));
  float2 uv = pos / size;
  float t = iTime * 0.24 * animate;

  float flow1 = uv.x * 1.15 - uv.y * 0.85
    + 0.14 * sin(uv.y * 5.2 + t * 0.8)
    + 0.10 * cos(uv.x * 4.4 - t * 0.6);
  float flow2 = uv.x * 0.72 + uv.y * 1.10
    + 0.16 * cos(uv.x * 3.8 - uv.y * 2.6 + t * 0.55);

  float r1 = exp(-7.5 * pow(sin(flow1 * 3.4), 2.0));
  float r2 = exp(-6.0 * pow(cos(flow2 * 2.9), 2.0));
  float sweep = smoothstep(0.10, 0.90, uv.x * 0.7 + uv.y * 0.3);

  float3 valley = float3(0.05, 0.09, 0.24);
  float3 sapphire = float3(0.14, 0.40, 0.94);
  float3 cyan = float3(0.08, 0.72, 0.92);
  float3 violet = float3(0.56, 0.24, 0.92);
  float3 magenta = float3(0.92, 0.26, 0.56);

  float3 ribbon1 = mix(sapphire, cyan, sweep) * r1 * 0.85;
  float3 ribbon2 = mix(violet, magenta, uv.y) * r2 * 0.78;
  float3 light_col = valley + ribbon1 + ribbon2;
  float3 dark_col = valley * 0.72 + ribbon1 * 0.72 + ribbon2 * 0.68;

  float3 srgb = clamp(mix(light_col, dark_col, dark), float3(0.0), float3(1.0));
  return half4(half3(srgb), 1.0);
}
`;

const SKY_SKSL = `
uniform float2 iResolution;
uniform float iTime;
uniform float dark;
uniform float animate;

half4 main(float2 pos) {
  float2 size = max(iResolution, float2(1.0));
  float2 uv = pos / size;
  float t = iTime * 0.18 * animate;
  float2 sun_pos = float2(0.76, 0.24);
  float sun_dist = length((uv - sun_pos) * float2(size.x / size.y, 1.0));
  float halo = exp(-4.5 * sun_dist);
  float cloud = 0.5 + 0.5 * sin(uv.x * 6.0 + t) * cos(uv.y * 5.0 - t * 0.7);

  float3 light_col = mix(float3(0.16, 0.52, 0.94), float3(0.68, 0.84, 0.96), uv.y)
    + float3(0.98, 0.84, 0.56) * halo * 0.55
    + float3(0.08, 0.10, 0.14) * cloud;

  float3 dark_col = mix(float3(0.02, 0.05, 0.16), float3(0.08, 0.16, 0.34), uv.y)
    + float3(0.36, 0.32, 0.68) * halo * 0.52
    + float3(0.04, 0.06, 0.12) * cloud;

  float3 srgb = clamp(mix(light_col, dark_col, dark), float3(0.0), float3(1.0));
  return half4(half3(srgb), 1.0);
}
`;

let animatedPrograms: Record<WallpaperId, number> | null = null;
let staticPrograms: Record<WallpaperId, number> | null = null;

function getPrograms(animated: boolean): Record<WallpaperId, number> {
  if (animated) {
    if (!animatedPrograms) {
      animatedPrograms = {
        studio: registerShaderProgram("glisse-wp-studio-live", STUDIO_SKSL, false),
        blades: registerShaderProgram("glisse-wp-blades-live", BLADES_SKSL, true),
        aurora: registerShaderProgram("glisse-wp-aurora-live", AURORA_WP_SKSL, true),
        ventura: registerShaderProgram("glisse-wp-ventura-live", VENTURA_SKSL, true),
        sonoma: registerShaderProgram("glisse-wp-sonoma-live", SONOMA_SKSL, true),
        ipad: registerShaderProgram("glisse-wp-ipad-live", IPAD_SKSL, true),
        sky: registerShaderProgram("glisse-wp-sky-live", SKY_SKSL, true),
      };
    }
    return animatedPrograms;
  }
  if (!staticPrograms) {
    staticPrograms = {
      studio: registerShaderProgram("glisse-wp-studio-static", STUDIO_SKSL, false),
      blades: registerShaderProgram("glisse-wp-blades-static", BLADES_SKSL, false),
      aurora: registerShaderProgram("glisse-wp-aurora-static", AURORA_WP_SKSL, false),
      ventura: registerShaderProgram("glisse-wp-ventura-static", VENTURA_SKSL, false),
      sonoma: registerShaderProgram("glisse-wp-sonoma-static", SONOMA_SKSL, false),
      ipad: registerShaderProgram("glisse-wp-ipad-static", IPAD_SKSL, false),
      sky: registerShaderProgram("glisse-wp-sky-static", SKY_SKSL, false),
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

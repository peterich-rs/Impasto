import {
  computed,
  registerShaderProgram,
  ShaderEffect,
  signal,
  Text,
  View,
} from "impasto";
import { Card, Chip, PageHeader, Section, usePalette } from "../components/chrome";

const PLASMA_WGSL = `
fn cosine_palette(t: f32) -> vec3<f32> {
  let a = vec3<f32>(0.45, 0.50, 0.58);
  let b = vec3<f32>(0.38, 0.34, 0.36);
  let c = vec3<f32>(1.0, 1.0, 1.0);
  let d = vec3<f32>(0.05, 0.18, 0.36);
  return a + b * cos(6.2831853 * (c * t + d));
}

fn effect_main(pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
  let uv = pos / max(size, vec2<f32>(1.0));
  let aspect = size.x / max(size.y, 1.0);
  let p = vec2<f32>((uv.x - 0.5) * aspect, uv.y - 0.5);
  let t = (effect_time() + 1.5) * max(effect_uniform(0u), 0.1);
  let freq = max(effect_uniform(1u), 1.0);
  let wave = sin(p.x * freq + t) + sin(p.y * freq - t * 0.8) + sin((p.x + p.y) * freq * 0.7 + t * 0.5);
  let rgb = clamp(cosine_palette(wave * 0.18 + t * 0.04), vec3<f32>(0.0), vec3<f32>(1.0));
  return vec4<f32>(rgb, 1.0);
}
`;

const ORBS_WGSL = `
fn effect_main(pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
  let uv = pos / max(size, vec2<f32>(1.0));
  let aspect = size.x / max(size.y, 1.0);
  let p = vec2<f32>((uv.x - 0.5) * aspect, uv.y - 0.5);
  let t = (effect_time() + 1.1) * max(effect_uniform(0u), 0.1);
  let c1 = vec2<f32>(cos(t * 0.9) * 0.35, sin(t * 0.7) * 0.22);
  let c2 = vec2<f32>(sin(t * 0.6) * 0.32, cos(t * 1.1) * 0.24);
  let d1 = exp(-10.0 * dot(p - c1, p - c1));
  let d2 = exp(-12.0 * dot(p - c2, p - c2));
  let bg = vec3<f32>(0.07, 0.11, 0.18);
  let orb1 = vec3<f32>(0.15, 0.58, 0.98) * d1;
  let orb2 = vec3<f32>(0.18, 0.82, 0.56) * d2;
  return vec4<f32>(clamp(bg + orb1 + orb2, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
`;

const RIPPLE_WGSL = `
fn effect_main(pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
  let uv = pos / max(size, vec2<f32>(1.0));
  let aspect = size.x / max(size.y, 1.0);
  let p = vec2<f32>((uv.x - 0.5) * aspect, uv.y - 0.5);
  let t = (effect_time() + 1.0) * max(effect_uniform(0u), 0.1);
  let dist = length(p);
  let freq = max(effect_uniform(1u), 2.0);
  let ring = 0.5 + 0.5 * cos(dist * freq * 4.5 - t * 3.0);
  let fade = exp(-2.0 * dist);
  let base = vec3<f32>(0.08, 0.12, 0.20);
  let tint = vec3<f32>(0.24, 0.66, 0.98) * ring * fade;
  return vec4<f32>(clamp(base + tint, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
`;

let cachedPrograms: { plasma: number; orbs: number; ripple: number } | null = null;
function shaderPrograms() {
  if (!cachedPrograms) {
    cachedPrograms = {
      plasma: registerShaderProgram("showcase-plasma", PLASMA_WGSL, true),
      orbs: registerShaderProgram("showcase-orbs", ORBS_WGSL, true),
      ripple: registerShaderProgram("showcase-ripple", RIPPLE_WGSL, true),
    };
  }
  return cachedPrograms;
}

export function ShadersDemo() {
  const palette = usePalette();
  const programs = shaderPrograms();
  const speed = signal(1.0);
  const frequency = signal(5.0);

  const uniforms = computed(() => {
    const buf = new ArrayBuffer(16);
    const f32 = new Float32Array(buf);
    f32[0] = speed();
    f32[1] = frequency();
    f32[2] = 0;
    f32[3] = 0;
    return new Uint8Array(buf);
  });

  return (
    <View style={{ gap: 18 }}>
      <PageHeader
        title="WGSL Shaders"
        subtitle="Naga-validated GPU ShaderEffect fragments driven by frame clock and packed Float32 uniforms."
        badge="Graphics"
      />

      <Section title="Uniform Controls">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
            <Text style={{ fontSize: 12, color: palette().muted }}>Speed:</Text>
            <Each of={[0.4, 1.0, 2.2] as const}>
              {(val) => (
                <Chip
                  label={`${val()}x`}
                  selected={speed() === val()}
                  onClick={() => speed.set(val())}
                />
              )}
            </Each>
            <Text style={{ fontSize: 12, color: palette().muted, marginLeft: 8 }}>Density:</Text>
            <Each of={[3.0, 5.0, 9.0] as const}>
              {(val) => (
                <Chip
                  label={`Freq ${val()}`}
                  selected={frequency() === val()}
                  onClick={() => frequency.set(val())}
                />
              )}
            </Each>
          </View>
        </Card>
      </Section>

      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 14 }}>
        <Card style={{ flex: 1, minWidth: 240 }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: palette().text }}>
            Cosine Plasma
          </Text>
          <ShaderEffect
            shader={programs.plasma}
            uniforms={uniforms()}
            style={{ height: 160, borderRadius: 10, overflow: "hidden" }}
          />
        </Card>

        <Card style={{ flex: 1, minWidth: 240 }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: palette().text }}>
            Soft Orbs Glow
          </Text>
          <ShaderEffect
            shader={programs.orbs}
            uniforms={uniforms()}
            style={{ height: 160, borderRadius: 10, overflow: "hidden" }}
          />
        </Card>

        <Card style={{ flex: 1, minWidth: 240 }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: palette().text }}>
            Uniform Ripple
          </Text>
          <ShaderEffect
            shader={programs.ripple}
            uniforms={uniforms()}
            style={{ height: 160, borderRadius: 10, overflow: "hidden" }}
          />
        </Card>
      </View>
    </View>
  );
}

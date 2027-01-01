import {
  cleanup,
  computed,
  platformSettings,
  ShaderEffect,
  signal,
  Text,
  View,
  type AnimationHandle,
  type Node,
} from "impasto";
import { animate } from "impasto/motion";
import { registerShaderProgram } from "impasto/canvas";
import { ActionButton, Card, Chip, PageHeader, Section, usePalette } from "../components/chrome";

const PLASMA_SKSL = `
uniform float2 iResolution;
uniform float iTime;
uniform float speed;
uniform float freq;

float3 cosine_palette(float t) {
  float3 a = float3(0.45, 0.50, 0.58);
  float3 b = float3(0.38, 0.34, 0.36);
  float3 c = float3(1.0, 1.0, 1.0);
  float3 d = float3(0.05, 0.18, 0.36);
  return a + b * cos(6.2831853 * (c * t + d));
}

half4 main(float2 pos) {
  float2 size = max(iResolution, float2(1.0));
  float2 uv = pos / size;
  float aspect = size.x / size.y;
  float2 p = float2((uv.x - 0.5) * aspect, uv.y - 0.5);
  float t = (iTime + 1.5) * max(speed, 0.1);
  float f = max(freq, 1.0);
  float wave = sin(p.x * f + t) + sin(p.y * f - t * 0.8) + sin((p.x + p.y) * f * 0.7 + t * 0.5);
  float3 rgb = clamp(cosine_palette(wave * 0.18 + t * 0.04), float3(0.0), float3(1.0));
  return half4(half3(rgb), 1.0);
}
`;

const ORBS_SKSL = `
uniform float2 iResolution;
uniform float iTime;
uniform float speed;
uniform float freq;

half4 main(float2 pos) {
  float2 size = max(iResolution, float2(1.0));
  float2 uv = pos / size;
  float aspect = size.x / size.y;
  float2 p = float2((uv.x - 0.5) * aspect, uv.y - 0.5);
  float t = (iTime + 1.1) * max(speed, 0.1);
  float spread = 0.0 * freq;
  float2 c1 = float2(cos(t * 0.9) * 0.35 + spread, sin(t * 0.7) * 0.22);
  float2 c2 = float2(sin(t * 0.6) * 0.32, cos(t * 1.1) * 0.24);
  float d1 = exp(-10.0 * dot(p - c1, p - c1));
  float d2 = exp(-12.0 * dot(p - c2, p - c2));
  float3 bg = float3(0.07, 0.11, 0.18);
  float3 orb1 = float3(0.15, 0.58, 0.98) * d1;
  float3 orb2 = float3(0.18, 0.82, 0.56) * d2;
  return half4(half3(clamp(bg + orb1 + orb2, float3(0.0), float3(1.0))), 1.0);
}
`;

const RIPPLE_SKSL = `
uniform float2 iResolution;
uniform float iTime;
uniform float speed;
uniform float freq;
uniform float pulse;

half4 main(float2 pos) {
  float2 size = max(iResolution, float2(1.0));
  float2 uv = pos / size;
  float aspect = size.x / size.y;
  float2 p = float2((uv.x - 0.5) * aspect, uv.y - 0.5);
  float t = (iTime + 1.0) * max(speed, 0.1);
  float dist = length(p);
  float f = max(freq, 2.0);
  float ring = 0.5 + 0.5 * cos(dist * f * 4.5 - t * 3.0);
  float fade = exp(-2.0 * dist);
  float burst = pulse > 0.001 ? exp(-26.0 * pow(dist - pulse * 0.75, 2.0)) * (1.0 - pulse) : 0.0;
  float3 base = float3(0.08, 0.12, 0.20);
  float3 tint = float3(0.24, 0.66, 0.98) * ring * fade + float3(0.55, 0.92, 1.0) * burst;
  return half4(half3(clamp(base + tint, float3(0.0), float3(1.0))), 1.0);
}
`;

type ProgramSet = { plasma: number; orbs: number; ripple: number };
let livePrograms: ProgramSet | null = null;
let staticPrograms: ProgramSet | null = null;

function shaderPrograms(animated: boolean): ProgramSet {
  if (animated) {
    if (!livePrograms) {
      livePrograms = {
        plasma: registerShaderProgram("showcase-plasma-live", PLASMA_SKSL, true),
        orbs: registerShaderProgram("showcase-orbs-live", ORBS_SKSL, true),
        ripple: registerShaderProgram("showcase-ripple-live", RIPPLE_SKSL, true),
      };
    }
    return livePrograms;
  }
  if (!staticPrograms) {
    staticPrograms = {
      plasma: registerShaderProgram("showcase-plasma-static", PLASMA_SKSL, false),
      orbs: registerShaderProgram("showcase-orbs-static", ORBS_SKSL, false),
      ripple: registerShaderProgram("showcase-ripple-static", RIPPLE_SKSL, false),
    };
  }
  return staticPrograms;
}

export function ShadersDemo() {
  const palette = usePalette();
  const programs = () => shaderPrograms(!platformSettings().reduceMotion);
  const speed = signal(1.0);
  const frequency = signal(5.0);
  const rippleNode = signal<Node | null>(null);
  let pulseHandle: AnimationHandle | null = null;

  cleanup(() => {
    pulseHandle?.stop();
    pulseHandle = null;
  });

  const uniforms = computed(() => {
    const buf = new ArrayBuffer(16);
    const f32 = new Float32Array(buf);
    f32[0] = speed();
    f32[1] = frequency();
    f32[2] = 0;
    f32[3] = 0;
    return new Uint8Array(buf);
  });

  const triggerRipplePulse = () => {
    const node = rippleNode();
    if (!node) return;
    pulseHandle?.stop();
    // Off-thread Raster CompositorProgram animating uniform:2 (pulse) with zero JS callbacks.
    pulseHandle = animate(
      node,
      { "uniform:2": [0, 1] },
      { type: "timing", duration: 750, easing: "easeOut" },
    );
  };

  return (
    <View style={{ gap: 18 }}>
      <PageHeader
        title="SkSL Shaders"
        subtitle="Skia RuntimeEffect SkSL fragments with reduceMotion gating and off-thread Raster ShaderUniform animation."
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
            <ActionButton label="Pulse Ripple" variant="primary" onClick={triggerRipplePulse} />
          </View>
        </Card>
      </Section>

      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 14 }}>
        <Card style={{ flex: 1, minWidth: 240 }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: palette().text }}>
            Cosine Plasma
          </Text>
          <ShaderEffect
            shader={programs().plasma}
            uniforms={uniforms()}
            style={{ height: 160, borderRadius: 10, overflow: "hidden" }}
          />
        </Card>

        <Card style={{ flex: 1, minWidth: 240 }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: palette().text }}>
            Soft Orbs Glow
          </Text>
          <ShaderEffect
            shader={programs().orbs}
            uniforms={uniforms()}
            style={{ height: 160, borderRadius: 10, overflow: "hidden" }}
          />
        </Card>

        <Card style={{ flex: 1, minWidth: 240 }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: palette().text }}>
            Uniform Ripple
          </Text>
          <ShaderEffect
            ref={rippleNode}
            shader={programs().ripple}
            uniforms={uniforms()}
            style={{ height: 160, borderRadius: 10, overflow: "hidden" }}
          />
        </Card>
      </View>
    </View>
  );
}

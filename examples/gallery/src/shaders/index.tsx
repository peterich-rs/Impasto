import { computed, platformSettings, ShaderEffect, View, type StyleProp, type ViewStyle } from "impasto";
import { registerShaderProgram } from "impasto/canvas";
import liquidGlassSource, { packUniforms as packGlass } from "./liquid-glass.sksl";
import livePulseSource, { packUniforms as packPulse } from "./live-pulse.sksl";
import marketAuraSource, { packUniforms as packAura } from "./market-aura.sksl";
import { settings } from "../state/settings.ts";
import { colors } from "../widgets/stocks/theme.ts";

let glassProgramId: number | null = null;
let auraProgramId: number | null = null;
let pulseProgramId: number | null = null;

export function liquidGlassShader(): number {
  glassProgramId ??= registerShaderProgram("gallery-liquid-glass", liquidGlassSource, false);
  return glassProgramId;
}

export function marketAuraShader(): number {
  auraProgramId ??= registerShaderProgram("gallery-market-aura", marketAuraSource, false);
  return auraProgramId;
}

export function livePulseShader(): number {
  pulseProgramId ??= registerShaderProgram("gallery-live-pulse", livePulseSource, true);
  return pulseProgramId;
}

function hexToRgb(hex: string): [number, number, number] {
  const clean = hex.startsWith("#") ? hex.slice(1) : hex;
  if (clean.length < 6) return [0.4, 0.7, 0.9];
  const value = Number.parseInt(clean.slice(0, 6), 16);
  if (!Number.isFinite(value)) return [0.4, 0.7, 0.9];
  return [
    ((value >> 16) & 0xff) / 255,
    ((value >> 8) & 0xff) / 255,
    (value & 0xff) / 255,
  ];
}

/**
 * Adaptive SkSL Liquid Glass backdrop layer (`iBackdrop` optical refraction + frosted blur).
 * Automatically falls back to solid surface when platform `reduceTransparency` or `highContrast`
 * is enabled.
 */
export function GlassBackdrop(props: { radius: number; refract?: number }) {
  const useShader = computed(
    () => !platformSettings().reduceTransparency && !platformSettings().highContrast,
  );
  const uniforms = computed(() =>
    packGlass({
      radius: props.radius,
      dark: settings.brightness === "dark" ? 1 : 0,
      refraction: props.refract ?? 1,
    }),
  );

  return (
    <View
      pointerEvents="none"
      style={{
        position: "absolute",
        top: 0,
        right: 0,
        bottom: 0,
        left: 0,
        borderRadius: props.radius,
        overflow: "hidden",
      }}
    >
      <If
        when={useShader()}
        else={
          <View
            pointerEvents="none"
            style={{
              position: "absolute",
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              backgroundColor: colors.bar,
            }}
          />
        }
      >
        <View
          pointerEvents="none"
          style={{
            position: "absolute",
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
            backdropFilter: "blur(20px)",
          }}
        />
        <ShaderEffect
          pointerEvents="none"
          shader={liquidGlassShader()}
          uniforms={uniforms()}
          textures={["backdrop:"]}
          style={{
            position: "absolute",
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
          }}
        />
      </If>
    </View>
  );
}

/**
 * Uniform-driven SkSL radial sentiment wash (`frameClock: false`, zero idle repaints).
 * Respects `reduceTransparency` and `highContrast` accessibility settings.
 */
export function MarketAura(props: { color: string; intensity?: number }) {
  const visible = computed(
    () => !platformSettings().reduceTransparency && !platformSettings().highContrast,
  );
  const uniforms = computed(() => {
    const dark = settings.brightness === "dark";
    return packAura({
      tint: hexToRgb(props.color),
      intensity: props.intensity ?? (dark ? 0.18 : 0.11),
      dark: dark ? 1 : 0,
    });
  });

  return (
    <If when={visible()}>
      <ShaderEffect
        class="absolute inset-0"
        pointerEvents="none"
        shader={marketAuraShader()}
        uniforms={uniforms()}
      />
    </If>
  );
}

/**
 * GPU-driven SkSL expanding ripple pulse (`frameClock: true`) for live price endpoints.
 * Unmounts cleanly when market updates are paused or `reduceMotion` is enabled so idle
 * frames remain quiet with zero compositor/GPU churn.
 */
export function LivePulseDot(props: {
  color: string;
  size: number;
  active?: boolean;
  phaseOffset?: number;
  strength?: number;
  style?: StyleProp<ViewStyle>;
}) {
  const enabled = computed(
    () =>
      (props.active ?? true) &&
      !platformSettings().reduceMotion &&
      !platformSettings().highContrast,
  );
  const uniforms = computed(() =>
    packPulse({
      tint: hexToRgb(props.color),
      phaseOffset: props.phaseOffset ?? 0,
      strength: props.strength ?? (settings.brightness === "dark" ? 1.0 : 0.85),
    }),
  );

  return (
    <If when={enabled()}>
      <ShaderEffect
        pointerEvents="none"
        shader={livePulseShader()}
        uniforms={uniforms()}
        style={[
          {
            position: "absolute",
            width: props.size,
            height: props.size,
          },
          props.style,
        ]}
      />
    </If>
  );
}

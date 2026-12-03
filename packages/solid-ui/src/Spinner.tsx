import { View as HostView } from "@impasto/solid-renderer/host";
import { scene, SubtreeVisibleContext, type NodeHandle } from "@impasto/solid-renderer";
import { createRenderEffect, useContext } from "solid-js";
import { colorBytes } from "./colors.ts";
import { bindBox } from "./element.tsx";
import type { ViewProps } from "./props.ts";
import { createShaderProgram } from "./ShaderEffect.tsx";
import { useTheme } from "./use-theme.ts";

const shader = `
fn effect_main(local_pos: vec2<f32>, size: vec2<f32>) -> vec4<f32> {
    let point = local_pos - size * 0.5;
    let radius = min(size.x, size.y) * 0.36;
    let ring = 1.0 - smoothstep(0.8, 1.8, abs(length(point) - radius));
    let phase = fract(atan2(point.y, point.x) / 6.283185 + 1.0 - effect_time() * effect_uniform(4u));
    return vec4(effect_uniform(0u), effect_uniform(1u), effect_uniform(2u), ring * select(0.13, 1.0, phase < 0.72) * effect_uniform(3u));
}`;

export type SpinnerProps = Omit<ViewProps, "children"> & { size?: number; color?: string };

export function Spinner(props: SpinnerProps): NodeHandle {
  const theme = useTheme();
  const visible = useContext(SubtreeVisibleContext);
  return <HostView ref={(node) => {
    if (!node) return;
    bindBox(node, props, () => ({
      width: props.size ?? 20, height: props.size ?? 20, flexShrink: 0, pointerEvents: "none",
    }));
    const animated = createShaderProgram(shader, { animated: true });
    const still = createShaderProgram(shader);
    createRenderEffect(
      () => ({ color: props.color ?? theme().color.accent, motion: !theme().reduceMotion, visible: visible() }),
      ({ color, motion, visible }) => {
        const bytes = new Uint8Array(20);
        const uniforms = new DataView(bytes.buffer);
        colorBytes(color).forEach((value, index) => {
          const channel = value / 255;
          const linear = index === 3 ? channel : channel <= 0.04045
            ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
          uniforms.setFloat32(index * 4, linear, true);
        });
        uniforms.setFloat32(16, motion ? 1.5 : 0, true);
        scene.setShaderEffect(node, visible ? motion ? animated : still : null, bytes);
      },
    );
  }} />;
}

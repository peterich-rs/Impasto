import { View as HostView } from "@impasto/solid-renderer/host";
import { Show, createTrackedEffect, onCleanup } from "solid-js";
import { Text, type NodeHandle } from "@impasto/solid-renderer";
import { colorBytes } from "./colors.ts";
import { bindScrollStyle, interpolate, interpolateColor } from "./scroll-style.ts";
import { bindBox, eventsOf } from "./element.tsx";
import type { NavigationBarProps } from "./props.ts";
import { useTheme } from "./use-theme.ts";

function surfaceWithAlpha(hex: string, alpha: number): string {
  const [r, g, b, baseAlpha] = colorBytes(hex);
  const a = Math.max(0, Math.min(255, Math.round((baseAlpha / 255) * alpha * 255)));
  const pair = (value: number) => value.toString(16).padStart(2, "0");
  return `#${pair(r)}${pair(g)}${pair(b)}${pair(a)}`;
}

/** In-flow title row. Not an overlay. */
export function NavigationBar(props: NavigationBarProps): NodeHandle {
  const theme = useTheme();
  return (
    <HostView
      {...eventsOf(props)}
      ref={(node) =>
        bindBox(node, props, () => ({
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          gap: theme().space.s,
          width: "100%",
          flexShrink: 1,
          minWidth: 0,
          minHeight: 44,
        }))
      }
    >
      <Show when={props.scrollEffect === "fade-backdrop" && props.scroll}>
        <HostView
          ref={(node) => {
            if (node === null) return;
            createTrackedEffect(() => {
              const scroll = props.scroll;
              const surface = theme().color.surface;
              if (scroll) {
                onCleanup(
                  bindScrollStyle(node, scroll, {
                    backdropBlur: interpolate([0, 88], [0, 14]),
                    backgroundColor: interpolateColor(
                      [0, 88],
                      [surfaceWithAlpha(surface, 0), surfaceWithAlpha(surface, 0.86)],
                    ),
                  }),
                );
              }
            });
          }}
          style={{ position: "absolute", top: 0, left: 0, width: "100%", height: "100%" }}
        />
      </Show>
      {props.leading}
      <Text
        class={props.titleProps?.class}
        classList={props.titleProps?.classList}
        style={props.titleProps?.style}
      >
        {props.title}
      </Text>
      {props.trailing}
    </HostView>
  );
}

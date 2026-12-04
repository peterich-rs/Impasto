import { scene } from "./scene.ts";
import { createRenderEffect, onCleanup } from "solid-js";
import type { Node } from "../src/tree.ts";
import type { StyleInput, StyleProps } from "../src/style.ts";

/** One binding owns its sources; cleanup leaves other writers intact. */
export function bindStyle(
  node: Node,
  spec: StyleProps & { defaults?: StyleInput },
): void {
  bindStyleTo(scene, node, spec);
}

export function bindStyleTo(
  port: Pick<
    typeof scene,
    "createStyleSource" | "setStyleSource" | "removeStyleSource"
  >,
  node: Node,
  spec: StyleProps & { defaults?: StyleInput },
): void {
  const defaults = port.createStyleSource(node, "component");
  const classes = port.createStyleSource(node, "classes");
  const inline = port.createStyleSource(node, "inline");
  onCleanup(() => {
    port.removeStyleSource(defaults);
    port.removeStyleSource(classes);
    port.removeStyleSource(inline);
  });
  let hasDefaults = false;
  let lastClasses = "";
  let hasInline = false;
  createRenderEffect(
    () => {
      const defaults = spec.defaults;
      const className = spec.class ?? "";
      const classList = spec.classList;
      const classes = classList == null ? className : [
        className,
        ...Object.entries(classList).filter(([, on]) => on).map(([name]) => name),
      ].join(" ").trim();
      return { defaults, classes, style: spec.style };
    },
    (value) => {
      if (hasDefaults || value.defaults != null) {
        port.setStyleSource(defaults, value.defaults);
        hasDefaults = value.defaults != null;
      }
      if (lastClasses !== value.classes) {
        port.setStyleSource(classes, value.classes);
        lastClasses = value.classes;
      }
      if (hasInline || value.style != null) {
        port.setStyleSource(inline, value.style);
        hasInline = value.style != null;
      }
    },
  );
}

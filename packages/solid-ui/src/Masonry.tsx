import { createRenderEffect, onCleanup } from "solid-js";
import { View as HostView } from "@impasto/solid-renderer/host";
import { scene, type NodeHandle } from "@impasto/solid-renderer";
import { bindBox, eventsOf } from "./element.tsx";
import type { ViewProps } from "./props.ts";

export type MasonryProps = ViewProps & {
  columns: number;
  columnGap?: number;
  rowGap?: number;
};

/** Shortest-column multi-column flow backed by the native Masonry layout solver. */
export function Masonry(props: MasonryProps): NodeHandle {
  let host: NodeHandle | undefined;
  const cols = () => Number.isFinite(props.columns) ? Math.max(1, Math.min(64, Math.floor(props.columns))) : 1;
  const spec = () => ({
    kind: "masonry" as const,
    columns: cols(),
    columnGap: props.columnGap ?? 0,
    rowGap: props.rowGap ?? 0,
  });
  createRenderEffect(
    spec,
    (spec) => {
      if (host !== undefined) {
        scene.setLayoutSpec(host, spec);
      }
    },
  );
  onCleanup(() => {
    if (host !== undefined) {
      try {
        scene.setLayoutSpec(host, null);
      } catch {
        // Ignore teardown if the node was already retired.
      }
    }
  });
  return (
    <HostView
      {...eventsOf(props)}
      ref={(node) => {
        host = node ?? undefined;
        if (node === null) {
          props.ref?.(null);
          return;
        }
        bindBox(node, props, { display: "flex" });
        scene.setLayoutSpec(node, spec());
      }}
    >
      {props.children}
    </HostView>
  );
}

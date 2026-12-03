import { Show } from "solid-js";
import { Column, Row } from "@impasto/solid-ui";
import type { Row as FrameRow } from "@app/devtools-core";
import { Label, Tool } from "../components/ui";
import type { NavigationIntent } from "../state/navigation";

const labels: Record<string, string> = {
  scroll_callback: "Scroll callback",
  global_frame_hook: "Global frame hook",
  canvas_visibility_observer: "Canvas visibility observer",
  geometry_observer: "Geometry observer",
  platform_view_present: "Platform view conflict",
  pending_ui_work: "Pending UI work",
  list_window_not_settled: "List window not settled",
  unsupported_track: "Unsupported track",
  disabled: "Compositor disabled",
  shared_topology: "Shared UI and raster queue",
};

export function FrameBlock(props: {
  row: Pick<FrameRow, "name" | "detail" | "nodeId" | "secondaryNodeId">;
  frameId: string;
  navigate: (intent: NavigationIntent) => void;
  showScript: () => void;
}) {
  const view = (nodeId: string) =>
    props.navigate({ kind: "view", nodeId, highlight: true, fromFrameId: props.frameId });
  return <Column style={{ gap: 4 }}>
    <Label>{`Blocked · ${labels[props.row.name] ?? props.row.name}`}</Label>
    <Show when={props.row.detail}>{detail => <Label subtle lines={2}>{detail()}</Label>}</Show>
    <Row style={{ gap: 4, flexWrap: "wrap" }}>
      <Show when={props.row.nodeId}>{node =>
        <Tool label="Blocking view" icon="chevron" onClick={() => view(node())} />
      }</Show>
      <Show when={props.row.secondaryNodeId}>{node =>
        <Tool label="Related motion" icon="chevron" onClick={() => view(node())} />
      }</Show>
      <Show when={props.row.name === "global_frame_hook"}>
        <Tool label="JS & reactive" icon="chevron" onClick={props.showScript} />
      </Show>
    </Row>
  </Column>;
}

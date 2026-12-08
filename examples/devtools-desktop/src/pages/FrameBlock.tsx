import { View } from "impasto";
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
  return (
    <View class="flex-col gap-1.5 rounded-md border border-amber-500/35 bg-amber-500/10 p-2.5">
      <Label weight={600} tone="warn">{`Blocked · ${labels[props.row.name] ?? props.row.name}`}</Label>
      <If when={props.row.detail}>{detail => <Label subtle lines={2}>{detail()}</Label>}</If>
      <View class="flex-row gap-1 flex-wrap">
        <If when={props.row.nodeId}>{node => (
          <Tool label="Blocking view" icon="chevron" onClick={() => view(node())} />
        )}</If>
        <If when={props.row.secondaryNodeId}>{node => (
          <Tool label="Related motion" icon="chevron" onClick={() => view(node())} />
        )}</If>
        <If when={props.row.name === "global_frame_hook"}>
          <Tool label="JS & reactive" icon="chevron" onClick={props.showScript} />
        </If>
      </View>
    </View>
  );
}

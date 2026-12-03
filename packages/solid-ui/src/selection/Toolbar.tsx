import { Anchored, type NodeHandle } from "@impasto/solid-renderer";
import { For } from "solid-js";
import { Text } from "@impasto/solid-renderer";
import { Role } from "../semantics.ts";
import { View } from "../View.tsx";
import type { SelectionAction } from "./context.ts";
import { selectionControlHeight, type HandlePoint } from "./Handles.tsx";

export function SelectionToolbar(props: {
  point: HandlePoint;
  placement: "top" | "bottom";
  visible: boolean;
  actions: readonly SelectionAction[];
  choose: (action: SelectionAction) => void;
  press: () => void;
  release: () => void;
}): NodeHandle {
  return <Anchored anchor={props.point} placement={props.placement} flip shift boundary="safe-area"
    style={{
      display: props.visible ? "flex" : "none",
      flexDirection: "row", alignItems: "center", backgroundColor: "#25252b",
      borderRadius: 12, paddingLeft: 4, paddingRight: 4, zIndex: 3,
    }}
  >
    <For each={props.actions}>{action =>
      <View role={Role.Button} accessibilityLabel={action.label}
        onPointerDown={props.press}
        onPointerCancel={props.release}
        onPointerUp={event => {
          event.preventDefault();
          props.release();
          props.choose(action);
        }}
        onClick={() => props.choose(action)}
        style={{ minHeight: selectionControlHeight, paddingLeft: 12, paddingRight: 12, justifyContent: "center" }}
      >
        <Text style={{ color: "#ffffff", fontSize: 14, fontWeight: 500 }}>{action.label}</Text>
      </View>
    }</For>
  </Anchored>;
}

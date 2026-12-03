import { View as HostView } from "@impasto/solid-renderer/host";
import { scene, type NodeHandle, type StyleInput } from "@impasto/solid-renderer";
import { bindBox, eventsOf } from "./element.tsx";
import type { ViewProps } from "./props.ts";

/** Column preset comes from the native view. Author style can replace it. */
export function View(props: ViewProps): NodeHandle {
  return StyledView(props);
}

/** Component defaults occupy their own style source. */
export type StyledViewProps = ViewProps & { componentStyle?: StyleInput };

export function StyledView(props: StyledViewProps): NodeHandle {
  return (
    <HostView {...eventsOf(props)} ref={(node) => bindBox(node, props, () => props.componentStyle)}>
      {props.children}
    </HostView>
  );
}

/** Isolates paint work for an independently updating subtree. */
export function RepaintBoundary(props: ViewProps): NodeHandle {
  return (
    <HostView {...eventsOf(props)} ref={(node) => {
      if (node !== null) scene.setRepaintBoundary?.(node, true);
      bindBox(node, props);
    }}>
      {props.children}
    </HostView>
  );
}

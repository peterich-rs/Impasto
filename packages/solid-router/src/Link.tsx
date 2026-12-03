import { View } from "@impasto/solid-renderer/host";
import { bindNodeRef, scene, type NodeHandle, type NodeRef, type StyleProps, type UIChildren } from "@impasto/solid-renderer";
import { createTrackedEffect } from "solid-js";
import { useRouter } from "./context.ts";

export type LinkProps = StyleProps & {
  to: string;
  replace?: boolean;
  disabled?: boolean;
  accessibilityLabel?: string;
  children?: UIChildren;
  ref?: NodeRef;
};

export function Link(props: LinkProps): NodeHandle {
  const router = useRouter();
  function activate(): void {
    if (!props.disabled) {
      void router.navigate({ type: props.replace ? "replace" : "push", path: props.to })
        .catch(error => console.warn("Route guard failed", error));
    }
  }
  return (
    <View
      class={props.class}
      classList={props.classList}
      style={props.style}
      focusable={!props.disabled}
      state={{ disabled: props.disabled }}
      ref={(node) => {
        if (node === null) return;
        bindNodeRef(node, () => props.ref);
        createTrackedEffect(() => scene.setSemantics(node, 1, props.accessibilityLabel));
      }}
      onClick={activate}
      onKeyDown={(event) => {
        if (event.key !== "Enter" && event.key !== "Space" && event.key !== " ") return;
        event.preventDefault();
        event.stopPropagation();
        activate();
      }}
    >
      {props.children}
    </View>
  );
}

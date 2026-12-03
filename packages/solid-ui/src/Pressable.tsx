import { View as HostView } from "@impasto/solid-renderer/host";
import { createSignal, untrack } from "solid-js";
import {
  scene,
  type NodeHandle,
  type StyleInput,
} from "@impasto/solid-renderer";
import { bindBox, bindViewEvents } from "./element.tsx";
import { bindPressable } from "./pressable.ts";
import { Role } from "./semantics.ts";
import type { PressableState, PressableProps, ViewProps } from "./props.ts";

/** One view. Keyboard and disabled behavior run before the author's callbacks. */
export function Pressable(props: PressableProps): NodeHandle {
  return PressableRoot(props);
}

export function PressableRoot(
  props: PressableProps & { componentStyle?: StyleInput },
): NodeHandle {
  const [pressed, setPressed] = createSignal(false);
  const [focused, setFocused] = createSignal(false);
  let node = 0;
  const blocked = () => !!props.disabled;
  const [hovered, setHovered] = createSignal(false);
  const [visible, setVisible] = createSignal(false);
  const [observesChildren, setObservesChildren] = createSignal(false);
  const observes = () => typeof props.style === "function" || observesChildren();
  const state: PressableState = {
    get hovered() {
      return hovered();
    },
    get pressed() {
      return pressed();
    },
    get focused() {
      return focused();
    },
    get focusVisible() {
      return visible();
    },
    get disabled() {
      return blocked();
    },
  };
  const content = () => {
    const children = props.children;
    setObservesChildren(typeof children === "function" && children.length > 0);
    return typeof children === "function" ? children(state) : children;
  };
  const press = bindPressable({
    node: () => node,
    disabled: blocked,
    focused,
    setPressed,
    setFocused: (value) => {
      setFocused(value);
      setVisible(value && scene.isFocusVisible(node));
    },
    onActivate: (event) => props.onClick?.(event),
    events: props,
  });
  function mount(handle: NodeHandle | null): void {
        if (handle === null) {
          props.ref?.(null);
          return;
        }
        node = handle;
        bindViewEvents(handle, props, press, observes, setHovered);
        const box: ViewProps = {
          get ref() {
            return props.ref;
          },
          get focusGroup() {
            return props.focusGroup;
          },
          get role() {
            return props.role ?? Role.Button;
          },
          get style() {
            const style = props.style;
            return typeof style === "function" ? style(state) : style;
          },
          get class() {
            return props.class;
          },
          get classList() {
            return props.classList;
          },
          get accessibilityLabel() {
            return props.accessibilityLabel;
          },
          get accessibilityHint() {
            return props.accessibilityHint;
          },
          get accessibilityValue() {
            return props.accessibilityValue;
          },
        };
        bindBox(handle, box, () => props.componentStyle, blocked);
  }
  const asChild = untrack(() => props.asChild);
  if (asChild) return asChild({ ref: mount, handlers: press, get children() { return content(); } });
  return <HostView ref={mount}>{content()}</HostView>;
}

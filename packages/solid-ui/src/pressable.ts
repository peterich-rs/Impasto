import { createTrackedEffect } from "solid-js";
import { scene, type PointerEventData, type ViewEvents } from "@impasto/solid-renderer";

/** Shared press, keyboard, and disabled contract. Does not create a node. */
export function bindPressable(input: {
  node: () => number;
  disabled: () => boolean;
  focused: () => boolean;
  setPressed?: (pressed: boolean) => void;
  setFocused?: (focused: boolean) => void;
  onActivate: (event: PointerEventData) => void;
  events: ViewEvents;
}): {
  onPress: () => void;
  onRelease: () => void;
  onClick: (event: PointerEventData) => void;
  onFocus: () => void;
  onBlur: () => void;
  onKey: (key: string) => void;
  onText: (value: string) => void;
} {
  const blocked = () => input.disabled();
  function activate(event: PointerEventData): void {
    if (blocked()) {
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    input.onActivate(event);
  }
  createTrackedEffect(() => {
    const id = input.node();
    const off = blocked();
    if (id !== 0) scene.setFocusable(id, !off);
    if (!off) {
      return;
    }
    input.setPressed?.(false);
    if (input.focused()) {
      scene.blur();
    }
  });
  return {
    onPress: () => {
      if (!blocked()) input.setPressed?.(true);
      input.events.onPress?.();
    },
    onRelease: () => {
      input.setPressed?.(false);
      input.events.onRelease?.();
    },
    onClick: activate,
    onFocus: () => {
      input.setFocused?.(true);
      input.events.onFocus?.();
    },
    onBlur: () => {
      input.setFocused?.(false);
      input.setPressed?.(false);
      input.events.onBlur?.();
    },
    onKey: (key) => {
      if (key === "Enter" || key === " ") scene.activate(input.node());
      input.events.onKey?.(key);
    },
    onText: (value) => {
      if (value === " ") scene.activate(input.node());
      input.events.onText?.(value);
    },
  };
}

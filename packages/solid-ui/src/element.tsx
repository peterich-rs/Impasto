import { createRenderEffect } from "solid-js";
import {
  bindNodeRef,
  bindStyle,
  scene,
  type NodeHandle,
  type StyleInput,
  type ViewEvents,
} from "@impasto/solid-renderer";
import type { ViewProps } from "./props.ts";
import { Role } from "./semantics.ts";

export function eventsOf(props: ViewEvents): ViewEvents {
  return {
    pointerEvents: props.pointerEvents,
    state: props.state,
    group: props.group,
    focusGroup: props.focusGroup,
    onPointerDown: props.onPointerDown,
    onPointerDownCapture: props.onPointerDownCapture,
    onPointerMove: props.onPointerMove,
    onPointerMoveCapture: props.onPointerMoveCapture,
    onPointerUp: props.onPointerUp,
    onPointerUpCapture: props.onPointerUpCapture,
    onPointerCancel: props.onPointerCancel,
    onPointerCancelCapture: props.onPointerCancelCapture,
    onPointerEnter: props.onPointerEnter,
    onPointerLeave: props.onPointerLeave,
    onClickCapture: props.onClickCapture,
    onSecondaryClickCapture: props.onSecondaryClickCapture,
    onKeyDown: props.onKeyDown,
    onKeyDownCapture: props.onKeyDownCapture,
    onKeyUpCapture: props.onKeyUpCapture,
    onClick: props.onClick,
    onPress: props.onPress,
    onRelease: props.onRelease,
    onFocus: props.onFocus,
    onBlur: props.onBlur,
    onKey: props.onKey,
    onKeyUp: props.onKeyUp,
    onText: props.onText,
    onTextReplaced: props.onTextReplaced,
    onLink: props.onLink,
    onComposing: props.onComposing,
    onDragBegin: props.onDragBegin,
    onDragBy: props.onDragBy,
    onDragEnd: props.onDragEnd,
    onHover: props.onHover,
    onLeave: props.onLeave,
    onSecondaryClick: props.onSecondaryClick,
    onZoom: props.onZoom,
    onLongPress: props.onLongPress,
    onDoubleTap: props.onDoubleTap,
    onWheel: props.onWheel,
    onWheelCapture: props.onWheelCapture,
    recognizers: props.recognizers,
    focusable: props.focusable,
  };
}

type PressEvents = Required<Pick<ViewEvents,
  "onPress" | "onRelease" | "onClick" | "onFocus" | "onBlur" | "onKey" | "onText"
>>;

const forwardedPressEvents = [
  "focusGroup", "pointerEvents", "state", "group", "onPointerDown", "onPointerDownCapture", "onPointerMove", "onPointerMoveCapture", "onPointerUp", "onPointerUpCapture", "onPointerCancel", "onPointerCancelCapture", "onPointerEnter", "onPointerLeave", "onClickCapture", "onSecondaryClickCapture", "onKeyDown", "onKeyDownCapture", "onKeyUpCapture",
  "onTextReplaced", "onLink", "onComposing", "onDragBegin", "onDragBy", "onDragEnd",
  "onHover", "onLeave", "onSecondaryClick", "onZoom", "onLongPress", "onDoubleTap", "onWheel", "onWheelCapture", "onKeyUp", "recognizers",
] as const satisfies readonly (keyof ViewEvents)[];

export function bindViewEvents(node: NodeHandle, props: ViewEvents, press: PressEvents, observeState?: () => boolean, setHovered?: (value: boolean) => void): void {
  const states = ["onPress", "onRelease", "onFocus", "onBlur"] as const;
  createRenderEffect(() => states.map(key => !!observeState?.() || !!props[key]), (enabled, before) => {
    for (const [i, key] of states.entries()) {
      if (enabled[i] !== (before?.[i] ?? false)) scene.setProp(node, key, enabled[i] ? press[key] : undefined);
    }
  });
  scene.onClick(node, press.onClick);
  scene.onKey(node, press.onKey);
  scene.onText(node, press.onText);
  const enter = () => { setHovered?.(true); props.onHover?.(); };
  const leave = () => { setHovered?.(false); props.onLeave?.(); };
  let previous: unknown[] = [];
  createRenderEffect(
    () => forwardedPressEvents.map(name => {
      if (observeState?.()) {
        if (name === "onHover") return enter;
        if (name === "onLeave") return leave;
      }
      return props[name];
    }),
    (next) => {
      for (let index = 0; index < next.length; index++) {
        if (next[index] !== previous[index]) {
          scene.setProp(node, forwardedPressEvents[index], next[index]);
        }
      }
      previous = next;
    },
  );
}

export function bindBox(
  node: NodeHandle | null,
  props: ViewProps,
  defaults?: StyleInput | (() => StyleInput),
  disabled?: () => boolean,
): void {
  if (node === null) return;
  bindStyle(node, {
    get defaults() {
      return typeof defaults === "function" ? defaults() : defaults;
    },
    get class() {
      return props.class;
    },
    get classList() {
      return props.classList;
    },
    get style() {
      return props.style;
    },
  });
  bindNodeRef(node, () => props.ref);
  let installed = false;
  createRenderEffect(
    () => ({
      role: props.role,
      label: props.accessibilityLabel,
      hint: props.accessibilityHint,
      value: props.accessibilityValue,
      focusable: props.focusable,
      off: disabled?.(),
    }),
    ({ role, label, value, hint, focusable, off }) => {
      const labeled = role !== undefined || label !== undefined || value !== undefined || hint !== undefined;
      if (off !== undefined) scene.setFocusable(node, !off);
      else if (focusable !== undefined) scene.setFocusable(node, focusable);
      if (!labeled && !installed && off === undefined) return;
      installed = labeled || off !== undefined;
      scene.setSemantics(
        node, role ?? Role.Generic, label,
        value, undefined, undefined, undefined,
        off === undefined ? undefined : off ? 1 : 0,
        undefined, undefined, hint,
      );
    },
  );
}

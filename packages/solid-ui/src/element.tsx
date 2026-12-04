import { createRenderEffect, onCleanup } from "solid-js";
import {
  bindNodeRef,
  bindStyle,
  scene,
  type NodeHandle,
  type PointerEventData,
  type StyleInput,
  type ViewEvents,
} from "@impasto/solid-renderer";
import type { ViewProps } from "./props.ts";
import { composeEventHandler, slotEvents, type SlotEventHandlers } from "./primitives/slot.ts";
import { Role } from "./semantics.ts";

export function eventsOf(props: ViewEvents): ViewEvents {
  return {
    pointerEvents: props.pointerEvents,
    hitSlop: props.hitSlop,
    dragClaim: props.dragClaim,
    state: props.state,
    group: props.group,
    onPointerDown: props.onPointerDown,
    onPointerDownCapture: props.onPointerDownCapture,
    onPointerMove: props.onPointerMove,
    onPointerMoveCapture: props.onPointerMoveCapture,
    onPointerUp: props.onPointerUp,
    onPointerUpCapture: props.onPointerUpCapture,
    onPointerCancel: props.onPointerCancel,
    onPointerCancelCapture: props.onPointerCancelCapture,
    onClickCapture: props.onClickCapture,
    onSecondaryClickCapture: props.onSecondaryClickCapture,
    onKeyDown: props.onKeyDown,
    onKeyDownCapture: props.onKeyDownCapture,
    onKeyUpCapture: props.onKeyUpCapture,
    onKeyUp: props.onKeyUp,
    onTextReplaced: props.onTextReplaced,
    onLink: props.onLink,
    onComposing: props.onComposing,
    onDragBegin: props.onDragBegin,
    onDragBy: props.onDragBy,
    onDragEnd: props.onDragEnd,
    onSecondaryClick: props.onSecondaryClick,
    onZoom: props.onZoom,
    onLongPress: props.onLongPress,
    onDoubleTap: props.onDoubleTap,
    onSwipe: props.onSwipe,
    onRotate: props.onRotate,
    onWheel: props.onWheel,
    onWheelCapture: props.onWheelCapture,
    recognizers: props.recognizers,
    focusable: props.focusable,
  };
}

type PressEvents = Required<Pick<ViewEvents,
  "onPress" | "onRelease" | "onClick" | "onFocus" | "onBlur" | "onKey" | "onText"
>>;

type SlotEvent = (typeof slotEvents)[number];
type SlotHandler = (...args: unknown[]) => boolean | void;
type Subscription = { callback: SlotHandler; primitive: boolean };
type SlotBinding = { subscriptions: Set<Subscription>; dispatch?: SlotHandler };
const subscriptions = new Map<NodeHandle, Map<SlotEvent, SlotBinding>>();

function updateDispatch(binding: SlotBinding): void {
  const seen = new Set<SlotHandler>();
  let dispatch: SlotHandler | undefined;
  for (const primitive of [false, true]) {
    for (const handler of binding.subscriptions) {
      if (handler.primitive === primitive && !seen.has(handler.callback)) {
        dispatch = composeEventHandler(handler.callback, dispatch);
        seen.add(handler.callback);
      }
    }
  }
  binding.dispatch = dispatch;
}

/** Bind the host or a primitive's events without replacing the other subscriptions. */
export function bindSlotEvents(node: NodeHandle, props: SlotEventHandlers, primitive = false): void {
  const owned = new Map<SlotEvent, Subscription>();
  function remove(name: SlotEvent): void {
    const entry = owned.get(name);
    const registry = subscriptions.get(node);
    const binding = registry?.get(name);
    if (!entry || !registry || !binding) return;
    if (binding.subscriptions.size === 1 && scene.hasNode(node)) {
      scene.setProp(node, name, undefined);
    }
    owned.delete(name);
    binding.subscriptions.delete(entry);
    if (binding.subscriptions.size > 0) {
      updateDispatch(binding);
      return;
    }
    registry.delete(name);
    if (!registry.size) subscriptions.delete(node);
  }
  const snapshot: (SlotHandler | undefined)[] = [];
  const applied: (SlotHandler | undefined)[] = [];
  let version = 0;
  createRenderEffect(() => {
    let changed = false;
    for (const [index, name] of slotEvents.entries()) {
      const callback = props[name] as SlotHandler | undefined;
      snapshot[index] = callback;
      changed ||= callback !== applied[index];
    }
    if (changed) version += 1;
    return version;
  }, () => {
    for (const [index, name] of slotEvents.entries()) {
      const callback = snapshot[index];
      if (callback === applied[index]) continue;
      remove(name);
      applied[index] = undefined;
      if (!callback) continue;
      let registry = subscriptions.get(node);
      let binding = registry?.get(name);
      if (!binding) {
        const entry: SlotBinding = { subscriptions: new Set() };
        scene.setProp(node, name, (...args: unknown[]) => entry.dispatch?.(...args));
        registry ??= new Map();
        registry.set(name, entry);
        subscriptions.set(node, registry);
        binding = entry;
      }
      const entry = { callback, primitive };
      owned.set(name, entry);
      binding.subscriptions.add(entry);
      updateDispatch(binding);
      applied[index] = callback;
    }
  });
  onCleanup(() => {
    for (const name of owned.keys()) remove(name);
  });
}

const forwardedPressEvents = [
  "pointerEvents", "hitSlop", "dragClaim", "state", "group", "onPointerDown", "onPointerDownCapture", "onPointerMove", "onPointerMoveCapture", "onPointerUp", "onPointerUpCapture", "onPointerCancel", "onPointerCancelCapture", "onClickCapture", "onSecondaryClickCapture", "onKeyDown", "onKeyDownCapture", "onKeyUpCapture",
  "onTextReplaced", "onLink", "onComposing", "onDragBegin", "onDragBy", "onDragEnd",
  "onSecondaryClick", "onZoom", "onLongPress", "onDoubleTap", "onSwipe", "onRotate", "onWheel", "onWheelCapture", "onKeyUp", "recognizers",
] as const satisfies readonly (keyof ViewEvents)[];

export function bindViewEvents(node: NodeHandle, props: ViewEvents, press: PressEvents, observeState?: () => boolean, setHovered?: (value: boolean) => void): void {
  const enter = (event: PointerEventData) => { setHovered?.(true); props.onHover?.(event); };
  const leave = (event: PointerEventData) => { setHovered?.(false); props.onLeave?.(event); };
  bindSlotEvents(node, {
    onClick: press.onClick, onKey: press.onKey, onText: press.onText,
    get onPress() { return observeState?.() || props.onPress ? press.onPress : undefined; },
    get onRelease() { return observeState?.() || props.onRelease ? press.onRelease : undefined; },
    get onFocus() { return observeState?.() || props.onFocus ? press.onFocus : undefined; },
    get onBlur() { return observeState?.() || props.onBlur ? press.onBlur : undefined; },
    get onHover() { return observeState?.() ? enter : props.onHover; },
    get onLeave() { return observeState?.() ? leave : props.onLeave; },
    get onPointerEnter() { return props.onPointerEnter; },
    get onPointerLeave() { return props.onPointerLeave; },
  }, true);
  const snapshot: unknown[] = [];
  const applied: unknown[] = [];
  let version = 0;
  createRenderEffect(
    () => {
      let changed = false;
      for (const [index, name] of forwardedPressEvents.entries()) {
        const value = props[name];
        snapshot[index] = value;
        changed ||= value !== applied[index];
      }
      if (changed) version += 1;
      return version;
    },
    () => {
      for (const [index, name] of forwardedPressEvents.entries()) {
        const value = snapshot[index];
        if (value !== applied[index]) {
          scene.setProp(node, name, value);
          applied[index] = value;
        }
      }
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
  bindSlotEvents(node, props);
  bindNodeRef(node, () => props.ref);
  createRenderEffect(() => props.focusGroup, (group, previous) => {
    if (group !== undefined || previous !== undefined) scene.setProp(node, "focusGroup", group ?? null);
  });
  createRenderEffect(() => props.semanticsHidden, (hidden, previous) => {
    if (hidden !== undefined || previous !== undefined) scene.setSemanticsHidden?.(node, !!hidden);
  });
  let appliedFocusable: boolean | undefined;
  let appliedSemantics: {
    role: ViewProps["role"];
    label: ViewProps["accessibilityLabel"];
    hint: ViewProps["accessibilityHint"];
    value: ViewProps["accessibilityValue"];
    off: boolean | undefined;
  } | undefined;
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
      const nextFocusable = off === undefined ? focusable : !off;
      if (nextFocusable !== undefined && nextFocusable !== appliedFocusable) {
        scene.setFocusable(node, nextFocusable);
        appliedFocusable = nextFocusable;
      }
      const labeled = role !== undefined || label !== undefined || value !== undefined || hint !== undefined;
      if (!labeled && !appliedSemantics && off === undefined) return;
      if (appliedSemantics && role === appliedSemantics.role && label === appliedSemantics.label
        && hint === appliedSemantics.hint && value === appliedSemantics.value && off === appliedSemantics.off) return;
      scene.setSemantics(
        node, role ?? Role.Generic, label,
        value, undefined, undefined, undefined,
        off === undefined ? undefined : off ? 1 : 0,
        undefined, undefined, hint,
      );
      appliedSemantics = labeled || off !== undefined ? { role, label, value, hint, off } : undefined;
    },
  );
}

import { createContext, createSignal, onCleanup, untrack, useContext } from "solid-js";
import { Anchored, Portal, type NodeHandle } from "@impasto/solid-renderer";
import { bindSlotEvents } from "../element.tsx";
import { View } from "../View.tsx";
import type { ViewProps } from "../props.ts";
import type { SlotHost } from "./slot.ts";

interface TooltipState {
  open(): boolean;
  anchor(): NodeHandle | null;
  setAnchor(id: NodeHandle | null): void;
  schedule(open: boolean): void;
}
const Context = createContext<TooltipState>();
function tooltip() {
  const state = useContext(Context);
  if (!state) throw new Error("Tooltip components require Tooltip.Root");
  return state;
}
function Root(props: ViewProps & { openDelay?: number; closeDelay?: number }) {
  const [open, setOpen] = createSignal(false);
  const [anchor, setAnchor] = createSignal<NodeHandle | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  function cancel() {
    if (timer !== undefined) clearTimeout(timer);
    timer = undefined;
  }
  onCleanup(cancel);
  const state = {
    open,
    anchor,
    setAnchor,
    schedule(next: boolean) {
      cancel();
      if (next !== open())
        timer = setTimeout(
          () => {
            timer = undefined;
            setOpen(next);
          },
          next ? (props.openDelay ?? 400) : (props.closeDelay ?? 100),
        );
    },
  };
  return <Context value={state}>{props.children}</Context>;
}
function hoverEvents(props: ViewProps, s: TooltipState): Required<Pick<ViewProps, "onPointerEnter" | "onPointerLeave">> {
  return {
    onPointerEnter(event) {
      props.onPointerEnter?.(event);
      if (!event.defaultPrevented) s.schedule(true);
    },
    onPointerLeave(event) {
      props.onPointerLeave?.(event);
      if (!event.defaultPrevented) s.schedule(false);
    },
  };
}
function Trigger(props: ViewProps & { asChild?: SlotHost }) {
  const s = tooltip();
  const events = {
    ...hoverEvents(props, s),
    onFocus() {
      props.onFocus?.();
      s.schedule(true);
    },
    onBlur() {
      props.onBlur?.();
      s.schedule(false);
    },
  };
  const asChild = untrack(() => props.asChild);
  if (asChild) {
    return asChild({
      handlers: events,
      ref: (id) => {
        s.setAnchor(id);
        props.ref?.(id);
        if (id !== null) bindSlotEvents(id, events, true);
      },
      get children() {
        return props.children;
      },
    });
  }
  return (
    <View
      {...props}
      ref={(id) => {
        s.setAnchor(id);
        props.ref?.(id);
      }}
      onPointerEnter={events.onPointerEnter}
      onPointerLeave={events.onPointerLeave}
      onFocus={events.onFocus}
      onBlur={events.onBlur}
    >
      {props.children}
    </View>
  );
}
function Content(props: ViewProps & { asChild?: SlotHost }) {
  const s = tooltip();
  const events = hoverEvents(props, s);
  const asChild = untrack(() => props.asChild);
  return (
    <Portal when={s.open() && !!s.anchor()}>
      <Anchored anchor={s.anchor() ?? 0} flip shift>
        {asChild ? (
          asChild({
            handlers: events,
            ref: (id) => {
              props.ref?.(id);
              if (id !== null) bindSlotEvents(id, events, true);
            },
            get children() {
              return props.children;
            },
          })
        ) : (
          <View
            {...props}
            pointerEvents="opaque"
            onPointerEnter={events.onPointerEnter}
            onPointerLeave={events.onPointerLeave}
          >
            {props.children}
          </View>
        )}
      </Anchored>
    </Portal>
  );
}
export const Tooltip = { Root, Trigger, Content };

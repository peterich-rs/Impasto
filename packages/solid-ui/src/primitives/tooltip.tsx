import { createContext, createSignal, onCleanup, useContext } from "solid-js";
import { Anchored, Portal, type NodeHandle } from "@impasto/solid-renderer";
import { View } from "../View.tsx";
import type { ViewProps } from "../props.ts";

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
function Trigger(props: ViewProps) {
  const s = tooltip();
  return (
    <View
      {...props}
      ref={(id) => {
        s.setAnchor(id);
        props.ref?.(id);
      }}
      onPointerEnter={(event) => {
        s.schedule(true);
        props.onPointerEnter?.(event);
      }}
      onPointerLeave={(event) => {
        s.schedule(false);
        props.onPointerLeave?.(event);
      }}
      onFocus={() => {
        s.schedule(true);
        props.onFocus?.();
      }}
      onBlur={() => {
        s.schedule(false);
        props.onBlur?.();
      }}
    >
      {props.children}
    </View>
  );
}
function Content(props: ViewProps) {
  const s = tooltip();
  return (
    <Portal when={s.open() && !!s.anchor()}>
      <Anchored anchor={s.anchor() ?? 0} flip shift>
        <View
          {...props}
          pointerEvents="opaque"
          onPointerEnter={() => s.schedule(true)}
          onPointerLeave={() => s.schedule(false)}
        >
          {props.children}
        </View>
      </Anchored>
    </Portal>
  );
}
export const Tooltip = { Root, Trigger, Content };

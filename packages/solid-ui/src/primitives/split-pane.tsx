import { untrack, createContext, createSignal, useContext } from "solid-js";
import { scene, useNodeRect, type NodeHandle } from "@impasto/solid-renderer";
import { View } from "../View.tsx";
import type { ViewProps } from "../props.ts";
import { Role } from "../semantics.ts";

type Orientation = "horizontal" | "vertical";
interface SplitState {
  orientation(): Orientation;
  ratio(): number;
  resize(delta: number): void;
}
const Context = createContext<SplitState>();

function Root(
  props: ViewProps & {
    orientation?: Orientation;
    ratio?: number;
    defaultRatio?: number;
    minRatio?: number;
    maxRatio?: number;
    onResize?: (ratio: number) => void;
  },
) {
  const [local, setLocal] = createSignal(
    untrack(() => props.defaultRatio ?? 0.5),
  );
  const [node, setNode] = createSignal<NodeHandle | null>(null);
  const rect = useNodeRect(node);
  const state: SplitState = {
    orientation: () => props.orientation ?? "horizontal",
    ratio: () => props.ratio ?? local(),
    resize(delta) {
      const size =
        state.orientation() === "horizontal"
          ? rect().contentW
          : rect().contentH;
      if (size <= 0) return;
      const ratio = Math.min(
        props.maxRatio ?? 1,
        Math.max(props.minRatio ?? 0, state.ratio() + delta / size),
      );
      if (props.ratio === undefined) setLocal(ratio);
      props.onResize?.(ratio);
    },
  };
  return (
    <Context value={state}>
      <View
        {...props}
        style={[
          {
            flexDirection:
              state.orientation() === "horizontal" ? "row" : "column",
          },
          ...[props.style].flat(),
        ]}
        ref={(id) => {
          setNode(id);
          props.ref?.(id);
        }}
      >
        {props.children}
      </View>
    </Context>
  );
}

function Pane(props: ViewProps & { side: "first" | "second" }) {
  const state = useContext(Context);
  if (!state) throw new Error("SplitPane.Pane requires SplitPane.Root");
  return (
    <View
      {...props}
      style={[
        {
          minWidth: 0,
          minHeight: 0,
          flexBasis: 0,
          flexGrow: props.side === "first" ? state.ratio() : 1 - state.ratio(),
        },
        ...[props.style].flat(),
      ]}
    >
      {props.children}
    </View>
  );
}

/** Handles can also drive a caller-owned split measured in points. */
function Handle(
  props: ViewProps & {
    orientation?: Orientation;
    onResizeBy?: (delta: number) => void;
    keyboardStep?: number;
  },
) {
  const state = useContext(Context);
  const horizontal = () =>
    (props.orientation ?? state?.orientation() ?? "horizontal") ===
    "horizontal";
  const resize = (delta: number) =>
    (props.onResizeBy ?? state?.resize)?.(delta);
  let pointer: number | undefined;
  let last = 0;
  return (
    <View
      {...props}
      role={Role.Separator}
      focusable
      group
      pointerEvents="box-only"
      style={[
        { flexShrink: 0, cursor: horizontal() ? "col-resize" : "row-resize" },
        ...[props.style].flat(),
      ]}
      onPointerDown={(event) => {
        if (pointer !== undefined || event.button !== 0) return;
        pointer = event.pointerId;
        last = horizontal() ? event.sceneX : event.sceneY;
        scene.setPointerCapture(event.currentTarget, pointer);
      }}
      onPointerMove={(event) => {
        if (pointer !== event.pointerId) return;
        const next = horizontal() ? event.sceneX : event.sceneY;
        resize(next - last);
        last = next;
      }}
      onPointerUp={(event) => {
        if (event.pointerId === pointer) pointer = undefined;
      }}
      onPointerCancel={(event) => {
        if (event.pointerId === pointer) pointer = undefined;
      }}
      onKeyDown={(event) => {
        const keys = horizontal() ? ["Left", "Right"] : ["Up", "Down"];
        const direction = keys.indexOf(event.key);
        if (direction < 0) return;
        resize((direction ? 1 : -1) * (props.keyboardStep ?? 12));
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      {props.children}
    </View>
  );
}

export const SplitPane = { Root, Pane, Handle };

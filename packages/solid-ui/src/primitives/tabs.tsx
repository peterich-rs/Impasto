import {
  untrack,
  createContext,
  createRenderEffect,
  createSignal,
  useContext,
  Show,
} from "solid-js";
import { scene, type NodeHandle } from "@impasto/solid-renderer";
import { Pressable } from "../Pressable.tsx";
import { View } from "../View.tsx";
import { Role } from "../semantics.ts";
import type { PressableProps, ViewProps } from "../props.ts";

interface TabsState {
  value(): string;
  select(value: string): void;
  list(): NodeHandle | null;
  setList(node: NodeHandle | null): void;
  targets(keys: readonly string[]): NodeHandle[];
  trigger(): NodeHandle | null;
  register(value: string, node: NodeHandle | null): void;
}

const Context = createContext<TabsState>();
function tabs(): TabsState {
  const state = useContext(Context);
  if (!state) throw new Error("Tabs components require Tabs.Root");
  return state;
}

function Root(
  props: ViewProps & {
    value?: string;
    defaultValue?: string;
    onValueChange?: (value: string) => void;
  },
) {
  const [local, setLocal] = createSignal(
    untrack(() => props.defaultValue ?? ""),
  );
  const [list, setList] = createSignal<NodeHandle | null>(null);
  const [nodes, setNodes] = createSignal(new Map<string, NodeHandle>());
  const value = () => props.value ?? local();
  const state: TabsState = {
    value,
    list,
    setList,
    targets: (keys) => keys.map((key) => nodes().get(key) ?? 0),
    trigger: () => nodes().get(value()) ?? null,
    select(next) {
      if (value() === next) return;
      if (props.value === undefined) setLocal(next);
      props.onValueChange?.(next);
    },
    register(key, node) {
      setNodes((previous) => {
        const next = new Map(previous);
        if (node) next.set(key, node);
        else next.delete(key);
        return next;
      });
    },
  };
  return (
    <Context value={state}>
      <View {...props}>{props.children}</View>
    </Context>
  );
}

function List(props: ViewProps & { orientation?: "horizontal" | "vertical" }) {
  const state = tabs();
  return (
    <View
      {...props}
      role={Role.TabList}
      focusGroup={{
        orientation: props.orientation ?? "horizontal",
        loop: true,
      }}
      style={[
        { flexDirection: props.orientation === "vertical" ? "column" : "row" },
        ...[props.style].flat(),
      ]}
      ref={(node) => {
        state.setList(node);
        props.ref?.(node);
      }}
    >
      {props.children}
    </View>
  );
}

function Trigger(props: PressableProps & { value: string }) {
  const state = tabs();
  return (
    <Pressable
      {...props}
      role={Role.Tab}
      state={{ ...props.state, selected: state.value() === props.value }}
      ref={(node) => {
        state.register(props.value, node);
        props.ref?.(node);
      }}
      onClick={(event) => {
        state.select(props.value);
        props.onClick?.(event);
      }}
    >
      {props.children}
    </Pressable>
  );
}

function Indicator(
  props: ViewProps & {
    pager?: { node: NodeHandle; keys: readonly string[] };
    mode?: "underline" | "fill" | "match-rect";
    height?: number;
    inset?: number;
    animate?: { stiffness: number; damping: number };
  },
) {
  const state = tabs();
  const [node, setNode] = createSignal<NodeHandle | null>(null);
  createRenderEffect(
    () => ({
      marker: node(),
      target: state.trigger(),
      space: state.list(),
      mode: props.mode ?? ("underline" as const),
      height: props.height,
      inset: props.inset,
      animate: props.animate,
      pager: props.pager && {
        node: props.pager.node,
        targets: state.targets(props.pager.keys),
      },
    }),
    ({ marker, target, space, mode, height, inset, animate, pager }) => {
      if (marker)
        scene.setBoundsLink(
          marker,
          target && space
            ? {
                target,
                space,
                mode,
                height,
                inset,
                animate,
                pager: pager?.targets.every(Boolean) ? pager : undefined,
              }
            : null,
        );
    },
  );
  return (
    <View
      {...props}
      pointerEvents="none"
      style={[
        { position: "absolute", width: 0, height: 0 },
        ...[props.style].flat(),
      ]}
      ref={(id) => {
        setNode(id);
        props.ref?.(id);
      }}
    />
  );
}

function Content(props: ViewProps & { value: string }) {
  const state = tabs();
  return (
    <Show when={state.value() === props.value}>
      <View {...props} role={Role.TabPanel}>
        {props.children}
      </View>
    </Show>
  );
}

export const Tabs = { Root, List, Trigger, Indicator, Content };

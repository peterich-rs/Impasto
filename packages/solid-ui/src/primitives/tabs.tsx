import {
  untrack,
  createContext,
  createRenderEffect,
  createSignal,
  useContext,
  Show,
} from "solid-js";
import { scene, SubtreeVisibleContext, bindStyle, type NodeHandle } from "@impasto/solid-renderer";
import { PressableRoot } from "../Pressable.tsx";
import { bindBox } from "../element.tsx";
import { View, StyledView, type StyledViewProps } from "../View.tsx";
import { Role } from "../semantics.ts";
import type { PressableProps, ViewProps } from "../props.ts";
import type { SlotHost } from "./slot.ts";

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
  props: StyledViewProps & {
    value?: string;
    defaultValue?: string;
    onValueChange?: (value: string) => void;
    asChild?: SlotHost;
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
  const asChild = untrack(() => props.asChild);
  return (
    <Context value={state}>
      {asChild ? (
        asChild({
          ref: (node) => {
            if (node === null) {
              props.ref?.(null);
              return;
            }
            bindBox(node, props, () => props.componentStyle);
          },
          get children() {
            return props.children;
          },
        })
      ) : (
        <StyledView {...props}>{props.children}</StyledView>
      )}
    </Context>
  );
}

function viewPropsOf(props: ViewProps, overrides: ViewProps): ViewProps {
  return {
    get ref() { return overrides.ref ?? props.ref; },
    get role() { return overrides.role ?? props.role; },
    get focusGroup() { return overrides.focusGroup ?? props.focusGroup; },
    get focusable() { return overrides.focusable ?? props.focusable; },
    get class() { return props.class; },
    get classList() { return props.classList; },
    get style() { return overrides.style !== undefined ? overrides.style : props.style; },
    get accessibilityLabel() { return props.accessibilityLabel; },
    get accessibilityHint() { return props.accessibilityHint; },
    get accessibilityValue() { return props.accessibilityValue; },
  };
}

function List(
  props: StyledViewProps & { orientation?: "horizontal" | "vertical"; asChild?: SlotHost },
) {
  const state = tabs();
  const asChild = untrack(() => props.asChild);
  if (asChild) {
    return asChild({
      ref: (node) => {
        state.setList(node);
        if (node === null) {
          props.ref?.(null);
          return;
        }
        bindBox(
          node,
          viewPropsOf(props, {
            role: Role.TabList,
            get focusGroup() {
              return props.focusGroup ?? { orientation: props.orientation ?? "horizontal", loop: true };
            },
          }),
          () => [
            { flexDirection: props.orientation === "vertical" ? "column" : "row" },
            ...[props.componentStyle].flat(),
          ],
        );
      },
      get children() {
        return props.children;
      },
    });
  }
  return (
    <StyledView
      {...props}
      role={Role.TabList}
      focusGroup={props.focusGroup ?? { orientation: props.orientation ?? "horizontal", loop: true }}
      componentStyle={[
        { flexDirection: props.orientation === "vertical" ? "column" : "row" },
        ...[props.componentStyle].flat(),
      ]}
      ref={(node) => {
        state.setList(node);
        props.ref?.(node);
      }}
    >
      {props.children}
    </StyledView>
  );
}

function Trigger(props: PressableProps & { value: string; componentStyle?: StyledViewProps["componentStyle"] }) {
  const state = tabs();
  return (
    <PressableRoot
      {...props}
      role={Role.Tab}
      state={{ ...props.state, selected: state.value() === props.value }}
      ref={(node) => {
        state.register(props.value, node);
        props.ref?.(node);
      }}
      onClick={(event) => {
        props.onClick?.(event);
        if (!event.defaultPrevented) state.select(props.value);
      }}
    >
      {props.children}
    </PressableRoot>
  );
}

function Indicator(
  props: StyledViewProps & {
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
    <StyledView
      {...props}
      pointerEvents="none"
      componentStyle={[
        { position: "absolute", width: 0, height: 0 },
        ...[props.componentStyle].flat(),
      ]}
      ref={(id) => {
        setNode(id);
        props.ref?.(id);
      }}
    />
  );
}

function Content(props: ViewProps & { value: string; keepAlive?: boolean; asChild?: SlotHost }) {
  const state = tabs();
  const parentVisible = useContext(SubtreeVisibleContext);
  const active = () => state.value() === props.value;
  const asChild = untrack(() => props.asChild);
  const keepAlive = untrack(() => props.keepAlive);
  if (keepAlive) {
    return (
      <SubtreeVisibleContext value={() => parentVisible() && active()}>
        {asChild ? (
          asChild({
            ref: (node) => {
              if (node === null) {
                props.ref?.(null);
                return;
              }
              bindBox(
                node,
                viewPropsOf(props, {
                  role: Role.TabPanel,
                  get style() {
                    return [...[props.style].flat(), active() ? undefined : { display: "none" as const }];
                  },
                }),
              );
            },
            get children() {
              return props.children;
            },
          })
        ) : (
          <StyledView
            {...props}
            role={Role.TabPanel}
            style={[...[props.style].flat(), active() ? undefined : { display: "none" }]}
          >
            {props.children}
          </StyledView>
        )}
      </SubtreeVisibleContext>
    );
  }
  return (
    <Show when={active()}>
      {asChild ? (
        asChild({
          ref: (node) => {
            if (node === null) {
              props.ref?.(null);
              return;
            }
            bindBox(node, viewPropsOf(props, { role: Role.TabPanel }));
          },
          get children() {
            return props.children;
          },
        })
      ) : (
        <View {...props} role={Role.TabPanel}>
          {props.children}
        </View>
      )}
    </Show>
  );
}

export const Tabs = { Root, List, Trigger, Indicator, Content };

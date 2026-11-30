import { createRenderEffect, For, Show } from "solid-js";
import { scene, Text, type NodeHandle } from "@impasto/solid-renderer";
import { Tabs as Primitive } from "./primitives/tabs.tsx";
import { View } from "./View.tsx";
import type { TabsProps } from "./props.ts";
import { useTheme } from "./use-theme.ts";

export function Tabs(props: TabsProps): NodeHandle {
  const theme = useTheme();
  const underline = () =>
    (props.variant ?? (props.pager ? "underline" : "pill")) === "underline";
  createRenderEffect(
    () => ({
      node: props.pager?.node(),
      page: props.tabs.findIndex((tab) => tab.id === props.selected),
    }),
    ({ node, page }) => {
      if (node) scene.setPageAnchor(node, page >= 0 ? page : null);
    },
  );
  const pages = () => {
    const node = props.pager?.node();
    return node ? { node, keys: props.tabs.map((tab) => tab.id) } : undefined;
  };
  function select(id: string) {
    const pager = props.pager;
    const node = pager?.node();
    if (node)
      pager?.scrollTo(
        props.tabs.findIndex((tab) => tab.id === id) * scene.rect(node).w,
        0,
        { stiffness: 220, damping: 30 },
      );
    props.onSelect(id);
  }
  return (
    <Primitive.Root
      {...props}
      value={props.selected}
      onValueChange={select}
      style={[{ gap: theme().space.s }, ...[props.style].flat()]}
    >
      <Primitive.List
        style={{
          flexWrap: "wrap",
          gap: props.variant === "segmented" ? 0 : theme().space.s,
        }}
      >
        <For each={props.tabs}>
          {(tab) => (
            <Primitive.Trigger
              value={tab.id}
              accessibilityLabel={tab.label}
              class={props.tabProps?.class}
              classList={props.tabProps?.classList}
              style={[
                {
                  justifyContent: "center",
                  alignItems: "center",
                  paddingLeft: theme().space.m,
                  paddingRight: theme().space.m,
                  minHeight: theme().density === "desktop" ? 28 : 44,
                  cursor: "pointer",
                  borderRadius: underline() ? 0 : theme().radius.s,
                  color: theme().color.text,
                  _hover: { backgroundColor: theme().color.surfaceContainer },
                  _selected: {
                    backgroundColor: underline()
                      ? "transparent"
                      : theme().color.primaryContainer,
                  },
                  _focusVisible: {
                    outlineWidth: 2,
                    outlineColor: theme().color.focusRing,
                  },
                },
                ...[props.tabProps?.style].flat(),
              ]}
            >
              <Text>{tab.label}</Text>
            </Primitive.Trigger>
          )}
        </For>
        <Show when={underline()}>
          <Primitive.Indicator
            pager={pages()}
            style={{ backgroundColor: theme().color.accent }}
          />
        </Show>
      </Primitive.List>
      <View {...props.panelProps}>{props.children}</View>
    </Primitive.Root>
  );
}

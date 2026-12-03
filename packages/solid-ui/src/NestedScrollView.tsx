import { View as HostView } from "@impasto/solid-renderer/host";
import { createSignal, createTrackedEffect, onCleanup, Show, untrack } from "solid-js";
import {
  scene,
  useNodeRect,
  type NodeHandle,
  type StyleInput,
  type UIChildren,
} from "@impasto/solid-renderer";
import { ScrollArea, bouncing } from "./ScrollArea.tsx";
import { createScrollController, type ScrollController } from "./ScrollController.ts";

export interface NestedScrollViewProps {
  headerHeight: number;
  collapsedHeight?: number;
  header: (scroll: ScrollController, progress: () => number) => UIChildren;
  pinned?: UIChildren;
  children?: UIChildren;
  class?: string;
  style?: StyleInput;
}

/** Coordinates a collapsible header with the active descendant scroller. */
export function NestedScrollView(props: NestedScrollViewProps): NodeHandle {
  const scroll = createScrollController();
  const [viewport, setViewport] = createSignal<NodeHandle | null>(null);
  const [pinned, setPinned] = createSignal<NodeHandle | null>(null);
  const viewportRect = useNodeRect(viewport);
  const pinnedRect = useNodeRect(pinned);
  const headerHeight = () => Number.isFinite(props.headerHeight) ? Math.max(0, props.headerHeight) : 0;
  const collapsedHeight = () => {
    const height = props.collapsedHeight ?? 0;
    return Number.isFinite(height) ? Math.max(0, Math.min(headerHeight(), height)) : 0;
  };
  const collapsible = () => headerHeight() - collapsedHeight();
  const [offset, setOffset] = createSignal(0);
  let stopOffset: (() => void) | undefined;
  const progress = () => {
    if (stopOffset === undefined) {
      setOffset(untrack(() => scroll.offset().y));
      stopOffset = scroll.onOffset(({ y }) => setOffset(y));
    }
    const range = collapsible();
    return range === 0 ? 0 : Math.max(0, Math.min(1, offset() / range));
  };

  createTrackedEffect(() => {
    const node = viewport();
    if (node) scene.setScrollChainMode?.(node, "preScroll", 0, collapsible(), "y");
  });
  onCleanup(() => stopOffset?.());

  return (
    <HostView
      class={props.class}
      style={[
        { flex: 1, minHeight: 0, width: "100%", height: "100%", overflow: "hidden" },
        ...[props.style].flat(),
      ]}
    >
      <ScrollArea
        axis="vertical"
        controller={scroll}
        physics={{ ...bouncing, accept: "overflow" }}
        viewportRef={setViewport}
        style={{ flex: 1, width: "100%", minHeight: 0 }}
      >
        <HostView style={{ width: "100%", height: headerHeight(), flexShrink: 0 }}>
          {props.header(scroll, progress)}
        </HostView>
        <Show when={props.pinned !== undefined}>
          <HostView ref={setPinned} style={{ width: "100%", flexShrink: 0 }}>
            {props.pinned}
          </HostView>
        </Show>
        <HostView style={{
          width: "100%",
          flexShrink: 0,
          height: Math.max(0, viewportRect().contentH - collapsedHeight() - pinnedRect().h),
        }}>
          {props.children}
        </HostView>
      </ScrollArea>
    </HostView>
  );
}

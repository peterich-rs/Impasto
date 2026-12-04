import { View as HostView, Stack as HostStack } from "@impasto/solid-renderer/host";
import { For, Show, batch, createMemo, createRenderEffect, createSignal, createTrackedEffect, onCleanup, untrack } from "solid-js";
import {
  Text,
  bindListRenderer,
  bindNodeRef,
  bindStyle,
  createSlot,
  directionFor,
  onLayout,
  scene,
  type NodeHandle,
  type UIChildren,
} from "@impasto/solid-renderer";
import { Button } from "./Button.tsx";
import { RefreshControl } from "./RefreshControl.tsx";
import { ScrollArea, bouncing, type ScrollPhysics } from "./ScrollArea.tsx";
import {
  createScrollController,
  refreshListener,
  type ScrollController,
} from "./ScrollController.ts";
import { useScrollThreshold } from "./scroll-rules.ts";
import type { VirtualListProps } from "./props.ts";
import { useTheme } from "./use-theme.ts";
const restoredOffsets = new Map<
  string,
  {
    x: number;
    y: number;
  }
>();
type IndexOptions = { align?: "start" | "center" | "end"; animated?: boolean };
type ScrollToIndex = (index: number, options?: IndexOptions) => boolean;
export type VirtualListController = {
  readonly scroll: ScrollController;
  scrollToIndex: ScrollToIndex;
};

const listBindings = new WeakMap<VirtualListController, ScrollToIndex>();

export function createVirtualListController(): VirtualListController {
  const controller: VirtualListController = {
    scroll: createScrollController(),
    scrollToIndex: (index, options) => listBindings.get(controller)?.(index, options) ?? false,
  };
  return controller;
}
type Pin = {
  index: number;
  key: string;
};

/**
 * Mounts only the rows near the viewport. Window, measurement, and chrome
 * live on `ListDriver`. This component is the template and the render callback.
 */
export function VirtualList<T>(props: VirtualListProps<T>): NodeHandle {
  return List(props);
}

function List<T>(props: VirtualListProps<T> & {
  rowForItem?: (index: number) => number;
  renderRow?: (item: () => T, index: () => number) => UIChildren;
}): NodeHandle {
  const horizontal = untrack(() => props.axis === "horizontal");
  const estimate = () => props.estimatedItemSize ?? 44;
  const items = createMemo(() => {
    if (props.renderRow) return props.items;
    const seen = new Set<string>();
    return props.items.filter(item => {
      const key = String(props.itemKey(item));
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
  });
  const theme = useTheme();
  const controller = untrack(() => props.controller);
  const scroll = controller?.scroll ?? createScrollController();
  const native = untrack(() => scene.listDriver?.(props.overscan ?? 4, estimate()));
  if (native === undefined) {
    throw new Error("listDriver is not linked");
  }
  if (controller) {
    const jump: ScrollToIndex = (index, options) => {
      if (!Number.isSafeInteger(index) || index < 0) return false;
      const row = props.rowForItem?.(index) ?? index;
      return row >= 0 && row < items().length
        && native.scrollToIndex(row, options?.align ?? "start", options?.animated ?? false);
    };
    listBindings.set(controller, jump);
    onCleanup(() => {
      if (listBindings.get(controller) === jump) listBindings.delete(controller);
    });
  }
  const restoreKey = untrack(() => props.restoreKey);
  const initial = restoreKey ? restoredOffsets.get(restoreKey) : undefined;
  const [extent, setExtent] = createSignal(0);
  const [thumbOn, setThumbOn] = createSignal(false);
  const [thumbH, setThumbH] = createSignal(24);
  const [hThumbOn, setHThumbOn] = createSignal(false);
  const [hThumbW, setHThumbW] = createSignal(24);
  const [pin, setPin] = createSignal<Pin | null>(null);
  const [headerExtent, setHeaderExtent] = createSignal(0);
  const [footerExtent, setFooterExtent] = createSignal(0);
  const isRtl = () => props.rtl ?? directionFor(theme().locale) === "rtl";
  const [headerNode, setHeaderNode] = createSignal(0);
  const [footerNode, setFooterNode] = createSignal(0);
  let viewport = 0;
  let contentId = 0;
  let top = 0;
  let bottom = 0;
  let rows = 0;
  let vThumb = 0;
  let hThumb = 0;
  let pinNode = 0;
  let vSize = 0;
  let hSize = 0;
  let dragBy = () => {};
  let dragEnd = () => {};
  function syncNodes(): void {
    native.bind(
      viewport,
      contentId,
      top,
      bottom,
      rows,
      vThumb,
      hThumb,
      pinNode,
      vSize,
      hSize,
    );
  }
  createTrackedEffect(() => {
    native.configure(
      estimate(),
      props.overscan ?? 4,
      (props.error ?? "").length > 0,
    );
    native.configureLayout?.({
      axis: horizontal ? "horizontal" : "vertical",
      columns: 1,
      mainGap: 0,
      crossGap: 0,
      rtl: isRtl(),
      headerExtent: props.header ? headerExtent() : 0,
      footerExtent: props.footer ? footerExtent() : 0,
    });
    if (horizontal) {
      scroll.setPull(0, 64);
    } else if (props.refresh) {
      scroll.setPull(0, props.refresh.threshold ?? 64);
    } else if (props.onRefresh) {
      scroll.setPull(2, 64);
    }
  });
  let syncItems: ((list: readonly T[], keyOf: (item: T, index: number) => string) => void) | undefined;
  createTrackedEffect(() => {
    const list = items();
    native.setItems(
      list.map((item, index) => ({
        key: String(props.itemKey(item)),
        type: props.recycle ? props.recycle.typeOf(item) : "item",
        sticky: props.sticky?.(item, index) === true,
      })),
    );
    syncItems?.(list, (item) => String(props.itemKey(item)));
  });
  let appliedPin: Pin | null = null;
  onCleanup(
    bindListRenderer(native, {
      parent: () => rows,
      poolSize: () => (props.recycle ? (props.recycle.poolSize ?? 8) : 0),
      itemAt: (index) => items()[index] as T,
      render: (item, index) => {
        if (props.recycle) {
          return props.recycle.render(item, index);
        }
        if (props.renderRow) return props.renderRow(item, index);
        return () => props.children?.(item(), index());
      },
      createSlot,
      onReady(controls) {
        syncItems = controls.syncItems;
      },
      onChrome(chrome) {
        batch(() => {
          setExtent(chrome.extent);
          setThumbOn(chrome.thumbOn);
          setThumbH(chrome.thumbLen);
          setHThumbOn(chrome.hThumbOn);
          setHThumbW(chrome.hThumbLen);
          if (chrome.pinIndex < 0) {
            if (appliedPin === null) return;
            appliedPin = null;
          } else {
            if (appliedPin?.index === chrome.pinIndex && appliedPin?.key === chrome.pinKey) return;
            appliedPin = { index: chrome.pinIndex, key: chrome.pinKey };
          }
          setPin(appliedPin);
          props.onPin?.(appliedPin?.key ?? null);
        });
      },

    }),
  );
  createTrackedEffect(() => {
    if (!horizontal && !props.refresh) {
      onCleanup(refreshListener(scroll, () => props.onRefresh?.()));
    }
  });
  createRenderEffect(
    () => [headerNode(), footerNode()] as const,
    ([header, footer]) => {
      const nodes = [header, footer].filter(Boolean);
      const measure = (node: number) => {
        if (!node || !scene.hasNode(node)) return 0;
        const rect = scene.rect(node);
        return horizontal ? rect.w : rect.h;
      };
      const updateExtents = () => {
        setHeaderExtent(measure(header));
        setFooterExtent(measure(footer));
      };
      updateExtents();
      if (nodes.length > 0) return onLayout(updateExtents, nodes);
    },
  );
  onCleanup(() => {
    if (restoreKey) {
      restoredOffsets.set(restoreKey, scroll.offset());
    }
    native.release();
  });
  const nearEnd = useScrollThreshold(scroll, {
    from: "end",
    axis: horizontal ? "x" : "y",
    get value() {
      return props.endReachedDistance ?? (props.overscan ?? 4) * estimate();
    },
    get enabled() {
      return props.onEndReached !== undefined && items().length > 0 && !props.error;
    },
  });
  let endLength = 0;
  createTrackedEffect(() => {
    if (!nearEnd()) return;
    untrack(() => {
      const length = items().length;
      if (length === endLength) return;
      endLength = length;
      props.onEndReached?.();
    });
  });
  const errored = () => (props.error ?? "").length > 0;
  const pinned = () => {
    const box = pin();
    if (box === null) {
      return null;
    }
    return items()[box.index] === undefined ? null : box;
  };
  return (
    <Show
      when={!errored()}
      fallback={
        <HostView
          style={{
            gap: theme().space.s,
          }}
        >
          <Text
            style={{
              fontSize: theme().typography.body.size,
              color: theme().color.danger,
              writingDirection: directionFor(theme().locale),
            }}
          >
            {props.error ?? ""}
          </Text>
          <Show when={props.onRetry}>
            <Button label="Retry" onClick={() => props.onRetry?.()} />
          </Show>
        </HostView>
      }
    >
      <Show
        when={items().length > 0}
        fallback={
          props.skeleton ? (
            <HostView>{props.skeleton()}</HostView>
          ) : props.empty ? (
            <HostView>{props.empty()}</HostView>
          ) : (
            <HostView
              style={{
                width: 0,
                height: 0,
              }}
            />
          )
        }
      >
        <HostStack
          ref={(node) => {
            if (node === null) return;
            bindStyle(node, {
              defaults: {
                width: "100%",
                height: "100%",
                flex: 1,
                flexShrink: 1,
                minWidth: 0,
                minHeight: 0,
                overflow: "hidden",
                gridTemplateColumns: "minmax(0, 1fr)",
                gridTemplateRows: "minmax(0, 1fr)",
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
          }}
        >
          <ScrollArea
            axis={horizontal ? "horizontal" : "vertical"}
            contentMin={horizontal ? 0 : extent()}
            initialOffset={initial}
            controller={scroll}
            physics={!horizontal && (props.refresh || props.onRefresh)
              ? { ...(props.physics ?? bouncing), accept: props.physics?.accept ?? "always" }
              : props.physics}
            contentProps={horizontal ? { style: { flexDirection: "row", layoutDirection: isRtl() ? "rtl" : "ltr" } } : undefined}
            class={props.viewportProps?.class}
            classList={props.viewportProps?.classList}
            style={props.viewportProps?.style}
            onDragBy={() => dragBy()}
            onDragEnd={() => dragEnd()}
            viewportRef={(id) => {
              viewport = id ?? 0;
              syncNodes();
            }}
            contentRef={(id) => {
              contentId = id ?? 0;
              syncNodes();
            }}
          >
            {!horizontal && props.refresh ? (
              <RefreshControl
                controller={scroll}
                threshold={props.refresh.threshold}
                onRefresh={() => props.refresh?.onRefresh()}
                gesture={(handlers) => {
                  dragBy = handlers.onDragBy;
                  dragEnd = handlers.onDragEnd;
                }}
              >
                {props.refresh.indicator}
              </RefreshControl>
            ) : null}
            <Show when={props.header !== undefined}>
              <HostView
                ref={(node) => setHeaderNode(node ?? 0)}
                style={{ flexShrink: 0 }}
              >
                {props.header?.()}
              </HostView>
            </Show>
            <HostView
              ref={(node) => {
                if (node === null) return;
                top = node;
                syncNodes();
              }}
              style={{
                width: horizontal ? 0 : 1,
                height: horizontal ? 1 : 0,
                flexShrink: 0,
              }}
            />
            <HostView
              ref={(node) => {
                if (node === null) return;
                rows = node;
                scene.setStyleSurface(node, "list-content");
                bindStyle(node, {
                  get defaults() { return horizontal ? { flexDirection: "row" as const, flexShrink: 0 } : undefined; },
                  get class() {
                    return props.contentProps?.class;
                  },
                  get classList() {
                    return props.contentProps?.classList;
                  },
                  get style() {
                    return props.contentProps?.style;
                  },
                });
                syncNodes();
              }}
            />
            <HostView
              ref={(node) => {
                if (node === null) return;
                bottom = node;
                syncNodes();
              }}
              style={{
                width: horizontal ? 0 : 1,
                height: horizontal ? 1 : 0,
                flexShrink: 0,
              }}
            />
            <Show when={props.footer !== undefined}>
              <HostView
                ref={(node) => setFooterNode(node ?? 0)}
                style={{ flexShrink: 0 }}
              >
                {props.footer?.()}
              </HostView>
            </Show>
          </ScrollArea>
          <Show when={pinned()} keyed>
            {(box) => (
              <HostView
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: horizontal ? undefined : "100%",
                  height: horizontal ? "100%" : undefined,
                  alignItems: "stretch",
                }}
                ref={(node) => {
                  if (node === null) return;
                  pinNode = node;
                  syncNodes();
                }}
              >
                {props.recycle
                  ? props.recycle.render(
                      () => items()[box.index] as T,
                      () => box.index,
                    )
                  : props.children?.(items()[box.index] as T, box.index)}
              </HostView>
            )}
          </Show>
          <Show when={thumbOn()}>
            <HostView
              ref={(node) => {
                vThumb = vSize = node ?? 0;
                syncNodes();
              }}
              style={{
                position: "absolute", top: 0, right: theme().space.s, pointerEvents: "none",
                width: 3, height: thumbH(),
                backgroundColor: theme().color.textMuted, borderRadius: theme().shape.s,
              }}
            />
          </Show>
          <Show when={hThumbOn()}>
            <HostView
              ref={(node) => {
                hThumb = hSize = node ?? 0;
                syncNodes();
              }}
              style={{
                position: "absolute", left: 0, bottom: theme().space.s, pointerEvents: "none",
                width: hThumbW(), height: 3,
                backgroundColor: theme().color.textMuted, borderRadius: theme().shape.s,
              }}
            />
          </Show>
        </HostStack>
      </Show>
    </Show>
  );
}

export type VirtualGridProps<T> = Omit<VirtualListProps<T>, "axis" | "recycle" | "sticky" | "onPin"> & {
  columns: number;
  rowGap?: number;
  columnGap?: number;
};

/** A vertical collection that virtualizes rows of cells. A row is as tall as its tallest cell. */
export function VirtualGrid<T>(props: VirtualGridProps<T>): NodeHandle {
  const columns = () => Number.isFinite(props.columns) ? Math.max(1, Math.min(64, Math.floor(props.columns))) : 1;
  const unique = createMemo(() => {
    const keys = new Set<string>();
    return props.items.filter(item => {
      const key = String(props.itemKey(item));
      if (keys.has(key)) return false;
      keys.add(key);
      return true;
    });
  });
  const groups = createMemo(() => {
    const items = unique();
    const count = columns();
    return Array.from({ length: Math.ceil(items.length / count) }, (_, row) => {
      const start = row * count;
      return { start, items: items.slice(start, start + count) };
    });
  });
  return (
    <List<{ start: number; items: T[] }>
      {...props}
      children={undefined}
      items={groups()}
      itemKey={group => props.itemKey(group.items[0]!)}
      rowForItem={item => item < unique().length ? Math.floor(item / columns()) : -1}
      renderRow={(group, row) => (
        <HostView style={{
          display: "grid", gridTemplateColumns: `repeat(${columns()}, minmax(0, 1fr))`,
          columnGap: props.columnGap,
          paddingBottom: row() + 1 < groups().length ? props.rowGap : undefined,
        }}>
          <For each={group().items} keyed={props.itemKey}>
            {(item, index) => {
              const itemIndex = createMemo(() => group().start + index());
              return <HostView style={{ minWidth: 0 }}>{props.children?.(item(), itemIndex())}</HostView>;
            }}
          </For>
        </HostView>
      )}
    />
  );
}

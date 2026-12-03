import {
  directionFor, scene, SubtreeVisibleContext, useNodeRect,
  type NodeHandle, type UIChildren,
} from "@impasto/solid-renderer";
import {
  createMemo, createRenderEffect, createSignal, For, untrack,
  useContext, type Accessor,
} from "solid-js";
import type { ViewProps } from "./props.ts";
import { ScrollArea, bouncing } from "./ScrollArea.tsx";
import { createScrollController, type ScrollController } from "./ScrollController.ts";
import { StyledView } from "./View.tsx";
import { useTheme } from "./use-theme.ts";

type PageMotion = { animated?: boolean; stiffness?: number; damping?: number };

export type ViewPagerController = {
  readonly scroll: ScrollController;
  readonly page: Accessor<number>;
  setPage(index: number, options?: PageMotion): void;
};

type PageRequest = { index: number; options?: PageMotion };
const requests = new WeakMap<ViewPagerController, {
  request: Accessor<PageRequest>;
  setPage: (index: number) => void;
}>();

export function createViewPagerController(initialPage = 0): ViewPagerController {
  initialPage = Number.isFinite(initialPage) ? initialPage : 0;
  const [page, setPage] = createSignal(initialPage);
  const [request, setRequest] = createSignal<PageRequest>({ index: initialPage });
  const controller: ViewPagerController = {
    scroll: createScrollController(),
    page,
    setPage(index, options) {
      if (Number.isFinite(index)) setRequest({ index, options });
    },
  };
  requests.set(controller, { request, setPage });
  return controller;
}

export type ViewPagerProps = Omit<ViewProps, "children" | "onDragBy" | "onDragEnd"> & {
  count: number;
  page?: number;
  defaultPage?: number;
  orientation?: "horizontal" | "vertical";
  rtl?: boolean;
  offscreenLimit?: number;
  keepMounted?: boolean;
  scrollEnabled?: boolean;
  controller?: ViewPagerController;
  onPageSelected?: (index: number) => void;
  onPageScroll?: (event: Readonly<{ position: number; offset: number }>) => void;
  renderPage: (index: number, active: Accessor<boolean>) => UIChildren;
};

export function ViewPager(props: ViewPagerProps): NodeHandle {
  const controller = untrack(() => props.controller ?? createViewPagerController(props.defaultPage));
  const binding = requests.get(controller);
  if (!binding) throw new Error("ViewPager controller must come from createViewPagerController");
  const parentVisible = useContext(SubtreeVisibleContext);
  const scroll = controller.scroll;
  const rect = useNodeRect(() => scroll.node() || null);
  const [content, setContent] = createSignal<NodeHandle | null>(null);
  const contentRect = useNodeRect(content);
  const vertical = () => props.orientation === "vertical";
  const theme = useTheme();
  const reversed = () => !vertical() && (props.rtl ?? directionFor(theme().locale) === "rtl");
  const count = () => Number.isFinite(props.count) ? Math.max(0, Math.floor(props.count)) : 0;
  const extent = () => vertical() ? rect().contentH : rect().contentW;
  const contentExtent = () => vertical() ? contentRect().h : contentRect().w;
  const clamp = (index: number) => Math.max(0, Math.min(count() - 1, Math.round(index) || 0));
  const physicalPage = (index: number) => reversed() ? count() - 1 - index : index;
  const offscreen = () => {
    const limit = props.offscreenLimit ?? 1;
    return Number.isFinite(limit) ? Math.max(0, Math.floor(limit)) : 1;
  };
  const [target, setTarget] = createSignal(untrack(() => clamp(props.page ?? binding.request().index)));
  const [visited, setVisited] = createSignal<readonly number[]>([]);
  let commanded: number | undefined;
  let lastRequest: PageRequest | undefined;

  function position(index: number, motion?: PageMotion) {
    const physical = physicalPage(index);
    const delta = physical * extent();
    const x = vertical() ? 0 : delta;
    const y = vertical() ? delta : 0;
    const node = scroll.node();
    if (!node) return;
    scene.setPageAnchor(node, physical);
    if (motion?.animated) scroll.scrollTo(x, y, { stiffness: motion.stiffness ?? 220, damping: motion.damping ?? 30 });
    else scene.setScrollOffset(node, x, y);
  }

  createRenderEffect(
    () => ({
      request: binding.request(), size: extent(), contentSize: contentExtent(),
      axis: vertical(), reversed: reversed(), count: count(), page: props.page, enabled: props.scrollEnabled !== false,
    }),
    ({ request, size, contentSize, axis, reversed, count, page, enabled }, previous) => {
      if (!count || !size || Math.abs(contentSize - size * count) > 1) return;
      const requested = request !== lastRequest;
      const index = clamp(page ?? (requested ? request.index : controller.page()));
      lastRequest = request;
      setTarget(index);
      const motion = size === previous?.size && count === previous.count
        && axis === previous.axis && reversed === previous.reversed && requested
        ? request.options : undefined;
      const offset = scroll.offset();
      const aligned = Math.abs((axis ? offset.y : offset.x) - physicalPage(index) * size) < 0.5;
      const animated = enabled && !aligned && motion?.animated;
      commanded = animated ? index : undefined;
      position(index, animated ? motion : undefined);
      if (!animated) {
        const changed = index !== controller.page();
        binding.setPage(index);
        commanded = undefined;
        if (changed) props.onPageSelected?.(index);
      }
    },
  );

  createRenderEffect(
    () => scroll.phase(),
    (phase, previous) => {
      if (phase === "dragging") commanded = undefined;
      if (phase !== "idle" || !previous || previous === "idle" || extent() <= 0 || !count()) return;
      const offset = scroll.offset();
      const index = clamp(physicalPage((vertical() ? offset.y : offset.x) / extent()));
      const authoritative = clamp(props.page ?? commanded ?? index);
      setTarget(authoritative);
      const changed = authoritative !== controller.page();
      binding.setPage(authoritative);
      if (changed) props.onPageSelected?.(authoritative);
      if (index !== authoritative) position(authoritative);
      commanded = undefined;
    },
  );

  const pages = createMemo(() => {
    const limit = offscreen();
    const from = Math.max(0, target() - limit);
    const to = Math.min(count() - 1, target() + limit);
    const result = Array.from({ length: Math.max(0, to - from + 1) }, (_, offset) => from + offset);
    if (!props.keepMounted) return result;
    return [...new Set([...visited().filter((index) => index < count()), ...result])].sort((a, b) => a - b);
  });
  createRenderEffect(pages, (items) => {
    if (props.keepMounted && items.length !== untrack(visited).length) setVisited(items);
  });

  return (
    <ScrollArea
      {...props}
      controller={scroll}
      contentRef={setContent}
      axis={vertical() ? "vertical" : "horizontal"}
      physics={{
        ...bouncing,
        accept: props.scrollEnabled === false ? "never" : "overflow",
        snapX: vertical() ? undefined : { interval: extent() },
        snapY: vertical() ? { interval: extent() } : undefined,
      }}
      contentProps={{ style: {
        position: "relative",
        width: vertical() ? "100%" : extent() * count(),
        height: vertical() ? extent() * count() : "100%",
      } }}
      onOffset={props.onPageScroll === undefined ? undefined : (sample) => {
        if (extent() <= 0 || !count()) return;
        const progress = Math.max(0, Math.min(count() - 1, physicalPage((vertical() ? sample.y : sample.x) / extent())));
        const position = Math.floor(progress);
        props.onPageScroll?.({ position, offset: progress - position });
      }}
    >
      <For each={pages()}>
        {(index) => {
          const active = () => controller.page() === index;
          const [node, setNode] = createSignal<NodeHandle | null>(null);
          const visible = () => parentVisible() && Math.abs(target() - index) <= offscreen();
          createRenderEffect(() => [active(), node()] as const, ([selected, root]) => {
            if (selected || !root) return;
            for (let focused = scene.focused(); focused !== 0; focused = scene.parent(focused)) {
              if (focused === root) {
                scene.blur();
                return;
              }
            }
          });
          return (
            <SubtreeVisibleContext value={visible}>
              <StyledView ref={setNode} semanticsHidden={!active()}
                pointerEvents={active() ? "auto" : "none"} componentStyle={{
                position: "absolute",
                left: vertical() ? 0 : physicalPage(index) * extent(),
                top: vertical() ? index * extent() : 0,
                width: vertical() ? "100%" : extent(),
                height: vertical() ? extent() : "100%",
                display: visible() ? "flex" : "none",
              }}>
                {props.renderPage(index, active)}
              </StyledView>
            </SubtreeVisibleContext>
          );
        }}
      </For>
    </ScrollArea>
  );
}

import { computed, signal, effect, cleanup, type Accessor, Scroll, View, createScrollController, type Child, onLayout, type Node } from "impasto";
import { Pressable, Row } from "./ui.tsx";
import type { Row as Entry } from "@app/devtools-core";
import { type MenuAction, useWorkspace } from "../state/workspace";
import { useTokens } from "../theme/tokens";
import { Empty, Label, Tool } from "./ui";

const ROW = 26;
const OVERSCAN = 7;
const OVERSCAN_PER_FRAME = 2;

export function SliceTable<T extends { id: string }>(props: {
  query: (offset: number, limit: number) => { total: number; rows: readonly T[] };
  render: (row: Accessor<T>) => Child;
  empty?: string;
  locate?: number;
  follow?: boolean;
  reset?: string;
}) {
  const scroll = createScrollController();
  const offset = signal(0);
  const height = signal(260);
  const following = signal(true);
  const firstVisible = computed(() => Math.max(0, Math.floor(offset() / ROW)));
  const visibleRows = computed(() => Math.ceil(height() / ROW) + 1);
  const range = computed(() => Math.max(0, firstVisible() - OVERSCAN));
  const slice = computed(() => props.query(range(), visibleRows() + (firstVisible() - range()) + OVERSCAN));
  const mountedOverscan = signal(0);
  const mountedStart = computed(() => Math.max(0, firstVisible() - range() - mountedOverscan()));
  const mountedRows = computed(() => slice().rows.slice(
    mountedStart(), firstVisible() - range() + visibleRows() + mountedOverscan(),
  ));
  effect(() => {
    firstVisible();
    visibleRows();
    let count = 0;
    mountedOverscan.set(count);
    let frame = requestAnimationFrame(function expand() {
      count = Math.min(OVERSCAN, count + OVERSCAN_PER_FRAME);
      mountedOverscan.set(count);
      if (count < OVERSCAN) frame = requestAnimationFrame(expand);
    });
    cleanup(() => cancelAnimationFrame(frame));
  });
  const total = computed(() => slice().total);
  const bottom = () => Math.max(0, total() * ROW - height());
  let viewport: Node | null = null;
  let programmatic = -1;
  const jump = (y: number) => {
    programmatic = y;
    scroll.scrollTo(0, y);
  };
  cleanup(onLayout(() => {
    if (viewport) height.set(viewport.rect().height);
  }));
  effect(() => {
    const index = props.locate;
    if (index != null) jump(Math.max(0, index * ROW - height() / 2 + ROW));
  });
  effect(() => {
    if (props.follow && following()) {
      const y = bottom();
      queueMicrotask(() => jump(y));
    }
  });
  let reset: string | undefined;
  effect(() => {
    if (props.reset !== reset) {
      reset = props.reset;
      jump(0);
      offset.set(0);
    }
  });

  return <View style={{ flex: 1, minHeight: 0, minWidth: 0, position: "relative" }}>
    <Scroll
      style={{ flex: 1, minHeight: 0, minWidth: 0 }}
      ref={node => { viewport = node; }}
      scrollController={scroll}
      onScroll={(_x, y) => {
        offset.set(y);
        if (props.follow && following() && y < bottom() - ROW && Math.abs(y - programmatic) > 1) following.set(false);
      }}>
      <View style={{ position: "relative", width: "100%", minHeight: total() * ROW }}>
      <Each of={mountedRows()} key={row => row.id}>{(item, index) => <View style={{
        position: "absolute", top: (range() + mountedStart() + index()) * ROW, left: 0, right: 0, height: ROW,
      }}>{props.render(item)}</View>}</Each>
      </View>
    </Scroll>
    <If when={total() === 0}>
      <View style={{ position: "absolute", top: 0, left: 0, right: 0 }}><Empty title={props.empty ?? "No matching records"} /></View>
    </If>
    <If when={props.follow && !following() && total() > 0}>
      <View style={{ position: "absolute", bottom: 6, right: 10 }}>
        <Tool label="Jump to latest" active onClick={() => { following.set(true); jump(bottom()); }} />
      </View>
    </If>
  </View>;
}

export function TableRow(props: {
  row: Entry;
  selected?: boolean;
  onClick?: () => void;
  onExpand?: () => void;
  expanded?: boolean;
  onHover?: () => void;
  onLeave?: () => void;
  children?: Child;
  actions?: () => MenuAction[];
}) {
  const c = useTokens();
  const ws = useWorkspace();
  return <Pressable state={{ selected: !!props.selected, expanded: !!props.expanded }}
    accessibilityLabel={props.row.name} role={props.onClick ? "button" : undefined}
    onSecondaryClick={props.actions ? () => ws.showMenu(props.actions?.() ?? []) : undefined}
    onClick={props.onClick} onHover={props.onHover} onLeave={props.onLeave}
    style={{ height: ROW, minWidth: 0, width: "100%", flexDirection: "row", alignItems: "center", gap: 8,
      paddingLeft: 10 + Math.min(props.row.depth, 16) * 12, paddingRight: 12,
      opacity: 1, backgroundColor: "transparent",
      cursor: props.onClick ? "pointer" : "default" }}
    selectedStyle={{ backgroundColor: c().selected }} hoverStyle={{ backgroundColor: c().hover }}>
    <If when={props.row.expandable && props.onExpand}>
      <Pressable onClick={event => { event.stopPropagation(); props.onExpand?.(); }} role="button" accessibilityLabel={props.expanded ? "Collapse" : "Expand"}
        style={{ width: 16, height: 22, alignItems: "center", justifyContent: "center", flexShrink: 0 }}>
        <Label mono tone={c().accent}>{props.expanded ? "▾" : "▸"}</Label>
      </Pressable>
    </If>
    <Row style={{ flex: 1, minWidth: 0, gap: 10, alignItems: "center" }}>
      <View style={{ minWidth: 0, flex: 1 }}><Label>{props.row.name}</Label></View>
      <If when={props.row.kind}><Label mono subtle size={11}>{props.row.kind}</Label></If>
      <If when={props.row.detail}><View style={{ minWidth: 0, flex: 1 }}><Label subtle size={11}>{props.row.detail}</Label></View></If>
    </Row>
    {props.children}
  </Pressable>;
}

export function useAsyncSlice<T>(load: (offset: number, limit: number) => Promise<T>, empty: T, report: (error: unknown) => void):
  { request: (offset: number, limit: number) => T; result: Accessor<T> } {
  const bounds = signal<[number, number]>([0, 30]);
  const result = signal(empty);
  effect(() => {
    const [offset, limit] = bounds();
    let active = true;
    void load(offset, limit).then(value => { if (active) result.set(value); },
      error => { if (active) report(error); });
    cleanup(() => { active = false; });
  });
  return { result, request: (offset, limit) => {
    const [a, b] = bounds();
    if (offset !== a || limit !== b) queueMicrotask(() => bounds.set([offset, limit]));
    return result();
  } };
}

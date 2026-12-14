import {
  cleanup,
  colorScheme,
  computed,
  createScrollController,
  effect,
  signal,
  untracked,
  List,
  View,
  type Accessor,
  type Child,
  type ListPool,
  type ListRangeInfo,
  type ScrollController,
} from "impasto";
import { Empty, Tool } from "../../components/ui";
import { canvasPalette } from "../../theme/tokens";

const DEFAULT_ROW_HEIGHT = 28;
const DEFAULT_OVERSCAN = 6;

export function sameRecord<T>(a: T, b: T): boolean {
  if (Object.is(a, b)) return true;
  if (!a || !b || typeof a !== "object" || typeof b !== "object") return false;
  const objA = a as Record<string, unknown>;
  const objB = b as Record<string, unknown>;
  const keysA = Object.keys(objA);
  if (keysA.length !== Object.keys(objB).length) return false;
  for (let i = 0; i < keysA.length; i++) {
    const key = keysA[i]!;
    const va = objA[key];
    const vb = objB[key];
    if (Object.is(va, vb)) continue;
    if (Array.isArray(va) && Array.isArray(vb) && va.length === vb.length) {
      let same = true;
      for (let j = 0; j < va.length; j++) {
        if (!Object.is(va[j], vb[j])) {
          same = false;
          break;
        }
      }
      if (same) continue;
    }
    return false;
  }
  return true;
}

export function VirtualList<T extends { id: string }, K extends string | number = string>(props: {
  query: (offset: number, limit: number) => { total: number; rows: readonly (T | undefined)[] };
  render: (row: Accessor<T>, index: Accessor<number>, type: K) => Child;
  itemType?: (row: NoInfer<T> | undefined, index: number) => K;
  pool?: ListPool;
  controller?: ScrollController;
  estimatedItemHeight?: number;
  overscan?: number;
  separator?: boolean;
  empty?: string;
  emptyHint?: string;
  emptyAction?: Child;
  locate?: number;
  follow?: boolean;
  reset?: string;
  onRangeChange?: (info: ListRangeInfo) => void;
  onPrefetch?: (info: ListRangeInfo) => void;
  onKey?: (key: string) => boolean | void;
  focusable?: boolean;
}) {
  const ownScroll = createScrollController();
  const scroll = () => props.controller ?? ownScroll;
  const following = signal(true);
  const rowHeight = () => props.estimatedItemHeight ?? DEFAULT_ROW_HEIGHT;
  let stopWatching: (() => void) | undefined;
  cleanup(() => stopWatching?.());

  function queryRange(offset: number, limit: number) {
    const page = props.query(offset, limit);
    const needed = Math.min(limit, Math.max(0, page.total - offset));
    if (page.rows.length >= needed) return page;
    const rows = [...page.rows];
    while (rows.length < needed) {
      const next = props.query(offset + rows.length, needed - rows.length);
      if (!next.rows.length) break;
      rows.push(...next.rows);
    }
    return { total: page.total, rows };
  }

  let initializedReset = false;
  effect(() => {
    props.reset;
    following.set(true);
    if (!initializedReset) {
      initializedReset = true;
      return;
    }
    if (!props.follow) scroll().scrollTo(0, 0);
  });

  effect(() => {
    const index = props.locate;
    if (index != null && index >= 0) {
      scroll().scrollToIndex(index, { align: "center", animated: false });
    }
  });

  const separatorColor = computed(() => {
    const pal = canvasPalette(colorScheme());
    return `${pal.border}99`;
  });

  return (
    <View
      class="flex-1 min-h-0 min-w-0 relative"
      focusable={props.focusable}
      onKey={props.onKey}
    >
      <List
        class="flex-1 min-h-0 min-w-0"
        controller={scroll()}
        physics="clamping"
        queryRange={queryRange}
        itemType={props.itemType}
        pool={props.pool}
        maxPoolSizePerType={24}
        estimatedItemHeight={rowHeight()}
        overscan={props.overscan ?? DEFAULT_OVERSCAN}
        followEnd={!!props.follow && following()}
        separator={props.separator === false ? undefined : { color: separatorColor(), thickness: 1 }}
        onRangeChange={props.onRangeChange}
        onPrefetch={props.onPrefetch}
        onLayout={() => {
          const activeScroll = scroll();
          if (!stopWatching && props.follow != null && activeScroll.node()) {
            stopWatching = activeScroll.onThreshold({ fromEnd: true, value: 0.5 }, following.set);
          }
        }}
        empty={<Empty title={props.empty ?? "No matching records"} hint={props.emptyHint} action={props.emptyAction} />}
        renderItem={(item, index, type) => {
          const row = computed(() => item(), { equals: sameRecord });
          return (
            <If when={row()} else={<View style={{ height: rowHeight() }} />}>
              {value => props.render(value, index, type)}
            </If>
          );
        }}
      />
      <If when={props.follow && !following()}>
        <View class="absolute bottom-2.5 right-3 shadow-lg">
          <Tool
            label="Jump to latest"
            icon="chevronDown"
            variant="outline"
            active
            onClick={() => following.set(true)}
          />
        </View>
      </If>
    </View>
  );
}

/**
 * Prefetch-driven async page cache backed by Impasto `<List onPrefetch / onRangeChange>`.
 * Avoids mutating signals inside `queryRange` and preserves cached pages during scrolls.
 */
export function usePrefetchedSlice<T>(
  load: (offset: number, limit: number) => Promise<{ total: number; rows: readonly T[] }>,
  report: (error: unknown) => void,
  invalidate: () => unknown,
  pageSize = 64,
) {
  const version = signal(0);
  const total = signal(0);
  const pages = new Map<number, readonly T[]>();
  const inflight = new Set<number>();
  let epoch = 0;

  function fetchPage(pageIndex: number) {
    if (pageIndex < 0 || pages.has(pageIndex) || inflight.has(pageIndex)) return;
    const currentEpoch = epoch;
    inflight.add(pageIndex);
    const offset = pageIndex * pageSize;
    void load(offset, pageSize).then(
      result => {
        inflight.delete(pageIndex);
        if (currentEpoch !== epoch) return;
        total.set(result.total);
        pages.set(pageIndex, result.rows);
        if (pages.size > 16) {
          const oldest = pages.keys().next().value;
          if (oldest !== undefined) pages.delete(oldest);
        }
        version.update(v => v + 1);
      },
      error => {
        inflight.delete(pageIndex);
        if (currentEpoch === epoch) report(error);
      },
    );
  }

  effect(() => {
    invalidate();
    epoch++;
    pages.clear();
    inflight.clear();
    untracked(() => fetchPage(0));
  });

  function prefetchRange(info: ListRangeInfo) {
    const startPage = Math.max(0, Math.floor(info.prefetch.start / pageSize));
    const endPage = Math.max(startPage, Math.floor(info.prefetch.end / pageSize));
    for (let p = startPage; p <= endPage; p++) {
      fetchPage(p);
    }
  }

  function request(offset: number, limit: number) {
    version();
    const count = total();
    const length = Math.max(0, Math.min(limit, count - offset));
    const rows: (T | undefined)[] = new Array(length);
    for (let i = 0; i < length; i++) {
      const idx = offset + i;
      const p = Math.floor(idx / pageSize);
      const local = idx - p * pageSize;
      rows[i] = pages.get(p)?.[local];
    }
    if (limit > 0) {
      const startPage = Math.floor(offset / pageSize);
      const endPage = Math.floor((offset + Math.max(0, length - 1)) / pageSize);
      for (let p = startPage; p <= endPage; p++) {
        if (!pages.has(p) && !inflight.has(p)) {
          queueMicrotask(() => fetchPage(p));
        }
      }
    }
    return { total: count, rows };
  }

  return { request, prefetchRange };
}

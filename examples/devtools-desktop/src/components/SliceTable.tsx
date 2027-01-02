import { computed, isPending, signal, type Accessor, type Child, type ListPool, type ListRangeInfo, type ScrollController } from "impasto";
import type { Row as Entry } from "@app/devtools-core";
import type { MenuAction } from "../state/workspace";
import type { Tone } from "../theme/tokens";
import { VirtualList, usePrefetchedSlice } from "../shared/data/VirtualList";
import { TreeRow } from "../shared/data/TreeRow";

export { usePrefetchedSlice };

export function SliceTable<T extends { id: string }, K extends string | number = string>(props: {
  query: (offset: number, limit: number) => { total: number; rows: readonly (T | undefined)[] };
  render: (row: Accessor<T>, index: Accessor<number>, type: K) => Child;
  itemType?: (row: NoInfer<T> | undefined, index: number) => K;
  pool?: ListPool;
  controller?: ScrollController;
  estimatedItemHeight?: number;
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
  return <VirtualList {...props} />;
}

export function TableRow(props: {
  row: Entry;
  multiline?: boolean;
  selected?: boolean;
  onClick?: () => void;
  onExpand?: () => void;
  expanded?: boolean;
  onPointerEnter?: () => void;
  onPointerLeave?: () => void;
  kindTone?: Tone;
  showGuides?: boolean;
  children?: Child;
  actions?: () => MenuAction[];
}) {
  return <TreeRow {...props} />;
}

export function useAsyncSlice<T>(
  load: (offset: number, limit: number) => Promise<{ total: number; rows: readonly T[] }>,
  report: (error: unknown) => void,
) {
  const bounds = signal<[number, number]>([0, 30]);
  const initialPage: { offset: number; total: number; rows: readonly T[] } = { offset: 0, total: 0, rows: [] };
  const result = computed<{ offset: number; total: number; rows: readonly T[] }>(async () => {
    const [offset, limit] = bounds();
    try {
      const value = await load(offset, limit);
      return { offset, ...value };
    } catch (error) {
      report(error);
      return initialPage;
    }
  }, { initialValue: initialPage });
  return {
    pending: () => isPending(() => result()),
    request: (offset: number, limit: number) => {
      const [a, b] = bounds();
      if (limit && (offset !== a || limit !== b)) queueMicrotask(() => bounds.set([offset, limit]));
      const page = result();
      const length = Math.max(0, Math.min(limit, page.total - offset));
      return {
        total: page.total,
        rows: Array.from({ length }, (_, i) => page.rows[offset + i - page.offset]),
      };
    },
  };
}

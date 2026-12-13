import {
  colorScheme,
  computed,
  createScrollController,
  effect,
  selector,
  signal,
  Scroll,
  View,
  type Accessor,
  type Child,
  type Node,
} from "impasto";
import { Label, Tool } from "../../components/ui";
import { canvasPalette } from "../../theme/tokens";
import { VirtualList } from "./VirtualList";

export type DataColumn = {
  id: string;
  label: string;
  width: number;
  minWidth?: number;
  maxWidth?: number;
  flex?: boolean;
  sortKey?: string;
};

/**
 * Framework-native DataGrid:
 * - Resize handles with `hitSlop` and `dragClaim="horizontal"`
 * - Synchronized horizontal scrolling when total width exceeds viewport
 * - Built-in ↑/↓/Home/End keyboard row navigation with `scrollToIndex`
 * - Engine-level `Command::Rect` row separators and clamping desktop physics
 */
export function DataGrid<T extends { id: string }>(props: {
  columns: readonly DataColumn[];
  widths: Accessor<readonly number[]>;
  onResize: (index: number, delta: number, measured: number) => void;
  sort?: string;
  onSort?: (field: string) => void;
  query: (offset: number, limit: number) => { total: number; rows: readonly (T | undefined)[] };
  selectedId?: string;
  onSelectRow?: (row: T) => void;
  onContextRow?: (row: T) => void;
  renderRow: (row: Accessor<T>, widths: Accessor<readonly number[]>) => Child;
  rowHeight?: number;
  reset?: string;
  empty?: string;
  emptyHint?: string;
  emptyAction?: Child;
  itemType?: (row: T | undefined, index: number) => string;
}) {
  const scroll = createScrollController();
  const containerWidth = signal(0);
  const locate = signal<number | undefined>(undefined);
  const activeIndex = signal(-1);
  const isRowSelected = selector(() => props.selectedId);
  const activeSortField = computed(() => (props.sort ?? "").split(":")[0] ?? "");
  const isSortActive = selector(activeSortField);

  effect(() => {
    props.reset;
    activeIndex.set(-1);
    locate.set(undefined);
  });

  const minTableWidth = computed(() => {
    const w = props.widths();
    let total = 24;
    for (let i = 0; i < props.columns.length; i++) {
      const col = props.columns[i]!;
      const colW = w[i] || (col.flex ? (col.minWidth ?? 180) : col.width);
      total += colW + 4;
    }
    return total;
  });

  const tableWidth = computed(() => Math.max(containerWidth(), minTableWidth()));

  function colStyle(index: number) {
    const col = props.columns[index]!;
    const w = props.widths()[index] ?? col.width;
    return {
      width: w || undefined,
      flex: col.flex && !w ? 1 : undefined,
      minWidth: col.flex ? (col.minWidth ?? 160) : (col.minWidth ?? 38),
      overflow: "hidden" as const,
    };
  }

  function stepSelection(delta: number) {
    const meta = props.query(0, 0);
    if (meta.total <= 0) return;
    let current = activeIndex();
    if (current < 0 && props.selectedId) {
      const range = scroll.visibleRange();
      const probeStart = range ? Math.max(0, range.start) : 0;
      const probe = props.query(probeStart, 64);
      const local = probe.rows.findIndex(r => r?.id === props.selectedId);
      if (local >= 0) current = probeStart + local;
    }
    const next = current < 0
      ? (delta > 0 ? 0 : meta.total - 1)
      : Math.max(0, Math.min(meta.total - 1, current + delta));
    const page = props.query(next, 1);
    const row = page.rows[0];
    if (row) {
      activeIndex.set(next);
      locate.set(next);
      props.onSelectRow?.(row);
    }
  }

  function handleKey(key: string): boolean | void {
    if (key === "Down") { stepSelection(1); return true; }
    if (key === "Up") { stepSelection(-1); return true; }
    if (key === "Home") {
      const row = props.query(0, 1).rows[0];
      if (row) { activeIndex.set(0); locate.set(0); props.onSelectRow?.(row); }
      return true;
    }
    if (key === "End") {
      const total = props.query(0, 0).total;
      if (total > 0) {
        const row = props.query(total - 1, 1).rows[0];
        if (row) { activeIndex.set(total - 1); locate.set(total - 1); props.onSelectRow?.(row); }
      }
      return true;
    }
  }

  return (
    <View
      class="flex-1 min-h-0 min-w-0 flex-col"
      onLayout={rect => {
        if (rect.width > 0 && rect.width !== containerWidth()) containerWidth.set(rect.width);
      }}
    >
      <Scroll axis="horizontal" physics="clamping" class="flex-1 min-h-0 min-w-0">
        <View
          class="flex-col flex-1 min-h-0"
          style={{ width: tableWidth() || undefined, minWidth: "100%" }}
        >
          <View class="flex-row bg-muted/75 border-b border-border h-[32px] px-2.5 items-center gap-1 shrink-0">
            <Each of={props.columns}>{(col, index) => {
              let header: Node | null = null;
              return (
                <View ref={node => { header = node; }} class="flex-row items-center justify-between" style={colStyle(index())}>
                  <If when={col().sortKey && props.onSort} else={<Label subtle size={10} weight={600} uppercase>{col().label}</Label>}>
                    {() => {
                      const field = () => col().sortKey!;
                      const active = () => isSortActive(field());
                      const asc = () => (props.sort ?? "").endsWith(":asc");
                      return (
                        <View class="flex-1 min-w-0 overflow-hidden flex-row items-center">
                          <Tool
                            size="sm"
                            style={{ flexShrink: 1, minWidth: 0, maxWidth: "100%", justifyContent: "flex-start" }}
                            label={`${col().label}${active() ? (asc() ? " ↑" : " ↓") : ""}`}
                            active={active()}
                            onClick={() => props.onSort?.(field())}
                          />
                        </View>
                      );
                    }}
                  </If>
                  <View
                    group="col"
                    accessibilityLabel={`Resize ${col().label}`}
                    hitSlop={{ left: 4, right: 4 }}
                    class="h-6 w-[7px] shrink-0 items-center justify-center cursor-col-resize"
                    dragClaim="horizontal"
                    onDragBy={dx => props.onResize(index(), dx, header === null ? 160 : header.rect().width)}
                  >
                    <View class="w-px h-3.5 bg-border/80 group-hover/col:bg-primary transition-colors duration-150" />
                  </View>
                </View>
              );
            }}</Each>
          </View>
          <VirtualList
            controller={scroll}
            focusable
            onKey={handleKey}
            reset={props.reset}
            locate={locate()}
            estimatedItemHeight={props.rowHeight ?? 28}
            empty={props.empty}
            emptyHint={props.emptyHint}
            emptyAction={props.emptyAction}
            query={props.query}
            itemType={props.itemType}
            render={(row, index) => (
              <View
                role="button"
                focusable
                state={{ selected: isRowSelected(row().id) }}
                accessibilityLabel={row().id}
                onClick={() => {
                  activeIndex.set(index());
                  props.onSelectRow?.(row());
                }}
                onSecondaryClick={props.onContextRow ? () => props.onContextRow?.(row()) : undefined}
                class="h-[28px] px-2.5 flex-row items-center gap-1 bg-background hover:bg-accent/55 selected:bg-accent/90 cursor-pointer focus-visible:ring-1 focus-visible:ring-ring"
              >
                {props.renderRow(row, props.widths)}
              </View>
            )}
          />
        </View>
      </Scroll>
    </View>
  );
}

/**
 * Lightweight inline network waterfall rendered with engine View/Rect commands
 * instead of spawning an independent Canvas recorder per virtualized row.
 */
export function InlineWaterfallBar(props: { segments: readonly number[]; width: number }) {
  const palette = computed(() => canvasPalette(colorScheme()).buckets);
  const bars = computed(() => {
    const segs = props.segments;
    const width = Math.max(20, props.width);
    const pal = palette();
    const result: { left: number; width: number; color: string }[] = [];
    for (let i = 0; i + 2 < segs.length; i += 3) {
      const left = Math.max(0, Math.min(width - 2, segs[i]! * width));
      const w = Math.max(2, Math.min(width - left, segs[i + 1]! * width));
      const color = pal[Math.round(segs[i + 2]!)] ?? pal[16] ?? "#64748B";
      result.push({ left, width: w, color });
    }
    return result;
  });
  return (
    <View
      class="shrink-0 relative bg-secondary/85 rounded-sm overflow-hidden"
      style={{ width: Math.max(20, props.width), height: 10 }}
    >
      <Each of={bars()}>
        {bar => (
          <View
            pointerEvents="none"
            class="absolute top-[2px] bottom-[2px] rounded-[2px]"
            style={{
              left: bar().left,
              width: bar().width,
              backgroundColor: bar().color,
            }}
          />
        )}
      </Each>
    </View>
  );
}

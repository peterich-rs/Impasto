import { computed, signal, effect, cleanup, type Accessor, Scroll, View, createScrollController, type Child } from "impasto";
import type { Row as Entry } from "@app/devtools-core";
import { type MenuAction, useWorkspace } from "../state/workspace";
import type { Tone } from "../theme/tokens";
import { Icon } from "./Icons";
import { Badge, Empty, Label, Tool } from "./ui";

const ROW = 28;
const OVERSCAN = 5;

function sameRecord<T>(a: T, b: T): boolean {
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

export function SliceTable<T extends { id: string }>(props: {
  query: (offset: number, limit: number) => { total: number; rows: readonly T[] };
  render: (row: Accessor<T>) => Child;
  empty?: string;
  emptyHint?: string;
  emptyAction?: Child;
  locate?: number;
  follow?: boolean;
  reset?: string;
}) {
  const scroll = createScrollController();
  const firstVisible = signal(0);
  const height = signal(260);
  const following = signal(true);
  const visibleRows = computed(() => Math.ceil(height() / ROW) + 1);
  const range = computed(() => Math.max(0, firstVisible() - OVERSCAN));
  const slice = computed(() =>
    props.query(range(), visibleRows() + (firstVisible() - range()) + OVERSCAN),
  );
  const total = computed(() => slice().total);
  const poolSize = computed(() => Math.max(1, visibleRows() + OVERSCAN * 2));
  const slots = computed(() => Array.from({ length: poolSize() }, (_, index) => index));
  const bottom = () => Math.max(0, total() * ROW - height());
  let programmatic = -1;
  const jump = (y: number) => {
    const nextFirst = Math.max(0, Math.floor(y / ROW));
    if (Math.abs(y - programmatic) <= 0.5 && firstVisible() === nextFirst) return;
    programmatic = y;
    scroll.scrollTo(0, y);
    if (nextFirst !== firstVisible()) firstVisible.set(nextFirst);
  };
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
      programmatic = -1;
      jump(0);
    }
  });

  return (
    <View class="flex-1 min-h-0 min-w-0 relative">
      <Scroll
        class="flex-1 min-h-0 min-w-0"
        scrollController={scroll}
        onLayout={rect => {
          if (rect.height > 0 && rect.height !== height()) height.set(rect.height);
        }}
        onScroll={(_x, y) => {
          const next = Math.max(0, Math.floor(y / ROW));
          if (next !== firstVisible()) firstVisible.set(next);
          if (props.follow && following() && y < bottom() - ROW && Math.abs(y - programmatic) > 1) {
            following.set(false);
          }
        }}
      >
        <View class="relative w-full" style={{ minHeight: total() * ROW }}>
          <Each of={slots()} key={slot => slot}>
            {slot => {
              const mapped = computed(() => {
                const r = range();
                const pool = poolSize();
                const data = slice();
                const offset = (slot() - (r % pool) + pool) % pool;
                const absIndex = r + offset;
                return {
                  absIndex,
                  row: offset < data.rows.length ? data.rows[offset] : undefined,
                };
              });
              const hasRow = computed(() => mapped().row !== undefined);
              const top = computed(() => mapped().absIndex * ROW);
              let lastRow: T | undefined;
              const row = computed<T>(
                () => {
                  const next = mapped().row;
                  if (next !== undefined) lastRow = next;
                  return lastRow as T;
                },
                { equals: sameRecord },
              );
              return (
                <If when={hasRow()}>
                  <View
                    class="absolute left-0 right-0"
                    style={{ top: top(), height: ROW }}
                  >
                    {props.render(row)}
                  </View>
                </If>
              );
            }}
          </Each>
        </View>
      </Scroll>
      <If when={total() === 0}>
        <View class="absolute top-0 left-0 right-0">
          <Empty title={props.empty ?? "No matching records"} hint={props.emptyHint} action={props.emptyAction} />
        </View>
      </If>
      <If when={props.follow && !following() && total() > 0}>
        <View class="absolute bottom-2 right-3 shadow-lg">
          <Tool label="Jump to latest" variant="outline" active onClick={() => { following.set(true); jump(bottom()); }} />
        </View>
      </If>
    </View>
  );
}

export function TableRow(props: {
  row: Entry;
  selected?: boolean;
  onClick?: () => void;
  onExpand?: () => void;
  expanded?: boolean;
  onHover?: () => void;
  onLeave?: () => void;
  kindTone?: Tone;
  children?: Child;
  actions?: () => MenuAction[];
}) {
  const ws = useWorkspace();
  return (
    <View
      focusable
      state={{ selected: !!props.selected, expanded: !!props.expanded }}
      accessibilityLabel={props.row.name}
      role={props.onClick ? "button" : undefined}
      onSecondaryClick={props.actions ? () => ws.showMenu(props.actions?.() ?? []) : undefined}
      onClick={props.onClick}
      onHover={props.onHover}
      onLeave={props.onLeave}
      class="w-full min-w-0 flex-row items-center gap-2 pr-3 bg-transparent border-b border-border/30 hover:bg-accent/65 selected:bg-accent/90 focus-visible:ring-1 focus-visible:ring-ring"
      classList={{ "cursor-pointer": !!props.onClick }}
      style={{ height: ROW, paddingLeft: 10 + Math.min(props.row.depth, 16) * 12 }}
    >
      <If when={props.row.expandable && props.onExpand}>
        <View
          focusable
          onClick={event => {
            event.stopPropagation();
            props.onExpand?.();
          }}
          role="button"
          accessibilityLabel={props.expanded ? "Collapse" : "Expand"}
          class="w-4 h-[22px] items-center justify-center shrink-0 rounded hover:bg-accent/70 cursor-pointer"
        >
          <Icon name={props.expanded ? "chevronDown" : "chevron"} size={11} tone={props.expanded ? "accent" : "muted"} />
        </View>
      </If>
      <View class="flex-1 min-w-0 flex-row gap-2.5 items-center">
        <View class="min-w-0 flex-1"><Label>{props.row.name}</Label></View>
        <If when={props.row.kind}>
          <If when={props.kindTone} else={<Label mono subtle size={11}>{props.row.kind}</Label>}>
            {tone => <Badge label={props.row.kind} tone={tone()} mono />}
          </If>
        </If>
        <If when={props.row.detail}><View class="min-w-0 flex-1"><Label subtle size={11}>{props.row.detail}</Label></View></If>
      </View>
      {props.children}
    </View>
  );
}

export function useAsyncSlice<T>(
  load: (offset: number, limit: number) => Promise<T>,
  empty: T,
  report: (error: unknown) => void,
): { request: (offset: number, limit: number) => T; result: Accessor<T> } {
  const bounds = signal<[number, number]>([0, 30]);
  const result = signal(empty);
  effect(() => {
    const [offset, limit] = bounds();
    let active = true;
    void load(offset, limit).then(
      value => {
        if (active) result.set(value);
      },
      error => {
        if (active) report(error);
      },
    );
    cleanup(() => {
      active = false;
    });
  });
  return {
    result,
    request: (offset, limit) => {
      const [a, b] = bounds();
      if (offset !== a || limit !== b) queueMicrotask(() => bounds.set([offset, limit]));
      return result();
    },
  };
}

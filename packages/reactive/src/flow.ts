// Control flow stays in JS. It calls the native memos and effects; it does not
// schedule anything itself. Solid 2.0.0 is the reference for these components.

import { children, createMemo, createRoot, createSignal, getOwner, onCleanup, runWithOwner, untrack } from "./native.ts";
import type { JSX } from "./types.ts";

type Child = JSX.Element | boolean | string | null | undefined | readonly Child[];

type MaybeAccessor<T> = T | (() => T);

function read<T>(value: MaybeAccessor<T>): T {
  return typeof value === "function" ? (value as () => T)() : value;
}

export function Show<T>(props: { when: T | undefined | null | false; keyed: true; fallback?: Child; children: Child | ((item: T) => Child) }): JSX.Element;
export function Show<T>(props: { when: T | undefined | null | false; keyed?: false; fallback?: Child; children: Child | ((item: () => T) => Child) }): JSX.Element;
export function Show<T>(props: {
  when: T | undefined | null | false;
  keyed?: boolean;
  fallback?: Child;
  children: Child | ((item: T) => Child) | ((item: () => T) => Child);
}): JSX.Element {
  const keyed = props.keyed;
  const condition = createMemo(() => props.when);
  const truthy = keyed ? condition : createMemo(() => Boolean(condition()));
  let shown = false;
  return createMemo(() => {
    const on = truthy();
    const value = on;
    shown = Boolean(on);
    if (!on) {
      return props.fallback;
    }
    const child = props.children;
    const fn = typeof child === "function" && child.length > 0;
    if (!fn) {
      return child as JSX.Element;
    }
    if (keyed) {
      return untrack(() => (child as (item: T) => JSX.Element)(value as T));
    }
    return untrack(() =>
      (child as (item: () => T) => JSX.Element)(() => {
        if (!shown) {
          throw new Error("Stale read from <Show>.");
        }
        return condition() as T;
      }),
    );
  }) as unknown as JSX.Element;
}

export function Match<T>(props: {
  when: T | undefined | null | false;
  keyed?: boolean;
  children: Child | ((item: T) => Child) | ((item: () => T) => Child);
}): JSX.Element {
  return props as unknown as JSX.Element;
}

export function Switch(props: {
  fallback?: Child;
  children: JSX.Element;
}): JSX.Element {
  const list = children(() => props.children);
  const owner = getOwner();
  type MatchProps = { when: unknown; keyed?: boolean; children: unknown };
  type MatchEntry = {
    match: MatchProps;
    value: () => unknown;
    active: () => unknown;
    dispose: () => void;
  };
  let entries = new Map<MatchProps, MatchEntry>();
  onCleanup(() => { for (const entry of entries.values()) entry.dispose(); });
  const matches = createMemo(() => {
    const next = new Map<MatchProps, MatchEntry>();
    const result = list.toArray().filter(Boolean).map(item => {
      const match = item as MatchProps;
      const entry = next.get(match) ?? entries.get(match) ?? runWithOwner(owner, () => createRoot(dispose => {
        const value = createMemo(() => match.when);
        const active = () => match.keyed ? value() : Boolean(value());
        return { match, value, active, dispose };
      }));
      next.set(match, entry);
      return entry;
    });
    for (const [match, entry] of entries) if (!next.has(match)) entry.dispose();
    entries = next;
    return result;
  });
  type Selection = { entry: ReturnType<typeof matches>[number]; value: unknown };
  const select = createMemo<Selection | undefined>(prev => {
    for (const entry of matches()) {
      const value = entry.active();
      if (!value) continue;
      if (prev && prev.entry.match === entry.match && Object.is(prev.value, value)) {
        prev.entry = entry;
        return prev;
      }
      return { entry, value };
    }
    return undefined;
  });
  return createMemo(() => {
    const chosen = select();
    if (!chosen) return props.fallback;
    const { entry, value } = chosen;
    const child = entry.match.children;
    if (typeof child !== "function" || child.length === 0) return child;
    if (entry.match.keyed) return untrack(() => child(value));
    return untrack(() => child(() => {
      if (untrack(select) !== chosen) throw new Error("Stale read from <Match>.");
      return chosen.entry.value();
    }));
  }) as unknown as JSX.Element;
}

export function For<T>(props: { each: MaybeAccessor<readonly T[] | undefined | null>; keyed?: true; fallback?: Child; children: (item: T, index: () => number) => Child }): JSX.Element;
export function For<T>(props: { each: MaybeAccessor<readonly T[] | undefined | null>; keyed: false; fallback?: Child; children: (item: () => T, index: number) => Child }): JSX.Element;
export function For<T>(props: { each: MaybeAccessor<readonly T[] | undefined | null>; keyed: (item: T) => unknown; fallback?: Child; children: (item: () => T, index: () => number) => Child }): JSX.Element;
export function For<T>(props: ForProps<T>): JSX.Element {
  return createMemo(mapFor(props)) as unknown as JSX.Element;
}

type ForProps<T> = {
  each: MaybeAccessor<readonly T[] | undefined | null>;
  keyed?: boolean | ((item: T) => unknown);
  fallback?: Child;
  children: Function;
};

export function mapFor<T>(props: ForProps<T>): () => Child {
  const owner = getOwner();
  type Row = {
    key: unknown;
    item: T;
    position: number;
    value: Child;
    setItem?: (value: { value: T }) => void;
    setIndex?: (index: number) => void;
    dispose: () => void;
    seen: boolean;
  };
  const negativeZero = Symbol();
  const mapKey = (key: unknown) => Object.is(key, -0) ? negativeZero : key;
  let rows: Row[] = [];
  onCleanup(() => { for (const row of rows) row.dispose(); rows = []; });
  return () => {
    const values = read(props.each) ?? [];
    if (values.length === 0) {
      for (const row of rows) row.dispose();
      rows = [];
      return props.fallback;
    }
    const keyed = props.keyed;
    const makeRow = (item: T, index: number, key: unknown): Row =>
      runWithOwner(owner, () => createRoot(dispose => {
        const row: Row = { key, item, position: index, value: undefined, dispose, seen: true };
        let readItem: T | (() => T) = item;
        if (keyed === false || typeof keyed === "function") {
          const [state, setItem] = createSignal({ value: item });
          row.setItem = setItem;
          readItem = () => state().value;
        }
        let indexArg: number | (() => number) = index;
        if (keyed !== false) {
          // Allocate the index signal eagerly so Canvas paint callbacks never
          // trigger DrawSideEffect by creating a signal during draw.
          const [readIndex, setIndex] = createSignal(index);
          row.setIndex = setIndex;
          indexArg = readIndex;
        }
        try {
          row.value = untrack(() => props.children(readItem, indexArg));
        } catch (error) {
          dispose();
          throw error;
        }
        return row;
      }));
    const keyFor = (item: T, index: number) => keyed === false ? index : typeof keyed === "function" ? keyed(item) : item;
    const disposeCreated = (created: Row[]) => {
      for (let i = created.length - 1; i >= 0; i--) created[i]!.dispose();
    };
    if (rows.length === 0) {
      const next: Row[] = [];
      try {
        for (let index = 0; index < values.length; index++) {
          const item = values[index]!;
          next.push(makeRow(item, index, keyFor(item, index)));
        }
      } catch (error) {
        disposeCreated(next);
        throw error;
      }
      rows = next;
      return rows.map(row => row.value);
    }
    const remaining = new Map<unknown, Row | { rows: Row[]; next: number }>();
    for (const row of rows) {
      row.seen = false;
      const key = mapKey(row.key);
      const bucket = remaining.get(key);
      if (!bucket) remaining.set(key, row);
      else if ("rows" in bucket) bucket.rows.push(row);
      else remaining.set(key, { rows: [bucket, row], next: 0 });
    }
    const next: Row[] = [];
    const created: Row[] = [];
    const updates: { row: Row; item: T; index: number }[] = [];
    try {
      for (let index = 0; index < values.length; index++) {
        const item = values[index]!;
        const key = keyFor(item, index);
        const bucket = remaining.get(mapKey(key));
        let row: Row | undefined;
        if (bucket) {
          if ("rows" in bucket) row = bucket.rows[bucket.next++];
          else if (!bucket.seen) row = bucket;
        }
        if (!row) {
          row = makeRow(item, index, key);
          created.push(row);
        } else {
          row.seen = true;
          updates.push({ row, item, index });
        }
        next.push(row);
      }
    } catch (error) {
      disposeCreated(created);
      throw error;
    }
    for (const { row, item, index } of updates) {
      if (!Object.is(row.item, item)) {
        row.item = item;
        row.setItem?.({ value: item });
      }
      if (row.position !== index) {
        row.position = index;
        row.setIndex?.(index);
      }
    }
    for (const row of rows) if (!row.seen) row.dispose();
    rows = next;
    return rows.map(row => row.value);
  };
}

const NO_ERROR = Symbol("no-error");

export function Errored(props: {
  fallback: JSX.Element | ((error: unknown, reset: () => void) => JSX.Element);
  children: JSX.Element;
}): JSX.Element {
  const [error, setError] = createSignal<unknown>(NO_ERROR);
  const reset = () => setError(NO_ERROR);
  return createMemo(() => {
    const failure = error();
    if (failure !== NO_ERROR) return typeof props.fallback === "function" ? props.fallback(failure, reset) : props.fallback;
    return createRoot(() => catchError(() => children(() => props.children), failure => setError(() => failure)));
  }) as unknown as JSX.Element;
}
import { catchError } from "./native.ts";

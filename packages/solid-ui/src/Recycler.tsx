import { View as HostView } from "@impasto/solid-renderer/host";
import { createRenderEffect, createSignal, getOwner, onCleanup } from "solid-js";
import { bindNodeRef, bindStyle, createSlot } from "@impasto/solid-renderer";
import type { RecyclerProps } from "./props.ts";
import {
  discardRecycler,
  syncRecycler,
  type RecyclerSlot,
  type RecyclerState,
} from "./recycler.ts";
export function Recycler<T>(props: RecyclerProps<T>) {
  const state: RecyclerState<T> = {
    live: new Map(),
    pools: new Map(),
  };
  const owner = getOwner();
  const [parent, setParent] = createSignal(0);

  // The sync callback must not run inside this effect's recomputation.
  // `createTrackedEffect` disposes child owners on every update, and a slot
  // created there would lose the `item` subscription that rewrites its text.
  createRenderEffect(
    () => ({
      entries: props.each.map((item, index) => ({
        key: String(props.keyOf(item)),
        type: props.typeOf(item),
        item,
        index: (props.start ?? 0) + index,
      })),
      limit: props.poolSize ?? 8,
      column: parent(),
    }),
    ({ entries, limit, column }) => {
      syncRecycler({
        state,
        parent: column,
        entries,
        poolSize: limit,
        create(type, item, index) {
          const slot = createSlot(item, index, props.render, owner);
          const wrapped: RecyclerSlot<T> = {
            key: "",
            type,
            get node() {
              return slot.node;
            },
            set(next, at) {
              slot.set(next, at);
            },
            detach() {
              slot.detach();
            },
            discard() {
              slot.discard();
            },
            place(nextParent, anchor) {
              slot.place(nextParent, anchor);
            },
          };
          return wrapped;
        },
      });
      const onMounted = props.onMounted;
      if (column === 0 || onMounted === undefined) {
        return;
      }
      const rows: {
        key: string;
        id: number;
        index: number;
      }[] = [];
      for (const entry of entries) {
        const slot = state.live.get(entry.key);
        if (slot !== undefined) {
          rows.push({
            key: entry.key,
            id: slot.node,
            index: entry.index,
          });
        }
      }
      onMounted(rows);
    },
  );
  onCleanup(() => {
    discardRecycler(state);
  });
  return (
    <HostView
      ref={(node) => {
        if (node === null) return;
        setParent(node);
        bindStyle(node, {
          defaults: { gap: 0 },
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
    />
  );
}

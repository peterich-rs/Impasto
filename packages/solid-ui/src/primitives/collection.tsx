import {
  untrack,
  createContext,
  createSignal,
  For,
  useContext,
} from "solid-js";
import type { UIChildren } from "@impasto/solid-renderer";
import { Pressable } from "../Pressable.tsx";
import { View } from "../View.tsx";
import { VirtualList } from "../VirtualList.tsx";
import type { PressableProps, ViewProps, VirtualListProps } from "../props.ts";
import { Role } from "../semantics.ts";

export type Selection = readonly string[];
type SelectionProps = {
  selection?: Selection;
  defaultSelection?: Selection;
  multiple?: boolean;
  onSelectionChange?: (keys: Selection) => void;
};
type SelectionState = {
  selected(key: string): boolean;
  toggle(key: string): void;
};
const Context = createContext<SelectionState>();

function Root(props: ViewProps & SelectionProps) {
  const [local, setLocal] = createSignal<Selection>(
    untrack(() => props.defaultSelection ?? []),
  );
  const keys = () => props.selection ?? local();
  const state: SelectionState = {
    selected: (key) => keys().includes(key),
    toggle(key) {
      const next = !props.multiple
        ? [key]
        : state.selected(key)
          ? keys().filter((old) => old !== key)
          : [...keys(), key];
      if (props.selection === undefined) setLocal(next);
      props.onSelectionChange?.(next);
    },
  };
  return (
    <Context value={state}>
      <View {...props} focusGroup={{ orientation: "vertical", loop: false }}>
        {props.children}
      </View>
    </Context>
  );
}

type ItemProps = PressableProps & { value: string };
function Option(props: ItemProps) {
  const state = useContext(Context);
  if (!state) throw new Error("Selection items require their collection root");
  return (
    <Pressable
      {...props}
      role={props.role ?? Role.Option}
      state={{ ...props.state, selected: state.selected(props.value) }}
      onClick={(event) => {
        state.toggle(props.value);
        event.stopPropagation();
        props.onClick?.(event);
      }}
    >
      {props.children}
    </Pressable>
  );
}

function ListRoot(props: ViewProps & SelectionProps) {
  return <Root {...props} role={Role.ListBox} />;
}
export const ListBox = { Root: ListRoot, Option };

function TreeRoot(props: ViewProps & SelectionProps) {
  return <Root {...props} role={Role.Tree} />;
}
function TreeItem(
  props: ItemProps & {
    label: UIChildren;
    expanded?: boolean;
    defaultExpanded?: boolean;
    onExpand?: (expanded: boolean) => void;
  },
) {
  const [local, setLocal] = createSignal(
    untrack(() => props.defaultExpanded ?? false),
  );
  const expanded = () => props.expanded ?? local();
  function expand(next: boolean) {
    if (next === expanded()) return;
    if (props.expanded === undefined) setLocal(next);
    props.onExpand?.(next);
  }
  return (
    <View>
      <Option
        {...props}
        role={Role.TreeItem}
        state={{ ...props.state, expanded: expanded() }}
        onDoubleTap={() => expand(!expanded())}
        onKeyDown={(event) => {
          if (event.key === "Left" || event.key === "Right") {
            expand(event.key === "Right");
            event.preventDefault();
            event.stopPropagation();
          } else props.onKeyDown?.(event);
        }}
      >
        {props.label}
      </Option>
      {expanded() && <View>{props.children as UIChildren}</View>}
    </View>
  );
}
export const Tree = { Root: TreeRoot, Item: TreeItem };

export function VirtualTable<T>(
  props: Omit<VirtualListProps<T>, "children"> &
    SelectionProps & {
      columns: readonly {
        id: string;
        cell: (item: T, index: number) => UIChildren;
      }[];
      onContextMenu?: (item: T) => void;
    },
) {
  return (
    <Root
      role={Role.Table}
      selection={props.selection}
      multiple={props.multiple}
      defaultSelection={props.defaultSelection}
      onSelectionChange={props.onSelectionChange}
      style={{ flex: 1, minHeight: 0 }}
    >
      <VirtualList {...props}>
        {(item, index) => (
          <Option
            value={String(props.itemKey(item))}
            onSecondaryClick={() => props.onContextMenu?.(item)}
            style={{ flexDirection: "row" }}
          >
            <For each={props.columns}>
              {(column) => (
                <View style={{ flex: 1, minWidth: 0 }}>
                  {column.cell(item, index)}
                </View>
              )}
            </For>
          </Option>
        )}
      </VirtualList>
    </Root>
  );
}

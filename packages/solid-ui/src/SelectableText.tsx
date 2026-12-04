import { For, createMemo, createRenderEffect, createSignal, onCleanup, useContext } from "solid-js";
import { Text, onLayout, scene, type NodeHandle, type TextProps } from "@impasto/solid-renderer";
import { View } from "./View.tsx";
import { SelectionArea } from "./selection/SelectionArea.tsx";
import { SelectionAreaContext, type SelectionAreaController } from "./selection/context.ts";

export type SelectableTextProps = TextProps & { selectionColor?: string };

function Paragraph(props: SelectableTextProps & { selection: SelectionAreaController }) {
  const [leaf, setLeaf] = createSignal<NodeHandle | null>(null);
  const [wrapper, setWrapper] = createSignal<NodeHandle | null>(null);
  const [boxes, setBoxes] = createSignal<ReturnType<typeof scene.selectionRects>>([]);
  const current = createMemo(() => {
    const node = leaf();
    return node ? props.selection.range(node) : undefined;
  });
  function paint() {
    const node = leaf();
    const parent = wrapper();
    const range = current();
    if (!node || !parent || !range || range[0] === range[1] || !scene.hasNode(node) || !scene.hasNode(parent)) {
      if ((boxes() ?? []).length) setBoxes([]);
      return;
    }
    const origin = scene.textOrigin(node);
    const container = scene.rect(parent);
    const next = scene.selectionRects(node, range[0], range[1]).map(rect => ({
      ...rect, x: rect.x + origin.x - container.x, y: rect.y + origin.y - container.y,
    }));
    const old = boxes() ?? [];
    if (next.length !== old.length || next.some(({x, y, w, h}, i) =>
      x !== old[i]?.x || y !== old[i]?.y || w !== old[i]?.w || h !== old[i]?.h
    )) setBoxes(next);
  }
  let disconnect = () => {};
  function attach(node: NodeHandle | null) {
    disconnect();
    disconnect = () => {};
    setLeaf(node);
    if (node) {
      const unregister = props.selection.register({ node });
      disconnect = () => {
        disconnect = () => {};
        unregister();
      };
    }
    props.ref?.(node);
  }
  onCleanup(() => disconnect());
  createRenderEffect(current, paint);
  createRenderEffect(
    () => {
      const node = leaf();
      const range = current();
      return node && range && range[0] !== range[1] ? node : null;
    },
    node => node ? onLayout(paint, [node]) : undefined,
  );

  return <View ref={setWrapper} style={{ position: "relative", minWidth: 0, flexShrink: 1, cursor: "text" }}
    recognizers={{ drag: "free", dragPointers: "non-touch", longPress: true, longPressPointers: "touch" }}
    onPointerDownCapture={event => {
      const node = leaf();
      if (node && event.pointerType !== "touch" && event.button === 0) {
        props.selection.begin({ x: event.sceneX, y: event.sceneY }, node, String(event.pointerId));
      }
    }}
    onPress={() => undefined}
    onPointerUpCapture={event => props.selection.endBody(String(event.pointerId))}
    onPointerCancel={event => props.selection.endBody(String(event.pointerId))}
    onDragBy={props.selection.dragBody} onDragEnd={() => props.selection.endBody(scene.pointerId())}
    onLongPress={() => { const node = leaf(); if (node) props.selection.longPress(node); }}
    onClick={() => { if (scene.pointerKind() === "touch") props.selection.clear(); }}
  >
    <For each={boxes()}>{rect => <View style={{
      position: "absolute", left: rect.x, top: rect.y, width: rect.w, height: rect.h,
      pointerEvents: "none", backgroundColor: props.selectionColor ?? props.selection.selectionColor(), borderRadius: 2,
    }} />}</For>
    <Text ref={attach}
      runs={props.runs} style={props.style} class={props.class} classList={props.classList}
    >{props.children}</Text>
  </View>;
}

function InSelectionArea(props: SelectableTextProps): NodeHandle {
  const selection = useContext(SelectionAreaContext);
  return selection ? <Paragraph {...props} selection={selection} /> : 0;
}

/** Text with mouse selection and touch long-press selection. */
export function SelectableText(props: SelectableTextProps): NodeHandle {
  const selection = useContext(SelectionAreaContext);
  if (selection) return <Paragraph {...props} selection={selection} />;
  return <SelectionArea selectionColor={props.selectionColor}><InSelectionArea {...props} /></SelectionArea>;
}

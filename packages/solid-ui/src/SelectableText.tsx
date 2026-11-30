import { For, createMemo, createSignal, onCleanup } from "solid-js";
import { onLayout, scene, type NodeHandle, type TextProps } from "@impasto/solid-renderer";
import { Text } from "@impasto/solid-renderer";
import { View } from "./View.tsx";

export type SelectableTextProps = Omit<TextProps, "children" | "ref" | "runs"> & {
  children: string;
  selectionColor?: string;
};

export function SelectableText(props: SelectableTextProps) {
  const [selection, setSelection] = createSignal<[number, number]>([0, 0]);
  const [rects, setRects] = createSignal<ReturnType<typeof scene.selectionRects>>([]);
  const text = createMemo(() => props.children);
  let node: NodeHandle | null = null;
  let leaf: NodeHandle | null = null;
  let lastTap = 0;
  let taps = 0;
  let lastPoint = { x: -100, y: -100 };
  const unit = (index: number) => scene.graphemeUnit(text(), index);
  const index = (unit: number) => scene.graphemeIndex(text(), unit);
  function paint() {
    if (leaf === null || node === null) return;
    const [a, b] = selection();
    if (a === b) { if (rects().length) setRects([]); return; }
    const origin = scene.rect(node);
    const box = scene.rect(leaf);
    const next = scene.selectionRects(leaf, a, b).map(rect => ({
      ...rect, x: rect.x + box.x - origin.x, y: rect.y + box.y - origin.y,
    }));
    if (next.length !== rects().length || next.some((rect, i) => {
      const old = rects()[i]!;
      return rect.x !== old.x || rect.y !== old.y || rect.w !== old.w || rect.h !== old.h;
    })) setRects(next);
  }
  function select(a: number, b: number) {
    setSelection([a, b]);
    paint();
  }
  const count = () => scene.graphemeCount(text());
  let stopLayout: (() => void) | undefined;
  onCleanup(() => stopLayout?.());
  function press() {
    if (node === null || leaf === null) return;
    scene.focus(node);
    const point = scene.pointerPosition();
    const hit = scene.caretAt(leaf, point.x, point.y).unit;
    const now = performance.now();
    taps = now - lastTap < 450 && Math.hypot(point.x - lastPoint.x, point.y - lastPoint.y) < 5 ? taps + 1 : 1;
    lastTap = now;
    lastPoint = point;
    if (taps === 2) {
      const word = scene.wordRange(leaf, hit);
      select(word.start, word.end);
    } else if (taps === 3) {
      const value = text();
      const start = hit === 0 ? 0 : value.lastIndexOf("\n", hit - 1) + 1;
      const end = value.indexOf("\n", hit);
      select(start, end === -1 ? value.length : end);
    } else {
      select(hit, hit);
    }
  }
  return <View focusable style={{ cursor: "text", position: "relative", minWidth: 0, flexShrink: 1 }}
    ref={id => { node = id; if (id !== null) scene.setDragClaim(id, "horizontal"); }}
    onPress={press}
    onFocus={() => { stopLayout ??= onLayout(paint); }}
    onBlur={() => { stopLayout?.(); stopLayout = undefined; select(0, 0); }}
    onDragBy={() => {
      if (leaf === null) return;
      const { x, y } = scene.pointerPosition();
      select(selection()[0], scene.caretAt(leaf, x, y).unit);
    }}
    onKey={key => {
      const [a, b] = selection();
      if (key === "Copy") {
        if (a === b) return false;
        scene.copyText(text().slice(Math.min(a, b), Math.max(a, b)));
        return true;
      }
      if (key === "SelectAll") { select(0, text().length); return true; }
      const shift = key.startsWith("Shift+");
      const direction = key.endsWith("Left") ? -1 : key.endsWith("Right") ? 1 : 0;
      if (direction !== 0) {
        const next = unit(Math.max(0, Math.min(count(), index(b) + direction)));
        select(shift ? a : next, next);
      } else if (leaf !== null && (key.endsWith("Up") || key.endsWith("Down"))) {
        const caret = scene.caretAtUnit(leaf, b);
        const origin = scene.rect(leaf);
        const offset = key.endsWith("Up") ? -caret.h / 2 : caret.h * 1.5;
        const next = scene.caretAt(leaf, origin.x + caret.x, origin.y + caret.y + offset).unit;
        select(shift ? a : next, next);
      } else if (key === "Escape") select(0, 0);
      return false;
    }}>
    <For each={rects()}>{rect => <View style={{
      position: "absolute", left: rect.x, top: rect.y, width: rect.w, height: rect.h,
      backgroundColor: props.selectionColor ?? "#3989e956", borderRadius: 2,
    }} />}</For>
    <Text ref={id => { leaf = id; }} style={props.style} class={props.class} classList={props.classList}>{text()}</Text>
  </View>;
}

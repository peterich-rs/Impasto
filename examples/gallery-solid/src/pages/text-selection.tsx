import {
  cleanup, computed, createScrollController, pointerPosition, Scroll, signal, Text, View,
  type Child, type Node, type Point, type Rect,
} from "impasto";
import { Clipboard } from "@impasto/clipboard";
import { InlineBox, Row } from "../ui/index.tsx";
import { loc } from "../copy.ts";
import { Action, colors, filling, Label, Rule } from "../widgets/stocks/ui.tsx";

type Endpoint = { paragraph: number; unit: number };
type Range = { base: Endpoint; extent: Endpoint };

export function TextSelectionPage(props: { back: () => void }) {
  const expanded = signal(false);
  const selection = signal<Range | null>(null);
  const touch = signal(false);
  const paragraphs = new Map<number, Node>();
  const scroll = createScrollController();
  const normalized = computed(() => {
    const range = selection();
    if (!range) return null;
    const { base, extent } = range;
    return base.paragraph < extent.paragraph || (base.paragraph === extent.paragraph && base.unit <= extent.unit)
      ? { start: base, end: extent } : { start: extent, end: base };
  });

  function extend(end: keyof Range, point = pointerPosition()) {
    const current = selection();
    if (!current) return;
    let best: { id: number; node: Node; distance: number } | undefined;
    for (const [id, node] of paragraphs) {
      const box = node.sceneRect();
      if (!box) continue;
      const dx = Math.max(box.x - point.x, point.x - box.x - box.width, 0);
      const dy = Math.max(box.y - point.y, point.y - box.y - box.height, 0);
      const distance = dx * dx + dy * dy;
      if (!best || distance < best.distance) best = { id, node, distance };
    }
    if (best) selection.set({ ...current, [end]: { paragraph: best.id, unit: best.node.caretAt(point) } });
    const viewport = scroll.node()?.sceneRect();
    if (viewport) {
      const offset = scroll.offset();
      if (point.y < viewport.y + 20) scroll.scrollTo(offset.x, Math.max(0, offset.y - 12));
      if (point.y > viewport.y + viewport.height - 20) scroll.scrollTo(offset.x, offset.y + 12);
    }
  }

  function interval(id: number, node: Node): [number, number] | null {
    const range = normalized();
    if (!range || id < range.start.paragraph || id > range.end.paragraph) return null;
    return [
      id === range.start.paragraph ? range.start.unit : 0,
      id === range.end.paragraph ? range.end.unit : node.textLength(),
    ];
  }

  function copy() {
    const selected: string[] = [];
    for (const [id, node] of [...paragraphs].sort(([a], [b]) => a - b)) {
      const units = interval(id, node);
      if (units) selected.push(node.copyTextRange(...units));
    }
    Clipboard.setString(selected.join("\n"));
  }

  function Paragraph(paragraph: { id: number; children?: Child }) {
    const node = signal<Node | null>(null);
    const marks = computed(() => {
      const leaf = node();
      if (!leaf) return [];
      const units = interval(paragraph.id, leaf);
      return units ? leaf.selectionRects(...units) : [];
    });
    const handle = (edge: "start" | "end") => {
      const range = normalized();
      if (!range || range[edge].paragraph !== paragraph.id) return null;
      return edge === "start" ? marks()[0] : marks().at(-1);
    };
    const moveHandle = (edge: "start" | "end") => {
      const current = selection();
      const range = normalized();
      if (current && range) extend(current.base === range[edge] ? "base" : "extent");
    };
    function begin(leaf: Node, point: Point, word: boolean) {
      const unit = leaf.caretAt(point);
      const range = word ? leaf.wordRange(unit) : { start: unit, end: unit };
      touch.set(word);
      selection.set({
        base: { paragraph: paragraph.id, unit: range.start },
        extent: { paragraph: paragraph.id, unit: range.end },
      });
    }
    cleanup(() => paragraphs.delete(paragraph.id));
    return <View class="relative min-w-0 shrink-0" style={{ cursor: "text" }}
      recognizers={{ drag: "free", dragPointers: "non-touch", longPress: true, longPressPointers: "touch" }}
      onPointerDownCapture={event => {
        const leaf = node();
        if (leaf && event.pointerType !== "touch" && event.button === 0) {
          begin(leaf, { x: event.sceneX, y: event.sceneY }, false);
        }
      }}
      onLongPress={() => { const leaf = node(); if (leaf) begin(leaf, pointerPosition(), true); }}
      onDragBy={() => { if (!touch()) extend("extent"); }}>
      <Each of={marks()}>{mark => <View class="absolute rounded-sm bg-blue-500/40" pointerEvents="none"
        style={{ left: mark().x, top: mark().y, width: mark().width, height: mark().height }} />}
      </Each>
      <Text selectable style={{ fontSize: 16, color: colors.ink }} ref={leaf => {
        node.set(leaf);
        paragraphs.set(paragraph.id, leaf);
      }}>{paragraph.children}</Text>
      <If when={touch() ? handle("start") : null}>{mark => <Handle box={mark()} edge="start" onDrag={() => moveHandle("start")} />}</If>
      <If when={touch() ? handle("end") : null}>{mark => <Handle box={mark()} edge="end" onDrag={() => moveHandle("end")} />}</If>
    </View>;
  }

  return <View style={[filling, { backgroundColor: colors.bg }]}>
    <View class="gap-2 p-4">
      <Row class="gap-2">
        <Action label={loc("返回", "Back")} onClick={props.back} />
        <If when={normalized() && (normalized()?.start.paragraph !== normalized()?.end.paragraph || normalized()?.start.unit !== normalized()?.end.unit)}>
          <Action label={loc("复制", "Copy")} onClick={copy} />
          <Action label={loc("清除", "Clear")} onClick={() => selection.set(null)} />
        </If>
      </Row>
      <Label size={22}>{loc("富文本选区", "Rich text selection")}</Label>
      <Label size={13} color={colors.dim}>{loc("拖选或长按正文。点击内联标签可改变行宽。", "Drag or long-press a paragraph. Tap the inline badge to reflow the line.")}</Label>
    </View>
    <Rule />
    <Scroll scrollController={scroll} style={[filling, { maxHeight: 340 }]}>
      <View selectionArea class="shrink-0 gap-6 p-4">
        <Paragraph id={0}>
          {loc("报价更新后会显示 ", "Updated quotes carry a ")}
          <InlineBox align="middle" alt=" [Live quote] ">
            <Action label={expanded() ? loc("盘中实时报价", "Live market quote") : loc("实时", "Live")}
              onClick={() => expanded.update(value => !value)} />
          </InlineBox>
          {loc(" 标签。改变标签宽度时，正文会重新换行。", " badge. The surrounding text reflows when the badge changes size.")}
        </Paragraph>
        <Paragraph id={1}>
          {loc("选区可以跨过标签和段落。复制时会包含标签的替代文字。", "Selection crosses the inline control and paragraph boundaries. Copy includes the badge’s alternative text.")}
        </Paragraph>
        <Paragraph id={2}>أسعار السوق · Market quotes · 123.45</Paragraph>
        <Paragraph id={3}>
          {loc("拖动选区手柄到视口边缘可继续滚动。", "Drag a selection handle to the viewport edge to scroll through the brief.")}
        </Paragraph>
        <Text class="mb-32 text-xs" style={{ color: colors.dim }}>Impasto Quotes</Text>
      </View>
    </Scroll>
  </View>;
}

function Handle(props: { box: Rect; edge: "start" | "end"; onDrag: () => void }) {
  return <View class="absolute size-3 rounded-full bg-blue-500"
    style={{ left: props.box.x + (props.edge === "end" ? props.box.width : 0) - 6, top: props.box.y + props.box.height - 3 }}
    hitSlop={8} dragClaim="free" onDragBy={props.onDrag} />;
}

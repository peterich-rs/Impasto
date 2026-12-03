import { assert, clock, fire, screen, test } from "impasto:test";
import { createSignal } from "solid-js";
import { scene, type NodeHandle } from "@impasto/solid-renderer";
import { InlineBox, Role, ScrollArea, SelectableText, SelectionArea, Text, View } from "../index.tsx";

test("slow mouse drag spans three paragraphs and copies inline alternative text", async () => {
  await clock.install();
  const nodes: NodeHandle[] = [];
  let selected = "";
  await screen.mount(() => <SelectionArea onSelectionChange={text => { selected = text; }} style={{ width: 230, gap: 14 }}>
    <SelectableText ref={node => { if (node) nodes[0] = node; }}>One</SelectableText>
    <SelectableText ref={node => { if (node) nodes[1] = node; }}>
      Two <InlineBox align="middle" alt="[badge]"><View style={{ width: 36, height: 16 }} /></InlineBox> end
    </SelectableText>
    <SelectableText ref={node => { if (node) nodes[2] = node; }}>Three</SelectableText>
  </SelectionArea>);
  assert.equal(scene.copyTextRange(nodes[1]!, 0, scene.textLength(nodes[1]!)), "Two [badge] end");
  const a = scene.sceneRect(nodes[0]!);
  const b = scene.sceneRect(nodes[2]!);
  await fire.pointer("down", { x: a.x + 1, y: a.y + a.h / 2 });
  await clock.advance(550);
  await fire.pointer("move", { x: b.x + b.w - 1, y: b.y + b.h / 2 });
  await fire.pointer("up", { x: b.x + b.w - 1, y: b.y + b.h / 2 });
  assert.equal(selected, "One\nTwo [badge] end\nThree", "mouse drag range");
  await fire.selection("copy");
  assert.equal(await fire.readClipboard(), selected, "keyboard copy");
  await fire.pointer("down", { x: a.x + 1, y: a.y + a.h / 2 });
  await fire.pointer("up", { x: a.x + 1, y: a.y + a.h / 2 });
  await fire.selection("selectAll");
  await screen.advanceFrames();
  assert.equal(selected, "One\nTwo [badge] end\nThree", "keyboard select all");
});

test("touch drag scrolls and a long press keeps its own position across a mouse move", async () => {
  await clock.install();
  let scroll: NodeHandle | null = null;
  let leaf: NodeHandle | null = null;
  let nextLeaf: NodeHandle | null = null;
  let selected = "";
  await screen.mount(() => <ScrollArea ref={node => { scroll = node; }} contentMin={320} style={{ width: 220, height: 112, flexBasis: 112, flexGrow: 0, flexShrink: 0 }}>
    <SelectionArea onSelectionChange={text => { selected = text; }} style={{ gap: 10 }}>
      <SelectableText ref={node => { leaf = node; }}>First second third</SelectableText>
      <SelectableText ref={node => { nextLeaf = node; }}>Fourth fifth sixth</SelectableText>
      <View style={{ height: 280, flexShrink: 0 }} />
    </SelectionArea>
  </ScrollArea>);
  const node = leaf!;
  const rect = scene.sceneRect(node);
  assert.ok(rect, "first paragraph geometry");
  const point = { kind: "touch" as const, id: 1, x: rect.x + 12, y: rect.y + rect.h / 2 };
  await fire.pointer("down", point);
  await fire.pointer("move", { ...point, y: point.y - 38 });
  await fire.pointer("up", { ...point, y: point.y - 38 });
  assert.ok(scene.scrollOffset(scroll!).y > 0, JSON.stringify({ point, rect, scroll: scene.sceneRect(scroll!), limit: scene.scrollLimits(scroll!), offset: scene.scrollOffset(scroll!) }));
  assert.equal(selected, "");
  scene.stopScroll(scroll!);
  scene.setScrollOffset(scroll!, 0, 0);
  await screen.advanceFrames();

  await fire.pointer("down", { ...point, id: 2 });
  await fire.pointer("move", { x: 190, y: 90, id: 3, kind: "mouse" });
  await clock.advance(550);
  assert.equal(selected, "First");
  await fire.pointer("up", { ...point, id: 2 });
  const startHandle = await screen.byRole("button", { name: "Selection start" });
  assert.ok(await screen.byRole("button", { name: "Copy" }));
  const handle = scene.sceneRect(startHandle);
  assert.ok(handle, "start handle geometry");
  const down = { kind: "touch" as const, id: 4, x: handle.x + 8, y: handle.y + 20 };
  const next = scene.sceneRect(nextLeaf!);
  assert.ok(next, "second paragraph geometry");
  const destination = { ...down, x: next.x + 100, y: next.y + next.h / 2 + down.y - rect.y };
  await fire.pointer("down", down);
  await fire.pointer("move", destination);
  await screen.advanceFrames();
  assert.equal((await screen.nodes("button", "Copy")).length, 0, "toolbar hidden during handle drag");
  assert.ok(selected.includes("\n"), selected);
  await fire.pointer("up", destination);
  await screen.advanceFrames();
  assert.ok(await screen.byRole("button", { name: "Copy" }));
  assert.equal((await screen.byRole("button", { name: "Selection end" })), startHandle);
  const copy = selected;
  await fire.click(await screen.byRole("button", { name: "Copy" }));
  assert.equal(await fire.readClipboard(), copy);

  await screen.advanceFrames();
  await fire.pointer("down", { ...point, id: 5 });
  await clock.advance(550);
  await fire.pointer("up", { ...point, id: 5 });
  await screen.advanceFrames();
  const endNode = await screen.byRole("button", { name: "Selection end" });
  const end = scene.sceneRect(endNode);
  assert.ok(end, JSON.stringify({ endNode, selected }));
  const grip = { kind: "touch" as const, id: 6, x: end.x + 34, y: end.y + 39 };
  const viewport = scene.sceneRect(scroll!);
  assert.ok(viewport, "scroll viewport geometry");
  const edge = { ...grip, y: viewport.y + viewport.h - 1 };
  await fire.pointer("down", grip);
  await fire.pointer("move", edge);
  await screen.advanceFrames(3);
  assert.ok(scene.scrollOffset(scroll!).y > 0, "dragging at the viewport edge scrolls");
  await fire.pointer("cancel", edge);
  await screen.advanceFrames();
});

test("inline layout updates when a child changes width and an inline button receives clicks", async () => {
  const [wide, setWide] = createSignal(false);
  let paragraph: NodeHandle | null = null;
  let clicked = false;
  await screen.mount(() => <View style={{ width: 120 }}>
    <Text ref={node => { paragraph = node; }} style={{ fontSize: 16 }}>
      {7} hello <InlineBox alt="[badge]">
        <View role={Role.Button} accessibilityLabel="Inline badge"
          onClick={() => { clicked = true; }}
          style={{ width: wide() ? 96 : 20, height: 18 }} />
      </InlineBox> words
    </Text>
  </View>);
  const id = paragraph!;
  const before = scene.sceneRect(id);
  assert.equal(scene.copyTextRange(id, 0, scene.textLength(id)), "7 hello [badge] words");
  await fire.click(await screen.byRole("button", { name: "Inline badge" }));
  assert.ok(clicked);
  setWide(true);
  await screen.advanceFrames();
  assert.ok(scene.sceneRect(id).h > before.h, "wider inline subtree reflows the text");
});

test("multi-span styled runs and BiDi paragraphs compute selection rects and copy cleanly", async () => {
  await clock.install();
  let styledNode: NodeHandle | null = null;
  let bidiNode: NodeHandle | null = null;
  let selected = "";
  const bidi = "أسعار السوق · Market quotes · 123.45";
  await screen.mount(() => (
    <SelectionArea onSelectionChange={text => { selected = text; }} style={{ width: 320, gap: 12 }}>
      <SelectableText
        ref={node => { styledNode = node; }}
        runs={[
          { text: "Bold ", weight: 700, color: "#111111" },
          { text: "mono", family: "monospace", underline: true },
          { text: " tail" },
        ]}
      />
      <SelectableText ref={node => { bidiNode = node; }}>{bidi}</SelectableText>
    </SelectionArea>
  ));

  const styledLen = scene.textLength(styledNode!);
  assert.equal(scene.copyTextRange(styledNode!, 0, styledLen), "Bold mono tail");
  const styledRects = scene.selectionRects(styledNode!, 2, styledLen - 1);
  assert.ok(styledRects.length > 0, "multi-span selection produces rects");
  assert.ok(styledRects.every(r => Number.isFinite(r.w) && r.w > 0 && Number.isFinite(r.h) && r.h > 0));

  const bidiLen = scene.textLength(bidiNode!);
  const bidiRects = scene.selectionRects(bidiNode!, 0, bidiLen);
  assert.ok(bidiRects.length > 0, "BiDi selection produces rects");
  assert.ok(bidiRects.every(r => Number.isFinite(r.x) && Number.isFinite(r.w) && r.w > 0 && r.h > 0));

  const a = scene.sceneRect(styledNode!);
  const b = scene.sceneRect(bidiNode!);
  await fire.pointer("down", { x: a.x + 1, y: a.y + a.h / 2 });
  await clock.advance(550);
  await fire.pointer("move", { x: b.x + b.w - 1, y: b.y + b.h / 2 });
  await fire.pointer("up", { x: b.x + b.w - 1, y: b.y + b.h / 2 });
  assert.ok(selected.includes("Bold mono tail"), selected);
  assert.ok(selected.includes("Market quotes"), selected);

  await fire.selection("selectAll");
  await screen.advanceFrames();
  assert.equal(selected, `Bold mono tail\n${bidi}`);
  await fire.selection("copy");
  assert.equal(await fire.readClipboard(), `Bold mono tail\n${bidi}`);
});

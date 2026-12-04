import { assert, fire, screen, test, advanceFrames } from "impasto:test";
import { createSignal } from "solid-js";
import { createScrollRestoration } from "./ScrollArea.tsx";
import { scene, timing, type NodeHandle } from "@impasto/solid-renderer";
import { Button, Checkbox, Column, Field, Image, KeyboardAvoidingView, NestedScrollView, Pressable, ProgressBar, SafeAreaView, ScrollArea, Slider, Text, TextArea, View, ViewPager, VirtualGrid, VirtualList,
  createViewPagerController, createVirtualListController, type ViewPagerController,
  type FieldController, type VirtualListController } from "./index.tsx";

test("safe area and keyboard share one bottom inset while retaining authored padding", async () => {
  await screen.viewport(360, 800, 1, { safeBottom: 34, keyboardBottom: 312 });
  await screen.mount(() => (
    <SafeAreaView edges={["bottom"]} style={{ flex: 1 }}>
      <KeyboardAvoidingView style={{ flex: 1, paddingTop: 8, paddingBottom: 10 }}>
        <View accessibilityLabel="Content area" style={{ flex: 1 }} />
      </KeyboardAvoidingView>
    </SafeAreaView>
  ));
  const content = await screen.byLabel("Content area");
  await advanceFrames(2);
  const measured = scene.sceneRect(content);
  assert.equal(measured.y, 8);
  assert.equal(measured.h, 800 - 312 - 8 - 10);
  await screen.viewport(360, 800, 1, { safeBottom: 34 });
  assert.equal(scene.sceneRect(content).h, 800 - 34 - 8 - 10);
  await screen.viewport(360, 640);
});

test("background tap dismisses only the focused editor", async () => {
  let field: FieldController | undefined;
  let blurred = 0;
  await screen.mount(() => (
    <Column style={{ width: 240, height: 240 }}>
      <Field label="Editor" controller={value => { field = value; }} onBlur={() => { blurred += 1; }} />
      <View accessibilityLabel="Background" style={{ width: 200, height: 100 }} />
    </Column>
  ));
  scene.setBlurOnOutsideTap(true);
  field?.focus();
  assert.equal(field?.isFocused(), true);
  const background = await screen.byLabel("Background");
  await fire.click(background);
  assert.equal(field?.isFocused(), false);
  assert.equal(blurred, 1);
  scene.setBlurOnOutsideTap(false);
});

test("hit slop expands the button without winning over a direct hit", async () => {
  let expanded = 0;
  let direct = 0;
  let first = 0;
  await screen.mount(() => (
    <View style={{ flexDirection: "row", gap: 4, width: 180, height: 100 }}>
      <Button ref={node => { first = node ?? 0; }} label="First" hitSlop={{ right: 16 }}
        onClick={() => { expanded += 1; }} style={{ width: 44, height: 44 }} />
      <Button label="Second" onClick={() => { direct += 1; }} style={{ width: 44, height: 44 }} />
    </View>
  ));
  const rect = screen.rect(first);
  for (const x of [rect.x + rect.w + 2, rect.x + rect.w + 8]) {
    const sample = { x, y: rect.y + rect.h / 2, kind: "touch" as const };
    await fire.pointer("down", sample);
    await fire.pointer("up", sample);
  }
  assert.equal(expanded, 1);
  assert.equal(direct, 1);
});

test("native timing settles replacement and explicit cancellation by ID", async () => {
  let node: NodeHandle = 0;
  await screen.mount(() => <View ref={value => { node = value ?? 0; }} style={{ width: 44, height: 44 }} />);
  const first = timing({ id: node, prop: "translateX", from: 0, to: 40, durationMs: 90 });
  const second = timing({ id: node, prop: "translateX", from: 0, to: 30, durationMs: 64,
    easing: [0.42, 0, 0.58, 1] });
  await advanceFrames(8);
  assert.equal(await first.finished, "cancelled");
  assert.equal(await second.finished, "finished");
  assert.equal(scene.sceneRect(node).x, 30);

  const cancelled = timing({ id: node, prop: "opacity", from: 1, to: 0, durationMs: 150 });
  cancelled.cancel();
  await advanceFrames(2);
  assert.equal(await cancelled.finished, "cancelled");
});

test("independent scale tracks share the default center pivot", async () => {
  let node = 0;
  await screen.mount(() => (
    <View style={{ paddingLeft: 40, paddingTop: 30 }}>
      <View ref={value => { node = value ?? 0; }} style={{ width: 40, height: 20 }} />
    </View>
  ));
  timing({ id: node, prop: "scaleX", from: 1, to: 2, durationMs: 32 });
  timing({ id: node, prop: "scaleY", from: 1, to: 1.5, durationMs: 64 });
  await advanceFrames(6);
  assert.deepEqual(scene.sceneRect(node), { x: 20, y: 25, w: 80, h: 30 });
});

test("drag callbacks retain delta arguments and report local pointer coordinates", async () => {
  let node = 0;
  let sample: readonly number[] | undefined;
  await screen.mount(() => (
    <View style={{ paddingTop: 16, paddingLeft: 24 }}>
      <View ref={value => { node = value ?? 0; }} accessibilityLabel="Drag surface" style={{ width: 144, height: 100 }}
        dragClaim="free" onDragBy={(dx, dy, event) => { sample = [dx, dy, event.localX, event.localY]; }} />
    </View>
  ));
  await fire.drag(node, 50, 0);
  assert.ok(sample);
  assert.ok(sample[0]! > 0);
  assert.equal(sample[1], 0);
  assert.equal(sample[2], 122);
  assert.equal(sample[3], 50);
});

test("styled controls preserve controlled values and report commits", async () => {
  const checks: boolean[] = [];
  const slides: number[] = [];
  await screen.mount(() => (
    <Column style={{ width: 220, height: 200 }}>
      <Checkbox label="Confirmed" checked={false} onChange={value => checks.push(value)} />
      <Slider accessibilityLabel="Amount" min={2} max={9} step={3} value={2}
        onChangeEnd={value => slides.push(value)} />
    </Column>
  ));
  const checkbox = await screen.byRole("checkbox", { name: "Confirmed" });
  await fire.click(checkbox);
  await fire.click(checkbox);
  assert.deepEqual(checks, [true, true]);
  const slider = await screen.byLabel("Amount");
  await fire.click(slider);
  assert.deepEqual(slides, [5]);
});

test("a native list can seek outside its mounted window", async () => {
  let controller: VirtualListController | undefined;
  const items = Array.from({ length: 100 }, (_, index) => index);
  await screen.mount(() => {
    controller = createVirtualListController();
    return (
      <VirtualList controller={controller} items={items} itemKey={item => item} estimatedItemSize={30}>
        {item => <View style={{ height: 30 }}><Text>{`Row ${item}`}</Text></View>}
      </VirtualList>
    );
  });
  await advanceFrames(3);
  assert.equal(controller?.scrollToIndex(100), false);
  assert.equal(controller?.scrollToIndex(60), true);
  await advanceFrames(4);
  assert.equal(controller?.scroll.offset().y, 1800);
  assert.ok(await screen.byText("Row 60"));
});

test("horizontal list uses width for indexing and scroll extent", async () => {
  let controller: VirtualListController | undefined;
  const items = Array.from({ length: 80 }, (_, index) => index);
  await screen.mount(() => {
    controller = createVirtualListController();
    return (
      <VirtualList axis="horizontal" controller={controller} items={items}
        itemKey={item => item} estimatedItemSize={56}>
        {item => <View style={{ width: 56, height: 80 }}><Text>{`Cell ${item}`}</Text></View>}
      </VirtualList>
    );
  });
  await advanceFrames(3);
  assert.equal(controller?.scrollToIndex(45), true);
  await advanceFrames(4);
  assert.equal(controller?.scroll.offset().x, 45 * 56);
  assert.equal(controller?.scroll.offset().y, 0);
  assert.ok(await screen.byText("Cell 45"));
});

test("virtual grid maps item indices to native rows", async () => {
  let controller: VirtualListController | undefined;
  const items = Array.from({ length: 150 }, (_, index) => index);
  await screen.mount(() => {
    controller = createVirtualListController();
    return (
      <VirtualGrid columns={3} rowGap={4} columnGap={8} controller={controller} items={items}
        itemKey={item => item} estimatedItemSize={44}>
        {item => <View style={{ height: 40 }}><Text>{`Grid ${item}`}</Text></View>}
      </VirtualGrid>
    );
  });
  await advanceFrames(3);
  assert.equal(controller?.scrollToIndex(75), true);
  await advanceFrames(4);
  assert.equal(controller?.scroll.offset().y, 25 * 44);
  const [first, second] = await Promise.all([screen.byText("Grid 75"), screen.byText("Grid 76")]);
  assert.equal(screen.rect(first).y, screen.rect(second).y);
  assert.ok(screen.rect(first).x < screen.rect(second).x);
});

test("a pager measures the viewport and moves directly to a far page", async () => {
  let controller: ViewPagerController | undefined;
  const selected: number[] = [];
  await screen.viewport(360, 640);
  await screen.mount(() => {
    controller = createViewPagerController();
    return (
      <ViewPager controller={controller} count={12} offscreenLimit={0}
        onPageSelected={page => selected.push(page)}
        renderPage={page => <Text>{`Page ${page}`}</Text>} />
    );
  });
  await advanceFrames(3);
  controller?.setPage(9);
  await advanceFrames(4);
  assert.equal(controller?.page(), 9);
  assert.equal(controller?.scroll.offset().x, 9 * 360);
  assert.deepEqual(selected, [9]);
  assert.deepEqual(await screen.nodes("text", "Page 0"), []);
});

test("custom pressable hosts receive the primitive binding without a wrapper", async () => {
  let clicks = 0;
  let host = 0;
  await screen.mount(() => (
    <Pressable accessibilityLabel="Custom action" onClick={() => { clicks += 1; }}
      asChild={slot => <View ref={node => { host = node ?? 0; slot.ref(node); }}>{slot.children}</View>}>
      <Text>Continue</Text>
    </Pressable>
  ));
  const action = await screen.byRole("button", { name: "Custom action" });
  assert.equal(action, host);
  await fire.click(action);
  assert.equal(clicks, 1);
});

test("a horizontal RTL pager preserves logical positions across viewport changes", async () => {
  let controller: ViewPagerController | undefined;
  await screen.viewport(320, 640);
  await screen.mount(() => {
    controller = createViewPagerController();
    return <ViewPager rtl controller={controller} count={4}
      renderPage={page => <Text>{`RTL page ${page}`}</Text>} />;
  });
  await advanceFrames(4);
  assert.equal(controller?.scroll.limits().x, 960);
  assert.equal(controller?.scroll.offset().x, 960);
  controller?.setPage(1);
  await advanceFrames(4);
  assert.equal(controller?.scroll.offset().x, 640);
  await screen.viewport(400, 640);
  await advanceFrames(4);
  assert.equal(controller?.page(), 1);
  assert.equal(controller?.scroll.offset().x, 800);
});

test("nested scroll consumes the header range before the inner list", async () => {
  let scroll: import("./ScrollController.ts").ScrollController | undefined;
  let inner = 0;
  await screen.viewport(320, 640);
  await screen.mount(() => (
    <NestedScrollView headerHeight={120} collapsedHeight={40} header={controller => {
      scroll = controller;
      return <Text>Collapsible header</Text>;
    }} pinned={<View style={{ height: 24 }} />}>
      <ScrollArea viewportRef={node => { inner = node ?? 0; }}>
        <View style={{ height: 1600 }} />
      </ScrollArea>
    </NestedScrollView>
  ));
  await advanceFrames(5);
  assert.equal(scroll?.limits().y, 80);
  assert.equal(scene.rect(inner).h, 640 - 40 - 24);
  await fire.drag(inner, 0, -180);
  assert.equal(scroll?.offset().y, 80);
  assert.ok(scene.scrollOffset(inner).y > 0);
});

test("non-recycle VirtualList updates row content on item data and index changes while preserving slot host identity", async () => {
  const [items, setItems] = createSignal([{ key: "a", label: "Old" }, { key: "b", label: "B" }]);
  await screen.mount(() => (
    <VirtualList items={items()} itemKey={item => item.key} estimatedItemSize={24} style={{ width: 160, height: 130 }}>
      {(item, index) => <Text>{item.label}:{index}</Text>}
    </VirtualList>
  ));
  await advanceFrames(4);
  const slot = scene.parent(await screen.byText("Old:0"));
  setItems([{ key: "b", label: "B" }, { key: "a", label: "New" }]);
  await advanceFrames(4);
  assert.equal(scene.parent(await screen.byText("New:1")), slot);
  assert.equal((await screen.nodes("text", "Old:0")).length, 0);
});

test("VirtualGrid reactively updates columns, trailing column items, and rowGap while preserving row and cell host identity", async () => {
  const [items, setItems] = createSignal(["A", "B", "C", "D"]);
  const [columns, setColumns] = createSignal(2);
  const [gap, setGap] = createSignal(4);
  await screen.mount(() => (
    <VirtualGrid items={items()} itemKey={String} columns={columns()} rowGap={gap()}
      estimatedItemSize={25} style={{ width: 240, height: 180 }}>
      {(item, index) => <Text>{item}:{index}</Text>}
    </VirtualGrid>
  ));
  await advanceFrames(4);
  const cell = scene.parent(await screen.byText("A:0"));
  const row = scene.parent(cell);
  const twoColumnWidth = scene.rect(cell).w;
  const initialHeight = scene.rect(row).h;
  setItems(["A", "E", "C", "D"]);
  setGap(14);
  await advanceFrames(4);
  assert.ok(await screen.byText("E:1"));
  assert.equal((await screen.nodes("text", "B:1")).length, 0);
  const retainedCell = scene.parent(await screen.byText("E:1"));
  assert.equal(scene.rect(row).h, initialHeight + 10);
  setColumns(3);
  await advanceFrames(4);
  assert.equal(scene.parent(await screen.byText("A:0")), cell);
  assert.equal(scene.parent(await screen.byText("E:1")), retainedCell);
  assert.equal(scene.parent(cell), row);
  assert.equal(scene.parent(scene.parent(await screen.byText("C:2"))), row);
  assert.ok(scene.rect(cell).w < twoColumnWidth);
});

test("Button combines a function style with an object highlight", async () => {
  let clicks = 0;
  await screen.mount(() => (
    <Button label="Custom highlight" onClick={() => { clicks++; }}
      highlight={{ hover: { opacity: 0.6 } }}
      style={state => ({ width: state.focused ? 120 : 100, height: 40 })}
    />
  ));
  const button = await screen.byRole("button", { name: "Custom highlight" });
  assert.equal(scene.rect(button).w, 100);
  await fire.focus(button);
  assert.equal(scene.rect(button).w, 120);
  await fire.click(button);
  assert.equal(clicks, 1);
});

test("headless IME actions use the active client and ignore a stale client", async () => {
  const actions: string[] = [];
  await screen.mount(() => (
    <Field accessibilityLabel="IME field" action="search"
      onImeAction={action => { actions.push(action); return true; }} />
  ));
  await fire.focus(await screen.byLabel("IME field"));
  await fire.imeAction("search", 0);
  assert.deepEqual(actions, []);
  await fire.imeAction("search");
  assert.deepEqual(actions, ["search"]);
});

test("headless image status can target a current node or fan out to a source", async () => {
  const [source, setSource] = createSignal("asset:initial");
  const loaded: number[][] = [];
  const errors: string[] = [];
  let first = 0;
  await screen.mount(() => (
    <View>
      <Image ref={node => { first = node ?? 0; }} source={source()}
        onLoad={event => loaded.push([event.width, event.height])}
        onError={event => errors.push(event.code)} />
      <Image source={source()} onLoad={event => loaded.push([event.width, event.height])}
        onError={event => errors.push(event.code)} />
    </View>
  ));
  const observations = await screen.imageObservations();
  assert.equal(observations.length, 2);
  assert.ok(observations.some(item => item.node === first && item.source === "asset:initial"));
  assert.equal(await fire.imageStatus(first, { status: "loaded", width: 120, height: 80 }), 1);
  assert.deepEqual(loaded, [[120, 80]]);
  assert.equal(await fire.imageStatus("asset:initial", { status: "missing" }), 1);
  assert.deepEqual(errors, ["missing"]);
  setSource("asset:next");
  await advanceFrames();
  assert.equal((await screen.imageObservations()).length, 2);
  assert.equal(await fire.imageStatus("asset:initial", { status: "missing" }), 0);
  assert.equal(await fire.imageStatus("asset:next", { status: "failed", code: "decode", message: "bad image" }), 2);
  assert.deepEqual(errors, ["missing", "decode", "decode"]);
  assert.deepEqual(await screen.imageObservations(), []);
});

test("headless viewport forwards all safe area and keyboard insets", async () => {
  await screen.viewport(300, 400, 2, {
    safeLeft: 1, safeTop: 2, safeRight: 3, safeBottom: 4,
    keyboardLeft: 5, keyboardTop: 6, keyboardRight: 7, keyboardBottom: 8,
  });
  const metrics = scene.windowMetrics();
  for (const side of ["left", "top", "right", "bottom"] as const) {
    const expected = { left: 1, top: 2, right: 3, bottom: 4 }[side];
    assert.equal(metrics.padding[side], expected);
    assert.equal(metrics.viewInsets[side], expected + 4);
  }
  await screen.viewport(300, 400);
});

test("ProgressBar switches to indeterminate without requiring a value", async () => {
  const [indeterminate, setIndeterminate] = createSignal(true);
  await screen.mount(() => <ProgressBar indeterminate={indeterminate()} accessibilityLabel="Progress" />);
  assert.ok(await screen.byLabel("Progress"));
  setIndeterminate(false);
  await advanceFrames();
  assert.ok(await screen.byLabel("Progress"));
});

test("fields center placeholder and populated text while text areas retain line height", async () => {
  const controls: NodeHandle[] = [];
  const [value, setValue] = createSignal("");
  await screen.viewport(360, 640);
  await screen.mount(() => <Column style={{ width: 250 }}>
    <Field inputRef={node => { if (node) controls[0] = node; }}
      controlProps={{ style: { height: 28, minHeight: 28, padding: 0 } }}
      value={value()} placeholder="Desktop placeholder" />
    <Field inputRef={node => { if (node) controls[1] = node; }}
      controlProps={{ style: { height: 48, minHeight: 48 } }}
      value={value()} placeholder="Mobile placeholder" />
    <TextArea inputRef={node => { if (node) controls[2] = node; }}
      rows={3} value={"First line\nSecond line"} />
  </Column>);
  const check = (leaf: NodeHandle, control: NodeHandle, height: number) => {
    const text = scene.sceneRect(leaf);
    const box = scene.sceneRect(control);
    assert.equal(box.h, height);
    assert.ok(text.h > 0 && Math.abs(text.y + text.h / 2 - box.y - box.h / 2) <= 1,
      JSON.stringify({ text, box }));
  };
  const desktop = await screen.byText("Desktop placeholder");
  const mobile = await screen.byText("Mobile placeholder");
  check(desktop, controls[0]!, 28);
  check(mobile, controls[1]!, 48);
  setValue("Populated");
  await screen.advanceFrames();
  assert.equal(scene.copyTextRange(desktop, 0, scene.textLength(desktop)), "Populated");
  check(desktop, controls[0]!, 28);
  check(mobile, controls[1]!, 48);
  assert.ok(scene.sceneRect(controls[2]!).h >= 66);
});


test("a recycled VirtualList row and chrome commit on the adoption frame", async () => {
  const [items, setItems] = createSignal(["Old"]);
  const controller = createVirtualListController();
  const watches: (readonly number[] | undefined)[] = [];
  const onLayout = scene.onLayout;
  scene.onLayout = (callback, nodes) => {
    if (callback) watches.push(nodes);
    onLayout(callback, nodes);
  };
  try {
    await screen.mount(() => <VirtualList
      controller={controller} items={items()} itemKey={String}
      estimatedItemSize={25} overscan={0}
      header={() => <View style={{ height: 10 }} />}
      viewportProps={{ style: { height: 74, flex: 0 } }}
      recycle={{
        typeOf: () => "row",
        render: (item, index) => <Text style={{ height: 25 }}>{item()}:{index()}</Text>,
      }}
      style={{ width: 150, height: 74 }}
    />);
    await advanceFrames(3);
    const old = await screen.byText("Old:0");
    setItems(["New", "Second", "Third", "Fourth"]);
    await advanceFrames(1);
    assert.equal(await screen.byText("New:0"), old);
    assert.ok(await screen.byText("Second:1"));
    assert.equal((await screen.nodes("text", "Old:0")).length, 0);
    const viewport = controller.scroll.node();
    assert.ok(viewport);
    const limits = scene.scrollLimits(viewport);
    assert.equal(limits.y, 36);
    const thumb = scene.nextSibling(viewport);
    assert.ok(thumb && scene.rect(thumb).h > 0, "the vertical thumb is visible on the adoption frame");
    assert.ok(watches.length > 0 && watches.every(nodes => nodes && nodes.length > 0), `layout subscriptions: ${JSON.stringify(watches)}`);
  } finally {
    scene.onLayout = onLayout;
  }
});

test("ScrollArea restores its offset after content and viewport refs are available", async () => {
  const registrations: (readonly number[] | null | undefined)[] = [];
  const onLayout = scene.onLayout;
  scene.onLayout = (callback, nodes) => {
    registrations.push(callback ? nodes : null);
    onLayout(callback, nodes);
  };
  let viewport = 0;
  let content = 0;
  try {
    await screen.mount(() => <ScrollArea
      initialOffset={{ x: 0, y: 55 }}
      viewportRef={node => { viewport = node ?? 0; }}
      contentRef={node => { content = node ?? 0; }}
      style={{ width: 100, height: 80, flex: 0 }}
    ><View style={{ width: 100, height: 240 }} /></ScrollArea>);
    await advanceFrames(1);
    assert.equal(scene.scrollOffset(viewport).y, 55);
    assert.ok(registrations.some(nodes => nodes?.includes(viewport) && nodes.includes(content)));
    const remaining = registrations.at(-1);
    assert.ok(!remaining?.includes(viewport) && !remaining?.includes(content));
  } finally {
    scene.onLayout = onLayout;
  }
});

test("initial scroll restoration waits when content attaches one frame after the viewport", async () => {
  const restoration = createScrollRestoration(() => ({ x: 0, y: 55 }));
  let viewport = 0;
  await screen.mount(() => {
    viewport = scene.createElement("scroll", { style: { width: 100, height: 80, flex: 0 } });
    return viewport;
  });
  try {
    restoration.bind(viewport, 0);
    await advanceFrames(1);
    assert.equal(scene.scrollOffset(viewport).y, 0);

    const content = scene.createElement("view", { style: { width: 100, height: 240, flexShrink: 0 } });
    scene.insertNode(viewport, content, 0);
    restoration.bind(viewport, content);
    await advanceFrames(1);
    assert.equal(scene.scrollOffset(viewport).y, 55, JSON.stringify({
      viewport: scene.rect(viewport), content: scene.rect(content),
      limits: scene.scrollLimits(viewport), parent: scene.parent(content),
    }));

    scene.setScrollOffset(viewport, 0, 20);
    restoration.bind(viewport, content);
    await advanceFrames(1);
    assert.equal(scene.scrollOffset(viewport).y, 20);
  } finally {
    restoration.dispose();
  }
});

test("VirtualList updates mounted rows when item payloads change with identical keys and metadata", async () => {
  type Entry = { id: string; label: string };
  const [items, setItems] = createSignal<Entry[]>([
    { id: "a", label: "Alpha v1" },
    { id: "b", label: "Beta v1" },
  ]);
  await screen.mount(() => (
    <VirtualList
      items={items()}
      itemKey={item => item.id}
      estimatedItemSize={25}
      overscan={0}
      viewportProps={{ style: { height: 60, flex: 0 } }}
      recycle={{
        typeOf: () => "row",
        render: (item, index) => <Text style={{ height: 25 }}>{item().label}:{index()}</Text>,
      }}
      style={{ width: 150, height: 60 }}
    />
  ));
  await advanceFrames(2);
  const firstNode = await screen.byText("Alpha v1:0");
  const secondNode = await screen.byText("Beta v1:1");
  assert.ok(firstNode && secondNode);

  // Replace payloads while keeping identical keys, types, sticky flags, and indices.
  setItems([
    { id: "a", label: "Alpha v2" },
    { id: "b", label: "Beta v2" },
  ]);
  await advanceFrames(1);
  assert.equal(await screen.byText("Alpha v2:0"), firstNode);
  assert.equal(await screen.byText("Beta v2:1"), secondNode);

  // Reorder AND update payloads in the same update.
  setItems([
    { id: "b", label: "Beta v3" },
    { id: "a", label: "Alpha v3" },
  ]);
  await advanceFrames(1);
  assert.equal(await screen.byText("Beta v3:0"), secondNode);
  assert.equal(await screen.byText("Alpha v3:1"), firstNode);
});

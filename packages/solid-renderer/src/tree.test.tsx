import { assert, screen, test, trace } from "impasto:test";
import { For, Match, Switch, createRoot, createSignal, mapFor, onCleanup } from "solid-js";
import { createSlot, InlineBox, Portal, removeNode, Text, scene } from "@impasto/solid-renderer";
import { View } from "@impasto/solid-renderer/host";
import { bindStyleTo } from "../runtime/style.ts";

test("moves keyed native children without recreating them", async () => {
  const a = { label: "Alpha" };
  const b = { label: "Beta" };
  const [items, setItems] = createSignal([a, b]);
  await screen.mount(() => <View><For each={items()}>{item => <Text>{item.label}</Text>}</For></View>);
  const alpha = await screen.byText("Alpha");
  const beta = await screen.byText("Beta");
  assert.equal(scene.nextSibling(alpha), beta);
  const stats = await trace(async () => {
    setItems([b, a]);
    await screen.advanceFrames();
  });
  assert.equal(stats.createdNodes, 0);
  assert.equal(scene.nextSibling(beta), alpha);
});

test("style and rich text edits use the real scene tree", async () => {
  const [color, setColor] = createSignal("#111111");
  await screen.mount(() => (
    <View style={{ width: "50%", paddingLeft: 4 }}>
      <Text style={{ color: color(), fontSize: 16 }}>Hi</Text>
      <Text runs={[{ text: "Im", color: "#112233", gradient: {
        kind: "linear", from: [0, 0], to: [1, 0],
        stops: [{ offset: 0, color: "#111111" }, { offset: 1, color: [255, 0, 0, 255] }],
      }}]} />
    </View>
  ));
  const text = await screen.byText("Hi");
  assert.equal(screen.rect(scene.parent(text)).w, 180);
  assert.throws(() => scene.setProp(text, "w", "50%"), /unknown JSX property/);
  const stats = await trace(async () => {
    setColor("#ffffff");
    await screen.advanceFrames();
  });
  assert.equal(stats.createdNodes, 0);
  assert.equal(await screen.byText("Hi"), text);
  assert.ok(await screen.byText("Im"));
});

test("template bindings keep static siblings and their positions across updates", async () => {
  const [label, setLabel] = createSignal("Before");
  const [visible, setVisible] = createSignal(false);
  const [width, setWidth] = createSignal(80);
  const initial = await trace(async () => {
    await screen.mount(() => (
      <View>
        {label()}
        <View style={{ width: width(), height: 20 }}>Fixed</View>
        {visible() && <View>Middle</View>}
        <View>Last</View>
      </View>
    ));
  });
  assert.ok(initial.ffiBatches > 0);
  const first = await screen.byText("Before");
  const fixed = scene.parent(await screen.byText("Fixed"));
  const last = scene.parent(await screen.byText("Last"));
  assert.equal(scene.nextSibling(first), fixed);
  assert.equal(scene.nextSibling(fixed), last);
  assert.equal(screen.rect(fixed).w, 80);
  setLabel("After");
  setWidth(120);
  setVisible(true);
  await screen.advanceFrames();
  const middle = scene.parent(await screen.byText("Middle"));
  assert.equal(await screen.byText("After"), first);
  assert.equal(scene.nextSibling(first), fixed);
  assert.equal(scene.nextSibling(fixed), middle);
  assert.equal(scene.nextSibling(middle), last);
  assert.equal(screen.rect(fixed).w, 120);
  setVisible(false);
  await screen.advanceFrames();
  assert.equal(scene.nextSibling(fixed), last);
});


test("Switch keeps its active Match through falsy flips and rebuilt match lists", async () => {
  const [early, setEarly] = createSignal<0 | false>(0);
  const [includeExtra, setIncludeExtra] = createSignal(false);
  const [active, setActive] = createSignal("Still here");
  let mounts = 0;
  await screen.mount(() => {
    const first = Match({ keyed: true, get when() { return early(); }, children: "Wrong branch" });
    const match = Match<string>({
      get when() { return active(); },
      children: (value: () => string) => {
        mounts++;
        return <Text>{value()}</Text>;
      },
    });
    const extra = Match({ when: false, children: "Never selected" });
    const selected = Switch({ get children() { return (includeExtra() ? [extra, first, match] : [first, match]) as never; } });
    return <View>{selected}</View>;
  });
  const original = await screen.byText("Still here");
  setEarly(false);
  await screen.advanceFrames();
  assert.equal(await screen.byText("Still here"), original);
  setIncludeExtra(true);
  await screen.advanceFrames();
  setActive("Same Match");
  await screen.advanceFrames();
  assert.equal(await screen.byText("Same Match"), original);
  assert.equal(mounts, 1);
});

test("keyed For indexes work with default arguments, rest, and arguments[1]", async () => {
  const [items, setItems] = createSignal(["Alpha", "Beta"]);
  const withDefault = (item: string, index = () => -1) => <Text>D:{item}:{index()}</Text>;
  const withRest = (item: string, ...args: [() => number]) => <Text>R:{item}:{args[0]()}</Text>;
  function withArguments(item: string) {
    const index = arguments[1] as () => number;
    return <Text>A:{item}:{index()}</Text>;
  }
  await screen.mount(() => <View>
    <For each={items()}>{withDefault}</For>
    <For each={items()}>{withRest}</For>
    <For each={items()}>{withArguments}</For>
  </View>);
  const prefixes = ["D", "R", "A"];
  const initial = await Promise.all(prefixes.map(prefix => screen.byText(`${prefix}:Alpha:0`)));
  setItems(["Beta", "Alpha"]);
  await screen.advanceFrames();
  assert.deepEqual(await Promise.all(prefixes.map(prefix => screen.byText(`${prefix}:Alpha:1`))), initial);
});

test("switching inline rich text to plain text detaches the inline box and clears spans", async () => {
  const [inline, setInline] = createSignal(true);
  let label = 0;
  await screen.mount(() => <View><Text ref={node => { label = node ?? 0; }}>
    {inline() ? [{ text: "Styled ", color: "#112233" }, <InlineBox alt="badge">
      <View style={{ width: 12, height: 10 }} />
    </InlineBox>] : "Plain"}
  </Text></View>);
  const anchor = scene.firstChild(label);
  assert.ok(anchor);
  assert.equal(scene.parent(anchor), label);
  setInline(false);
  await screen.advanceFrames();
  assert.equal(await screen.byText("Plain"), label);
  assert.equal(scene.firstChild(label), 0);
  assert.ok(!scene.hasNode(anchor) || scene.parent(anchor) === 0);
});


test("style writers retain cascade order when an earlier writer updates", async () => {
  const [width, setWidth] = createSignal(10);
  const [override, setOverride] = createSignal<number | undefined>(30);
  let box = 0;
  await screen.mount(() => <View ref={node => {
    if (!node) return;
    box = node;
    bindStyleTo(scene, node, { get style() { return { width: width(), height: 10 }; } });
    bindStyleTo(scene, node, { get style() {
      const value = override();
      return value === undefined ? undefined : { width: value };
    } });
  }} />);
  assert.equal(screen.rect(box).w, 30);
  setWidth(20);
  await screen.advanceFrames();
  assert.equal(screen.rect(box).w, 30);
  setOverride(undefined);
  await screen.advanceFrames();
  assert.equal(screen.rect(box).w, 20);
});

test("For disposes rows created before a throw and keeps existing rows intact", async () => {
  const initialCleanups: string[] = [];
  const disposeInitial = createRoot(done => {
    const initialList = mapFor({
      each: ["First", "Boom"],
      children: (item: string) => {
        onCleanup(() => initialCleanups.push(item));
        if (item === "Boom") throw new Error("initial-failed");
        return item;
      },
    });
    assert.throws(() => initialList(), /initial-failed/);
    return done;
  });
  assert.deepEqual(initialCleanups.sort(), ["Boom", "First"]);
  disposeInitial();

  const [items, setItems] = createSignal(["Keep"]);
  const cleanups: string[] = [];
  let shouldThrow = false;
  let list!: () => unknown;
  const dispose = createRoot(done => {
    list = mapFor({
      each: items,
      children: (item: string) => {
        onCleanup(() => cleanups.push(item));
        if (shouldThrow && item === "Boom") {
          throw new Error("row-failed");
        }
        return item;
      },
    });
    return done;
  });
  try {
    assert.deepEqual(list(), ["Keep"]);
    shouldThrow = true;
    setItems(["Keep", "Transient", "Boom"]);
    assert.throws(() => list(), /row-failed/);
    // Both newly created rows ("Boom" and "Transient") must be cleaned up, while "Keep" stays alive.
    assert.deepEqual(cleanups.sort(), ["Boom", "Transient"]);
    shouldThrow = false;
    setItems(["Keep", "Recovered"]);
    assert.deepEqual(list(), ["Keep", "Recovered"]);
    assert.deepEqual(cleanups.sort(), ["Boom", "Transient"]);
  } finally {
    dispose();
  }
  assert.deepEqual(cleanups.sort(), ["Boom", "Keep", "Recovered", "Transient"]);
});

test("keyed For index reads inside Canvas paint callbacks do not trigger DrawSideEffect", async () => {
  const [items, setItems] = createSignal([{ id: 1 }, { id: 2 }]);
  const painted: number[] = [];
  const drawErrors: unknown[] = [];
  await screen.mount(() => (
    <View style={{ flexDirection: "row" }}>
      <For each={items()}>
        {(_item, index) => (
          <View
            style={{ width: 20, height: 20 }}
            ref={node => {
              if (!node) return;
              scene.bindCanvas(
                node,
                ctx => {
                  const current = index();
                  painted.push(current);
                  ctx.fillRect(0, 0, current + 1, 10);
                },
                err => drawErrors.push(err),
              );
            }}
          />
        )}
      </For>
    </View>
  ));
  await screen.advanceFrames(2);
  assert.deepEqual(drawErrors, []);
  assert.deepEqual(painted, [0, 1]);
  painted.length = 0;
  setItems(list => [list[1]!, list[0]!]);
  await screen.advanceFrames(2);
  assert.deepEqual(drawErrors, []);
  assert.deepEqual([...painted].sort((a, b) => a - b), [0, 1]);
});

test("removeNode, createSlot, and Portal teardown tolerate pre-retired native handles", async () => {
  const [open, setOpen] = createSignal(true);
  let portalChild = 0;
  await screen.mount(() => (
    <View>
      {open() && (
        <Portal>
          <View ref={node => { portalChild = node ?? 0; }} style={{ width: 10, height: 10 }} />
        </Portal>
      )}
    </View>
  ));
  assert.ok(portalChild && scene.hasNode(portalChild));
  const layer = scene.parent(portalChild);
  assert.ok(layer && scene.hasNode(layer));
  // Pre-retire the Portal layer externally before Portal unmounts.
  scene.remove(scene.parent(layer), layer);
  scene.discard(layer);
  assert.equal(scene.hasNode(layer), false);
  setOpen(false);
  await screen.advanceFrames(1);
  // Pre-retired handle cleanup via removeNode and createSlot must not throw.
  removeNode(layer);

  let disposedSlotCleanup = false;
  const parent = scene.createElement("view");
  const slot = createSlot(
    "item",
    0,
    item => {
      onCleanup(() => { disposedSlotCleanup = true; });
      return <Text>{item()}</Text>;
    },
  );
  slot.attach(parent, 0);
  scene.remove(parent, slot.node);
  scene.discard(slot.node);
  assert.equal(scene.hasNode(slot.node), false);
  slot.detach();
  slot.discard();
  assert.equal(disposedSlotCleanup, true);
  scene.discard(parent);
});

import { assert, screen, test } from "impasto:test";
import { readText } from "impasto:test/fixtures";
import { createContext, createSignal, getOwner, runWithOwner, Show, useContext } from "solid-js";
import { Portal, PortalParentContext, scene, Text, type NodeHandle } from "@impasto/solid-renderer";
import { Dialog, Popover } from "./index.tsx";
import { View } from "./View.tsx";

function source(name: string): string {
  return readText(`./${name}`);
}

const dialog = source("Dialog.tsx");
const sheet = source("Sheet.tsx");
const toast = source("Toast.tsx");
const button = source("Button.tsx");

assert.equal(dialog.includes("setAlign("), false);

assert.equal(sheet.includes("setAlign("), false);

assert.equal(toast.includes("setAlign("), false);
assert.ok(toast.includes('position: "absolute"'));
assert.ok(button.includes("minTarget(size(), density) * textScale"));

test("a portal retains its context and revokes descendant refs on removal", async () => {
  const Theme = createContext("fallback");
  const [open, setOpen] = createSignal(true);
  let current: number | null = null;
  function Message() {
    const value = useContext(Theme);
    return (
      <Text
        ref={(node) => {
          current = node;
        }}
      >
        {value}
      </Text>
    );
  }
  await screen.mount(() => (
    <Theme value="inside">
      <View>
        <Portal when={open()}>
          <Message />
        </Portal>
      </View>
    </Theme>
  ));
  await screen.advanceFrames();
  assert.equal(await screen.byText("inside"), current);
  setOpen(false);
  await screen.advanceFrames();
  assert.equal(current, null);
  assert.equal((await screen.nodes("", "inside")).length, 0);
});

test("dialog scrim and panel center in the viewport and an explicit portal target", async () => {
  await screen.viewport(360, 640);
  const [target, setTarget] = createSignal<NodeHandle | null>(null);
  const [targeted, useTarget] = createSignal(false);
  const [portalParent, setPortalParent] = createSignal<NodeHandle | null>(null);
  let panel = 0;
  const dialog = () => <Dialog open ref={node => { panel = node ?? 0; }} onClose={() => {}}
    style={{ width: 160, height: 100 }} title="Panel" />;
  await screen.mount(() => <View style={{ flex: 1 }}>
    <View ref={setTarget} style={{ position: "absolute", left: 40, top: 60, width: 240, height: 340 }} />
    <Show when={targeted() && target()} fallback={dialog()}>
      <Portal target={target() ?? undefined}>
        <View ref={setPortalParent} style={{ width: "100%", height: "100%" }}>
          <PortalParentContext value={portalParent}>{dialog()}</PortalParentContext>
        </View>
      </Portal>
    </Show>
  </View>);
  const check = (x: number, y: number, w: number, h: number) => {
    const bounds = scene.sceneRect(panel);
    const scrim = scene.sceneRect(scene.parent(panel));
    for (const [actual, expected] of [
      [scrim.x, x], [scrim.y, y], [scrim.w, w], [scrim.h, h],
      [bounds.x + bounds.w / 2, x + w / 2], [bounds.y + bounds.h / 2, y + h / 2],
    ] as const) assert.ok(Math.abs(actual - expected) <= 1, JSON.stringify({ bounds, scrim, actual, expected }));
  };
  check(0, 0, 360, 640);
  await screen.viewport(500, 700);
  await screen.advanceFrames();
  check(0, 0, 500, 700);
  useTarget(true);
  await screen.advanceFrames();
  check(40, 60, 240, 340);
});


test("Popover deduplicates repeated refs and clears keymaps and anchors on release", async () => {
  const refs: (NodeHandle | null)[] = [];
  const anchors: [NodeHandle, boolean][] = [];
  const bound: number[] = [];
  const released: number[] = [];
  const bindKeymap = scene.bindKeymap;
  const unbindKeymap = scene.unbindKeymap;
  const setAnchor = scene.setAnchor;
  const [anchorNode, setAnchorNode] = createSignal(0);
  let first = 0;
  let second = 0;
  let update = (_node: NodeHandle | null) => {};
  scene.bindKeymap = (node, keys, callback) => {
    const keymap = bindKeymap(node, keys, callback);
    if (node === anchorNode()) bound.push(keymap);
    return keymap;
  };
  scene.unbindKeymap = id => {
    if (bound.includes(id)) released.push(id);
    return unbindKeymap(id);
  };
  scene.setAnchor = (node, spec) => {
    if (node === first || node === second) anchors.push([node, spec !== null]);
    setAnchor(node, spec);
  };
  try {
    await screen.mount(() => <View>
      <View ref={node => setAnchorNode(node ?? 0)} style={{ width: 30, height: 20 }} />
      <Popover open anchor={anchorNode()} focusOnOpen={false}
        onClose={() => {}} ref={node => refs.push(node)}
        asChild={({ ref }) => {
          const owner = getOwner();
          update = node => runWithOwner(owner, () => ref(node));
          return <View>
            <View ref={node => { if (node) { first = node; update(node); update(node); } }} />
            <View ref={node => { if (node) second = node; }} />
          </View>;
        }}
      />
    </View>);
    assert.ok(first && second);
    assert.deepEqual(refs, [first]);
    assert.deepEqual(anchors, [[first, true]]);
    update(second);
    update(second);
    assert.deepEqual(refs, [first, null, second]);
    assert.deepEqual(anchors, [[first, true], [first, false], [second, true]]);
    update(null);
    update(null);
    assert.deepEqual(refs, [first, null, second, null]);
    assert.deepEqual(anchors, [[first, true], [first, false], [second, true], [second, false]]);
    assert.equal(bound.length, 2);
    assert.deepEqual(released, bound);
  } finally {
    scene.setAnchor = setAnchor;
    scene.bindKeymap = bindKeymap;
    scene.unbindKeymap = unbindKeymap;
  }
});

test("Popover rebinds its anchor keymap when props.anchor swaps on an open panel", async () => {
  const events: Array<["bind" | "unbind", number, number]> = [];
  const bindKeymap = scene.bindKeymap;
  const unbindKeymap = scene.unbindKeymap;
  const keymapNodes = new Map<number, number>();
  const [open, setOpen] = createSignal(true);
  const [anchor, setAnchor] = createSignal<NodeHandle>(0);
  let anchorA = 0;
  let anchorB = 0;
  scene.bindKeymap = (node, keys, callback) => {
    const id = bindKeymap(node, keys, callback);
    if (node === anchorA || node === anchorB) {
      keymapNodes.set(id, node);
      events.push(["bind", node, id]);
    }
    return id;
  };
  scene.unbindKeymap = id => {
    const node = keymapNodes.get(id);
    if (node !== undefined) {
      keymapNodes.delete(id);
      events.push(["unbind", node, id]);
    }
    return unbindKeymap(id);
  };
  try {
    await screen.mount(() => (
      <View>
        <View ref={node => { anchorA = node ?? 0; setAnchor(node ?? 0); }} style={{ width: 30, height: 20 }} />
        <View ref={node => { anchorB = node ?? 0; }} style={{ width: 30, height: 20 }} />
        <Popover open={open()} anchor={anchor()} focusOnOpen={false} onClose={() => {}}>
          <Text>Menu</Text>
        </Popover>
      </View>
    ));
    await screen.advanceFrames(1);
    assert.ok(anchorA && anchorB);
    assert.equal(events.length, 1);
    assert.equal(events[0]![0], "bind");
    assert.equal(events[0]![1], anchorA);

    setAnchor(anchorB);
    await screen.advanceFrames(1);
    assert.equal(events.length, 3);
    assert.deepEqual(
      events.slice(1).map(([kind, node]) => [kind, node]),
      [["unbind", anchorA], ["bind", anchorB]],
    );

    setOpen(false);
    await screen.advanceFrames(1);
    assert.equal(events.length, 4);
    assert.deepEqual(events[3]!.slice(0, 2), ["unbind", anchorB]);
  } finally {
    scene.bindKeymap = bindKeymap;
    scene.unbindKeymap = unbindKeymap;
  }
});

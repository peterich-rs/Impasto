import { assert, screen, test } from "impasto:test";
import { readText } from "impasto:test/fixtures";
import { createContext, createSignal, Show, useContext } from "solid-js";
import { Portal, PortalParentContext, scene, Text, type NodeHandle } from "@impasto/solid-renderer";
import { Dialog } from "./index.tsx";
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

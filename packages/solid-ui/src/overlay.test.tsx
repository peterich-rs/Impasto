import { assert, screen, test } from "impasto:test";
import { readText } from "impasto:test/fixtures";
import { createContext, createSignal, useContext } from "solid-js";
import { Portal, Text } from "@impasto/solid-renderer";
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
assert.ok(toast.includes('alignItems: "end"'));
assert.ok(button.includes("minTarget(size(), theme().density) * scale()"));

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

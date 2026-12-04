import { assert, fire, screen, test } from "impasto:test";
import { View } from "@impasto/solid-ui";
import { DevtoolsLayer } from "./layer.tsx";
import { setPageOpen, store } from "./store.ts";

test("in-app devtools exposes tabs and closes from Inspector or Back", async () => {
  await screen.viewport(360, 640);
  await screen.mount(() => <View style={{ flex: 1 }}><DevtoolsLayer launcher={false} /></View>);
  setPageOpen(true);
  await screen.advanceFrames();
  assert.equal((await screen.nodes("tab")).length, 7);
  await fire.click(await screen.byRole("tab", { name: "检查" }));
  await screen.byRole("button", { name: "树" });
  await fire.click(await screen.byRole("button", { name: "关闭调试面板" }));
  await screen.advanceFrames();
  assert.equal(store.pageOpen(), false, "Close dismisses Inspector");
  setPageOpen(true);
  await screen.advanceFrames();
  await fire.back("start");
  assert.equal(await fire.back(), true);
  await screen.advanceFrames();
  assert.equal(store.pageOpen(), false, "Back dismisses the reopened panel");
});

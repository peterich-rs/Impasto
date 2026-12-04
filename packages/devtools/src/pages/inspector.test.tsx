import { assert, fire, screen, test } from "impasto:test";
import { scene } from "@impasto/solid-renderer";
import { View } from "@impasto/solid-ui";
import { frameListenerCount } from "../../../solid-renderer/runtime/frames.ts";
import { InspectorPage } from "./inspector.tsx";

test("two inspector picks release their frame callbacks", async () => {
  await screen.mount(() => <View style={{ flex: 1 }}><InspectorPage /></View>);
  await screen.byRole("button", { name: "树" });
  const count = frameListenerCount();
  for (let turn = 0; turn < 2; turn++) {
    await fire.click(await screen.byRole("button", { name: "选点" }));
    assert.equal(frameListenerCount(), count + 1);
    const point = { x: 12.5, y: 48.25 };
    await fire.pointer("down", point);
    await fire.pointer("up", point);
    await screen.advanceFrames();
    assert.equal(frameListenerCount(), count);
    await screen.byRole("button", { name: "选点" });
    assert.deepEqual(JSON.parse(scene.debugProbe(point.x, point.y) ?? "{}").point, point);
  }
});

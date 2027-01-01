import { View } from "impasto";
import { debug } from "impasto/debug";
import { assert, fire, screen, test } from "impasto:test";

import { InspectorPage } from "./inspector.tsx";

test("the inspector can finish two successive picks", async () => {
  await screen.mount(() => <View style={{ flex: 1 }}><InspectorPage /></View>);
  await screen.byRole("button", { name: "树" });
  for (let turn = 0; turn < 2; turn++) {
    await fire.click(await screen.byRole("button", { name: "选点" }));
    const point = { x: 12.5, y: 48.25 };
    await fire.pointer("down", point);
    await fire.pointer("up", point);
    await screen.advanceFrames();
    await screen.byRole("button", { name: "选点" });
    assert.deepEqual(JSON.parse(debug.probe(point.x, point.y) ?? "{}").point, point);
  }
});

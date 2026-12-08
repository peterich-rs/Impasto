import { assert, screen, test } from "impasto:test";
import { openStore } from "@app/order";

test("opens and queries the application's linked Rust resource", async () => {
  const store = await openStore();
  try {
    assert.deepEqual(await store.query(), [{ id: "order-1", totalCents: 2599 }]);
  } finally {
    store.close();
  }
});


test("mounts the linked order store in the app", async () => {
  await import("../src/main.tsx");
  await screen.viewport(360, 640);
  await screen.advanceFrames(16);
  const label = "1 order · order-1 · 2599¢";
  const nodes = await screen.nodes("text");
  assert.ok(nodes.some(node => node.label === label), JSON.stringify(nodes.map(node => node.label)));
});

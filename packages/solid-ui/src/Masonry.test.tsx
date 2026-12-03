import { assert, screen, test } from "impasto:test";
import { scene } from "@impasto/solid-renderer";
import { createSignal } from "solid-js";
import { Masonry, View } from "./index.tsx";

test("Masonry positions absolute children, clamps columns, and retains layout across visibility changes", async () => {
  const [columns, setColumns] = createSignal(2);
  const [visible, setVisible] = createSignal(true);
  let masonry = 0;
  let first = 0;
  let second = 0;
  let badge = 0;
  await screen.mount(() => (
    <Masonry columns={columns()} ref={node => { masonry = node ?? 0; }}
      style={{ display: visible() ? "flex" : "none", width: 128, height: 100 }}>
      <View ref={node => { first = node ?? 0; }} style={{ height: 26 }} />
      <View ref={node => { second = node ?? 0; }} style={{ height: 20 }} />
      <View ref={node => { badge = node ?? 0; }}
        style={{ position: "absolute", left: 7, top: 9, width: 31, height: 17 }} />
    </Masonry>
  ));
  const origin = scene.rect(masonry);
  const rect = scene.rect(badge);
  assert.deepEqual([rect.x - origin.x, rect.y - origin.y, rect.w, rect.h], [7, 9, 31, 17]);
  assert.equal(scene.rect(second).x - origin.x, 64);
  assert.throws(() => scene.setLayoutSpec!(masonry, { kind: "masonry", columns: 2 ** 32 + 1 }), RangeError);

  setColumns(1000);
  await screen.advanceFrames();
  assert.equal(scene.rect(first).w, 2);
  setColumns(NaN);
  await screen.advanceFrames();
  assert.equal(scene.rect(first).w, 128);
  assert.equal(scene.rect(second).y - scene.rect(first).y, 26);

  setColumns(2);
  setVisible(false);
  await screen.advanceFrames();
  setVisible(true);
  await screen.advanceFrames();
  assert.equal(scene.rect(second).x - scene.rect(masonry).x, 64);
  assert.equal(scene.rect(badge).w, 31);
});

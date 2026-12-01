import { assert, test } from "impasto:test";
import { mapPreviewPointToFrameUv as map } from "../src/geometry";

test("two previews map their corners to different pixels of the same sensor", () => {
  const frame = { width: 160, height: 80, pixelAspectRatio: 1 };
  const square = { width: 80, height: 80 };
  assert.deepEqual(map(square, frame, "cover", { x: 0, y: 0 }), { u: 0.25, v: 0 });
  assert.deepEqual(map(square, frame, "cover", { x: 80, y: 80 }), { u: 0.75, v: 1 });
  assert.deepEqual(map(frame, frame, "cover", { x: 0, y: 0 }), { u: 0, v: 0 });
  assert.equal(map(square, frame, "contain", { x: 0, y: 0 }), null);
  assert.deepEqual(map(square, frame, "contain", { x: 0, y: 20 }), { u: 0, v: 0 });
});

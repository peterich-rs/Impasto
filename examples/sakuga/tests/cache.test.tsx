import { assert, test } from "impasto:test";
import type { OffscreenCanvas } from "impasto";
import {
  MAX_BAKED_WORDS,
  MAX_HALFTONE_TILES,
  OffscreenLruCache,
  SAKUGA_WORD_NAMES,
  TOGGLE_SPRITE_SHEET,
  TOGGLE_SPRITE_SHEET_URI,
} from "@impasto/sakuga";
import { SAKUGA_WORDS } from "@impasto/sakuga/words";

function fakeCanvas(id: string, disposed: string[]): OffscreenCanvas {
  return {
    width: 16,
    height: 16,
    getContext() {
      throw new Error("unused");
    },
    commit() {},
    dispose() {
      disposed.push(id);
    },
  } as unknown as OffscreenCanvas;
}

test("OffscreenLruCache evicts least-recently-used entries and disposes them", () => {
  const disposed: string[] = [];
  const cache = new OffscreenLruCache<string>(2);
  const a = fakeCanvas("a", disposed);
  const b = fakeCanvas("b", disposed);
  const c = fakeCanvas("c", disposed);
  const b2 = fakeCanvas("b2", disposed);

  cache.set("a", a);
  cache.set("b", b);
  // Touch "a" so "b" becomes the LRU entry.
  assert.equal(cache.get("a"), a);

  cache.set("c", c);
  assert.equal(cache.size, 2);
  assert.equal(cache.get("b"), undefined);
  assert.deepEqual(disposed, ["b"]);

  // Replacing an existing key disposes the replaced canvas.
  cache.set("c", b2);
  assert.equal(cache.size, 2);
  assert.deepEqual(disposed, ["b", "c"]);

  // Clearing disposes every remaining canvas.
  cache.clear();
  assert.equal(cache.size, 0);
  assert.deepEqual(disposed, ["b", "c", "a", "b2"]);
  assert.equal(MAX_BAKED_WORDS, 32);
  assert.equal(MAX_HALFTONE_TILES, 16);
});

test("sakuga toggle sheet uses external asset URI and words subpath exports word vectors", () => {
  assert.equal(TOGGLE_SPRITE_SHEET_URI, "asset:toggle-frames.webp");
  assert.equal(TOGGLE_SPRITE_SHEET.uri, TOGGLE_SPRITE_SHEET_URI);
  assert.equal(TOGGLE_SPRITE_SHEET.width, 2400);
  assert.equal(TOGGLE_SPRITE_SHEET.height, 1950);
  assert.ok(!TOGGLE_SPRITE_SHEET_URI.startsWith("data:"));

  for (const name of SAKUGA_WORD_NAMES) {
    assert.ok(Array.isArray(SAKUGA_WORDS[name]));
  }
});

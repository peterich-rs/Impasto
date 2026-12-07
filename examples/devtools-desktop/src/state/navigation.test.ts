import { assert, test } from "impasto:test";

import { navigation, parsePage, type NavigationIntent } from "./navigation";

test("parsePage normalizes aliases and rejects unknown pages", () => {
  assert.equal(parsePage("frame"), "frame");
  assert.equal(parsePage("frames"), "frame");
  assert.equal(parsePage("  VIEWS "), "view");
  assert.equal(parsePage("overview"), "overview");
  assert.equal(parsePage("network"), "network");
  assert.equal(parsePage("unknown"), undefined);
  assert.equal(parsePage(""), undefined);
  assert.equal(parsePage(null), undefined);
});

test("navigation records history and steps back and forward", () => {
  const seen: NavigationIntent[] = [];
  const nav = navigation(intent => seen.push(intent), { kind: "frame" });

  assert.deepEqual(nav.position(), { index: 0, total: 1 });

  nav.go({ kind: "view", nodeId: "42", highlight: true });
  nav.go({ kind: "network", token: "7" });
  assert.deepEqual(nav.position(), { index: 2, total: 3 });

  nav.step(-1);
  assert.deepEqual(nav.position(), { index: 1, total: 3 });
  assert.deepEqual(seen.at(-1), { kind: "view", nodeId: "42", highlight: true });

  nav.step(1);
  assert.deepEqual(nav.position(), { index: 2, total: 3 });
  assert.deepEqual(seen.at(-1), { kind: "network", token: "7" });
});

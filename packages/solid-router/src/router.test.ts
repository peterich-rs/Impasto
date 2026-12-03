import { advanceFrames, assert, fire, test } from "impasto:test";
import { createRoot } from "solid-js";
import { onBack } from "@impasto/solid-renderer";
import { createRouter, type RouteDef } from "./stack.ts";

const page = () => 0 as never;
const defs: RouteDef[] = [
  { path: "/schedule", component: page },
  { path: "/nav/:depth", component: page },
  { path: "/list", component: page },
  { path: "/files/*", component: page },
];

test("route restoration, predictive back and stack races", async () => {
  const saved = new Map([["routes", '{"v":2,"stack":["/schedule","/nav/2"]}']]);
  const restore = {
    key: "routes",
    get: (key: string) => saved.get(key) ?? null,
    set: (key: string, value: string | null) => {
      if (value === null) saved.delete(key);
      else saved.set(key, value);
    },
  };
  const { router, dispose } = createRoot(dispose => ({
    router: createRouter(defs, { restoration: restore, linking: false }),
    dispose,
  }));
  assert.deepEqual(router.stack().map(entry => entry.path), ["/schedule", "/nav/2"]);
  await fire.back("start", 1);
  await fire.back("progress", 0.5);
  assert.equal(router.backPreview()?.progress, 0.5);
  assert.equal(router.backPreview()?.fromRight, true);
  await fire.back("cancel");
  assert.equal(router.backPreview(), null);
  assert.equal(saved.get("routes"), '{"v":2,"stack":["/schedule","/nav/2"]}');
  await fire.back("start");
  assert.equal(await fire.back(), true);
  assert.equal(router.stack().at(-1)?.phase, "exit");
  assert.equal(saved.get("routes"), '{"v":2,"stack":["/schedule"]}');
  dispose();

  const calls: number[] = [];
  const high = onBack(300, () => { calls.push(300); return false; });
  const low = onBack(100, () => { calls.push(100); return true; });
  await fire.back("start");
  assert.equal(await fire.back(), true);
  assert.deepEqual(calls, [300, 100]);
  low();
  high();

  // complete() must not overwrite a push that landed in the same flush.
  {
    const race = createRouter(defs, { initial: "/schedule", linking: false });
    assert.equal(await race.push("/nav/1"), "committed");
    await advanceFrames();
    const covered = race.stack()[0];
    assert.ok(covered);
    race.complete(covered);
    assert.equal(await race.push("/list"), "committed");
    await advanceFrames();
    assert.equal(race.stack().at(-1)?.path, "/list");
    assert.equal(race.stack().length, 3);
  }

  {
    const race = createRouter(defs, { initial: "/schedule", linking: false });
    assert.equal(await race.push("/nav/1"), "committed");
    await advanceFrames();
    const entering = race.stack().at(-1);
    assert.ok(entering);
    assert.equal(await race.pop(), "committed");
    await advanceFrames();
    const first = race.stack().at(-1);
    assert.ok(first);
    assert.equal(first.phase, "exit");
    race.complete(entering);
    await advanceFrames();
    assert.equal(race.stack().at(-1), first);
    assert.equal(await race.push("/nav/2"), "committed");
    await advanceFrames();
    assert.equal(await race.push("/nav/2"), "blocked");
    race.complete(first);
    await advanceFrames();
    assert.deepEqual(race.stack().map((entry) => entry.path), ["/schedule", "/nav/2"]);
    assert.equal(await race.pop(), "committed");
    await advanceFrames();
    const second = race.stack().at(-1);
    assert.ok(second);
    race.complete(second);
    await advanceFrames();
    assert.deepEqual(race.stack().map((entry) => entry.path), ["/schedule"]);
  }

  {
    const race = createRouter(defs, { initial: "/schedule", linking: false });
    assert.equal(await race.replace("/list"), "committed");
    assert.equal(await race.pop(), "blocked", "the retiring root is out of history");
    assert.equal(await race.push("/nav/1"), "committed");
    assert.equal(await race.push("/nav/2"), "committed");
    assert.equal(await race.popTo("/list"), "committed");
    await advanceFrames();
    assert.deepEqual(race.stack().map(({ path, phase }) => [path, phase]), [
      ["/list", "live"],
      ["/nav/1", "exit"],
      ["/nav/2", "exit"],
    ]);
    for (const entry of race.stack().slice(1)) race.complete(entry);
    await advanceFrames();
    assert.equal(race.depth(), 1);
  }
});

test("tab switches restore route identity and evict the least recent inactive branch", async () => {
  const { router, dispose } = createRoot(dispose => ({
    router: createRouter(defs, {
      linking: false,
      tabs: {
        initial: "schedule",
        branches: { schedule: "/schedule", list: "/list", files: "/files/root" },
        maxRetained: 1,
      },
    }),
    dispose,
  }));
  const tabs = router.tabs!;
  assert.equal(await router.push("/nav/2"), "committed");
  await advanceFrames();
  const detail = router.stack().at(-1)!;
  assert.ok(tabs.select("list"));
  await advanceFrames();
  const list = router.stack()[0]!;
  assert.ok(router.retainedStack!().some(entry => entry.key === detail.key));
  assert.ok(tabs.select("schedule"));
  await advanceFrames();
  assert.equal(router.stack().at(-1)?.key, detail.key);
  assert.equal(router.stack().at(-1)?.params.depth, "2");
  assert.ok(tabs.select("files"));
  await advanceFrames();
  assert.equal(router.retainedStack!().some(entry => entry.key === list.key), false);
  assert.equal(tabs.select("invalid"), false);
  assert.equal(tabs.active(), "files");
  assert.ok(tabs.select("list"));
  await advanceFrames();
  assert.ok(router.stack()[0]?.key !== list.key);
  dispose();
});

test("an async guard cannot commit after a newer navigation", async () => {
  let permit = () => {};
  const { router, dispose } = createRoot(dispose => ({
    router: createRouter([
      ...defs,
      { path: "/protected", component: page, beforeEnter: () => new Promise<void>(resolve => { permit = resolve; }) },
    ], { initial: "/schedule", linking: false }),
    dispose,
  }));
  const waiting = router.navigate({ type: "push", path: "/protected" });
  assert.equal(await router.replace("/nav/2?label=a&label=b#row"), "committed");
  permit();
  assert.equal(await waiting, "superseded");
  assert.equal(router.stack().at(-1)?.url, "/nav/2?label=a&label=b#row");
  assert.deepEqual(router.stack().at(-1)?.location.getAll("label"), ["a", "b"]);
  dispose();
});

function restoreTabRouter(initial: string, saved: unknown) {
  let stored = JSON.stringify(saved);
  return createRoot(dispose => ({
    router: createRouter(defs, {
      linking: false,
      tabs: { initial, branches: { schedule: "/schedule", list: "/list", files: "/files/root" } },
      restoration: {
        key: "routes",
        get: () => stored,
        set: (_, value) => { stored = value ?? ""; },
      },
    }),
    saved: () => JSON.parse(stored),
    dispose,
  }));
}

test("restores v2 tab stacks and drops unknown tab or legacy payload shapes", async () => {
  const { router, saved, dispose } = restoreTabRouter("schedule", {
    v: 2,
    activeTab: "list",
    stacks: { list: ["/list", "/nav/2"], unknown: ["/schedule"] },
  });
  await advanceFrames();
  assert.equal(router.tabs?.active(), "list");
  assert.deepEqual(saved(), { v: 2, activeTab: "list", stacks: { list: ["/list", "/nav/2"] } });
  assert.ok(router.tabs?.select("schedule"));
  await advanceFrames();
  assert.deepEqual(router.stack().map(entry => entry.path), ["/schedule"]);
  assert.deepEqual(saved().stacks, { list: ["/list", "/nav/2"], schedule: ["/schedule"] });
  dispose();

  const legacy = restoreTabRouter("schedule", [1, "/list", "/nav/2"]);
  assert.equal(legacy.router.tabs?.active(), "schedule");
  assert.deepEqual(legacy.router.stack().map(entry => entry.path), ["/schedule"]);
  legacy.dispose();
});

test("invalid v2 activeTab promotes the preferred or first valid restored branch instead of dropping it", async () => {
  const stacks = { files: ["/files/root", "/nav/3"], list: ["/list", "/nav/2"], schedule: [] };
  for (const [preferred, expected] of [["files", "files"], ["schedule", "list"]] as const) {
    const { router, saved, dispose } = restoreTabRouter(preferred, { v: 2, activeTab: "unknown", stacks });
    await advanceFrames();
    assert.equal(router.tabs?.active(), expected);
    assert.deepEqual(router.stack().map(entry => entry.path), stacks[expected]);
    assert.deepEqual(saved().stacks, { files: stacks.files, list: stacks.list });
    dispose();
  }
});

test("invalid tabOptions.initial falls back to first declared tab", () => {
  const { router, dispose } = restoreTabRouter("missing", null);
  assert.equal(router.tabs?.active(), "schedule");
  assert.equal(router.stack()[0]?.path, "/schedule");
  dispose();
});

test("redirect preserves push and reset intent semantics in async navigation", async () => {
  for (const method of ["navigate", "shortcut"] as const) {
    const router = createRouter([
      ...defs, { path: "/guard", component: page, beforeEnter: () => "/list" },
    ], { initial: "/schedule", linking: false });
    if (method === "navigate") assert.equal(await router.navigate({ type: "push", path: "/guard" }), "committed");
    else assert.equal(await router.push("/guard"), "committed");
    assert.deepEqual(router.stack().map(entry => entry.path), ["/schedule", "/list"]);
    if (method === "navigate") assert.equal(await router.navigate({ type: "reset", path: "/guard" }), "committed");
    else assert.equal(await router.reset("/guard"), "committed");
    assert.deepEqual(router.stack().map(entry => entry.path), ["/list"]);
  }
});

test("async pop during exit transition returns blocked instead of committed", async () => {
  let guardCalls = 0;
  const router = createRouter([
    ...defs.filter(route => route.path !== "/list"),
    { path: "/list", component: page, beforeLeave: () => { guardCalls++; } },
  ], { initial: "/schedule", linking: false });
  assert.equal(await router.push("/list"), "committed");
  assert.equal(await router.push("/nav/2"), "committed");
  guardCalls = 0;
  assert.equal(await router.navigate({ type: "pop" }), "committed");
  const exiting = router.stack().at(-1)!;
  assert.equal(exiting.phase, "exit");
  assert.equal(await router.navigate({ type: "pop" }), "blocked");
  assert.equal(guardCalls, 0);
  assert.equal(await router.pop(), "blocked");
  assert.equal(router.stack().at(-1), exiting);
  router.complete(exiting);
  assert.equal(await router.navigate({ type: "pop" }), "committed");
  assert.equal(guardCalls, 1);
});

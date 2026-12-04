import { assert, test } from "impasto:test";

import {
  bindLayoutScheduler,
  bindLayouts,
  flushLayoutBridge,
  frameListenerCount,
  layoutListenerCount,
  onFrame,
  onLayout,
  runFrames,
  runLayouts,
} from "./frames.ts";

const baseline = frameListenerCount();
const stops: Array<() => void> = [];
for (let index = 0; index < 1000; index += 1) {
  stops.push(onFrame(() => {}));
}
assert.equal(frameListenerCount(), baseline + 1000);
for (const stop of stops) {
  stop();
}
assert.equal(frameListenerCount(), baseline);

onFrame(() => {
  throw new Error("tick");
});
assert.equal(frameListenerCount(), baseline + 1);
assert.throws(() => runFrames(0, 16), /tick/);
assert.equal(frameListenerCount(), baseline);

const layoutBaseline = layoutListenerCount();
const stopLayout = onLayout(() => {
  throw new Error("layout");
});
assert.equal(layoutListenerCount(), layoutBaseline + 1);
stopLayout();
assert.equal(layoutListenerCount(), layoutBaseline);
onLayout(() => {
  throw new Error("layout");
});
assert.throws(() => runLayouts(), /layout/);
assert.equal(layoutListenerCount(), layoutBaseline);

test("layout subscriptions coalesce node watches and switch to and from a wildcard", () => {
  let pending: (() => void) | undefined;
  const registrations: (readonly number[] | "all" | "none")[] = [];
  bindLayoutScheduler(flush => { pending = flush; });
  bindLayouts((callback, nodes) => registrations.push(callback ? nodes ?? "all" : "none"));
  const flush = () => {
    const sync = pending;
    pending = undefined;
    sync?.();
  };
  const remove = Array.from({ length: 100 }, (_, index) => onLayout(() => {}, [index + 1, index + 1]));
  assert.equal(registrations.length, 0);
  flush();
  assert.equal(registrations.length, 1);
  assert.equal((registrations[0] as readonly number[]).length, 100);

  const stopWildcard = onLayout(() => {});
  const stopShared = onLayout(() => {}, [1]);
  flush();
  assert.equal(registrations.at(-1), "all");
  for (const stop of remove) stop();
  flush();
  assert.equal(registrations.length, 2);
  stopWildcard();
  flush();
  assert.equal(JSON.stringify(registrations.at(-1)), "[1]");
  stopShared();
  flush();
  assert.equal(registrations.at(-1), "none");
  bindLayoutScheduler(undefined);
});

test("layout bridge preserves dirty state and mode when registration throws", () => {
  let pending: (() => void) | undefined;
  let shouldThrow = true;
  const registrations: (readonly number[] | "all" | "none")[] = [];
  bindLayoutScheduler(flush => { pending = flush; });
  bindLayouts((callback, nodes) => {
    if (callback && shouldThrow) {
      shouldThrow = false;
      throw new Error("bridge busy");
    }
    registrations.push(callback ? nodes ?? "all" : "none");
  });
  const flush = () => {
    const sync = pending;
    pending = undefined;
    sync?.();
  };
  const stop = onLayout(() => {}, [42]);
  assert.throws(() => flush(), /bridge busy/);
  assert.equal(registrations.length, 0);
  // Dirty flag and mode stay intact, so retrying the same flush registers [42].
  flushLayoutBridge();
  assert.equal(JSON.stringify(registrations.at(-1)), "[42]");
  stop();
  flush();
  assert.equal(registrations.at(-1), "none");
  bindLayoutScheduler(undefined);
});

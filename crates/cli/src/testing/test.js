import { mount, signal } from "impasto";
import { debug } from "impasto/debug";
import { command, filter, report } from "impasto:test/driver";

const cases = [];
let scope = "";
let content;

report("start");
Promise.resolve().then(async () => {
  const pattern = filter();
  try {
    for (const [name, run] of cases) {
      if (pattern !== null && !name.includes(pattern)) continue;
      report("case", name);
      await advanceFrames(1);
      await run();
      if (content) {
        content.set(null);
        await advanceFrames(1);
      }
      await command("clockReset");
      report("pass");
    }
    report("done");
  } catch (error) {
    report("fail", [String(error), error?.stack].filter(Boolean).join("\n"));
  }
});

export function test(name, run) {
  cases.push([scope + name, run]);
}

export function describe(name, register) {
  const previous = scope;
  scope += name + " / ";
  try {
    register();
  } finally {
    scope = previous;
  }
}

export function expect(actual) {
  function check(ok, expected) {
    if (!ok) throw new Error(`Expected ${JSON.stringify(actual)} ${expected}`);
  }
  return {
    toBe(expected) { check(Object.is(actual, expected), `to be ${JSON.stringify(expected)}`); },
    toEqual(expected) { check(equal(actual, expected), `to equal ${JSON.stringify(expected)}`); },
    toBeTruthy() { check(Boolean(actual), "to be truthy"); },
    toBeFalsy() { check(!actual, "to be falsy"); },
    toBeLessThan(expected) { check(actual < expected, `to be less than ${expected}`); },
    toBeGreaterThan(expected) { check(actual > expected, `to be greater than ${expected}`); },
    toBeVisible() {
      const rect = screen.rect(actual);
      check(rect !== null && rect.width > 0 && rect.height > 0, "to be visible");
    },
  };
}

export const assert = {
  fail(message = "Assertion failed") { throw new Error(message); },
  ok(value, message) { if (!value) assert.fail(message ?? `Expected a truthy value, got ${value}`); },
  equal(actual, expected, message) {
    if (!Object.is(actual, expected)) assert.fail(message ?? `Expected ${String(expected)}, got ${String(actual)}`);
  },
  notEqual(actual, expected, message) {
    if (Object.is(actual, expected)) assert.fail(message ?? `Expected a value different from ${String(expected)}`);
  },
  deepEqual(actual, expected, message) {
    if (!equal(actual, expected)) assert.fail(message ?? `Expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
  },
  match(actual, pattern, message) { assert.ok(pattern.test(actual), message ?? `Expected ${actual} to match ${pattern}`); },
  doesNotMatch(actual, pattern, message) { assert.ok(!pattern.test(actual), message ?? `Unexpected match for ${pattern}`); },
  throws(work, expected) {
    try { work(); } catch (error) {
      checkError(error, expected);
      return;
    }
    assert.fail("Expected an exception");
  },
  async rejects(work, expected) {
    try { await (typeof work === "function" ? work() : work); } catch (error) {
      checkError(error, expected);
      return;
    }
    assert.fail("Expected a rejection");
  },
  doesNotThrow(work) { work(); },
};

function checkError(error, expected) {
  if (!expected) return;
  if (expected instanceof RegExp) assert.match(String(error), expected);
  else if (expected === Error || expected.prototype instanceof Error) assert.ok(error instanceof expected);
  else assert.ok(expected(error), `Unexpected exception: ${error}`);
}

function equal(left, right, seen = new Map()) {
  if (Object.is(left, right)) return true;
  if (!left || !right || typeof left !== "object" || typeof right !== "object") return false;
  if (Object.getPrototypeOf(left) !== Object.getPrototypeOf(right)) return false;
  if (seen.has(left)) return seen.get(left) === right;
  if (left instanceof Date) return Object.is(left.getTime(), right.getTime());
  if (left instanceof RegExp) return left.source === right.source && left.flags === right.flags;
  if (left instanceof ArrayBuffer) {
    if (left.byteLength !== right.byteLength) return false;
    const a = new Uint8Array(left);
    const b = new Uint8Array(right);
    for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
    return true;
  }
  if (ArrayBuffer.isView(left)) {
    if (left.byteLength !== right.byteLength) return false;
    const a = new Uint8Array(left.buffer, left.byteOffset, left.byteLength);
    const b = new Uint8Array(right.buffer, right.byteOffset, right.byteLength);
    for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
    return true;
  }
  seen.set(left, right);
  try {
    if (left instanceof Error) {
      return left.name === right.name &&
        left.message === right.message &&
        equal(left.cause, right.cause, seen);
    }
    if (left instanceof Map) return left.size === right.size && Array.from(left).every(
      ([key, value]) => right.has(key) && equal(value, right.get(key), seen));
    if (left instanceof Set) return left.size === right.size && Array.from(left).every(value => right.has(value));
    if (Array.isArray(left) && left.length !== right.length) return false;
    const keys = Object.keys(left);
    return keys.length === Object.keys(right).length && keys.every(key =>
      Object.hasOwn(right, key) && equal(left[key], right[key], seen));
  } finally {
    seen.delete(left);
  }
}

export function advanceFrames(count = 1, step = 16) {
  return command("frames", count, step);
}

export const clock = {
  install() { return command("clockInstall"); },
  advance(milliseconds) { return command("clockAdvance", milliseconds); },
};

export const screen = {
  async mount(render) {
    if (!content) {
      content = signal(null);
      mount(() => () => content()?.());
    }
    content.set(render);
    return advanceFrames(1);
  },
  byRole(role, { name } = {}) { return command("query", role, name ?? null); },
  byLabel(label) { return command("query", "", label); },
  byText(text) { return command("query", "text", text); },
  nodes(role = "", label = null) { return command("nodes", role, label); },
  rect(node) { return typeof node === "number" ? debug.sceneRect(node) : node.sceneRect(); },
  async viewport(width, height, scale = 1, insets = {}) {
    const {
      safeLeft = 0, safeTop = 0, safeRight = 0, safeBottom = 0,
      keyboardLeft = 0, keyboardTop = 0, keyboardRight = 0, keyboardBottom = 0,
    } = insets;
    await command("viewport", width, height, scale, safeLeft, safeTop, safeRight, safeBottom,
      keyboardLeft, keyboardTop, keyboardRight, keyboardBottom);
    await advanceFrames();
  },
  imageObservations() { return command("image_observations"); },
  snapshot(name) { return command("snapshot", name); },
  advanceFrames,
};

function focusTarget(node) {
  if (typeof node === "number") return command("focus", node);
  node.focus();
}

export const fire = {
  click(node) { return command("click", node); },
  async focus(node) {
    await focusTarget(node);
    await advanceFrames();
  },
  wheel(node, dx, dy) { return command("wheel", node, dx, dy); },
  drag(node, dx, dy) { return command("drag", node, dx, dy); },
  swipe(node, dx, dy, durationMs = 40) { return command("swipe", node, dx, dy, durationMs); },
  rotate(node, angleRad, steps = 4) { return command("rotate", node, angleRad, steps); },
  selection(commandName) { return command("selectionCommand", commandName); },
  readClipboard() { return command("readClipboard"); },
  pointer(phase, {kind = "mouse", id = 1, x, y}) { return command("pointer", phase, kind, id, x, y); },
  back(phase = "commit", value = 0) { return command("back", phase, value); },
  imeAction(action, client) {
    return client === undefined ? command("ime_action", action) : command("ime_action", action, client);
  },
  imageStatus(target, result) {
    if (result.status === "loaded") return command("image_status", target, "loaded", result.width, result.height);
    if (result.status === "failed") return command("image_status", target, "failed", result.code, result.message ?? null);
    return command("image_status", target, "missing");
  },
  replaceText(node, text) { return fire.imeCompose(node, text, -1, -1); },
  async imeCompose(node, text, start, end) {
    await focusTarget(node);
    return command("replace", text, start, end);
  },
};

export async function trace(work) {
  await command("traceReset");
  await work();
  return command("traceRead");
}

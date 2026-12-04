import { assert, test } from "impasto:test";
import { formatError, installErrorHooks, messageOf, stackOf } from "./errors.ts";

test("formats QuickJS errors and removes the installed listener", () => {
  const error = new Error("boom");
  assert.match(formatError(error), /boom/);
  assert.match(formatError(error), /errors\.test\.ts/);
  assert.equal(messageOf(error), "boom");
  assert.ok(stackOf(error).length);
  const stop = installErrorHooks();
  stop();
});

test("function-valued errors are formatted without running them", () => {
  let called = 0;
  const failure = function failure() { called++; };
  assert.match(messageOf(failure), /failure/);
  assert.match(formatError(failure), /failure/);
  assert.equal(stackOf(failure), "");
  assert.equal(called, 0);
  assert.equal(formatError("string failure"), "string failure");
  const error = new Error("already included");
  error.stack = "Error: already included\n    at fixture";
  assert.equal(formatError(error), error.stack);
});

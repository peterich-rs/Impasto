import { assert, test } from "impasto:test";
import { greet } from "../src/index.ts";

test("native greet", () => assert.equal(greet(), "Hello from template"));

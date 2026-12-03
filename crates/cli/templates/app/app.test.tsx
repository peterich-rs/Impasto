import { assert, screen, test } from "impasto:test";
import { App } from "../src/App.tsx";

test("mounts the home screen", async () => {
  await screen.mount(App);
  assert.ok(await screen.byText("Welcome"));
});

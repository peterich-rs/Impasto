import { Text } from "impasto";
import { expect, screen, test } from "impasto:test";
import { App } from "../src/App.tsx";

test("mounts the home screen", async () => {
  await screen.mount(App);
  expect(await screen.byLabel("Impasto")).toBeVisible();
  expect(await screen.byText("Welcome")).toBeVisible();
});

test("mounts a test component", async () => {
  await screen.mount(() => <Text>Ready</Text>);
  expect(await screen.byText("Ready")).toBeVisible();
});

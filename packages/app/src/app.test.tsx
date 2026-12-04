import { assert, clock, fire, screen, test } from "impasto:test";
import { ErrorPage, Text } from "@impasto/solid-ui";
import { RouterView, type RouteDef } from "@impasto/solid-router";
import { AppRoot, createAppRouter, useAppActive, type AppServices } from "./index.tsx";

test("restores routes before mounting and releases injected services", async () => {
  let link: ((url: string) => void) | undefined;
  let updateActive: ((active: boolean) => void) | undefined;
  let pageActive: (() => boolean) | undefined;
  let saved = JSON.stringify({ v: 2, stack: ["/", "/restored"] });
  const services: AppServices = {
    subscribeUrl(receive) {
      link = receive;
      return () => { link = undefined; };
    },
    subscribeActive(receive) {
      updateActive = receive;
      return () => { updateActive = undefined; };
    },
    restoration: {
      get: () => saved,
      set: (_, value) => { saved = value ?? ""; },
    },
  };
  const routes: RouteDef[] = [
    { path: "/", component: () => <Text>Home</Text> },
    { path: "/restored", component: () => <Text>Restored page</Text> },
    { path: "/active", component: () => {
      const active = useAppActive();
      pageActive = active;
      return <Text>{active() ? "Active page" : "Inactive page"}</Text>;
    } },
  ];
  await clock.install();
  await screen.mount(() => {
    const router = createAppRouter(routes, { restorationKey: "app-test" }, services);
    return <AppRoot router={router} services={services}><RouterView router={router} /></AppRoot>;
  });
  await screen.byText("Restored page");
  assert.ok(link);
  link?.("/active");
  await clock.advance(300);
  await screen.byText("Active page");
  updateActive?.(false);
  assert.equal(pageActive?.(), false);
  assert.ok(saved.includes("/active"));
  await screen.mount(() => <Text>Replacement</Text>);
  assert.equal(link, undefined);
  assert.equal(updateActive, undefined);
});

test("the app boundary renders thrown functions, strings and stacks", async () => {
  let called = 0;
  const error = new Error("already included");
  error.stack = "Error: already included\n    at fixture";
  for (const [failure, message] of [
    ["plain failure", /plain failure/],
    [error, /already included/],
    [function failure() { called++; }, /function failure/],
  ] as const) {
    function Fail(): never { throw failure; }
    let received = "";
    await screen.mount(() => <AppRoot errorFallback={(value, reset) => {
      received = String(value);
      return <ErrorPage message={received} retry={reset} />;
    }}><Fail /></AppRoot>);
    await screen.advanceFrames();
    assert.match(received, message);
  }
  assert.equal(called, 0);
  await screen.mount(() => <AppRoot children={() => { throw error; }} />);
  await screen.advanceFrames();
  await screen.byText("already included");
  await screen.byText("    at fixture");
  assert.equal((await screen.nodes("", "Error: already included\n    at fixture")).length, 0);
});

test("a long error scrolls within the viewport with accessible copy and navigation", async () => {
  await screen.viewport(360, 640);
  const stackBody = Array.from({ length: 60 }, (_, index) => `at frame${index} (fixture.js:${index}:1)`).join("\n");
  const stack = `Error: failure\n${stackBody}`;
  let copied = "";
  const render = (onCopy?: (payload: string) => void | boolean) =>
    <ErrorPage message="failure" stack={stack} retry={() => {}} onBack={() => {}} onCopy={onCopy} />;
  await screen.mount(() => render(() => false));
  await fire.click(await screen.byRole("button", { name: "Copy error" }));
  assert.ok(await screen.byRole("button", { name: "Copy error" }));
  assert.equal((await screen.nodes("button", "Copied")).length, 0);

  await screen.mount(() => render(() => { throw new Error("clipboard offline"); }));
  await fire.click(await screen.byRole("button", { name: "Copy error" }));
  assert.ok(await screen.byRole("button", { name: "Copy error" }));
  assert.equal((await screen.nodes("button", "Copied")).length, 0);

  await screen.mount(() => render(text => { copied = text; }));
  const copy = await screen.byRole("button", { name: "Copy error" });
  const retry = await screen.byRole("button", { name: "Retry" });
  const back = await screen.byRole("button", { name: "Back" });
  for (const node of [copy, retry, back]) {
    const { y, h } = screen.rect(node);
    assert.ok(h > 0 && y >= 0 && y + h <= 640, JSON.stringify({ y, h }));
  }
  await fire.selection("selectAll");
  await fire.selection("copy");
  assert.equal(await fire.readClipboard(), `failure\n${stackBody}`);
  await fire.click(copy);
  assert.equal(copied, stack);
  assert.ok(await screen.byRole("button", { name: "Copied" }));

  await screen.mount(() => render());
  await fire.click(await screen.byRole("button", { name: "Copy error" }));
  assert.equal(await fire.readClipboard(), stack);
  assert.ok(await screen.byRole("button", { name: "Copy requested" }));
  assert.equal((await screen.nodes("button", "Copied")).length, 0);
});

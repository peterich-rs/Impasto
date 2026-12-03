import { assert, clock, screen, test } from "impasto:test";
import { Text } from "@impasto/solid-ui";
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

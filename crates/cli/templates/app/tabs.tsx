import { AppRoot, createAppRouter, type AppServices } from "@impasto/app";
import { untrack } from "solid-js";
import { RouterView } from "@impasto/solid-router";
import { BottomTabBar, Column, Field, NavigationBar, Scaffold, Text } from "@impasto/solid-ui";

const tabs = [
  { id: "home", label: "Home" },
  { id: "settings", label: "Settings" },
] as const;

function Home() {
  return <Column style={{ padding: 16 }}><Text>Welcome</Text></Column>;
}

function Settings() {
  return (
    <Column style={{ padding: 16, gap: 12 }}>
      <Field label="Name" action="next" />
      <Field label="Email" keyboard="email" action="done" />
    </Column>
  );
}

export function App(props: { services?: AppServices } = {}) {
  const services = untrack(() => props.services);
  const router = createAppRouter(
    [{ path: "/home", component: Home }, { path: "/settings", component: Settings }],
    {
      tabs: { branches: { home: "/home", settings: "/settings" }, initial: "home" },
      linking: false,
      restorationKey: "tabs",
    },
    services,
  );
  return (
    <AppRoot router={router} services={services}>
      <Scaffold
        avoidKeyboard
        header={<NavigationBar title="My app" />}
        bottomBar={
          <BottomTabBar items={tabs} active={router.tabs?.active() ?? "home"}
            onSelect={(tab) => router.tabs?.select(tab)} />
        }
      >
        <RouterView router={router} />
      </Scaffold>
    </AppRoot>
  );
}

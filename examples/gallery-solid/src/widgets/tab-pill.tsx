import { createMemo, For } from "solid-js";
import { Text, type NodeHandle } from "@impasto/solid-renderer";
import { View } from "@impasto/solid-ui";
import { Tabs } from "@impasto/solid-ui/primitives";
import type { Router } from "@impasto/solid-router";
import { loc } from "../copy.ts";
import { colors } from "./stocks/theme.ts";
import { Icon, type IconName } from "./stocks/icons.tsx";

type Tab = {
  key: "watchlist" | "account" | "settings";
  label: string;
  icon: IconName;
};
const TABS: readonly Tab[] = [
  { key: "watchlist", label: loc("自选", "Watchlist"), icon: "star" },
  { key: "account", label: loc("账户", "Account"), icon: "wallet" },
  { key: "settings", label: loc("设置", "Settings"), icon: "gear" },
];

/**
 * Floating route capsule. Tab selection restores the branch stack without a slide.
 * Hidden while a page is pushed on top so detail screens own the full height.
 */
export function TabPill(props: { router: Router }): NodeHandle {
  const top = () => props.router.stack().at(-1);
  const active = createMemo(() => {
    const path = top()?.path ?? "";
    return TABS.find((tab) => path === `/${tab.key}`) ?? null;
  });
  const visible = () => active() !== null && props.router.depth() === 1;
  return (
    <Tabs.Root
      value={active()?.key}
      onValueChange={(value) => {
        const tab = TABS.find((t) => t.key === value);
        if (tab) props.router.tabs?.select(tab.key);
      }}
      style={{
        position: "absolute",
        left: 0,
        right: 0,
        bottom: 16,
        justifySelf: "center",
        display: visible() ? "flex" : "none",
      }}
    >
      <Tabs.List
        style={{
          alignItems: "center",
          gap: 2,
          paddingLeft: 4,
          paddingRight: 4,
          height: 56,
          borderRadius: 28,
          backgroundColor: colors.bar,
          borderWidth: 1,
          borderColor: colors.line,
          shadow: { color: "#000000A0", elevation: 6 },
        }}
      >
        <For each={TABS}>
          {(tab) => (
            <Tabs.Trigger
              group
              value={tab.key}
              accessibilityLabel={tab.label}
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: 6,
                height: 44,
                paddingLeft: 14,
                paddingRight: 14,
                borderRadius: 22,
                backgroundColor: "transparent",
                _selected: { backgroundColor: colors.raised },
              }}
            >
              <View style={{ opacity: 0.6, _groupSelected: { opacity: 1 } }}>
                <Icon name={tab.icon} size={18} />
              </View>
              <Text
                style={{
                  fontSize: 14,
                  fontWeight: 600,
                  color: colors.dim,
                  _groupSelected: { color: colors.ink },
                }}
              >
                {tab.label}
              </Text>
            </Tabs.Trigger>
          )}
        </For>
      </Tabs.List>
    </Tabs.Root>
  );
}

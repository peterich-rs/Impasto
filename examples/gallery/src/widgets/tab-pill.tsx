import { computed, Text, type Node, View } from "impasto";
import { Tabs } from "../ui/index.tsx";
import { type Router } from "../ui/router.tsx";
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
export function TabPill(props: { router: Router }) {
  const top = () => props.router.stack().at(-1);
  const active = computed(() => {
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
          boxShadow: "0 4 8 #000000A0",
        }}
      >
        <Each of={TABS}>
          {(tab) => (
            <Tabs.Trigger
              selectedStyle={{ backgroundColor: colors.raised }}
              value={tab().key}
              accessibilityLabel={tab().label}
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: 6,
                height: 44,
                paddingLeft: 14,
                paddingRight: 14,
                borderRadius: 22,
                backgroundColor: "transparent",

              }}
            >
              <View style={{ opacity: active()?.key === tab().key ? 1 : 0.6 }}>
                <Icon name={tab().icon} size={18} />
              </View>
              <Text
                style={{
                  fontSize: 14,
                  fontWeight: 600,
                  color: active()?.key === tab().key ? colors.ink : colors.dim,
                }}
              >
                {tab().label}
              </Text>
            </Tabs.Trigger>
          )}
        </Each>
      </Tabs.List>
    </Tabs.Root>
  );
}

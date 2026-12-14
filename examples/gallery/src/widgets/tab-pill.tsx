import { computed, selector, Text, View, windowMetrics } from "impasto";
import { Tabs } from "../ui/index.tsx";
import { type Router } from "../ui/router.tsx";
import { loc } from "../copy.ts";
import { GlassBackdrop } from "../shaders/index.tsx";
import { colors } from "./stocks/theme.ts";
import { Icon, type IconName } from "./stocks/icons.tsx";

type TabKey = "markets" | "account" | "settings";

type Tab = {
  key: TabKey;
  label: () => string;
  icon: IconName;
};

const TABS: readonly Tab[] = [
  { key: "markets", label: () => loc("行情", "Markets"), icon: "chart" },
  { key: "account", label: () => loc("账户", "Account"), icon: "wallet" },
  { key: "settings", label: () => loc("设置", "Settings"), icon: "gear" },
];

/**
 * Floating Liquid Glass navigation capsule backed by an SkSL `iBackdrop` refraction shader.
 * Uses native O(1) `selector()` for active tab highlights, anchors cleanly inside the left
 * sidebar rail on wide split-screen desktop viewports, and hides on pushed detail pages.
 */
export function TabPill(props: { router: Router }) {
  const activeKey = computed<TabKey | undefined>(() => {
    const path = props.router.stack().at(-1)?.path ?? "";
    return TABS.find((tab) => path === `/${tab.key}`)?.key;
  });
  const isTabActive = selector(activeKey);
  const visible = computed(() => activeKey() !== undefined && props.router.depth() === 1);
  const wide = computed(() => windowMetrics().width >= 800);
  const onSplitBoard = computed(
    () => wide() && activeKey() === "markets",
  );
  // Matches the left QuoteBoard rail width (`flex: 0, minWidth: 280` in pages/stocks.tsx).
  const splitRailWidth = 280;

  return (
    <Tabs.Root
      value={activeKey()}
      onValueChange={(value) => {
        const tab = TABS.find((t) => t.key === value);
        if (tab) props.router.tabs.select(tab.key);
      }}
      pointerEvents="box-none"
      style={{
        position: "absolute",
        left: 0,
        right: onSplitBoard() ? undefined : 0,
        width: onSplitBoard() ? splitRailWidth : undefined,
        bottom: onSplitBoard() ? 8 : 14,
        flexDirection: "row",
        justifyContent: "center",
        display: visible() ? "flex" : "none",
      }}
    >
      <Tabs.List
        pointerEvents="auto"
        style={{
          position: "relative",
          flexDirection: "row",
          alignItems: "center",
          gap: 2,
          paddingLeft: 3,
          paddingRight: 3,
          height: 48,
          borderRadius: 24,
          borderWidth: 1,
          borderColor: `${colors.line}AA`,
          overflow: "hidden",
          boxShadow: "0 12 30 #00000060, 0 2 8 #00000038",
        }}
      >
        <GlassBackdrop radius={23} />
        <Each of={TABS} key={(tab) => tab.key}>
          {(tab) => {
            const selected = () => isTabActive(tab().key);
            return (
              <Tabs.Trigger
                value={tab().key}
                accessibilityLabel={tab().label()}
                selectedStyle={{ backgroundColor: `${colors.raised}CC` }}
                hoverStyle={{ backgroundColor: `${colors.raised}66` }}
                activeStyle={{ opacity: 0.85 }}
                style={{
                  flexDirection: "row",
                  alignItems: "center",
                  gap: 5,
                  height: 40,
                  paddingLeft: onSplitBoard() ? 12 : 14,
                  paddingRight: onSplitBoard() ? 12 : 14,
                  borderRadius: 20,
                  backgroundColor: "transparent",
                  transitionProperty: "background-color",
                  transitionDuration: "150ms",
                }}
              >
                <View style={{ opacity: selected() ? 1 : 0.65 }}>
                  <Icon
                    name={tab().icon}
                    size={15}
                    color={() => (selected() ? colors.lime : colors.ink)}
                  />
                </View>
                <Text
                  style={{
                    fontSize: onSplitBoard() ? 12 : 13,
                    fontWeight: selected() ? 600 : 500,
                    color: selected() ? colors.ink : colors.dim,
                  }}
                >
                  {tab().label()}
                </Text>
              </Tabs.Trigger>
            );
          }}
        </Each>
      </Tabs.List>
    </Tabs.Root>
  );
}

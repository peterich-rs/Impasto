import { For } from "solid-js";
import { Text, type NodeHandle, type UIChildren } from "@impasto/solid-renderer";
import { PressableRoot } from "./Pressable.tsx";
import { SafeAreaView } from "./SafeArea.tsx";
import { StyledView } from "./View.tsx";
import { Role } from "./semantics.ts";
import { useTheme } from "./use-theme.ts";
import type { ViewProps } from "./props.ts";

export type BottomTabItem = Readonly<{
  id: string;
  label: string;
  icon?: (active: boolean) => UIChildren;
  badge?: number | string | boolean;
}>;

export type BottomTabBarProps = Omit<ViewProps, "children"> & {
  items: readonly BottomTabItem[];
  active: string;
  onSelect(id: string): void;
  safeArea?: boolean;
  translucent?: boolean;
};

export function BottomTabBar(props: BottomTabBarProps): NodeHandle {
  const theme = useTheme();
  return (
    <StyledView
      {...props}
      componentStyle={{ backgroundColor: props.translucent ? "transparent" : theme().color.surface }}
    >
      <SafeAreaView edges={props.safeArea === false ? [] : ["bottom"]}>
        <StyledView
          role={Role.TabList}
          focusGroup={{ orientation: "horizontal", loop: true }}
          componentStyle={{ flexDirection: "row", minHeight: 52, padding: theme().space.s }}
        >
          <For each={props.items}>
            {(item) => {
              const selected = () => props.active === item.id;
              return (
                <PressableRoot
                  role={Role.Tab}
                  accessibilityLabel={item.label}
                  accessibilityValue={typeof item.badge === "boolean" ? undefined : item.badge?.toString()}
                  state={{ selected: selected() }}
                  onClick={() => props.onSelect(item.id)}
                  componentStyle={{
                    flex: 1, minWidth: 0, minHeight: 44, gap: theme().space.s,
                    alignItems: "center", justifyContent: "center",
                    borderRadius: theme().shape.m, color: theme().color.textMuted,
                    _selected: { color: theme().color.onPrimaryContainer, backgroundColor: theme().color.primaryContainer },
                    _focusVisible: { outlineWidth: 2, outlineColor: theme().color.focusRing },
                    _active: { opacity: 0.8 },
                  }}
                >
                  {item.icon?.(selected())}
                  <Text>{item.label}</Text>
                  {item.badge !== false && item.badge !== undefined && (
                    <Text style={{ color: theme().color.danger }}>{item.badge === true ? "•" : item.badge}</Text>
                  )}
                </PressableRoot>
              );
            }}
          </For>
        </StyledView>
      </SafeAreaView>
    </StyledView>
  );
}

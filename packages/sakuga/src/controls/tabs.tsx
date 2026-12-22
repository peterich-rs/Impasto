import {
  type Child,
  type Node,
  Text,
  View,
  bindMotion,
  cleanup,
  effect,
  motionValue,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  Spring,
  at,
  later,
  lines,
  puff,
  sakugaTokens,
  ticks,
  triggerHaptic,
  useSakugaFrame,
} from "../core/index.ts";

export interface SakugaTabItem {
  value: string;
  label: string;
}

export interface SakugaTabsProps {
  items?: readonly SakugaTabItem[];
  selected?: number;
  defaultSelected?: number;
  label?: string;
  onChange?: (index: number, item: SakugaTabItem) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const DEFAULT_TABS: readonly SakugaTabItem[] = [
  { value: "home", label: "Home" },
  { value: "profile", label: "Profile" },
  { value: "settings", label: "Settings" },
];

export function SakugaTabs(props: SakugaTabsProps): Child {
  const items = () => props.items ?? DEFAULT_TABS;
  const internal = signal(untracked(() => props.defaultSelected ?? props.selected ?? 0));
  const selectedIdx = () => (props.selected !== undefined ? props.selected : internal());

  const barNode = signal<Node | null>(null);
  const indNode = signal<Node | null>(null);
  const tabNodes = new Map<number, Node>();
  const indW = signal(72);

  const indXMV = motionValue(0);
  const indYMV = motionValue(0);
  cleanup(() => {
    indYMV.dispose();
    indXMV.dispose();
  });

  effect(() => {
    const node = indNode();
    if (!node) return;
    return bindMotion(node, { translateX: indXMV, translateY: indYMV });
  });

  const sx = new Spring(0, 320, 23);
  const sw = new Spring(72, 320, 26);
  const up = new Spring(0, 420, 13);
  let pending = false;
  let dir = 1;
  const initialized = signal(false);

  const measureTab = (idx: number) => {
    const bar = barNode()?.sceneRect();
    const tab = tabNodes.get(idx)?.sceneRect();
    if (!bar || !tab) return null;
    return { left: tab.x - bar.x, width: tab.width };
  };

  const syncInitialTab = () => {
    if (initialized()) return;
    const m = measureTab(selectedIdx());
    if (m) {
      initialized.set(true);
      sx.snap(m.left);
      sw.snap(m.width);
      indXMV.set(m.left);
      indW.set(m.width);
    }
  };

  const wake = useSakugaFrame((dt) => {
    syncInitialTab();
    const x = sx.step(dt);
    const baseW = sw.step(dt);
    const stretch = Math.min(46, Math.abs(sx.v) * 0.06);
    const w = baseW + stretch;
    const u = up.step(dt);
    const drawX = x - (sx.v < 0 ? 0 : stretch);

    indXMV.set(drawX);
    indYMV.set(u);
    if (Math.abs(w - indW()) > 0.1) {
      indW.set(w);
    }

    if (pending && Math.abs(x - sx.to) < 3) {
      pending = false;
      up.x = -7;
      const c = at(tabNodes.get(selectedIdx()));
      ticks(c.x, c.y - c.h / 2 - 12, {
        dir: -Math.PI / 2,
        n: 3,
        r: 4,
        len: 15,
        fan: 0.5,
        life: 0.5,
      });
      puff(c.x - dir * (c.w / 2 + 12), c.y - 6, {
        size: 9,
        n: 4,
        vx: -dir * 20,
        vy: -12,
        life: 0.7,
      });
      later(90, () =>
        puff(c.x - dir * (c.w / 2 + 20), c.y + 14, {
          size: 6,
          n: 3,
          vx: -dir * 14,
          life: 0.55,
        }),
      );
      lines(c.x - dir * (c.w / 2), c.y, {
        n: 4,
        dir: dir > 0 ? Math.PI : 0,
        len: 34,
        spread: 10,
      });
      triggerHaptic("light");
    }

    const settled =
      !pending &&
      sx.isSettled(0.1, 0.5) &&
      sw.isSettled(0.1, 0.5) &&
      up.isSettled(0.1, 0.5);
    if (settled) {
      sx.snap(sx.to);
      sw.snap(sw.to);
      up.snap(up.to);
      indXMV.set(sx.to);
      indW.set(sw.to);
      indYMV.set(up.to);
      return false;
    }
    return true;
  });

  const go = (i: number) => {
    const list = items();
    const clamped = Math.max(0, Math.min(list.length - 1, i));
    if (clamped === selectedIdx()) return;
    syncInitialTab();
    internal.set(clamped);
    const m = measureTab(clamped);
    if (m) {
      dir = Math.sign(m.left - sx.to) || 1;
      sx.to = m.left;
      sw.to = m.width;
    }
    pending = true;
    up.x = -5;
    wake();
    props.onChange?.(clamped, list[clamped]);
  };

  return (
    <View
      ref={barNode}
      role="tablist"
      testID={props.testID}
      accessibilityLabel={props.label ?? "Tabs"}
      onLayout={initialized() ? undefined : syncInitialTab}
      style={[
        {
          position: "relative",
          flexDirection: "row",
          marginTop: 14,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 12,
          backgroundColor: sakugaTokens().card,
          boxShadow: sakugaTokens().shadow,
        },
        props.style,
      ]}
    >
      {/* Raised sliding indicator */}
      <View
        ref={indNode}
        pointerEvents="none"
        style={{
          position: "absolute",
          top: -11,
          bottom: -1,
          left: -sakugaTokens().borderWidth,
          width: indW(),
          borderWidth: sakugaTokens().borderWidth,
          borderBottomWidth: 0,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderTopLeftRadius: 13,
          borderTopRightRadius: 13,
          backgroundColor: sakugaTokens().card,
        }}
      />

      <Each of={items()} key={(it) => it.value}>
        {(item, index) => {
          const isSelected = () => index() === selectedIdx();
          return (
            <View
              ref={(node) => tabNodes.set(index(), node)}
              role="tab"
              focusable
              accessibilityLabel={item().label}
              accessibilityValue={isSelected() ? "selected" : "unselected"}
              onClick={() => go(index())}
              onKeyDown={(e) => {
                const len = items().length;
                if (e.key === "ArrowRight") {
                  e.preventDefault();
                  go((index() + 1) % len);
                } else if (e.key === "ArrowLeft") {
                  e.preventDefault();
                  go((index() - 1 + len) % len);
                }
              }}
              style={{
                paddingTop: 10,
                paddingBottom: 10,
                paddingLeft: 15,
                paddingRight: 15,
                borderLeftWidth: index() === 0 || isSelected() || index() - 1 === selectedIdx() ? 0 : 2.4,
                borderStyle: "solid",
                borderColor: sakugaTokens().ink,
                cursor: "pointer",
                transform: isSelected() ? "translateY(-5px)" : "none",
                transitionProperty: "transform",
                transitionDuration: "180ms",
              }}
            >
              <Text
                value={item().label}
                style={{
                  fontSize: 15,
                  fontWeight: isSelected() ? "800" : "600",
                  color: sakugaTokens().ink,
                }}
              />
            </View>
          );
        }}
      </Each>
    </View>
  );
}

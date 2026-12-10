import {
  cleanup,
  Overlay,
  signal,
  split,
  View,
  windowMetrics,
  type Child,
  type Node,
  type Ref,
  type ViewProps,
} from "impasto";
import { Button } from "./button";
import { forwardNodeRef } from "./glass";
import { EllipsisIcon } from "./internal/icons";
import { MenuCard, type MenuEntry } from "./internal/menu-rows";
import { createSpring } from "./internal/spring";
import { type ControlSize, useGlisseTheme } from "./internal/tokens";

export interface MenuProps extends Omit<ViewProps, "children"> {
  items: readonly MenuEntry[];
  "aria-label"?: string;
  accessibilityLabel?: string;
  icon?: Child;
  align?: "start" | "end";
  size?: ControlSize;
  ref?: Ref;
}

const MENU_SPRING = [1296, 72] as const;
const MENU_KEYS = [
  "items",
  "aria-label",
  "accessibilityLabel",
  "icon",
  "align",
  "size",
  "ref",
  "style",
] as const;

/** A Liquid Glass menu trigger button opening an anchored Liquid Glass menu card. */
export function Menu(props: MenuProps) {
  const [own, rest] = split(props, [...MENU_KEYS]);
  const { tokens, reduceMotion } = useGlisseTheme();
  const triggerNode = signal<Node | null>(null);
  const open = signal(false);
  const mounted = signal(false);
  const animScale = signal(0.5);
  const animOpacity = signal(0);

  let closing = false;
  const openSpring = createSpring(
    0,
    ...MENU_SPRING,
    (v) => {
      const t = Math.max(0, Math.min(1, v));
      animScale.set(0.5 + 0.5 * t);
      animOpacity.set(Math.max(0, Math.min(1, t / 0.5)));
      if (closing && t < 0.03) {
        closing = false;
        mounted.set(false);
      }
    },
    reduceMotion,
  );

  cleanup(() => openSpring.stop());

  const show = () => {
    closing = false;
    open.set(true);
    mounted.set(true);
    openSpring.set(0, true);
    openSpring.set(1, false, 8);
  };

  const hide = () => {
    if (!open()) return;
    open.set(false);
    closing = true;
    openSpring.set(0);
  };

  const placement = () => {
    const align = own.align ?? "start";
    const node = triggerNode();
    if (!node) return `bottom-${align}`;
    const rect = node.sceneRect();
    const winH = windowMetrics().height;
    if (rect && winH > 0) {
      const below = winH - (rect.y + rect.height);
      const above = rect.y;
      if (below < 220 && above > below) {
        return `top-${align}`;
      }
    }
    return `bottom-${align}`;
  };

  const label = () => own["aria-label"] ?? own.accessibilityLabel ?? "Menu";

  return (
    <View
      {...rest}
      ref={(n) => {
        triggerNode.set(n);
        forwardNodeRef(own.ref, n);
      }}
      style={[{ alignSelf: "flex-start" }, own.style]}
    >
      <Button
        size={own.size}
        accessibilityLabel={label()}
        accessibilityValue={open() ? "expanded" : "collapsed"}
        icon={own.icon ?? <EllipsisIcon size={17} color={tokens().foreground} />}
        onClick={() => {
          if (open()) hide();
          else show();
        }}
      />

      <If when={mounted()}>
        <Overlay
          anchor={triggerNode()}
          placement={placement()}
          onPressOutside={hide}
          onCancel={hide}
          style={{ paddingTop: 6, paddingBottom: 6 }}
        >
          <MenuCard
            entries={own.items ?? []}
            onClose={hide}
            accessibilityLabel={label()}
            scale={animScale()}
            opacity={animOpacity()}
          />
        </Overlay>
      </If>
    </View>
  );
}

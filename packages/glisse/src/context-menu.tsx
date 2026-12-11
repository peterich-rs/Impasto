import {
  cleanup,
  onBack,
  registerTopLayer,
  signal,
  split,
  View,
  windowMetrics,
  type Child,
  type GestureEvent,
  type PointerEvent,
  type Ref,
  type ViewProps,
} from "impasto";
import { forwardNodeRef } from "./glass";
import { MenuCard, type MenuEntry } from "./internal/menu-rows";
import { createSpring } from "./internal/spring";
import { useGlisseTheme } from "./internal/tokens";

export interface ContextMenuProps extends ViewProps {
  items: readonly MenuEntry[];
  "aria-label"?: string;
  accessibilityLabel?: string;
  disabled?: boolean;
  onOpenChange?: (open: boolean) => void;
  children?: Child;
  ref?: Ref;
}

const CONTEXT_SPRING = [1296, 72] as const;
const CONTEXT_KEYS = [
  "items",
  "aria-label",
  "accessibilityLabel",
  "disabled",
  "onOpenChange",
  "children",
  "onSecondaryClick",
  "onLongPress",
  "style",
  "ref",
] as const;

/**
 * An area whose Liquid Glass menu opens where right-clicked or long-pressed,
 * clamped inside the window viewport.
 */
export function ContextMenu(props: ContextMenuProps) {
  const [own, rest] = split(props, [...CONTEXT_KEYS]);
  const { reduceMotion } = useGlisseTheme();
  const open = signal(false);
  const mounted = signal(false);
  const anchorPoint = signal({ x: 20, y: 20 });
  const cardSize = signal({ width: 200, height: 180 });
  const animScale = signal(0.5);
  const animOpacity = signal(0);

  let closing = false;
  const openSpring = createSpring(
    0,
    ...CONTEXT_SPRING,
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

  const openAt = (sceneX: number, sceneY: number) => {
    if (own.disabled) return;
    closing = false;
    anchorPoint.set({ x: sceneX, y: sceneY });
    open.set(true);
    mounted.set(true);
    own.onOpenChange?.(true);
    openSpring.set(0, true);
    openSpring.set(1, false, 8);
  };

  const close = () => {
    if (!open() && !mounted()) return;
    if (open()) {
      open.set(false);
      own.onOpenChange?.(false);
    }
    closing = true;
    openSpring.set(0);
  };

  const label = () => own["aria-label"] ?? own.accessibilityLabel ?? "Context menu";

  const clampedPos = () => {
    const m = windowMetrics();
    const pt = anchorPoint();
    const sz = cardSize();
    const margin = 8;
    const maxX = Math.max(margin, m.width - sz.width - margin);
    const maxY = Math.max(margin, m.height - sz.height - margin);
    return {
      left: Math.max(margin, Math.min(maxX, pt.x)),
      top: Math.max(margin, Math.min(maxY, pt.y)),
    };
  };

  const disposeTop = registerTopLayer(() => (
    <If when={mounted()}>
      <View
        onPointerDown={(e: PointerEvent) => {
          e.stopPropagation();
          close();
        }}
        onClick={(e: GestureEvent) => {
          e.stopPropagation();
          close();
        }}
        style={{
          position: "absolute",
          top: 0,
          right: 0,
          bottom: 0,
          left: 0,
        }}
      >
        <View
          onLayout={(rect) => cardSize.set({ width: rect.width, height: rect.height })}
          onPointerDown={(e: PointerEvent) => e.stopPropagation()}
          onClick={(e: GestureEvent) => e.stopPropagation()}
          style={{
            position: "absolute",
            left: clampedPos().left,
            top: clampedPos().top,
          }}
        >
          <MenuCard
            entries={own.items ?? []}
            onClose={close}
            accessibilityLabel={label()}
            scale={animScale()}
            opacity={animOpacity()}
          />
        </View>
      </View>
    </If>
  ));

  const disposeBack = onBack(() => {
    if (!open()) return false;
    close();
    return true;
  });

  cleanup(() => {
    openSpring.stop();
    disposeBack();
    disposeTop();
  });

  return (
    <View
      recognizers={{ longPress: !own.disabled }}
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      onSecondaryClick={(e: GestureEvent) => {
        if (!own.disabled && "sceneX" in e) {
          e.preventDefault();
          openAt(e.sceneX, e.sceneY);
        }
        own.onSecondaryClick?.(e);
      }}
      onLongPress={(e: GestureEvent) => {
        if (!own.disabled && "sceneX" in e) {
          openAt(e.sceneX, e.sceneY);
        }
        own.onLongPress?.(e);
      }}
      style={own.style}
    >
      {own.children}
    </View>
  );
}

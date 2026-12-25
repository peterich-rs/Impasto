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
import { createMotionSpring } from "./internal/motion";
import { updateSizeSignal } from "./internal/size";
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

  const openSpring = createMotionSpring(0, ...CONTEXT_SPRING, reduceMotion);
  const animScale = openSpring.value.interpolate({
    inputRange: [0, 1],
    outputRange: [0.5, 1],
    extrapolate: "clamp",
  });
  const animOpacity = openSpring.value.interpolate({
    inputRange: [0, 0.5, 1],
    outputRange: [0, 1, 1],
    extrapolate: "clamp",
  });

  const openAt = (sceneX: number, sceneY: number) => {
    if (own.disabled) return;
    anchorPoint.set({ x: sceneX, y: sceneY });
    open.set(true);
    mounted.set(true);
    own.onOpenChange?.(true);
    openSpring.set(0, { instant: true });
    openSpring.set(1, { velocity: 8 });
  };

  const close = () => {
    if (!open() && !mounted()) return;
    if (open()) {
      open.set(false);
      own.onOpenChange?.(false);
    }
    openSpring.set(0, {
      restDisplacement: 0.025,
      restVelocity: 0.5,
      onComplete: (finished) => {
        if (finished && !open()) mounted.set(false);
      },
    });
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
        pointerEvents={open() ? "auto" : "none"}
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
          onSizeChange={(size) => updateSizeSignal(cardSize, size)}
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
            scaleMotion={animScale}
            opacityMotion={animOpacity}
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
    animScale.dispose();
    animOpacity.dispose();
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

import {
  cleanup,
  Overlay,
  signal,
  split,
  Text,
  View,
  windowMetrics,
  type Node,
  type PointerEvent,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { forwardNodeRef, Glass } from "./glass";
import { useControllable } from "./internal/controllable";
import { CheckIcon, ChevronUpDownIcon } from "./internal/icons";
import { MenuCard, type MenuEntry } from "./internal/menu-rows";
import { createPressController } from "./internal/press";
import { createSpring } from "./internal/spring";
import {
  CONTROL_SIZES,
  GlassText,
  RADIUS,
  resolveControlSize,
  useGlisseTheme,
  WithinGlassContext,
  type ControlSize,
} from "./internal/tokens";

export interface SelectItem {
  value: string;
  label: string;
  disabled?: boolean;
}

export interface SelectProps extends Omit<ViewProps, "defaultValue" | "children"> {
  items: readonly SelectItem[];
  value?: string;
  defaultValue?: string;
  onValueChange?: (value: string) => void;
  size?: ControlSize;
  disabled?: boolean;
  placeholder?: string;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

const SELECT_SPRING = [1296, 72] as const;
const SELECT_KEYS = [
  "items",
  "value",
  "defaultValue",
  "onValueChange",
  "size",
  "disabled",
  "placeholder",
  "style",
  "ref",
  "accessibilityLabel",
] as const;

/**
 * Clear Liquid Glass pop-up button opening an anchored Liquid Glass listbox.
 */
export function Select(props: SelectProps) {
  const [own, rest] = split(props, [...SELECT_KEYS]);
  const { scheme, tokens, cornerShape, reduceMotion } = useGlisseTheme();
  const withinGlass = WithinGlassContext();
  const triggerNode = signal<Node | null>(null);
  const layoutSize = signal({ width: 160, height: 44 });
  const open = signal(false);
  const mounted = signal(false);
  const animScale = signal(0.5);
  const animOpacity = signal(0);

  const items = () => own.items ?? [];

  const [value, setValue] = useControllable(
    () => own.value,
    own.defaultValue ?? items()[0]?.value ?? "",
    own.onValueChange,
  );

  const press = createPressController({
    active: () => !own.disabled,
    disabled: () => Boolean(own.disabled),
    size: layoutSize,
    reducedMotion: reduceMotion,
  });

  let closing = false;
  const openSpring = createSpring(
    0,
    ...SELECT_SPRING,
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
    if (own.disabled) return;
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

  const sizeKey = () => resolveControlSize(own.size, "lg");
  const metrics = () => CONTROL_SIZES[sizeKey()];
  const radius = () => (sizeKey() === "lg" ? RADIUS.lg : RADIUS.sm);
  const selectedIdx = () => items().findIndex((item) => item.value === value());
  const selectedItem = () => items()[selectedIdx()];

  const menuEntries = (): MenuEntry[] =>
    items().map((item) => ({
      label: item.label,
      disabled: item.disabled,
      onSelect: () => setValue(item.value),
    }));

  const placement = () => {
    const node = triggerNode();
    if (!node) return "bottom-start";
    const rect = node.sceneRect();
    const winH = windowMetrics().height;
    if (rect && winH > 0) {
      const below = winH - (rect.y + rect.height);
      if (below < 200 && rect.y > below) return "top-start";
    }
    return "bottom-start";
  };

  const buttonBody = () => (
    <View
      style={{
        height: metrics().height,
        paddingLeft: metrics().padX,
        paddingRight: 12,
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 10,
      }}
    >
      <GlassText
        style={{
          fontSize: metrics().fontSize,
          fontWeight: "500",
          color: own.disabled ? tokens().muted : tokens().foreground,
          numberOfLines: 1,
          textOverflow: "ellipsis",
        }}
      >
        {selectedItem()?.label ?? own.placeholder ?? "Select"}
      </GlassText>
      <ChevronUpDownIcon size={15} color={tokens().muted} />
    </View>
  );

  const isSquircle = () => cornerShape() === "squircle";

  return (
    <View
      role="button"
      focusable={!own.disabled}
      accessibilityLabel={own.accessibilityLabel ?? selectedItem()?.label ?? "Select"}
      accessibilityValue={selectedItem()?.label}
      state={{ disabled: Boolean(own.disabled) }}
      {...rest}
      ref={(node) => {
        triggerNode.set(node);
        forwardNodeRef(own.ref, node);
      }}
      onLayout={(rect) => layoutSize.set({ width: rect.width, height: rect.height })}
      onHover={() => press.onHover()}
      onLeave={() => press.onLeave()}
      onPointerDown={(e: PointerEvent) => press.onPointerDown(e)}
      onPointerMove={(e: PointerEvent) => press.onPointerMove(e)}
      onPointerUp={(e: PointerEvent) => press.onPointerUp(e)}
      onPointerCancel={(e: PointerEvent) => press.onPointerCancel(e)}
      onPress={() => press.onPress()}
      onRelease={() => press.onRelease()}
      onClick={() => {
        if (open()) hide();
        else show();
      }}
      onKeyDown={(e) => {
        if (!own.disabled && (e.key === "Enter" || e.key === " " || e.key === "ArrowDown")) {
          e.preventDefault();
          show();
        }
      }}
      style={[
        {
          alignSelf: "flex-start",
          minWidth: 148,
          borderRadius: radius(),
          cornerSmoothing: isSquircle(),
          borderCurve: isSquircle() ? "continuous" : "circular",
          opacity: own.disabled ? 0.45 : 1,
          scale: `${press.scaleX()} ${press.scaleY()}` as `${number} ${number}`,
          translate: `${press.translateX()}px ${press.translateY()}px` as `${number}px ${number}px`,
        },
        own.style,
      ]}
    >
      <If
        when={!withinGlass()}
        else={
          <View
            style={{
              borderRadius: radius(),
              cornerSmoothing: isSquircle(),
              borderCurve: isSquircle() ? "continuous" : "circular",
              backgroundColor: press.pressed() ? tokens().withinActive : tokens().within,
              borderWidth: 0.5,
              borderColor: tokens().edge,
              overflow: "hidden",
            }}
          >
            {buttonBody()}
          </View>
        }
      >
        <Glass
          variant="default"
          rimMode="along"
          within={false}
          borderRadius={radius()}
          tint={tokens().fieldGlass}
          solidFallback={scheme() === "dark" ? "rgba(255, 255, 255, 0.08)" : "rgba(244, 246, 250, 0.94)"}
          pressed={press.pressed()}
          pointerX={press.pointerX()}
          pointerY={press.pointerY()}
          glow={press.glow()}
          blur={3}
          saturation={tokens().fieldSaturate}
          gain={tokens().fieldGain}
          bend={9}
          dispersion={0.32}
          rimShine={tokens().fieldShine}
          sheen={0}
        >
          {buttonBody()}
        </Glass>
      </If>

      <If when={mounted()}>
        <Overlay
          anchor={triggerNode()}
          placement={placement()}
          onPressOutside={hide}
          onCancel={hide}
          style={{ paddingTop: 6, paddingBottom: 6 }}
        >
          <MenuCard
            role="listbox"
            entries={menuEntries()}
            selectedIndex={selectedIdx()}
            checkMarkIcon={(c) => <CheckIcon size={14} color={c} strokeWidth={2.2} />}
            width={Math.max(180, layoutSize().width)}
            onClose={hide}
            scale={animScale()}
            opacity={animOpacity()}
          />
        </Overlay>
      </If>
    </View>
  );
}

import {
  cleanup,
  effect,
  signal,
  Text,
  View,
  type Child,
  type PointerEvent,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { Glass } from "../glass";
import { createSpring } from "./spring";
import {
  DARK_BORDER_TOKENS,
  RADIUS,
  TYPOGRAPHY,
  concentricRadius,
  useGlisseTheme,
  WithinGlassContext,
} from "./tokens";

export interface MenuItem {
  label: Child;
  icon?: Child;
  onSelect?: () => void;
  destructive?: boolean;
  disabled?: boolean;
}

export type MenuEntry = MenuItem | "separator";

const ROW_HEIGHT = 32;
const CARD_PADDING = 6;
const PLATE_SPRING = [780, 48] as const;

export interface MenuCardProps {
  entries: readonly MenuEntry[];
  onClose: () => void;
  selectedIndex?: number;
  checkMarkIcon?: (color: string) => Child;
  role?: "menu" | "listbox";
  accessibilityLabel?: string;
  width?: number;
  maxHeight?: number;
  scale?: number;
  opacity?: number;
  style?: StyleProp<ViewStyle>;
}

/**
 * Shared Liquid Glass menu card (`radius.xl = 16pt`, `6pt` padding, concentric `radius.sm = 10pt`
 * sliding highlight plate, `0.5pt` hairline dividers, and `separatesTint` dark glass optics).
 */
export function MenuCard(props: MenuCardProps) {
  const { scheme, tokens, cornerShape, reduceMotion } = useGlisseTheme();
  const activeIdx = signal<number>(-1);
  const plateTop = signal(0);
  const plateHeight = signal(ROW_HEIGHT);
  const plateOpacity = signal(0);
  const dragOffsetX = signal(0);
  const dragOffsetY = signal(0);

  const rowRects = new Map<number, { y: number; height: number }>();
  const topSpring = createSpring(0, ...PLATE_SPRING, (v) => plateTop.set(v), reduceMotion);
  const heightSpring = createSpring(ROW_HEIGHT, ...PLATE_SPRING, (v) => plateHeight.set(v), reduceMotion);
  const opacitySpring = createSpring(0, 560, 42, (v) => plateOpacity.set(v), reduceMotion);
  const dxSpring = createSpring(0, 460, 34, (v) => dragOffsetX.set(v), reduceMotion);
  const dySpring = createSpring(0, 460, 34, (v) => dragOffsetY.set(v), reduceMotion);

  let dragging = false;
  let pointerMoved = false;
  let dragStartX = 0;
  let dragStartY = 0;
  let typeBuffer = "";
  let typeTimer: ReturnType<typeof setTimeout> | null = null;
  let hasShownPlate = false;

  const resistance = (val: number) =>
    Math.sign(val) * 7 * (1 - Math.exp((-Math.abs(val) * 0.12) / 7));

  effect(() => {
    const idx = activeIdx();
    if (idx < 0) {
      opacitySpring.set(0);
      return;
    }
    const r = rowRects.get(idx);
    if (!r) return;
    if (!hasShownPlate) {
      hasShownPlate = true;
      topSpring.set(r.y, true);
      heightSpring.set(r.height, true);
    } else {
      topSpring.set(r.y);
      heightSpring.set(r.height);
    }
    opacitySpring.set(1);
  });

  cleanup(() => {
    if (typeTimer !== null) clearTimeout(typeTimer);
    topSpring.stop();
    heightSpring.stop();
    opacitySpring.stop();
    dxSpring.stop();
    dySpring.stop();
  });

  const hasIcons = () =>
    props.entries.some((entry) => entry !== "separator" && entry.icon != null);
  const hasCheckColumn = () => props.checkMarkIcon !== undefined;
  const itemRole = () => (props.role === "listbox" ? "option" : "menuitem");
  const cardWidth = () => props.width ?? 200;

  const enabledIndices = (): number[] => {
    const out: number[] = [];
    props.entries.forEach((entry, i) => {
      if (entry !== "separator" && !entry.disabled) out.push(i);
    });
    return out;
  };

  const moveFocus = (delta: 1 | -1 | "first" | "last") => {
    const enabled = enabledIndices();
    if (enabled.length === 0) return;
    if (delta === "first") {
      activeIdx.set(enabled[0]!);
      return;
    }
    if (delta === "last") {
      activeIdx.set(enabled[enabled.length - 1]!);
      return;
    }
    const pos = enabled.indexOf(activeIdx());
    const next =
      pos < 0
        ? delta > 0
          ? 0
          : enabled.length - 1
        : (pos + delta + enabled.length) % enabled.length;
    activeIdx.set(enabled[next]!);
  };

  const triggerRow = (idx: number) => {
    const entry = props.entries[idx];
    if (!entry || entry === "separator" || entry.disabled) return;
    entry.onSelect?.();
    props.onClose();
  };

  const handleTypeAhead = (key: string) => {
    if (key.length !== 1 || !/[\w\p{L}\p{N}]/u.test(key)) return;
    typeBuffer += key.toLowerCase();
    if (typeTimer !== null) clearTimeout(typeTimer);
    typeTimer = setTimeout(() => {
      typeBuffer = "";
      typeTimer = null;
    }, 1000);
    const enabled = enabledIndices();
    const match = enabled.find((idx) => {
      const entry = props.entries[idx];
      if (!entry || entry === "separator") return false;
      const text =
        typeof entry.label === "string" || typeof entry.label === "number"
          ? String(entry.label)
          : "";
      return text.toLowerCase().startsWith(typeBuffer);
    });
    if (match !== undefined) {
      activeIdx.set(match);
    }
  };

  const cardRadius = RADIUS.xl; // 16pt
  const rowRadius = concentricRadius(cardRadius, CARD_PADDING); // 10pt (`radius.sm`)
  const isSquircle = () => cornerShape() === "squircle";

  return (
    <View
      role={props.role ?? "menu"}
      focusable
      accessibilityLabel={props.accessibilityLabel}
      recognizers={{ drag: "free", tap: true }}
      onPointerDown={(e: PointerEvent) => {
        dragStartX = e.sceneX;
        dragStartY = e.sceneY;
        pointerMoved = false;
      }}
      onDragBegin={() => {
        dragging = true;
        pointerMoved = true;
      }}
      onDragBy={(dx, dy) => {
        if (!dragging) return;
        dragStartX += dx;
        dragStartY += dy;
        if (!reduceMotion()) {
          dxSpring.set(resistance(dx), true);
          dySpring.set(resistance(dy), true);
        }
      }}
      onDragEnd={() => {
        if (!dragging) return;
        dragging = false;
        dxSpring.set(0);
        dySpring.set(0);
        if (activeIdx() >= 0) {
          triggerRow(activeIdx());
        }
        setTimeout(() => {
          pointerMoved = false;
        }, 40);
      }}
      onKeyDown={(e) => {
        if (e.key === "ArrowDown") {
          e.preventDefault();
          moveFocus(1);
        } else if (e.key === "ArrowUp") {
          e.preventDefault();
          moveFocus(-1);
        } else if (e.key === "Home") {
          e.preventDefault();
          moveFocus("first");
        } else if (e.key === "End") {
          e.preventDefault();
          moveFocus("last");
        } else if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          if (activeIdx() >= 0) triggerRow(activeIdx());
        } else if (e.key === "Escape") {
          e.preventDefault();
          props.onClose();
        } else {
          handleTypeAhead(e.key);
        }
      }}
      style={[
        {
          width: cardWidth(),
          maxHeight: props.maxHeight,
          borderRadius: cardRadius,
          cornerSmoothing: isSquircle(),
          borderCurve: isSquircle() ? "continuous" : "circular",
          opacity: props.opacity ?? 1,
          scale: `${reduceMotion() ? 1 : (props.scale ?? 1)} ${reduceMotion() ? 1 : (props.scale ?? 1)}` as `${number} ${number}`,
          translate: `${reduceMotion() ? 0 : dragOffsetX()}px ${reduceMotion() ? 0 : dragOffsetY()}px` as `${number}px ${number}px`,
          boxShadow:
            scheme() === "dark"
              ? "0px 16px 40px rgba(0, 0, 0, 0.48)"
              : "0px 14px 36px rgba(25, 25, 35, 0.16)",
        },
        props.style,
      ]}
    >
      <Glass
        variant="regular"
        borderRadius={cardRadius}
        blur={12}
        bend={10}
        dispersion={0.24}
        separatesTint
        tint={scheme() === "dark" ? "rgba(18, 20, 26, 0.72)" : tokens().glass}
        solidFallback={scheme() === "dark" ? "#16181E" : "#F3F5F9"}
        rimShine={0.68}
        sheen={0.05}
        style={{ width: "100%", padding: CARD_PADDING }}
      >
        <WithinGlassContext.Provider value={() => false}>
          <View style={{ position: "relative", gap: 1 }}>
            {/* Spring-animated sliding row highlight plate */}
            <View
              pointerEvents="none"
              style={{
                position: "absolute",
                left: 0,
                right: 0,
                top: plateTop(),
                height: plateHeight(),
                borderRadius: rowRadius,
                cornerSmoothing: isSquircle(),
                borderCurve: isSquircle() ? "continuous" : "circular",
                backgroundColor: tokens().highlight,
                opacity: plateOpacity(),
              }}
            />

            <Each of={props.entries} key={(_, index) => index}>
              {(entry, index) => {
                const asItem = () => entry() as MenuItem;
                const rowIdx = () => index();
                const isSelected = () => props.selectedIndex === rowIdx();
                const isDestructive = () => Boolean(asItem().destructive);
                const isDisabled = () => Boolean(asItem().disabled);
                const fgColor = () => {
                  if (isDisabled()) return tokens().muted;
                  if (isDestructive()) return tokens().destructive;
                  return tokens().foreground;
                };
                const labelText = () => {
                  const lbl = asItem().label;
                  return typeof lbl === "string" || typeof lbl === "number"
                    ? String(lbl)
                    : undefined;
                };

                return (
                  <If
                    when={entry() !== "separator"}
                    else={
                      <View
                        role="separator"
                        style={{
                          height: 0.5,
                          marginVertical: 4,
                          marginHorizontal: 10,
                          backgroundColor:
                            scheme() === "dark"
                              ? DARK_BORDER_TOKENS.hairlineDivider
                              : tokens().separator,
                        }}
                      />
                    }
                  >
                    <View
                      role={itemRole()}
                      focusable={!isDisabled()}
                      accessibilityLabel={labelText()}
                      state={{
                        selected: isSelected(),
                        disabled: isDisabled(),
                      }}
                      onLayout={(rect) => {
                        const idx = rowIdx();
                        rowRects.set(idx, { y: rect.y, height: rect.height });
                        if (activeIdx() === idx) {
                          topSpring.set(rect.y, !hasShownPlate);
                          heightSpring.set(rect.height, !hasShownPlate);
                        }
                      }}
                      onHover={() => {
                        if (!isDisabled()) activeIdx.set(rowIdx());
                      }}
                      onLeave={() => {
                        if (activeIdx() === rowIdx()) activeIdx.set(-1);
                      }}
                      onFocus={() => {
                        if (!isDisabled()) activeIdx.set(rowIdx());
                      }}
                      onClick={() => {
                        if (pointerMoved || isDisabled()) return;
                        triggerRow(rowIdx());
                      }}
                      style={{
                        minHeight: ROW_HEIGHT,
                        paddingVertical: 6,
                        paddingHorizontal: 10,
                        borderRadius: rowRadius,
                        flexDirection: "row",
                        alignItems: "center",
                        gap: 10,
                        opacity: isDisabled() ? 0.5 : 1,
                      }}
                    >
                      <If when={hasCheckColumn()}>
                        <View
                          pointerEvents="none"
                          style={{
                            width: 16,
                            height: 16,
                            alignItems: "center",
                            justifyContent: "center",
                          }}
                        >
                          <If when={isSelected()}>{props.checkMarkIcon?.(fgColor())}</If>
                        </View>
                      </If>

                      <If when={hasIcons()}>
                        <View
                          pointerEvents="none"
                          style={{
                            width: 20,
                            height: 20,
                            alignItems: "center",
                            justifyContent: "center",
                          }}
                        >
                          {asItem().icon}
                        </View>
                      </If>

                      <If
                        when={
                          typeof asItem().label === "string" || typeof asItem().label === "number"
                        }
                        else={<View style={{ flex: 1, minWidth: 0 }}>{asItem().label}</View>}
                      >
                        <Text
                          style={{
                            flex: 1,
                            fontSize: TYPOGRAPHY.body.fontSize,
                            fontWeight: isSelected() ? "600" : "400",
                            color: fgColor(),
                            numberOfLines: 1,
                            textOverflow: "ellipsis",
                          }}
                        >
                          {String(asItem().label)}
                        </Text>
                      </If>
                    </View>
                  </If>
                );
              }}
            </Each>
          </View>
        </WithinGlassContext.Provider>
      </Glass>
    </View>
  );
}

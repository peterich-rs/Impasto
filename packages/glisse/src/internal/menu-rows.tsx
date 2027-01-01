import {
  cleanup,
  effect,
  signal,
  Text,
  View,
  type Child,
  type MotionBindings,
  type MotionReadable,
  type Node,
  type PointerEvent,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion, div } from "impasto/motion";
import { Glass } from "../glass";
import { createMotionSpring } from "./motion";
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
  scaleMotion?: MotionReadable;
  opacityMotion?: MotionReadable;
  style?: StyleProp<ViewStyle>;
}

/**
 * Shared Liquid Glass menu card (`radius.xl = 16pt`, `6pt` padding, concentric `radius.sm = 10pt`
 * sliding highlight plate, `0.5pt` hairline dividers, and `separatesTint` dark glass optics).
 */
export function MenuCard(props: MenuCardProps) {
  const { scheme, tokens, cornerShape, reduceMotion } = useGlisseTheme();
  const activeIdx = signal<number>(-1);
  const cardNode = signal<Node | null>(null);
  const plateNode = signal<Node | null>(null);

  const rowRects = new Map<number, { y: number; height: number }>();
  const rowNodes = new Map<number, Node>();
  const topSpring = createMotionSpring(0, ...PLATE_SPRING, reduceMotion);
  const heightSpring = createMotionSpring(ROW_HEIGHT, ...PLATE_SPRING, reduceMotion);
  const heightScale = div(heightSpring.value, ROW_HEIGHT);
  const opacitySpring = createMotionSpring(0, 560, 42, reduceMotion);
  const dxSpring = createMotionSpring(0, 460, 34, reduceMotion);
  const dySpring = createMotionSpring(0, 460, 34, reduceMotion);

  cleanup(() => heightScale.dispose());

  effect(() => {
    const node = cardNode();
    if (!node) return;
    const bindings: MotionBindings = {};
    if (!reduceMotion()) {
      bindings.translateX = dxSpring.value;
      bindings.translateY = dySpring.value;
      if (props.scaleMotion) bindings.scale = props.scaleMotion;
    }
    if (props.opacityMotion) bindings.opacity = props.opacityMotion;
    if (Object.keys(bindings).length === 0) return;
    const unbind = bindMotion(node, bindings);
    cleanup(unbind);
  });

  effect(() => {
    const node = plateNode();
    if (!node) return;
    const unbind = bindMotion(node, {
      translateY: topSpring.value,
      scaleY: heightScale,
      opacity: opacitySpring.value,
    });
    cleanup(unbind);
  });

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
    const cached = rowRects.get(idx);
    const node = rowNodes.get(idx);
    const r = cached
      ? node
        ? { y: node.rect().y, height: node.rect().height }
        : cached
      : undefined;
    if (!r) return;
    if (!hasShownPlate) {
      hasShownPlate = true;
      topSpring.set(r.y, { instant: true });
      heightSpring.set(r.height, { instant: true });
    } else {
      topSpring.set(r.y);
      heightSpring.set(r.height);
    }
    opacitySpring.set(1);
  });

  cleanup(() => {
    if (typeTimer !== null) clearTimeout(typeTimer);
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
      ref={cardNode}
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
          dxSpring.set(resistance(dx), { instant: true });
          dySpring.set(resistance(dy), { instant: true });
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
          opacity: props.opacityMotion ? undefined : (props.opacity ?? 1),
          scale: props.scaleMotion
            ? undefined
            : (`${reduceMotion() ? 1 : (props.scale ?? 1)} ${reduceMotion() ? 1 : (props.scale ?? 1)}` as `${number} ${number}`),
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
            {/* Native MotionGraph sliding row highlight plate (zero layout reflow) */}
            <View
              ref={plateNode}
              pointerEvents="none"
              style={{
                position: "absolute",
                left: 0,
                right: 0,
                top: 0,
                height: ROW_HEIGHT,
                transformOrigin: "50% 0%",
                borderRadius: rowRadius,
                cornerSmoothing: isSquircle(),
                borderCurve: isSquircle() ? "continuous" : "circular",
                backgroundColor: tokens().highlight,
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
                      ref={(node) => {
                        const idx = rowIdx();
                        if (node) rowNodes.set(idx, node);
                        else rowNodes.delete(idx);
                      }}
                      role={itemRole()}
                      focusable={!isDisabled()}
                      accessibilityLabel={labelText()}
                      state={{
                        selected: isSelected(),
                        disabled: isDisabled(),
                      }}
                      onSizeChange={(size) => {
                        const idx = rowIdx();
                        const node = rowNodes.get(idx);
                        const y = node ? node.rect().y : (rowRects.get(idx)?.y ?? 0);
                        rowRects.set(idx, { y, height: size.height });
                        if (activeIdx() === idx) {
                          topSpring.set(y, { instant: !hasShownPlate });
                          heightSpring.set(size.height, { instant: !hasShownPlate });
                        }
                      }}
                      onPointerEnter={() => {
                        if (!isDisabled()) activeIdx.set(rowIdx());
                      }}
                      onPointerLeave={() => {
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

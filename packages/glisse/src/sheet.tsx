import {
  cleanup,
  effect,
  onBack,
  registerTopLayer,
  signal,
  split,
  Text,
  View,
  windowMetrics,
  type Child,
  type GestureEvent,
  type Node,
  type PointerEvent,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { bindMotion } from "impasto/motion";
import { AuroraBackdrop } from "./aurora-shell";
import { Button } from "./button";
import { forwardNodeRef, Glass } from "./glass";
import { useControllable } from "./internal/controllable";
import { CrossIcon } from "./internal/icons";
import { createMotionSpring } from "./internal/motion";
import {
  ControlSizeContext,
  DARK_INK_TOKENS,
  DialogDepthContext,
  RADIUS,
  SPACE,
  useGlisseTheme,
  WithinGlassContext,
  withAlpha,
  type AuroraPresetName,
  type ControlSize,
} from "./internal/tokens";
import { ScrollArea } from "./scroll-area";

export type SheetSnapPoint = number | string;

export interface SheetProps extends Omit<ViewProps, "title"> {
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  snapPoints?: readonly SheetSnapPoint[];
  activeSnapPoint?: SheetSnapPoint | null;
  setActiveSnapPoint?: (snapPoint: SheetSnapPoint | null) => void;
  dismissible?: boolean;
  fadeFromIndex?: number;
  handle?: boolean;
  title?: Child;
  closeButton?: boolean;
  action?: Child;
  fullWidth?: boolean;
  preset?: AuroraPresetName;
  size?: ControlSize;
  children?: Child;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

const CLOSE_FRAC = 0.25;
const FLICK_VELOCITY = 400; // pt/s
const SETTLE = [380, 39] as const;
const THROWN = [380, 31] as const;

const SHEET_KEYS = [
  "open",
  "defaultOpen",
  "onOpenChange",
  "snapPoints",
  "activeSnapPoint",
  "setActiveSnapPoint",
  "dismissible",
  "fadeFromIndex",
  "handle",
  "title",
  "closeButton",
  "action",
  "fullWidth",
  "preset",
  "size",
  "children",
  "style",
  "ref",
  "accessibilityLabel",
] as const;

function resolveSnapHeight(point: SheetSnapPoint, winH: number): number {
  if (typeof point === "number") {
    return point <= 1 ? point * winH : point;
  }
  const n = parseFloat(point);
  if (!Number.isFinite(n)) return winH * 0.5;
  return point.trim().endsWith("%") ? (n / 100) * winH : n;
}

function rubberBand(past: number, room: number): number {
  const r = Math.max(room, 60);
  return (1 - 1 / ((past * 0.55) / r + 1)) * r;
}

/**
 * Multi-detent Liquid Glass / Floating Aurora bottom sheet with spring drag physics
 * and swipe-to-dismiss.
 */
export function Sheet(props: SheetProps) {
  const [own, rest] = split(props, [...SHEET_KEYS]);
  const { scheme, tokens, cornerShape, reduceMotion, highContrast } = useGlisseTheme();
  const depth = DialogDepthContext()();

  const [open, setOpen] = useControllable(
    () => own.open,
    own.defaultOpen ?? false,
    own.onOpenChange,
  );

  const [activeSnap, setActiveSnap] = useControllable<SheetSnapPoint | null>(
    () => own.activeSnapPoint,
    own.snapPoints?.[0] ?? null,
    own.setActiveSnapPoint,
  );

  const mounted = signal(open());
  const contentHeight = signal(340);
  const scrimNode = signal<Node | null>(null);
  const panelNode = signal<Node | null>(null);
  const draggingSignal = signal(false);

  const metrics = () => windowMetrics();
  const isFullWidth = () => Boolean(own.fullWidth);
  const gap = () => (isFullWidth() ? 0 : metrics().width >= 700 ? 20 : 8);
  const safeBottom = () => metrics().safeAreaInsets.bottom ?? 0;
  const maxSheetHeight = () =>
    Math.max(180, metrics().height - (isFullWidth() ? 24 : gap() * 2 + 18));

  const sortedSnaps = (): { point: SheetSnapPoint | null; height: number }[] => {
    const pts = own.snapPoints;
    const maxH = maxSheetHeight();
    if (!pts || pts.length === 0) {
      return [{ point: null, height: Math.min(maxH, Math.max(160, contentHeight())) }];
    }
    return pts
      .map((point) => ({
        point,
        height: Math.min(maxH, Math.max(120, resolveSnapHeight(point, metrics().height))),
      }))
      .sort((a, b) => a.height - b.height);
  };

  const snapOffsets = () => {
    const snaps = sortedSnaps();
    const tallest = snaps[snaps.length - 1]!.height;
    return {
      tallest,
      closed: tallest + 64,
      rests: snaps.map((s) => ({
        point: s.point,
        height: s.height,
        offset: tallest - s.height,
      })),
    };
  };

  const activeIndex = () => {
    const { rests } = snapOffsets();
    const cur = activeSnap();
    if (cur != null) {
      const idx = rests.findIndex((r) => r.point === cur);
      if (idx >= 0) return idx;
    }
    return rests.length - 1;
  };

  let closing = false;
  let dragging = false;
  let dragStartOffset = 0;

  const ySpring = createMotionSpring(500, ...SETTLE, reduceMotion);

  effect(() => {
    const node = panelNode();
    if (!node) return;
    const unbind = bindMotion(node, { translateY: ySpring.value });
    cleanup(unbind);
  });

  effect(() => {
    const node = scrimNode();
    if (!node) return;
    const { closed, rests } = snapOffsets();
    const fromIdx = Math.min(own.fadeFromIndex ?? rests.length - 1, rests.length - 1);
    const dimAt = rests[Math.max(0, fromIdx)]?.offset ?? 0;
    const clearAt = fromIdx > 0 ? rests[fromIdx - 1]!.offset : closed;
    const high = Math.max(dimAt + 1, clearAt);
    const scrimOpacity = ySpring.value.interpolate({
      inputRange: [dimAt, high],
      outputRange: [1, 0],
      extrapolate: "clamp",
    });
    const unbind = bindMotion(node, { opacity: scrimOpacity });
    cleanup(() => {
      unbind();
      scrimOpacity.dispose();
    });
  });

  effect(() => {
    const { closed, rests } = snapOffsets();
    if (open()) {
      const wasMounted = mounted();
      closing = false;
      mounted.set(true);
      const goal = rests[activeIndex()]?.offset ?? 0;
      if (!wasMounted) {
        ySpring.set(closed, { instant: true });
      }
      if (!dragging) {
        ySpring.tune(...SETTLE);
        ySpring.set(goal);
      }
    } else if (mounted() && !closing) {
      closing = true;
      ySpring.tune(...SETTLE);
      ySpring.set(closed, {
        restDisplacement: 6,
        restVelocity: 60,
        onComplete: (finished) => {
          if (finished && !open()) {
            closing = false;
            mounted.set(false);
          }
        },
      });
    }
  });

  const isDismissible = () => own.dismissible !== false;

  const dismiss = () => {
    if (!isDismissible() || !open()) return;
    setOpen(false);
  };

  const forceClose = () => {
    if (open()) setOpen(false);
  };

  const sheetWidth = () => {
    const winW = metrics().width;
    if (isFullWidth()) return winW;
    return Math.min(Math.max(240, winW - gap() * 2), 560);
  };

  const radius = () => (isFullWidth() ? RADIUS["2xl"] : RADIUS["4xl"]); // 22pt or 26pt
  const showHandle = () => own.handle !== false;
  const hasHeader = () => own.title != null || own.closeButton || own.action != null;
  const isSquircle = () => cornerShape() === "squircle";

  const disposeBack = onBack(() => {
    if (!open()) return false;
    if (isDismissible()) setOpen(false);
    return true;
  });

  const sheetBody = () => (
    <WithinGlassContext.Provider value={() => false}>
      <View
        style={{
          width: "100%",
          height: own.snapPoints?.length ? "100%" : undefined,
          maxHeight: maxSheetHeight(),
        }}
      >
        <If when={showHandle()}>
          <View
            style={{
              alignItems: "center",
              justifyContent: "center",
              paddingTop: 10,
              paddingBottom: hasHeader() ? 2 : 6,
            }}
          >
            <View
              style={{
                width: 36,
                height: 5,
                borderRadius: 2.5,
                backgroundColor: withAlpha(
                  scheme() === "dark" ? DARK_INK_TOKENS.primary : tokens().foreground,
                  0.28,
                ),
              }}
            />
          </View>
        </If>

        <If when={hasHeader()}>
          <View
            style={{
              minHeight: 46,
              paddingHorizontal: SPACE[4],
              paddingTop: 4,
              paddingBottom: 6,
              flexDirection: "row",
              alignItems: "center",
              gap: SPACE["2_5"],
            }}
          >
            <If when={Boolean(own.closeButton) && own.action != null}>
              <Button
                size="sm"
                accessibilityLabel="Close"
                icon={
                  <CrossIcon
                    size={11}
                    color={scheme() === "dark" ? "rgba(255, 255, 255, 0.86)" : tokens().foreground}
                    strokeWidth={2.0}
                  />
                }
                onClick={forceClose}
              />
            </If>

            <View style={{ flex: 1, minWidth: 0, alignItems: "center", justifyContent: "center" }}>
              <If when={own.title != null}>
                <If
                  when={typeof own.title === "string" || typeof own.title === "number"}
                  else={own.title}
                >
                  <Text
                    style={{
                      fontSize: 16,
                      fontWeight: "600",
                      color: scheme() === "dark" ? DARK_INK_TOKENS.primary : tokens().foreground,
                      numberOfLines: 1,
                      textOverflow: "ellipsis",
                    }}
                  >
                    {String(own.title)}
                  </Text>
                </If>
              </If>
            </View>

            <If when={own.action != null}>{own.action}</If>

            <If when={Boolean(own.closeButton) && own.action == null}>
              <Button
                size="sm"
                accessibilityLabel="Close"
                icon={
                  <CrossIcon
                    size={11}
                    color={scheme() === "dark" ? "rgba(255, 255, 255, 0.86)" : tokens().foreground}
                    strokeWidth={2.0}
                  />
                }
                onClick={forceClose}
              />
            </If>
          </View>
        </If>

        <ScrollArea style={{ flexShrink: 1 }}>
          <View
            onSizeChange={(size) => {
              const overhead = (showHandle() ? 22 : 0) + (hasHeader() ? 56 : 0);
              const next = size.height + overhead;
              if (contentHeight() !== next) contentHeight.set(next);
            }}
            style={{
              paddingHorizontal: SPACE[5],
              paddingTop: SPACE[3],
              paddingBottom: isFullWidth() ? 24 + safeBottom() : SPACE[5],
              gap: SPACE[3],
            }}
          >
            {own.children}
          </View>
        </ScrollArea>
      </View>
    </WithinGlassContext.Provider>
  );

  const disposeTop = registerTopLayer(() => (
    <If when={mounted()}>
      <DialogDepthContext.Provider value={() => depth + 1}>
        <ControlSizeContext.Provider value={() => own.size ?? "lg"}>
          <View
            pointerEvents={open() ? "auto" : "none"}
            role="dialog"
            focusable
            accessibilityLabel={
              own.accessibilityLabel ?? (typeof own.title === "string" ? own.title : "Sheet")
            }
            onPointerDown={(e: PointerEvent) => {
              e.stopPropagation();
              dismiss();
            }}
            onClick={(e: GestureEvent) => e.stopPropagation()}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                e.preventDefault();
                dismiss();
              }
            }}
            style={{
              position: "absolute",
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              justifyContent: "flex-end",
              alignItems: "center",
              paddingBottom: isFullWidth() ? 0 : gap() + safeBottom(),
            }}
          >
            {/* Progressive scrim */}
            <View
              ref={scrimNode}
              pointerEvents="none"
              style={{
                position: "absolute",
                top: 0,
                right: 0,
                bottom: 0,
                left: 0,
                backgroundColor: tokens().scrim,
              }}
            />

            {/* Draggable Liquid Glass / Aurora Sheet Panel */}
            <View
              {...rest}
              ref={(node) => {
                panelNode.set(node);
                forwardNodeRef(own.ref, node);
              }}
              recognizers={{ drag: "vertical", tap: true }}
              onPointerDown={(e: PointerEvent) => e.stopPropagation()}
              onClick={(e: GestureEvent) => e.stopPropagation()}
              onDragBegin={() => {
                dragging = true;
                draggingSignal.set(true);
                dragStartOffset = ySpring.get();
              }}
              onDragBy={(_, dy) => {
                if (!dragging) return;
                const { closed } = snapOffsets();
                const raw = dragStartOffset + dy;
                dragStartOffset = raw;
                const offset = raw < 0 ? -rubberBand(-raw, 120) : Math.min(closed, raw);
                ySpring.set(offset, { instant: true });
              }}
              onDragEnd={(_, vy) => {
                if (!dragging) return;
                dragging = false;
                draggingSignal.set(false);
                const { tallest, closed, rests } = snapOffsets();
                const current = ySpring.get();
                const lowestRest = rests[0]!.offset;
                const dismissThreshold = lowestRest + tallest * CLOSE_FRAC;
                if (
                  isDismissible() &&
                  (vy > FLICK_VELOCITY || (current > dismissThreshold && vy >= -120))
                ) {
                  closing = true;
                  ySpring.tune(...THROWN);
                  ySpring.set(closed, {
                    velocity: vy,
                    restDisplacement: 6,
                    restVelocity: 60,
                    onComplete: (finished) => {
                      if (finished && !open()) {
                        closing = false;
                        mounted.set(false);
                      }
                    },
                  });
                  setOpen(false);
                  return;
                }
                const projected = current + vy * 0.08;
                let nearestIdx = 0;
                let bestDist = Infinity;
                rests.forEach((r, idx) => {
                  const d = Math.abs(r.offset - projected);
                  if (d < bestDist) {
                    bestDist = d;
                    nearestIdx = idx;
                  }
                });
                const chosen = rests[nearestIdx]!;
                const [stiffness, damping] = Math.abs(vy) > 100 ? THROWN : SETTLE;
                ySpring.tune(stiffness, damping);
                ySpring.set(chosen.offset, { velocity: vy });
                if (chosen.point !== null) {
                  setActiveSnap(chosen.point);
                }
              }}
              style={[
                {
                  width: sheetWidth(),
                  height: own.snapPoints?.length ? snapOffsets().tallest : undefined,
                  maxHeight: maxSheetHeight(),
                  borderRadius: radius(),
                  borderBottomLeftRadius: isFullWidth() ? 0 : radius(),
                  borderBottomRightRadius: isFullWidth() ? 0 : radius(),
                  cornerSmoothing: isSquircle(),
                  borderCurve: isSquircle() ? "continuous" : "circular",
                  overflow: "hidden",
                  boxShadow:
                    scheme() === "dark"
                      ? "0px 12px 44px rgba(0, 0, 0, 0.56)"
                      : "0px 12px 40px rgba(25, 25, 35, 0.2)",
                },
                own.style,
              ]}
            >
              <If
                when={scheme() === "dark"}
                else={
                  <Glass
                    variant="regular"
                    borderRadius={radius()}
                    blur={16}
                    bend={10}
                    dispersion={0.26}
                    tint={tokens().glass}
                    style={{
                      width: "100%",
                      height: own.snapPoints?.length ? "100%" : undefined,
                      maxHeight: maxSheetHeight(),
                    }}
                  >
                    {sheetBody()}
                  </Glass>
                }
              >
                <View
                  style={{
                    width: "100%",
                    height: own.snapPoints?.length ? "100%" : undefined,
                    maxHeight: maxSheetHeight(),
                    position: "relative",
                  }}
                >
                  <AuroraBackdrop
                    preset={own.preset ?? "brandBlue"}
                    radius={radius()}
                    borderWidth={highContrast() ? 1.0 : 0.75}
                  />
                  {sheetBody()}
                </View>
              </If>
            </View>
          </View>
        </ControlSizeContext.Provider>
      </DialogDepthContext.Provider>
    </If>
  ));

  cleanup(() => {
    disposeBack();
    disposeTop();
  });

  return null;
}

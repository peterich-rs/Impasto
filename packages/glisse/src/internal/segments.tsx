import {
  cleanup,
  effect,
  signal,
  split,
  Text,
  View,
  type Child,
  type GestureEvent,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { forwardNodeRef, Glass } from "../glass";
import { useControllable } from "./controllable";
import { createSpring } from "./spring";
import {
  ACCENT_TOKENS,
  CONTROL_SIZES,
  DARK_BORDER_TOKENS,
  DARK_INK_TOKENS,
  DARK_SURFACE_TOKENS,
  GlassText,
  RADIUS,
  concentricRadius,
  resolveControlSize,
  useGlisseTheme,
  WithinGlassContext,
  type ControlSize,
} from "./tokens";

export interface SegmentItemBase {
  value: string;
  label: Child;
  icon?: Child;
  href?: string;
}

const REST_X = [1024, 58.9] as const;
const REST_LIFT = [676, 47.8] as const;
const DRAG_X = [2500, 94] as const;
const DRAG_LIFT = [576, 44.2] as const;

export interface SegmentsProps extends ViewProps {
  kind: "tabs" | "segmented";
  items: readonly SegmentItemBase[];
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string) => void;
  onNavigate?: (href: string, item: SegmentItemBase) => void;
  size?: ControlSize;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

const SEGMENTS_KEYS = [
  "kind",
  "items",
  "value",
  "defaultValue",
  "onValueChange",
  "onNavigate",
  "size",
  "style",
  "ref",
  "onKeyDown",
] as const;

/**
 * Shared sliding-lens control implementing both `TabBar` and `SegmentedControl`:
 * spring-animated selection, horizontal drag tracking, and live `.clear` optical glass lens.
 */
export function Segments(props: SegmentsProps) {
  const [own, rest] = split(props, [...SEGMENTS_KEYS]);
  const { scheme, tokens, cornerShape, reduceMotion, reduceTransparency, highContrast } =
    useGlisseTheme();
  const withinGlass = WithinGlassContext();

  const items = () => own.items ?? [];

  const [selectedValue, setSelectedValue] = useControllable<string | null>(
    () => own.value,
    own.defaultValue ?? items()[0]?.value ?? null,
    (next) => {
      if (next !== null) own.onValueChange?.(next);
    },
  );

  const isSegmented = () => own.kind === "segmented";
  const hasIcons = () => !isSegmented() && items().some((item) => item.icon != null);
  const sizeKey = () => resolveControlSize(own.size, "md");
  const segMetrics = () => CONTROL_SIZES[sizeKey()];

  const padding = () => (isSegmented() ? 3 : 4);
  const thumbInset = () => 0;
  const rowHeight = () => {
    if (isSegmented()) return segMetrics().height - padding() * 2;
    return hasIcons() ? 52 : 34;
  };
  const outerHeight = () => rowHeight() + padding() * 2;
  const barWidth = signal(0);

  const count = () => Math.max(1, items().length);
  const slotWidth = () => Math.max(24, (barWidth() - padding() * 2) / count());
  const thumbWidth = () => Math.max(20, slotWidth() - thumbInset() * 2);

  const activeIndex = () => items().findIndex((item) => item.value === selectedValue());

  const xPos = signal(0);
  const liftVal = signal(0);
  const initialized = signal(false);

  const xSpring = createSpring(0, ...REST_X, (v) => xPos.set(v), reduceMotion);
  const liftSpring = createSpring(0, ...REST_LIFT, (v) => liftVal.set(v), reduceMotion);

  let dragging = false;
  let pointerMoved = false;
  let dragStartX = 0;

  const targetXForIndex = (idx: number) => (idx < 0 ? 0 : idx * slotWidth());

  effect(() => {
    const idx = activeIndex();
    const target = targetXForIndex(idx);
    if (!initialized() && barWidth() > 0) {
      xSpring.set(target, true);
      initialized.set(true);
    } else if (!dragging && Math.abs(xSpring.target() - target) > 0.25) {
      xSpring.tune(...REST_X);
      xSpring.set(target);
    }
  });

  cleanup(() => {
    xSpring.stop();
    liftSpring.stop();
  });

  const commitIndex = (idx: number) => {
    const item = items()[idx];
    if (!item) return;
    setSelectedValue(item.value);
    if (item.href) own.onNavigate?.(item.href, item);
  };

  const clampSlotX = (raw: number) => Math.max(0, Math.min((count() - 1) * slotWidth(), raw));
  const indexFromX = (x: number) =>
    Math.max(0, Math.min(count() - 1, Math.round(x / Math.max(1, slotWidth()))));
  const indexFromLocalX = (localX: number) => {
    const rel = localX - padding();
    return Math.max(0, Math.min(count() - 1, Math.floor(rel / Math.max(1, slotWidth()))));
  };

  const barRadius = () => (isSegmented() ? RADIUS.md : outerHeight() * 0.5);
  const thumbRadius = () =>
    isSegmented() ? concentricRadius(barRadius(), padding()) : rowHeight() * 0.5;

  const growX = () => (isSegmented() ? 8 : 14);
  const growY = () => (isSegmented() ? 5 : 10);
  const currentLift = () => (reduceMotion() ? 0 : liftVal());
  const lensScaleX = () => 1 + (growX() / Math.max(20, thumbWidth())) * currentLift();
  const lensScaleY = () => 1 + (growY() / Math.max(16, rowHeight())) * currentLift();
  const isLifted = () => currentLift() > 0.02;
  const isSquircle = () => isSegmented() && cornerShape() === "squircle";

  const segmentTrackBg = () => {
    if (scheme() === "dark") {
      return reduceTransparency()
        ? DARK_SURFACE_TOKENS.segmentTrackSolid
        : DARK_SURFACE_TOKENS.segmentTrack;
    }
    return reduceTransparency() ? "rgba(220, 224, 232, 0.85)" : tokens().segmentTrack;
  };

  const outerContainer = (body: () => Child) => {
    const t = tokens();
    if (isSegmented()) {
      return (
        <View
          style={{
            height: outerHeight(),
            padding: padding(),
            borderRadius: barRadius(),
            cornerSmoothing: isSquircle(),
            borderCurve: isSquircle() ? "continuous" : "circular",
            backgroundColor: segmentTrackBg(),
            borderWidth: 0.5,
            borderColor: highContrast()
              ? DARK_BORDER_TOKENS.highContrastStroke
              : scheme() === "dark"
                ? DARK_BORDER_TOKENS.cardSubtle
                : t.surfaceEdge,
          }}
        >
          {body()}
        </View>
      );
    }

    // TabBar capsule field glass
    return (
      <Glass
        variant="default"
        shape="capsule"
        rimMode="along"
        within={false}
        borderRadius={barRadius()}
        tint={withinGlass() ? t.within : t.fieldGlass}
        solidFallback={scheme() === "dark" ? DARK_SURFACE_TOKENS.islandDarkCardSolid : "#F3F5F9"}
        blur={3}
        saturation={t.fieldSaturate}
        gain={t.fieldGain}
        bend={10}
        dispersion={0.36}
        rimShine={t.fieldShine}
        sheen={0}
        style={{
          height: outerHeight(),
          padding: padding(),
        }}
      >
        {body()}
      </Glass>
    );
  };

  const renderSegmentContent = () => {
    return (
      <View style={{ flex: 1, flexDirection: "row", alignItems: "center", position: "relative" }}>
        {/* Resting Liquid Glass thumb */}
        <If when={activeIndex() >= 0 || dragging}>
          <View
            pointerEvents="none"
            style={{
              position: "absolute",
              left: thumbInset(),
              top: 0,
              width: thumbWidth(),
              height: rowHeight(),
              opacity: Math.max(0, 1 - currentLift() * 0.85),
              translate: `${xPos()}px 0px` as `${number}px ${number}px`,
              scale: `${lensScaleX()} ${lensScaleY()}` as `${number} ${number}`,
            }}
          >
            <Glass
              variant="clear"
              shape={isSegmented() ? "rounded" : "capsule"}
              rimMode="bezel"
              within={false}
              borderRadius={thumbRadius()}
              tint={
                scheme() === "dark"
                  ? "rgba(255, 255, 255, 0.15)"
                  : "rgba(255, 255, 255, 0.72)"
              }
              solidFallback={
                scheme() === "dark" ? "rgba(255, 255, 255, 0.22)" : "rgba(255, 255, 255, 0.94)"
              }
              blur={0}
              bend={8}
              dispersion={0.28}
              rimShine={scheme() === "dark" ? 0.28 : 0.42}
              sheen={0}
              style={{
                width: thumbWidth(),
                height: rowHeight(),
              }}
            />
          </View>
        </If>

        {/* Tab / segment labels */}
        <Each of={items()} key={(item) => item.value}>
          {(item, index) => {
            const isSelected = () => item().value === selectedValue();
            const labelColor = () => {
              const t = tokens();
              if (isSegmented()) {
                return isSelected()
                  ? scheme() === "dark"
                    ? DARK_INK_TOKENS.primary
                    : "#0F0F0F"
                  : scheme() === "dark"
                    ? DARK_INK_TOKENS.secondary
                    : t.muted;
              }
              return isSelected()
                ? scheme() === "dark"
                  ? DARK_INK_TOKENS.primary
                  : ACCENT_TOKENS.blue
                : scheme() === "dark"
                  ? DARK_INK_TOKENS.secondary
                  : t.foreground;
            };
            const textSize = () => {
              if (!isSegmented() && hasIcons()) return 10;
              return isSegmented() ? Math.min(13, segMetrics().fontSize) : 13;
            };
            const labelNode = () => item().label;
            const roleName = () => (isSegmented() ? "radio" : "tab");
            const accessibleName = () => {
              const l = item().label;
              return typeof l === "string" || typeof l === "number" ? String(l) : item().value;
            };

            return (
              <View
                role={roleName()}
                focusable
                accessibilityLabel={accessibleName()}
                state={
                  isSegmented()
                    ? { selected: isSelected(), checked: isSelected() }
                    : { selected: isSelected() }
                }
                onClick={() => {
                  if (pointerMoved) return;
                  commitIndex(index());
                }}
                style={{
                  flex: 1,
                  height: rowHeight(),
                  borderRadius: thumbRadius(),
                  alignItems: "center",
                  justifyContent: "center",
                  flexDirection: "column",
                  gap: hasIcons() ? 2 : 0,
                  paddingHorizontal: 8,
                }}
              >
                <If when={item().icon != null}>
                  <View
                    pointerEvents="none"
                    style={{
                      width: 22,
                      height: 22,
                      alignItems: "center",
                      justifyContent: "center",
                    }}
                  >
                    {item().icon}
                  </View>
                </If>
                <If
                  when={typeof labelNode() === "string" || typeof labelNode() === "number"}
                  else={labelNode()}
                >
                  <GlassText
                    shadow={isSelected()}
                    style={{
                      fontSize: textSize(),
                      fontWeight: isSelected() ? "600" : "500",
                      color: labelColor(),
                      numberOfLines: 1,
                      textOverflow: "ellipsis",
                    }}
                  >
                    {String(labelNode())}
                  </GlassText>
                </If>
              </View>
            );
          }}
        </Each>

        {/* Lifted Liquid Glass magnifying lens while pressed or dragged */}
        <If when={isLifted() && (activeIndex() >= 0 || dragging)}>
          <View
            pointerEvents="none"
            style={{
              position: "absolute",
              left: thumbInset(),
              top: 0,
              width: thumbWidth(),
              height: rowHeight(),
              translate: `${xPos()}px 0px` as `${number}px ${number}px`,
              scale: `${lensScaleX()} ${lensScaleY()}` as `${number} ${number}`,
              opacity: Math.min(1, currentLift() * 1.15),
            }}
          >
            <Glass
              variant="clear"
              rimMode="lens"
              shape={isSegmented() ? "rounded" : "capsule"}
              within={false}
              borderRadius={thumbRadius()}
              blur={0}
              depth={4}
              bend={11}
              dispersion={0.58}
              zoom={1.1}
              rimShine={0.86}
              sheen={0}
              tint={scheme() === "dark" ? "rgba(255, 255, 255, 0.08)" : "rgba(255, 255, 255, 0.14)"}
              style={{ width: thumbWidth(), height: rowHeight() }}
            />
          </View>
        </If>
      </View>
    );
  };

  const maxChars = () =>
    items().reduce(
      (m, it) => (typeof it.label === "string" ? Math.max(m, it.label.length) : m),
      0,
    );
  const minSlot = () =>
    Math.max(isSegmented() ? 66 : hasIcons() ? 72 : 80, Math.ceil(maxChars() * 7.5 + 22));

  return (
    <View
      role={isSegmented() ? "radiogroup" : "tablist"}
      focusGroup={{ orientation: "horizontal", loop: true }}
      dragClaim="horizontal"
      recognizers={{ drag: "horizontal", tap: true }}
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      onLayout={(rect) => {
        barWidth.set(rect.width);
      }}
      onPress={() => {
        pointerMoved = false;
        if (!reduceMotion()) {
          liftSpring.tune(...REST_LIFT);
          liftSpring.set(1);
        }
      }}
      onRelease={() => {
        if (!dragging) {
          liftSpring.tune(...REST_LIFT);
          liftSpring.set(0);
        }
      }}
      onDragBegin={() => {
        dragging = true;
        pointerMoved = true;
        dragStartX = xSpring.get();
        xSpring.tune(...DRAG_X);
        if (!reduceMotion()) {
          liftSpring.tune(...DRAG_LIFT);
          liftSpring.set(1);
        }
      }}
      onDragBy={(dx) => {
        if (!dragging) return;
        dragStartX = clampSlotX(dragStartX + dx);
        xSpring.set(dragStartX);
      }}
      onDragEnd={(vx) => {
        if (!dragging) return;
        dragging = false;
        const projected = clampSlotX(dragStartX + vx * 0.045);
        const nextIdx = indexFromX(projected);
        xSpring.tune(...REST_X);
        liftSpring.tune(...REST_LIFT);
        liftSpring.set(0);
        xSpring.set(targetXForIndex(nextIdx));
        commitIndex(nextIdx);
        setTimeout(() => {
          pointerMoved = false;
        }, 50);
      }}
      onClick={(e: GestureEvent) => {
        if (pointerMoved) return;
        const hitIdx = indexFromLocalX(e.localX);
        commitIndex(hitIdx);
      }}
      onKeyDown={(e) => {
        const cur = activeIndex();
        if (e.key === "ArrowRight") {
          e.preventDefault();
          commitIndex(cur < 0 ? 0 : (cur + 1) % count());
        } else if (e.key === "ArrowLeft") {
          e.preventDefault();
          commitIndex(cur < 0 ? count() - 1 : (cur - 1 + count()) % count());
        } else if (e.key === "Home") {
          e.preventDefault();
          commitIndex(0);
        } else if (e.key === "End") {
          e.preventDefault();
          commitIndex(count() - 1);
        }
        own.onKeyDown?.(e);
      }}
      style={[
        {
          minWidth: items().length * minSlot(),
          alignSelf: isSegmented() ? "flex-start" : "auto",
        },
        own.style,
      ]}
    >
      {outerContainer(renderSegmentContent)}
    </View>
  );
}

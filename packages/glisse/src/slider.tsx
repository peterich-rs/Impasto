import {
  cleanup,
  effect,
  signal,
  split,
  View,
  type GestureEvent,
  type Node,
  type Ref,
  type ViewProps,
} from "impasto";
import { add, bindMotion, mul, sub } from "impasto/motion";
import { forwardNodeRef, Glass } from "./glass";
import { useControllable } from "./internal/controllable";
import { createMotionSpring } from "./internal/motion";
import {
  ACCENT_TOKENS,
  DARK_BORDER_TOKENS,
  DARK_SURFACE_TOKENS,
  useGlisseTheme,
  WithinGlassContext,
} from "./internal/tokens";

export interface SliderProps extends Omit<ViewProps, "defaultValue"> {
  value?: number;
  defaultValue?: number;
  onValueChange?: (value: number) => void;
  min?: number;
  max?: number;
  step?: number;
  disabled?: boolean;
  ref?: Ref;
}

const SLIDER_HEIGHT = 40;
const TRACK_HEIGHT = 6;
const THUMB_WIDTH = 38;
const THUMB_HEIGHT = 24;

const SLIDER_KEYS = [
  "value",
  "defaultValue",
  "onValueChange",
  "min",
  "max",
  "step",
  "disabled",
  "style",
  "ref",
  "onClick",
  "onKeyDown",
  "onSizeChange",
] as const;

/**
 * Liquid Glass slider (`accent.blue` active fill + magnifying clear lens thumb on lift).
 */
export function Slider(props: SliderProps) {
  const [own, rest] = split(props, [...SLIDER_KEYS]);
  const { scheme, tokens, reduceMotion, reduceTransparency, highContrast } = useGlisseTheme();
  const withinGlass = WithinGlassContext();
  const width = signal(260);
  const thumbNode = signal<Node | null>(null);
  const faceNode = signal<Node | null>(null);
  const lensMounted = signal(false);

  const liftSpring = createMotionSpring(0, 580, 38, reduceMotion);
  const scaleX = add(1, mul(liftSpring.value, 0.45));
  const scaleY = add(1, mul(liftSpring.value, 0.48));
  const faceOpacity = sub(1, mul(liftSpring.value, 0.88)).clamp(0, 1);

  effect(() => {
    const node = thumbNode();
    if (!node || reduceMotion()) return;
    const unbind = bindMotion(node, { scaleX, scaleY });
    cleanup(unbind);
  });

  effect(() => {
    const node = faceNode();
    if (!node || reduceMotion()) return;
    const unbind = bindMotion(node, { opacity: faceOpacity });
    cleanup(unbind);
  });

  cleanup(() => {
    scaleX.dispose();
    scaleY.dispose();
    faceOpacity.dispose();
  });

  const liftUp = () => {
    if (reduceMotion()) return;
    lensMounted.set(true);
    liftSpring.set(1);
  };

  const liftDown = () => {
    liftSpring.set(0, {
      onComplete: (finished) => {
        if (finished && liftSpring.target() === 0) lensMounted.set(false);
      },
    });
  };

  const minVal = () => own.min ?? 0;
  const maxVal = () => own.max ?? 100;
  const stepVal = () => (own.step !== undefined && own.step > 0 ? own.step : 1);

  const [value, setValue] = useControllable(
    () => own.value,
    own.defaultValue ?? minVal(),
    own.onValueChange,
  );

  let dragging = false;
  let pointerMoved = false;
  let dragStartFrac = 0;
  let dragAccumDx = 0;

  const quantize = (raw: number) => {
    const min = minVal();
    const max = maxVal();
    const s = stepVal();
    const clamped = Math.max(min, Math.min(max, raw));
    const snapped = min + Math.round((clamped - min) / s) * s;
    const decimals = (String(s).split(".")[1] ?? "").length;
    return Number(Math.max(min, Math.min(max, snapped)).toFixed(decimals));
  };

  const fraction = () => {
    const span = maxVal() - minVal();
    if (span <= 0) return 0;
    return Math.max(0, Math.min(1, (value() - minVal()) / span));
  };

  const travel = () => Math.max(1, width() - THUMB_WIDTH);
  const thumbX = () => fraction() * travel();
  const fillWidth = () => thumbX() + THUMB_WIDTH * 0.5;

  const setFromFraction = (f: number) => {
    const clamped = Math.max(0, Math.min(1, f));
    const next = quantize(minVal() + clamped * (maxVal() - minVal()));
    if (next !== value()) setValue(next);
  };

  const trackBg = () => {
    if (withinGlass()) return tokens().within;
    if (scheme() === "dark") {
      return reduceTransparency()
        ? DARK_SURFACE_TOKENS.segmentTrackSolid
        : DARK_SURFACE_TOKENS.segmentTrack;
    }
    return tokens().rail;
  };

  return (
    <View
      role="slider"
      focusable={!own.disabled}
      state={{ disabled: Boolean(own.disabled) }}
      accessibilityValue={String(value())}
      dragClaim="horizontal"
      recognizers={{ drag: "horizontal", tap: true }}
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      onSizeChange={(size) => {
        if (width() !== size.width) width.set(size.width);
        own.onSizeChange?.(size);
      }}
      onPress={() => {
        if (own.disabled) return;
        pointerMoved = false;
        liftUp();
      }}
      onRelease={() => {
        if (!dragging) liftDown();
      }}
      onDragBegin={() => {
        if (own.disabled) return;
        dragging = true;
        pointerMoved = true;
        dragStartFrac = fraction();
        dragAccumDx = 0;
        liftUp();
      }}
      onDragBy={(dx) => {
        if (!dragging || own.disabled) return;
        dragAccumDx += dx;
        setFromFraction(dragStartFrac + dragAccumDx / travel());
      }}
      onDragEnd={() => {
        dragging = false;
        liftDown();
        setTimeout(() => {
          pointerMoved = false;
        }, 50);
      }}
      onClick={(e: GestureEvent) => {
        if (pointerMoved || own.disabled) return;
        setFromFraction((e.localX - THUMB_WIDTH * 0.5) / travel());
        liftDown();
        own.onClick?.(e);
      }}
      onKeyDown={(e) => {
        if (own.disabled) return;
        const s = stepVal();
        if (e.key === "ArrowRight" || e.key === "ArrowUp") {
          e.preventDefault();
          setValue(quantize(value() + s));
        } else if (e.key === "ArrowLeft" || e.key === "ArrowDown") {
          e.preventDefault();
          setValue(quantize(value() - s));
        } else if (e.key === "PageUp") {
          e.preventDefault();
          setValue(quantize(value() + s * 10));
        } else if (e.key === "PageDown") {
          e.preventDefault();
          setValue(quantize(value() - s * 10));
        } else if (e.key === "Home") {
          e.preventDefault();
          setValue(minVal());
        } else if (e.key === "End") {
          e.preventDefault();
          setValue(maxVal());
        }
        own.onKeyDown?.(e);
      }}
      focusVisibleStyle={{
        outlineWidth: 2,
        outlineColor: tokens().ring,
      }}
      style={[
        {
          width: "100%",
          height: SLIDER_HEIGHT,
          justifyContent: "center",
          position: "relative",
          opacity: own.disabled ? 0.45 : 1,
        },
        own.style,
      ]}
    >
      {/* Track & active fill */}
      <View
        pointerEvents="none"
        style={{
          width: "100%",
          height: TRACK_HEIGHT,
          borderRadius: TRACK_HEIGHT * 0.5,
          backgroundColor: trackBg(),
          borderWidth: 0.5,
          borderColor: highContrast()
            ? DARK_BORDER_TOKENS.highContrastStroke
            : scheme() === "dark"
              ? DARK_BORDER_TOKENS.cardSubtle
              : "rgba(15, 20, 32, 0.08)",
          overflow: "hidden",
        }}
      >
        <View
          style={{
            width: fillWidth(),
            height: TRACK_HEIGHT,
            borderRadius: TRACK_HEIGHT * 0.5,
            backgroundColor: ACCENT_TOKENS.blue,
          }}
        />
      </View>

      {/* Pill thumb lifting into magnifying Liquid Glass lens */}
      <View
        ref={thumbNode}
        pointerEvents="none"
        style={{
          position: "absolute",
          left: 0,
          top: (SLIDER_HEIGHT - THUMB_HEIGHT) * 0.5,
          width: THUMB_WIDTH,
          height: THUMB_HEIGHT,
          borderRadius: THUMB_HEIGHT * 0.5,
          translate: `${thumbX()}px 0px` as `${number}px ${number}px`,
        }}
      >
        <If when={lensMounted() && !reduceMotion()}>
          <Glass
            variant="clear"
            shape="capsule"
            rimMode="lens"
            within={false}
            borderRadius={THUMB_HEIGHT * 0.5}
            blur={0}
            depth={4}
            bend={12}
            dispersion={0.55}
            zoom={1.12}
            rimShine={0.9}
            tint={scheme() === "dark" ? "rgba(255, 255, 255, 0.08)" : "rgba(255, 255, 255, 0.14)"}
            style={{
              position: "absolute",
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
            }}
          />
        </If>
        <View
          ref={faceNode}
          pointerEvents="none"
          style={{
            position: "absolute",
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
            borderRadius: THUMB_HEIGHT * 0.5,
            backgroundColor: "rgba(255, 255, 255, 0.96)",
            boxShadow: "0px 2px 8px rgba(0, 0, 0, 0.25)",
          }}
        />
      </View>
    </View>
  );
}

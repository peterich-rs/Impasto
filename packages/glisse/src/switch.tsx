import { cleanup, effect, signal, split, View, type Node, type Ref, type ViewProps } from "impasto";
import { add, bindMotion, mul, sub } from "impasto/motion";
import { forwardNodeRef, Glass } from "./glass";
import { useControllable } from "./internal/controllable";
import { createMotionSpring } from "./internal/motion";
import {
  ACCENT_TOKENS,
  DARK_BORDER_TOKENS,
  DARK_SURFACE_TOKENS,
  useGlisseTheme,
} from "./internal/tokens";

export interface SwitchProps extends Omit<ViewProps, "defaultValue"> {
  checked?: boolean;
  defaultChecked?: boolean;
  onCheckedChange?: (checked: boolean) => void;
  disabled?: boolean;
  ref?: Ref;
}

const TRACK_WIDTH = 62;
const TRACK_HEIGHT = 26;
const THUMB_WIDTH = 36;
const THUMB_HEIGHT = 22;
const THUMB_INSET = 2;
const TRAVEL = TRACK_WIDTH - THUMB_WIDTH - THUMB_INSET * 2;

const SWITCH_KEYS = [
  "checked",
  "defaultChecked",
  "onCheckedChange",
  "disabled",
  "style",
  "ref",
  "onClick",
  "onKeyDown",
] as const;

/**
 * Liquid Glass toggle switch (`accent.emerald` track when ON):
 * thumb lifts into a clear magnifying refraction lens during press/drag, respecting `reduceMotion`.
 */
export function Switch(props: SwitchProps) {
  const [own, rest] = split(props, [...SWITCH_KEYS]);
  const { scheme, tokens, reduceMotion, reduceTransparency, highContrast } = useGlisseTheme();

  const [checked, setChecked] = useControllable(
    () => own.checked,
    own.defaultChecked ?? false,
    own.onCheckedChange,
  );

  const thumbNode = signal<Node | null>(null);
  const faceNode = signal<Node | null>(null);
  const lensMounted = signal(false);
  const dragPreview = signal<boolean | null>(null);

  const xSpring = createMotionSpring(checked() ? TRAVEL : 0, 560, 38, reduceMotion);
  const liftSpring = createMotionSpring(0, 620, 40, reduceMotion);
  const scaleX = add(1, mul(liftSpring.value, 0.42));
  const scaleY = add(1, mul(liftSpring.value, 0.48));
  const faceOpacity = sub(1, mul(liftSpring.value, 0.88)).clamp(0, 1);

  let dragging = false;
  let pointerMoved = false;
  let dragOffset = 0;

  effect(() => {
    const node = thumbNode();
    if (!node) return;
    if (reduceMotion()) {
      const unbind = bindMotion(node, { translateX: xSpring.value });
      cleanup(unbind);
      return;
    }
    const unbind = bindMotion(node, {
      translateX: xSpring.value,
      scaleX,
      scaleY,
    });
    cleanup(unbind);
  });

  effect(() => {
    const node = faceNode();
    if (!node || reduceMotion()) return;
    const unbind = bindMotion(node, { opacity: faceOpacity });
    cleanup(unbind);
  });

  effect(() => {
    const goal = checked() ? TRAVEL : 0;
    if (!dragging && Math.abs(xSpring.target() - goal) > 0.1) {
      xSpring.set(goal);
    }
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

  const effectiveChecked = () => dragPreview() ?? checked();

  const toggle = () => {
    if (own.disabled) return;
    const next = !checked();
    setChecked(next);
    xSpring.set(next ? TRAVEL : 0);
  };

  const trackBg = () => {
    if (effectiveChecked()) return ACCENT_TOKENS.emerald;
    if (scheme() === "dark") {
      return reduceTransparency()
        ? DARK_SURFACE_TOKENS.segmentTrackSolid
        : DARK_SURFACE_TOKENS.segmentTrack;
    }
    return tokens().track;
  };

  return (
    <View
      role="switch"
      focusable={!own.disabled}
      state={{ checked: checked(), disabled: Boolean(own.disabled) }}
      accessibilityValue={checked() ? "on" : "off"}
      dragClaim="horizontal"
      recognizers={{ drag: "horizontal", tap: true }}
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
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
        dragOffset = xSpring.get();
        liftUp();
      }}
      onDragBy={(dx) => {
        if (!dragging || own.disabled) return;
        dragOffset = Math.max(0, Math.min(TRAVEL, dragOffset + dx));
        xSpring.set(dragOffset, { instant: true });
        dragPreview.set(dragOffset > TRAVEL * 0.5);
      }}
      onDragEnd={(vx) => {
        if (!dragging) return;
        dragging = false;
        dragPreview.set(null);
        const pos = xSpring.get();
        const next = vx > 160 ? true : vx < -160 ? false : pos > TRAVEL * 0.5;
        setChecked(next);
        xSpring.set(next ? TRAVEL : 0, { velocity: vx });
        liftDown();
        setTimeout(() => {
          pointerMoved = false;
        }, 50);
      }}
      onClick={(e) => {
        if (pointerMoved || own.disabled) return;
        toggle();
        liftDown();
        own.onClick?.(e);
      }}
      onKeyDown={(e) => {
        if (!own.disabled && (e.key === " " || e.key === "Enter")) {
          e.preventDefault();
          toggle();
        }
        own.onKeyDown?.(e);
      }}
      focusVisibleStyle={{
        outlineWidth: 2,
        outlineColor: tokens().ring,
      }}
      style={[
        {
          width: TRACK_WIDTH,
          height: TRACK_HEIGHT,
          borderRadius: TRACK_HEIGHT * 0.5,
          opacity: own.disabled ? 0.45 : 1,
          justifyContent: "center",
          position: "relative",
        },
        own.style,
      ]}
    >
      {/* Track background */}
      <View
        pointerEvents="none"
        style={{
          position: "absolute",
          top: 0,
          right: 0,
          bottom: 0,
          left: 0,
          borderRadius: TRACK_HEIGHT * 0.5,
          backgroundColor: trackBg(),
          borderWidth: 0.5,
          borderColor: highContrast()
            ? DARK_BORDER_TOKENS.highContrastStroke
            : scheme() === "dark"
              ? "rgba(255, 255, 255, 0.14)"
              : "rgba(15, 20, 32, 0.12)",
        }}
      />

      {/* Lifted refractive Liquid Glass thumb */}
      <View
        ref={thumbNode}
        pointerEvents="none"
        style={{
          position: "absolute",
          left: THUMB_INSET,
          top: THUMB_INSET,
          width: THUMB_WIDTH,
          height: THUMB_HEIGHT,
          borderRadius: THUMB_HEIGHT * 0.5,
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
            bend={11}
            dispersion={0.58}
            zoom={1.1}
            saturation={1.45}
            rimShine={0.88}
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
            boxShadow: "0px 2px 6px rgba(0, 0, 0, 0.25)",
          }}
        />
      </View>
    </View>
  );
}

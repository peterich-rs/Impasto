import { cleanup, effect, signal, split, View, type Ref, type ViewProps } from "impasto";
import { forwardNodeRef, Glass } from "./glass";
import { useControllable } from "./internal/controllable";
import { createSpring } from "./internal/spring";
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

  const thumbX = signal(checked() ? TRAVEL : 0);
  const lift = signal(0);
  const dragPreview = signal<boolean | null>(null);

  const xSpring = createSpring(
    checked() ? TRAVEL : 0,
    560,
    38,
    (v) => thumbX.set(v),
    reduceMotion,
  );
  const liftSpring = createSpring(0, 620, 40, (v) => lift.set(v), reduceMotion);

  let dragging = false;
  let pointerMoved = false;
  let dragOffset = 0;

  effect(() => {
    const goal = checked() ? TRAVEL : 0;
    if (!dragging && Math.abs(xSpring.target() - goal) > 0.1) {
      xSpring.set(goal);
    }
  });

  cleanup(() => {
    xSpring.stop();
    liftSpring.stop();
  });

  const effectiveChecked = () => dragPreview() ?? checked();

  const toggle = () => {
    if (own.disabled) return;
    const next = !checked();
    setChecked(next);
    xSpring.set(next ? TRAVEL : 0);
  };

  const curLift = () => (reduceMotion() ? 0 : lift());
  const scaleX = () => 1 + 0.42 * curLift();
  const scaleY = () => 1 + 0.48 * curLift();
  const faceOpacity = () => Math.max(0, 1 - 0.88 * curLift());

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
        if (!reduceMotion()) liftSpring.set(1);
      }}
      onRelease={() => {
        if (!dragging) liftSpring.set(0);
      }}
      onDragBegin={() => {
        if (own.disabled) return;
        dragging = true;
        pointerMoved = true;
        dragOffset = xSpring.get();
        if (!reduceMotion()) liftSpring.set(1);
      }}
      onDragBy={(dx) => {
        if (!dragging || own.disabled) return;
        dragOffset = Math.max(0, Math.min(TRAVEL, dragOffset + dx));
        xSpring.set(dragOffset, true);
        dragPreview.set(dragOffset > TRAVEL * 0.5);
      }}
      onDragEnd={(vx) => {
        if (!dragging) return;
        dragging = false;
        dragPreview.set(null);
        const pos = xSpring.get();
        const next = vx > 160 ? true : vx < -160 ? false : pos > TRAVEL * 0.5;
        setChecked(next);
        xSpring.set(next ? TRAVEL : 0);
        liftSpring.set(0);
        setTimeout(() => {
          pointerMoved = false;
        }, 50);
      }}
      onClick={(e) => {
        if (pointerMoved || own.disabled) return;
        toggle();
        liftSpring.set(0);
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
        pointerEvents="none"
        style={{
          position: "absolute",
          left: THUMB_INSET,
          top: THUMB_INSET,
          width: THUMB_WIDTH,
          height: THUMB_HEIGHT,
          borderRadius: THUMB_HEIGHT * 0.5,
          translate: `${thumbX()}px 0px` as `${number}px ${number}px`,
          scale: `${scaleX()} ${scaleY()}` as `${number} ${number}`,
        }}
      >
        <If when={curLift() > 0.02}>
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
          pointerEvents="none"
          style={{
            position: "absolute",
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
            borderRadius: THUMB_HEIGHT * 0.5,
            backgroundColor: "rgba(255, 255, 255, 0.96)",
            opacity: faceOpacity(),
            boxShadow: "0px 2px 6px rgba(0, 0, 0, 0.25)",
          }}
        />
      </View>
    </View>
  );
}

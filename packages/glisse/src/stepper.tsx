import { cleanup, effect, signal, split, View, type Node, type PointerEvent, type Ref, type ViewProps } from "impasto";
import { forwardNodeRef, Glass } from "./glass";
import { useControllable } from "./internal/controllable";
import { MinusIcon, PlusIcon } from "./internal/icons";
import { createPressController } from "./internal/press";
import { updateSizeSignal } from "./internal/size";
import {
  CONTROL_SIZES,
  DARK_BORDER_TOKENS,
  resolveControlSize,
  useGlisseTheme,
  WithinGlassContext,
  type ControlSize,
} from "./internal/tokens";

export interface StepperProps extends ViewProps {
  value?: number;
  defaultValue?: number;
  onValueChange?: (value: number) => void;
  min?: number;
  max?: number;
  /** How much a press adds or takes away. */
  step?: number;
  /** The name its value is submitted under in a form. */
  name?: string;
  disabled?: boolean;
  /** Height: `sm` 28, `md` 36, or `lg` 44 px. */
  size?: ControlSize;
  ref?: Ref;
}

const STEPPER_KEYS = [
  "value",
  "defaultValue",
  "onValueChange",
  "min",
  "max",
  "step",
  "name",
  "disabled",
  "size",
  "style",
  "ref",
  "onSizeChange",
] as const;

/**
 * Two buttons on one clear Liquid Glass capsule with a `0.5pt` hairline center divider.
 */
export function Stepper(props: StepperProps) {
  const [own, rest] = split(props, [...STEPPER_KEYS]);
  const { scheme, tokens, reduceMotion, highContrast } = useGlisseTheme();
  const withinGlass = WithinGlassContext();
  const layoutSize = signal({ width: 92, height: 36 });
  const rootNode = signal<Node | null>(null);
  const decPressed = signal(false);
  const incPressed = signal(false);

  const [value, setValue] = useControllable(
    () => own.value,
    own.defaultValue ?? 0,
    own.onValueChange,
  );

  const press = createPressController({
    active: () => !own.disabled,
    disabled: () => Boolean(own.disabled),
    size: layoutSize,
    reducedMotion: reduceMotion,
  });

  effect(() => {
    const node = rootNode();
    if (!node) return;
    cleanup(press.bindTransform(node));
  });

  const minVal = () => own.min ?? -Infinity;
  const maxVal = () => own.max ?? Infinity;
  const stepVal = () => own.step ?? 1;

  const clampStep = (raw: number) => {
    const s = stepVal();
    const min = minVal();
    const max = maxVal();
    const decimals = (String(s).split(".")[1] ?? "").length;
    const clamped = Math.max(min, Math.min(max, raw));
    return Number(clamped.toFixed(decimals));
  };

  const applyDelta = (direction: -1 | 1) => {
    if (own.disabled) return;
    const next = clampStep(value() + direction * stepVal());
    if (next !== value()) {
      setValue(next);
    }
  };

  let holdDelay: ReturnType<typeof setTimeout> | null = null;
  let holdRepeat: ReturnType<typeof setInterval> | null = null;
  let pointerHandled = false;

  const stopRepeat = () => {
    if (holdDelay !== null) {
      clearTimeout(holdDelay);
      holdDelay = null;
    }
    if (holdRepeat !== null) {
      clearInterval(holdRepeat);
      holdRepeat = null;
    }
    decPressed.set(false);
    incPressed.set(false);
  };

  cleanup(stopRepeat);

  const startHold = (direction: -1 | 1) => {
    stopRepeat();
    if (direction < 0) decPressed.set(true);
    else incPressed.set(true);
    holdDelay = setTimeout(() => {
      holdDelay = null;
      holdRepeat = setInterval(() => applyDelta(direction), 100);
    }, 450);
  };

  const sizeKey = () => resolveControlSize(own.size, "md");
  const controlHeight = () => CONTROL_SIZES[sizeKey()].height;
  const btnWidth = () => controlHeight() + 12;
  const radius = () => controlHeight() * 0.5;
  const decDisabled = () => Boolean(own.disabled) || value() <= minVal();
  const incDisabled = () => Boolean(own.disabled) || value() >= maxVal();

  const halfButton = (direction: -1 | 1) => {
    const isDec = direction < 0;
    const spent = () => (isDec ? decDisabled() : incDisabled());
    const active = () => (isDec ? decPressed() : incPressed()) && !spent();
    const label = isDec ? "Decrease" : "Increase";

    return (
      <View
        role="button"
        focusable={!own.disabled}
        accessibilityLabel={label}
        state={{ disabled: spent() }}
        onPointerDown={(e: PointerEvent) => {
          if (e.pointerType === "mouse" && e.button !== 0) return;
          if (spent()) return;
          pointerHandled = true;
          press.onPointerDown(e);
          applyDelta(direction);
          startHold(direction);
        }}
        onPointerUp={(e: PointerEvent) => {
          press.onPointerUp(e);
          stopRepeat();
        }}
        onPointerCancel={(e: PointerEvent) => {
          pointerHandled = false;
          press.onPointerCancel(e);
          stopRepeat();
        }}
        onPointerLeave={stopRepeat}
        onClick={() => {
          if (pointerHandled) {
            pointerHandled = false;
            return;
          }
          if (!spent()) {
            applyDelta(direction);
          }
        }}
        onKeyDown={(e) => {
          if (spent()) return;
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            press.triggerKeyPress();
            applyDelta(direction);
          }
        }}
        style={{
          width: btnWidth(),
          height: controlHeight(),
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: active() ? tokens().highlight : "transparent",
          borderTopLeftRadius: isDec ? radius() : 0,
          borderBottomLeftRadius: isDec ? radius() : 0,
          borderTopRightRadius: isDec ? 0 : radius(),
          borderBottomRightRadius: isDec ? 0 : radius(),
        }}
      >
        <If
          when={isDec}
          else={
            <PlusIcon
              size={15}
              color={spent() ? tokens().muted : tokens().foreground}
              strokeWidth={1.8}
            />
          }
        >
          <MinusIcon
            size={15}
            color={spent() ? tokens().muted : tokens().foreground}
            strokeWidth={1.8}
          />
        </If>
      </View>
    );
  };

  const innerContent = () => (
    <View
      style={{
        height: controlHeight(),
        flexDirection: "row",
        alignItems: "center",
      }}
    >
      {halfButton(-1)}
      <View
        pointerEvents="none"
        style={{
          width: 0.5,
          height: 16,
          backgroundColor:
            scheme() === "dark" ? DARK_BORDER_TOKENS.hairlineDivider : tokens().separator,
        }}
      />
      {halfButton(1)}
    </View>
  );

  return (
    <View
      role="group"
      accessibilityValue={String(value())}
      {...rest}
      ref={(node) => {
        rootNode.set(node);
        forwardNodeRef(own.ref, node);
      }}
      onSizeChange={(size) => {
        updateSizeSignal(layoutSize, size);
        own.onSizeChange?.(size);
      }}
      style={[
        {
          alignSelf: "flex-start",
          borderRadius: radius(),
          opacity: own.disabled ? 0.45 : 1,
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
              backgroundColor: tokens().within,
              borderWidth: 0.5,
              borderColor: highContrast() ? DARK_BORDER_TOKENS.highContrastStroke : tokens().edge,
              overflow: "hidden",
            }}
          >
            {innerContent()}
          </View>
        }
      >
        <Glass
          variant="default"
          shape="capsule"
          rimMode="along"
          within={false}
          borderRadius={radius()}
          tint={tokens().fieldGlass}
          solidFallback={scheme() === "dark" ? "rgba(255, 255, 255, 0.08)" : "rgba(244, 246, 250, 0.94)"}
          pressed={press.pressed()}
          pointerX={press.pointerX()}
          pointerY={press.pointerY()}
          glowMotion={press.glow}
          blur={3}
          saturation={tokens().fieldSaturate}
          gain={tokens().fieldGain}
          bend={8}
          dispersion={0.28}
          rimShine={tokens().fieldShine}
          sheen={0}
        >
          {innerContent()}
        </Glass>
      </If>
    </View>
  );
}

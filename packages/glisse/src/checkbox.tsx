import { signal, split, View, type GestureEvent, type Ref, type ViewProps } from "impasto";
import { forwardNodeRef } from "./glass";
import { useControllable } from "./internal/controllable";
import { CheckIcon, MinusIcon } from "./internal/icons";
import {
  ACCENT_TOKENS,
  DARK_BORDER_TOKENS,
  DARK_SURFACE_TOKENS,
  RADIUS,
  useGlisseTheme,
  WithinGlassContext,
} from "./internal/tokens";

export interface CheckboxProps extends ViewProps {
  checked?: boolean;
  defaultChecked?: boolean;
  onCheckedChange?: (checked: boolean) => void;
  /** Neither on nor off: some of what it stands for is on. */
  indeterminate?: boolean;
  disabled?: boolean;
  ref?: Ref;
}

const CHECKBOX_KEYS = [
  "checked",
  "defaultChecked",
  "onCheckedChange",
  "indeterminate",
  "disabled",
  "style",
  "onClick",
  "onKeyDown",
  "ref",
] as const;

/** A continuous-corner checkbox in luminous pastel accent (`#5C94FA`) over dark track. */
export function Checkbox(props: CheckboxProps) {
  const [own, rest] = split(props, [...CHECKBOX_KEYS]);
  const { scheme, tokens, cornerShape, reduceMotion, reduceTransparency, highContrast } =
    useGlisseTheme();
  const withinGlass = WithinGlassContext();
  const active = signal(false);

  const [checked, setChecked] = useControllable(
    () => own.checked,
    own.defaultChecked ?? false,
    own.onCheckedChange,
  );

  const isDisabled = () => Boolean(own.disabled);
  const isFilled = () => checked() || Boolean(own.indeterminate);

  const toggle = (e: GestureEvent) => {
    if (isDisabled()) return;
    setChecked(!checked());
    own.onClick?.(e);
  };

  const uncheckedBg = () => {
    if (withinGlass()) return tokens().within;
    if (scheme() === "dark") {
      return reduceTransparency()
        ? DARK_SURFACE_TOKENS.segmentTrackSolid
        : DARK_SURFACE_TOKENS.segmentTrack;
    }
    return tokens().rail;
  };

  const isSquircle = () => cornerShape() === "squircle";

  return (
    <View
      role="checkbox"
      focusable={!isDisabled()}
      state={{ checked: checked(), disabled: isDisabled() }}
      accessibilityValue={own.indeterminate ? "mixed" : checked() ? "checked" : "unchecked"}
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      onPress={() => {
        if (!isDisabled()) active.set(true);
      }}
      onRelease={() => active.set(false)}
      onClick={toggle}
      onKeyDown={(e) => {
        if (!isDisabled() && (e.key === " " || e.key === "Enter")) {
          e.preventDefault();
          toggle(e);
        }
        own.onKeyDown?.(e);
      }}
      focusVisibleStyle={{
        outlineWidth: 2,
        outlineColor: tokens().ring,
      }}
      style={[
        {
          width: 20,
          height: 20,
          borderRadius: RADIUS.xs - 2,
          cornerSmoothing: isSquircle(),
          borderCurve: isSquircle() ? "continuous" : "circular",
          alignItems: "center",
          justifyContent: "center",
          backgroundColor: isFilled() ? ACCENT_TOKENS.blue : uncheckedBg(),
          borderWidth: isFilled() ? 0 : 0.5,
          borderColor: highContrast()
            ? DARK_BORDER_TOKENS.highContrastStroke
            : scheme() === "dark"
              ? "rgba(255, 255, 255, 0.16)"
              : "rgba(15, 20, 32, 0.18)",
          opacity: isDisabled() ? 0.45 : 1,
          scale: !reduceMotion() && active() ? "0.92 0.92" : "1 1",
        },
        own.style,
      ]}
    >
      <If when={own.indeterminate}>
        <MinusIcon size={14} color="#ffffff" strokeWidth={2.2} />
      </If>
      <If when={!own.indeterminate && checked()}>
        <CheckIcon size={14} color="#ffffff" strokeWidth={2.2} />
      </If>
    </View>
  );
}

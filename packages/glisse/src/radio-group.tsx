import { signal, split, Text, View, type Child, type Ref, type ViewProps } from "impasto";
import { forwardNodeRef } from "./glass";
import { useControllable } from "./internal/controllable";
import {
  ACCENT_TOKENS,
  DARK_BORDER_TOKENS,
  DARK_SURFACE_TOKENS,
  TYPOGRAPHY,
  useGlisseTheme,
  WithinGlassContext,
} from "./internal/tokens";

export interface RadioGroupItem {
  value: string;
  label: Child;
  disabled?: boolean;
}

export interface RadioGroupProps extends ViewProps {
  items: readonly RadioGroupItem[];
  /** The chosen item's `value`, or `null` for none. */
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string) => void;
  /** The name its value is submitted under in a form. */
  name?: string;
  disabled?: boolean;
  /** Whether its items run down the page or across it. */
  orientation?: "vertical" | "horizontal";
  ref?: Ref;
}

const RADIO_KEYS = [
  "items",
  "value",
  "defaultValue",
  "onValueChange",
  "name",
  "disabled",
  "orientation",
  "style",
  "ref",
] as const;

/** A choice of one from a few, styled with luminous pastel accent (`#5C94FA`). */
export function RadioGroup(props: RadioGroupProps) {
  const [own, rest] = split(props, [...RADIO_KEYS]);
  const { scheme, tokens, reduceMotion, reduceTransparency, highContrast } = useGlisseTheme();
  const withinGlass = WithinGlassContext();

  const [value, setValue] = useControllable<string | null>(
    () => own.value,
    own.defaultValue ?? null,
    (next) => {
      if (next !== null) own.onValueChange?.(next);
    },
  );

  const isHorizontal = () => own.orientation === "horizontal";
  const items = () => own.items ?? [];

  const stepSelection = (currentVal: string, dir: 1 | -1) => {
    const enabled = items().filter((item) => !(own.disabled || item.disabled));
    if (enabled.length === 0) return;
    const idx = enabled.findIndex((item) => item.value === currentVal);
    const nextIdx = idx < 0 ? 0 : (idx + dir + enabled.length) % enabled.length;
    setValue(enabled[nextIdx]!.value);
  };

  const unselectedBg = () => {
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
      role="radiogroup"
      focusGroup={{ orientation: isHorizontal() ? "horizontal" : "vertical", loop: true }}
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[
        {
          flexDirection: isHorizontal() ? "row" : "column",
          flexWrap: isHorizontal() ? "wrap" : "nowrap",
          gap: isHorizontal() ? 16 : 10,
        },
        own.style,
      ]}
    >
      <Each of={items()} key={(item) => item.value}>
        {(item) => {
          const active = signal(false);
          const itemDisabled = () => Boolean(own.disabled || item().disabled);
          const selected = () => value() === item().value;
          const labelText = () => {
            const lbl = item().label;
            return typeof lbl === "string" || typeof lbl === "number" ? String(lbl) : item().value;
          };

          return (
            <View
              role="radio"
              focusable={!itemDisabled()}
              accessibilityLabel={labelText()}
              state={{ checked: selected(), disabled: itemDisabled() }}
              onPress={() => {
                if (!itemDisabled()) active.set(true);
              }}
              onRelease={() => active.set(false)}
              onClick={() => {
                if (!itemDisabled()) setValue(item().value);
              }}
              onKeyDown={(e) => {
                if (itemDisabled()) return;
                if (e.key === " " || e.key === "Enter") {
                  e.preventDefault();
                  setValue(item().value);
                } else if (e.key === "ArrowDown" || e.key === "ArrowRight") {
                  e.preventDefault();
                  stepSelection(item().value, 1);
                } else if (e.key === "ArrowUp" || e.key === "ArrowLeft") {
                  e.preventDefault();
                  stepSelection(item().value, -1);
                }
              }}
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: 8,
                opacity: itemDisabled() ? 0.45 : 1,
              }}
            >
              <View
                style={{
                  width: 20,
                  height: 20,
                  borderRadius: 10,
                  alignItems: "center",
                  justifyContent: "center",
                  backgroundColor: selected() ? ACCENT_TOKENS.blue : unselectedBg(),
                  borderWidth: selected() ? 0 : 0.5,
                  borderColor: highContrast()
                    ? DARK_BORDER_TOKENS.highContrastStroke
                    : scheme() === "dark"
                      ? "rgba(255, 255, 255, 0.16)"
                      : "rgba(15, 20, 32, 0.18)",
                  scale: !reduceMotion() && active() ? "0.92 0.92" : "1 1",
                }}
              >
                <If when={selected()}>
                  <View
                    style={{
                      width: 7,
                      height: 7,
                      borderRadius: 3.5,
                      backgroundColor: "#ffffff",
                    }}
                  />
                </If>
              </View>
              <If
                when={typeof item().label === "string" || typeof item().label === "number"}
                else={item().label}
              >
                <Text style={{ fontSize: TYPOGRAPHY.body.fontSize, color: tokens().foreground }}>
                  {String(item().label)}
                </Text>
              </If>
            </View>
          );
        }}
      </Each>
    </View>
  );
}

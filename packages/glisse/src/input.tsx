import {
  Input as ImpastoInput,
  signal,
  split,
  Text,
  View,
  type AutofillHint,
  type Child,
  type ImeAction,
  type KeyboardType,
  type Node,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { forwardNodeRef } from "./glass";
import { useControllable } from "./internal/controllable";
import { ClearCircleIcon } from "./internal/icons";
import {
  ACCENT_TOKENS,
  CONTROL_SIZES,
  DARK_BORDER_TOKENS,
  DARK_INK_TOKENS,
  DARK_SURFACE_TOKENS,
  RADIUS,
  SPACE,
  TYPOGRAPHY,
  resolveControlSize,
  useGlisseTheme,
  type ControlSize,
} from "./internal/tokens";

export interface InputFeedback {
  tone?: "emerald" | "amber" | "coral" | "neutral";
  message: string;
}

export interface InputProps extends Omit<ViewProps, "children"> {
  value?: string;
  defaultValue?: string;
  onValueChange?: (value: string) => void;
  /** Shown before the text, such as a magnifying glass or key glyph. */
  icon?: Child;
  /** Shown after the text, at the field's far end: a kbd key, unit, or button. */
  trailing?: Child;
  /** Whether it has a button that clears it once it has text. */
  clearable?: boolean;
  /** Height: `xs` 20, `sm` 28, `md` 36, or `lg` 44 px (defaults to `lg`). */
  size?: ControlSize;
  /** Monospaced font styling for license/invite code inputs (`components.md §6`). */
  monospace?: boolean;
  /** Optional semantic validation line rendered `8pt` below the input. */
  feedback?: InputFeedback;
  /** Explicit corner radius override (e.g. capsule search fields). */
  borderRadius?: number;
  placeholder?: string;
  multiline?: boolean;
  secure?: boolean;
  readOnly?: boolean;
  disabled?: boolean;
  keyboardType?: KeyboardType;
  returnKeyType?: ImeAction;
  autofill?: AutofillHint;
  onSubmit?: () => void;
  onImeAction?: (action: ImeAction) => boolean | void;
  onSelectionChange?: (start: number, end: number) => void;
  inputRef?: Ref;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

const INPUT_KEYS = [
  "value",
  "defaultValue",
  "onValueChange",
  "icon",
  "trailing",
  "clearable",
  "size",
  "monospace",
  "feedback",
  "borderRadius",
  "placeholder",
  "multiline",
  "secure",
  "readOnly",
  "disabled",
  "keyboardType",
  "returnKeyType",
  "autofill",
  "onSubmit",
  "onImeAction",
  "onSelectionChange",
  "onFocus",
  "onBlur",
  "onKeyDown",
  "onKeyUp",
  "accessibilityLabel",
  "testID",
  "inputRef",
  "ref",
  "style",
] as const;

function feedbackColor(tone: InputFeedback["tone"], fallback: string): string {
  switch (tone) {
    case "emerald":
      return ACCENT_TOKENS.emerald;
    case "amber":
      return ACCENT_TOKENS.amber;
    case "coral":
      return ACCENT_TOKENS.coral;
    default:
      return fallback;
  }
}

/**
 * Recessed dark inset field matching `components.md §6`:
 * `44pt` (`lg`) height, `12pt` continuous radius, `rgba(0,0,0,0.36)` fill (`0.50` solid),
 * `1pt darkBorder.focusRing` on focus, optional monospaced code font and semantic feedback row.
 */
export function Input(props: InputProps) {
  const [own, rest] = split(props, [...INPUT_KEYS]);
  const { scheme, tokens, cornerShape, reduceTransparency, highContrast } = useGlisseTheme();
  const focused = signal(false);
  let innerNode: Node | null = null;

  const [value, setValue] = useControllable(
    () => own.value,
    own.defaultValue ?? "",
    own.onValueChange,
  );

  const sizeKey = () => resolveControlSize(own.size, "lg");
  const metrics = () => CONTROL_SIZES[sizeKey()];
  const radius = () => {
    if (own.borderRadius !== undefined) return own.borderRadius;
    return sizeKey() === "lg" ? RADIUS.md : RADIUS.sm;
  };
  const isDisabled = () => Boolean(own.disabled);
  const isReadOnly = () => Boolean(own.readOnly);
  const showClear = () =>
    Boolean(own.clearable) && value().length > 0 && !isDisabled() && !isReadOnly();

  const handleClear = () => {
    setValue("");
    innerNode?.setText("");
    innerNode?.focus();
  };

  const padX = () => (sizeKey() === "lg" ? 14 : metrics().padX);

  const fieldBg = () => {
    if (scheme() === "dark") {
      return reduceTransparency()
        ? DARK_SURFACE_TOKENS.inputFieldSolid
        : DARK_SURFACE_TOKENS.inputField;
    }
    return reduceTransparency() ? "rgba(244, 246, 250, 0.94)" : "rgba(255, 255, 255, 0.44)";
  };

  const borderStroke = () => {
    if (focused()) {
      return {
        borderWidth: 1,
        borderColor: scheme() === "dark" ? DARK_BORDER_TOKENS.focusRing : tokens().ring,
      };
    }
    return {
      borderWidth: 0.5,
      borderColor: highContrast()
        ? DARK_BORDER_TOKENS.highContrastStroke
        : scheme() === "dark"
          ? DARK_BORDER_TOKENS.cardSubtle
          : tokens().surfaceEdge,
    };
  };

  const isSquircle = () => cornerShape() === "squircle";

  return (
    <View style={[{ width: "100%", maxWidth: 380, gap: SPACE[2] }, own.style]}>
      <View
        {...rest}
        ref={(node) => forwardNodeRef(own.ref, node)}
        onClick={() => {
          if (!isDisabled()) innerNode?.focus();
        }}
        style={[
          {
            width: "100%",
            height: own.multiline ? undefined : metrics().height,
            minHeight: metrics().height,
            paddingLeft: padX(),
            paddingRight: showClear() && own.trailing == null ? 6 : padX(),
            borderRadius: radius(),
            cornerSmoothing: isSquircle(),
            borderCurve: isSquircle() ? "continuous" : "circular",
            backgroundColor: fieldBg(),
            opacity: isDisabled() ? 0.48 : 1,
            flexDirection: "row",
            alignItems: "center",
            gap: SPACE[2],
            overflow: "hidden",
          },
          borderStroke(),
        ]}
      >
        <If when={own.icon != null}>
          <View
            pointerEvents="none"
            style={{
              width: 16,
              height: 16,
              alignItems: "center",
              justifyContent: "center",
            }}
          >
            {own.icon}
          </View>
        </If>

        <ImpastoInput
          ref={(node) => {
            innerNode = node;
            forwardNodeRef(own.inputRef, node);
          }}
          value={value()}
          placeholder={own.placeholder}
          multiline={own.multiline}
          secure={own.secure}
          readOnly={isReadOnly() || isDisabled()}
          focusable={!isDisabled()}
          keyboardType={own.keyboardType}
          returnKeyType={own.returnKeyType}
          autofill={own.autofill}
          accessibilityLabel={own.accessibilityLabel}
          testID={own.testID}
          onChange={(text) => setValue(text)}
          onSubmit={own.onSubmit}
          onImeAction={own.onImeAction}
          onSelectionChange={own.onSelectionChange}
          onFocus={() => {
            focused.set(true);
            own.onFocus?.();
          }}
          onBlur={() => {
            focused.set(false);
            own.onBlur?.();
          }}
          onKeyDown={own.onKeyDown}
          onKeyUp={own.onKeyUp}
          style={{
            flex: 1,
            minWidth: 0,
            minHeight: own.multiline ? metrics().height : undefined,
            paddingVertical: own.multiline ? 6 : 0,
            paddingHorizontal: 0,
            fontFamily: own.monospace ? "Menlo" : undefined,
            fontSize: own.monospace ? 14.5 : metrics().fontSize,
            fontWeight: own.monospace ? "500" : "400",
            color: isDisabled()
              ? tokens().muted
              : scheme() === "dark"
                ? DARK_INK_TOKENS.primary
                : tokens().foreground,
            backgroundColor: "transparent",
          }}
        />

        <If when={showClear()}>
          <View
            role="button"
            focusable
            accessibilityLabel="Clear"
            onClick={handleClear}
            style={{
              width: Math.min(28, metrics().height),
              height: Math.min(28, metrics().height),
              borderRadius: 14,
              alignItems: "center",
              justifyContent: "center",
            }}
          >
            <ClearCircleIcon size={15} color={tokens().inputClear} />
          </View>
        </If>

        <If when={own.trailing != null}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>{own.trailing}</View>
        </If>
      </View>

      <If when={own.feedback != null}>
        <Text
          style={{
            fontSize: TYPOGRAPHY.caption.fontSize,
            fontWeight: TYPOGRAPHY.caption.fontWeight,
            color: feedbackColor(
              own.feedback?.tone,
              scheme() === "dark" ? DARK_INK_TOKENS.secondary : tokens().muted,
            ),
            paddingHorizontal: 2,
          }}
        >
          {own.feedback?.message ?? ""}
        </Text>
      </If>
    </View>
  );
}

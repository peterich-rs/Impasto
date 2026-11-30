import { Text, type NodeHandle, type ViewStyle } from "@impasto/solid-renderer";
import { PressableRoot } from "./Pressable.tsx";
import type { ButtonProps } from "./props.ts";
import { minTarget } from "./theme.ts";
import { useTheme } from "./use-theme.ts";

export function Button(props: ButtonProps): NodeHandle {
  const theme = useTheme();
  const size = () => props.size ?? "regular";
  const variant = () => props.variant ?? "quiet";
  const scale = () => theme().textScale;
  const padX = () =>
    (size() === "compact" ? theme().space.m : theme().space.l) * scale();
  const padY = () =>
    (size() === "compact" ? theme().space.s : theme().space.l) * scale();
  const target = () => minTarget(size(), theme().density) * scale();
  const defaults = (): ViewStyle => ({
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: theme().space.s,
    minWidth: target(),
    minHeight: target(),
    paddingLeft: props.iconOnly ? 0 : padX(),
    paddingRight: props.iconOnly ? 0 : padX(),
    paddingTop: theme().density === "desktop" || props.iconOnly ? 0 : padY(),
    paddingBottom: theme().density === "desktop" || props.iconOnly ? 0 : padY(),
    backgroundColor:
      variant() === "primary"
        ? theme().color.accent
        : variant() === "danger"
          ? theme().color.danger
          : variant() === "ghost"
            ? "transparent"
            : theme().color.surface,
    cursor: "pointer",
    _selected: {
      backgroundColor: theme().color.primaryContainer,
      color: theme().color.onPrimaryContainer,
    },
    _hover: {
      backgroundColor: theme().color.surfaceContainer,
      color: theme().color.text,
    },
    _active: {
      backgroundColor: theme().color.primaryContainer,
      color: theme().color.onPrimaryContainer,
    },
    _disabled: { opacity: 0.45, cursor: "default" },
    _focusVisible: { outlineWidth: 2, outlineColor: theme().color.focusRing },
    borderRadius: theme().density === "desktop" ? 4 : theme().shape.full,
    color:
      variant() === "primary" || variant() === "danger"
        ? theme().color.onPrimary
        : theme().color.text,
    fontSize: theme().typography.label.size,
    fontWeight: theme().typography.label.weight,
  });
  return (
    <PressableRoot
      {...props}
      disabled={!!props.disabled || !!props.loading}
      state={{
        ...props.state,
        selected: props.active ?? props.state?.selected,
        disabled: !!props.disabled || !!props.loading,
      }}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      componentStyle={defaults()}
    >
      {props.icon}
      {!props.iconOnly && (
        <Text
          class={props.labelProps?.class}
          classList={props.labelProps?.classList}
          style={props.labelProps?.style}
        >
          {props.label}
        </Text>
      )}
    </PressableRoot>
  );
}

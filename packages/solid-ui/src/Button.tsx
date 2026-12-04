import { Text, type NodeHandle, type UIChildren, type ViewStyle } from "@impasto/solid-renderer";
import { PressableRoot } from "./Pressable.tsx";
import { Spinner } from "./Spinner.tsx";
import type { ButtonHighlight, ButtonProps, PressableProps, PressableState } from "./props.ts";
import { minTarget } from "./theme.ts";
import { useTheme } from "./use-theme.ts";

function highlightOverride(feedback: ButtonHighlight): ViewStyle | undefined {
  if (feedback === null || typeof feedback !== "object") return undefined;
  const { hover, active, selected } = feedback;
  if (hover === undefined && active === undefined && selected === undefined) return undefined;
  return {
    ...(hover === undefined ? {} : { _hover: hover }),
    ...(active === undefined ? {} : { _active: active }),
    ...(selected === undefined ? {} : { _selected: selected }),
  };
}

function composeButtonStyle(
  feedback: ButtonHighlight,
  author: PressableProps["style"],
): PressableProps["style"] {
  const override = highlightOverride(feedback);
  if (!override) return author;
  return typeof author === "function"
    ? (state: PressableState) => [override, ...[author(state)].flat()]
    : [override, ...[author].flat()];
}

export function Button(props: ButtonProps): NodeHandle {
  const theme = useTheme();
  const variant = () => props.variant ?? "quiet";
  const size = () => props.size ?? "md";
  const highlight = () => props.highlight ?? "default";
  function defaults(): ViewStyle {
    const { color, density, textScale, space, shape, typography, brightness } = theme();
    const kind = variant();
    const scale = { xs: 0.65, sm: 0.8, md: 1, lg: 1.25 }[size()];
    const padX = props.iconOnly ? 0 : space.l * scale * textScale;
    const padY = density === "desktop" || props.iconOnly ? 0 : space.s * scale * textScale;
    const target = minTarget(size(), density) * textScale;
    const surfaces = {
      primary: color.accent,
      secondary: color.primaryContainer,
      quiet: color.surface,
      ghost: "transparent",
      danger: color.danger,
    };
    const text = kind === "primary" ? color.onPrimary
      : kind === "danger" ? (brightness === "dark" ? color.background : color.surface)
      : kind === "secondary" ? color.onPrimaryContainer : color.text;
    const feedback = highlight();
    return {
      flexDirection: "row",
      alignItems: "center",
      justifyContent: "center",
      gap: space.s,
      minWidth: target,
      minHeight: target,
      paddingLeft: padX,
      paddingRight: padX,
      paddingTop: padY,
      paddingBottom: padY,
      backgroundColor: surfaces[kind],
      color: text,
      cursor: "pointer",
      _selected: feedback === "none"
        ? undefined
        : kind === "secondary"
          ? { backgroundColor: color.surfaceContainer, borderWidth: 1, borderColor: color.accent }
          : { backgroundColor: color.primaryContainer, color: color.onPrimaryContainer },
      _hover: feedback === "default"
        ? kind === "quiet" || kind === "ghost"
          ? { backgroundColor: color.surfaceContainer }
          : { opacity: 0.92 }
        : feedback === "opacity" ? { opacity: 0.92 } : undefined,
      _active: feedback === "default" || feedback === "opacity" ? { opacity: 0.82 }
        : feedback === "scale" ? { scale: 0.97 } : undefined,
      _disabled: { opacity: 0.45, cursor: "default" },
      _focusVisible: { outlineWidth: 2, outlineColor: color.focusRing },
      borderRadius: density === "desktop" ? 4 : shape.full,
      fontSize: typography.label.size,
      fontWeight: typography.label.weight,
    };
  }
  function content(children: () => UIChildren) {
    return (
      <>
        {props.loading ? props.loadingIndicator ?? <Spinner size={16} /> : props.icon}
        {children()}
        {props.trailingIcon}
      </>
    );
  }
  const body = (state?: PressableState) => content(() => {
    const children = props.children;
    if (typeof children === "function") return state ? children(state) : null;
    if (children !== undefined) return children;
    if (props.iconOnly) return null;
    return <Text {...props.labelProps}>{props.label}</Text>;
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
      style={composeButtonStyle(highlight(), props.style)}
      children={typeof props.children === "function" ? (state: PressableState) => body(state) : () => body()}
    />
  );
}

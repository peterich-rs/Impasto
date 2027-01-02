import {
  cleanup,
  effect,
  signal,
  split,
  Text,
  View,
  type Child,
  type GestureEvent,
  type Node,
  type PointerEvent,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { bindMotion } from "impasto/motion";
import { forwardNodeRef, Glass } from "./glass";
import { createMotionSpring } from "./internal/motion";
import { createPressController } from "./internal/press";
import { updateSizeSignal } from "./internal/size";
import {
  ACCENT_TOKENS,
  CONTROL_SIZES,
  DARK_BORDER_TOKENS,
  DARK_INK_TOKENS,
  GLASS_SPEC,
  GlassText,
  MOTION_SPEC,
  RADIUS,
  resolveControlSize,
  useGlisseTheme,
  WithinGlassContext,
  withAlpha,
  type ControlSize,
} from "./internal/tokens";
import { Spinner } from "./spinner";

export interface ButtonProps extends ViewProps {
  /** Shown before the label. On its own, the button is a circle; give it an `accessibilityLabel`. */
  icon?: Child;
  /**
   * `glass` / `secondary`: clear translucent glass with subtle white tint.
   * `primary` / `filled`: luminous white clear glass (`#0F0F0F` ink + soft bottom glow), or accented when `tint` is given.
   * `native`: `.regular` adaptive glass for macOS settings controls.
   */
  variant?: "glass" | "primary" | "secondary" | "filled" | "native";
  /** Marks an action that deletes or can't be undone: coral glass, with a crisp white label. */
  destructive?: boolean;
  /** Any CSS colour. Tints a glass button's glass & glow, or a filled button's fill. */
  tint?: string;
  /** Whether it's busy with what it was pressed for. A Spinner takes its icon's place. */
  loading?: boolean;
  /** Converged height: `xs` 20, `sm` 28, `md` 36 or `lg` 44 px. */
  size?: ControlSize;
  /** Button outline shape (`capsule` default; icon-only defaults to `circle`). */
  shape?: "capsule" | "rounded" | "circle";
  /** Disabled state. */
  disabled?: boolean;
  /** Optional ref to the root button View. */
  ref?: Ref;
  /** Custom style. */
  style?: StyleProp<ViewStyle>;
  /** Button label/content. */
  children?: Child;
}

const BUTTON_KEYS = [
  "icon",
  "variant",
  "destructive",
  "tint",
  "loading",
  "size",
  "shape",
  "disabled",
  "children",
  "onClick",
  "onPress",
  "onRelease",
  "onPointerDown",
  "onPointerMove",
  "onPointerUp",
  "onPointerCancel",
  "onKeyDown",
  "onLayout",
  "onSizeChange",
  "accessibilityLabel",
  "accessibilityValue",
  "style",
  "ref",
] as const;

/**
 * Liquid Glass button implementing `components.md §1`:
 * - `primary` / `filled`: `.clear` glass + white tint (`0.92 / 0.98 / 0.80 / 0.38`) + `#0F0F0F` ink + soft bottom glow
 * - `glass` / `secondary`: `.clear` glass + subtle white tint (`0.06 / 0.12 / 0.18 / 0.03`)
 * - Icon-only: `Circle()` (`28×28` at `sm`) with `iconHover 1.04 / iconPress 0.96`
 */
export function Button(props: ButtonProps) {
  const [own, rest] = split(props, [...BUTTON_KEYS]);
  const { scheme, tokens, cornerShape, reduceMotion, highContrast, resolvedTier } = useGlisseTheme();
  const withinGlass = WithinGlassContext();
  const layoutSize = signal({ width: 88, height: 44 });
  const rootNode = signal<Node | null>(null);
  const spinNode = signal<Node | null>(null);
  const hovered = signal(false);

  const isIconOnly = () => (own.icon != null || Boolean(own.loading)) && own.children == null;
  const sizeKey = () => resolveControlSize(own.size, "lg");
  const metrics = () => CONTROL_SIZES[sizeKey()];
  const isDisabled = () => Boolean(own.disabled);
  const isLoading = () => Boolean(own.loading);

  const rawVariant = () => own.variant ?? "glass";
  const isPrimaryWhite = () =>
    (rawVariant() === "primary" || (rawVariant() === "filled" && !own.tint)) &&
    !own.destructive;
  const isFilledTinted = () => rawVariant() === "filled" && Boolean(own.tint) && !own.destructive;
  const isNative = () => rawVariant() === "native";

  const spinSpring = createMotionSpring(own.loading ? 1 : 0, 600, 46, reduceMotion);

  const press = createPressController({
    active: () => !(own.loading || own.disabled),
    disabled: () => Boolean(own.disabled || own.loading),
    size: layoutSize,
    hoverScale: isIconOnly() ? MOTION_SPEC.iconHover.scale : MOTION_SPEC.hover.scale,
    pressScale: isIconOnly() ? MOTION_SPEC.iconPress.scale : MOTION_SPEC.press.scale,
    reducedMotion: reduceMotion,
  });

  effect(() => {
    const node = rootNode();
    if (!node) return;
    cleanup(press.bindTransform(node));
  });

  effect(() => {
    const node = spinNode();
    if (!node) return;
    const unbind = bindMotion(node, { opacity: spinSpring.value });
    cleanup(unbind);
  });

  effect(() => {
    const target = isLoading() ? 1 : 0;
    if (spinSpring.target() !== target) {
      spinSpring.set(target);
    }
  });

  const resolvedShape = (): "capsule" | "rounded" | "circle" =>
    isIconOnly() ? "circle" : (own.shape ?? "capsule");

  const buttonRadius = () => {
    const sh = resolvedShape();
    if (sh === "circle" || sh === "capsule") return metrics().height * 0.5;
    if (sizeKey() === "lg") return RADIUS.lg; // 14pt
    if (sizeKey() === "xs") return RADIUS.full;
    return RADIUS.sm; // 10pt for sm / md
  };

  const labelColor = () => {
    const t = tokens();
    if (isPrimaryWhite()) {
      return isDisabled()
        ? DARK_INK_TOKENS.onPrimaryGlassButtonDisabled
        : DARK_INK_TOKENS.onPrimaryGlassButton;
    }
    if (isFilledTinted() || own.destructive) {
      return isDisabled() ? "rgba(255, 255, 255, 0.55)" : "#FFFFFF";
    }
    if (own.tint) {
      if (scheme() === "dark") {
        return isDisabled() ? "rgba(255, 255, 255, 0.45)" : "#FFFFFF";
      }
      return isDisabled() ? withAlpha(own.tint, 0.45) : own.tint;
    }
    if (scheme() === "dark" && !isNative()) {
      if (isDisabled()) return "rgba(255, 255, 255, 0.40)";
      return hovered() ? "#FFFFFF" : "rgba(255, 255, 255, 0.88)";
    }
    return isDisabled() ? t.muted : t.foreground;
  };

  const glassTint = () => {
    const t = tokens();
    const dark = scheme() === "dark";
    const isPressed = press.pressed();
    const isHovered = hovered();
    const disabled = isDisabled();

    if (isPrimaryWhite()) {
      const cfg = GLASS_SPEC.primaryButtonWhiteTint;
      const a = disabled ? cfg.disabled : isPressed ? cfg.pressed : isHovered ? cfg.hover : cfg.rest;
      return `rgba(255, 255, 255, ${a})`;
    }
    if (isFilledTinted()) {
      const base = own.tint ?? ACCENT_TOKENS.blue;
      const a = disabled ? 0.40 : isPressed ? 0.94 : isHovered ? 0.90 : 0.84;
      return withAlpha(base, a);
    }
    if (own.destructive) {
      const base = own.tint ?? ACCENT_TOKENS.coral;
      const a = disabled ? 0.35 : isPressed ? 0.88 : isHovered ? 0.82 : 0.72;
      return withAlpha(base, a);
    }
    if (isNative()) {
      return isPressed ? t.glassActive : t.glass;
    }
    if (own.tint) {
      const a = dark
        ? disabled
          ? 0.14
          : isPressed
            ? 0.56
            : isHovered
              ? 0.46
              : 0.36
        : disabled
          ? 0.08
          : isPressed
            ? 0.38
            : isHovered
              ? 0.30
              : 0.24;
      return withAlpha(own.tint, a);
    }
    return isPressed || isHovered ? t.fieldGlassActive : t.fieldGlass;
  };

  const solidFallback = () => {
    if (isPrimaryWhite()) {
      return isDisabled() ? "rgba(255, 255, 255, 0.38)" : "#FFFFFF";
    }
    if (isFilledTinted()) return own.tint ?? ACCENT_TOKENS.blue;
    if (own.destructive) return own.tint ?? ACCENT_TOKENS.coral;
    if (own.tint) return withAlpha(own.tint, 0.85);
    if (scheme() === "dark") {
      return press.pressed() ? "rgba(255, 255, 255, 0.18)" : "rgba(255, 255, 255, 0.08)";
    }
    return press.pressed() ? "rgba(225, 228, 236, 0.96)" : "rgba(244, 246, 250, 0.94)";
  };

  const handleTrigger = (e: GestureEvent) => {
    if (isDisabled() || isLoading()) return;
    own.onClick?.(e);
  };

  const needsGlassShadow = () =>
    !isPrimaryWhite() && !isFilledTinted() && !own.destructive && !isNative();

  const renderLabel = (node: Child) => {
    let textContent: string | null = null;
    if (typeof node === "string" || typeof node === "number") {
      textContent = String(node);
    } else if (
      Array.isArray(node) &&
      node.every(
        (x) =>
          typeof x === "string" ||
          typeof x === "number" ||
          x == null ||
          typeof x === "boolean",
      )
    ) {
      textContent = node
        .filter((x): x is string | number => typeof x === "string" || typeof x === "number")
        .map(String)
        .join("");
    }
    if (textContent !== null) {
      const textStyle = {
        fontSize: metrics().fontSize,
        fontWeight: isPrimaryWhite() ? ("600" as const) : ("500" as const),
        color: labelColor(),
        numberOfLines: 2,
        textAlign: "center" as const,
      };
      if (needsGlassShadow()) {
        return <GlassText style={textStyle}>{textContent}</GlassText>;
      }
      return <Text style={textStyle}>{textContent}</Text>;
    }
    return node;
  };

  const hasLeading = () => isLoading() || own.icon != null;
  const padLeft = () => {
    if (isIconOnly()) return 0;
    return hasLeading() ? Math.max(10, metrics().padX - 4) : metrics().padX;
  };
  const padRight = () => (isIconOnly() ? 0 : metrics().padX);

  const buttonBody = () => (
    <View
      style={{
        height: metrics().height,
        width: isIconOnly() ? metrics().height : undefined,
        paddingLeft: padLeft(),
        paddingRight: padRight(),
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "center",
        gap: 8,
      }}
    >
      <If when={isLoading()} else={own.icon}>
        <View ref={spinNode} style={{ alignItems: "center", justifyContent: "center" }}>
          <Spinner size="sm" color={labelColor()} />
        </View>
      </If>
      <If when={own.children != null}>{renderLabel(own.children)}</If>
    </View>
  );

  const buttonShadow = (): ViewStyle => {
    if (isDisabled()) return {};
    if (isPrimaryWhite()) {
      const glowA = hovered() ? 0.24 : 0.14;
      return {
        boxShadow: `0px 4px 16px rgba(255, 255, 255, ${glowA})` as `${number}px ${number}px ${number}px ${string}`,
      };
    }
    if ((isFilledTinted() || own.destructive) && resolvedTier() !== "solid") {
      const base = own.destructive ? (own.tint ?? ACCENT_TOKENS.coral) : (own.tint ?? ACCENT_TOKENS.blue);
      return {
        boxShadow: `0px 4px 14px ${withAlpha(base, hovered() ? 0.34 : 0.22)}` as `${number}px ${number}px ${number}px ${string}`,
      };
    }
    return {};
  };

  const isSquircle = () => resolvedShape() === "rounded" && cornerShape() === "squircle";

  return (
    <View
      role="button"
      focusable={!isDisabled()}
      accessibilityLabel={
        own.accessibilityLabel ?? (typeof own.children === "string" ? own.children : undefined)
      }
      accessibilityValue={own.accessibilityValue ?? (isLoading() ? "busy" : undefined)}
      state={{ disabled: isDisabled() }}
      {...rest}
      ref={(node) => {
        rootNode.set(node);
        forwardNodeRef(own.ref, node);
      }}
      onLayout={own.onLayout}
      onSizeChange={(size) => {
        updateSizeSignal(layoutSize, size);
        own.onSizeChange?.(size);
      }}
      onPointerEnter={() => {
        hovered.set(true);
        press.onHover();
      }}
      onPointerLeave={() => {
        hovered.set(false);
        press.onLeave();
      }}
      onPointerDown={(e: PointerEvent) => {
        press.onPointerDown(e);
        own.onPointerDown?.(e);
      }}
      onPointerMove={(e: PointerEvent) => {
        press.onPointerMove(e);
        own.onPointerMove?.(e);
      }}
      onPointerUp={(e: PointerEvent) => {
        press.onPointerUp(e);
        own.onPointerUp?.(e);
      }}
      onPointerCancel={(e: PointerEvent) => {
        press.onPointerCancel(e);
        own.onPointerCancel?.(e);
      }}
      onPress={() => {
        press.onPress();
        own.onPress?.();
      }}
      onRelease={() => {
        press.onRelease();
        own.onRelease?.();
      }}
      onClick={handleTrigger}
      onKeyDown={(e) => {
        if (!isDisabled() && !isLoading() && (e.key === "Enter" || e.key === " ")) {
          e.preventDefault();
          press.triggerKeyPress();
          handleTrigger(e);
        }
        own.onKeyDown?.(e);
      }}
      style={[
        {
          alignSelf: "flex-start",
          borderRadius: buttonRadius(),
          cornerSmoothing: isSquircle(),
          borderCurve: isSquircle() ? "continuous" : "circular",
          opacity: isDisabled() && !isPrimaryWhite() ? 0.52 : 1,
        },
        buttonShadow(),
        own.style,
      ]}
    >
      <If
        when={!withinGlass() || isPrimaryWhite() || isFilledTinted() || Boolean(own.destructive)}
        else={
          /* Anti-glass-on-glass fallback when explicitly placed directly inside a <Glass> view */
          <View
            style={{
              borderRadius: buttonRadius(),
              cornerSmoothing: isSquircle(),
              borderCurve: isSquircle() ? "continuous" : "circular",
              backgroundColor: glassTint(),
              borderWidth: 0.5,
              borderColor: highContrast()
                ? DARK_BORDER_TOKENS.highContrastStroke
                : scheme() === "dark"
                  ? "rgba(255, 255, 255, 0.22)"
                  : "rgba(255, 255, 255, 0.45)",
              overflow: "hidden",
            }}
          >
            {buttonBody()}
          </View>
        }
      >
        <Glass
          variant={isPrimaryWhite() ? "clear" : "default"}
          shape={resolvedShape()}
          rimMode="along"
          within={false}
          borderRadius={buttonRadius()}
          tint={glassTint()}
          solidFallback={solidFallback()}
          separatesTint={Boolean(own.destructive) || isFilledTinted()}
          pressed={press.pressed()}
          pointerX={press.pointerX()}
          pointerY={press.pointerY()}
          glowMotion={press.glow}
          blur={isPrimaryWhite() ? 0 : 3}
          saturation={tokens().fieldSaturate}
          gain={tokens().fieldGain}
          dispersion={isPrimaryWhite() ? 0.16 : isIconOnly() ? 0.55 : 0.42}
          bend={isPrimaryWhite() ? 6 : isIconOnly() ? 12 : 10}
          rimColor={tokens().fieldOutline}
          rimShine={isPrimaryWhite() ? 0.22 : tokens().fieldShine}
          sheen={0}
        >
          {buttonBody()}
        </Glass>
      </If>
    </View>
  );
}

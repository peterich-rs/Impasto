import {
  cleanup,
  effect,
  signal,
  split,
  Text,
  View,
  type MotionBindings,
  type Node,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { add, bindMotion, mul } from "impasto/motion";
import { forwardNodeRef, Glass } from "./glass";
import { createMotionSpring } from "./internal/motion";
import {
  ACCENT_TOKENS,
  CONTROL_SIZES,
  DARK_BORDER_TOKENS,
  DARK_INK_TOKENS,
  DARK_SURFACE_TOKENS,
  GlassText,
  RADIUS,
  SPACE,
  TYPOGRAPHY,
  useGlisseTheme,
  withAlpha,
} from "./internal/tokens";

export type StatusTone = "amber" | "emerald" | "blue" | "coral" | "violet" | "cyan" | "neutral";

function toneColor(tone: StatusTone): string {
  switch (tone) {
    case "amber":
      return ACCENT_TOKENS.amber;
    case "emerald":
      return ACCENT_TOKENS.emerald;
    case "blue":
      return ACCENT_TOKENS.blue;
    case "coral":
      return ACCENT_TOKENS.coral;
    case "violet":
      return ACCENT_TOKENS.violet;
    case "cyan":
      return ACCENT_TOKENS.cyan;
    default:
      return "rgba(255, 255, 255, 0.45)";
  }
}

export interface StatusPillProps extends ViewProps {
  label: string;
  tone?: StatusTone;
  dotColor?: string;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

/**
 * Top-bar semantic status / version pill (`components.md §2`):
 * `28pt` height, `10pt` radius, `6×6` glowing dot + `11pt` single-line label.
 */
export function StatusPill(props: StatusPillProps) {
  const [own, rest] = split(props, ["label", "tone", "dotColor", "style", "ref"]);
  const { scheme, tokens, cornerShape, reduceTransparency, highContrast } = useGlisseTheme();
  const dot = () => own.dotColor ?? toneColor(own.tone ?? "blue");
  const isSquircle = () => cornerShape() === "squircle";

  const bg = () => {
    if (scheme() === "dark") {
      return reduceTransparency()
        ? DARK_SURFACE_TOKENS.statusPillSolid
        : DARK_SURFACE_TOKENS.statusPill;
    }
    return reduceTransparency() ? "rgba(255, 255, 255, 0.84)" : "rgba(0, 0, 0, 0.08)";
  };

  return (
    <View
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[
        {
          height: CONTROL_SIZES.sm.height,
          borderRadius: RADIUS.sm,
          cornerSmoothing: isSquircle(),
          borderCurve: isSquircle() ? "continuous" : "circular",
          paddingHorizontal: SPACE["2_5"],
          flexDirection: "row",
          alignItems: "center",
          gap: 6,
          backgroundColor: bg(),
          borderWidth: 0.5,
          borderColor: highContrast()
            ? DARK_BORDER_TOKENS.highContrastStroke
            : scheme() === "dark"
              ? DARK_BORDER_TOKENS.cardSubtle
              : "rgba(15, 20, 32, 0.12)",
        },
        own.style,
      ]}
    >
      <View
        style={{
          width: 6,
          height: 6,
          borderRadius: 3,
          backgroundColor: dot(),
          boxShadow: `0px 0px 6px ${withAlpha(dot(), 0.65)}` as `${number}px ${number}px ${number}px ${string}`,
        }}
      />
      <Text
        style={{
          fontSize: TYPOGRAPHY.caption.fontSize,
          fontWeight: TYPOGRAPHY.caption.fontWeight,
          color: scheme() === "dark" ? DARK_INK_TOKENS.primary : tokens().foreground,
          numberOfLines: 1,
        }}
      >
        {own.label}
      </Text>
    </View>
  );
}

export interface GlassBadgeProps extends ViewProps {
  label: string;
  tone?: Exclude<StatusTone, "neutral">;
  tint?: string;
  solidFallback?: string;
  /** Fades out and scales to `0.86` when a parent card displays a drag/reorder hint. */
  yielded?: boolean;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

/**
 * Luminous Liquid Glass capsule micro-badge (`components.md §3`):
 * `20pt` height `Capsule()`, `10pt semibold`, `.clear` glass tinted with `emeraldGlassTint`
 * (falling back to `#29B86B` in solid mode), with smooth yield fade when hovered.
 */
export function GlassBadge(props: GlassBadgeProps) {
  const [own, rest] = split(props, ["label", "tone", "tint", "solidFallback", "yielded", "style", "ref"]);
  const { reduceMotion } = useGlisseTheme();
  const rootNode = signal<Node | null>(null);
  const visSpring = createMotionSpring(own.yielded ? 0 : 1, 620, 46, reduceMotion);
  const scaleMV = add(0.86, mul(visSpring.value, 0.14));

  effect(() => {
    const node = rootNode();
    if (!node) return;
    const bindings: MotionBindings = { opacity: visSpring.value };
    if (!reduceMotion()) bindings.scale = scaleMV;
    const unbind = bindMotion(node, bindings);
    cleanup(unbind);
  });

  effect(() => {
    const goal = own.yielded ? 0 : 1;
    if (Math.abs(visSpring.target() - goal) > 0.01) {
      visSpring.set(goal);
    }
  });
  cleanup(() => scaleMV.dispose());

  const resolvedTint = () => {
    if (own.tint) return own.tint;
    const tone = own.tone ?? "emerald";
    if (tone === "emerald") return ACCENT_TOKENS.emeraldGlassTint;
    return withAlpha(toneColor(tone), 0.42);
  };

  const resolvedSolid = () => {
    if (own.solidFallback) return own.solidFallback;
    const tone = own.tone ?? "emerald";
    if (tone === "emerald") return ACCENT_TOKENS.emeraldSolidFallback;
    return toneColor(tone);
  };

  return (
    <View
      {...rest}
      ref={(node) => {
        rootNode.set(node);
        forwardNodeRef(own.ref, node);
      }}
      style={[
        {
          alignSelf: "flex-start",
        },
        own.style,
      ]}
    >
      <Glass
        variant="clear"
        shape="capsule"
        tint={resolvedTint()}
        solidFallback={resolvedSolid()}
        bend={8}
        dispersion={0.32}
        rimShine={0.85}
        sheen={0.14}
        style={{
          height: CONTROL_SIZES.xs.height,
          paddingHorizontal: SPACE[2],
          alignItems: "center",
          justifyContent: "center",
        }}
      >
        <GlassText
          style={{
            fontSize: TYPOGRAPHY.micro.fontSize,
            fontWeight: TYPOGRAPHY.micro.fontWeight,
            color: DARK_INK_TOKENS.primary,
            numberOfLines: 1,
          }}
        >
          {own.label}
        </GlassText>
      </Glass>
    </View>
  );
}

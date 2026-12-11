import { split, View, type Child, type Ref, type StyleProp, type ViewProps, type ViewStyle } from "impasto";
import { forwardNodeRef } from "./glass";
import { GLASS_SPEC, GlassGroupContext } from "./internal/tokens";

export interface GlassGroupProps extends ViewProps {
  /** Spacing between adjacent glass controls (`8–10pt`, defaults to `10pt`). */
  spacing?: number;
  /** Stack direction (`row` or `column`). */
  direction?: "row" | "column";
  /** Wrap items onto multiple lines when overflowing horizontally. */
  wrap?: boolean;
  children?: Child;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

const GROUP_KEYS = ["spacing", "direction", "wrap", "children", "style", "ref"] as const;

/**
 * Optical container for 2+ adjacent Liquid Glass controls (`liquid-glass.md §2.2`),
 * matching SwiftUI's `GlassEffectContainer(spacing: 8–10)`.
 */
export function GlassGroup(props: GlassGroupProps) {
  const [own, rest] = split(props, [...GROUP_KEYS]);
  const spacing = () => own.spacing ?? GLASS_SPEC.groupSpacing;

  return (
    <GlassGroupContext.Provider value={() => ({ spacing: spacing() })}>
      <View
        {...rest}
        ref={(node) => forwardNodeRef(own.ref, node)}
        style={[
          {
            flexDirection: own.direction ?? "row",
            flexWrap: own.wrap ? "wrap" : "nowrap",
            alignItems: "center",
            gap: spacing(),
          },
          own.style,
        ]}
      >
        {own.children}
      </View>
    </GlassGroupContext.Provider>
  );
}

/** Alias matching Apple's `GlassEffectContainer` naming. */
export const GlassEffectContainer = GlassGroup;

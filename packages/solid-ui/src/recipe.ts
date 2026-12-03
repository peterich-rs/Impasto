import type { ViewStyle } from "@impasto/solid-renderer";
import type { Theme } from "./theme.ts";

type VariantNames = Record<string, Record<string, unknown>>;
export type VariantSelection<V extends VariantNames> = { [K in keyof V]?: keyof V[K] };
type VariantStyles = Record<string, Record<string, ViewStyle>>;
type SlotStyles<S extends string> = Partial<Record<S, ViewStyle>>;
type SlotVariants<S extends string> = Record<string, Record<string, SlotStyles<S>>>;

function mergeStyle(base: ViewStyle, fragment: ViewStyle | undefined): ViewStyle {
  if (!fragment) return base;
  const result = { ...base, ...fragment };
  for (const key of Object.keys(fragment) as (keyof ViewStyle)[]) {
    if (!key.startsWith("_")) continue;
    const before = base[key];
    const after = fragment[key];
    if (before && typeof before === "object" && after && typeof after === "object") {
      Object.assign(result, { [key]: { ...before, ...after } });
    }
  }
  return result;
}

export function defineRecipe<V extends VariantStyles>(config: {
  base?: (theme: Theme) => ViewStyle;
  variants: (theme: Theme) => V;
  defaultVariants?: VariantSelection<V>;
  compoundVariants?: (theme: Theme) => readonly { when: VariantSelection<V>; style: ViewStyle }[];
}): (theme: Theme, selection?: VariantSelection<V>) => ViewStyle {
  return (theme, selection) => {
    const chosen = { ...config.defaultVariants, ...selection };
    const variants = config.variants(theme);
    let output = config.base?.(theme) ?? {};
    for (const key of Object.keys(variants)) {
      const value = chosen[key];
      if (typeof value === "string") output = mergeStyle(output, variants[key]?.[value]);
    }
    for (const compound of config.compoundVariants?.(theme) ?? []) {
      if (Object.entries(compound.when).every(([key, value]) => chosen[key] === value)) {
        output = mergeStyle(output, compound.style);
      }
    }
    return output;
  };
}

export function defineSlotRecipe<S extends string, V extends SlotVariants<S>>(config: {
  slots: readonly S[];
  base?: (theme: Theme) => SlotStyles<S>;
  variants: (theme: Theme) => V;
  defaultVariants?: VariantSelection<V>;
}): (theme: Theme, selection?: VariantSelection<V>) => Record<S, ViewStyle> {
  return (theme, selection) => {
    const base = config.base?.(theme);
    const variants = config.variants(theme);
    const chosen = { ...config.defaultVariants, ...selection };
    const output = {} as Record<S, ViewStyle>;
    for (const slot of config.slots) {
      let style = base?.[slot] ?? {};
      for (const key of Object.keys(variants)) {
        const value = chosen[key];
        if (typeof value === "string") style = mergeStyle(style, variants[key]?.[value]?.[slot]);
      }
      output[slot] = style;
    }
    return output;
  };
}

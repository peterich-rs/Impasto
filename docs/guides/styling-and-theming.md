# Styling, Primitives, and Theming

Impasto compiles styles and UI primitives directly to native engine representations rather than running a browser CSS engine.

## Inline Styles and Utility Classes

Components accept an inline `style` object, Tailwind-inspired `class` / `classList` utility tokens, or both. See the generated [Native Style Utilities](../style-utilities.gen.md) reference for every supported property, state condition, and utility family.

- Numeric spacing classes such as `p-4` use spacing steps (default `4` logical points per step). Bracketed values such as `p-[4px]` specify exact scene points.
- `class="flex"` sets `display: "flex"` without forcing direction; add `flex-row` for horizontal rows.
- Within a class string, later longhand properties override earlier ones (`p-4 pl-2` overrides only `paddingLeft`).
- Unknown utility tokens fail at compile time instead of falling back to `auto`.

## Components and Unstyled Primitives

`@impasto/solid-ui` provides styled components (`View`, `Row`, `Column`, `Stack`, `Grid`, `Text`, `Button`, `Field`, `TextArea`, `Switch`, `Dialog`, `Sheet`, `Tabs`, `Menu`, `Popover`, `Tooltip`, `Toast`, `Canvas`, `ShaderEffect`, `Icon`, `VirtualList`, `ScrollArea`).

For custom design systems, `@impasto/solid-ui/primitives` exports unstyled behavioral primitives:

- `Pressable`
- `Tabs`
- `SplitPane`
- `Switch`, `Checkbox`, `RadioGroup`, `Slider`, `Select`, `Combobox`
- `FocusTrap`, `DismissableLayer`, `Popover`, `Menu`, `Tooltip`
- `Field`, `Dialog`, `Sheet`
- `ListBox`, `Tree`, `VirtualTable`

## Engine-Evaluated State Blocks

Interactive state styles are evaluated directly by the Rust engine rather than triggering Solid re-renders on hover or press:

- Inline blocks: `_hover`, `_focus`, `_active`, `_disabled`, `_focusVisible`, `_focusWithin`, `_selected`, `_checked`
- Group inheritance: `_groupHover`, `_groupActive`, `_groupSelected`, `_groupDisabled`, or scoped groups such as `"_groupSelected/tool"` matching the nearest ancestor with `group="tool"`
- Utility prefixes: `hover:`, `focus:`, `active:`, `disabled:`, `focus-visible:`, `selected:`, `checked:`, `group-hover:`, `group-selected:`, `sm:`, `md:`, `lg:`, `xl:`, `2xl:`, `dark:`

```tsx
<Pressable group="tool" style={{ padding: 8, _selected: { backgroundColor: "#1f2937" } }}>
  <Text style={{ color: "#9ca3af", "_groupSelected/tool": { color: "#ffffff" } }}>
    Inspect
  </Text>
</Pressable>
```

## Overlays, Geometry, and Pointer Control

`@impasto/solid-renderer` exports layout and overlay primitives for popovers, menus, and drag interactions:

- **`Portal`**: renders children into an overlay root while preserving the caller's Solid context.
- **`Anchored`**: positions an overlay relative to an anchor node after layout, clamped to viewport bounds.
- **`useNodeRect(() => handle)`**: subscribes to a node's laid-out rectangle.
- **`pointerEvents`**: use `"none"` for decorative layers and `"box-none"` for transparent containers whose children remain interactive.
- **Propagation & capture**: call `event.stopPropagation()` to stop bubbling, or `scene.setPointerCapture(event.currentTarget, event.pointerId)` during drag start (automatically released on pointer up or cancel).

## Compile-Time Theme Tokens

Declare semantic `colors` and `lengths` token keys in `app.toml` under `[theme.tokens]` or in `src/theme.ts` as a `const` literal export:

```ts
// src/theme.ts
export const themeTokens = {
  colors: ["surface.panel", "accent.primary"],
  lengths: ["space.trade"],
} as const;
```

Run `impasto sync` to generate typed token declarations. Bind concrete values at runtime with `extendThemeTokens` from `@impasto/solid-ui`, and reference tokens directly in native styles so theme switches update without running JS effects:

```tsx
<View style={{ backgroundColor: { token: "surface.panel" }, gap: { token: "space.trade" } }} />
```

## Compile-Time i18n

Store locale JSON catalogs under `locales/*.json` (nested keys supported, with `{name}` interpolation placeholders) and configure a fallback locale in `app.toml`:

```toml
[i18n]
default_locale = "en"
```

Run `impasto sync` to generate `ImpastoMessages` types for `t()` from `@impasto/i18n`:

```tsx
import { setLanguage, t } from "@impasto/i18n";

<Text>{t("app.welcome", { name: "Impasto" })}</Text>
```

In release builds, statically referenced keys are retained per call site, and dynamic lookups with a statically identifiable namespace prefix retain only that namespace.

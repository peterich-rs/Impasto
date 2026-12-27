# Styling and theming

Import native components from `impasto`. Use Tailwind v4 utilities in `class` and use `style` for values calculated by the app. `classList` accepts a map of class names to booleans.

```tsx
import { Text, View } from "impasto";

export function Callout(props: { message: string }) {
  return (
    <View class="rounded-lg bg-slate-100 p-3 dark:bg-slate-800">
      <Text class="text-slate-900 dark:text-slate-100">{props.message}</Text>
    </View>
  );
}
```

The style engine supports native flexbox and grid properties, responsive variants, and interaction variants such as `hover:`, `active:`, and `focus-visible:`. Use a state prop such as `state={{ selected: true }}` to match a `selected:` variant. Use `hoverStyle`, `activeStyle`, or `selectedStyle` for inline values that depend on interaction state.

`setTheme` binds theme tokens for the window. Use a color token named `accent` as `bg-accent`. A `{ light, dark }` pair resolves according to the active color scheme. Use `setColorScheme("dark")` or `setColorScheme("light")` to override the platform scheme. Read `token(name)()` when JavaScript or a Canvas draw function needs a token value.

Run `impasto sync` to generate the app's TypeScript declarations for supported inline properties and component props. The declarations come from the [native style source](../../crates/engine/src/style/ts_types.rs) and the [runtime API](../../crates/javascript/src/session/declarations.rs).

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

`setTheme` updates theme tokens incrementally for the window (preserving unspecified tokens). Use a color token named `accent` as `bg-accent`. A `{ light, dark }` pair resolves according to the active color scheme. Use `setColorScheme("dark")` or `setColorScheme("light")` to override the platform scheme. Read `token(name)()` when JavaScript or a Canvas draw function needs a token value, `platformSettings().colorScheme` (and `direction` with automatic RTL language prefix detection) for OS settings, and `windowMetrics()` (`width`, `height`, `devicePixelRatio`, `safeAreaInsets`, `viewInsets`) for layout geometry.

Accessibility and input props use strict TypeScript literal unions: `role` accepts 38 `SemanticsRole` values (including `"dialog"`, `"alertdialog"`, `"alert"`, `"status"`, `"progressbar"`, `"list"`, `"listitem"`, `"group"`, `"spinbutton"`, `"complementary"`, `"toolbar"`, `"heading"`, `"link"`), `<Input>` enforces strict `KeyboardType` / `AutofillHint` literals, and `<View>` / `<Overlay>` support `focusScope` and `tabOrder`. Use `split` with exact tuple generics to separate component props cleanly.

Run `impasto sync` to generate the app's TypeScript declarations under `.impasto/types/impasto/` for the five native modules (`"impasto"`, `"impasto/motion"`, `"impasto/canvas"`, `"impasto/debug"`, `"impasto:rt"`). The declarations come from the [native style source](../../crates/engine/src/style/ts_types.rs), the [module export table](../../crates/javascript/src/api.rs), and the [runtime declarations](../../crates/javascript/src/session/declarations.rs).

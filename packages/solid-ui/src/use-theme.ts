import { createContext, createSignal, onCleanup, useContext, type Accessor } from "solid-js";
import { createTheme, onThemeChange, type Theme } from "./theme.ts";

type ThemeSource = {
  theme: Accessor<Theme>;
  brightness: Accessor<Theme["brightness"] | "system">;
  tokens: Accessor<ThemeOverrides | undefined>;
};

type ThemeTokens = Pick<Theme, "color" | "space" | "shape" | "typography">;
type PartialTokens<T> = { [K in keyof T]?: T[K] extends object ? PartialTokens<T[K]> : T[K] };
export type ThemeOverrides = PartialTokens<ThemeTokens>;

export const ThemeContext = createContext<ThemeSource>();
let clients = 0;
let stop: (() => void) | undefined;
const [systemTheme, setSystemTheme] = createSignal<Theme>();

export function useSystemTheme(): Accessor<Theme> {
  if (clients === 0) {
    const read = createTheme();
    setSystemTheme(read());
    stop = onThemeChange(() => setSystemTheme(read()));
  }
  clients += 1;
  onCleanup(() => {
    clients -= 1;
    if (clients === 0) {
      stop?.();
      stop = undefined;
    }
  });
  return () => systemTheme() as Theme;
}

/** Reads the nearest theme provider or the current window's system theme. */
export function useTheme(): Accessor<Theme> {
  return useContext(ThemeContext)?.theme ?? useSystemTheme();
}

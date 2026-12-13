import { cleanup, effect, store } from "impasto";
import * as core from "@app/devtools-core";

export type ThemePreference = "system" | "dark" | "light";
export type EditorPreference = "vscode" | "cursor" | "zed";

type StoredPreferences = {
  inspectorWidth?: number;
  consoleHeight?: number;
  theme?: string;
  editor?: string;
  filters?: Record<string, string>;
};

type PreferencesState = {
  inspectorWidth: number;
  consoleHeight: number;
  theme: ThemePreference;
  editor: EditorPreference;
  filters: Record<string, string>;
};

function clampDimension(value: unknown, fallback: number, min: number, max: number): number {
  return typeof value === "number" && Number.isFinite(value)
    ? Math.min(max, Math.max(min, value))
    : fallback;
}

export function createPreferencesStore(run: <T>(task: () => T | Promise<T>) => Promise<T | undefined>) {
  let stored: StoredPreferences = {};
  try {
    stored = JSON.parse(core.loadPreferences()) ?? {};
  } catch {
    stored = {};
  }

  const forcedAppearance = core.preferredAppearance();
  const initialTheme = forcedAppearance !== "system" ? forcedAppearance : stored.theme;
  const savedThemePreference = stored.theme;

  const [prefs, setPrefs] = store<PreferencesState>({
    inspectorWidth: clampDimension(stored.inspectorWidth, 344, 256, 560),
    consoleHeight: clampDimension(stored.consoleHeight, 225, 110, 360),
    theme: initialTheme === "dark" || initialTheme === "light" ? initialTheme : "system",
    editor: stored.editor === "cursor" || stored.editor === "zed" ? stored.editor : "vscode",
    filters: stored.filters && typeof stored.filters === "object" ? { ...stored.filters } : {},
  });

  let saveTimer: ReturnType<typeof setTimeout> | undefined;
  let lastSerialized = "";
  effect(() => {
    const chosenTheme = prefs.theme;
    const persistTheme =
      forcedAppearance !== "system" && chosenTheme === forcedAppearance
        ? (savedThemePreference ?? "system")
        : chosenTheme;
    const next = JSON.stringify({
      inspectorWidth: prefs.inspectorWidth,
      consoleHeight: prefs.consoleHeight,
      theme: persistTheme,
      editor: prefs.editor,
      filters: prefs.filters,
    });
    if (saveTimer !== undefined) clearTimeout(saveTimer);
    if (lastSerialized === next) return;
    lastSerialized = next;
    saveTimer = setTimeout(() => {
      void run(() => core.savePreferences(next));
    }, 180);
  });
  cleanup(() => {
    if (saveTimer !== undefined) clearTimeout(saveTimer);
  });

  function preference(key: string, fallback: string) {
    return [
      () => {
        const saved = prefs.filters[key];
        return typeof saved === "string" ? saved : fallback;
      },
      (next: string) => {
        setPrefs("filters", key, next);
      },
    ] as const;
  }

  return {
    inspectorWidth: () => prefs.inspectorWidth,
    setInspectorWidth: (update: (previous: number) => number) => setPrefs("inspectorWidth", update),
    consoleHeight: () => prefs.consoleHeight,
    setConsoleHeight: (update: (previous: number) => number) => setPrefs("consoleHeight", update),
    theme: () => prefs.theme,
    setTheme: (next: ThemePreference) => setPrefs("theme", next),
    editor: () => prefs.editor,
    setEditor: (next: EditorPreference) => setPrefs("editor", next),
    preference,
  };
}

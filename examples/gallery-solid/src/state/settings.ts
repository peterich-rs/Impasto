import { signal } from "impasto";
export type Updown = "cn" | "intl";
export type Settings = {
  updown: Updown;
  locale: "zh" | "en";
  timeScale: number;
  brightness: "dark" | "light";
};
const KEY = "impasto.quotes.settings.v1";
const settings = signal<Settings>({
  updown: "intl",
  locale: "zh",
  timeScale: 60,
  brightness: "dark",
});
const loaded = signal(false);
export const settingsSig = settings;
export const settingsLoaded = loaded;
export function updateSettings(patch: Partial<Settings>): void {
  settings.update((prev) => ({
    ...prev,
    ...patch,
  }));
  void persist();
}
async function persist(): Promise<void> {
  try {
    const { AsyncStorage } = await import("@impasto/async-storage");
    await AsyncStorage.multiSet([[KEY, JSON.stringify(settings())]]);
  } catch {
    /* unlinked scene: keep the in-memory copy */
  }
}
export async function loadSettings(): Promise<void> {
  if (loaded()) {
    return;
  }
  loaded.set(true);
  try {
    const { AsyncStorage } = await import("@impasto/async-storage");
    const [[, raw]] = await AsyncStorage.multiGet([KEY]);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<Settings>;
      settings.update((prev) => ({
        ...prev,
        updown: parsed.updown === "intl" || parsed.updown === "cn" ? parsed.updown : prev.updown,
        locale: parsed.locale === "en" ? "en" : "zh",
        brightness: parsed.brightness === "light" ? "light" : "dark",
        timeScale:
          parsed.timeScale && parsed.timeScale > 0
            ? parsed.timeScale
            : prev.timeScale,
      }));
    }
  } catch {
    /* unlinked scene */
  }
}

/** Up/down color convention. cn: red rises. intl: green rises. */
export function toneFor(
  last: number,
  prevClose: number,
  updown: Updown,
): "up" | "down" | "flat" {
  if (last > prevClose) {
    return updown === "cn" ? "up" : "down";
  }
  if (last < prevClose) {
    return updown === "cn" ? "down" : "up";
  }
  return "flat";
}

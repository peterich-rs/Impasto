import { flush, signal, store, unwrap } from "impasto";

export type Updown = "cn" | "intl";
export type Settings = {
  updown: Updown;
  locale: "zh" | "en";
  timeScale: number;
  brightness: "dark" | "light";
};

const KEY = "impasto.quotes.settings.v1";

const [settingsState, setSettings] = store<Settings>({
  updown: "intl",
  locale: "zh",
  timeScale: 60,
  brightness: "dark",
});
const loaded = signal(false);

/** Fine-grained Solid2 store: reading a single field subscribes only to that field. */
export const settings = settingsState;
/** Accessor returning the fine-grained store proxy for ergonomic reactive reads. */
export const settingsSig = (): Readonly<Settings> => settingsState;
export const settingsLoaded = loaded;

export function updateSettings(patch: Partial<Settings>): void {
  flush(() => {
    setSettings(patch);
  });
  void persist();
}

async function persist(): Promise<void> {
  try {
    const { asyncStorage } = await import("@impasto/storage");
    await asyncStorage.setItem(KEY, JSON.stringify(unwrap(settingsState)));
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
    const { asyncStorage } = await import("@impasto/storage");
    const raw = await asyncStorage.getItem(KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<Settings>;
      flush(() => {
        setSettings((prev) => ({
          updown:
            parsed.updown === "intl" || parsed.updown === "cn"
              ? parsed.updown
              : prev.updown,
          locale: parsed.locale === "en" ? "en" : "zh",
          brightness: parsed.brightness === "light" ? "light" : "dark",
          timeScale:
            parsed.timeScale && parsed.timeScale > 0
              ? parsed.timeScale
              : prev.timeScale,
        }));
      });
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

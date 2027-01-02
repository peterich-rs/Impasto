import { settings } from "./state/settings.ts";

/** App copy. Subscribes only to `settings.locale` via the native store. */
export function loc(zh: string, en: string): string {
  return settings.locale === "en" ? en : zh;
}

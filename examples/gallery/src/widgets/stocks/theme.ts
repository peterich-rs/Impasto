import { setColorScheme, setTheme, token, type Theme, type ViewStyle } from "impasto";
import { loc } from "../../copy.ts";
import { settings } from "../../state/settings.ts";
import type { Sector } from "../../engine/analytics.ts";
import type { Quote } from "../../engine/types.ts";

const dark = {
  bg: "#13161C",
  bar: "#1B1F27",
  surface: "#181C24",
  raised: "#2B303A",
  line: "#2C313C",
  ink: "#F1F3F7",
  dim: "#9CA3AF",
  faint: "#78808F",
  lime: "#C6EF71",
  up: "#3FD49F",
  down: "#FF5E74",
  amber: "#FFB548",
  blue: "#7EAAFF",
};

const light: typeof dark = {
  bg: "#F4F6F9",
  bar: "#FFFFFF",
  surface: "#FFFFFF",
  raised: "#E6ECF2",
  line: "#D2DAE4",
  ink: "#152033",
  dim: "#475569",
  faint: "#5B6A82",
  lime: "#4F7716",
  up: "#067A54",
  down: "#C42542",
  amber: "#A35808",
  blue: "#1F5BB5",
};

type TokenName = keyof typeof dark;

const GALLERY_THEME: Theme = Object.fromEntries(
  (Object.keys(dark) as TokenName[]).map((key) => [
    key,
    { light: light[key], dark: dark[key] },
  ]),
);

let themeInstalled = false;
const tokenReaders: Partial<Record<TokenName, () => string | number | undefined>> = {};

/** Registers Gallery's light/dark semantic tokens with Impasto's native theme engine. */
export function ensureTheme(): void {
  if (themeInstalled) return;
  themeInstalled = true;
  setTheme(GALLERY_THEME);
  setColorScheme(settings.brightness);
}

ensureTheme();

function normalizeHex(value: string): string {
  // Native `token()` formats Rgba as 8-digit `#rrggbbaa`; normalize opaque colors
  // to 6-digit `#rrggbb` so `${color}AA` alpha suffixes remain valid hex colors.
  return value.length === 9 && value.startsWith("#") && value.slice(7).toLowerCase() === "ff"
    ? value.slice(0, 7)
    : value;
}

function readColor(name: TokenName): string {
  const reader = (tokenReaders[name] ??= token(name));
  const resolved = reader();
  if (typeof resolved === "string") return normalizeHex(resolved);
  return (settings.brightness === "light" ? light : dark)[name];
}

export const colors = {
  get bg() { return readColor("bg"); },
  get bar() { return readColor("bar"); },
  get surface() { return readColor("surface"); },
  get raised() { return readColor("raised"); },
  get line() { return readColor("line"); },
  get ink() { return readColor("ink"); },
  get dim() { return readColor("dim"); },
  get faint() { return readColor("faint"); },
  get lime() { return readColor("lime"); },
  get up() { return readColor("up"); },
  get down() { return readColor("down"); },
  get amber() { return readColor("amber"); },
  get blue() { return readColor("blue"); },
};

export const filling: ViewStyle = { flex: 1, minHeight: 0, minWidth: 0, gap: 0 };

export function change(quote: Pick<Quote, "last" | "prevClose">): number {
  return ((quote.last - quote.prevClose) / quote.prevClose) * 100;
}

export function sign(value: number, digits = 2): string {
  return `${value >= 0 ? "+" : ""}${value.toFixed(digits)}`;
}

export function tone(value: number): string {
  const reversed = settings.updown === "cn";
  return value === 0 ? colors.dim : (value > 0) !== reversed ? colors.up : colors.down;
}

export function compact(value: number): string {
  const magnitude = Math.abs(value);
  return magnitude >= 1_000_000_000
    ? `${(value / 1_000_000_000).toFixed(2)}B`
    : magnitude >= 1_000_000
      ? `${(value / 1_000_000).toFixed(2)}M`
      : magnitude >= 10_000
        ? `${(value / 1_000).toFixed(1)}K`
        : String(Math.round(value));
}

export function clock(ms: number, seconds = true): string {
  const sec = Math.max(0, Math.floor(ms / 1000));
  const part = (n: number) => String(n).padStart(2, "0");
  return `${part(Math.floor(sec / 3600) % 24)}:${part(Math.floor(sec / 60) % 60)}${seconds ? `:${part(sec % 60)}` : ""}`;
}

export function code(symbol: string): string {
  return symbol.split(".")[0]!;
}

export function sectorLabel(sector: Sector | undefined): string {
  switch (sector) {
    case "technology": return loc("科技", "Technology");
    case "health": return loc("医疗", "Health");
    case "finance": return loc("金融", "Finance");
    case "consumer": return loc("消费", "Consumer");
    case "industrials": return loc("工业", "Industrials");
    case "energy": return loc("能源", "Energy");
    default: return loc("其他", "Other");
  }
}

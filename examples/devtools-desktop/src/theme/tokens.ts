import { setTheme, type ColorScheme } from "impasto";

export type Tone = "default" | "muted" | "accent" | "ok" | "warn" | "danger";

export interface CanvasPalette {
  buckets: readonly string[];
  background: string;
  panel: string;
  elevated: string;
  border: string;
  primary: string;
  secondary: string;
  accent: string;
  ok: string;
  warn: string;
  danger: string;
}

const THEME_COLORS = {
  background: { light: "#F4F6FA", dark: "#0B0D12" },
  foreground: { light: "#111622", dark: "#F0F3F9" },
  card: { light: "#FFFFFF", dark: "#171B24" },
  popover: { light: "#FFFFFF", dark: "#1C212D" },
  primary: { light: "#2563EB", dark: "#4C8BF5" },
  primaryForeground: { light: "#FFFFFF", dark: "#FFFFFF" },
  secondary: { light: "#EDF0F6", dark: "#1E2430" },
  muted: { light: "#E6EAF2", dark: "#131720" },
  mutedForeground: { light: "#5B6478", dark: "#8B95A9" },
  accent: { light: "#E1E6F0", dark: "#2A3142" },
  destructive: { light: "#DC2626", dark: "#F87171" },
  border: { light: "#DCE1EC", dark: "#232938" },
  input: { light: "#C5CCDC", dark: "#323B4F" },
  sidebar: { light: "#ECEFF5", dark: "#0F1218" },
  sidebarAccent: { light: "#E2E6F0", dark: "#1E2433" },
  ok: { light: "#0E9F6E", dark: "#34D399" },
  warn: { light: "#C27803", dark: "#FBBF24" },
} as const;

export function applyDevtoolsTheme(): void {
  setTheme({
    radius: 8,
    background: THEME_COLORS.background,
    foreground: THEME_COLORS.foreground,
    card: THEME_COLORS.card,
    "card-foreground": THEME_COLORS.foreground,
    popover: THEME_COLORS.popover,
    "popover-foreground": THEME_COLORS.foreground,
    primary: THEME_COLORS.primary,
    "primary-foreground": THEME_COLORS.primaryForeground,
    secondary: THEME_COLORS.secondary,
    "secondary-foreground": THEME_COLORS.foreground,
    muted: THEME_COLORS.muted,
    "muted-foreground": THEME_COLORS.mutedForeground,
    accent: THEME_COLORS.accent,
    "accent-foreground": THEME_COLORS.foreground,
    destructive: THEME_COLORS.destructive,
    border: THEME_COLORS.border,
    input: THEME_COLORS.input,
    ring: THEME_COLORS.primary,
    sidebar: THEME_COLORS.sidebar,
    "sidebar-foreground": THEME_COLORS.foreground,
    "sidebar-primary": THEME_COLORS.primary,
    "sidebar-primary-foreground": THEME_COLORS.primaryForeground,
    "sidebar-accent": THEME_COLORS.sidebarAccent,
    "sidebar-accent-foreground": THEME_COLORS.foreground,
    "sidebar-border": THEME_COLORS.border,
    "sidebar-ring": THEME_COLORS.primary,
  });
}

function buildCanvasPalette(brightness: ColorScheme): CanvasPalette {
  const dark = brightness === "dark";
  const background = THEME_COLORS.background[brightness];
  const panel = THEME_COLORS.card[brightness];
  const elevated = THEME_COLORS.secondary[brightness];
  const border = THEME_COLORS.border[brightness];
  const primary = THEME_COLORS.foreground[brightness];
  const secondary = THEME_COLORS.mutedForeground[brightness];
  const accent = THEME_COLORS.primary[brightness];
  const ok = THEME_COLORS.ok[brightness];
  const warn = THEME_COLORS.warn[brightness];
  const danger = THEME_COLORS.destructive[brightness];

  const buckets: string[] = [];
  const put = (first: number, entries: readonly string[]) => {
    for (let index = 0; index < entries.length; index++) buckets[first + index] = entries[index];
  };
  if (dark) {
    put(0, ["#FBBF24", "#A855F7", "#2DD4BF", "#64748B", "#4C8BF5", "#34D399", "#38BDF8", danger]);
    put(16, ["#64748B", "#94A3B8", "#22D3EE", "#FB923C", "#A855F7", "#60A5FA", "#34D399", "#4C8BF5", danger]);
    put(32, ["#4C8BF5", "#FBBF24", danger, "#C084FC"]);
    put(48, ["#4C8BF5", "#34D399", "#2DD4BF", "#A855F7", "#FBBF24", "#FB7185", "#64748B"]);
    put(64, ["#4C8BF5", "#2DD4BF", "#A855F7", "#FBBF24", "#64748B"]);
  } else {
    put(0, ["#C27803", "#555CE0", "#0D9488", "#7C8EA3", "#2563EB", "#0E9F6E", "#0284C7", danger]);
    put(16, ["#64748B", "#94A3B8", "#0891B2", "#C44909", "#7C3AED", "#3B82F6", "#059669", "#1D4ED8", danger]);
    put(32, ["#2563EB", "#C27803", danger, "#9333EA"]);
    put(48, ["#2563EB", "#0E9F6E", "#0D9488", "#7C3AED", "#C27803", "#C93668", "#64748B"]);
    put(64, ["#2563EB", "#0D9488", "#7439C3", "#C27803", "#64748B"]);
  }
  put(80, [dark ? "#232938" : "#DCE1EC", danger, secondary, dark ? "#4C8BF52E" : "#2563EB24", accent, secondary]);

  return { buckets, background, panel, elevated, border, primary, secondary, accent, ok, warn, danger };
}

const palettes: Record<ColorScheme, CanvasPalette> = {
  dark: buildCanvasPalette("dark"),
  light: buildCanvasPalette("light"),
};

export function canvasPalette(scheme: ColorScheme): CanvasPalette {
  return palettes[scheme];
}

export function toneColor(scheme: ColorScheme, tone?: Tone): string {
  const palette = palettes[scheme];
  switch (tone) {
    case "muted":
      return palette.secondary;
    case "accent":
      return palette.accent;
    case "ok":
      return palette.ok;
    case "warn":
      return palette.warn;
    case "danger":
      return palette.danger;
    default:
      return palette.primary;
  }
}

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
  background: { light: "#F5F7FA", dark: "#0D1014" },
  foreground: { light: "#121822", dark: "#E6ECF5" },
  card: { light: "#FFFFFF", dark: "#14181F" },
  popover: { light: "#FFFFFF", dark: "#191F29" },
  primary: { light: "#1D6FE8", dark: "#4C9AFF" },
  primaryForeground: { light: "#FFFFFF", dark: "#0B1220" },
  secondary: { light: "#EDF1F7", dark: "#1C222C" },
  muted: { light: "#EDF1F7", dark: "#181E27" },
  mutedForeground: { light: "#4C596E", dark: "#9AA6B8" },
  accent: { light: "#E4E9F2", dark: "#232A36" },
  destructive: { light: "#C12A31", dark: "#F05D5E" },
  border: { light: "#D8DFEA", dark: "#262D3A" },
  input: { light: "#B8C4D6", dark: "#364154" },
  sidebar: { light: "#FAFBFD", dark: "#11151B" },
  sidebarAccent: { light: "#E4E9F2", dark: "#222A37" },
  ok: { light: "#13784D", dark: "#2EC486" },
  warn: { light: "#926000", dark: "#F0B429" },
} as const;

export function applyDevtoolsTheme(): void {
  setTheme({
    radius: 6,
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
    put(0, ["#F5B041", "#8B94FD", "#2DD4BF", "#64748B", "#3B82F6", "#22C55E", "#38BDF8", danger]);
    put(16, ["#64748B", "#94A3B8", "#22D3EE", "#FB923C", "#A78BFA", "#60A5FA", "#34D399", "#3B82F6", danger]);
    put(32, ["#3B82F6", "#F59E0B", danger, "#C084FC"]);
    put(48, ["#3B82F6", "#22C55E", "#2DD4BF", "#A78BFA", "#F59E0B", "#FB7185", "#64748B"]);
    put(64, ["#3B82F6", "#2DD4BF", "#8B5CF6", "#F59E0B", "#64748B"]);
  } else {
    put(0, ["#BC6407", "#555CE0", "#0D9488", "#7C8EA3", "#2563EB", "#168743", "#0284C7", danger]);
    put(16, ["#64748B", "#94A3B8", "#0891B2", "#C44909", "#7C3AED", "#3B82F6", "#059669", "#1D4ED8", danger]);
    put(32, ["#2563EB", "#B96D06", danger, "#9333EA"]);
    put(48, ["#2563EB", "#168743", "#0D9488", "#7C3AED", "#B96D06", "#C93668", "#64748B"]);
    put(64, ["#2563EB", "#0D9488", "#7439C3", "#B96D06", "#64748B"]);
  }
  put(80, [border, danger, secondary, dark ? "#4C9AFF30" : "#1D6FE829", accent, secondary]);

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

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
  background: { light: "#F7F7F9", dark: "#0B0B0D" },
  foreground: { light: "#111114", dark: "#F4F4F5" },
  card: { light: "#FFFFFF", dark: "#131316" },
  popover: { light: "#FFFFFF", dark: "#17171B" },
  primary: { light: "#1D6FE8", dark: "#4E8EFF" },
  primaryForeground: { light: "#FFFFFF", dark: "#FFFFFF" },
  secondary: { light: "#EFEFF3", dark: "#1A1A1F" },
  muted: { light: "#F2F2F5", dark: "#151519" },
  mutedForeground: { light: "#5A5A66", dark: "#8E8E98" },
  accent: { light: "#E6E6EC", dark: "#222228" },
  destructive: { light: "#D92D20", dark: "#F87171" },
  border: { light: "#E1E1E8", dark: "#24242A" },
  input: { light: "#C9C9D4", dark: "#303038" },
  sidebar: { light: "#FAFAFC", dark: "#0E0E11" },
  sidebarAccent: { light: "#E8E8EE", dark: "#1D1D23" },
  ok: { light: "#12805C", dark: "#2DD48C" },
  warn: { light: "#B4690E", dark: "#F5B041" },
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
    put(0, ["#F59E0B", "#A855F7", "#2DD4BF", "#52525B", "#4E8EFF", "#10B981", "#38BDF8", danger]);
    put(16, ["#52525B", "#94A3B8", "#22D3EE", "#FB923C", "#A855F7", "#60A5FA", "#2DD48C", "#4E8EFF", danger]);
    put(32, ["#4E8EFF", "#F59E0B", danger, "#C084FC"]);
    put(48, ["#4E8EFF", "#2DD48C", "#2DD4BF", "#A855F7", "#F59E0B", "#FB7185", "#52525B"]);
    put(64, ["#4E8EFF", "#2DD4BF", "#A855F7", "#F59E0B", "#52525B"]);
  } else {
    put(0, ["#BC6407", "#555CE0", "#0D9488", "#7C8EA3", "#2563EB", "#168743", "#0284C7", danger]);
    put(16, ["#64748B", "#94A3B8", "#0891B2", "#C44909", "#7C3AED", "#3B82F6", "#059669", "#1D4ED8", danger]);
    put(32, ["#2563EB", "#B96D06", danger, "#9333EA"]);
    put(48, ["#2563EB", "#168743", "#0D9488", "#7C3AED", "#B96D06", "#C93668", "#64748B"]);
    put(64, ["#2563EB", "#0D9488", "#7439C3", "#B96D06", "#64748B"]);
  }
  put(80, [dark ? "#222228" : border, danger, secondary, dark ? "#4E8EFF2B" : "#1D6FE829", accent, secondary]);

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

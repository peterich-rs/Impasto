import {
  colorScheme,
  context,
  platformSettings,
  split,
  Text,
  View,
  type Accessor,
  type Child,
  type ColorScheme,
  type StyleProp,
  type TextProps,
  type TextStyle,
} from "impasto";

export type ControlSize = "xs" | "sm" | "md" | "lg";
export type GlisseCornerShape = "round" | "squircle";
export type GlisseThemeMode = "light" | "dark" | "system";
export type GlassMaterialTier = "liquid" | "material" | "solid";
export type AuroraPresetName =
  | "brandBlue"
  | "substageIndigo"
  | "activeEmerald"
  | "warningAmber";

export interface ControlMetrics {
  height: number;
  padX: number;
  fontSize: number;
}

/** Converged 4-tier control heights matching `tokens.json` (`size.controlHeight`). */
export const CONTROL_SIZES: Record<ControlSize, ControlMetrics> = {
  xs: { height: 20, padX: 8, fontSize: 10 },
  sm: { height: 28, padX: 10, fontSize: 11 },
  md: { height: 36, padX: 14, fontSize: 13 },
  lg: { height: 44, padX: 16, fontSize: 14 },
};

/** Luminous pastel semantic palette for dark glass surfaces (`color.accent`). */
export const ACCENT_TOKENS = {
  blue: "#5C94FA",
  emerald: "#4CDB90",
  emeraldGlassTint: "rgba(46, 219, 122, 0.40)",
  emeraldSolidFallback: "#29B86B",
  amber: "#FABE52",
  violet: "#AD8FFF",
  cyan: "#52D1EB",
  coral: "#FF7A75",
} as const;

/** Dark surface hierarchy (`color.darkSurface`). */
export const DARK_SURFACE_TOKENS = {
  scrimTop: "rgba(16, 16, 16, 0.84)",
  scrimBottom: "rgba(20, 20, 20, 0.90)",
  scrimSolid: "rgba(18, 18, 20, 0.98)",
  insetCard: "rgba(0, 0, 0, 0.22)",
  insetCardSolid: "rgba(0, 0, 0, 0.40)",
  inputField: "rgba(0, 0, 0, 0.36)",
  inputFieldSolid: "rgba(0, 0, 0, 0.50)",
  statusPill: "rgba(0, 0, 0, 0.24)",
  statusPillSolid: "rgba(0, 0, 0, 0.40)",
  segmentTrack: "rgba(0, 0, 0, 0.28)",
  segmentTrackSolid: "rgba(0, 0, 0, 0.44)",
  islandSolidShell: "#000000",
  islandDarkCardFill: "rgba(15, 15, 15, 0.64)",
  islandDarkCardSolid: "#0E0E0E",
} as const;

/** Dark surface ink tokens (`color.darkInk`). */
export const DARK_INK_TOKENS = {
  primary: "rgba(255, 255, 255, 0.96)",
  secondary: "rgba(255, 255, 255, 0.62)",
  tertiary: "rgba(255, 255, 255, 0.46)",
  onPrimaryGlassButton: "#0F0F0F",
  onPrimaryGlassButtonDisabled: "#424242",
} as const;

/** Dark surface hairline & top-lit border tokens (`color.darkBorder`). */
export const DARK_BORDER_TOKENS = {
  windowTopLitGradient: [
    "rgba(255, 255, 255, 0.24)",
    "rgba(255, 255, 255, 0.08)",
    "rgba(255, 255, 255, 0.04)",
  ] as const,
  windowTopLitHighContrast: [
    "rgba(255, 255, 255, 0.44)",
    "rgba(255, 255, 255, 0.20)",
    "rgba(255, 255, 255, 0.04)",
  ] as const,
  cardSubtle: "rgba(255, 255, 255, 0.07)",
  hairlineDivider: "rgba(255, 255, 255, 0.07)",
  focusRing: "rgba(255, 255, 255, 0.38)",
  highContrastStroke: "rgba(255, 255, 255, 0.30)",
} as const;

export interface AuroraPreset {
  readonly stop0: readonly [number, number, number];
  readonly stop1: readonly [number, number, number];
  readonly stop2: readonly [number, number, number];
  readonly radialAccent: string;
  readonly radialRgb: readonly [number, number, number];
  readonly radialOpacity: number;
}

/** Dark micro-aurora Metal presets (`auroraPresets.*`). */
export const AURORA_PRESETS: Record<AuroraPresetName, AuroraPreset> = {
  brandBlue: {
    stop0: [0.15, 0.39, 0.92],
    stop1: [0.22, 0.74, 0.97],
    stop2: [0.31, 0.27, 0.90],
    radialAccent: ACCENT_TOKENS.blue,
    radialRgb: [0.36, 0.58, 0.98],
    radialOpacity: 0.15,
  },
  substageIndigo: {
    stop0: [0.26, 0.22, 0.79],
    stop1: [0.51, 0.55, 0.97],
    stop2: [0.43, 0.16, 0.85],
    radialAccent: ACCENT_TOKENS.blue,
    radialRgb: [0.36, 0.58, 0.98],
    radialOpacity: 0.15,
  },
  activeEmerald: {
    stop0: [0.02, 0.59, 0.41],
    stop1: [0.20, 0.83, 0.60],
    stop2: [0.01, 0.52, 0.78],
    radialAccent: ACCENT_TOKENS.emerald,
    radialRgb: [0.30, 0.86, 0.56],
    radialOpacity: 0.15,
  },
  warningAmber: {
    stop0: [0.76, 0.25, 0.05],
    stop1: [0.98, 0.57, 0.24],
    stop2: [0.75, 0.09, 0.36],
    radialAccent: ACCENT_TOKENS.amber,
    radialRgb: [0.98, 0.75, 0.32],
    radialOpacity: 0.15,
  },
};

/** Continuous corner radius scale (`radius.*`). */
export const RADIUS = {
  xs: 8,
  sm: 10,
  md: 12,
  lg: 14,
  xl: 16,
  "2xl": 22,
  "3xl": 24,
  "4xl": 26,
  full: 9999,
} as const;

/** Computes concentric nested corner radius: `max(0, outer - inset)`. */
export function concentricRadius(outer: number, inset: number): number {
  return Math.max(0, outer - inset);
}

/** Spacing scale (`space.*`). */
export const SPACE = {
  1: 4,
  2: 8,
  "2_5": 10,
  3: 12,
  4: 16,
  5: 20,
  6: 24,
  8: 32,
} as const;

/** Converged 8-tier typography scale (`typography.scale.*`). */
export const TYPOGRAPHY = {
  micro: { fontSize: 10, fontWeight: "600" },
  caption: { fontSize: 11, fontWeight: "500" },
  bodySm: { fontSize: 12, fontWeight: "400", lineHeight: 16.5 },
  body: { fontSize: 13, fontWeight: "500" },
  cta: { fontSize: 14, fontWeight: "600" },
  titleSm: { fontSize: 20, fontWeight: "600" },
  titleHero: { fontSize: 24, fontWeight: "600" },
  priceHero: { fontSize: 52, fontWeight: "600" },
} as const;

/** Glass tint & feather tokens (`glass.*`). */
export const GLASS_SPEC = {
  primaryButtonWhiteTint: { rest: 0.92, hover: 0.98, pressed: 0.80, disabled: 0.38 },
  secondaryButtonWhiteTint: { rest: 0.06, hover: 0.12, pressed: 0.18, disabled: 0.03 },
  iconButtonWhiteTint: { rest: 0.06, hover: 0.12, pressed: 0.18 },
  groupSpacing: 10,
  islandDegree: { min: 0.2, max: 0.8, default: 0.45 },
  islandFloorTint: { min: 0.0, max: 0.55, default: 0.18 },
  textShadow: {
    dark: "rgba(0, 0, 0, 0.32)",
    light: "rgba(255, 255, 255, 0.45)",
    radius: 2,
    y: 0.5,
  },
} as const;

/** Motion curves & choreography (`motion.*`). */
export const MOTION_SPEC = {
  hover: { duration: 0.14, scale: 1.01 },
  press: { duration: 0.09, scale: 0.985 },
  iconHover: { duration: 0.12, scale: 1.04 },
  iconPress: { duration: 0.08, scale: 0.96 },
  disclosure: { cubicBezier: [0.22, 1, 0.36, 1] as const, duration: 0.24 },
  stageTransition: { cubicBezier: [0.22, 1, 0.36, 1] as const, duration: 0.38 },
  numericSpring: { response: 0.28, dampingFraction: 0.84 },
  liquidAdhesion: {
    spring: { response: 0.54, dampingFraction: 0.80 },
    pinchProgress: 0.56,
    settleProgress: 0.96,
    contentFadeOutDuration: 0.10,
    shellStartDelay: 0.06,
    totalDuration: 0.64,
  },
} as const;

/** Converts SwiftUI-style `(response, dampingFraction)` into analytical `[stiffness, damping]`. */
export function springParamsFromResponse(
  response: number,
  dampingFraction: number,
): [number, number] {
  const r = Math.max(0.04, response);
  const omega = (Math.PI * 2) / r;
  return [omega * omega, 2 * dampingFraction * omega];
}

export interface GlisseTokens {
  scheme: ColorScheme;
  foreground: string;
  muted: string;
  tertiary: string;
  glass: string;
  sidebarGlass: string;
  glassActive: string;
  glassClear: string;
  glassClearActive: string;
  edge: string;
  drop: string;
  selection: string;
  tabSelection: string;
  tabWell: string;
  lens: string;
  lensDrop: string;
  segmentTrack: string;
  segmentThumb: string;
  segmentLabel: string;
  segmentLens: string;
  surface: string;
  surfaceEdge: string;
  insetCard: string;
  insetCardBorder: string;
  shadow: string;
  highlight: string;
  hover: string;
  separator: string;
  destructive: string;
  track: string;
  rail: string;
  within: string;
  withinActive: string;
  dialogAction: string;
  dialogActionActive: string;
  on: string;
  fill: string;
  amber: string;
  violet: string;
  cyan: string;
  ring: string;
  lensShine: number;
  rimShine: number;
  fieldGlass: string;
  fieldGlassActive: string;
  fieldSaturate: number;
  fieldGain: number;
  fieldShine: number;
  fieldOutline: string;
  fieldShade: string;
  fieldInner: string;
  placeholder: string;
  inputClear: string;
  scrim: string;
}

export const LIGHT_TOKENS: GlisseTokens = {
  scheme: "light",
  foreground: "rgba(15, 17, 22, 0.90)",
  muted: "rgba(42, 46, 58, 0.62)",
  tertiary: "rgba(42, 46, 58, 0.44)",
  glass: "rgba(255, 255, 255, 0.60)",
  sidebarGlass: "rgba(227, 226, 225, 0.60)",
  glassActive: "rgba(236, 236, 240, 0.85)",
  glassClear: "rgba(255, 255, 255, 0.14)",
  glassClearActive: "rgba(255, 255, 255, 0.28)",
  edge: "rgba(0, 0, 0, 0.08)",
  drop: "rgba(15, 20, 32, 0.08)",
  selection: "rgba(15, 20, 32, 0.09)",
  tabSelection: "rgba(255, 255, 255, 0.42)",
  tabWell: "rgba(0, 0, 0, 0.05)",
  lens: "rgba(255, 255, 255, 0.18)",
  lensDrop: "rgba(15, 20, 32, 0.12)",
  segmentTrack: "rgba(15, 20, 32, 0.09)",
  segmentThumb: "rgba(255, 255, 255, 0.72)",
  segmentLabel: "#0F0F0F",
  segmentLens: "rgba(255, 255, 255, 0.18)",
  surface: "rgba(248, 249, 252, 0.88)",
  surfaceEdge: "rgba(15, 20, 32, 0.09)",
  insetCard: "rgba(255, 255, 255, 0.46)",
  insetCardBorder: "rgba(15, 20, 32, 0.08)",
  shadow: "rgba(20, 24, 36, 0.14)",
  highlight: "rgba(15, 20, 32, 0.07)",
  hover: "rgba(15, 20, 32, 0.05)",
  separator: "rgba(15, 20, 32, 0.09)",
  destructive: ACCENT_TOKENS.coral,
  track: "rgba(42, 46, 58, 0.24)",
  rail: "rgba(15, 20, 32, 0.10)",
  within: "rgba(255, 255, 255, 0.18)",
  withinActive: "rgba(255, 255, 255, 0.30)",
  dialogAction: "rgba(15, 20, 32, 0.08)",
  dialogActionActive: "rgba(15, 20, 32, 0.14)",
  on: ACCENT_TOKENS.emerald,
  fill: ACCENT_TOKENS.blue,
  amber: ACCENT_TOKENS.amber,
  violet: ACCENT_TOKENS.violet,
  cyan: ACCENT_TOKENS.cyan,
  ring: "rgba(92, 148, 250, 0.55)",
  lensShine: 1.0,
  rimShine: 0.34,
  fieldGlass: "rgba(252, 252, 252, 0.50)",
  fieldGlassActive: "rgba(236, 236, 240, 0.80)",
  fieldSaturate: 1.95,
  fieldGain: 1.0,
  fieldShine: 0.50,
  fieldOutline: "rgba(0, 0, 0, 0.06)",
  fieldShade: "rgba(0, 0, 0, 0.05)",
  fieldInner: "rgba(255, 255, 255, 0.04)",
  placeholder: "rgba(42, 46, 58, 0.48)",
  inputClear: "rgba(42, 46, 58, 0.52)",
  scrim: "rgba(0, 0, 0, 0.26)",
};

export const DARK_TOKENS: GlisseTokens = {
  scheme: "dark",
  foreground: DARK_INK_TOKENS.primary,
  muted: DARK_INK_TOKENS.secondary,
  tertiary: DARK_INK_TOKENS.tertiary,
  glass: "rgba(40, 40, 40, 0.62)",
  sidebarGlass: "rgba(19, 19, 19, 0.62)",
  glassActive: "rgba(70, 70, 70, 0.62)",
  glassClear: "rgba(255, 255, 255, 0.12)",
  glassClearActive: "rgba(255, 255, 255, 0.24)",
  edge: "rgba(255, 255, 255, 0.09)",
  drop: "rgba(0, 0, 0, 0.24)",
  selection: "rgba(255, 255, 255, 0.12)",
  tabSelection: "rgba(255, 255, 255, 0.10)",
  tabWell: "rgba(0, 0, 0, 0.24)",
  lens: "rgba(255, 255, 255, 0.08)",
  lensDrop: "rgba(0, 0, 0, 0.28)",
  segmentTrack: DARK_SURFACE_TOKENS.segmentTrack,
  segmentThumb: "rgba(255, 255, 255, 0.12)",
  segmentLabel: DARK_INK_TOKENS.primary,
  segmentLens: "rgba(255, 255, 255, 0.10)",
  surface: DARK_SURFACE_TOKENS.islandDarkCardFill,
  surfaceEdge: DARK_BORDER_TOKENS.cardSubtle,
  insetCard: DARK_SURFACE_TOKENS.insetCard,
  insetCardBorder: DARK_BORDER_TOKENS.cardSubtle,
  shadow: "rgba(0, 0, 0, 0.42)",
  highlight: "rgba(255, 255, 255, 0.10)",
  hover: "rgba(255, 255, 255, 0.08)",
  separator: DARK_BORDER_TOKENS.hairlineDivider,
  destructive: ACCENT_TOKENS.coral,
  track: DARK_SURFACE_TOKENS.segmentTrack,
  rail: "rgba(255, 255, 255, 0.12)",
  within: "rgba(255, 255, 255, 0.08)",
  withinActive: "rgba(255, 255, 255, 0.16)",
  dialogAction: "rgba(255, 255, 255, 0.12)",
  dialogActionActive: "rgba(255, 255, 255, 0.22)",
  on: ACCENT_TOKENS.emerald,
  fill: ACCENT_TOKENS.blue,
  amber: ACCENT_TOKENS.amber,
  violet: ACCENT_TOKENS.violet,
  cyan: ACCENT_TOKENS.cyan,
  ring: DARK_BORDER_TOKENS.focusRing,
  lensShine: 1.0,
  rimShine: 0.22,
  fieldGlass: "rgba(110, 110, 110, 0.35)",
  fieldGlassActive: "rgba(150, 150, 150, 0.40)",
  fieldSaturate: 1.7,
  fieldGain: 1.1,
  fieldShine: 0.27,
  fieldOutline: "rgba(0, 0, 0, 0.20)",
  fieldShade: "rgba(0, 0, 0, 0.18)",
  fieldInner: "rgba(255, 255, 255, 0.02)",
  placeholder: DARK_INK_TOKENS.tertiary,
  inputClear: DARK_INK_TOKENS.secondary,
  scrim: "rgba(0, 0, 0, 0.44)",
};

export interface GlisseThemeConfig {
  theme: Accessor<GlisseThemeMode>;
  glassColorScheme: Accessor<ColorScheme | undefined>;
  liquidGlassEnabled: Accessor<boolean>;
  glassActive: Accessor<boolean>;
  materialTier: Accessor<GlassMaterialTier | undefined>;
  reduceTransparency: Accessor<boolean | undefined>;
  reduceMotion: Accessor<boolean | undefined>;
  highContrast: Accessor<boolean | undefined>;
  cornerShape: Accessor<GlisseCornerShape>;
  refraction: Accessor<boolean>;
}

export const GlisseConfigContext = context<GlisseThemeConfig>({
  theme: () => "system",
  glassColorScheme: () => undefined,
  liquidGlassEnabled: () => true,
  glassActive: () => true,
  materialTier: () => undefined,
  reduceTransparency: () => undefined,
  reduceMotion: () => undefined,
  highContrast: () => undefined,
  cornerShape: () => "squircle",
  refraction: () => true,
});

export const ControlSizeContext = context<Accessor<ControlSize | undefined>>(() => undefined);
export const WithinGlassContext = context<Accessor<boolean>>(() => false);
export const DialogDepthContext = context<Accessor<number>>(() => 0);
export const GlassGroupContext = context<Accessor<{ spacing: number } | null>>(() => null);

export interface GlisseProviderProps {
  theme?: GlisseThemeMode;
  glassColorScheme?: ColorScheme;
  liquidGlassEnabled?: boolean;
  glassActive?: boolean;
  materialTier?: GlassMaterialTier;
  reduceTransparency?: boolean;
  reduceMotion?: boolean;
  highContrast?: boolean;
  cornerShape?: GlisseCornerShape;
  refraction?: boolean;
  children?: Child;
}

/** Provides Glisse theme mode, Liquid Glass environment flags, corner shape, and accessibility tiers. */
export function GlisseProvider(props: GlisseProviderProps): Child {
  const value: GlisseThemeConfig = {
    theme: () => props.theme ?? "system",
    glassColorScheme: () => props.glassColorScheme,
    liquidGlassEnabled: () => props.liquidGlassEnabled ?? true,
    glassActive: () => props.glassActive ?? true,
    materialTier: () => props.materialTier,
    reduceTransparency: () => props.reduceTransparency,
    reduceMotion: () => props.reduceMotion,
    highContrast: () => props.highContrast,
    cornerShape: () => props.cornerShape ?? "squircle",
    refraction: () => props.refraction ?? true,
  };
  return <GlisseConfigContext.Provider value={value}>{props.children}</GlisseConfigContext.Provider>;
}

function readOsSettings(): {
  colorScheme: ColorScheme;
  reduceMotion: boolean;
  reduceTransparency: boolean;
  highContrast: boolean;
} {
  try {
    const p = platformSettings();
    const cs = colorScheme() === "dark" || p.colorScheme === "dark" ? "dark" : "light";
    return {
      colorScheme: cs,
      reduceMotion: Boolean(p.reduceMotion),
      reduceTransparency: Boolean(p.reduceTransparency),
      highContrast: Boolean(p.highContrast),
    };
  } catch {
    return {
      colorScheme: "light",
      reduceMotion: false,
      reduceTransparency: false,
      highContrast: false,
    };
  }
}

/** Returns active Glisse color tokens, theme scheme, 4-state tier, and accessibility flags. */
export function useGlisseTheme(): {
  scheme: Accessor<ColorScheme>;
  glassColorScheme: Accessor<ColorScheme>;
  tokens: Accessor<GlisseTokens>;
  cornerShape: Accessor<GlisseCornerShape>;
  refraction: Accessor<boolean>;
  liquidGlassEnabled: Accessor<boolean>;
  glassActive: Accessor<boolean>;
  reduceTransparency: Accessor<boolean>;
  reduceMotion: Accessor<boolean>;
  highContrast: Accessor<boolean>;
  resolvedTier: Accessor<GlassMaterialTier>;
} {
  const cfg = GlisseConfigContext();
  const scheme = (): ColorScheme => {
    const mode = cfg.theme();
    if (mode === "light" || mode === "dark") return mode;
    return readOsSettings().colorScheme;
  };
  const glassColorScheme = (): ColorScheme => cfg.glassColorScheme() ?? scheme();
  const tokens = (): GlisseTokens => (scheme() === "dark" ? DARK_TOKENS : LIGHT_TOKENS);
  const reduceTransparency = (): boolean =>
    cfg.reduceTransparency() ?? readOsSettings().reduceTransparency;
  const reduceMotion = (): boolean => cfg.reduceMotion() ?? readOsSettings().reduceMotion;
  const highContrast = (): boolean => cfg.highContrast() ?? readOsSettings().highContrast;
  const liquidGlassEnabled = (): boolean => cfg.liquidGlassEnabled();
  const glassActive = (): boolean => cfg.glassActive();

  const resolvedTier = (): GlassMaterialTier => {
    if (reduceTransparency() || !liquidGlassEnabled()) return "solid";
    const explicit = cfg.materialTier();
    if (explicit) return explicit;
    return "liquid";
  };

  return {
    scheme,
    glassColorScheme,
    tokens,
    cornerShape: () => cfg.cornerShape(),
    refraction: () => cfg.refraction(),
    liquidGlassEnabled,
    glassActive,
    reduceTransparency,
    reduceMotion,
    highContrast,
    resolvedTier,
  };
}

/** Resolves a control size from explicit prop, inherited Modal size, or component fallback. */
export function resolveControlSize(
  explicit: ControlSize | undefined,
  fallback: ControlSize = "lg",
): ControlSize {
  if (explicit) return explicit;
  const inherited = ControlSizeContext()();
  return inherited ?? fallback;
}

export interface GlassTextProps extends Omit<TextProps, "children"> {
  children?: string | number;
  shadow?: boolean;
  style?: StyleProp<TextStyle>;
}

/**
 * Floating text on clear glass with `0.5pt` readability shadow (`rgba(0,0,0,0.32)` /
 * `rgba(255,255,255,0.45)`), automatically suppressed when `resolvedTier === "solid"`.
 */
export function GlassText(props: GlassTextProps) {
  const [own, rest] = split(props, ["children", "shadow", "style"]);
  const { glassColorScheme, resolvedTier } = useGlisseTheme();
  const textVal = () => (own.children == null ? "" : String(own.children));
  const showShadow = () => own.shadow !== false && resolvedTier() !== "solid";
  const shadowColor = () =>
    glassColorScheme() === "dark" ? GLASS_SPEC.textShadow.dark : GLASS_SPEC.textShadow.light;

  return (
    <View style={{ position: "relative" }}>
      <If when={showShadow()}>
        <Text
          pointerEvents="none"
          accessibilityElementsHidden
          style={[
            own.style,
            {
              position: "absolute",
              left: 0,
              right: 0,
              top: GLASS_SPEC.textShadow.y,
              color: shadowColor(),
            },
          ]}
        >
          {textVal()}
        </Text>
      </If>
      <Text {...rest} style={own.style}>
        {textVal()}
      </Text>
    </View>
  );
}

const NAMED_COLORS: Record<string, readonly [number, number, number, number]> = {
  transparent: [0, 0, 0, 0],
  black: [0, 0, 0, 1],
  white: [1, 1, 1, 1],
  red: [1, 0, 0, 1],
  green: [0, 0.502, 0, 1],
  blue: [0, 0, 1, 1],
  orange: [1, 0.647, 0, 1],
  yellow: [1, 1, 0, 1],
  purple: [0.502, 0, 0.502, 1],
  pink: [1, 0.753, 0.796, 1],
  cyan: [0, 1, 1, 1],
  gray: [0.502, 0.502, 0.502, 1],
  grey: [0.502, 0.502, 0.502, 1],
};

function srgbToLinear(c: number): number {
  const clamped = Math.max(0, Math.min(1, c));
  return clamped <= 0.04045 ? clamped / 12.92 : Math.pow((clamped + 0.055) / 1.055, 2.4);
}

/** Parses CSS color strings (#hex, rgb(), rgba(), named) into clamped [r, g, b, a] sRGB floats. */
export function parseColorToSrgbRgba(color: string | undefined): [number, number, number, number] {
  if (!color) return [0, 0, 0, 0];
  const s = color.trim().toLowerCase();
  const named = NAMED_COLORS[s];
  if (named) {
    return [named[0], named[1], named[2], named[3]];
  }
  if (s.startsWith("#")) {
    const hex = s.slice(1);
    if (hex.length === 3 || hex.length === 4) {
      const r = parseInt(hex[0] + hex[0], 16) / 255;
      const g = parseInt(hex[1] + hex[1], 16) / 255;
      const b = parseInt(hex[2] + hex[2], 16) / 255;
      const a = hex.length === 4 ? parseInt(hex[3] + hex[3], 16) / 255 : 1;
      return [r, g, b, a];
    }
    if (hex.length === 6 || hex.length === 8) {
      const r = parseInt(hex.slice(0, 2), 16) / 255;
      const g = parseInt(hex.slice(2, 4), 16) / 255;
      const b = parseInt(hex.slice(4, 6), 16) / 255;
      const a = hex.length === 8 ? parseInt(hex.slice(6, 8), 16) / 255 : 1;
      return [r, g, b, a];
    }
  }
  const rgbMatch = /^rgba?\(\s*([^)]+)\s*\)$/.exec(s);
  if (rgbMatch) {
    const body = rgbMatch[1].replace(/\//g, " ");
    const parts = body.split(/[\s,]+/).filter(Boolean);
    if (parts.length >= 3) {
      const chan = (token: string): number =>
        token.endsWith("%") ? parseFloat(token) / 100 : parseFloat(token) / 255;
      const alpha = (token: string | undefined): number => {
        if (!token) return 1;
        return token.endsWith("%") ? parseFloat(token) / 100 : parseFloat(token);
      };
      const r = chan(parts[0]);
      const g = chan(parts[1]);
      const b = chan(parts[2]);
      const a = alpha(parts[3]);
      if (Number.isFinite(r) && Number.isFinite(g) && Number.isFinite(b) && Number.isFinite(a)) {
        const clamp = (v: number) => Math.max(0, Math.min(1, v));
        return [clamp(r), clamp(g), clamp(b), clamp(a)];
      }
    }
  }
  return [0, 0, 0, 0];
}

/** Parses CSS color strings (#hex, rgb(), rgba(), named) into [r, g, b, a] linear floats. */
export function parseColorToLinearRgba(color: string | undefined): [number, number, number, number] {
  const [r, g, b, a] = parseColorToSrgbRgba(color);
  return [srgbToLinear(r), srgbToLinear(g), srgbToLinear(b), a];
}

/** Mixes a CSS color string with a custom alpha in [0, 1]. */
export function withAlpha(color: string, alpha: number): string {
  const [lr, lg, lb] = parseColorToLinearRgba(color);
  const toByte = (lin: number) => {
    const s = lin <= 0.0031308 ? lin * 12.92 : 1.055 * Math.pow(lin, 1 / 2.4) - 0.055;
    return Math.round(Math.max(0, Math.min(1, s)) * 255);
  };
  const a = Math.max(0, Math.min(1, alpha));
  return `rgba(${toByte(lr)}, ${toByte(lg)}, ${toByte(lb)}, ${a.toFixed(3)})`;
}

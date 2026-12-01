import type { BoxShadowStyle } from "@impasto/solid-renderer/style";
import { strokeAsset } from "@impasto/solid-renderer/vector";

/**
 * Kinetix Studio palette — dark optical-bench & compositing workstation.
 * Neutral graphite surfaces carry zero hue tint; semantic color lives in wires,
 * active states, and rendered specimens.
 */
export const STUDIO = {
  bgStage: "#0F1115",
  bgChrome: "#16191F",
  bgCard: "#1C2028",
  bgCardHover: "#20252F",
  bgWell: "#232833",
  bgInput: "#13161B",
  hairline: "#FFFFFF14",
  hairlineStrong: "#FFFFFF29",
  textPrimary: "#EEF1F6",
  textSecondary: "#9BA3B2",
  textMuted: "#646D7D",
  accent: "#2DD4BF",
  accentDim: "#2DD4BF29",
  wireCyan: "#38BDF8",
  wireAmber: "#F59E0B",
  wireRose: "#FB7185",
  wireTeal: "#2DD4BF",
  wireViolet: "#A78BFA",
  gridMinor: "rgba(255, 255, 255, 0.035)",
  gridMajor: "rgba(255, 255, 255, 0.075)",
} as const;

export const RADII = {
  panel: 16,
  card: 14,
  well: 10,
  control: 6,
} as const;

export const CARD_SHADOW: readonly BoxShadowStyle[] = [
  { offset: [0, 8], blurSigma: 12, spread: -2, color: [0, 0, 0, 115] },
  { offset: [0, 2], blurSigma: 3, spread: 0, color: [0, 0, 0, 80] },
];

export const CARD_SHADOW_ELEVATED: readonly BoxShadowStyle[] = [
  { offset: [0, 14], blurSigma: 18, spread: -2, color: [0, 0, 0, 155] },
  { offset: [0, 3], blurSigma: 5, spread: 0, color: [45, 212, 191, 42] },
];

export const HUD_SHADOW: readonly BoxShadowStyle[] = [
  { offset: [0, 10], blurSigma: 16, spread: -2, color: [0, 0, 0, 140] },
];

export const iconGraph = strokeAsset(
  16,
  16,
  ["M3 3h4v4H3z M9 9h4v4H9z M7 5h2c2 0 2 6 0 6H7"],
  [[STUDIO.textSecondary], 1, 1.5, 1, 1, 2],
);

export const iconCurve = strokeAsset(
  16,
  16,
  ["M2.5 12.5C5 3.5 11 12.5 13.5 3.5", "M2.5 12.5h2M11.5 3.5h2"],
  [[STUDIO.textSecondary], 1, 1.5, 1, 1, 2],
);

export const iconType = strokeAsset(
  16,
  16,
  ["M3.5 4h9 M8 4v9 M6 13h4"],
  [[STUDIO.textSecondary], 1, 1.5, 1, 1, 2],
);

export const iconImage = strokeAsset(
  16,
  16,
  ["M2.5 3.5h11v9h-11z", "M3.5 11l3-3 2.5 2 2-2.5 2.5 3.5"],
  [[STUDIO.textSecondary], 1, 1.5, 1, 1, 2],
);

export const iconPlay = strokeAsset(
  16,
  16,
  ["M5 3.5l7.5 4.5-7.5 4.5z"],
  [[STUDIO.textSecondary], 1, 1.5, 1, 1, 2],
);

export const iconPause = strokeAsset(
  16,
  16,
  ["M5.5 3.5v9 M10.5 3.5v9"],
  [[STUDIO.textSecondary], 1, 1.5, 1, 1, 2],
);

export const iconLayers = strokeAsset(
  16,
  16,
  ["M8 2.5l5.5 3-5.5 3-5.5-3z", "M2.5 8.5l5.5 3 5.5-3", "M2.5 11.5l5.5 3 5.5-3"],
  [[STUDIO.textSecondary], 1, 1.5, 1, 1, 2],
);

export const iconSliders = strokeAsset(
  16,
  16,
  ["M3 4.5h10 M3 8h10 M3 11.5h10", "M6 3v3 M10 6.5v3 M7 10v3"],
  [[STUDIO.textSecondary], 1, 1.5, 1, 1, 2],
);

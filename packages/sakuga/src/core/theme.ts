import { computed, signal } from "impasto";
import { setSpringStiffnessScale } from "./math.ts";

export type SakugaShadowValue = `${number}px ${number}px 0 ${string}`;

export type SakugaThemeName = "classic-paper" | "manga-ink";

export interface SakugaPalette {
  fill: string;
  shade: string;
  shadeDeep: string;
  line: string;
  accent: string;
  ink: string;
  sfx: readonly [fill: string, edge: string];
}

export interface SakugaTokens {
  paper: string;
  card: string;
  ink: string;
  dim: string;
  soft: string;
  pri: string;
  priInk: string;
  acc: string;
  track: string;
  onPri: string;
  radius: number;
  borderWidth: number;
  shadow: SakugaShadowValue;
  hoverBg: string;
}

export interface SakugaTuneState {
  fxScale: number;
  stiffness: number;
  onTwos: boolean;
  sfxSize: number;
  accent: string;
  theme: SakugaThemeName;
  haptics: boolean;
  forceCalm: boolean;
}

const DEFAULT_TUNE: SakugaTuneState = {
  fxScale: 1.0,
  stiffness: 1.0,
  onTwos: true,
  sfxSize: 1.0,
  accent: "#ff5fa8",
  theme: "classic-paper",
  haptics: true,
  forceCalm: false,
};

const tuneSignal = signal<SakugaTuneState>({ ...DEFAULT_TUNE });
const paletteListeners = new Set<() => void>();

/** Live mutable FX palette read inside Canvas 2D draw callbacks (zero signal overhead per draw). */
export const P: SakugaPalette = {
  fill: "#ffffff",
  shade: "#b8b3ff",
  shadeDeep: "#8f8df7",
  line: "#5a4fd8",
  accent: "#ff5fa8",
  ink: "#1d1a4a",
  sfx: ["#1d1a4a", "#ffffff"],
};

/** Live mutable tune snapshot read inside Canvas 2D FX closures. */
export const tune: SakugaTuneState = { ...DEFAULT_TUNE };

export function onPaletteInvalidated(listener: () => void): () => void {
  paletteListeners.add(listener);
  return () => {
    paletteListeners.delete(listener);
  };
}

function syncPalette(next: SakugaTuneState): void {
  Object.assign(tune, next);
  setSpringStiffnessScale(next.stiffness);
  const accent = next.accent || "#ff5fa8";
  if (next.theme === "manga-ink") {
    P.fill = "#ffffff";
    P.shade = "#cfd2dc";
    P.shadeDeep = "#9da2b3";
    P.line = "#181822";
    P.ink = "#111118";
    P.accent = accent;
    P.sfx = ["#111118", "#ffffff"];
  } else {
    P.fill = "#ffffff";
    P.shade = "#b8b3ff";
    P.shadeDeep = "#8f8df7";
    P.line = "#5a4fd8";
    P.accent = accent;
    P.sfx = ["#1d1a4a", "#ffffff"];
  }
  for (const fn of paletteListeners) fn();
}

export function sakugaTune(): SakugaTuneState {
  return tuneSignal();
}

export function setSakugaTune(patch: Partial<SakugaTuneState>): void {
  const prev = tuneSignal();
  const next: SakugaTuneState = { ...prev, ...patch };
  const paletteChanged =
    prev.theme !== next.theme || prev.accent !== next.accent;
  syncPalette(next);
  tuneSignal.set(next);
  if (!paletteChanged) {
    // Already synced non-palette fields in syncPalette
  }
}

export function resetSakugaTune(): void {
  syncPalette(DEFAULT_TUNE);
  tuneSignal.set({ ...DEFAULT_TUNE });
}

export const sakugaTokens = computed<SakugaTokens>(() => {
  const t = tuneSignal();
  const acc = t.accent || "#ff5fa8";
  if (t.theme === "manga-ink") {
    return {
      paper: "#f5f5f7",
      card: "#ffffff",
      ink: "#111118",
      dim: "#666875",
      soft: "#cfd2dc",
      pri: "#a5a8b8",
      priInk: "#111118",
      acc,
      track: "#cfd2dc",
      onPri: "#ffffff",
      radius: 15,
      borderWidth: 3.2,
      shadow: "6px 7px 0 #cfd2dc",
      hoverBg: "#eff0f5",
    };
  }
  return {
    paper: "#faf9ff",
    card: "#ffffff",
    ink: "#1d1a4a",
    dim: "#7e79a8",
    soft: "#b8b3ff",
    pri: "#8f8df7",
    priInk: "#1d1a4a",
    acc,
    track: "#c9cbe0",
    onPri: "#ffffff",
    radius: 15,
    borderWidth: 3.2,
    shadow: "6px 7px 0 #b8b3ff",
    hoverBg: "#efeeff",
  };
});

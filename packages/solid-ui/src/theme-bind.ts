import { directionFor, scene, type StyleEnvironment } from "@impasto/solid-renderer";
import { installThemeEnvironment, installThemePort, type Theme, type TypeStyle } from "./theme.ts";

type ThemeTokens = { colors?: Record<string, string>; lengths?: Record<string, number> };
const extensions = new Set<(theme: Theme) => ThemeTokens>();
const listeners = new Set<() => void>();
let systemTheme: Theme | undefined;
const rootEnvironments = new Map<symbol, StyleEnvironment>();

function refreshEnvironment(): void {
  const root = [...rootEnvironments.values()].at(-1);
  if (root) scene.setStyleEnvironment(root);
  else if (systemTheme) scene.setStyleEnvironment(toStyleEnvironment(systemTheme));
}

export function registerRootEnvironment(environment: StyleEnvironment): () => void {
  const id = Symbol();
  rootEnvironments.set(id, environment);
  refreshEnvironment();
  return () => {
    rootEnvironments.delete(id);
    refreshEnvironment();
  };
}

function notifyExtensions(): void {
  for (const listener of [...listeners]) listener();
}

export function subscribeThemeExtensions(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** Supply additional native style tokens for every resolved theme. */
export function extendThemeTokens(resolve: (theme: Theme) => ThemeTokens): () => void {
  extensions.add(resolve);
  try {
    refreshEnvironment();
    notifyExtensions();
  } catch (error) {
    extensions.delete(resolve);
    throw error;
  }
  return () => {
    if (!extensions.delete(resolve)) return;
    try {
      refreshEnvironment();
      notifyExtensions();
    } catch (error) {
      extensions.add(resolve);
      throw error;
    }
  };
}

installThemePort({
  settings: () => scene.settings(),
  onSettings: (fn) => scene.onSettings(fn),
  offSettings: (id) => scene.offSettings(id),
});
installThemeEnvironment(writeEnvironment);

export function toStyleEnvironment(theme: Theme): StyleEnvironment {
  const scale = theme.typography.body.size / 16;
  const colors: Record<string, string> = { ...theme.color };
  const lengths = Object.fromEntries([
    ...Object.entries(theme.space).map(([name, value]) => [`space.${name}`, value] as const),
    ...Object.entries(theme.shape).map(([name, value]) => [`shape.${name}`, value] as const),
    ...Object.entries(theme.typography).map(([name, value]) => [`typography.${name}.size`, value.size] as const),
  ]);
  for (const resolve of extensions) {
    const extra = resolve(theme);
    Object.assign(colors, extra.colors);
    Object.assign(lengths, extra.lengths);
  }
  return {
    direction: directionFor(theme.locale),
    dark: theme.brightness === "dark",
    spacing: theme.space.s,
    rootRem: theme.typography.body.size,
    colors,
    lengths,
    radii: [
      theme.shape.none, theme.shape.xs, theme.shape.m, theme.space.m,
      theme.shape.l, theme.space.l, theme.shape.full,
    ],
    fontSizes: [
      12 * scale, 14 * scale, 16 * scale, 18 * scale,
      20 * scale, 24 * scale, 30 * scale, 36 * scale,
    ],
    roles: {
      display: nativeRole(theme.typography.display),
      headline: nativeRole(theme.typography.headline),
      title: nativeRole(theme.typography.title),
      body: nativeRole(theme.typography.body),
      label: nativeRole(theme.typography.label),
      caption: nativeRole(theme.typography.caption),
    },
  };
}

export function writeEnvironment(theme: Theme): void {
  systemTheme = theme;
  if (rootEnvironments.size === 0) refreshEnvironment();
}

function nativeRole(role: TypeStyle) {
  return { size: role.size, weight: role.weight, lineHeight: role.lineHeight / role.size };
}

import {
  children, createContext, createMemo, createSignal, createTrackedEffect, createRenderEffect,
  onCleanup, useContext,
} from "solid-js";
import { PortalEnvironmentContext, scene, type NodeHandle, type UIChildren } from "@impasto/solid-renderer";
import { resolveTheme, type Density, type Theme } from "./theme.ts";
import { registerRootEnvironment, subscribeThemeExtensions, toStyleEnvironment } from "./theme-bind.ts";
import { ThemeContext, useSystemTheme, type ThemeOverrides } from "./use-theme.ts";

export type ThemeProviderProps = {
  brightness?: "system" | "light" | "dark";
  density?: Density;
  tokens?: ThemeOverrides;
  /** Bridges this top-level provider to the session-wide style environment. */
  root?: boolean;
  children?: UIChildren;
};

const ThemeClaimContext = createContext<(handles: readonly NodeHandle[]) => () => void>();

function collectHandles(value: unknown, out: NodeHandle[]): void {
  if (typeof value === "number" && value > 0) out.push(value);
  else if (Array.isArray(value)) {
    for (const item of value) collectHandles(item, out);
  }
}

function mergeTokens(parent?: ThemeOverrides, own?: ThemeOverrides): ThemeOverrides | undefined {
  if (!parent || !own) return own ?? parent;
  const before = parent.typography;
  const after = own.typography;
  return {
    color: { ...parent.color, ...own.color },
    space: { ...parent.space, ...own.space },
    shape: { ...parent.shape, ...own.shape },
    typography: {
      display: { ...before?.display, ...after?.display },
      headline: { ...before?.headline, ...after?.headline },
      title: { ...before?.title, ...after?.title },
      body: { ...before?.body, ...after?.body },
      label: { ...before?.label, ...after?.label },
      caption: { ...before?.caption, ...after?.caption },
    },
  };
}

export function ThemeProvider(props: ThemeProviderProps): NodeHandle {
  const parent = useContext(ThemeContext);
  const parentClaim = useContext(ThemeClaimContext);
  const system = useSystemTheme();
  const [extVersion, setExtVersion] = createSignal(0);
  onCleanup(subscribeThemeExtensions(() => setExtVersion((v) => v + 1)));
  const brightness = () => props.brightness ?? parent?.brightness() ?? "system";
  const tokens = createMemo(() => mergeTokens(parent?.tokens(), props.tokens));
  const theme = createMemo<Theme>(() => {
    const platform = system();
    const preferred = brightness();
    const base = resolveTheme(
      { ...platform, brightness: preferred === "system" ? platform.brightness : preferred },
      props.density ?? parent?.theme().density ?? platform.density,
    );
    const override = tokens();
    if (!override) return base;
    const type = override.typography;
    const typography = {
      display: { ...base.typography.display, ...type?.display },
      headline: { ...base.typography.headline, ...type?.headline },
      title: { ...base.typography.title, ...type?.title },
      body: { ...base.typography.body, ...type?.body },
      label: { ...base.typography.label, ...type?.label },
      caption: { ...base.typography.caption, ...type?.caption },
    };
    return {
      ...base,
      color: { ...base.color, ...override.color },
      space: { ...base.space, ...override.space },
      shape: { ...base.shape, ...override.shape },
      typography,
    };
  });
  const nativeEnv = createMemo(() => {
    extVersion();
    return toStyleEnvironment(theme());
  });
  const root = () => !parent && props.root === true;
  createRenderEffect(
    () => root() ? nativeEnv() : null,
    env => env ? registerRootEnvironment(env) : undefined,
  );
  const [claims, setClaims] = createSignal(new Map<symbol, ReadonlySet<NodeHandle>>());
  function claim(handles: readonly NodeHandle[]): () => void {
    const id = Symbol();
    setClaims(current => new Map(current).set(id, new Set(handles)));
    return () => setClaims(current => {
      const next = new Map(current);
      next.delete(id);
      return next;
    });
  }
  const resolved = children(() => (
    <ThemeContext value={{ theme, tokens, brightness }}>
      <ThemeClaimContext value={claim}>
        <PortalEnvironmentContext value={nativeEnv}>
          {props.children}
        </PortalEnvironmentContext>
      </ThemeClaimContext>
    </ThemeContext>
  ));
  const handles = createMemo(() => {
    const nodes: NodeHandle[] = [];
    collectHandles(resolved(), nodes);
    return nodes;
  });
  createRenderEffect(handles, nodes => parentClaim?.(nodes));
  let applied: NodeHandle[] = [];
  function clear(handle: NodeHandle): void {
    if (scene.hasNode(handle)) scene.setNodeStyleEnvironment!(handle, null);
  }
  createTrackedEffect(() => {
    const childClaimed = new Set([...claims().values()].flatMap(set => [...set]));
    const owned = root() ? [] : handles().filter(handle => !childClaimed.has(handle));
    const env = nativeEnv();
    for (const handle of applied) {
      if (!owned.includes(handle) && !childClaimed.has(handle)) clear(handle);
    }
    for (const handle of owned) {
      scene.setNodeStyleEnvironment!(handle, env);
    }
    applied = owned;
  });
  onCleanup(() => {
    for (const handle of applied) clear(handle);
    applied = [];
  });
  return resolved as unknown as NodeHandle;
}

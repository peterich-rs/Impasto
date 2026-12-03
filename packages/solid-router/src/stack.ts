import {
  batch,
  createContext,
  createTrackedEffect,
  createSignal,
  getOwner,
  onCleanup,
  useContext,
  type Accessor,
} from "solid-js";
import { onBack, onFrame, onMemoryPressure, SubtreeVisibleContext, type NodeHandle } from "@impasto/solid-renderer";
import { matchRouteTree, parseRouteUrl, routePath, type ParsedUrl } from "./path.ts";
export type RouteParams = Record<string, string>;
export type RouteComponent = (props: { params: RouteParams; phase: RoutePhase }) => NodeHandle;
export type LazyRouteLoader = () => Promise<{ default: RouteComponent }>;
export type RouteLocation = Readonly<{
  path: string;
  url: string;
  location: ParsedUrl;
  pattern: string;
  params: RouteParams;
  meta: Readonly<Record<string, unknown>>;
}>;
export type RouteGuard = (context: { to: RouteLocation; from: RouteLocation | null }) =>
  boolean | string | void | Promise<boolean | string | void>;
export type NavigationIntent =
  | { type: "push" | "replace" | "reset" | "popTo"; path: string }
  | { type: "pop" };
export type NavigationResult = "committed" | "blocked" | "superseded";

export type RouteDef = {
  path: string;
  fallback?: () => NodeHandle;
  keepAlive?: boolean;
  meta?: Readonly<Record<string, unknown>>;
  beforeLeave?: RouteGuard;
  beforeEnter?: RouteGuard;
  presentation?: "card" | "modal" | "transparentModal";
  transition?: (props: import("./view.tsx").TransitionProps) => NodeHandle;
  children?: readonly RouteDef[];
} & (
  | { component: RouteComponent; lazy?: never }
  | { lazy: LazyRouteLoader; component?: never }
  | { children: readonly RouteDef[]; component?: never; lazy?: never }
);
export type RoutePhase = "enter" | "live" | "exit" | "cover";
export type RouteChainSegment = Readonly<{
  def: RouteDef;
  pattern: string;
  meta: Readonly<Record<string, unknown>>;
  beforeLeave?: RouteGuard;
  beforeEnter?: RouteGuard;
  component?: RouteDef["component"];
  lazy?: LazyRouteLoader;
  fallback?: RouteDef["fallback"];
}>;
export type RouteEntry = RouteLocation & {
  key: string;
  phase: RoutePhase;
  chain: readonly RouteChainSegment[];
  beforeLeave?: RouteGuard;
  beforeEnter?: RouteGuard;
  presentation: NonNullable<RouteDef["presentation"]>;
  transition?: RouteDef["transition"];
  keepAlive: boolean;
  component?: RouteDef["component"];
  lazy?: LazyRouteLoader;
  fallback?: RouteDef["fallback"];
};
export type TabOptions = {
  branches: Readonly<Record<string, string>>;
  initial: string;
  retain?: "active-only";
  /** Maximum number of inactive stacks kept mounted. */
  maxRetained?: number;
};
export type RouterTabs = {
  active: Accessor<string>;
  select: (key: string) => boolean;
  /** Disposes all inactive branches, for example after a memory pressure notification. */
  trim: () => void;
};
export type Router = {
  stack: Accessor<RouteEntry[]>;
  depth: Accessor<number>;
  readonly linking?: boolean;
  tabs?: RouterTabs;
  retainedStack?: Accessor<RouteEntry[]>;
  push: (path: string) => Promise<NavigationResult>;
  replace: (path: string) => Promise<NavigationResult>;
  pop: () => Promise<NavigationResult>;
  navigate(intent: NavigationIntent): Promise<NavigationResult>;
  popTo: (path: string) => Promise<NavigationResult>;
  reset: (path: string) => Promise<NavigationResult>;
  complete: (entry: RouteEntry) => void;
  backPreview: Accessor<{ key: string; progress: number; fromRight: boolean } | null>;
};
type RouteRestoration = {
  key: string;
  get(key: string): string | null;
  set(key: string, value: string | null): void;
};
export const PageActiveContext = createContext<Accessor<boolean>>(() => true);
export const PageKeepContext = createContext<Accessor<boolean>>(() => false);

/**
 * keepAlive pages do not register `onFrame` while they are not the focused route.
 * Other pages keep their listener.
 */
export function usePageFrame(
  fn: (targetMs: number, intervalMs: number) => void,
): void {
  const active = useContext(PageActiveContext);
  const keepAlive = useContext(PageKeepContext);
  const branch = useContext(SubtreeVisibleContext);
  createTrackedEffect(() => {
    if (!branch() || (keepAlive() && !active())) {
      return;
    }
    const stop = onFrame(fn);
    onCleanup(stop);
  });
}
/** Whether the current route owns focus and can receive input. */
export function usePageActive(): Accessor<boolean> {
  return useContext(PageActiveContext);
}

function resolved(
  defs: readonly RouteDef[],
  path: string,
): Omit<RouteEntry, "key" | "phase"> | null {
  const matched = matchRouteTree(defs, path);
  if (!matched) return null;
  const { location, params, pattern } = matched;
  const { pathname, search, hash } = location;
  const chain: RouteChainSegment[] = matched.chain.map((segment) => {
    const def = segment.def;
    return {
      def,
      pattern: segment.pattern,
      meta: def.meta ?? {},
      beforeLeave: def.beforeLeave,
      beforeEnter: def.beforeEnter,
      component: def.component,
      lazy: def.lazy,
      fallback: def.fallback,
    };
  });
  const meta: Record<string, unknown> = {};
  for (const segment of chain) {
    Object.assign(meta, segment.meta);
  }
  const leaf = chain[chain.length - 1]!;
  let presentation: NonNullable<RouteDef["presentation"]> = "card";
  for (let i = chain.length - 1; i >= 0; i -= 1) {
    const found = chain[i]!.def.presentation;
    if (found) {
      presentation = found;
      break;
    }
  }
  return {
    path: pathname,
    url: pathname + search + hash,
    location,
    pattern,
    params,
    chain,
    keepAlive: chain.some((segment) => !!segment.def.keepAlive),
    meta,
    beforeEnter: leaf.beforeEnter,
    beforeLeave: leaf.beforeLeave,
    presentation,
    transition: leaf.def.transition,
    component: leaf.component,
    lazy: leaf.lazy,
    fallback: leaf.fallback,
  };
}

function commonAncestorLength(
  a: readonly RouteChainSegment[],
  b: readonly RouteChainSegment[],
): number {
  const limit = Math.min(a.length, b.length);
  let len = 0;
  while (len < limit && a[len]?.def === b[len]?.def) len += 1;
  return len;
}

function sharesNestedLayout(
  a: { chain: readonly RouteChainSegment[]; presentation: RouteEntry["presentation"] },
  b: { chain: readonly RouteChainSegment[]; presentation: RouteEntry["presentation"] },
): boolean {
  if (a.presentation !== "card" || b.presentation !== "card") return false;
  const lca = commonAncestorLength(a.chain, b.chain);
  return lca > 0 && !!a.chain[0]?.def.children?.length;
}

function guardChain(
  from: RouteEntry | null,
  to: Pick<RouteEntry, "chain" | "path">,
): RouteGuard[] {
  if (!from) {
    return to.chain.flatMap((seg) => (seg.beforeEnter ? [seg.beforeEnter] : []));
  }
  let lca = commonAncestorLength(from.chain, to.chain);
  if (lca === from.chain.length && lca === to.chain.length && from.path !== to.path) {
    lca = Math.max(0, lca - 1);
  }
  const guards: RouteGuard[] = [];
  for (let i = from.chain.length - 1; i >= lca; i -= 1) {
    const guard = from.chain[i]?.beforeLeave;
    if (guard) guards.push(guard);
  }
  for (let i = lca; i < to.chain.length; i += 1) {
    const guard = to.chain[i]?.beforeEnter;
    if (guard) guards.push(guard);
  }
  return guards;
}
let keySeq = 1;
function nextKey(): string {
  const key = `route-${keySeq}`;
  keySeq += 1;
  return key;
}

type RestoredRoutes = {
  current?: RouteEntry[];
  activeTab?: string;
  branches: Map<string, RouteEntry[]>;
  nested: Map<string, RouteEntry[]>;
};

function foldRestoredEntries(
  flat: RouteEntry[],
  nested: Map<string, RouteEntry[]>,
): RouteEntry[] {
  const folded: RouteEntry[] = [];
  for (const entry of flat) {
    const top = folded.at(-1);
    if (top && sharesNestedLayout(top, entry)) {
      const list = nested.get(top.key) ?? [];
      list.push(top);
      nested.set(top.key, list);
      folded[folded.length - 1] = { ...entry, key: top.key, phase: "live" };
    } else {
      folded.push(entry);
    }
  }
  return folded;
}

function restoreEntries(defs: readonly RouteDef[], paths: unknown): RouteEntry[] | undefined {
  if (!Array.isArray(paths) || !paths.length) return undefined;
  const entries: RouteEntry[] = [];
  for (const path of paths) {
    const entry = typeof path === "string" && resolved(defs, path);
    if (!entry) return undefined;
    entries.push({ ...entry, key: nextKey(), phase: "live" });
  }
  return entries;
}

function resolveFallbackTab(
  tabs: ReadonlyMap<string, string>,
  branches: ReadonlyMap<string, RouteEntry[]>,
  preferred?: string,
): string | undefined {
  const validPreferred = preferred !== undefined && tabs.has(preferred) ? preferred : undefined;
  if (validPreferred !== undefined && branches.has(validPreferred)) return validPreferred;
  for (const key of tabs.keys()) {
    if (branches.has(key)) return key;
  }
  return validPreferred ?? tabs.keys().next().value;
}

function restoreRoutes(
  defs: readonly RouteDef[],
  restoration: RouteRestoration,
  tabs: ReadonlyMap<string, string>,
  preferredTab?: string,
): RestoredRoutes | undefined {
  try {
    const saved = restoration.get(restoration.key);
    if (!saved) return undefined;
    const value: unknown = JSON.parse(saved);
    const branches = new Map<string, RouteEntry[]>();
    const nested = new Map<string, RouteEntry[]>();
    if (!value || typeof value !== "object" || !("v" in value) || value.v !== 2) return undefined;
    if (tabs.size === 0) {
      if (!("stack" in value)) return undefined;
      const flat = restoreEntries(defs, value.stack);
      return { current: flat ? foldRestoredEntries(flat, nested) : undefined, branches, nested };
    }
    if (!("stacks" in value) || !value.stacks || typeof value.stacks !== "object") return undefined;
    for (const [key, paths] of Object.entries(value.stacks)) {
      if (!tabs.has(key)) continue;
      const entries = restoreEntries(defs, paths);
      if (entries) branches.set(key, entries);
    }
    const activeTab = "activeTab" in value && typeof value.activeTab === "string"
      && tabs.has(value.activeTab) ? value.activeTab : resolveFallbackTab(tabs, branches, preferredTab);
    const rawActive = activeTab !== undefined ? branches.get(activeTab) : undefined;
    if (activeTab !== undefined) branches.delete(activeTab);
    return {
      current: rawActive ? foldRestoredEntries(rawActive, nested) : undefined,
      activeTab,
      branches,
      nested,
    };
  } catch {
    return undefined;
  }
}
function redirectedIntent(current: NavigationIntent, path: string): NavigationIntent {
  switch (current.type) {
    case "push":
    case "reset":
    case "replace":
      return { type: current.type, path };
    case "pop":
    case "popTo":
      return { type: "replace", path };
  }
}

export function createRouter(
  defs: readonly RouteDef[],
  options: {
    initial?: string;
    tabs?: TabOptions;
    onBack?: () => boolean;
    restoration?: RouteRestoration;
    /** Disable the automatic link handler when the application restores or maps its own routes. */
    linking?: boolean;
    /** Map platform links to an application route. Returning null ignores the link. */
    resolveLink?: (url: string) => string | null;
  } = {},
): Router {
  const tabOptions = options.tabs;
  const tabRoots = new Map(Object.entries(tabOptions?.branches ?? {}).map(
    ([key, path]) => [key, routePath(path)],
  ));
  const restored = options.restoration && restoreRoutes(defs, options.restoration, tabRoots, tabOptions?.initial);
  const fallbackTab = resolveFallbackTab(tabRoots, restored?.branches ?? new Map(), tabOptions?.initial);
  const restoredRoot = restored?.activeTab === undefined ? undefined : tabRoots.get(restored.activeTab);
  const initialPath = restoredRoot ?? options.initial ?? tabRoots.get(fallbackTab ?? "") ?? "/";
  const first = resolved(defs, initialPath);
  const [entries, setEntries] = createSignal<RouteEntry[]>(
    restored?.current ?? (first
      ? [
          {
            ...first,
            key: nextKey(),
            phase: "live",
          },
        ]
      : []),
  );
  const matchedTab = [...tabRoots].find(([, path]) => path === first?.path)?.[0];
  const [activeTab, setActiveTab] = createSignal(
    restored?.activeTab ?? matchedTab ?? fallbackTab ?? "",
  );
  const retained = new Map<string, RouteEntry[]>();
  const historyByTab = restored?.branches ?? new Map<string, RouteEntry[]>();
  const nestedHistory = restored?.nested ?? new Map<string, RouteEntry[]>();
  const activeRoutes = () => entries().filter((entry) => entry.phase !== "exit");
  function nestedDepthOf(routes: readonly RouteEntry[]): number {
    let extra = 0;
    for (const entry of routes) {
      extra += nestedHistory.get(entry.key)?.length ?? 0;
    }
    return extra;
  }
  function flattenEntries(routes: readonly RouteEntry[]): RouteEntry[] {
    const flat: RouteEntry[] = [];
    for (const entry of routes) {
      const earlier = nestedHistory.get(entry.key);
      if (earlier?.length) flat.push(...earlier);
      flat.push(entry);
    }
    return flat;
  }
  function clearNestedKeys(removed: readonly RouteEntry[]): void {
    for (const entry of removed) nestedHistory.delete(entry.key);
  }
  let navigation = 0;
  let disposed = false;
  const [inactive, setInactive] = createSignal<RouteEntry[]>([]);
  let committedKey: string | undefined;
  const [backPreview, setBackPreview] = createSignal<ReturnType<Router["backPreview"]>>(null);
  function navigate(path: string, previousPhase: "cover" | "exit"): boolean {
    const match = resolved(defs, path);
    if (!match) {
      return false;
    }
    let accepted = false;
    setEntries((list) => {
      // A superseded exit can be unmounted. It is already out of navigation history.
      const history = list.filter((entry) => entry.phase !== "exit");
      const top = history.pop();
      if (previousPhase === "cover" && top?.phase === "enter" && top.url === match.url) {
        return list;
      }
      accepted = true;
      if (top && sharesNestedLayout(top, match)) {
        if (previousPhase === "cover") {
          const stack = nestedHistory.get(top.key) ?? [];
          stack.push({ ...top, phase: "live" });
          nestedHistory.set(top.key, stack);
        }
        history.push({
          ...match,
          key: top.key,
          phase: top.phase === "cover" ? "live" : top.phase,
        });
        return history;
      }
      if (top) {
        if (previousPhase === "exit") nestedHistory.delete(top.key);
        const phase = previousPhase === "cover" && match.presentation !== "card" ? "live" : previousPhase;
        history.push(top.phase === phase ? top : { ...top, phase });
      }
      history.push({ ...match, key: nextKey(), phase: top ? "enter" : "live" });
      return history;
    });
    return accepted;
  }
  function popEntry(): "popped" | "exiting" | "root" {
    let result: "popped" | "exiting" | "root" = "root";
    setEntries((list) => {
      if (list.at(-1)?.phase === "exit") {
        result = "exiting";
        return list;
      }
      const history = list.filter((entry) => entry.phase !== "exit");
      const top = history.at(-1);
      if (top) {
        const nested = nestedHistory.get(top.key);
        if (nested && nested.length > 0) {
          const restored = nested.pop()!;
          if (nested.length === 0) nestedHistory.delete(top.key);
          result = "popped";
          history[history.length - 1] = {
            ...restored,
            key: top.key,
            phase: "live",
          };
          return history;
        }
      }
      const popped = history.pop();
      const revealed = history.at(-1);
      if (!popped || !revealed) return list;
      result = "popped";
      if (revealed.phase !== "live") {
        history[history.length - 1] = { ...revealed, phase: "live" };
      }
      history.push({ ...popped, phase: "exit" });
      return history;
    });
    return result;
  }
  function popTo(path: string): boolean {
    const parsed = parseRouteUrl(path);
    if (!parsed) return false;
    const pathname = parsed.pathname;
    let found = false;
    setEntries((list) => {
      const history = list.filter((entry) => entry.phase !== "exit");
      const top = history.at(-1);
      if (top) {
        const nested = nestedHistory.get(top.key);
        if (nested && nested.length > 0) {
          let nIdx = nested.length - 1;
          while (nIdx >= 0 && nested[nIdx]?.path !== pathname) nIdx -= 1;
          if (nIdx >= 0) {
            const targetEntry = nested[nIdx]!;
            const kept = nested.slice(0, nIdx);
            if (kept.length > 0) nestedHistory.set(top.key, kept);
            else nestedHistory.delete(top.key);
            found = true;
            history[history.length - 1] = {
              ...targetEntry,
              key: top.key,
              phase: "live",
            };
            return history;
          }
        }
      }
      let index = history.length - 1;
      while (index >= 0 && history[index]?.path !== pathname) index -= 1;
      if (index < 0 || index === history.length - 1) {
        return list;
      }
      found = true;
      return history.map((entry, cursor) => {
        if (cursor > index) return { ...entry, phase: "exit" };
        if (cursor === index && entry.phase !== "live") return { ...entry, phase: "live" };
        return entry;
      });
    });
    return found;
  }
  function reset(path: string): boolean {
    const match = resolved(defs, path);
    if (!match) {
      return false;
    }
    nestedHistory.clear();
    setEntries([
      {
        ...match,
        key: nextKey(),
        phase: "live",
      },
    ]);
    return true;
  }
  function complete(entry: RouteEntry): void {
    if (entry.phase === "live") return;
    setEntries((list) => {
      // An entry's key survives a phase change. Its object identifies the motion that started.
      const index = list.indexOf(entry);
      if (index < 0) return list;
      const next = list.slice();
      if (entry.phase === "exit") {
        nestedHistory.delete(entry.key);
        next.splice(index, 1);
      } else {
        next[index] = { ...entry, phase: "live" };
      }
      return next;
    });
  }
  function selectTab(key: string): boolean {
    if (key === activeTab()) return tabRoots.has(key);
    const path = tabRoots.get(key);
    const match = path === undefined ? null : resolved(defs, path);
    if (match === null) return false;
    const previous = activeRoutes().map(entry =>
      entry.phase === "live" ? entry : { ...entry, phase: "live" as const },
    );
    const retainedTab = retained.get(key);
    const storedFlat = !retainedTab ? historyByTab.get(key) : undefined;
    const next = retainedTab
      ?? (storedFlat ? foldRestoredEntries(storedFlat.map(entry => ({ ...entry, key: nextKey() })), nestedHistory) : undefined)
      ?? [{ ...match, key: nextKey(), phase: "live" as const }];
    if (previous.length) historyByTab.set(activeTab(), flattenEntries(previous));
    navigation += 1;
    retained.delete(key);
    const limit = tabOptions?.maxRetained ?? 2;
    const maxRetained = tabOptions?.retain === "active-only" || !Number.isFinite(limit)
      ? 0 : Math.max(0, Math.floor(limit));
    if (maxRetained > 0 && previous.length > 0) {
      retained.set(activeTab(), previous);
    } else {
      clearNestedKeys(previous);
    }
    for (const oldest of retained.keys()) {
      if (retained.size <= maxRetained) break;
      const evicted = retained.get(oldest);
      if (evicted) clearNestedKeys(evicted);
      retained.delete(oldest);
    }
    batch(() => {
      if (backPreview()) committedKey = backPreview()?.key;
      setBackPreview(null);
      setInactive([...retained.values()].flat());
      setActiveTab(key);
      setEntries(next);
    });
    return true;
  }
  function target(intent: NavigationIntent): Pick<RouteEntry, "chain" | "path" | "url" | "location" | "pattern" | "params" | "meta"> | undefined {
    const routes = activeRoutes();
    if (intent.type === "pop") {
      const top = routes.at(-1);
      const topNested = top ? nestedHistory.get(top.key) : undefined;
      if (topNested && topNested.length > 0) return topNested.at(-1);
      return routes.at(-2);
    }
    if (intent.type === "popTo") {
      const parsed = parseRouteUrl(intent.path);
      if (!parsed) return undefined;
      const top = routes.at(-1);
      const topNested = top ? nestedHistory.get(top.key) : undefined;
      if (topNested && topNested.length > 0) {
        for (let i = topNested.length - 1; i >= 0; i -= 1) {
          if (topNested[i]?.path === parsed.pathname) return topNested[i];
        }
      }
      return routes.slice(0, -1).reverse().find((entry) => entry.path === parsed.pathname);
    }
    return resolved(defs, intent.path) ?? undefined;
  }

  function applyIntent(intent: NavigationIntent, consumeExit = false): boolean {
    switch (intent.type) {
      case "push": return navigate(intent.path, "cover");
      case "replace": return navigate(intent.path, "exit");
      case "reset": return reset(intent.path);
      case "popTo": return popTo(intent.path);
      case "pop": {
        const result = popEntry();
        return result === "popped" || (consumeExit && result === "exiting");
      }
    }
  }

  async function runAsync(initial: NavigationIntent): Promise<NavigationResult> {
    const version = ++navigation;
    let intent = initial;
    const popIsExiting = () => intent.type === "pop" && entries().at(-1)?.phase === "exit";
    if (popIsExiting()) return "blocked";
    const from = activeRoutes().at(-1) ?? null;
    for (let redirects = 0; redirects < 8; redirects += 1) {
      const to = target(intent);
      if (!to) return "blocked";
      let redirect: string | undefined;
      for (const guard of guardChain(from, to)) {
        const result = await guard({ from, to });
        if (version !== navigation || disposed) return "superseded";
        if (popIsExiting()) return "blocked";
        if (result === false) return "blocked";
        if (typeof result === "string") { redirect = result; break; }
      }
      if (redirect === undefined) return applyIntent(intent) ? "committed" : "blocked";
      intent = redirectedIntent(intent, redirect);
    }
    return "blocked";
  }

  const router: Router = {
    stack: entries,
    linking: options.linking !== false,
    ...(tabOptions && {
      tabs: {
        active: activeTab,
        select: selectTab,
        trim() {
          for (const evicted of retained.values()) clearNestedKeys(evicted);
          retained.clear();
          setInactive([]);
        },
      },
      retainedStack: () => [...inactive(), ...entries()],
    }),
    depth: () => entries().length + nestedDepthOf(entries()),
    push: (path) => runAsync({ type: "push", path }),
    replace: (path) => runAsync({ type: "replace", path }),
    pop: () => runAsync({ type: "pop" }),
    popTo: (path) => runAsync({ type: "popTo", path }),
    reset: (path) => runAsync({ type: "reset", path }),
    navigate: runAsync,
    complete,
    backPreview,
  };
  if (options.restoration) {
    const restoration = options.restoration;
    let last: string | undefined;
    createTrackedEffect(() => {
      const paths = flattenEntries(activeRoutes()).map((entry) => entry.url);
      const stacks = tabOptions && Object.fromEntries(
        [...historyByTab].map(([key, routes]) => [key, routes.map((entry) => entry.url)]),
      );
      const value = JSON.stringify(stacks
        ? { v: 2, activeTab: activeTab(), stacks: { ...stacks, [activeTab()]: paths } }
        : { v: 2, stack: paths });
      if (last === value) return;
      last = value;
      try {
        restoration.set(restoration.key, value);
      } catch (error) {
        console.warn("无法保存路由状态", error);
      }
    });
  }
  function hasBackTarget(): boolean {
    const routes = activeRoutes();
    if (routes.length > 1 || entries().at(-1)?.phase === "exit") return true;
    const top = routes.at(-1);
    return top ? (nestedHistory.get(top.key)?.length ?? 0) > 0 : false;
  }
  const releasePop = onBack(200, () => {
    const key = committedKey;
    committedKey = undefined;
    if (key && key !== activeRoutes().at(-1)?.key) return true;
    if (entries().at(-1)?.phase === "exit") return true;
    const from = activeRoutes().at(-1) ?? null;
    const to = target({ type: "pop" });
    if (from && to && guardChain(from, to).length > 0) {
      void runAsync({ type: "pop" }).catch((error) => console.warn("Route guard failed", error));
      return true;
    }
    if (!from || !to) return false;
    navigation += 1;
    return applyIntent({ type: "pop" }, true);
  }, {
    enabled: hasBackTarget,
    gesture: (event) => {
      if (event.phase === "start") {
        const key = activeRoutes().at(-1)?.key;
        if (key) setBackPreview({ key, fromRight: event.fromRight, progress: 0 });
      } else if (event.phase === "progress") {
        setBackPreview((preview) => preview && { ...preview, progress: event.progress });
      } else {
        committedKey = event.phase === "commit" ? backPreview()?.key ?? committedKey : undefined;
        setBackPreview(null);
      }
    },
  });
  const releaseApp = options.onBack ? onBack(100, options.onBack) : () => {};
  let releaseLinking: (() => void) | undefined;
  if (getOwner()) {
    const stopMemoryPressure = router.tabs && onMemoryPressure(router.tabs.trim);
    onCleanup(() => {
      stopMemoryPressure?.();
      disposed = true;
      releasePop();
      releaseApp();
      releaseLinking?.();
    });
  }
  if (options.linking !== false) {
    void import("@impasto/linking")
      .then(({ Linking }) => {
        if (disposed) return;
        const initial = Linking.getInitialURL();
        const map = options.resolveLink ?? ((url: string) => url);
        const initialRoute = initial && map(initial);
        if (initialRoute) void router.navigate({ type: "reset", path: initialRoute }).catch((error) => console.warn("Route guard failed", error));
        const navigate = ({ url }: { url: string }) => {
          const route = map(url);
          if (route) void router.navigate({ type: "push", path: route }).catch((error) => console.warn("Route guard failed", error));
        };
        Linking.addEventListener("url", navigate);
        releaseLinking = () => Linking.removeEventListener("url", navigate);
      })
      .catch(() => {
        /* This host has no linking capability. */
      });
  }
  return router;
}

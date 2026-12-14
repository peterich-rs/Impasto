import { signal, store } from "impasto";
export type NavigationIntent =
  | { kind: "overview" }
  | { kind: "frame"; frameId?: string; range?: [string, string]; tab?: "breakdown" | "repaints" | "js" }
  | { kind: "view"; nodeId?: string; mode?: "tree" | "leaderboard" | "layout" | "layers"; highlight?: boolean; fromFrameId?: string }
  | { kind: "js"; subTab?: "flamegraph" | "memory" | "resources" | "console"; frameId?: string; search?: string }
  | { kind: "network"; token?: string; tab?: "timing" | "headers" | "body" | "ws"; status?: string }
  | { kind: "resources"; subTab?: "trends" | "bundle" | "archive" }
  | { kind: "console"; frameId?: string; errorSeq?: string };

export type Page = Exclude<NavigationIntent["kind"], "console">;
export const pages: readonly { id: Page; label: string }[] = [
  { id: "overview", label: "Overview" }, { id: "frame", label: "Frames" },
  { id: "view", label: "Views" }, { id: "js", label: "JS Runtime" },
  { id: "network", label: "Network" }, { id: "resources", label: "Resources" },
];

export function parsePage(value: string | null | undefined): Page | undefined {
  const normalized = value?.trim().toLowerCase();
  if (!normalized) return undefined;
  if (normalized === "frames") return "frame";
  if (normalized === "views") return "view";
  return pages.some(page => page.id === normalized) ? normalized as Page : undefined;
}

export function navLabel(intent: NavigationIntent): string {
  switch (intent.kind) {
    case "overview":
      return "Overview";
    case "frame":
      return intent.frameId ? `Frame #${intent.frameId}` : "Frames";
    case "view":
      return intent.nodeId ? `View #${intent.nodeId}` : "Views";
    case "js":
      return "JS Runtime";
    case "network":
      return intent.token ? `Request #${intent.token}` : "Network";
    case "resources":
      return "Resources";
    case "console":
      return "Console";
  }
}

export function navigation(apply: (intent: NavigationIntent) => void, initial: NavigationIntent = { kind: "overview" }) {
  let entries: NavigationIntent[] = [initial];
  let index = 0;
  const [positionState, setPositionState] = store({ index, total: 1 });
  const position = () => positionState;
  const current = signal<NavigationIntent>(initial);
  const previous = signal<NavigationIntent | undefined>(undefined);
  function sync(next: NavigationIntent, prev: NavigationIntent | undefined) {
    setPositionState({ index, total: entries.length });
    current.set(next);
    previous.set(prev);
  }
  return {
    position,
    current,
    previous,
    go(intent: NavigationIntent) {
      const prev = entries[index];
      entries = [...entries.slice(0, index + 1), intent].slice(-64);
      index = entries.length - 1;
      sync(intent, prev);
      apply(intent);
    },
    step(delta: number) {
      const next = Math.max(0, Math.min(entries.length - 1, index + delta));
      if (next === index) return;
      index = next;
      const target = entries[index];
      sync(target, index > 0 ? entries[index - 1] : undefined);
      apply(target);
    },
  };
}

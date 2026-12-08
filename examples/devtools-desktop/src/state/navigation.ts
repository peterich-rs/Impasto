import { signal } from "impasto";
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

export function navigation(apply: (intent: NavigationIntent) => void, initial: NavigationIntent = { kind: "overview" }) {
  let entries: NavigationIntent[] = [initial];
  let index = 0;
  const position = signal({ index, total: 1 });
  return {
    position,
    go(intent: NavigationIntent) {
      entries = [...entries.slice(0, index + 1), intent].slice(-64);
      index = entries.length - 1;
      position.set({ index, total: entries.length });
      apply(intent);
    },
    step(delta: number) {
      const next = Math.max(0, Math.min(entries.length - 1, index + delta));
      if (next === index) return;
      index = next;
      position.set({ index, total: entries.length });
      apply(entries[index]);
    },
  };
}

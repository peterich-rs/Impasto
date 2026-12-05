import { pointerPosition, context, computed, signal, effect, cleanup, untracked } from "impasto";
import { type FieldController } from "../components/ui.tsx";
import { pickFiles, saveFile } from "@impasto/file-system";
import { setString } from "@impasto/clipboard";

import * as core from "@app/devtools-core";
import { streamTicks } from "./core";
import { navigation, type NavigationIntent, type Page } from "./navigation";

export function formatCadence(stats: core.FrameStats | undefined): string {
  if (!stats) return "—";
  if (stats.count > 0 && !stats.presentedCount) return "No presents";
  if (stats.idle) return "Idle";
  if (!stats.count) return "—";
  if (stats.burstFps != null) return `${stats.burstFps.toFixed(0)}/s burst`;
  return `${stats.presentRateHz.toFixed(1)}/s`;
}

type Preferences = {
  inspectorWidth?: number; consoleHeight?: number; theme?: string; editor?: string;
  filters?: Record<string, string>;
};
export type MenuAction = { label: string; run: () => void };

export function createWorkspace() {
  let preferences: Preferences = {};
  try { preferences = JSON.parse(core.loadPreferences()) ?? {}; } catch {}
  const dimension = (value: unknown, fallback: number, min: number, max: number) =>
    typeof value === "number" && Number.isFinite(value) ? Math.min(max, Math.max(min, value)) : fallback;
  const consoleHeight = signal(dimension(preferences.consoleHeight, 225, 110, 360));
  const filters = signal(preferences.filters && typeof preferences.filters === "object" ? preferences.filters : {});
  const menu = signal<{ point: { x: number; y: number }; actions: MenuAction[] } | undefined>(undefined);
  function showMenu(actions: MenuAction[], point = pointerPosition()) {
    if (actions.length) menu.set({ point, actions });
  }
  function dismissMenu() { menu.set(undefined); }
  const copyTargets = new Map<string, () => string | undefined>();
  let activeCopyScope = "";
  const notice = signal("");
  const page = signal<Page>("overview");
  const intent = signal<NavigationIntent>({ kind: "overview" });
  const consoleIntent = signal<Extract<NavigationIntent, { kind: "console" }> | undefined>(undefined);
  const inspector = signal(true);
  const inspectorWidth = signal(dimension(preferences.inspectorWidth, 339, 235, 630));
  const drawer = signal(false);
  const frameTab = signal("breakdown");
  const appearance = preferences.theme ?? core.preferredAppearance();
  const theme = signal<"system" | "dark" | "light">(appearance === "dark" || appearance === "light" ? appearance : "system");
  const editor = signal<"vscode" | "cursor" | "zed">(preferences.editor === "cursor" || preferences.editor === "zed" ? preferences.editor : "vscode");
  const command = signal(false);
  const overlay = signal<core.Overlay>({ pickMode: false, repaintRainbow: false, layoutScan: false });
  const sampling = signal(false);
  const recordDetail = signal<"stages" | "detailed">("stages");
  const artifact = signal<core.ArtifactSummary | undefined>(undefined);
  const busy = signal(false);
  const search = signal<FieldController | undefined>(undefined);
  const frameStep = signal(0);
  const stream = streamTicks(error => notice.set(String(error)));
  const tick = stream.tick;
  const state = computed(() => tick()?.state ?? "idle");
  const live = computed(() => state() === "connected");
  const generation = computed(() => tick()?.generation ?? "");
  const capture = computed(() => tick()?.activeCapture ?? undefined);
  const sessions = computed(() => { stream.targetsRev(); return untracked(tick)?.targets ?? []; });
  const session = computed(() => { stream.sessionRev(); return untracked(tick)?.session; });
  const capabilities = computed(() => { stream.sessionRev(); return untracked(tick)?.capabilities ?? []; });
  let preferenceTimer: ReturnType<typeof setTimeout> | undefined;
  let previousPreferences = "";
  effect(() => {
    const next = JSON.stringify({ inspectorWidth: inspectorWidth(), consoleHeight: consoleHeight(),
      theme: theme(), editor: editor(), filters: filters() });
    if (preferenceTimer !== undefined) clearTimeout(preferenceTimer);
    if (previousPreferences === next) return;
    previousPreferences = next;
    preferenceTimer = setTimeout(() => { void run(() => core.savePreferences(next)); }, 180);
  });
  cleanup(() => { if (preferenceTimer !== undefined) clearTimeout(preferenceTimer); });

  const current = computed(() => tick()?.targetId ?? undefined);
  const inspectingSelf = computed(() => live() && !!tick()?.inspectingSelf);
  const hitchLabel = computed(() => {
    const stats = tick()?.stats;
    if (!stats?.count) return "—";
    const hitch = stats.hitchMsPerSec;
    return `${hitch < 0.05 ? "0" : hitch.toFixed(1)} ms/s`;
  });
  const hitchTone = computed(() => {
    const hitch = tick()?.stats.hitchMsPerSec ?? 0;
    return hitch >= 10 ? "danger" : hitch >= 5 ? "warn" : undefined;
  });
  const cadenceLabel = computed(() => formatCadence(tick()?.stats));

  async function run<T>(task: () => T | Promise<T>): Promise<T | undefined> {
    try { return await task(); }
    catch (error) { notice.set(String(error)); }
  }

  const nav = navigation(next => {
    dismissMenu();
    if (next.kind === "console") {
      consoleIntent.set(next);
      drawer.set(true);
      return;
    }
    if (next.kind === "frame") frameTab.set(next.tab ?? "breakdown");
    if (next.kind === "view" && next.highlight && live()) void updateOverlay({ highlightNode: next.nodeId });
    if ((next.kind === "frame" && next.frameId) || (next.kind === "view" && next.nodeId) ||
        (next.kind === "network" && next.token)) inspector.set(true);
    activeCopyScope = next.kind;
    intent.set(next);
    page.set(next.kind);
  });

  async function attach(id: string) {
    if (busy()) return;
    busy.set(true);
    notice.set("");
    try { await run(() => core.attach(id)); }
    finally { busy.set(false); }
  }

  const preferred = core.preferredTarget();
  let attachedPreferred = false;
  effect(() => {
    const list = sessions();
    if (!attachedPreferred && preferred && list.some(item => item.id === preferred)) {
      attachedPreferred = true;
      untracked(() => { void attach(preferred); });
    }
  });

  effect(() => {
    if (state() === "reconnecting" || state() === "offline_snapshot") {
      overlay.set({ pickMode: false, repaintRainbow: false, layoutScan: false });
      sampling.set(false);
    }
  });
  let lastGeneration = "";
  let lastPick = "";
  effect(() => {
    const next = generation();
    if (next === lastGeneration) return;
    lastGeneration = next;
    lastPick = "";
    overlay.set({ pickMode: false, repaintRainbow: false, layoutScan: false });
    sampling.set(false);
  });
  effect(() => {
    const picked = tick()?.pickedNodeId;
    const seq = tick()?.pickedSeq;
    if (!picked || !seq || seq === lastPick) return;
    lastPick = seq;
    untracked(() => nav.go({ kind: "view", nodeId: picked, mode: "tree" }));
  });

  const leases = new Set<string>();
  const releasing = new Map<string, ReturnType<typeof setTimeout>>();
  function publishChannels() {
    void run(() => core.setActiveChannels([...leases]));
  }
  effect(() => {
    const active = page();
    const config = overlay();
    const wanted = new Set<string>();
    if (active === "overview" || active === "js" || active === "resources") wanted.add("runtime");
    if (active === "js" || active === "resources" || capture() || sampling()) wanted.add("resources");
    if (active === "view" || active === "frame" && frameTab() === "repaints" || config.pickMode || config.repaintRainbow || capture()) wanted.add("repaints");
    let changed = false;
    for (const channel of wanted) {
      const timer = releasing.get(channel);
      if (timer != null) { clearTimeout(timer); releasing.delete(channel); }
      if (!leases.has(channel)) { leases.add(channel); changed = true; }
    }
    for (const channel of leases) {
      if (!wanted.has(channel) && !releasing.has(channel)) {
        releasing.set(channel, setTimeout(() => {
          leases.delete(channel);
          releasing.delete(channel);
          publishChannels();
        }, 5000));
      }
    }
    if (changed) publishChannels();
  });
  cleanup(() => { for (const timer of releasing.values()) clearTimeout(timer); });

  let overlayRequest = 0;
  async function updateOverlay(change: Partial<core.Overlay>) {
    const previous = overlay();
    const config = { ...previous, ...change };
    const request = ++overlayRequest;
    overlay.set(config);
    try { await core.setOverlay(config); }
    catch (error) {
      if (overlayRequest === request) overlay.set(previous);
      notice.set(String(error));
    }
  }

  async function openArtifact() {
    const [file] = await pickFiles({ accept: [".impasto-session", ".zip", ".pftrace", ".impsym", ".sym", ".map", ".json"] });
    if (!file) return;
    const loaded = await core.importArtifact(file.relativePath);
    artifact.set(loaded);
    if (loaded.kind === "Session recording") nav.go({ kind: "overview" });
    if (loaded.kind === "Bundle size report") nav.go({ kind: "resources", subTab: "bundle" });
    if (loaded.kind === "Perfetto trace") nav.go({ kind: "resources", subTab: "archive" });
    notice.set(`Opened ${loaded.name}`);
  }

  async function save(stage: Promise<string>, name: string, extension: string) {
    const path = await stage;
    try {
      if (await saveFile({ sourcePath: path, scope: "cache", suggestedName: name, allowedExtensions: [extension] })) {
        notice.set(`Saved ${name}`);
      }
    } finally { await core.removeStaged(path); }
  }

  async function record() {
    if (capture()) await core.traceStop();
    else await core.traceStart(recordDetail(), true, recordDetail() === "detailed");
  }

  function bindCopy(scope: string, target: () => string | undefined) {
    copyTargets.set(scope, target);
    cleanup(() => { if (copyTargets.get(scope) === target) copyTargets.delete(scope); });
  }
  function copy(text: string, name?: string) {
    return run(() => { setString(text); notice.set(name ? `Copied ${name}` : "Copied to clipboard"); });
  }
  function copySelected() {
    const selected = copyTargets.get(activeCopyScope)?.() ?? copyTargets.get(page())?.();
    if (selected) void copy(selected);
  }
  function preference(key: string, fallback: string) {
    const saved = filters()[key];
    const value = signal(typeof saved === "string" ? saved : fallback);
    return [value, (next: string) => { value.set(next); filters.update(old => ({ ...old, [key]: next })); }] as const;
  }

  function openSource(path: string, line: number, column: number) {
    void run(() => core.openSourceInEditor(path, line, column, editor()));
  }

  return {
    ...stream, tick, live, state, generation, current, sessions, session, capabilities, capture, hitchLabel, hitchTone, cadenceLabel, inspectingSelf,
    notice, setNotice: notice.set, page, intent, consoleIntent, nav, inspector, showInspector: inspector.set, drawer, showDrawer: drawer.set,
    inspectorWidth, setInspectorWidth: inspectorWidth.update, frameTab, setFrameTab: frameTab.set, theme, setTheme: theme.set, editor, setEditor: editor.set, command, setCommand: command.set,
    overlay, updateOverlay, sampling, setSampling: sampling.set, recordDetail, setRecordDetail: recordDetail.set, record,
    busy, attach, artifact, bindSearch: search.set, focusSearch: () => search()?.focus(), frameStep,
    framesInTime: (start: number, end: number) => {
      const first = core.frameNearTime(start);
      const last = core.frameNearTime(end);
      if (first && last) nav.go({ kind: "frame", frameId: last, range: [first, last] });
    },
    stepFrame: (delta: number) => frameStep.update(value => value + delta), run, openSource,
    openArtifact: () => run(openArtifact),
    saveTrace: (id: string) => run(() => save(core.stagePftraceExport(id), "capture.pftrace", "pftrace")),
    saveSession: (format: "zip" | "gzip" = "zip") => run(() => save(core.stageSessionExport(format),
      format === "zip" ? "session.impasto-devtools.zip" : "capture.impasto-session", format === "zip" ? "zip" : "impasto-session")),
    saveFile: (stage: Promise<string>, name: string, extension: string) => run(() => save(stage, name, extension)),
    copy, bindCopy, copySelected, setCopyScope: (scope: string) => { activeCopyScope = scope; },
    preference, consoleHeight, setConsoleHeight: consoleHeight.update, menu, showMenu, dismissMenu,
    togglePause: () => run(() => core.setPaused(!tick()?.paused)),
  };
}

export const Workspace = context<ReturnType<typeof createWorkspace>>();
export function useWorkspace() {
  const state = Workspace();
  if (!state) throw new Error("DevTools workspace is missing");
  return state;
}

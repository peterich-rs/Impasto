import { pointerPosition, context, computed, signal, effect, cleanup, untracked, store, unwrap } from "impasto";
import { type FieldController } from "../components/ui.tsx";
import { pickFiles, saveFile } from "@impasto/file-system";
import { setString } from "@impasto/clipboard";

import * as core from "@app/devtools-core";
import { createPreferencesStore } from "../app/preferences";
import { createUndoController, type ClearScope } from "../session/undo";
import { streamTicks } from "./core";
import { navigation, parsePage, type NavigationIntent, type Page } from "./navigation";
import type { Tone } from "../theme/tokens";

export type { ClearScope };

export function formatCadence(stats: core.FrameStats | undefined): string {
  if (!stats) return "—";
  if (stats.count > 0 && !stats.presentedCount) return "No presents";
  if (stats.idle) return "Idle";
  if (!stats.count) return "—";
  if (stats.burstFps != null) return `${stats.burstFps.toFixed(0)}/s burst`;
  return `${stats.presentRateHz.toFixed(1)}/s`;
}

export type MenuAction = { label: string; run: () => void };
export type ToastMessage = {
  id: number;
  text: string;
  detail?: string;
  tone?: Tone;
  actionLabel?: string;
  onAction?: () => void | Promise<void>;
};

export function createWorkspace() {
  const menu = signal<{ point: { x: number; y: number }; actions: MenuAction[] } | undefined>(undefined);
  function showMenu(actions: MenuAction[], point = pointerPosition()) {
    if (actions.length) menu.set({ point, actions });
  }
  function dismissMenu() { menu.set(undefined); }

  const copyTargets = new Map<string, () => string | undefined>();
  let activeCopyScope = "";

  const notice = signal("");
  const toast = signal<ToastMessage | undefined>(undefined);
  let toastSeq = 0;
  let noticeTimer: ReturnType<typeof setTimeout> | undefined;
  function clearNoticeTimer() {
    if (noticeTimer !== undefined) {
      clearTimeout(noticeTimer);
      noticeTimer = undefined;
    }
  }
  function setNotice(text: string, options?: Omit<ToastMessage, "id" | "text">) {
    clearNoticeTimer();
    notice.set(text);
    if (!text) {
      toast.set(undefined);
      return;
    }
    const id = ++toastSeq;
    toast.set({ id, text, ...options });
    const timeoutMs = options?.actionLabel ? 5500 : 4000;
    noticeTimer = setTimeout(() => {
      noticeTimer = undefined;
      notice.set("");
      if (toast()?.id === id) toast.set(undefined);
    }, timeoutMs);
  }
  function dismissToast() {
    clearNoticeTimer();
    notice.set("");
    toast.set(undefined);
  }
  cleanup(clearNoticeTimer);

  async function run<T>(task: () => T | Promise<T>): Promise<T | undefined> {
    try { return await task(); }
    catch (error) { setNotice(String(error), { tone: "danger" }); }
  }

  const prefs = createPreferencesStore(run);
  const stream = streamTicks(error => setNotice(String(error), { tone: "danger" }));
  const state = stream.state;
  const live = computed(() => state() === "connected");
  const generation = stream.generation;
  const capture = stream.activeCapture;

  const undo = createUndoController(generation, setNotice);

  const initialPage = parsePage(core.preferredPage()) ?? "overview";
  const page = signal<Page>(initialPage);
  const intent = signal<NavigationIntent>({ kind: initialPage } as NavigationIntent);
  const consoleIntent = signal<Extract<NavigationIntent, { kind: "console" }> | undefined>(undefined);
  const inspector = signal(true);
  const drawer = signal(false);
  const frameTab = signal("breakdown");
  const command = signal(false);
  const [overlayState, setOverlayState] = store<core.Overlay>({
    pickMode: false,
    repaintRainbow: false,
    layoutScan: false,
    highlightNode: undefined,
  });
  const overlay = () => overlayState;
  const sampling = signal(false);
  const recordDetail = signal<"stages" | "detailed">("stages");
  const capturePending = signal<"starting" | "stopping" | undefined>(undefined);
  const recordingSeconds = signal(0);
  const artifact = signal<core.ArtifactSummary | undefined>(undefined);
  const busy = signal(false);
  const attachingTarget = signal<string | undefined>(undefined);
  const search = signal<FieldController | undefined>(undefined);
  const frameStep = signal(0);

  const optimisticPaused = signal<boolean | undefined>(undefined);
  const paused = computed(() => optimisticPaused() ?? stream.paused());
  const optimisticProfile = signal<string | undefined>(undefined);
  const profile = computed(() => optimisticProfile() ?? stream.profile());
  effect(() => {
    if (optimisticPaused() === stream.paused()) optimisticPaused.set(undefined);
  });
  effect(() => {
    if (optimisticProfile() === stream.profile()) optimisticProfile.set(undefined);
  });
  effect(() => {
    if (!capture()) {
      recordingSeconds.set(0);
      return;
    }
    recordingSeconds.set(0);
    const timer = setInterval(() => recordingSeconds.update(sec => sec + 1), 1000);
    cleanup(() => clearInterval(timer));
  });

  const sessions = computed(() => { stream.targetsRev(); return core.getTargets(); });
  const session = computed(() => { stream.sessionRev(); return core.getSessionOverview() ?? undefined; });
  const capabilities = computed(() => { stream.sessionRev(); return core.getCapabilities(); });
  const current = stream.targetId;
  const inspectingSelf = computed(() => live() && stream.inspectingSelf());

  const hitchLabel = computed(() => {
    const stats = stream.hudStats();
    if (!stats?.count) return "—";
    const hitch = stats.hitchMsPerSec;
    return `${hitch < 0.05 ? "0" : hitch.toFixed(1)} ms/s`;
  });
  const hitchTone = computed(() => {
    const hitch = stream.hudStats()?.hitchMsPerSec ?? 0;
    return hitch >= 10 ? "danger" : hitch >= 5 ? "warn" : undefined;
  });
  const cadenceLabel = computed(() => formatCadence(stream.hudStats()));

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
    if (stream.selfSnapshotFrozen()) stream.refreshSnapshot();
    intent.set(next);
    page.set(next.kind);
  }, { kind: initialPage } as NavigationIntent);

  async function attach(id: string) {
    if (busy()) return;
    const match = sessions().find(item => item.id === id);
    attachingTarget.set(match?.name ?? id);
    busy.set(true);
    setNotice("");
    try { await run(() => core.attach(id)); }
    finally {
      busy.set(false);
      attachingTarget.set(undefined);
    }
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
      setOverlayState({ pickMode: false, repaintRainbow: false, layoutScan: false, highlightNode: undefined });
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
    optimisticPaused.set(undefined);
    optimisticProfile.set(undefined);
    capturePending.set(undefined);
    setOverlayState({ pickMode: false, repaintRainbow: false, layoutScan: false, highlightNode: undefined });
    sampling.set(false);
    undo.invalidateForGeneration();
  });

  effect(() => {
    const next = stream.picked();
    if (!next || next.seq === lastPick) return;
    lastPick = next.seq;
    untracked(() => nav.go({ kind: "view", nodeId: next.nodeId, mode: "tree" }));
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
    const previous: core.Overlay = { ...unwrap(overlayState) };
    const request = ++overlayRequest;
    setOverlayState(change);
    const config: core.Overlay = { ...unwrap(overlayState) };
    try { await core.setOverlay(config); }
    catch (error) {
      if (overlayRequest === request) setOverlayState(previous);
      setNotice(String(error), { tone: "danger" });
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
    setNotice(`Opened ${loaded.name}`);
  }

  async function save(stage: Promise<string>, name: string, extension: string) {
    const path = await stage;
    try {
      if (await saveFile({ sourcePath: path, scope: "cache", suggestedName: name, allowedExtensions: [extension] })) {
        setNotice(`Saved ${name}`);
      }
    } finally { await core.removeStaged(path); }
  }

  async function record() {
    if (capturePending()) return;
    const stopping = !!capture();
    capturePending.set(stopping ? "stopping" : "starting");
    try {
      if (stopping) await core.traceStop();
      else await core.traceStart(recordDetail(), true, recordDetail() === "detailed");
    } catch (error) {
      setNotice(String(error), { tone: "danger" });
    } finally {
      capturePending.set(undefined);
    }
  }

  async function togglePause() {
    const next = !paused();
    optimisticPaused.set(next);
    try {
      await core.setPaused(next);
    } catch (error) {
      optimisticPaused.set(undefined);
      setNotice(String(error), { tone: "danger" });
    }
  }

  async function setProfile(next: string) {
    if (next === profile()) return;
    optimisticProfile.set(next);
    try {
      await core.setProfile(next);
    } catch (error) {
      optimisticProfile.set(undefined);
      setNotice(String(error), { tone: "danger" });
    }
  }

  async function disconnectTarget() {
    const previousId = current();
    const previousName = session()?.appName ?? "target";
    try {
      await core.disconnect();
      if (previousId) {
        undo.pushUndo(`Disconnected from ${previousName}`, () => attach(previousId), undefined, "disconnect");
      } else {
        setNotice(`Disconnected from ${previousName}`);
      }
    } catch (error) {
      setNotice(String(error), { tone: "danger" });
    }
  }

  function bindCopy(scope: string, target: () => string | undefined) {
    copyTargets.set(scope, target);
    cleanup(() => { if (copyTargets.get(scope) === target) copyTargets.delete(scope); });
  }
  function copy(text: string, name?: string) {
    return run(() => { setString(text); setNotice(name ? `Copied ${name}` : "Copied to clipboard"); });
  }
  function copySelected() {
    const selected = copyTargets.get(activeCopyScope)?.() ?? copyTargets.get(page())?.();
    if (selected) void copy(selected);
  }

  function openSource(path: string, line: number, column: number) {
    void run(() => core.openSourceInEditor(path, line, column, prefs.editor()));
  }

  return {
    ...stream,
    ...prefs,
    canUndo: undo.canUndo,
    lastUndoLabel: undo.lastUndoLabel,
    pushUndo: undo.pushUndo,
    undoLast: undo.undoLast,
    clearScope: undo.clearScope,
    onClearScope: undo.onClearScope,
    live, state, generation, current, sessions, session, capabilities, capture,
    hitchLabel, hitchTone, cadenceLabel, inspectingSelf, paused, profile,
    notice, setNotice, toast, dismissToast,
    disconnectTarget, attachingTarget, capturePending, recordingSeconds,
    page, intent, consoleIntent, nav,
    inspector, showInspector: inspector.set,
    drawer, showDrawer: drawer.set,
    frameTab, setFrameTab: frameTab.set,
    command, setCommand: command.set,
    overlay, updateOverlay, sampling, setSampling: sampling.set,
    setProfile, recordDetail, setRecordDetail: recordDetail.set, record,
    busy, attach, artifact,
    bindSearch: search.set, focusSearch: () => search()?.focus(),
    frameStep,
    framesInTime: (start: number, end: number) => {
      const first = core.frameNearTime(start);
      const last = core.frameNearTime(end);
      if (first && last) nav.go({ kind: "frame", frameId: last, range: [first, last] });
    },
    stepFrame: (delta: number) => frameStep.update(value => value + delta),
    run, openSource,
    openArtifact: () => run(openArtifact),
    saveTrace: (id: string) => run(() => save(core.stagePftraceExport(id), "capture.pftrace", "pftrace")),
    saveSession: (format: "zip" | "gzip" = "zip") => run(() => save(core.stageSessionExport(format),
      format === "zip" ? "session.impasto-devtools.zip" : "capture.impasto-session", format === "zip" ? "zip" : "impasto-session")),
    saveFile: (stage: Promise<string>, name: string, extension: string) => run(() => save(stage, name, extension)),
    copy, bindCopy, copySelected, setCopyScope: (scope: string) => { activeCopyScope = scope; },
    menu, showMenu, dismissMenu,
    togglePause,
  };
}

export type WorkspaceState = ReturnType<typeof createWorkspace>;
export const Workspace = context<WorkspaceState>();
export function useWorkspace() {
  const state = Workspace();
  if (!state) throw new Error("DevTools workspace is missing");
  return state;
}

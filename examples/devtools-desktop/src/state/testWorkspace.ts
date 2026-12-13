import { signal } from "impasto";
import * as core from "@app/devtools-core";

import type { NavigationIntent, Page } from "./navigation";
import type { MenuAction, ToastMessage, WorkspaceState } from "./workspace";

const emptyStats: core.FrameStats = {
  count: 0,
  onTimeCount: 0,
  presentedCount: 0,
  failedPresentCount: 0,
  idle: true,
  budgetMs: 16.67,
  meanMs: 0,
  p50Ms: 0,
  p95Ms: 0,
  maxMs: 0,
  p95E2eMs: 0,
  jankCount: 0,
  uiJankCount: 0,
  rasterJankCount: 0,
  gpuJankCount: 0,
  droppedFrames: 0,
  hitchMs: 0,
  hitchMsPerSec: 0,
  onTimePct: 100,
  compositorPct: 0,
  presentRateHz: 0,
  burstFps: undefined,
  wakeCount: 0,
  worstFrameId: undefined,
};

export function createMockWorkspace(overrides: Partial<WorkspaceState> = {}): WorkspaceState {
  const frameTab = signal("breakdown");
  const inspector = signal(false);
  const inspectorWidth = signal(344);
  const consoleHeight = signal(225);
  const drawer = signal(false);
  const theme = signal<"system" | "dark" | "light">("system");
  const editor = signal<"vscode" | "cursor" | "zed">("vscode");
  const command = signal(false);
  const overlay = signal<core.Overlay>({ pickMode: false, repaintRainbow: false, layoutScan: false });
  const sampling = signal(false);
  const recordDetail = signal<"stages" | "detailed">("stages");
  const artifact = signal<core.ArtifactSummary | undefined>(undefined);
  const notice = signal("");
  const toast = signal<ToastMessage | undefined>(undefined);
  const canUndo = signal(false);
  const lastUndoLabel = signal("");
  const attachingTarget = signal<string | undefined>(undefined);
  const capturePending = signal<"starting" | "stopping" | undefined>(undefined);
  const recordingSeconds = signal(0);
  const busy = signal(false);
  const page = signal<Page>("overview");
  const intent = signal<NavigationIntent>({ kind: "frame" });
  const consoleIntent = signal<Extract<NavigationIntent, { kind: "console" }> | undefined>(undefined);
  const frameStep = signal(0);

  const current = signal<string | undefined>(undefined);
  const capture = signal<string | undefined>(undefined);

  return {
    frame: signal(0),
    repaint: signal(0),
    network: signal(0),
    networkRecords: signal(0),
    log: signal(0),
    error: signal(0),
    runtime: signal(0),
    resource: signal(0),
    audit: signal(0),
    sessionRev: signal(0),
    targetsRev: signal(0),
    picked: signal<{ nodeId: string; seq: string } | undefined>(undefined),
    live: () => false,
    state: signal("idle"),
    generation: signal(""),
    targetId: current,
    current,
    sessions: () => [],
    session: () => undefined,
    capabilities: () => [],
    activeCapture: capture,
    capture,
    hitchLabel: () => "—",
    hitchTone: () => undefined,
    cadenceLabel: () => "—",
    inspectingSelf: signal(false),
    selfLive: signal(false),
    setSelfLive: () => {},
    selfSnapshotFrozen: signal(false),
    refreshSnapshot: () => {},
    requestSnapshotSync: () => {},
    paused: signal(false),
    profile: signal("counters"),
    canUndoClear: signal(false),
    hasPerfettoTrace: signal(false),
    frameCount: signal(0),
    logCount: signal(0),
    errorCount: signal(0),
    latestFrame: signal<string | undefined>(undefined),
    latestCapture: signal<string | undefined>(undefined),
    latestErrorSeq: signal<string | undefined>(undefined),
    bundleLoaded: signal(false),
    symbolsLoaded: signal(false),
    reconnectAttempt: signal(0),
    reconnectedNewPid: signal(false),
    tickMessage: signal(""),
    rttMs: signal<number | undefined>(undefined),
    jsHeapBytes: signal(0),
    networkCount: signal(0),
    activeNetCount: signal(0),
    hudStats: signal<core.FrameStats | undefined>(emptyStats),
    hudFrameCount: signal(0),
    hudLogCount: signal(0),
    hudLatestFrame: signal<string | undefined>(undefined),
    hudRttMs: signal<number | undefined>(undefined),
    flushHud: () => {},
    notice,
    setNotice: (next, options) => {
      notice.set(next);
      toast.set(next ? { id: 1, text: next, ...options } : undefined);
    },
    toast,
    dismissToast: () => {
      notice.set("");
      toast.set(undefined);
    },
    canUndo,
    lastUndoLabel,
    pushUndo: () => {},
    undoLast: async () => {},
    clearScope: (_scope, _label, onCleared) => {
      onCleared?.();
    },
    onClearScope: () => {},
    disconnectTarget: async () => {},
    attachingTarget,
    capturePending,
    recordingSeconds,
    page,
    intent,
    consoleIntent,
    nav: {
      position: signal({ index: 0, total: 1 }),
      current: signal<NavigationIntent>({ kind: "overview" }),
      previous: signal<NavigationIntent | undefined>(undefined),
      go: () => {},
      step: () => {},
    },
    inspector,
    showInspector: open => inspector.set(open),
    drawer,
    showDrawer: open => drawer.set(open),
    inspectorWidth,
    setInspectorWidth: next => inspectorWidth.update(next),
    frameTab,
    setFrameTab: next => frameTab.set(next),
    theme,
    setTheme: next => theme.set(next),
    editor,
    setEditor: next => editor.set(next),
    command,
    setCommand: next => command.set(next),
    overlay,
    updateOverlay: async () => {},
    sampling,
    setSampling: next => sampling.set(next),
    setProfile: async () => {},
    recordDetail,
    setRecordDetail: next => recordDetail.set(next),
    record: async () => {},
    busy,
    attach: async () => {},
    artifact,
    bindSearch: () => {},
    focusSearch: () => {},
    frameStep,
    framesInTime: () => {},
    stepFrame: delta => frameStep.update(value => value + delta),
    run: async <T,>(task: () => T | Promise<T>) => task(),
    openSource: () => {},
    openArtifact: async () => undefined,
    saveTrace: async () => undefined,
    saveSession: async () => undefined,
    saveFile: async () => undefined,
    copy: async () => undefined,
    bindCopy: () => {},
    copySelected: () => {},
    setCopyScope: () => {},
    preference: (_key, fallback) => {
      const value = signal(fallback);
      return [value, next => value.set(next)] as const;
    },
    consoleHeight,
    setConsoleHeight: next => consoleHeight.update(next),
    menu: signal<{ point: { x: number; y: number }; actions: MenuAction[] } | undefined>(undefined),
    showMenu: () => {},
    dismissMenu: () => {},
    togglePause: async () => undefined,
    ...overrides,
  };
}

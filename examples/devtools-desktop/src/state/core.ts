import { cleanup, computed, reconcile, signal, store, untracked } from "impasto";
import * as core from "@app/devtools-core";

export type TickState = {
  framesRev: number;
  repaintsRev: number;
  networkRev: number;
  networkRecordsRev: number;
  logsRev: number;
  userLogsRev: number;
  errorsRev: number;
  runtimeRev: number;
  resourcesRev: number;
  auditsRev: number;
  sessionRev: number;
  targetsRev: number;
  state: string;
  generation: string;
  targetId: string | undefined;
  inspectingSelf: boolean;
  activeCapture: string | undefined;
  paused: boolean;
  profile: string;
  canUndoClear: boolean;
  hasPerfettoTrace: boolean;
  frameCount: number;
  logCount: number;
  errorCount: number;
  latestFrame: string | undefined;
  latestCapture: string | undefined;
  latestErrorSeq: string | undefined;
  bundleLoaded: boolean;
  symbolsLoaded: boolean;
  reconnectAttempt: number;
  reconnectedNewPid: boolean;
  tickMessage: string;
  rttMs: number | undefined;
  jsHeapBytes: number;
  networkCount: number;
  activeNetCount: number;
  picked: { nodeId: string; seq: string } | undefined;
};

export type HudState = {
  stats: core.FrameStats | undefined;
  frameCount: number;
  logCount: number;
  latestFrame: string | undefined;
  rttMs: number | undefined;
};

function normalizeTick(next: core.TickSummary): TickState {
  const pickedNodeId = next.pickedNodeId ?? undefined;
  const pickedSeq = next.pickedSeq ?? undefined;
  return {
    framesRev: next.framesRev,
    repaintsRev: next.repaintsRev,
    networkRev: next.networkRev,
    networkRecordsRev: next.networkRecordsRev,
    logsRev: next.logsRev,
    userLogsRev: next.userLogsRev,
    errorsRev: next.errorsRev,
    runtimeRev: next.runtimeRev,
    resourcesRev: next.resourcesRev,
    auditsRev: next.auditsRev,
    sessionRev: next.sessionRev,
    targetsRev: next.targetsRev,
    state: next.state,
    generation: next.generation,
    targetId: next.targetId ?? undefined,
    inspectingSelf: !!next.inspectingSelf,
    activeCapture: next.activeCapture ?? undefined,
    paused: !!next.paused,
    profile: next.profile,
    canUndoClear: !!next.canUndoClear,
    hasPerfettoTrace: !!next.hasPerfettoTrace,
    frameCount: next.frameCount,
    logCount: next.logCount,
    errorCount: next.errorCount,
    latestFrame: next.latestFrame ?? undefined,
    latestCapture: next.latestCapture ?? undefined,
    latestErrorSeq: next.latestErrorSeq ?? undefined,
    bundleLoaded: !!next.bundleLoaded,
    symbolsLoaded: !!next.symbolsLoaded,
    reconnectAttempt: next.reconnectAttempt,
    reconnectedNewPid: !!next.reconnectedNewPid,
    tickMessage: next.message ?? "",
    rttMs: next.rttMs ?? undefined,
    jsHeapBytes: next.jsHeapBytes,
    networkCount: next.networkCount,
    activeNetCount: next.activeNetCount,
    picked: pickedNodeId && pickedSeq ? { nodeId: pickedNodeId, seq: pickedSeq } : undefined,
  };
}

export function createTickStore(nowFn: () => number = () => performance.now()) {
  const [ticks, setTicks] = store<TickState>({
    framesRev: 0,
    repaintsRev: 0,
    networkRev: 0,
    networkRecordsRev: 0,
    logsRev: 0,
    userLogsRev: 0,
    errorsRev: 0,
    runtimeRev: 0,
    resourcesRev: 0,
    auditsRev: 0,
    sessionRev: 0,
    targetsRev: 0,
    state: "idle",
    generation: "",
    targetId: undefined,
    inspectingSelf: false,
    activeCapture: undefined,
    paused: false,
    profile: "",
    canUndoClear: false,
    hasPerfettoTrace: false,
    frameCount: 0,
    logCount: 0,
    errorCount: 0,
    latestFrame: undefined,
    latestCapture: undefined,
    latestErrorSeq: undefined,
    bundleLoaded: false,
    symbolsLoaded: false,
    reconnectAttempt: 0,
    reconnectedNewPid: false,
    tickMessage: "",
    rttMs: undefined,
    jsHeapBytes: 0,
    networkCount: 0,
    activeNetCount: 0,
    picked: undefined,
  });

  const [hud, setHud] = store<HudState>({
    stats: undefined,
    frameCount: 0,
    logCount: 0,
    latestFrame: undefined,
    rttMs: undefined,
  });

  const selfLive = signal(false);
  const selfSnapshotFrozen = computed(
    () => ticks.state === "connected" && ticks.inspectingSelf && !selfLive(),
  );

  const ECHO_WINDOW_MS = 350;

  let lastTick: core.TickSummary | undefined;
  let lastCommittedTick: core.TickSummary | undefined;
  let committedUserFramesRev = 0;
  let committedUserLogsRev = 0;
  let acknowledgedTotalFrames = 0;
  let echoArmedAtMs: number | undefined;
  let lastHudMs = 0;
  let syncNextTick = false;

  function syncHud(next: core.TickSummary, now: number) {
    lastHudMs = now;
    setHud(
      reconcile({
        stats: next.stats,
        latestFrame: next.latestFrame ?? undefined,
        frameCount: next.frameCount,
        logCount: next.logCount,
        rttMs: next.rttMs ?? undefined,
      }),
    );
  }

  function commitTick(next: core.TickSummary, syncHudNow: boolean, now: number, armEcho: boolean) {
    setTicks(reconcile(normalizeTick(next)));
    lastCommittedTick = next;
    committedUserFramesRev = next.userFramesRev;
    committedUserLogsRev = next.userLogsRev;
    acknowledgedTotalFrames = next.totalFrames;
    echoArmedAtMs = armEcho ? now : undefined;
    if (syncHudNow) {
      syncHud(next, now);
    }
  }

  function commitNonFrameChannels(next: core.TickSummary, commitLogs: boolean) {
    const normalized = normalizeTick(next);
    const preserved = untracked(() => ({
      framesRev: ticks.framesRev,
      repaintsRev: ticks.repaintsRev,
      frameCount: ticks.frameCount,
      latestFrame: ticks.latestFrame,
      rttMs: ticks.rttMs,
      logsRev: ticks.logsRev,
      userLogsRev: ticks.userLogsRev,
      logCount: ticks.logCount,
      hudLogCount: hud.logCount,
    }));
    setTicks(
      reconcile({
        ...normalized,
        framesRev: preserved.framesRev,
        repaintsRev: preserved.repaintsRev,
        frameCount: preserved.frameCount,
        latestFrame: preserved.latestFrame,
        rttMs: preserved.rttMs,
        logsRev: commitLogs ? normalized.logsRev : preserved.logsRev,
        userLogsRev: commitLogs ? normalized.userLogsRev : preserved.userLogsRev,
        logCount: commitLogs ? normalized.logCount : preserved.logCount,
      }),
    );
    if (commitLogs) {
      committedUserLogsRev = next.userLogsRev;
      if (next.logCount !== preserved.hudLogCount) {
        setHud("logCount", next.logCount);
      }
    }
  }

  function refreshSnapshot() {
    if (!lastTick) return;
    syncNextTick = false;
    const now = nowFn();
    const frozen = lastTick.state === "connected" && !!lastTick.inspectingSelf && !selfLive();
    commitTick(lastTick, true, now, frozen);
  }

  function requestSnapshotSync() {
    syncNextTick = true;
  }

  function setSelfLive(enabled: boolean) {
    if (selfLive() === enabled) return;
    selfLive.set(enabled);
    if (enabled) refreshSnapshot();
  }

  function push(next: core.TickSummary) {
    const previous = lastCommittedTick;
    if (previous && next.generation !== previous.generation && selfLive()) {
      selfLive.set(false);
    }

    lastTick = next;
    const now = nowFn();
    const frozen = next.state === "connected" && !!next.inspectingSelf && !selfLive();
    const prevFrameCount = previous?.frameCount ?? 0;
    const firstFrames = prevFrameCount === 0 && next.frameCount > 0;
    const cleared = next.frameCount < prevFrameCount;
    const discreteChange =
      !previous ||
      next.state !== previous.state ||
      !!next.paused !== !!previous.paused ||
      next.generation !== previous.generation ||
      (next.targetId ?? undefined) !== (previous.targetId ?? undefined) ||
      !!next.inspectingSelf !== !!previous.inspectingSelf ||
      (next.activeCapture ?? undefined) !== (previous.activeCapture ?? undefined) ||
      (next.latestCapture ?? undefined) !== (previous.latestCapture ?? undefined) ||
      !!next.hasPerfettoTrace !== !!previous.hasPerfettoTrace ||
      !!next.canUndoClear !== !!previous.canUndoClear ||
      !!next.bundleLoaded !== !!previous.bundleLoaded ||
      !!next.symbolsLoaded !== !!previous.symbolsLoaded ||
      next.errorCount !== previous.errorCount ||
      next.profile !== previous.profile ||
      (next.message ?? "") !== (previous.message ?? "") ||
      !!next.reconnectedNewPid !== !!previous.reconnectedNewPid ||
      (next.pickedNodeId ?? undefined) !== (previous.pickedNodeId ?? undefined) ||
      (next.pickedSeq ?? undefined) !== (previous.pickedSeq ?? undefined);

    const userActivity = previous != null && next.userFramesRev !== committedUserFramesRev;
    const userLogActivity = previous != null && next.userLogsRev !== committedUserLogsRev;

    if (frozen && !discreteChange && !firstFrames && !cleared && !syncNextTick) {
      const deltaNewFrames = Math.max(0, next.totalFrames - acknowledgedTotalFrames);
      const nonFrameChanged =
        userLogActivity ||
        untracked(
          () =>
            next.errorsRev !== ticks.errorsRev ||
            next.networkRecordsRev !== ticks.networkRecordsRev ||
            next.runtimeRev !== ticks.runtimeRev ||
            next.resourcesRev !== ticks.resourcesRev,
        );
      const echoActive = echoArmedAtMs !== undefined && now - echoArmedAtMs < ECHO_WINDOW_MS;
      if (echoArmedAtMs !== undefined && !echoActive) {
        echoArmedAtMs = undefined;
      }

      if (deltaNewFrames === 0) {
        // Pure timer / RTT / window-aging / backfill tick without any new rendered frames.
        // In frozen self-inspection, routine engine diagnostic logs stay stored in the ring
        // without waking ConsoleDrawer unless real user/application logs arrived.
        commitNonFrameChannels(next, userLogActivity);
        return;
      }

      if (echoActive && deltaNewFrames === 1 && !userActivity && !nonFrameChanged) {
        // Consume the single self-echo frame caused by our own previous frame-UI commit
        // without waking ConsoleDrawer for its routine diagnostic logs.
        echoArmedAtMs = undefined;
        acknowledgedTotalFrames = next.totalFrames;
        commitNonFrameChannels(next, false);
        return;
      }
    }

    const wasRequested = syncNextTick;
    syncNextTick = false;
    const shouldSyncHud =
      wasRequested ||
      firstFrames ||
      cleared ||
      discreteChange ||
      lastHudMs === 0 ||
      (frozen && now - lastHudMs >= 500) ||
      (!frozen && now - lastHudMs >= 1000);
    commitTick(next, shouldSyncHud, now, frozen);
  }

  return {
    push,
    frame: () => ticks.framesRev,
    repaint: () => ticks.repaintsRev,
    network: () => ticks.networkRev,
    networkRecords: () => ticks.networkRecordsRev,
    log: () => ticks.logsRev,
    error: () => ticks.errorsRev,
    runtime: () => ticks.runtimeRev,
    resource: () => ticks.resourcesRev,
    audit: () => ticks.auditsRev,
    sessionRev: () => ticks.sessionRev,
    targetsRev: () => ticks.targetsRev,
    state: () => ticks.state,
    generation: () => ticks.generation,
    targetId: () => ticks.targetId,
    inspectingSelf: () => ticks.inspectingSelf,
    selfLive,
    setSelfLive,
    selfSnapshotFrozen,
    refreshSnapshot,
    requestSnapshotSync,
    activeCapture: () => ticks.activeCapture,
    paused: () => ticks.paused,
    profile: () => ticks.profile,
    canUndoClear: () => ticks.canUndoClear,
    hasPerfettoTrace: () => ticks.hasPerfettoTrace,
    frameCount: () => ticks.frameCount,
    logCount: () => ticks.logCount,
    errorCount: () => ticks.errorCount,
    latestFrame: () => ticks.latestFrame,
    latestCapture: () => ticks.latestCapture,
    latestErrorSeq: () => ticks.latestErrorSeq,
    bundleLoaded: () => ticks.bundleLoaded,
    symbolsLoaded: () => ticks.symbolsLoaded,
    reconnectAttempt: () => ticks.reconnectAttempt,
    reconnectedNewPid: () => ticks.reconnectedNewPid,
    tickMessage: () => ticks.tickMessage,
    rttMs: () => ticks.rttMs,
    jsHeapBytes: () => ticks.jsHeapBytes,
    networkCount: () => ticks.networkCount,
    activeNetCount: () => ticks.activeNetCount,
    picked: () => ticks.picked,
    hudStats: () => hud.stats,
    hudFrameCount: () => hud.frameCount,
    hudLogCount: () => hud.logCount,
    hudLatestFrame: () => hud.latestFrame,
    hudRttMs: () => hud.rttMs,
    flushHud: () => { if (lastTick && !selfSnapshotFrozen()) syncHud(lastTick, nowFn()); },
  };
}

export function streamTicks(onError: (error: unknown) => void) {
  const { push, ...accessors } = createTickStore();

  const cancel = new AbortController();
  const reader = core.watchTicks(cancel.signal).getReader();
  // The native stream index holds a weak reference. Keep the reader rooted
  // for the lifetime of the workspace, including while read() is pending.
  cleanup(() => {
    cancel.abort();
    void reader.cancel().catch(() => {});
  });
  async function consume() {
    try {
      while (!cancel.signal.aborted) {
        const update = await reader.read();
        if (update.done) break;
        push(update.value);
      }
    } finally {
      reader.releaseLock();
    }
  }
  void consume().catch(error => { if (!cancel.signal.aborted) onError(error); });

  return accessors;
}

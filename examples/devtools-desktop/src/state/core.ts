import { cleanup, signal } from "impasto";
import * as core from "@app/devtools-core";

export function streamTicks(onError: (error: unknown) => void) {
  const frame = signal(0);
  const repaint = signal(0);
  const network = signal(0);
  const networkRecords = signal(0);
  const log = signal(0);
  const error = signal(0);
  const runtime = signal(0);
  const resource = signal(0);
  const audit = signal(0);
  const sessionRev = signal(0);
  const targetsRev = signal(0);

  const state = signal("idle");
  const generation = signal("");
  const targetId = signal<string | undefined>(undefined);
  const inspectingSelf = signal(false);
  const activeCapture = signal<string | undefined>(undefined);
  const paused = signal(false);
  const profile = signal("counters");
  const frameCount = signal(0);
  const logCount = signal(0);
  const errorCount = signal(0);
  const latestFrame = signal<string | undefined>(undefined);
  const latestCapture = signal<string | undefined>(undefined);
  const latestErrorSeq = signal<string | undefined>(undefined);
  const bundleLoaded = signal(false);
  const symbolsLoaded = signal(false);
  const reconnectAttempt = signal(0);
  const reconnectedNewPid = signal(false);
  const tickMessage = signal("");
  const rttMs = signal<number | undefined>(undefined);
  const jsHeapBytes = signal(0);
  const networkCount = signal(0);
  const activeNetCount = signal(0);
  const picked = signal<{ nodeId: string; seq: string } | undefined>(undefined);

  const hudStats = signal<core.FrameStats | undefined>(undefined);
  const hudFrameCount = signal(0);
  const hudLogCount = signal(0);
  const hudLatestFrame = signal<string | undefined>(undefined);
  const hudRttMs = signal<number | undefined>(undefined);

  let lastTick: core.TickSummary | undefined;
  let lastHudMs = 0;
  const prevHud = {
    frameCount: 0,
    logCount: 0,
    latestFrame: undefined as string | undefined,
    rttMs: undefined as number | undefined,
  };
  const prev = {
    state: "idle",
    generation: "",
    targetId: undefined as string | undefined,
    inspectingSelf: false,
    activeCapture: undefined as string | undefined,
    paused: false,
    profile: "counters",
    frameCount: 0,
    logCount: 0,
    errorCount: 0,
    latestFrame: undefined as string | undefined,
    latestCapture: undefined as string | undefined,
    latestErrorSeq: undefined as string | undefined,
    bundleLoaded: false,
    symbolsLoaded: false,
    reconnectAttempt: 0,
    reconnectedNewPid: false,
    message: "",
    rttMs: undefined as number | undefined,
    jsHeapBytes: 0,
    networkCount: 0,
    activeNetCount: 0,
    pickedNodeId: undefined as string | undefined,
    pickedSeq: undefined as string | undefined,
    framesRev: 0,
    repaintsRev: 0,
    networkRev: 0,
    networkRecordsRev: 0,
    logsRev: 0,
    errorsRev: 0,
    runtimeRev: 0,
    resourcesRev: 0,
    auditsRev: 0,
    sessionRev: 0,
    targetsRev: 0,
  };

  function syncHud(next: core.TickSummary, now: number) {
    lastHudMs = now;
    hudStats.set(next.stats);
    const nextLatest = next.latestFrame ?? undefined;
    if (nextLatest !== prevHud.latestFrame) {
      prevHud.latestFrame = nextLatest;
      hudLatestFrame.set(nextLatest);
    }
    if (next.frameCount !== prevHud.frameCount) {
      prevHud.frameCount = next.frameCount;
      hudFrameCount.set(next.frameCount);
    }
    if (next.logCount !== prevHud.logCount) {
      prevHud.logCount = next.logCount;
      hudLogCount.set(next.logCount);
    }
    const nextRtt = next.rttMs ?? undefined;
    if (nextRtt !== prevHud.rttMs) {
      prevHud.rttMs = nextRtt;
      hudRttMs.set(nextRtt);
    }
  }

  function push(next: core.TickSummary) {
    const nextTargetId = next.targetId ?? undefined;
    const nextActiveCapture = next.activeCapture ?? undefined;
    const nextLatestFrame = next.latestFrame ?? undefined;
    const nextLatestCapture = next.latestCapture ?? undefined;
    const nextLatestErrorSeq = next.latestErrorSeq ?? undefined;
    const nextMessage = next.message ?? "";
    const nextRttMs = next.rttMs ?? undefined;
    const nextPaused = !!next.paused;
    const nextInspectingSelf = !!next.inspectingSelf;
    const nextReconnectedNewPid = !!next.reconnectedNewPid;
    const nextBundleLoaded = !!next.bundleLoaded;
    const nextSymbolsLoaded = !!next.symbolsLoaded;
    const nextPickedNodeId = next.pickedNodeId ?? undefined;
    const nextPickedSeq = next.pickedSeq ?? undefined;

    const prevFrameCount = prev.frameCount;
    const discreteChange =
      next.state !== prev.state ||
      nextPaused !== prev.paused ||
      next.generation !== prev.generation ||
      nextTargetId !== prev.targetId ||
      nextActiveCapture !== prev.activeCapture ||
      next.errorCount !== prev.errorCount ||
      next.profile !== prev.profile ||
      nextMessage !== prev.message ||
      nextReconnectedNewPid !== prev.reconnectedNewPid;

    if (next.framesRev !== prev.framesRev) { prev.framesRev = next.framesRev; frame.set(next.framesRev); }
    if (next.repaintsRev !== prev.repaintsRev) { prev.repaintsRev = next.repaintsRev; repaint.set(next.repaintsRev); }
    if (next.networkRev !== prev.networkRev) { prev.networkRev = next.networkRev; network.set(next.networkRev); }
    if (next.networkRecordsRev !== prev.networkRecordsRev) { prev.networkRecordsRev = next.networkRecordsRev; networkRecords.set(next.networkRecordsRev); }
    if (next.logsRev !== prev.logsRev) { prev.logsRev = next.logsRev; log.set(next.logsRev); }
    if (next.errorsRev !== prev.errorsRev) { prev.errorsRev = next.errorsRev; error.set(next.errorsRev); }
    if (next.runtimeRev !== prev.runtimeRev) { prev.runtimeRev = next.runtimeRev; runtime.set(next.runtimeRev); }
    if (next.resourcesRev !== prev.resourcesRev) { prev.resourcesRev = next.resourcesRev; resource.set(next.resourcesRev); }
    if (next.auditsRev !== prev.auditsRev) { prev.auditsRev = next.auditsRev; audit.set(next.auditsRev); }
    if (next.sessionRev !== prev.sessionRev) { prev.sessionRev = next.sessionRev; sessionRev.set(next.sessionRev); }
    if (next.targetsRev !== prev.targetsRev) { prev.targetsRev = next.targetsRev; targetsRev.set(next.targetsRev); }

    if (next.state !== prev.state) { prev.state = next.state; state.set(next.state); }
    if (next.generation !== prev.generation) { prev.generation = next.generation; generation.set(next.generation); }
    if (nextTargetId !== prev.targetId) { prev.targetId = nextTargetId; targetId.set(nextTargetId); }
    if (nextInspectingSelf !== prev.inspectingSelf) { prev.inspectingSelf = nextInspectingSelf; inspectingSelf.set(nextInspectingSelf); }
    if (nextActiveCapture !== prev.activeCapture) { prev.activeCapture = nextActiveCapture; activeCapture.set(nextActiveCapture); }
    if (nextPaused !== prev.paused) { prev.paused = nextPaused; paused.set(nextPaused); }
    if (next.profile !== prev.profile) { prev.profile = next.profile; profile.set(next.profile); }
    if (next.frameCount !== prev.frameCount) { prev.frameCount = next.frameCount; frameCount.set(next.frameCount); }
    if (next.logCount !== prev.logCount) { prev.logCount = next.logCount; logCount.set(next.logCount); }
    if (next.errorCount !== prev.errorCount) { prev.errorCount = next.errorCount; errorCount.set(next.errorCount); }
    if (nextLatestFrame !== prev.latestFrame) { prev.latestFrame = nextLatestFrame; latestFrame.set(nextLatestFrame); }
    if (nextLatestCapture !== prev.latestCapture) { prev.latestCapture = nextLatestCapture; latestCapture.set(nextLatestCapture); }
    if (nextLatestErrorSeq !== prev.latestErrorSeq) { prev.latestErrorSeq = nextLatestErrorSeq; latestErrorSeq.set(nextLatestErrorSeq); }
    if (nextBundleLoaded !== prev.bundleLoaded) { prev.bundleLoaded = nextBundleLoaded; bundleLoaded.set(nextBundleLoaded); }
    if (nextSymbolsLoaded !== prev.symbolsLoaded) { prev.symbolsLoaded = nextSymbolsLoaded; symbolsLoaded.set(nextSymbolsLoaded); }
    if (next.reconnectAttempt !== prev.reconnectAttempt) { prev.reconnectAttempt = next.reconnectAttempt; reconnectAttempt.set(next.reconnectAttempt); }
    if (nextReconnectedNewPid !== prev.reconnectedNewPid) { prev.reconnectedNewPid = nextReconnectedNewPid; reconnectedNewPid.set(nextReconnectedNewPid); }
    if (nextMessage !== prev.message) { prev.message = nextMessage; tickMessage.set(nextMessage); }
    if (nextRttMs !== prev.rttMs) { prev.rttMs = nextRttMs; rttMs.set(nextRttMs); }
    if (next.jsHeapBytes !== prev.jsHeapBytes) { prev.jsHeapBytes = next.jsHeapBytes; jsHeapBytes.set(next.jsHeapBytes); }
    if (next.networkCount !== prev.networkCount) { prev.networkCount = next.networkCount; networkCount.set(next.networkCount); }
    if (next.activeNetCount !== prev.activeNetCount) { prev.activeNetCount = next.activeNetCount; activeNetCount.set(next.activeNetCount); }
    if (nextPickedNodeId !== prev.pickedNodeId || nextPickedSeq !== prev.pickedSeq) {
      prev.pickedNodeId = nextPickedNodeId;
      prev.pickedSeq = nextPickedSeq;
      picked.set(nextPickedNodeId && nextPickedSeq ? { nodeId: nextPickedNodeId, seq: nextPickedSeq } : undefined);
    }

    lastTick = next;
    const now = Date.now();
    const firstFrames = prevFrameCount === 0 && next.frameCount > 0;
    const cleared = next.frameCount < prevFrameCount;
    if (firstFrames || cleared || discreteChange || lastHudMs === 0 || now - lastHudMs >= 1000) {
      syncHud(next, now);
    }
  }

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

  return {
    frame, repaint, network, networkRecords, log, error, runtime, resource, audit, sessionRev, targetsRev,
    state, generation, targetId, inspectingSelf, activeCapture, paused, profile,
    frameCount, logCount, errorCount, latestFrame, latestCapture, latestErrorSeq,
    bundleLoaded, symbolsLoaded, reconnectAttempt, reconnectedNewPid, tickMessage, rttMs,
    jsHeapBytes, networkCount, activeNetCount, picked,
    hudStats, hudFrameCount, hudLogCount, hudLatestFrame, hudRttMs,
    flushHud: () => { if (lastTick) syncHud(lastTick, Date.now()); },
  };
}

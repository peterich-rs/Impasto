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

  function syncHud(next: core.TickSummary, now: number) {
    lastHudMs = now;
    hudStats.set(next.stats);
    hudLatestFrame.set(next.latestFrame ?? undefined);
    hudFrameCount.set(next.frameCount);
    hudLogCount.set(next.logCount);
    hudRttMs.set(next.rttMs ?? undefined);
  }

  function push(next: core.TickSummary) {
    const previous = lastTick;
    const nextTargetId = next.targetId ?? undefined;
    const nextActiveCapture = next.activeCapture ?? undefined;
    const nextMessage = next.message ?? "";
    const nextPaused = !!next.paused;
    const nextReconnectedNewPid = !!next.reconnectedNewPid;
    const nextPickedNodeId = next.pickedNodeId ?? undefined;
    const nextPickedSeq = next.pickedSeq ?? undefined;

    const prevFrameCount = previous?.frameCount ?? 0;
    const discreteChange =
      !previous ||
      next.state !== previous.state ||
      nextPaused !== !!previous.paused ||
      next.generation !== previous.generation ||
      nextTargetId !== (previous.targetId ?? undefined) ||
      nextActiveCapture !== (previous.activeCapture ?? undefined) ||
      next.errorCount !== previous.errorCount ||
      next.profile !== previous.profile ||
      nextMessage !== (previous.message ?? "") ||
      nextReconnectedNewPid !== !!previous.reconnectedNewPid;

    frame.set(next.framesRev);
    repaint.set(next.repaintsRev);
    network.set(next.networkRev);
    networkRecords.set(next.networkRecordsRev);
    log.set(next.logsRev);
    error.set(next.errorsRev);
    runtime.set(next.runtimeRev);
    resource.set(next.resourcesRev);
    audit.set(next.auditsRev);
    sessionRev.set(next.sessionRev);
    targetsRev.set(next.targetsRev);

    state.set(next.state);
    generation.set(next.generation);
    targetId.set(nextTargetId);
    inspectingSelf.set(!!next.inspectingSelf);
    activeCapture.set(nextActiveCapture);
    paused.set(nextPaused);
    profile.set(next.profile);
    frameCount.set(next.frameCount);
    logCount.set(next.logCount);
    errorCount.set(next.errorCount);
    latestFrame.set(next.latestFrame ?? undefined);
    latestCapture.set(next.latestCapture ?? undefined);
    latestErrorSeq.set(next.latestErrorSeq ?? undefined);
    bundleLoaded.set(!!next.bundleLoaded);
    symbolsLoaded.set(!!next.symbolsLoaded);
    reconnectAttempt.set(next.reconnectAttempt);
    reconnectedNewPid.set(nextReconnectedNewPid);
    tickMessage.set(nextMessage);
    rttMs.set(next.rttMs ?? undefined);
    jsHeapBytes.set(next.jsHeapBytes);
    networkCount.set(next.networkCount);
    activeNetCount.set(next.activeNetCount);
    if (
      nextPickedNodeId !== (previous?.pickedNodeId ?? undefined) ||
      nextPickedSeq !== (previous?.pickedSeq ?? undefined)
    ) {
      picked.set(nextPickedNodeId && nextPickedSeq ? { nodeId: nextPickedNodeId, seq: nextPickedSeq } : undefined);
    }

    lastTick = next;
    const now = performance.now();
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
    flushHud: () => { if (lastTick) syncHud(lastTick, performance.now()); },
  };
}

import { effect, flush } from "impasto";
import { assert, test } from "impasto:test";
import type * as core from "@app/devtools-core";
import { createTickStore } from "./core";

function makeStats(overrides: Partial<core.FrameStats> = {}): core.FrameStats {
  return {
    count: 10,
    onTimeCount: 10,
    presentedCount: 10,
    failedPresentCount: 0,
    idle: false,
    budgetMs: 16.67,
    meanMs: 5.0,
    p50Ms: 4.5,
    p95Ms: 8.2,
    maxMs: 9.1,
    p95E2eMs: 10.0,
    jankCount: 0,
    uiJankCount: 0,
    rasterJankCount: 0,
    gpuJankCount: 0,
    droppedFrames: 0,
    hitchMs: 0,
    hitchMsPerSec: 0,
    onTimePct: 100,
    compositorPct: 20,
    presentRateHz: 60,
    burstFps: undefined,
    wakeCount: 0,
    worstFrameId: "10",
    ...overrides,
  };
}

function makeTick(overrides: Partial<core.TickSummary> = {}): core.TickSummary {
  return {
    state: "connected",
    generation: "gen-1",
    targetId: "app-1",
    inspectingSelf: false,
    activeCapture: undefined,
    paused: false,
    profile: "counters",
    canUndoClear: false,
    hasPerfettoTrace: false,
    framesRev: 1,
    userFramesRev: 1,
    totalFrames: 10,
    repaintsRev: 0,
    networkRev: 0,
    networkRecordsRev: 0,
    logsRev: 0,
    userLogsRev: overrides.userLogsRev ?? overrides.logsRev ?? 0,
    errorsRev: 0,
    runtimeRev: 0,
    resourcesRev: 0,
    auditsRev: 0,
    sessionRev: 1,
    targetsRev: 1,
    frameCount: 10,
    logCount: 0,
    errorCount: 0,
    auditCount: 0,
    latestFrame: "10",
    latestCapture: undefined,
    latestErrorSeq: undefined,
    bundleLoaded: false,
    symbolsLoaded: false,
    reconnectAttempt: 0,
    reconnectedNewPid: false,
    message: "",
    rttMs: 1.5,
    jsHeapBytes: 1024,
    networkCount: 0,
    activeNetCount: 0,
    pickedNodeId: undefined,
    pickedSeq: undefined,
    stats: makeStats(),
    ...overrides,
  };
}

test("createTickStore reconciles ticks and FrameStats at leaf granularity", () => {
  let now = 1000;
  const ticks = createTickStore(() => now);
  const runs = {
    state: 0,
    frameCount: 0,
    statsCount: 0,
    statsP95: 0,
    statsDropped: 0,
  };

  effect(() => {
    ticks.state();
    runs.state++;
  });
  effect(() => {
    ticks.frameCount();
    runs.frameCount++;
  });
  effect(() => {
    ticks.hudStats()?.count;
    runs.statsCount++;
  });
  effect(() => {
    ticks.hudStats()?.p95Ms;
    runs.statsP95++;
  });
  effect(() => {
    ticks.hudStats()?.droppedFrames;
    runs.statsDropped++;
  });

  // First tick populates state and HUD, then flush establishes initial subscriptions.
  flush(() => ticks.push(makeTick()));
  assert.deepEqual(runs, {
    state: 1,
    frameCount: 1,
    statsCount: 1,
    statsP95: 1,
    statsDropped: 1,
  });

  // Next 1Hz HUD tick changes only frameCount & stats.count (p95Ms & droppedFrames unchanged).
  now += 1500;
  flush(() =>
    ticks.push(
      makeTick({
        framesRev: 2,
        frameCount: 20,
        latestFrame: "20",
        stats: makeStats({ count: 20, presentRateHz: 120 }),
      }),
    ),
  );

  assert.equal(runs.state, 1, "unchanged state must not re-run");
  assert.equal(runs.frameCount, 2, "frameCount must update");
  assert.equal(runs.statsCount, 2, "changed FrameStats.count must update");
  assert.equal(runs.statsP95, 1, "unchanged FrameStats.p95Ms must not re-run");
  assert.equal(runs.statsDropped, 1, "unchanged FrameStats.droppedFrames must not re-run");
});

test("createTickStore suppresses only single self-echo frames while keeping scrolling logs and animations live", () => {
  let now = 1000;
  const ticks = createTickStore(() => now);
  const runs = {
    frame: 0,
    latest: 0,
    hud: 0,
    targets: 0,
    logs: 0,
    network: 0,
    runtime: 0,
    audits: 0,
  };

  effect(() => {
    ticks.frame();
    runs.frame++;
  });
  effect(() => {
    ticks.latestFrame();
    runs.latest++;
  });
  effect(() => {
    ticks.hudFrameCount();
    runs.hud++;
  });
  effect(() => {
    ticks.targetsRev();
    runs.targets++;
  });
  effect(() => {
    ticks.log();
    runs.logs++;
  });
  effect(() => {
    ticks.networkRecords();
    runs.network++;
  });
  effect(() => {
    ticks.runtime();
    runs.runtime++;
  });
  effect(() => {
    ticks.audit();
    runs.audits++;
  });

  // Initial attach to self with 0 frames, then initial frames arrive -> commits and arms 1-frame echo window.
  flush(() =>
    ticks.push(
      makeTick({
        inspectingSelf: true,
        framesRev: 1,
        userFramesRev: 1,
        totalFrames: 0,
        frameCount: 0,
        latestFrame: undefined,
        targetsRev: 1,
        stats: makeStats({ count: 0 }),
      }),
    ),
  );
  assert.equal(ticks.selfSnapshotFrozen(), true);

  now += 100;
  flush(() =>
    ticks.push(
      makeTick({
        inspectingSelf: true,
        framesRev: 2,
        userFramesRev: 1,
        totalFrames: 5,
        frameCount: 5,
        latestFrame: "5",
        targetsRev: 1,
        stats: makeStats({ count: 5 }),
      }),
    ),
  );
  assert.equal(ticks.frameCount(), 5);
  assert.equal(ticks.hudFrameCount(), 5);

  const baselineRuns = { ...runs };

  // 100ms later: single self-echo frame (delta=1, no input, no non-frame change) is consumed and suppressed.
  now += 100;
  flush(() =>
    ticks.push(
      makeTick({
        inspectingSelf: true,
        framesRev: 3,
        userFramesRev: 1,
        totalFrames: 6,
        frameCount: 6,
        latestFrame: "6",
        targetsRev: 2,
        stats: makeStats({ count: 6 }),
      }),
    ),
  );
  assert.equal(ticks.frameCount(), 5, "single self-echo frame right after commit must be suppressed");
  assert.equal(ticks.latestFrame(), "5");
  assert.equal(runs.frame, baselineRuns.frame);
  assert.equal(runs.latest, baselineRuns.latest);
  assert.equal(runs.hud, baselineRuns.hud);
  assert.equal(runs.targets, baselineRuns.targets + 1, "target discovery updates must still pass through");

  // Pure non-frame / RTT / window-aging tick with delta=0 keeps frame UI quiet while updating non-frame channels.
  now += 1000;
  flush(() =>
    ticks.push(
      makeTick({
        inspectingSelf: true,
        framesRev: 3,
        userFramesRev: 1,
        totalFrames: 6,
        frameCount: 6,
        latestFrame: "6",
        rttMs: 4.5,
        targetsRev: 2,
        logsRev: 2,
        logCount: 4,
        networkRev: 2,
        networkRecordsRev: 2,
        networkCount: 3,
        runtimeRev: 2,
        jsHeapBytes: 2048,
        auditsRev: 2,
        stats: makeStats({ count: 6 }),
      }),
    ),
  );
  assert.equal(ticks.frameCount(), 5, "delta=0 tick must not trigger frame updates");
  assert.equal(runs.logs, baselineRuns.logs + 1);
  assert.equal(ticks.hudLogCount(), 4);
  assert.equal(runs.network, baselineRuns.network + 1);
  assert.equal(runs.runtime, baselineRuns.runtime + 1);
  assert.equal(runs.audits, baselineRuns.audits + 1);

  // Real non-input frame (e.g., scrolling log / timer render) after echo was consumed updates Frames LIVE.
  now += 100;
  flush(() =>
    ticks.push(
      makeTick({
        inspectingSelf: true,
        framesRev: 4,
        userFramesRev: 1,
        totalFrames: 7,
        frameCount: 7,
        latestFrame: "7",
        targetsRev: 2,
        logsRev: 2,
        logCount: 4,
        networkRev: 2,
        networkRecordsRev: 2,
        networkCount: 3,
        runtimeRev: 2,
        jsHeapBytes: 2048,
        auditsRev: 2,
        stats: makeStats({ count: 7 }),
      }),
    ),
  );
  assert.equal(ticks.frameCount(), 7, "non-input frame from scrolling log must update Frames live");
  assert.equal(ticks.latestFrame(), "7");
  assert.equal(ticks.hudFrameCount(), 7);

  // Multi-frame animation burst without mouse input (delta=3 > 1) updates LIVE even within echo window.
  now += 100;
  flush(() =>
    ticks.push(
      makeTick({
        inspectingSelf: true,
        framesRev: 5,
        userFramesRev: 1,
        totalFrames: 10,
        frameCount: 10,
        latestFrame: "10",
        targetsRev: 2,
        logsRev: 2,
        logCount: 4,
        networkRev: 2,
        networkRecordsRev: 2,
        networkCount: 3,
        runtimeRev: 2,
        jsHeapBytes: 2048,
        auditsRev: 2,
        stats: makeStats({ count: 10 }),
      }),
    ),
  );
  assert.equal(ticks.frameCount(), 10, "multi-frame animation burst must update live");
  assert.equal(ticks.latestFrame(), "10");

  // Once the burst stops, the single trailing echo frame (delta=1 within echo window) is suppressed.
  now += 100;
  flush(() =>
    ticks.push(
      makeTick({
        inspectingSelf: true,
        framesRev: 6,
        userFramesRev: 1,
        totalFrames: 11,
        frameCount: 11,
        latestFrame: "11",
        targetsRev: 2,
        logsRev: 2,
        logCount: 4,
        networkRev: 2,
        networkRecordsRev: 2,
        networkCount: 3,
        runtimeRev: 2,
        jsHeapBytes: 2048,
        auditsRev: 2,
        stats: makeStats({ count: 11 }),
      }),
    ),
  );
  assert.equal(ticks.frameCount(), 10, "single trailing echo after burst must be suppressed");

  // Manual refresh commits the suppressed echo frame if desired.
  now += 100;
  flush(() => ticks.refreshSnapshot());
  assert.equal(ticks.frameCount(), 11);
  assert.equal(ticks.latestFrame(), "11");

  // Opting into unfiltered streaming commits even single echo frames; generation switch resets back.
  flush(() => ticks.setSelfLive(true));
  assert.equal(ticks.selfSnapshotFrozen(), false);
  now += 100;
  flush(() =>
    ticks.push(
      makeTick({
        inspectingSelf: true,
        framesRev: 7,
        userFramesRev: 1,
        totalFrames: 12,
        frameCount: 12,
        latestFrame: "12",
        targetsRev: 2,
        stats: makeStats({ count: 12 }),
      }),
    ),
  );
  assert.equal(ticks.frameCount(), 12);

  now += 100;
  flush(() =>
    ticks.push(
      makeTick({
        generation: "gen-2",
        inspectingSelf: true,
        framesRev: 1,
        userFramesRev: 1,
        totalFrames: 1,
        frameCount: 1,
        latestFrame: "1",
        targetsRev: 2,
        stats: makeStats({ count: 1 }),
      }),
    ),
  );
  assert.equal(ticks.selfSnapshotFrozen(), true, "new session generation must default back to echo suppression");
});

test("createTickStore suppresses self-echo feedback loop when routine engine diagnostic logs accompany frames", () => {
  let now = 1000;
  const ticks = createTickStore(() => now);
  const runs = { frame: 0, latest: 0, logs: 0, hudLogs: 0 };

  effect(() => {
    ticks.frame();
    runs.frame++;
  });
  effect(() => {
    ticks.latestFrame();
    runs.latest++;
  });
  effect(() => {
    ticks.log();
    runs.logs++;
  });
  effect(() => {
    ticks.hudLogCount();
    runs.hudLogs++;
  });

  // Initial frames arrive while self-inspecting.
  flush(() =>
    ticks.push(
      makeTick({
        inspectingSelf: true,
        framesRev: 1,
        userFramesRev: 1,
        totalFrames: 5,
        frameCount: 5,
        latestFrame: "5",
        logsRev: 1,
        userLogsRev: 1,
        logCount: 10,
      }),
    ),
  );
  const baseline = { ...runs };

  // 100ms later: single self-echo frame arrives accompanied by ~10 routine engine DEBUG logs
  // (logsRev increments, userLogsRev stays unchanged, auditsRev may also change).
  now += 100;
  flush(() =>
    ticks.push(
      makeTick({
        inspectingSelf: true,
        framesRev: 2,
        userFramesRev: 1,
        totalFrames: 6,
        frameCount: 6,
        latestFrame: "6",
        logsRev: 2,
        userLogsRev: 1,
        logCount: 20,
        auditsRev: 2,
      }),
    ),
  );
  assert.equal(runs.frame, baseline.frame, "echo frame with routine diagnostic logs must be suppressed");
  assert.equal(runs.latest, baseline.latest);
  assert.equal(runs.logs, baseline.logs, "ConsoleDrawer must not wake for routine self-diagnostic logs");
  assert.equal(runs.hudLogs, baseline.hudLogs, "HUD logCount must not wake for routine self-diagnostic logs");

  // Subsequent ticks with only trailing diagnostic logs (delta=0) keep UI completely quiescent.
  for (let i = 0; i < 10; i++) {
    now += 100;
    flush(() =>
      ticks.push(
        makeTick({
          inspectingSelf: true,
          framesRev: 2,
          userFramesRev: 1,
          totalFrames: 6,
          frameCount: 6,
          latestFrame: "6",
          logsRev: 3 + i,
          userLogsRev: 1,
          logCount: 30 + i * 10,
        }),
      ),
    );
  }
  assert.equal(runs.frame, baseline.frame);
  assert.equal(runs.logs, baseline.logs);
  assert.equal(runs.hudLogs, baseline.hudLogs);

  // A real user/application log (userLogsRev increments) wakes Console immediately.
  now += 100;
  flush(() =>
    ticks.push(
      makeTick({
        inspectingSelf: true,
        framesRev: 2,
        userFramesRev: 1,
        totalFrames: 6,
        frameCount: 6,
        latestFrame: "6",
        logsRev: 15,
        userLogsRev: 2,
        logCount: 150,
      }),
    ),
  );
  assert.equal(runs.frame, baseline.frame, "delta=0 user log does not wake frame UI");
  assert.equal(runs.logs, baseline.logs + 1, "real user log must wake ConsoleDrawer immediately");
  assert.equal(runs.hudLogs, baseline.hudLogs + 1);
  assert.equal(ticks.hudLogCount(), 150);

  // Manual refreshSnapshot surfaces any previously buffered frames & diagnostic logs.
  now += 100;
  flush(() => ticks.refreshSnapshot());
  assert.equal(ticks.frameCount(), 6);
  assert.equal(ticks.latestFrame(), "6");
});

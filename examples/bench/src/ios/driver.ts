import { windowMetrics } from "impasto";
import { getTargetRect } from "./gestures";
import { FULL_JOURNEY } from "./journey";
import type { BenchStore } from "./store";
import type { InputScriptStep, RunConfig } from "./types";

/** Lower-bound replay duration (ms) of a host input sequence so `settleMs` starts after completion. */
function inputDurationMs(input: InputScriptStep["input"]): number {
  switch (input.kind) {
    case "tap":
      return 40;
    case "text":
      return 20;
    case "wheel": {
      const interval = Math.max(1, input.intervalMs ?? 16);
      const base = Math.max(1, input.steps ?? 1) * interval + (input.phased ? 24 : 0);
      const momentum =
        input.phased && input.momentum
          ? Math.max(1, input.momentumSteps ?? 14) * 16 + 32
          : 0;
      return base + momentum;
    }
    case "drag": {
      let maxMs = 0;
      for (const s of input.samples) {
        if (s.elapsedMs > maxMs) maxMs = s.elapsedMs;
      }
      return maxMs + 24;
    }
    default:
      return 40;
  }
}

/** Parses `impasto://bench/run?stress=...&seed=...&minDurationMs=...&stallProbeMs=...`. */
export function parseBenchmarkUrl(url: string | null | undefined): RunConfig {
  const base: RunConfig = {
    stress: "standard",
    seed: 42,
    minDurationMs: 0,
    startupStallMs: 0,
    stallProbeMs: 0,
    benchmarkMode: false,
  };
  if (!url || !url.includes("bench/run")) return base;
  const qIdx = url.indexOf("?");
  const params = new Map<string, string>();
  if (qIdx >= 0) {
    for (const part of url.slice(qIdx + 1).split("&")) {
      const [k, v] = part.split("=");
      if (k) params.set(decodeURIComponent(k), decodeURIComponent(v ?? ""));
    }
  }
  const stress = params.get("stress") === "heavy" ? "heavy" : "standard";
  const seed = Number(params.get("seed") ?? 42);
  const minDurationMs = Math.max(0, Number(params.get("minDurationMs") ?? 0));
  const stallProbeMs = Math.max(0, Number(params.get("stallProbeMs") ?? 0));
  return {
    stress,
    seed: Number.isFinite(seed) ? seed : 42,
    minDurationMs: Number.isFinite(minDurationMs) ? minDurationMs : 0,
    startupStallMs: 0,
    stallProbeMs: Number.isFinite(stallProbeMs) ? stallProbeMs : 0,
    benchmarkMode: true,
  };
}

/**
 * Coordinates the single-entry real-input journey when launched by `jank.py`
 * (`impasto://bench/run?...`). Emits `@@jank ready` with real live rects so
 * `jank.py` dispatches genuine host `Command::Pointer` / `Command::Input` events.
 */
export function startHostJourneyCoordinator(store: BenchStore, config: RunConfig): () => void {
  let cancelled = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let disarmProbe: (() => void) | null = null;
  const runStartMs = performance.now();
  let journeyId = 1;
  let stepIdx = 0;

  function schedule(fn: () => void, ms: number): void {
    if (cancelled) return;
    timer = setTimeout(fn, ms);
  }

  function emit(kind: string, payload?: Record<string, unknown>): void {
    const monoMs = Number(performance.now().toFixed(3));
    if (payload) {
      console.log(`@@jank ${kind} ${JSON.stringify({ ...payload, mono_ms: monoMs })}`);
    } else {
      console.log(`@@jank ${kind} ${JSON.stringify({ mono_ms: monoMs })}`);
    }
  }

  function armPhaseDrivenStallProbe(step: InputScriptStep): () => void {
    let fired = false;
    let disposed = false;
    let unsub: (() => void) | null = null;
    let fallbackTimer: ReturnType<typeof setTimeout> | undefined;

    const fireProbe = (trigger: string): void => {
      if (fired || disposed || cancelled) return;
      fired = true;
      unsub?.();
      unsub = null;
      if (fallbackTimer !== undefined) {
        clearTimeout(fallbackTimer);
        fallbackTimer = undefined;
      }
      // Wait one animation frame after entering "settling" so the rebound track is committed to Raster.
      requestAnimationFrame(() => {
        if (disposed || cancelled) return;
        emit("probe-start", {
          id: step.id,
          trigger,
          expected_ms: config.stallProbeMs,
        });
        const actualMs = store.injectJsStall(config.stallProbeMs);
        emit("probe-end", {
          id: step.id,
          trigger,
          actual_ms: Number(actualMs.toFixed(2)),
        });
      });
    };

    const ctrl = store.getProbeScrollController(step.target);
    if (ctrl) {
      if (ctrl.phase() === "settling") {
        fireProbe("already-settling");
      } else {
        unsub = ctrl.onPhaseChange((phase) => {
          if (phase === "settling") {
            fireProbe("phase-settling");
          }
        });
      }
    }
    const fallbackMs = inputDurationMs(step.input) + 40;
    fallbackTimer = setTimeout(() => {
      if (!fired) fireProbe("fallback-timeout");
    }, fallbackMs);

    return () => {
      disposed = true;
      unsub?.();
      unsub = null;
      if (fallbackTimer !== undefined) {
        clearTimeout(fallbackTimer);
        fallbackTimer = undefined;
      }
    };
  }

  function waitForReady(): void {
    if (cancelled) return;
    disarmProbe?.();
    disarmProbe = null;
    const step = FULL_JOURNEY[stepIdx];
    if (!step) {
      finishJourney();
      return;
    }
    const deadline = performance.now() + step.timeoutMs;
    const poll = (): void => {
      if (cancelled) return;
      const rect = getTargetRect(step.target);
      const readyOk = store.evaluateAssertion(step.readyWhen as never).ok;
      if (rect && readyOk) {
        emit("action-start", { id: step.id, page: step.page, motion_tag: step.motionTag ?? "interaction" });
        if (step.stallProbe && config.stallProbeMs > 0) {
          disarmProbe = armPhaseDrivenStallProbe(step);
        }
        emit("ready", {
          step_id: step.id,
          target: step.target,
          rect: { x: rect.x, y: rect.y, w: rect.width, h: rect.height },
          input: step.input,
        });
        const totalWaitMs = inputDurationMs(step.input) + (step.settleMs ?? 120);
        waitForExpect(step.id, step.expect, performance.now() + totalWaitMs + step.timeoutMs, totalWaitMs);
        return;
      }
      if (performance.now() >= deadline) {
        emit("action-fail", {
          id: step.id,
          phase: "ready",
          target: step.target,
          has_rect: Boolean(rect),
          ready: store.evaluateAssertion(step.readyWhen as never),
        });
        emit("done");
        return;
      }
      schedule(poll, 24);
    };
    poll();
  }

  function waitForExpect(
    stepId: string,
    expect: (typeof FULL_JOURNEY)[number]["expect"],
    deadline: number,
    settleMs: number,
  ): void {
    schedule(() => {
      const check = (): void => {
        if (cancelled) return;
        const res = store.evaluateAssertion(expect);
        if (res.ok) {
          disarmProbe?.();
          disarmProbe = null;
          emit("action-ok", { id: stepId, expect, detail: res.detail });
          stepIdx += 1;
          waitForReady();
          return;
        }
        if (performance.now() >= deadline) {
          disarmProbe?.();
          disarmProbe = null;
          emit("action-fail", { id: stepId, phase: "expect", expect, detail: res.detail });
          emit("done");
          return;
        }
        schedule(check, 32);
      };
      check();
    }, settleMs);
  }

  function finishJourney(): void {
    emit("checkpoint", {
      name: "overview-return",
      journey_id: journeyId,
      favorites: store.favoriteMediaIds().length,
      inserted_mails: store.mailInsertedCount(),
      mails_total: store.mailStore.length,
      active_loops: store.activeLoopCount(),
      theme: store.theme(),
    });
    emit("journey-end", { journey_id: journeyId });

    const elapsed = performance.now() - runStartMs;
    if (config.minDurationMs > 0 && elapsed < config.minDurationMs) {
      // Same-process soak: reset per-journey interactive flags without clearing caches.
      journeyId += 1;
      stepIdx = 0;
      store.prepareNextJourney();
      emit("journey-start", { journey_id: journeyId });
      schedule(waitForReady, 120);
      return;
    }
    emit("done");
  }

  // Wait for 3 presented animation frames + a short post-mount settle so the host
  // surface, first layout, and stdin input thread are guaranteed ready before run-start.
  let bootFrames = 0;
  function waitForFirstFrames(): void {
    if (cancelled) return;
    bootFrames += 1;
    if (bootFrames < 3) {
      requestAnimationFrame(waitForFirstFrames);
      return;
    }
    schedule(() => {
      if (cancelled) return;
      const m = windowMetrics();
      emit("clock-sync", { wall_ms: Date.now() });
      emit("run-start", {
        stress: config.stress,
        seed: config.seed,
        viewport: [Math.round(m.width), Math.round(m.height)],
        dpr: m.devicePixelRatio,
        stall_probe_ms: config.stallProbeMs,
      });
      emit("page", { page: "overview", from: "startup" });
      emit("journey-start", { journey_id: journeyId });
      waitForReady();
    }, 120);
  }
  requestAnimationFrame(waitForFirstFrames);

  return () => {
    cancelled = true;
    disarmProbe?.();
    disarmProbe = null;
    if (timer !== undefined) clearTimeout(timer);
  };
}

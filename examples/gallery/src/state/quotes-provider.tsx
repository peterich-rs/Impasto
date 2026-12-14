import { cleanup, context, effect, flush, signal, untracked } from "impasto";
import { QuoteEngine } from "../engine/engine.ts";
import { settings } from "./settings.ts";

const PUBLICATION_MS = 200;

/**
 * App-scope quote engine & reactive publication pulse.
 * Pages call `useQuotes()` to keep the market stepping; when the count drops to
 * zero the pipeline stops scheduling market ticks. Timer deadlines wake the UI
 * queue for new data and leave scroll animation free to run between publications.
 */
let engine: QuoteEngine | null = null;
let refs = 0;
const running = signal(true);
const pulse = signal(0);
let timer: ReturnType<typeof setInterval> | undefined;
let lastTick: number | undefined;

export const marketRunning = running;
export const marketPulse = pulse;

export type QuotesApi = {
  engine: QuoteEngine;
};

export const QuotesContext = context<QuotesApi | null>(null);

/** Delivers new publications while the consumer is active, without replaying missed ticks. */
export function useMarketPulse(active: () => boolean): () => number {
  const revision = signal(untracked(marketPulse));
  effect(() => {
    const next = marketPulse();
    if (untracked(active)) revision.set(next);
  });
  return revision;
}

export function toggleMarket(): void {
  flush(() => {
    pulse.update((value) => value + 1);
    running.update((value) => !value);
  });
  syncMarketTimer();
}

/** Triggers an immediate simulation step and publication pulse (used by pull-to-refresh). */
export function refreshMarketNow(): void {
  if (engine === null) return;
  engine.setTimeScale(untracked(() => settings.timeScale));
  engine.step(PUBLICATION_MS);
  lastTick = performance.now();
  pulse.update((value) => value + 1);
}

function tickMarket(): void {
  if (refs === 0 || !untracked(running) || engine === null) return;
  const now = performance.now();
  const elapsed = lastTick === undefined ? PUBLICATION_MS : now - lastTick;
  lastTick = now;
  engine.setTimeScale(untracked(() => settings.timeScale));
  // Skip catch-up bursts when the app wakes late.
  engine.step(Math.min(PUBLICATION_MS + 100, elapsed));
  pulse.update((value) => value + 1);
}

function syncMarketTimer(): void {
  if (refs > 0 && untracked(running)) {
    // The scheduler keeps the next publication if this tick is interrupted.
    timer ??= setInterval(tickMarket, PUBLICATION_MS);
  } else {
    if (timer !== undefined) clearInterval(timer);
    timer = undefined;
    lastTick = undefined;
  }
}

/** Creates the market. Called once by the app shell before pages mount. */
export function wireQuotes(): QuotesApi {
  if (engine === null) {
    engine = new QuoteEngine({
      timeScale: untracked(() => settings.timeScale),
      warmupMinutes: 50,
      dayMs: 6.5 * 3_600_000,
    });
  }
  return { engine };
}

/** Marks this page as a live quote consumer; the market runs while any page needs it. */
export function useQuotes(): QuotesApi {
  const api = QuotesContext() ?? wireQuotes();
  refs++;
  syncMarketTimer();
  cleanup(() => {
    refs--;
    syncMarketTimer();
  });
  return api;
}

/** Engine access for pages that read quotes on demand rather than per tick. */
export function useBinder(): QuotesApi {
  return QuotesContext() ?? wireQuotes();
}

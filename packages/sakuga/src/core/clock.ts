import {
  type CanvasRenderingContext2D,
  type Dispose,
  type FrameClock,
  type Node,
  createFrameClock,
  platformSettings,
  untracked,
} from "impasto";
import { invalidateCanvas } from "impasto/canvas";
import { clamp } from "./math.ts";
import { tune } from "./theme.ts";

/** Per-frame callback on the shared Sakuga clock. Return `false` to auto-unsubscribe once settled. */
export type SakugaFrameFn = (dt: number) => boolean | void;

export type ParticleDrawFn = (
  g: CanvasRenderingContext2D,
  k: number,
  t: number,
  dt: number,
) => void;

export interface SakugaParticle {
  t: number;
  life: number;
  dt: number;
  dead: boolean;
  draw: ParticleDrawFn;
}

export interface SakugaCanvasAttachment {
  readonly node: Node;
  readonly getOffset: () => { x: number; y: number };
}

export interface SakugaLayer {
  readonly id: number;
  readonly isGlobal: boolean;
  readonly coordinateSpace: "local" | "scene";
  live: SakugaParticle[];
  dirty: boolean;
  connected: boolean;
  readonly canvases: Set<Node>;
  readonly canvasOffsets: Map<Node, () => { x: number; y: number }>;
  readonly activeListeners: Set<(active: boolean) => void>;
  wasActive: boolean;
}

interface ScheduledTimer {
  at: number;
  fn: () => void;
}

interface DelayTimer {
  remainingMs: number;
  startedAtMs: number;
  handle: ReturnType<typeof setTimeout> | null;
  fn: () => void;
  cancelled: boolean;
}

let nextLayerId = 1;
const layers = new Set<SakugaLayer>();
const frameCallbacks = new Set<SakugaFrameFn>();
const syncedTimers: ScheduledTimer[] = [];
const delayTimers: DelayTimer[] = [];

function wallNowMs(): number {
  return typeof performance !== "undefined" ? performance.now() : Date.now();
}

function armDelayTimer(entry: DelayTimer): void {
  if (entry.cancelled || clockPaused || entry.handle !== null) return;
  entry.startedAtMs = wallNowMs();
  const delay = Math.max(0, Math.ceil(entry.remainingMs));
  entry.handle = setTimeout(() => {
    entry.handle = null;
    if (entry.cancelled) return;
    const idx = delayTimers.indexOf(entry);
    if (idx !== -1) delayTimers.splice(idx, 1);
    entry.fn();
  }, delay);
}

// Demand-driven shared FrameClock: single rAF, auto requestFrameRate("high"), 0 FPS idle sleep.
const frameClock: FrameClock = createFrameClock({
  maxDtMs: 34,
  frameRate: "high",
});

let clockNow = 0;
let clockPaused = false;
let unsubscribeClock: Dispose | null = null;

function invalidateLayer(layer: SakugaLayer): void {
  if (!layer.connected) return;
  for (const node of layer.canvases) {
    try {
      invalidateCanvas(node);
    } catch {
      // Ignore detached/disposed canvas nodes during teardown.
    }
  }
}

function syncLayerActive(layer: SakugaLayer): void {
  const active = layer.live.length > 0;
  if (active === layer.wasActive) return;
  layer.wasActive = active;
  for (const listener of layer.activeListeners) {
    listener(active);
  }
}

export function subscribeSakugaLayerActive(
  layer: SakugaLayer,
  listener: (active: boolean) => void,
): Dispose {
  layer.activeListeners.add(listener);
  listener(layer.wasActive);
  return () => {
    layer.activeListeners.delete(listener);
  };
}

/**
 * Calls `onDone` once every layer in `targets` has zero live particles, or after `maxMs`
 * as a safety ceiling. Returns a cancel function that detaches listeners and cancels the timer.
 */
export function waitSakugaLayersDrain(
  targets: readonly SakugaLayer[],
  maxMs: number,
  onDone: () => void,
): () => void {
  const allDrained = () => targets.every((l) => !l.connected || l.live.length === 0);
  if (isCalm() || targets.length === 0 || allDrained()) {
    onDone();
    return () => {};
  }
  let done = false;
  const unsubs: Dispose[] = [];
  let cancelTimer: (() => void) | null = null;
  const cancel = () => {
    if (done) return;
    done = true;
    for (const off of unsubs) off();
    unsubs.length = 0;
    cancelTimer?.();
    cancelTimer = null;
  };
  const finish = () => {
    if (done) return;
    cancel();
    onDone();
  };
  for (const layer of targets) {
    unsubs.push(
      subscribeSakugaLayerActive(layer, () => {
        if (!done && allDrained()) finish();
      }),
    );
    if (done) return () => {};
  }
  cancelTimer = later(maxMs, finish);
  return cancel;
}

export function resolveLayerCanvas(layer: SakugaLayer): {
  node: Node;
  offsetX: number;
  offsetY: number;
} | null {
  if (layer.isGlobal) return null;
  for (const node of layer.canvases) {
    const rect = node.sceneRect();
    if (rect && (rect.width > 0 || rect.height > 0)) {
      const getOffset = layer.canvasOffsets.get(node);
      const offset = getOffset ? getOffset() : { x: 0, y: 0 };
      return { node, offsetX: offset.x, offsetY: offset.y };
    }
  }
  return null;
}

export function resolveLayerOrigin(layer: SakugaLayer): { x: number; y: number } | null {
  if (layer.isGlobal) return { x: 0, y: 0 };
  for (const node of layer.canvases) {
    const rect = node.sceneRect();
    if (rect && (rect.width > 0 || rect.height > 0)) {
      return { x: rect.x, y: rect.y };
    }
  }
  return null;
}

export function clearSakugaLayer(layer: SakugaLayer): void {
  layer.live.length = 0;
  layer.dirty = false;
  syncLayerActive(layer);
  invalidateLayer(layer);
  if (!hasActiveWork()) {
    stopLoop();
  }
}

export function attachSakugaLayerCanvas(
  layer: SakugaLayer,
  node: Node,
  getOffset?: () => { x: number; y: number },
): Dispose {
  layer.canvases.add(node);
  if (getOffset) {
    layer.canvasOffsets.set(node, getOffset);
  } else {
    layer.canvasOffsets.delete(node);
  }
  return () => {
    layer.canvases.delete(node);
    layer.canvasOffsets.delete(node);
    if (!layer.isGlobal && layer.canvases.size === 0) {
      clearSakugaLayer(layer);
    }
  };
}

export function createSakugaLayer(options?: {
  global?: boolean;
  space?: "local" | "scene";
}): SakugaLayer {
  const layer: SakugaLayer = {
    id: nextLayerId++,
    isGlobal: options?.global ?? false,
    coordinateSpace: options?.space ?? "local",
    live: [],
    dirty: false,
    connected: true,
    canvases: new Set(),
    canvasOffsets: new Map(),
    activeListeners: new Set(),
    wasActive: false,
  };
  layers.add(layer);
  return layer;
}

export function disposeSakugaLayer(layer: SakugaLayer): void {
  layer.connected = false;
  layer.live.length = 0;
  layer.dirty = false;
  syncLayerActive(layer);
  layer.activeListeners.clear();
  layer.canvases.clear();
  layer.canvasOffsets.clear();
  layers.delete(layer);
  if (!hasActiveWork()) {
    stopLoop();
  }
}

/** The global top-most VFX layer shared across all controls. */
export const frontLayer: SakugaLayer = createSakugaLayer({ global: true, space: "scene" });

export function isCalm(): boolean {
  if (tune.forceCalm) return true;
  try {
    return untracked(() => platformSettings().reduceMotion);
  } catch {
    return false;
  }
}

export function getClockNow(): number {
  return clockNow;
}

export function isClockPaused(): boolean {
  return clockPaused;
}

export function isClockRunning(): boolean {
  return !clockPaused && unsubscribeClock !== null && frameClock.running;
}

export function hasActiveSakugaWork(): boolean {
  return hasActiveWork();
}

export function hasPendingSakugaDelays(): boolean {
  return delayTimers.length > 0;
}

export function pauseClock(): void {
  if (!clockPaused) {
    const now = wallNowMs();
    for (const entry of delayTimers) {
      if (entry.handle !== null) {
        clearTimeout(entry.handle);
        entry.handle = null;
        entry.remainingMs = Math.max(0, entry.remainingMs - Math.max(0, now - entry.startedAtMs));
      }
    }
  }
  clockPaused = true;
  frameClock.pause();
  stopLoop();
}

export function resumeClock(): void {
  const wasPaused = clockPaused;
  clockPaused = false;
  frameClock.resume();
  if (wasPaused) {
    for (const entry of [...delayTimers]) {
      armDelayTimer(entry);
    }
  }
  ensureRunning();
}

function hasActiveWork(): boolean {
  if (syncedTimers.length > 0 || frameCallbacks.size > 0) return true;
  for (const L of layers) {
    if (L.live.length > 0 || L.dirty) return true;
  }
  return false;
}

function stopLoop(): void {
  if (unsubscribeClock !== null) {
    const off = unsubscribeClock;
    unsubscribeClock = null;
    off();
  }
}

function ensureRunning(): void {
  if (clockPaused || !hasActiveWork()) return;
  if (unsubscribeClock === null) {
    unsubscribeClock = frameClock.subscribe((dtMs) => {
      if (clockPaused) {
        unsubscribeClock = null;
        return false;
      }
      const stepMs = Number.isFinite(dtMs) && dtMs > 0 ? dtMs : 16.6667;
      const dt = clamp(stepMs / 1000, 0, 0.034);
      advanceClock(dt);
      if (clockPaused || !hasActiveWork()) {
        unsubscribeClock = null;
        return false;
      }
      return true;
    });
  }
}

/**
 * Advances timers, per-component frame callbacks, and all active VFX layers deterministically.
 * Safe to invoke directly from GPU frame-sheet tests after `pauseClock()`.
 */
export function advanceClock(dt: number): void {
  if (!(dt >= 0)) return;
  clockNow += dt;

  // Fire due animation-synced timers in chronological order.
  if (syncedTimers.length > 0) {
    const due: ScheduledTimer[] = [];
    for (let i = syncedTimers.length - 1; i >= 0; i--) {
      if (syncedTimers[i].at <= clockNow) {
        due.push(syncedTimers[i]);
        syncedTimers.splice(i, 1);
      }
    }
    due.sort((a, b) => a.at - b.at);
    for (const q of due) q.fn();
  }

  // Under deterministic pauseClock() stepping, advance idle delay timers too.
  if (clockPaused && delayTimers.length > 0) {
    const dtMs = dt * 1000;
    const due: DelayTimer[] = [];
    for (let i = delayTimers.length - 1; i >= 0; i--) {
      const entry = delayTimers[i];
      entry.remainingMs -= dtMs;
      if (entry.remainingMs <= 0) {
        due.push(entry);
        delayTimers.splice(i, 1);
      }
    }
    due.sort((a, b) => a.remainingMs - b.remainingMs);
    for (const entry of due) {
      if (!entry.cancelled) entry.fn();
    }
  }

  for (const cb of Array.from(frameCallbacks)) {
    if (!frameCallbacks.has(cb)) continue;
    if (cb(dt) === false) {
      frameCallbacks.delete(cb);
    }
  }

  for (const L of layers) {
    if (!L.connected) {
      L.live.length = 0;
      L.dirty = false;
      syncLayerActive(L);
      continue;
    }
    if (L.live.length === 0 && !L.dirty) continue;

    let write = 0;
    for (let i = 0; i < L.live.length; i++) {
      const p = L.live[i];
      p.t += dt;
      p.dt = dt;
      if (!p.dead && p.t < p.life) {
        L.live[write++] = p;
      }
    }
    L.live.length = write;
    L.dirty = L.live.length > 0;
    syncLayerActive(L);
    invalidateLayer(L);
  }
}

/**
 * Schedules a delayed callback using a native timer when running (does not spin rAF or block
 * off-thread compositor scrolling), while freezing and stepping deterministically under
 * `pauseClock()` / `advanceClock()`.
 */
export function later(ms: number, fn: () => void): () => void {
  const entry: DelayTimer = {
    remainingMs: Math.max(0, ms),
    startedAtMs: wallNowMs(),
    handle: null,
    fn,
    cancelled: false,
  };
  delayTimers.push(entry);
  if (!clockPaused) {
    armDelayTimer(entry);
  }
  return () => {
    entry.cancelled = true;
    if (entry.handle !== null) {
      clearTimeout(entry.handle);
      entry.handle = null;
    }
    const idx = delayTimers.indexOf(entry);
    if (idx !== -1) delayTimers.splice(idx, 1);
  };
}

/**
 * Schedules a callback strictly locked to the clamped animation clock (max 34ms/frame),
 * for callbacks that must stay synchronized with active particle lifetimes (e.g. contrail arrival).
 */
export function laterSynced(ms: number, fn: () => void): () => void {
  const entry: ScheduledTimer = { at: clockNow + ms / 1000, fn };
  syncedTimers.push(entry);
  ensureRunning();
  return () => {
    const idx = syncedTimers.indexOf(entry);
    if (idx !== -1) syncedTimers.splice(idx, 1);
    if (!hasActiveWork()) {
      stopLoop();
    }
  };
}

/** Registers a per-frame callback on the shared Sakuga FrameClock. */
export function registerFrame(fn: SakugaFrameFn): () => void {
  frameCallbacks.add(fn);
  ensureRunning();
  return () => {
    frameCallbacks.delete(fn);
    if (!hasActiveWork()) {
      stopLoop();
    }
  };
}

/** Spawns a timed particle on `layer` (defaults to the global top-most `frontLayer`). */
export function add(
  life: number,
  draw: ParticleDrawFn,
  layer?: SakugaLayer | null,
): SakugaParticle {
  const p: SakugaParticle = { t: 0, life, dt: 0, dead: false, draw };
  if (!isCalm()) {
    const target = layer ?? frontLayer;
    if (!target.connected || (!target.isGlobal && target.canvases.size === 0)) {
      p.dead = true;
      return p;
    }
    target.live.push(p);
    target.dirty = true;
    syncLayerActive(target);
    invalidateLayer(target);
    ensureRunning();
  } else {
    p.dead = true;
  }
  return p;
}

/** Spawns an infinite-lifetime particle until `handle.dead = true` or `removeParticle()` is called. */
export function persist(
  draw: ParticleDrawFn,
  layer?: SakugaLayer | null,
): SakugaParticle {
  return add(Number.POSITIVE_INFINITY, draw, layer);
}

/** Immediately removes a particle, triggers a single clean redraw if present, and stops the clock if idle. */
export function removeParticle(
  particle: SakugaParticle | null | undefined,
  layer?: SakugaLayer | null,
): void {
  if (!particle) return;
  particle.dead = true;
  const target = layer ?? frontLayer;
  const idx = target.live.indexOf(particle);
  if (idx !== -1) {
    target.live.splice(idx, 1);
    target.dirty = target.live.length > 0;
    syncLayerActive(target);
    invalidateLayer(target);
  }
  if (!hasActiveWork()) {
    stopLoop();
  }
}

/** Clears all active particles and pending timers (useful between isolated tests). */
export function clearAllFx(): void {
  syncedTimers.length = 0;
  for (const entry of delayTimers) {
    entry.cancelled = true;
    if (entry.handle !== null) {
      clearTimeout(entry.handle);
      entry.handle = null;
    }
  }
  delayTimers.length = 0;
  for (const L of layers) {
    L.live.length = 0;
    L.dirty = false;
    syncLayerActive(L);
    invalidateLayer(L);
  }
  if (!hasActiveWork()) {
    stopLoop();
  }
}

/**
 * Pure Skia draw pass invoked inside `<Canvas draw={(ctx, size) => ...} />`.
 * Mutates zero reactive signals (strictly satisfies Impasto DrawSideEffect purity).
 */
export function renderSakugaLayer(
  layer: SakugaLayer,
  ctx: CanvasRenderingContext2D,
  width: number,
  height: number,
  originX = 0,
  originY = 0,
): void {
  ctx.clearRect(0, 0, width, height);
  if (layer.live.length === 0) return;

  ctx.save();
  if (originX !== 0 || originY !== 0) {
    if (layer.coordinateSpace === "local") {
      ctx.translate(originX, originY);
    } else {
      ctx.translate(-originX, -originY);
    }
  }
  ctx.lineJoin = "round";
  ctx.lineCap = "round";
  for (let i = 0; i < layer.live.length; i++) {
    const p = layer.live[i];
    if (p.dead) continue;
    const k = Number.isFinite(p.life) && p.life > 0 ? clamp(p.t / p.life) : 0;
    ctx.save();
    p.draw(ctx, k, p.t, p.dt);
    ctx.restore();
  }
  ctx.restore();
}

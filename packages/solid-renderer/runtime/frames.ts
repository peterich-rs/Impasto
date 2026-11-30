const ticks = new Map<number, (targetMs: number, intervalMs: number) => void>();
let nextTick = 1;
let frameBridge: ((callback?: typeof runFrames) => void) | undefined;

/** The native hook exists only while the application observes frames. */
export function bindFrames(bridge: NonNullable<typeof frameBridge>): void {
  frameBridge = bridge;
  if (ticks.size > 0) frameBridge(runFrames);
}

function removeTick(id: number): void {
  if (ticks.delete(id) && ticks.size === 0) frameBridge?.();
}

/** Runs after Solid flushes, once per frame the scene delivers. */
export function onFrame(
  fn: (targetMs: number, intervalMs: number) => void,
): () => void {
  const id = nextTick;
  nextTick += 1;
  ticks.set(id, fn);
  if (ticks.size === 1) frameBridge?.(runFrames);
  return () => removeTick(id);
}

/** Listeners still registered. Tests use this after mount and unmount. */
export function frameListenerCount(): number {
  return ticks.size;
}

/**
 * Calls each listener. A listener that throws is removed and the error propagates.
 */
export function runFrames(targetMs: number, intervalMs: number): void {
  for (const [id, fn] of ticks) {
    try {
      fn(targetMs, intervalMs);
    } catch (error) {
      removeTick(id);
      throw error;
    }
  }
}

const layouts = new Map<number, { fn: () => void; nodes?: readonly number[] }>();
let layoutBridge: ((callback?: typeof runLayouts, nodes?: readonly number[]) => void) | undefined;

export function bindLayouts(bridge: NonNullable<typeof layoutBridge>): void {
  layoutBridge = bridge;
  syncLayoutBridge();
}

function syncLayoutBridge(): void {
  if (!layouts.size) {
    layoutBridge?.();
    return;
  }
  const listeners = [...layouts.values()];
  const nodes = listeners.some((listener) => listener.nodes === undefined)
    ? undefined
    : [...new Set(listeners.flatMap((listener) => listener.nodes ?? []))];
  layoutBridge?.(runLayouts, nodes);
}

/** Runs when layout changes the viewport or a watched node's box. By default all boxes are watched. */
export function onLayout(fn: () => void, nodes?: readonly number[]): () => void {
  const id = nextTick;
  nextTick += 1;
  layouts.set(id, { fn, nodes });
  syncLayoutBridge();
  return () => {
    if (layouts.delete(id)) syncLayoutBridge();
  };
}

export function layoutListenerCount(): number {
  return layouts.size;
}

/** A listener that throws is removed and the error propagates. */
export function runLayouts(): void {
  for (const [id, { fn }] of layouts) {
    try {
      fn();
    } catch (error) {
      layouts.delete(id);
      syncLayoutBridge();
      throw error;
    }
  }
}

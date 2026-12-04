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

let wildcardCount = 0;
const watchedNodeCounts = new Map<number, number>();
let layoutBridgeDirty = false;
let lastBridgeMode: "none" | "all" | "nodes" = "none";
let scheduleSync: ((flush: () => void) => void) | undefined;

export function bindLayoutScheduler(scheduler: typeof scheduleSync): void {
  scheduleSync = scheduler;
}

export function bindLayouts(bridge: NonNullable<typeof layoutBridge>): void {
  layoutBridge = bridge;
  lastBridgeMode = "none";
  layoutBridgeDirty = true;
  flushLayoutBridge();
}

export function flushLayoutBridge(): void {
  if (!layoutBridgeDirty || !layoutBridge) return;
  if (layouts.size === 0) {
    if (lastBridgeMode !== "none") {
      layoutBridge();
      lastBridgeMode = "none";
    }
  } else if (wildcardCount > 0) {
    if (lastBridgeMode !== "all") {
      layoutBridge(runLayouts, undefined);
      lastBridgeMode = "all";
    }
  } else {
    layoutBridge(runLayouts, [...watchedNodeCounts.keys()]);
    lastBridgeMode = "nodes";
  }
  layoutBridgeDirty = false;
}

function requestLayoutBridgeSync(): void {
  layoutBridgeDirty = true;
  if (scheduleSync) scheduleSync(flushLayoutBridge);
  else flushLayoutBridge();
}

function removeLayout(id: number): void {
  const entry = layouts.get(id);
  if (!entry) return;
  layouts.delete(id);
  let changed = layouts.size === 0;
  if (entry.nodes === undefined) {
    wildcardCount -= 1;
    changed ||= wildcardCount === 0;
  } else {
    for (const node of entry.nodes) {
      const count = watchedNodeCounts.get(node) ?? 0;
      if (count > 1) watchedNodeCounts.set(node, count - 1);
      else {
        watchedNodeCounts.delete(node);
        changed ||= wildcardCount === 0;
      }
    }
  }
  if (changed) requestLayoutBridgeSync();
}

/** Runs when layout changes the viewport or a watched node's box. By default all boxes are watched. */
export function onLayout(fn: () => void, nodes?: readonly number[]): () => void {
  const id = nextTick;
  nextTick += 1;
  const unique = nodes === undefined ? undefined
    : nodes.length === 0 ? []
    : nodes.length === 1 ? [nodes[0]!]
    : [...new Set(nodes)];
  layouts.set(id, { fn, nodes: unique });
  let changed: boolean;
  if (unique === undefined) {
    wildcardCount += 1;
    changed = wildcardCount === 1 || lastBridgeMode !== "all";
  } else {
    let addedNode = false;
    for (const node of unique) {
      const count = watchedNodeCounts.get(node) ?? 0;
      watchedNodeCounts.set(node, count + 1);
      addedNode ||= count === 0;
    }
    changed = wildcardCount === 0 && (addedNode || lastBridgeMode !== "nodes");
  }
  if (changed || layouts.size === 1) requestLayoutBridgeSync();
  return () => removeLayout(id);
}

export function layoutListenerCount(): number {
  return layouts.size;
}

/** A listener that throws is removed and the error propagates. */
export function runLayouts(): void {
  for (const [id, { fn }] of [...layouts]) {
    if (!layouts.has(id)) continue;
    try {
      fn();
    } catch (error) {
      removeLayout(id);
      flushLayoutBridge();
      throw error;
    }
  }
}

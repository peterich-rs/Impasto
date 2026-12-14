import { signal, cleanup, store as createStore, reconcile, unwrap, type Accessor } from "impasto";
/**
 * Devtools state: fine-grained Impasto store + signals over the `@impasto/devtools` module.
 * Pulls are cursor-based (each channel tracks the last `seq` it saw), gated on the hub
 * revision, and reconciled by `seq` so unchanged rows keep their reactive identity.
 */

import { appendCapped } from "./cursor.ts";
import type { HighlightBox } from "./highlight.tsx";
import * as raw from "@impasto/devtools/native";
import type { DiagError, FramePage, FrameSample, GpuFrameTiming, LogLine, NetEntry } from "@impasto/devtools/native";
export type {
  DiagError,
  FrameSample,
  LogLevel,
  LogLine,
  LogSource,
  NetEntry,
  PhaseSample,
} from "@impasto/devtools/native";

type ChannelsState = {
  logs: LogLine[];
  errors: DiagError[];
  network: NetEntry[];
  frames: FrameSample[];
};

const [channels, setChannels] = createStore<ChannelsState>({
  logs: [],
  errors: [],
  network: [],
  frames: [],
});

export const logs: Accessor<readonly LogLine[]> = () => channels.logs;
export const errors: Accessor<readonly DiagError[]> = () => channels.errors;
export const network: Accessor<readonly NetEntry[]> = () => channels.network;
export const frames: Accessor<readonly FrameSample[]> = () => channels.frames;
export const frameSnapshot = signal<FramePage | undefined>(undefined);
export const traceRecording = signal(false);
export const traceResult = signal<string | null>(null);
export const unseenErrors = signal(0);
export const pageOpen = signal(false);
export const highlights = signal<HighlightBox[]>([]);
type Channel = "logs" | "errors" | "network";
const cursors: Record<Channel, number> = {
  logs: 0,
  errors: 0,
  network: 0,
};
let lastRevision = -1;
let framesRevision = -1;
let attached = false;
/** Error source names the banner reacts to. */
const BANNER_SOURCES = new Set(["listener", "rejection", "scene"]);
function tailOf<
  T extends {
    seq: number;
  },
>(current: readonly T[], fresh: readonly T[], cap = 400): T[] {
  return appendCapped(current as T[], fresh as T[], cap);
}

/** Reconciles a batch of incoming network entries into the fine-grained store by `seq`. */
export function reconcileNetworkEntries(incoming: readonly NetEntry[]): void {
  if (incoming.length === 0) return;
  const rows = new Map(unwrap(channels.network).map((entry) => [entry.seq, entry]));
  for (const entry of incoming) rows.set(entry.seq, entry);
  setChannels("network", reconcile(Array.from(rows.values()).slice(-150), { key: "seq" }));
}

/** Reconciles frame samples into the fine-grained store by `seq`. */
export function reconcileFrameSamples(incoming: readonly FrameSample[]): void {
  setChannels("frames", reconcile(incoming.slice(-120), { key: "seq" }));
}

function pull(force = false): void {
  const revision = raw.revision();
  if (!force && revision === lastRevision) {
    return;
  }
  lastRevision = revision;
  const errorLines = raw.errors(cursors.errors).entries;
  if (errorLines.length > 0) {
    cursors.errors = errorLines[errorLines.length - 1].seq;
    setChannels("errors", reconcile(tailOf(unwrap(channels.errors), errorLines), { key: "seq" }));
    unseenErrors.update((n) => n + errorLines.length);
  }
  if (!pageOpen()) return;
  const logLines = raw.logs(cursors.logs).entries;
  if (logLines.length > 0) {
    cursors.logs = logLines[logLines.length - 1].seq;
    setChannels("logs", reconcile(tailOf(unwrap(channels.logs), logLines), { key: "seq" }));
  }
  const netPage = raw.network(cursors.network);
  cursors.network = netPage.revision;
  reconcileNetworkEntries(netPage.entries);
}

/** Latest listener/rejection error the banner should surface, if any. */
export function bannerError(): DiagError | null {
  const list = errors();
  for (let index = list.length - 1; index >= 0; index -= 1) {
    const entry = list[index];
    if (entry && BANNER_SOURCES.has(entry.source)) {
      return entry;
    }
  }
  return null;
}
export const store = {
  pageOpen,
  open(): void {
    pageOpen.set(true);
    pull(true);
  },
  close(): void {
    pageOpen.set(false);
    highlights.set([]);
  },
  clear(): void {
    raw.clear();
    setChannels("logs", reconcile([], { key: "seq" }));
    setChannels("errors", reconcile([], { key: "seq" }));
    unseenErrors.set(0);
  },
  sampleFrames(): void {
    const page = raw.frames();
    frameSnapshot.set(page);
    if (page.revision !== framesRevision) {
      framesRevision = page.revision;
      reconcileFrameSamples(page.entries);
    }
  },
  gpuTiming(frame: number): GpuFrameTiming | null {
    return raw.gpuTiming(frame);
  },
  async recordTrace(): Promise<void> {
    if (traceRecording()) return;
    traceResult.set(null);
    try {
      const recording = raw.startTrace();
      traceRecording.set(true);
      await new Promise<void>((resolve) => setTimeout(resolve, 5000));
      const path = await raw.finishTrace(recording);
      traceResult.set(path);
    } catch (error) {
      traceResult.set(`导出失败 · ${String(error)}`);
    } finally {
      traceRecording.set(false);
    }
  },
  /** True when the scene registered the devtools module. */
  available(): boolean {
    try {
      return raw.enabled() === true;
    } catch {
      return false;
    }
  },
  attach(): void {
    if (attached) {
      return;
    }
    attached = true;
    pull();
    const timer = setInterval(() => {
      if (!traceRecording()) pull();
    }, 200);
    cleanup(() => {
      clearInterval(timer);
      attached = false;
    });
  },
};

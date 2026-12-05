import { signal, cleanup } from "impasto";
/**
 * Devtools state: Impasto signals over the `@impasto/devtools` module.
 * Pulls are cursor-based (each channel tracks the last `seq` it saw) and
 * gated on the hub revision. Frame samples are pulled on demand.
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

export const logs = signal<LogLine[]>([]);
export const errors = signal<DiagError[]>([]);
export const network = signal<NetEntry[]>([]);
export const frameSnapshot = signal<FramePage | undefined>(undefined);
export const frames = signal<FrameSample[]>([]);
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
>(current: T[], fresh: T[], cap = 400): T[] {
  return appendCapped(current, fresh, cap);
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
    errors.update((prev) => tailOf(prev, errorLines));
    unseenErrors.update((n) => n + errorLines.length);
  }
  if (!pageOpen()) return;
  const logLines = raw.logs(cursors.logs).entries;
  if (logLines.length > 0) {
    cursors.logs = logLines[logLines.length - 1].seq;
    logs.update((prev) => tailOf(prev, logLines));
  }
  const netPage = raw.network(cursors.network);
  cursors.network = netPage.revision;
  if (netPage.entries.length > 0) {
    network.update((prev) => {
      const rows = new Map(prev.map((entry) => [entry.seq, entry]));
      for (const entry of netPage.entries) rows.set(entry.seq, entry);
      return Array.from(rows.values()).slice(-150);
    });
  }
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
    logs.set([]);
    errors.set([]);
    unseenErrors.set(0);
  },
  sampleFrames(): void {
    const page = raw.frames();
    frameSnapshot.set(page);
    if (page.revision !== framesRevision) {
      framesRevision = page.revision;
      frames.set(page.entries.slice(-120));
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

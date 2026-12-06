declare const __IMPASTO_JANK_STALL_MS__: number | undefined;

export const STALL_MS =
  typeof __IMPASTO_JANK_STALL_MS__ === "number" ? __IMPASTO_JANK_STALL_MS__ : 0;

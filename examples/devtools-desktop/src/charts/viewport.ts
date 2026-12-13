export type TimeWindow = [number, number];

export function sameWindow(a: TimeWindow, b: TimeWindow, eps = 1e-3): boolean {
  return Math.abs(a[0] - b[0]) <= eps && Math.abs(a[1] - b[1]) <= eps;
}

export function clampWindow([start, end]: TimeWindow, limits?: TimeWindow): TimeWindow {
  const span = Math.max(0, end - start);
  if (limits && limits[1] > limits[0]) {
    const [minBound, maxBound] = limits;
    const total = maxBound - minBound;
    if (span >= total) return [minBound, maxBound];
    const next = Math.max(minBound, Math.min(maxBound - span, start));
    return [next, next + span];
  }
  const next = Math.max(0, start);
  return [next, next + span];
}

export function zoomWindow(
  [start, end]: TimeWindow,
  scale: number,
  fraction: number,
  min = 0.1,
  max = 10_000,
  limits?: TimeWindow,
): TimeWindow {
  const anchor = Math.max(0, Math.min(1, fraction));
  const maxSpan = limits && limits[1] > limits[0] ? Math.min(max, limits[1] - limits[0]) : max;
  const minSpan = Math.min(min, maxSpan);
  const span = Math.max(minSpan, Math.min(maxSpan, (end - start) / scale));
  const next = start + (end - start - span) * anchor;
  return clampWindow([next, next + span], limits);
}

export function panWindow([start, end]: TimeWindow, fraction: number, limits?: TimeWindow): TimeWindow {
  const span = end - start;
  const next = start + fraction * span;
  return clampWindow([next, next + span], limits);
}

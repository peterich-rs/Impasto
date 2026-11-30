export type TimeWindow = [number, number];

export function zoomWindow([start, end]: TimeWindow, scale: number, fraction: number, min = 0.1, max = 10_000): TimeWindow {
  const anchor = Math.max(0, Math.min(1, fraction));
  const span = Math.max(min, Math.min(max, (end - start) / scale));
  const next = Math.max(0, start + (end - start - span) * anchor);
  return [next, next + span];
}

export function panWindow([start, end]: TimeWindow, fraction: number): TimeWindow {
  const span = end - start;
  const next = Math.max(0, start + fraction * span);
  return [next, next + span];
}

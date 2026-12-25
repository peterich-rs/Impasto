export function updateSizeSignal(
  sig: { (): { width: number; height: number }; set(v: { width: number; height: number }): void },
  next: { width: number; height: number },
): void {
  const cur = sig();
  if (cur.width !== next.width || cur.height !== next.height) {
    sig.set({ width: next.width, height: next.height });
  }
}

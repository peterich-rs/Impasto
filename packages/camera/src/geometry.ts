export type CameraContentMode = "cover" | "contain" | "fill";
type Size = { width: number; height: number };

/** Map points in the preview to UV in the oriented camera frame. */
export function mapPreviewPointToFrameUv(
  view: Size,
  frame: Size & { pixelAspectRatio: number },
  mode: CameraContentMode,
  point: { x: number; y: number },
): { u: number; v: number } | null {
  const width = frame.width * frame.pixelAspectRatio;
  if (![view.width, view.height, width, frame.height].every(n => Number.isFinite(n) && n > 0)) return null;
  if (!(point.x >= 0 && point.x <= view.width && point.y >= 0 && point.y <= view.height)) return null;
  if (mode === "fill") return { u: point.x / view.width, v: point.y / view.height };
  const scale = (mode === "cover" ? Math.max : Math.min)(view.width / width, view.height / frame.height);
  const w = width * scale, h = frame.height * scale;
  const u = (point.x - (view.width - w) / 2) / w;
  const v = (point.y - (view.height - h) / 2) / h;
  return u >= 0 && u <= 1 && v >= 0 && v <= 1 ? { u, v } : null;
}

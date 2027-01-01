import { cleanup, type Node, type Rect } from "impasto";
import { debug } from "impasto/debug";

/** Converts engine DragEnd velocity (`pt/ms`) into MotionTimeline spring/decay velocity (`pt/s`). */
export function dragVelocityToPerSec(vPtPerMs: number): number {
  return vPtPerMs * 1000;
}

/** Converts engine DragEnd velocity (`pt/ms`) into normalized `[0, 1]` progress velocity (`units/s`). */
export function dragVelocityToNormalizedPerSec(
  vPtPerMs: number,
  travelPt: number,
  direction: 1 | -1 = 1,
): number {
  const span = Math.max(1, Math.abs(travelPt));
  return (vPtPerMs * 1000 * direction) / span;
}

const targetNodes = new Map<string, Node>();

/** Registers a mounted semantic node by testID for live geometry lookup in the journey driver. */
export function registerTarget(id: string, node: Node | null): void {
  if (!node) {
    targetNodes.delete(id);
    return;
  }
  targetNodes.set(id, node);
  cleanup(() => {
    if (targetNodes.get(id) === node) {
      targetNodes.delete(id);
    }
  });
}

export function getTargetNode(id: string): Node | null {
  return targetNodes.get(id) ?? null;
}

export function getTargetRect(id: string): Rect | null {
  const node = targetNodes.get(id);
  if (!node) return null;
  try {
    const sr = node.sceneRect();
    const r = sr ?? debug.rect(node);
    if (r && Number.isFinite(r.x) && Number.isFinite(r.y) && r.width > 0 && r.height > 0) {
      return r;
    }
  } catch {
    return null;
  }
  return null;
}

export function clearTargetRegistry(): void {
  targetNodes.clear();
}

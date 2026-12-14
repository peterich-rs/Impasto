import { computed, type Accessor } from "impasto";
import * as core from "@app/devtools-core";
import type { WorkspaceState } from "../../state/workspace";

function sameRow(a: core.Row | undefined, b: core.Row | undefined): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.id === b.id &&
    a.name === b.name &&
    a.kind === b.kind &&
    a.detail === b.detail &&
    a.meta === b.meta &&
    a.depth === b.depth &&
    a.expandable === b.expandable &&
    a.atMs === b.atMs &&
    a.count === b.count &&
    a.nodeId === b.nodeId &&
    a.secondaryNodeId === b.secondaryNodeId
  );
}

/** Encapsulates frame-domain revision dependencies so UI components never juggle raw revs. */
export function createFrameQueries(
  ws: WorkspaceState,
  frameId: Accessor<string | undefined>,
  hideZero: Accessor<boolean>,
  range: Accessor<[string, string] | undefined>,
  baseline: Accessor<string | undefined>,
) {
  const revision = computed(() => {
    ws.frame();
    ws.generation();
    const id = frameId();
    return id ? core.frameRevision(id) : undefined;
  });

  const summary = computed(() => {
    revision();
    const id = frameId();
    return id ? core.getFrameSummary(id, hideZero()) ?? undefined : undefined;
  });

  const context = computed(() => {
    revision();
    ws.resource();
    const id = frameId();
    return id ? core.frameContext(id) : [];
  });

  const blocker = computed(() => context().find(row => row.kind === "block"), { equals: sameRow });

  const comparison = computed(() => {
    const ids = range();
    if (!ids) return undefined;
    ws.frame();
    ws.generation();
    return core.compareFrameRange(...ids);
  });

  const capturedSpans = computed(() => {
    revision();
    const id = frameId();
    return id ? core.frameSpanCapture(id) : undefined;
  });

  const omittedSpans = computed(() => {
    revision();
    const id = frameId();
    return id ? core.omittedSpans(id) : 0;
  });

  const diff = computed(() => {
    const a = baseline();
    const b = frameId();
    revision();
    return a && b ? core.diffFrames(a, b) : [];
  });

  const jsFields = computed(() => {
    revision();
    const id = frameId();
    return id ? core.getFrameJsFields(id) : [];
  });

  const repaintSummary = computed(() => {
    ws.repaint();
    ws.generation();
    const id = frameId();
    return id ? core.frameRepaintSummary(id) : [];
  });

  function groupFields(groupIndex: number, search: string): core.DetailField[] {
    revision();
    const id = frameId();
    return id ? core.getFrameGroupFields(id, groupIndex, search, hideZero()) : [];
  }

  return {
    revision,
    summary,
    context,
    blocker,
    comparison,
    capturedSpans,
    omittedSpans,
    diff,
    jsFields,
    repaintSummary,
    groupFields,
  };
}

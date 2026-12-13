import { computed, type Accessor } from "impasto";
import * as core from "@app/devtools-core";
import type { WorkspaceState } from "../../state/workspace";

/** Encapsulates JS Runtime revision dependencies so flamegraph, table, memory & GC stay in sync. */
export function createRuntimeQueries(
  ws: WorkspaceState,
  frameId: Accessor<string | undefined>,
) {
  const gcHistory = computed(() => {
    ws.runtime();
    ws.generation();
    return core.queryGcHistory();
  });

  const heapDetail = computed(() => {
    ws.runtime();
    ws.generation();
    return core.jsMemoryDetail();
  });

  const resourceDetail = computed(() => {
    ws.resource();
    ws.generation();
    return core.jsResourceDetail();
  });

  function profileRevision(): void {
    ws.generation();
    ws.resource();
    if (frameId()) ws.frame();
  }

  return {
    gcHistory,
    heapDetail,
    resourceDetail,
    profileRevision,
  };
}

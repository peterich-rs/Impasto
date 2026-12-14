import { computed, type Accessor } from "impasto";
import * as core from "@app/devtools-core";
import type { WorkspaceState } from "../../state/workspace";

/** Encapsulates network-domain revision dependencies & summary/detail queries. */
export function createNetworkQueries(
  ws: WorkspaceState,
  token: Accessor<string>,
  filter: {
    query: Accessor<string>;
    kind: Accessor<string>;
    status: Accessor<string>;
    sort: Accessor<string>;
  },
) {
  const summary = computed(() => {
    ws.network();
    ws.generation();
    const page = core.queryNetworkSlice(
      filter.query(),
      filter.kind(),
      filter.status(),
      filter.sort(),
      0,
      0,
    );
    return { total: page.total, bytes: page.bytes, ttfb: page.meanTtfb };
  });

  function section(name: string): core.DetailField[] {
    ws.network();
    ws.generation();
    const id = token();
    return id ? core.getNetworkDetail(id, name) : [];
  }

  const general = computed(() => section("general"));
  const connection = computed(() => section("connection"));
  const reqHeaders = computed(() => section("request_headers"));
  const resHeaders = computed(() => section("response_headers"));
  const responseState = computed(() => general().find(field => field.name === "state")?.value);
  const redirects = computed(() => {
    ws.network();
    ws.generation();
    const id = token();
    return id ? core.queryRedirects(id, 0, 24).rows : [];
  });

  function querySlice(offset: number, limit: number): core.NetworkSlice {
    ws.network();
    ws.generation();
    return core.queryNetworkSlice(
      filter.query(),
      filter.kind(),
      filter.status(),
      filter.sort(),
      offset,
      limit,
    );
  }

  return {
    summary,
    general,
    connection,
    reqHeaders,
    resHeaders,
    responseState,
    redirects,
    querySlice,
  };
}

import { computed, signal, effect, cleanup, selector, store, reconcile, isPending, Loading, ErrorBoundary, Image, View } from "impasto";
import * as core from "@app/devtools-core";
import { Badge, Bar, Divider, Empty, KeyValues, Label, Pane, Readable, Search, Section, Spacer, Tabs, Tool, bytes, ms } from "../components/ui";
import { SliceTable, TableRow } from "../components/SliceTable";
import { InteractiveCanvas } from "../charts/InteractiveCanvas";
import { PageLayout } from "../shell/PageLayout";
import { useWorkspace } from "../state/workspace";
import { createNetworkQueries } from "../features/network/queries";
import { DataGrid, InlineWaterfallBar, type DataColumn } from "../shared/data/DataGrid";

const inspectorTabs = [{ id: "timing", label: "Timing" }, { id: "headers", label: "Headers" },
  { id: "body", label: "Payload" }, { id: "ws", label: "WS frames" }];
const kinds = [{ id: "", label: "All" }, { id: "http", label: "HTTP" }, { id: "socket", label: "WS" }, { id: "image", label: "Images" }];
const statusFilters = [
  { id: "all", label: "All" },
  { id: "error", label: "Errors" },
  { id: "pending", label: "Pending" },
  { id: "2xx", label: "2xx" },
  { id: "4xx", label: "4xx" },
  { id: "5xx", label: "5xx" },
] as const;
const NETWORK_COLUMNS: readonly DataColumn[] = [
  { id: "status", label: "Status", width: 58, minWidth: 48, sortKey: "status" },
  { id: "method", label: "Verb", width: 46, minWidth: 40 },
  { id: "url", label: "Name / Path", width: 0, minWidth: 180, flex: true, sortKey: "start" },
  { id: "initiator", label: "Initiator", width: 72, minWidth: 52 },
  { id: "protocol", label: "Protocol", width: 60, minWidth: 48 },
  { id: "size", label: "Size", width: 64, minWidth: 52, sortKey: "size" },
  { id: "time", label: "Time", width: 68, minWidth: 56, sortKey: "time" },
  { id: "waterfall", label: "Waterfall", width: 92, minWidth: 64 },
];
const columnSizes = NETWORK_COLUMNS.map(col => col.width);

function statusTone(value: string) {
  if (/^[45]|failed/.test(value)) return "danger" as const;
  if (value.startsWith("2")) return "ok" as const;
  return "warn" as const;
}

function methodTone(value: string) {
  const upper = value.toUpperCase();
  if (upper === "GET") return "accent" as const;
  if (upper === "POST") return "ok" as const;
  if (upper === "PUT" || upper === "PATCH") return "warn" as const;
  if (upper === "DELETE") return "danger" as const;
  return "muted" as const;
}

function NetworkBody(props: { token: string; side: string; state?: string; height?: number }) {
  const ws = useWorkspace();
  const selectedMode = signal<{ forBody: core.BodySummary; mode: string } | undefined>(undefined);
  const expandAll = signal(false);
  const formatted = signal(false);
  const preview = signal("");
  const [expandedMap, setExpandedMap] = store<Record<number, boolean>>({});
  const expandedIds = computed(() => Object.keys(expandedMap).filter(key => expandedMap[Number(key)]).map(Number));
  const search = signal("");

  function releaseImage(path?: string | null) {
    if (!path) return;
    core.releaseBodyImage(path);
  }

  effect(() => {
    props.token;
    props.side;
    ws.generation();
    ws.live();
    props.state;
    expandAll.set(false);
    formatted.set(false);
    preview.set("");
    setExpandedMap(reconcile({}));
  });

  const body = computed<core.BodySummary>(async () => {
    const token = props.token;
    const side = props.side;
    ws.generation();
    ws.live();
    props.state;
    let stale = false;
    let imagePath: string | null | undefined;
    cleanup(() => {
      stale = true;
      releaseImage(imagePath);
    });
    const result = await core.fetchNetworkBody(token, side);
    if (stale) {
      releaseImage(result.imageSource);
      return result;
    }
    imagePath = result.imageSource;
    return result;
  });

  const bodyPending = () => isPending(() => body());
  const mode = computed(() => {
    const current = body();
    const chosen = selectedMode();
    return chosen && chosen.forBody === current ? chosen.mode : (current.mode === "text" ? "raw" : current.mode);
  });
  const setMode = (next: string) => selectedMode.set({ forBody: body(), mode: next });

  return <View class="flex-col flex-1 min-h-0" style={props.height != null ? { height: props.height } : undefined}>
    <ErrorBoundary
      fallback={(error, reset) => (
        <Empty
          title="Body unavailable"
          hint={
            error && typeof error === "object" && "message" in error && typeof (error as { message: unknown }).message === "string"
              ? (error as { message: string }).message
              : String(error)
          }
          action={<Tool size="sm" label="Retry" variant="outline" icon="refresh" onClick={reset} />}
        />
      )}
    >
      <Loading fallback={<Empty title="Loading body" />}>
        {() => {
          const value = body;
          return <If when={value().available} else={<Empty title="Body unavailable"
            hint={value().evicted ? "The target evicted this body before it was retrieved." : "The recording contains no bytes for this body."} />}>
            <Bar>
              <Tabs items={[...(value().mode === "json" ? [{ id: "json", label: "JSON tree" }] : []),
                ...(value().mode === "image" ? [{ id: "image", label: "Image" }] : []),
                { id: "raw", label: "Raw" }, { id: "hex", label: "Hex" }]} selected={mode()} select={setMode} />
              <If when={bodyPending()}><Badge label="Refreshing…" tone="accent" /></If>
              <Spacer /><Label subtle mono>{bytes(value().bytes)}</Label>
              <Tool label="Copy body" disabled={value().mode === "image" || value().mode === "hex"} onClick={() =>
                void ws.run(async () => ws.copy(await core.copyBodyText(props.token, props.side)))} />
            </Bar>
            <If when={value().truncated || value().evicted}><Bar>
              <Label tone="warn" lines={2}>{value().evicted ? "Original body evicted · showing retained preview" : "Showing a truncated capture"}</Label>
            </Bar></If>
            <Divider />
            <If when={mode() === "json"} else={
              <If when={mode() === "image" && value().imageSource} else={<SliceTable reset={`${props.token}|${props.side}|${mode()}`} empty="Empty payload"
                query={(offset, limit) => core.queryBodyRows(props.token, props.side, mode() === "hex" || value().mode === "hex", offset, limit)}
                render={row => <View class="flex-row h-[26px] items-center pl-2.5">
                  <Readable mono size={11} lines={1}>{row().name}</Readable>
                </View>} />
              }>
                <Section title="Captured image" detail={`${value().imageWidth} × ${value().imageHeight}`}>
                  <Image source={`external:${value().imageSource}`} accessibilityLabel="Captured response"
                    style={{ width: "100%", height: 220, objectFit: "contain" }} />
                </Section>
              </If>
            }>
              <Bar><Search value={search()} change={search.set} placeholder="Search keys and values" />
                <Tool label="Expand all" onClick={() => { setExpandedMap(reconcile({})); expandAll.set(true); }} />
                <Tool label="Collapse all" onClick={() => { setExpandedMap(reconcile({})); expandAll.set(false); }} />
                <Tool label={formatted() ? "Tree view" : "Formatted preview"} onClick={() => {
                  if (formatted()) formatted.set(false);
                  else void ws.run(async () => {
                    const token = props.token;
                    const side = props.side;
                    const text = await core.copyJsonNode(token, side, 0, false);
                    if (props.token === token && props.side === side) { preview.set(text.slice(0, 65536)); formatted.set(true); }
                  });
                }} />
              </Bar>
              <If when={!formatted()} else={<Pane><View class="p-2.5"><Readable mono>{preview()}</Readable></View></Pane>}>
                <SliceTable reset={search()} query={(offset, limit) => core.queryJsonRows(props.token, props.side, expandedIds(), expandAll(), search(), offset, limit)} itemType={row => (row?.expandable ? "branch" : "leaf")}
                  render={row => {
                    const rowIndex = () => Number(row().id);
                    return <TableRow showGuides row={row()} expanded={expandAll() !== Boolean(expandedMap[rowIndex()])}
                      actions={() => [true, false].map(path => ({ label: path ? "Copy JSON Pointer" : "Copy JSON value", run: () =>
                        void ws.run(async () => ws.copy(await core.copyJsonNode(props.token, props.side, rowIndex(), path))) }))}
                      onExpand={() => setExpandedMap(rowIndex(), !expandedMap[rowIndex()])} />;
                  }} />
              </If>
            </If>
          </If>;
        }}
      </Loading>
    </ErrorBoundary>
  </View>;
}

function SocketFrames(props: { token: string }) {
  const ws = useWorkspace();
  const direction = signal("");
  const search = signal("");
  const selected = signal("");
  const isSelectedFrame = selector(selected);
  const counters = computed(() => { ws.network(); return core.getNetworkDetail(props.token, "ws"); });
  const watermark = computed(() => `${props.token}:${counters().map(field => field.value).join(":")}`);
  let syncSeq = 0;
  const revision = computed<number>(async () => {
    watermark();
    const token = props.token;
    if (!ws.live()) return syncSeq;
    try {
      await core.refreshWsFrames(token);
      return ++syncSeq;
    } catch (error) {
      ws.setNotice(String(error));
      return syncSeq;
    }
  }, { initialValue: 0 });
  effect(() => { props.token; selected.set(""); });
  return <View class="flex-col flex-1 min-h-0">
    <Section title="Socket traffic"><KeyValues fields={counters()} /></Section>
    <Bar>
      <Tool label={direction() || "Both directions"} onClick={() => direction.set(direction() === "" ? "in" : direction() === "in" ? "out" : "")} />
      <Search value={search()} change={search.set} placeholder="Search frames" width={155} />
      <If when={isPending(() => revision())}><Badge label="Syncing…" tone="accent" /></If>
    </Bar>
    <Divider />
    <SliceTable reset={`${props.token}|${direction()}|${search()}`} query={(offset, limit) => {
      revision(); return core.queryWsFrames(props.token, direction(), search(), offset, limit);
    }} render={row => <TableRow row={row()} selected={isSelectedFrame(row().id)} onClick={() => selected.set(row().id)}>
      <Label mono subtle size={10}>{bytes(row().count)} · {row().atMs.toFixed(1)} ms {row().meta}</Label>
    </TableRow>} />
    <If when={selected()}>
      <Divider /><Bar><Label mono>{`Frame #${selected()}`}</Label><Spacer />
        <Tool label="Close frame body" icon="close" iconOnly onClick={() => selected.set("")} /></Bar>
      <View class="h-[195px] min-h-0 shrink-0"><NetworkBody token={props.token} side={`ws:${selected()}`} /></View>
    </If>
  </View>;
}

export function NetworkPage() {
  const ws = useWorkspace();
  const [query, setQuery] = ws.preference("network.query", "");
  const [kind, setKind] = ws.preference("network.kind", "");
  const [status, setStatus] = ws.preference("network.status", "all");
  const [sort, setSort] = ws.preference("network.sort", "start");
  const [widthsState, setWidthsState] = store<number[]>([...columnSizes]);
  const widths = () => widthsState;
  const column = (index: number) => ({ width: widthsState[index] || undefined, flex: index === 2 && !widthsState[2] ? 1 : undefined, minWidth: 0, overflow: "hidden" as const });
  const resize = (index: number, delta: number, measured: number) => setWidthsState(
    index,
    Math.max(38, Math.min(600, (widthsState[index] || measured) + delta)),
  );
  const token = signal("");
  const selectedUrl = signal("");
  const isSocket = signal(false);
  const tab = signal("timing");
  const hop = signal<number | undefined>(undefined);
  const isSelectedHop = selector(hop);
  const side = signal("response");
  const hoveredPhase = signal<core.Hit | undefined>(undefined);
  const queries = createNetworkQueries(ws, token, { query, kind, status, sort });
  const summary = queries.summary;
  let generation = ws.generation();
  effect(() => {
    const nextGen = ws.generation();
    if (nextGen === generation) return;
    generation = nextGen;
    token.set("");
    selectedUrl.set("");
    isSocket.set(false);
    hop.set(undefined);
    side.set("response");
    if (tab() === "ws") tab.set("timing");
  });
  ws.onClearScope("network", () => {
    const prevToken = token();
    const prevUrl = selectedUrl();
    const prevSocket = isSocket();
    token.set("");
    selectedUrl.set("");
    isSocket.set(false);
    hop.set(undefined);
    return () => {
      if (prevToken) token.set(prevToken);
      if (prevUrl) selectedUrl.set(prevUrl);
      isSocket.set(prevSocket);
    };
  });
  effect(() => {
    const intent = ws.intent();
    if (intent.kind !== "network") return;
    if (intent.token) token.set(intent.token);
    if (intent.status) setStatus(intent.status);
    tab.set(intent.tab ?? "timing");
  });
  function pick(entry: core.NetworkRow) {
    token.set(entry.id);
    selectedUrl.set(entry.url);
    ws.setCopyScope("network");
    hop.set(undefined);
    side.set("response");
    isSocket.set(entry.kind === "socket");
    if (entry.kind !== "socket" && tab() === "ws") tab.set("timing");
    ws.showInspector(true);
  }
  const reqHeaders = queries.reqHeaders;
  const resHeaders = queries.resHeaders;
  const url = (request: string) => core.getNetworkDetail(request, "general").find(field => field.name === "url")?.value;
  ws.bindCopy("network", () => selectedUrl() || (token() ? url(token()) : undefined));
  function requestActions(request: string) {
    return [
      { label: "Copy URL", run: () => void ws.copy(url(request) ?? "") },
      { label: "Copy as cURL", run: () => void ws.run(() => ws.copy(core.formatCurl(request))) },
      { label: "Copy as fetch", run: () => void ws.run(() => ws.copy(core.formatFetch(request))) },
      ...["request", "response"].map(side => ({
        label: `Copy ${side} headers`, run: () => void ws.copy(JSON.stringify(core.getNetworkDetail(request, `${side}_headers`), null, 2)),
      })),
      ...["request", "response"].map(side => ({ label: `Copy ${side} body`, run: () => void ws.run(async () => {
        await core.fetchNetworkBody(request, side);
        await ws.copy(await core.copyBodyText(request, side));
      }) })),
    ];
  }
  const responseState = queries.responseState;
  return <PageLayout title="Network" inspectorTitle="Request inspector" actions={<Label mono subtle>{summary().total} requests · {bytes(summary().bytes)}</Label>}
    inspector={() => <If when={token()} else={<Empty icon="network" tone="accent" title="Select a request" hint="Inspect the connection, redirect hops, redacted headers and captured payload." />}>
      <View class="flex-col flex-1 min-h-0">
        <View class="px-2 bg-sidebar/30 shrink-0">
          <Tabs variant="underline" items={inspectorTabs.filter(item => item.id !== "ws" || isSocket())} selected={tab()} select={tab.set} />
        </View>
        <Divider />
        <If when={tab() === "ws"} else={
          <If when={tab() === "body"} else={<Pane>
            <Section title={`Request #${token()}`}>
              <KeyValues fields={queries.general()} />
              <Tool size="sm" variant="outline" label="Copy as cURL" onClick={() => void ws.run(() => ws.copy(core.formatCurl(token())))} />
            </Section>
            <Divider />
            <If when={tab() === "headers"} else={<>
              <Section title="Timing" detail="Milliseconds">
                <InteractiveCanvas
                  label="Network waterfall"
                  height={162}
                  framed
                  tip={hoveredPhase() ? `${hoveredPhase()!.name} · ${hoveredPhase()!.detail}` : ""}
                  highlight={hoveredPhase()?.highlight ?? undefined}
                  project={(w, h) => {
                    ws.network(); return core.projectNetworkWaterfall(token(), hop() ?? null, w, h);
                  }}
                  onHover={point => {
                    hoveredPhase.set(
                      core.hitTestNetworkWaterfall(token(), hop() ?? null, point.x, point.y, point.width, point.height) ?? undefined,
                    );
                  }}
                  onLeave={() => hoveredPhase.set(undefined)}
                />
                <Each of={queries.redirects()} key={row => row.id}>{row =>
                  <Tool label={`Hop ${Number(row().id) + 1} · ${row().kind}`} active={isSelectedHop(Number(row().id))} onClick={() => hop.update(current => current === Number(row().id) ? undefined : Number(row().id))} />
                }</Each>
                <If when={hop() != null}><Label mono subtle lines={4}>{core.queryRedirects(token(), hop() ?? 0, 1).rows[0]?.detail}</Label></If>
              </Section>
              <Divider /><Section title="Connection"><KeyValues fields={queries.connection()} /></Section>
            </>}>
              <Section title="Request headers" fields={reqHeaders()}><KeyValues fields={reqHeaders()} /></Section>
              <Divider />
              <Section title="Response headers" fields={resHeaders()}><KeyValues fields={resHeaders()} /></Section>
            </If>
          </Pane>}>
            <Bar><Tabs items={[{ id: "request", label: "Request" }, { id: "response", label: "Response" }]} selected={side()} select={side.set} /></Bar>
            <NetworkBody token={token()} side={side()} state={responseState()} />
          </If>
        }><SocketFrames token={token()} /></If>
      </View>
    </If>}>
    <View class="px-4 py-2 bg-muted/35 flex-row items-center gap-2 flex-wrap shrink-0">
      <Tool
        size="sm"
        label="Clear"
        icon="trash"
        variant="outline"
        disabled={!ws.live()}
        onClick={() => ws.clearScope("network", "Cleared network log")}
      />
      <Tool size="sm" label="Export HAR" variant="outline" icon="export" onClick={() => void ws.saveFile(core.stageHarExport(Date.now()), "network.har", "har")} />
      <Search value={query()} change={setQuery} placeholder="Filter URL, headers or body" controller={ws.bindSearch} />
      <Tabs items={kinds} selected={kind()} select={setKind} />
      <Tabs items={statusFilters} selected={status() as typeof statusFilters[number]["id"]} select={setStatus} />
      <Spacer />
      <Label mono size={11} subtle>Mean TTFB {ms(summary().ttfb || null)}</Label>
    </View>
    <Divider />
    <DataGrid
      columns={NETWORK_COLUMNS}
      widths={widths}
      onResize={resize}
      sort={sort()}
      onSort={field => {
        const active = sort().split(":")[0] === field;
        setSort(active && !sort().endsWith(":asc") ? `${field}:asc` : field);
      }}
      reset={`${query()}|${kind()}|${status()}|${sort()}`}
      empty={query() || kind() || status() !== "all" ? "No requests match active filters" : "No network requests recorded"}
      emptyHint={query() || kind() || status() !== "all" ? "Clear the URL query or status filter to see all traffic." : undefined}
      emptyAction={query() || kind() || status() !== "all" ? (
        <Tool
          label="Reset filters"
          variant="outline"
          onClick={() => {
            const prev = { query: query(), kind: kind(), status: status() };
            setQuery(""); setKind(""); setStatus("all");
            ws.pushUndo("Reset network filters", () => {
              setQuery(prev.query); setKind(prev.kind); setStatus(prev.status);
            });
          }}
        />
      ) : undefined}
      query={queries.querySlice}
      itemType={row => row?.kind ?? "http"}
      selectedId={token()}
      onSelectRow={pick}
      onContextRow={row => ws.showMenu(requestActions(row.id))}
      renderRow={entry => (
        <>
          <View style={column(0)}><Badge label={entry().status} tone={statusTone(entry().status)} mono /></View>
          <View style={column(1)}><Label size={11} weight={600} mono tone={methodTone(entry().method || "—")}>{entry().method || "—"}</Label></View>
          <View style={column(2)}><Label size={11}>{entry().url || "—"}</Label></View>
          <View style={column(3)}><Label size={11} mono subtle>{entry().initiator || "—"}</Label></View>
          <View style={column(4)}><Label size={11} mono subtle>{entry().protocol ? (entry().reused ? `${entry().protocol} ↻` : entry().protocol) : "—"}</Label></View>
          <View style={column(5)}><Label size={11} mono subtle>{bytes(entry().bytes)}</Label></View>
          <View style={column(6)}><Label size={11} mono subtle>{ms(entry().elapsedMs)}</Label></View>
          <InlineWaterfallBar width={Math.max(25, widths()[7] - 4)} segments={entry().segments} />
        </>
      )}
    />
  </PageLayout>;
}

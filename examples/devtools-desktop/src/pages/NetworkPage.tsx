import { colorScheme, computed, signal, effect, cleanup, Canvas, Image, View, type Node } from "impasto";
import * as core from "@app/devtools-core";
import { Badge, Bar, Divider, Empty, KeyValues, Label, Pane, Readable, Search, Section, Spacer, Tabs, Tool, bytes, ms } from "../components/ui";
import { SliceTable, TableRow } from "../components/SliceTable";
import { InteractiveCanvas } from "../charts/InteractiveCanvas";
import { PageLayout } from "../shell/PageLayout";
import { useWorkspace } from "../state/workspace";
import { canvasPalette } from "../theme/tokens";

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
const columnSizes = [54, 42, 0, 64, 52, 56, 58, 76];
const sortFields = ["status", "", "start", "", "", "size", "time", ""];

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

function Waterfall(props: { segments: readonly number[]; width: number }) {
  return <Canvas class="shrink-0 bg-secondary/80 rounded-md" style={{ width: props.width, height: 12 }} draw={(ctx, size) => {
    const palette = canvasPalette(colorScheme()).buckets;
    for (let i = 0; i < props.segments.length; i += 3) {
      ctx.fillStyle = palette[props.segments[i + 2]];
      const x = props.segments[i] * size.width;
      const w = Math.max(2, props.segments[i + 1] * size.width);
      ctx.beginPath();
      ctx.roundRect(x, 2, w, size.height - 4, 2);
      ctx.fill();
    }
  }} />;
}

function NetworkBody(props: { token: string; side: string; state?: string; height?: number }) {
  const ws = useWorkspace();
  const body = signal<core.BodySummary | undefined>(undefined);
  const message = signal("");
  const mode = signal("raw");
  const expandAll = signal(false);
  const formatted = signal(false);
  const preview = signal("");
  const expanded = signal<number[]>([]);
  const search = signal("");
  effect(() => {
    const token = props.token;
    const side = props.side;
    ws.generation();
    ws.live();
    props.state;
    body.set(undefined);
    expandAll.set(false);
    formatted.set(false);
    preview.set("");
    expanded.set([]);
    message.set("");
    let active = true;
    void core.fetchNetworkBody(token, side).then(result => {
      if (!active) {
        releaseImage(result.imageSource);
        return;
      }
      body.set(result);
      mode.set(result.mode === "text" ? "raw" : result.mode);
    }, error => { if (active) message.set(String(error)); });
    return () => { active = false; };
  });
  function releaseImage(path?: string | null) {
    if (!path) return;
    core.releaseBodyImage(path);
  }
  effect(() => {
    const path = body()?.imageSource;
    cleanup(() => releaseImage(path));
  });
  return <View class="flex-col flex-1 min-h-0" style={props.height != null ? { height: props.height } : undefined}>
    <If when={body()} else={<Empty title={message() ? "Body unavailable" : "Loading body"} hint={message() || undefined} />}>
      {value => <If when={value().available} else={<Empty title="Body unavailable"
        hint={value().evicted ? "The target evicted this body before it was retrieved." : "The recording contains no bytes for this body."} />}>
        <Bar>
          <Tabs items={[...(value().mode === "json" ? [{ id: "json", label: "JSON tree" }] : []),
            ...(value().mode === "image" ? [{ id: "image", label: "Image" }] : []),
            { id: "raw", label: "Raw" }, { id: "hex", label: "Hex" }]} selected={mode()} select={mode.set} />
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
            <Tool label="Expand all" onClick={() => { expanded.set([]); expandAll.set(true); }} />
            <Tool label="Collapse all" onClick={() => { expanded.set([]); expandAll.set(false); }} />
            <Tool label={formatted() ? "Tree view" : "Formatted preview"} onClick={() => {
              if (formatted()) formatted.set(false);
              else void ws.run(async () => {
                const token = props.token;
                const side = props.side;
                const value = await core.copyJsonNode(token, side, 0, false);
                if (props.token === token && props.side === side) { preview.set(value.slice(0, 65536)); formatted.set(true); }
              });
            }} />
          </Bar>
          <If when={!formatted()} else={<Pane><View class="p-2.5"><Readable mono>{preview()}</Readable></View></Pane>}>
            <SliceTable reset={search()} query={(offset, limit) => core.queryJsonRows(props.token, props.side, expanded(), expandAll(), search(), offset, limit)}
              render={row => <TableRow row={row()} expanded={expandAll() !== expanded().includes(Number(row().id))}
                actions={() => [true, false].map(path => ({ label: path ? "Copy JSON Pointer" : "Copy JSON value", run: () =>
                  void ws.run(async () => ws.copy(await core.copyJsonNode(props.token, props.side, Number(row().id), path))) }))}
                onExpand={() => expanded.update(items => {
                  const index = Number(row().id);
                  return items.includes(index) ? items.filter(item => item !== index) : [...items, index];
                })} />} />
          </If>
        </If>
      </If>}
    </If>
  </View>;
}

function SocketFrames(props: { token: string }) {
  const ws = useWorkspace();
  const direction = signal("");
  const search = signal("");
  const selected = signal("");
  const revision = signal(0);
  const counters = computed(() => { ws.network(); return core.getNetworkDetail(props.token, "ws"); });
  const watermark = computed(() => `${props.token}:${counters().map(field => field.value).join(":")}`);
  effect(() => {
    watermark();
    const token = props.token;
    if (!ws.live()) return;
    let active = true;
    void core.refreshWsFrames(token).then(() => { if (active) revision.update(value => value + 1); },
      error => { if (active) ws.setNotice(String(error)); });
    return () => { active = false; };
  });
  effect(() => { props.token; selected.set(""); });
  return <View class="flex-col flex-1 min-h-0">
    <Section title="Socket traffic"><KeyValues fields={counters()} /></Section>
    <Bar>
      <Tool label={direction() || "Both directions"} onClick={() => direction.set(direction() === "" ? "in" : direction() === "in" ? "out" : "")} />
      <Search value={search()} change={search.set} placeholder="Search frames" width={155} />
    </Bar>
    <Divider />
    <SliceTable reset={`${props.token}|${direction()}|${search()}`} query={(offset, limit) => {
      revision(); return core.queryWsFrames(props.token, direction(), search(), offset, limit);
    }} render={row => <TableRow row={row()} selected={selected() === row().id} onClick={() => selected.set(row().id)}>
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
  const widths = signal(columnSizes);
  const column = (index: number) => ({ width: widths()[index] || undefined, flex: index === 2 && !widths()[2] ? 1 : undefined, minWidth: 0, overflow: "hidden" as const });
  const resize = (index: number, delta: number, measured: number) => widths.update(old => old.map((value, i) => i === index
    ? Math.max(38, Math.min(600, (value || measured) + delta)) : value));
  const token = signal("");
  const selectedUrl = signal("");
  const isSocket = signal(false);
  const tab = signal("timing");
  const hop = signal<number | undefined>(undefined);
  const side = signal("response");
  const summary = signal({ total: 0, bytes: 0, ttfb: 0 });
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
  const details = (section: string) => { ws.network(); return token() ? core.getNetworkDetail(token(), section) : []; };
  const reqHeaders = computed(() => details("request_headers"));
  const resHeaders = computed(() => details("response_headers"));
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
  const responseState = computed(() => details("general").find(field => field.name === "state")?.value);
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
              <KeyValues fields={details("general")} />
              <Tool size="sm" variant="outline" label="Copy as cURL" onClick={() => void ws.run(() => ws.copy(core.formatCurl(token())))} />
            </Section>
            <Divider />
            <If when={tab() === "headers"} else={<>
              <Section title="Timing" detail="Milliseconds">
                <InteractiveCanvas label="Network waterfall" height={162} framed project={(w, h) => {
                  ws.network(); return core.projectNetworkWaterfall(token(), hop() ?? null, w, h);
                }} />
                <Each of={(ws.network(), core.queryRedirects(token(), 0, 24).rows)} key={row => row.id}>{row =>
                  <Tool label={`Hop ${Number(row().id) + 1} · ${row().kind}`} active={hop() === Number(row().id)} onClick={() => hop.update(current => current === Number(row().id) ? undefined : Number(row().id))} />
                }</Each>
                <If when={hop() != null}><Label mono subtle lines={4}>{core.queryRedirects(token(), hop() ?? 0, 1).rows[0]?.detail}</Label></If>
              </Section>
              <Divider /><Section title="Connection"><KeyValues fields={details("connection")} /></Section>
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
        onClick={() => {
          const prevToken = token();
          const prevUrl = selectedUrl();
          token.set("");
          selectedUrl.set("");
          ws.clearScope("network", "Cleared network log", undefined, () => {
            if (prevToken) token.set(prevToken);
            if (prevUrl) selectedUrl.set(prevUrl);
          });
        }}
      />
      <Tool size="sm" label="Export HAR" variant="outline" icon="export" onClick={() => void ws.saveFile(core.stageHarExport(Date.now()), "network.har", "har")} />
      <Search value={query()} change={setQuery} placeholder="Filter URL, headers or body" controller={ws.bindSearch} />
      <Tabs items={kinds} selected={kind()} select={setKind} />
      <Tabs items={statusFilters} selected={status() as typeof statusFilters[number]["id"]} select={setStatus} />
      <Spacer />
      <Label mono size={11} subtle>Mean TTFB {ms(summary().ttfb || null)}</Label>
    </View>
    <Divider />
    <View class="flex-row bg-muted/75 h-[32px] px-2.5 items-center gap-1 shrink-0">
      <Each of={["Status", "Verb", "Name / Path", "Initiator", "Protocol", "Size", "Time", "Waterfall"]}>{(label, index) => {
        let header: Node | null = null;
        return <View ref={node => { header = node; }} class="flex-row items-center justify-between" style={column(index())}>
          <If when={sortFields[index()]} else={<Label subtle size={10} weight={600} uppercase>{label()}</Label>}>{field => {
            const active = () => sort().split(":")[0] === field();
            return <View class="flex-1 min-w-0 overflow-hidden flex-row items-center">
              <Tool size="sm" style={{ flexShrink: 1, minWidth: 0, maxWidth: "100%", justifyContent: "flex-start" }}
                label={`${label()}${active() ? sort().endsWith(":asc") ? " ↑" : " ↓" : ""}`}
                active={active()} onClick={() => setSort(active() && !sort().endsWith(":asc") ? `${field()}:asc` : field())} />
            </View>;
          }}</If>
          <View group="col" accessibilityLabel={`Resize ${label()}`} class="h-6 w-[7px] shrink-0 items-center justify-center cursor-col-resize"
            dragClaim="horizontal" onDragBy={dx => resize(index(), dx, header === null ? 160 : header.rect().width)}>
            <View class="w-px h-3.5 bg-border/80 group-hover/col:bg-primary transition-colors duration-150" />
          </View>
        </View>;
      }}</Each>
    </View>
    <Divider />
    <SliceTable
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
      query={(offset, limit) => {
      ws.network();
      const result = core.queryNetworkSlice(query(), kind(), status(), sort(), offset, limit);
      queueMicrotask(() => {
        const prev = summary();
        if (result.total !== prev.total || result.bytes !== prev.bytes || result.meanTtfb !== prev.ttfb) {
          summary.set({ total: result.total, bytes: result.bytes, ttfb: result.meanTtfb });
        }
      });
      return result;
    }} render={entry =>
      <View role="button" focusable state={{ selected: token() === entry().id }} accessibilityLabel={entry().url}
        onClick={() => pick(entry())} onSecondaryClick={() => ws.showMenu(requestActions(entry().id))}
        class="h-[28px] px-2.5 flex-row items-center gap-1 bg-background border-b border-border/35 hover:bg-accent/55 selected:bg-accent/85 cursor-pointer focus-visible:ring-1 focus-visible:ring-ring">
        <Each of={[
          entry().status, entry().method || "—", entry().url || "—", entry().initiator || "—", entry().protocol ? (entry().reused ? `${entry().protocol} ↻` : entry().protocol) : "—",
          bytes(entry().bytes), ms(entry().elapsedMs),
        ]} key={(_value, index) => index}>{(value, index) => <View style={column(index())}>
          <If when={index() === 0} else={
            <Label
              size={11}
              weight={index() === 1 ? 600 : 400}
              mono={index() !== 2}
              tone={index() === 1 ? methodTone(value()) : undefined}
              subtle={index() > 2}
            >
              {value()}
            </Label>
          }>
            <Badge label={value()} tone={statusTone(value())} mono />
          </If>
        </View>}</Each>
        <Waterfall width={Math.max(25, widths()[7] - 4)} segments={entry().segments} />
      </View>
    } />
  </PageLayout>;
}

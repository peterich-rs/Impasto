import { computed, signal, effect, cleanup, Canvas, Image, View, type Node } from "impasto";
import { Column, Pressable, Row } from "../components/ui.tsx";
import * as core from "@app/devtools-core";
import { Bar, Divider, Empty, KeyValues, Label, Pane, Readable, Search, Section, Spacer, Tabs, Tool, bytes, ms } from "../components/ui";
import { SliceTable, TableRow } from "../components/SliceTable";
import { InteractiveCanvas } from "../charts/InteractiveCanvas";
import { PageLayout } from "../shell/PageLayout";
import { useWorkspace } from "../state/workspace";
import { useTokens } from "../theme/tokens";

const inspectorTabs = [{ id: "timing", label: "Timing" }, { id: "headers", label: "Headers" },
  { id: "body", label: "Payload" }, { id: "ws", label: "WS frames" }];
const kinds = [{ id: "", label: "All" }, { id: "http", label: "HTTP" }, { id: "socket", label: "WS" }, { id: "image", label: "Images" }];
const statusFilters = ["all", "pending", "2xx", "3xx", "4xx", "5xx", "failed", "error"];
const columnSizes = [48, 38, 0, 62, 48, 52, 54, 72];
const sortFields = ["status", "", "start", "", "", "size", "time", ""];

function Waterfall(props: { segments: readonly number[]; width: number }) {
  const c = useTokens();
  return <Canvas style={{ width: props.width, height: 12, flexShrink: 0, backgroundColor: c().elevated, borderRadius: 2 }} draw={(ctx, size) => {
    for (let i = 0; i < props.segments.length; i += 3) {
      ctx.fillStyle = c().buckets[props.segments[i + 2]];
      ctx.fillRect(props.segments[i] * size.width, 1, Math.max(1, props.segments[i + 1] * size.width), size.height - 2);
    }
  }} />;
}

function NetworkBody(props: { token: string; side: string; state?: string; height?: number }) {
  const ws = useWorkspace();
  const c = useTokens();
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
  return <Column style={{ flex: 1, minHeight: 0, height: props.height }}>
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
          <Label tone={c().warn} lines={2}>{value().evicted ? "Original body evicted · showing retained preview" : "Showing a truncated capture"}</Label>
        </Bar></If>
        <Divider />
        <If when={mode() === "json"} else={
          <If when={mode() === "image" && value().imageSource} else={<SliceTable reset={`${props.token}|${props.side}|${mode()}`} empty="Empty payload"
            query={(offset, limit) => core.queryBodyRows(props.token, props.side, mode() === "hex" || value().mode === "hex", offset, limit)}
            render={row => <Row style={{ height: 26, alignItems: "center", paddingLeft: 10 }}>
              <Readable mono size={11} lines={1}>{row().name}</Readable>
            </Row>} />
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
          <If when={!formatted()} else={<Pane><View style={{ padding: 9 }}><Readable mono>{preview()}</Readable></View></Pane>}>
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
  </Column>;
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
  return <Column style={{ flex: 1, minHeight: 0 }}>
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
      <View style={{ height: 195, minHeight: 0, flexShrink: 0 }}><NetworkBody token={props.token} side={`ws:${selected()}`} /></View>
    </If>
  </Column>;
}

export function NetworkPage() {
  const ws = useWorkspace();
  const c = useTokens();
  const [query, setQuery] = ws.preference("network.query", "");
  const [kind, setKind] = ws.preference("network.kind", "");
  const [status, setStatus] = ws.preference("network.status", "all");
  const [sort, setSort] = ws.preference("network.sort", "start");
  const widths = signal(columnSizes);
  const column = (index: number) => ({ width: widths()[index] || undefined, flex: index === 2 && !widths()[2] ? 1 : undefined, minWidth: 0, overflow: "hidden" as const });
  const resize = (index: number, delta: number, measured: number) => widths.update(old => old.map((value, i) => i === index
    ? Math.max(38, Math.min(600, (value || measured) + delta)) : value));
  const token = signal("");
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
    ws.setCopyScope("network");
    hop.set(undefined);
    side.set("response");
    isSocket.set(entry.kind === "socket");
    if (entry.kind !== "socket" && tab() === "ws") tab.set("timing");
    ws.showInspector(true);
  }
  const details = (section: string) => { ws.network(); return token() ? core.getNetworkDetail(token(), section) : []; };
  const url = (request: string) => core.getNetworkDetail(request, "general").find(field => field.name === "url")?.value;
  ws.bindCopy("network", () => token() ? url(token()) : undefined);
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
    inspector={<If when={token()} else={<Empty title="Select a request" hint="Inspect the connection, redirect hops, redacted headers and captured payload." />}>
      <Column style={{ flex: 1, minHeight: 0 }}>
        <Bar><Tabs items={inspectorTabs.filter(item => item.id !== "ws" || isSocket())} selected={tab()} select={tab.set} /></Bar>
        <Divider />
        <If when={tab() === "ws"} else={
          <If when={tab() === "body"} else={<Pane>
            <Section title={`Request #${token()}`}>
              <KeyValues fields={details("general")} />
              <Tool label="Copy as cURL" onClick={() => void ws.run(() => ws.copy(core.formatCurl(token())))} />
            </Section>
            <Divider />
            <If when={tab() === "headers"} else={<>
              <Section title="Timing" detail="Milliseconds">
                <InteractiveCanvas label="Network waterfall" height={162} project={(w, h) => {
                  ws.network(); return core.projectNetworkWaterfall(token(), hop() ?? null, w, h);
                }} />
                <Each of={(ws.network(), core.queryRedirects(token(), 0, 24).rows)} key={row => row.id}>{row =>
                  <Tool label={`Hop ${Number(row().id) + 1} · ${row().kind}`} active={hop() === Number(row().id)} onClick={() => hop.update(current => current === Number(row().id) ? undefined : Number(row().id))} />
                }</Each>
                <If when={hop() != null}><Label mono subtle lines={4}>{core.queryRedirects(token(), hop() ?? 0, 1).rows[0]?.detail}</Label></If>
              </Section>
              <Divider /><Section title="Connection"><KeyValues fields={details("connection")} /></Section>
            </>}>
              <Section title="Request headers" fields={details("request_headers")}><KeyValues fields={details("request_headers")} /></Section>
              <Divider />
              <Section title="Response headers" fields={details("response_headers")}><KeyValues fields={details("response_headers")} /></Section>
            </If>
          </Pane>}>
            <Bar><Tabs items={[{ id: "request", label: "Request" }, { id: "response", label: "Response" }]} selected={side()} select={side.set} /></Bar>
            <NetworkBody token={token()} side={side()} state={responseState()} />
          </If>
        }><SocketFrames token={token()} /></If>
      </Column>
    </If>}>
    <Bar>
      <Tool label="Clear" disabled={!ws.live()} onClick={() => { token.set(""); void ws.run(() => core.clearSession("network")); }} />
      <Tool label="Export HAR" onClick={() => void ws.saveFile(core.stageHarExport(Date.now()), "network.har", "har")} />
      <Search value={query()} change={setQuery} placeholder="Filter URL, headers or body" controller={ws.bindSearch} />
      <Tabs items={kinds} selected={kind()} select={setKind} />
      <Tool label={status() === "all" ? "All statuses" : status()} onClick={() => setStatus(statusFilters[(statusFilters.indexOf(status()) + 1) % statusFilters.length])} />
      <Spacer />
      <Label mono size={11} subtle>Mean TTFB {ms(summary().ttfb || null)}</Label>
    </Bar>
    <Divider />
    <Row style={{ backgroundColor: c().panel, height: 30, paddingLeft: 8, paddingRight: 8, alignItems: "center", gap: 4 }}>
      <Each of={["Status", "Verb", "Name / Path", "Initiator", "Protocol", "Size", "Time", "Waterfall"]}>{(label, index) => {
        let header: Node | null = null;
        return <Row ref={node => { header = node; }} style={{ ...column(index()), alignItems: "center", justifyContent: "space-between" }}>
          <If when={sortFields[index()]} else={<Label subtle size={11}>{label()}</Label>}>{field => {
            const active = () => sort().split(":")[0] === field();
            return <View style={{ flex: 1, minWidth: 0, overflow: "hidden" }}>
              <Tool style={{ flexShrink: 1, minWidth: 0, maxWidth: "100%", justifyContent: "flex-start" }}
                label={`${label()}${active() ? sort().endsWith(":asc") ? " ↑" : " ↓" : ""}`}
                              active={active()} onClick={() => setSort(active() && !sort().endsWith(":asc") ? `${field()}:asc` : field())} />
            </View>;
          }}</If>
            <View accessibilityLabel={`Resize ${label()}`} style={{ height: 24, width: 5, flexShrink: 0, cursor: "col-resize", backgroundColor: c().border }}
              dragClaim="horizontal" onDragBy={dx => resize(index(), dx, header === null ? 160 : header.rect().width)} />
        </Row>;
      }}</Each>
    </Row>
    <Divider />
    <SliceTable reset={`${query()}|${kind()}|${status()}|${sort()}`} query={(offset, limit) => {
      ws.network();
      const result = core.queryNetworkSlice(query(), kind(), status(), sort(), offset, limit);
      queueMicrotask(() => summary.set({ total: result.total, bytes: result.bytes, ttfb: result.meanTtfb }));
      return result;
    }} render={entry =>
      <Pressable onSecondaryClick={() => ws.showMenu(requestActions(entry().id))} role="button" accessibilityLabel={entry().url} onClick={() => pick(entry())}
        style={{ height: 26, paddingLeft: 8, paddingRight: 8, flexDirection: "row", alignItems: "center", gap: 4,
          backgroundColor: token() === entry().id ? c().selected : c().canvas, cursor: "pointer" }}>
        <Each of={[
          entry().status, entry().method || "—", entry().url || "—", entry().initiator || "—", entry().protocol ? (entry().reused ? `${entry().protocol} ↻` : entry().protocol) : "—",
          bytes(entry().bytes), ms(entry().elapsedMs),
        ]} key={(_value, index) => index}>{(value, index) => <View style={column(index())}>
          <Label size={11} mono={index() !== 2} subtle={index() > 2}
            tone={index() === 0 ? (/^[45]|failed/.test(value()) ? c().danger : value().startsWith("2") ? c().ok : c().warn) : undefined}>{value()}</Label>
        </View>}</Each>
        <Waterfall width={Math.max(25, widths()[7] - 4)} segments={entry().segments} />
      </Pressable>
    } />
  </PageLayout>;
}

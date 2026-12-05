import { computed, signal, effect, untracked, View } from "impasto";
import { Column, Row } from "../components/ui.tsx";
import * as core from "@app/devtools-core";
import { InteractiveCanvas, type PlotSize } from "../charts/InteractiveCanvas";
import { zoomWindow, panWindow, type TimeWindow } from "../charts/viewport";
import { Legend } from "../charts/Tracks";
import { Bar, Divider, Empty, KeyValues, Label, Pane, Search, Section, Spacer, Tabs, Tool, bytes } from "../components/ui";
import { TableRow, SliceTable, useAsyncSlice } from "../components/SliceTable";
import { SourceLink } from "../components/SourceLink";
import { ConsoleDrawer } from "../shell/ConsoleDrawer";
import { PageLayout } from "../shell/PageLayout";
import { useWorkspace } from "../state/workspace";
import { useTokens } from "../theme/tokens";

const tabs = [{ id: "flamegraph", label: "CPU profile" }, { id: "memory", label: "Memory & GC" },
  { id: "resources", label: "Timers & promises" }, { id: "console", label: "Console & errors" }];
const modes = [{ id: "flame", label: "Flamegraph" }, { id: "top_down", label: "Top-down" }, { id: "bottom_up", label: "Bottom-up" }];
const heap: readonly [string, number][] = [["Objects", 48], ["Strings", 49], ["Atoms", 50], ["Shapes", 51], ["Functions", 52], ["Binary", 53], ["Other", 54]];

function ProfileTable(props: {
  mode: string; search: string; frame: string | null; selected?: string; pick: (row: core.Row) => void;
}) {
  const ws = useWorkspace();
  const { request } = useAsyncSlice((offset, limit) => {
    ws.resource();
    return core.queryProfileTable(props.mode, props.search, props.frame, offset, limit);
  }, { total: 0, rows: [] }, error => ws.setNotice(String(error)));
  return <SliceTable query={request} empty="No sampled functions" reset={`${props.mode}|${props.search}`} render={row =>
    <TableRow row={row()} selected={row().name === props.selected} onClick={() => props.pick(row())} />} />;
}

export function JsRuntimePage() {
  const ws = useWorkspace();
  const gcHistory = computed(() => { ws.runtime(); ws.generation(); return core.queryGcHistory(); });
  const c = useTokens();
  const tab = signal("flamegraph");
  const mode = signal("flame");
  const [query, setQuery] = ws.preference("runtime.search", "");
  const frame = signal<string | undefined>(undefined);
  const interval = signal(1000);
  const crumbs = signal<{ id: number; label: string }[]>([]);
  const zoom = () => crumbs().at(-1)?.id ?? 0;
  const window = signal<TimeWindow>([0, 1]);
  const heapWindow = signal<TimeWindow | undefined>(undefined);
  const heapBounds = signal<TimeWindow>([0, 0]);
  const heapTip = signal("");
  const heapHover = signal<number | undefined>(undefined);
  const memoryA = signal<number[]>([]);
  const memoryB = signal<number[]>([]);
  const snapshots = signal<{ id: number; values: number[] }[]>([]);
  let sequence = 0;
  function resetZoom() { crumbs.set([]); window.set([0, 1]); }
  function setView(range: TimeWindow) {
    const span = Math.min(1, range[1] - range[0]);
    const start = Math.max(0, Math.min(1 - span, range[0]));
    window.set([start, start + span]);
  }
  let dragging = false;
  const size = signal<PlotSize>({ width: 0, height: 0 });
  const plot = signal<core.ProjectedCanvas | undefined>(undefined);
  const hit = signal<core.Hit | undefined>(undefined);
  const tip = signal("");
  const gc = signal<core.DetailField[] | undefined>(undefined);
  let picked = 0;
  let menuRequest = 0;
  effect(() => {
    const intent = ws.intent();
    if (intent.kind !== "js") return;
    tab.set(intent.subTab ?? "flamegraph");
    frame.set(intent.frameId);
    if (intent.search != null) setQuery(intent.search);
    resetZoom();
  });
  effect(() => {
    ws.generation();
    heapWindow.set(undefined); memoryA.set([]); memoryB.set([]); snapshots.set([]); hit.set(undefined); resetZoom();
    if (ws.live()) untracked(() => { void ws.run(core.refreshJsRuntime); });
  });
  const capture = computed(() => ws.tick()?.latestCapture);
  effect(() => {
    const id = frame();
    const trace = capture();
    if (id && trace && ws.live() && core.captureContains(id)) void ws.run(() => core.loadFrameSpans(trace, id));
  });
  effect(() => {
    if (tab() !== "flamegraph" || mode() !== "flame" || !size().width) return;
    ws.resource();
    if (frame()) ws.frame();
    const request = { ...size(), frame: frame() ?? null, zoom: zoom(), query: query(), window: window() };
    let active = true;
    const timer = setTimeout(() => void core.projectFlamegraph(request.width, request.height, request.frame, request.zoom, request.query, ...request.window)
      .then(value => { if (active) plot.set(value); }, error => { if (active) ws.setNotice(String(error)); }), 20);
    return () => { active = false; clearTimeout(timer); };
  });

  async function sampling(next: boolean, period = interval()) {
    await core.setJsSampler(next, period, 32, 160);
    ws.setSampling(next);
    interval.set(period);
  }

  const hitAt = (point: PlotSize & { x: number; y: number }) =>
    core.hitTestFlamegraph(point.x, point.y, point.width, point.height, frame() ?? null, zoom(), query(), ...window());
  function selectFunction(value: core.Hit) {
    hit.set(value);
    const id = Number(value.id);
    if (id !== zoom()) {
      crumbs.update(old => [...old, { id, label: value.name }]);
      const generation = ws.generation();
      void ws.run(async () => {
        const path = await core.profileBreadcrumbs(frame() ?? null, id);
        if (ws.generation() === generation && zoom() === id && path.length) {
          crumbs.set(path.map(crumb => ({ id: Number(crumb.id), label: crumb.name })));
        }
      });
    }
    window.set([0, 1]);
    ws.showInspector(true);
    ws.setCopyScope("js");
  }
  function inspect(point: PlotSize & { x: number; y: number }, select: boolean) {
    const request = ++picked;
    const generation = ws.generation();
    void hitAt(point).then(value => {
      if (generation !== ws.generation() || (request !== picked && !select)) return;
      if (!select) { tip.set(value ? `${value.name} · ${value.detail}` : ""); return; }
      if (value) selectFunction(value);
    }, error => ws.setNotice(String(error)));
  }
  async function findFunction(direction: number) {
    const found = await core.searchProfile(frame() ?? null, query(), Number(hit()?.id) || 0, direction);
    if (!found) { ws.setNotice("No sampled function matches"); return; }
    resetZoom();
    selectFunction(found);
  }
  async function captureMemory(set: (values: number[]) => void) {
    const generation = ws.generation();
    const time = heapHover();
    if (ws.live() && time == null) await core.refreshJsRuntime();
    if (generation !== ws.generation()) return;
    const values = core.heapSample(time ?? null);
    if (!values.length) { ws.setNotice("No heap sample is retained"); return; }
    const snapshot = { id: ++sequence, values };
    snapshots.update(old => [...old.slice(-15), snapshot]);
    set(values);
  }
  ws.bindCopy("js", () => hit()?.path.join("\n") || hit()?.name);
  const heapDetail = computed(() => { ws.runtime(); return core.jsMemoryDetail(); });
  const currentMemory = (name: string) => Number(heapDetail().find(field => field.name === name)?.value) || 0;
  return <PageLayout title="JS Runtime" inspectorTitle="Runtime inspector"
    actions={<>
      <Tool label={ws.sampling() ? "Stop sampling" : "Start sampling"} active={ws.sampling()} disabled={!ws.live()} onClick={() => void ws.run(() => sampling(!ws.sampling()))} />
      <Tool label={`${interval()} µs`} disabled={!ws.live()} onClick={() => {
        const next = interval() === 500 ? 1000 : interval() === 1000 ? 2000 : 500;
        if (ws.sampling()) void ws.run(() => sampling(true, next)); else interval.set(next);
      }} />
      <Tool label="Run GC" disabled={!ws.live()} onClick={() => void ws.run(async () => { gc.set(await core.runJsGc()); ws.showInspector(true); })} />
      <Tool label={ws.tick()?.symbolsLoaded ? "Symbols loaded" : "Load symbols"} icon="open" onClick={() => void ws.openArtifact()} />
    </>}
    inspector={<Pane>
      <If when={hit()}>{selected => <><Section title="Selected function">
        <SourceLink text={selected().name} />
        <Label subtle mono>{selected().detail}</Label>
        <KeyValues fields={selected().fields} />
      </Section><Divider /></>}</If>
      <If when={gc()}>{selected => <><Section title="GC comparison">
        <KeyValues fields={selected()} /><Tool label="Close comparison" onClick={() => gc.set(undefined)} />
      </Section><Divider /></>}</If>
      <Section title="Heap detail"><KeyValues fields={heapDetail()} empty="Waiting for runtime samples" /></Section>
    </Pane>}>
    <Section title="Heap usage" detail={`${bytes(currentMemory("memory used size"))} used · ${bytes(currentMemory("malloc size"))} allocated`}>
      <InteractiveCanvas label="Heap allocation categories" height={128}
        interactive tip={heapTip()} onViewport={(start, end) => heapBounds.set([start, end])}
        project={(width, height) => { ws.runtime(); return core.projectJsMemoryChart(width, height, ...(heapWindow() ?? [0, 0] as TimeWindow)); }}
        onZoom={(scale, point) => { if (heapBounds()[1] > heapBounds()[0]) heapWindow.set(zoomWindow(heapBounds(), scale, point.x / point.width, 10, 600_000)); }}
        onWheel={(dx, dy, size) => { if (Math.abs(dx) > Math.abs(dy)) heapWindow.set(panWindow(heapBounds(), dx / size.width)); }}
        onHover={point => {
          const [start, end] = heapBounds();
          if (end <= start) return;
          const time = start + (end - start) * point.x / point.width;
          heapHover.set(time);
          const amounts = core.heapSample(time);
          const total = amounts.reduce((sum, value) => sum + value, 0);
          heapTip.set(amounts.map((value, index) => `${heap[index][0]} ${bytes(value)} (${(100 * value / Math.max(1, total)).toFixed(1)}%)`).join("\n"));
        }}
        onLeave={() => { heapHover.set(undefined); heapTip.set(""); }} onReset={() => heapWindow.set(undefined)} />
      <Legend entries={heap} />
    </Section>
    <Divider />
    <Bar><Tabs items={tabs} selected={tab()} select={tab.set} /></Bar>
    <Divider />
    <If when={tab() === "flamegraph"} else={
      <If when={tab() === "console"} else={
        <If when={tab() === "resources"} else={<Pane>
          <Section title="Heap snapshot comparison">
            <Bar><Tool label="Capture A" onClick={() => void ws.run(() => captureMemory(memoryA.set))} />
              <Tool label="Capture B" onClick={() => void ws.run(() => captureMemory(memoryB.set))} /></Bar>
            <If when={memoryA().length || memoryB().length} else={<Label subtle>Capture two samples to compare the seven heap categories.</Label>}>
              <Each of={heap}>{(item, index) => <Row style={{ justifyContent: "space-between", gap: 8 }}>
                <Label>{item()[0]}</Label><Label mono>{memoryA().length ? bytes(memoryA()[index()]) : "—"}</Label>
                <Label mono>{memoryB().length ? bytes(memoryB()[index()]) : "—"}</Label>
                <Label mono>{memoryA().length && memoryB().length ? `${memoryB()[index()] - memoryA()[index()] >= 0 ? "+" : "−"}${bytes(Math.abs(memoryB()[index()] - memoryA()[index()]))}` : "—"}</Label>
              </Row>}</Each>
            </If>
            <Each of={snapshots()} key={snapshot => snapshot.id}>{snapshot => <Row style={{ gap: 6, alignItems: "center" }}>
              <Label mono>{`Snapshot #${snapshot().id}`}</Label><Spacer />
              <Tool label="Use as A" active={memoryA() === snapshot().values} onClick={() => memoryA.set(snapshot().values)} />
              <Tool label="Use as B" active={memoryB() === snapshot().values} onClick={() => memoryB.set(snapshot().values)} />
            </Row>}</Each>
          </Section>
          <Divider />
          <Section title="GC history">
            <If when={gcHistory().length > 0} else={<Label subtle>No GC measurements retained</Label>}>
              <Each of={gcHistory()} key={row => row.id}>{row => <Tool label={`${row().name} · ${row().detail}`} onClick={() => {
                gc.set(core.gcDetail(Number(row().id))); ws.showInspector(true);
              }} />}</Each>
            </If>
          </Section>
        </Pane>}>
          <Column style={{ flex: 1, minHeight: 0 }}>
            <View style={{ height: 145 }}><Pane>
              <Section title="Async counters"><KeyValues fields={(ws.resource(), core.jsResourceDetail())} /></Section>
            </Pane></View>
            <Divider />
            <Bar><Label weight={600}>Active timers</Label></Bar>
            <SliceTable query={(offset, limit) => { ws.resource(); return core.queryTimers(offset, limit); }}
              render={row => <TableRow row={row()} />} />
          </Column>
        </If>
      }><ConsoleDrawer full /></If>
    }>
      <Bar>
        <Tabs items={modes} selected={mode()} select={mode.set} />
        <Search value={query()} change={setQuery} placeholder="Find a function" controller={ws.bindSearch} width={160} />
        <If when={query()}>
          <Tool label="Previous match" onClick={() => void ws.run(() => findFunction(-1))} />
          <Tool label="Next match" onClick={() => void ws.run(() => findFunction(1))} />
        </If>
        <If when={frame()}><Tool label={`Frame #${frame()} ×`} onClick={() => { frame.set(undefined); resetZoom(); }} active /></If>
        <Spacer />
        <If when={zoom() !== 0}><Tool label="Reset zoom" onClick={() => resetZoom()} /></If>
      </Bar>
      <If when={mode() === "flame"} else={<ProfileTable mode={mode()} search={query()} frame={frame() ?? null} selected={hit()?.name} pick={row => {
        hit.set({ id: row.id, name: row.name, detail: row.detail, fields: [], path: [] });
        ws.showInspector(true);
      }} />}>
        <Pane>
          <Bar><Tool label="All stacks" onClick={resetZoom} />
            <Each of={crumbs()}>{(crumb, index) => <Tool label={crumb().label.slice(0, 40)} icon="chevron" onClick={() => {
              crumbs.set(crumbs().slice(0, index() + 1)); window.set([0, 1]);
            }} />}</Each>
          </Bar>
          <InteractiveCanvas label="JavaScript CPU flamegraph" height={Math.max(260, plot()?.maxY ?? 0)} project={plot} onSize={size.set} tip={tip()}
            onHover={point => { if (plot()?.rectBuckets.length) inspect(point, false); }} onLeave={() => { picked++; tip.set(""); }}
            interactive onPress={() => { dragging = false; }}
            onZoom={(scale, point) => setView(zoomWindow(window(), scale, point.x / point.width, 0.002, 1))}
            onDrag={(point, dx) => { dragging = true; setView(panWindow(window(), -dx / point.width)); }}
            onWheel={(dx, dy, size) => { if (Math.abs(dx) > Math.abs(dy)) setView(panWindow(window(), dx / size.width)); }}
            onContext={(point, scenePoint) => void ws.run(async () => {
              const request = ++menuRequest;
              const intent = ws.intent();
              const generation = ws.generation();
              const selected = await hitAt(point);
              if (request !== menuRequest || intent !== ws.intent() || generation !== ws.generation() || tab() !== "flamegraph" || mode() !== "flame") return;
              if (selected) ws.showMenu([
                { label: "Copy symbol", run: () => void ws.copy(selected.name) },
                { label: "Copy full call stack", run: () => void ws.copy(selected.path.join("\n")) },
              ], scenePoint);
            })}
            onClick={point => { if (!dragging) inspect(point, true); }} onReset={resetZoom} />
          <If when={!plot()?.rectBuckets.length}>
            <Empty title="No samples in this window" hint="Start sampling and interact with the target, or select a frame captured with detailed JS sampling." />
          </If>
        </Pane>
      </If>
      <View style={{ height: 1, backgroundColor: c().border }} />
    </If>
  </PageLayout>;
}

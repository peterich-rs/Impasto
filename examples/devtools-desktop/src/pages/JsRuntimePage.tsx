import { For, Show, createMemo, createSignal, createTrackedEffect, untrack } from "solid-js";
import { Column, Row, View } from "@impasto/solid-ui";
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
  const gcHistory = createMemo(() => { ws.runtime(); ws.generation(); return core.queryGcHistory(); });
  const c = useTokens();
  const [tab, setTab] = createSignal("flamegraph");
  const [mode, setMode] = createSignal("flame");
  const [query, setQuery] = ws.preference("runtime.search", "");
  const [frame, setFrame] = createSignal<string>();
  const [interval, setIntervalUs] = createSignal(1000);
  const [crumbs, setCrumbs] = createSignal<{ id: number; label: string }[]>([]);
  const zoom = () => crumbs().at(-1)?.id ?? 0;
  const [window, setWindow] = createSignal<TimeWindow>([0, 1]);
  const [heapWindow, setHeapWindow] = createSignal<TimeWindow>();
  const [heapBounds, setHeapBounds] = createSignal<TimeWindow>([0, 0]);
  const [heapTip, setHeapTip] = createSignal("");
  const [heapHover, setHeapHover] = createSignal<number>();
  const [memoryA, setMemoryA] = createSignal<number[]>([]);
  const [memoryB, setMemoryB] = createSignal<number[]>([]);
  const [snapshots, setSnapshots] = createSignal<{ id: number; values: number[] }[]>([]);
  let sequence = 0;
  function resetZoom() { setCrumbs([]); setWindow([0, 1]); }
  function setView(range: TimeWindow) {
    const span = Math.min(1, range[1] - range[0]);
    const start = Math.max(0, Math.min(1 - span, range[0]));
    setWindow([start, start + span]);
  }
  let dragging = false;
  const [size, setSize] = createSignal<PlotSize>({ width: 0, height: 0 });
  const [plot, setPlot] = createSignal<core.ProjectedCanvas>();
  const [hit, setHit] = createSignal<core.Hit>();
  const [tip, setTip] = createSignal("");
  const [gc, setGc] = createSignal<core.DetailField[]>();
  let picked = 0;
  let menuRequest = 0;
  createTrackedEffect(() => {
    const intent = ws.intent();
    if (intent.kind !== "js") return;
    setTab(intent.subTab ?? "flamegraph");
    setFrame(intent.frameId);
    if (intent.search != null) setQuery(intent.search);
    resetZoom();
  });
  createTrackedEffect(() => {
    ws.generation();
    setHeapWindow(undefined); setMemoryA([]); setMemoryB([]); setSnapshots([]); setHit(undefined); resetZoom();
    if (ws.live()) untrack(() => { void ws.run(core.refreshJsRuntime); });
  });
  const capture = createMemo(() => ws.tick()?.latestCapture);
  createTrackedEffect(() => {
    const id = frame();
    const trace = capture();
    if (id && trace && ws.live() && core.captureContains(id)) void ws.run(() => core.loadFrameSpans(trace, id));
  });
  createTrackedEffect(() => {
    if (tab() !== "flamegraph" || mode() !== "flame" || !size().width) return;
    ws.resource();
    if (frame()) ws.frame();
    const request = { ...size(), frame: frame() ?? null, zoom: zoom(), query: query(), window: window() };
    let active = true;
    const timer = setTimeout(() => void core.projectFlamegraph(request.width, request.height, request.frame, request.zoom, request.query, ...request.window)
      .then(value => { if (active) setPlot(value); }, error => { if (active) ws.setNotice(String(error)); }), 20);
    return () => { active = false; clearTimeout(timer); };
  });

  async function sampling(next: boolean, period = interval()) {
    await core.setJsSampler(next, period, 32, 160);
    ws.setSampling(next);
    setIntervalUs(period);
  }

  const hitAt = (point: PlotSize & { x: number; y: number }) =>
    core.hitTestFlamegraph(point.x, point.y, point.width, point.height, frame() ?? null, zoom(), query(), ...window());
  function selectFunction(value: core.Hit) {
    setHit(value);
    const id = Number(value.id);
    if (id !== zoom()) {
      setCrumbs(old => [...old, { id, label: value.name }]);
      const generation = ws.generation();
      void ws.run(async () => {
        const path = await core.profileBreadcrumbs(frame() ?? null, id);
        if (ws.generation() === generation && zoom() === id && path.length) {
          setCrumbs(path.map(crumb => ({ id: Number(crumb.id), label: crumb.name })));
        }
      });
    }
    setWindow([0, 1]);
    ws.showInspector(true);
    ws.setCopyScope("js");
  }
  function inspect(point: PlotSize & { x: number; y: number }, select: boolean) {
    const request = ++picked;
    const generation = ws.generation();
    void hitAt(point).then(value => {
      if (generation !== ws.generation() || (request !== picked && !select)) return;
      if (!select) { setTip(value ? `${value.name} · ${value.detail}` : ""); return; }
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
    setSnapshots(old => [...old.slice(-15), snapshot]);
    set(values);
  }
  ws.bindCopy("js", () => hit()?.path.join("\n") || hit()?.name);
  const heapDetail = createMemo(() => { ws.runtime(); return core.jsMemoryDetail(); });
  const currentMemory = (name: string) => Number(heapDetail().find(field => field.name === name)?.value) || 0;
  return <PageLayout title="JS Runtime" inspectorTitle="Runtime inspector"
    actions={<>
      <Tool label={ws.sampling() ? "Stop sampling" : "Start sampling"} active={ws.sampling()} disabled={!ws.live()} onClick={() => void ws.run(() => sampling(!ws.sampling()))} />
      <Tool label={`${interval()} µs`} disabled={!ws.live()} onClick={() => {
        const next = interval() === 500 ? 1000 : interval() === 1000 ? 2000 : 500;
        if (ws.sampling()) void ws.run(() => sampling(true, next)); else setIntervalUs(next);
      }} />
      <Tool label="Run GC" disabled={!ws.live()} onClick={() => void ws.run(async () => { setGc(await core.runJsGc()); ws.showInspector(true); })} />
      <Tool label={ws.tick()?.symbolsLoaded ? "Symbols loaded" : "Load symbols"} icon="open" onClick={() => void ws.openArtifact()} />
    </>}
    inspector={<Pane>
      <Show when={hit()}>{selected => <><Section title="Selected function">
        <SourceLink text={selected().name} />
        <Label subtle mono>{selected().detail}</Label>
        <KeyValues fields={selected().fields} />
      </Section><Divider /></>}</Show>
      <Show when={gc()}>{selected => <><Section title="GC comparison">
        <KeyValues fields={selected()} /><Tool label="Close comparison" onClick={() => setGc(undefined)} />
      </Section><Divider /></>}</Show>
      <Section title="Heap detail"><KeyValues fields={heapDetail()} empty="Waiting for runtime samples" /></Section>
    </Pane>}>
    <Section title="Heap usage" detail={`${bytes(currentMemory("memory used size"))} used · ${bytes(currentMemory("malloc size"))} allocated`}>
      <InteractiveCanvas label="Heap allocation categories" height={128}
        interactive tip={heapTip()} onViewport={(start, end) => setHeapBounds([start, end])}
        project={(width, height) => { ws.runtime(); return core.projectJsMemoryChart(width, height, ...(heapWindow() ?? [0, 0] as TimeWindow)); }}
        onZoom={(scale, point) => { if (heapBounds()[1] > heapBounds()[0]) setHeapWindow(zoomWindow(heapBounds(), scale, point.x / point.width, 10, 600_000)); }}
        onWheel={(dx, dy, size) => { if (Math.abs(dx) > Math.abs(dy)) setHeapWindow(panWindow(heapBounds(), dx / size.width)); }}
        onHover={point => {
          const [start, end] = heapBounds();
          if (end <= start) return;
          const time = start + (end - start) * point.x / point.width;
          setHeapHover(time);
          const amounts = core.heapSample(time);
          const total = amounts.reduce((sum, value) => sum + value, 0);
          setHeapTip(amounts.map((value, index) => `${heap[index][0]} ${bytes(value)} (${(100 * value / Math.max(1, total)).toFixed(1)}%)`).join("\n"));
        }}
        onLeave={() => { setHeapHover(undefined); setHeapTip(""); }} onReset={() => setHeapWindow(undefined)} />
      <Legend entries={heap} />
    </Section>
    <Divider />
    <Bar><Tabs items={tabs} selected={tab()} select={setTab} /></Bar>
    <Divider />
    <Show when={tab() === "flamegraph"} fallback={
      <Show when={tab() === "console"} fallback={
        <Show when={tab() === "resources"} fallback={<Pane>
          <Section title="Heap snapshot comparison">
            <Bar><Tool label="Capture A" onClick={() => void ws.run(() => captureMemory(setMemoryA))} />
              <Tool label="Capture B" onClick={() => void ws.run(() => captureMemory(setMemoryB))} /></Bar>
            <Show when={memoryA().length || memoryB().length} fallback={<Label subtle>Capture two samples to compare the seven heap categories.</Label>}>
              <For each={heap}>{([name], index) => <Row style={{ justifyContent: "space-between", gap: 8 }}>
                <Label>{name}</Label><Label mono>{memoryA().length ? bytes(memoryA()[index()]) : "—"}</Label>
                <Label mono>{memoryB().length ? bytes(memoryB()[index()]) : "—"}</Label>
                <Label mono>{memoryA().length && memoryB().length ? `${memoryB()[index()] - memoryA()[index()] >= 0 ? "+" : "−"}${bytes(Math.abs(memoryB()[index()] - memoryA()[index()]))}` : "—"}</Label>
              </Row>}</For>
            </Show>
            <For each={snapshots()} keyed={snapshot => snapshot.id}>{snapshot => <Row style={{ gap: 6, alignItems: "center" }}>
              <Label mono>{`Snapshot #${snapshot().id}`}</Label><Spacer />
              <Tool label="Use as A" active={memoryA() === snapshot().values} onClick={() => setMemoryA(snapshot().values)} />
              <Tool label="Use as B" active={memoryB() === snapshot().values} onClick={() => setMemoryB(snapshot().values)} />
            </Row>}</For>
          </Section>
          <Divider />
          <Section title="GC history">
            <Show when={gcHistory().length > 0} fallback={<Label subtle>No GC measurements retained</Label>}>
              <For each={gcHistory()} keyed={row => row.id}>{row => <Tool label={`${row().name} · ${row().detail}`} onClick={() => {
                setGc(core.gcDetail(Number(row().id))); ws.showInspector(true);
              }} />}</For>
            </Show>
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
        </Show>
      }><ConsoleDrawer full /></Show>
    }>
      <Bar>
        <Tabs items={modes} selected={mode()} select={setMode} />
        <Search value={query()} change={setQuery} placeholder="Find a function" controller={ws.bindSearch} width={160} />
        <Show when={query()}>
          <Tool label="Previous match" onClick={() => void ws.run(() => findFunction(-1))} />
          <Tool label="Next match" onClick={() => void ws.run(() => findFunction(1))} />
        </Show>
        <Show when={frame()}><Tool label={`Frame #${frame()} ×`} onClick={() => { setFrame(undefined); resetZoom(); }} active /></Show>
        <Spacer />
        <Show when={zoom() !== 0}><Tool label="Reset zoom" onClick={() => resetZoom()} /></Show>
      </Bar>
      <Show when={mode() === "flame"} fallback={<ProfileTable mode={mode()} search={query()} frame={frame() ?? null} selected={hit()?.name} pick={row => {
        setHit({ id: row.id, name: row.name, detail: row.detail, fields: [], path: [] });
        ws.showInspector(true);
      }} />}>
        <Pane>
          <Bar><Tool label="All stacks" onClick={resetZoom} />
            <For each={crumbs()}>{(crumb, index) => <Tool label={crumb.label.slice(0, 40)} icon="chevron" onClick={() => {
              setCrumbs(crumbs().slice(0, index() + 1)); setWindow([0, 1]);
            }} />}</For>
          </Bar>
          <InteractiveCanvas label="JavaScript CPU flamegraph" height={Math.max(260, plot()?.maxY ?? 0)} project={plot} onSize={setSize} tip={tip()}
            onHover={point => { if (plot()?.rectBuckets.length) inspect(point, false); }} onLeave={() => { picked++; setTip(""); }}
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
          <Show when={!plot()?.rectBuckets.length}>
            <Empty title="No samples in this window" hint="Start sampling and interact with the target, or select a frame captured with detailed JS sampling." />
          </Show>
        </Pane>
      </Show>
      <View style={{ height: 1, backgroundColor: c().border }} />
    </Show>
  </PageLayout>;
}

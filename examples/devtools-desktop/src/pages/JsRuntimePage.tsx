import { cleanup, colorScheme, computed, isPending, selector, signal, effect, untracked, View } from "impasto";
import * as core from "@app/devtools-core";
import { InteractiveCanvas, type PlotSize } from "../charts/InteractiveCanvas";
import { zoomWindow, panWindow, sameWindow, type TimeWindow } from "../charts/viewport";
import { Legend } from "../charts/Tracks";
import { Badge, Bar, Card, Divider, Empty, KeyValues, Label, Pane, Search, Section, Spacer, Tabs, TileMatrix, Tool, bytes } from "../components/ui";
import { TableRow, SliceTable, usePrefetchedSlice } from "../components/SliceTable";
import { SourceLink } from "../components/SourceLink";
import { ConsoleDrawer } from "../shell/ConsoleDrawer";
import { PageLayout } from "../shell/PageLayout";
import { useWorkspace } from "../state/workspace";
import { canvasPalette } from "../theme/tokens";
import { createRuntimeQueries } from "../features/runtime/queries";

const tabs = [{ id: "flamegraph", label: "CPU profile" }, { id: "memory", label: "Memory & GC" },
  { id: "resources", label: "Timers & promises" }, { id: "console", label: "Console & errors" }];
const modes = [{ id: "flame", label: "Flamegraph" }, { id: "top_down", label: "Top-down" }, { id: "bottom_up", label: "Bottom-up" }];
const heap: readonly [string, number][] = [["Objects", 48], ["Strings", 49], ["Atoms", 50], ["Shapes", 51], ["Functions", 52], ["Binary", 53], ["Other", 54]];

function ProfileTable(props: {
  mode: string; search: string; frame: string | null; selected?: string; pick: (row: core.Row) => void;
}) {
  const ws = useWorkspace();
  const isSelectedFn = selector(() => props.selected);
  const { request, prefetchRange } = usePrefetchedSlice(
    (offset, limit) => core.queryProfileTable(props.mode, props.search, props.frame, offset, limit),
    error => ws.setNotice(String(error)),
    () => {
      ws.generation();
      ws.resource();
      if (props.frame) ws.frame();
      props.mode;
      props.search;
      props.frame;
    },
  );
  return (
    <SliceTable
      query={request}
      onPrefetch={prefetchRange}
      empty="No sampled functions"
      reset={`${props.mode}|${props.search}|${props.frame ?? ""}`}
      render={row => (
        <TableRow row={row()} selected={isSelectedFn(row().name)} onClick={() => props.pick(row())} />
      )}
    />
  );
}

export function JsRuntimePage() {
  const ws = useWorkspace();
  const tab = signal("flamegraph");
  const mode = signal("flame");
  const [query, setQuery] = ws.preference("runtime.search", "");
  const frame = signal<string | undefined>(undefined);
  const queries = createRuntimeQueries(ws, frame);
  const gcHistory = queries.gcHistory;
  const interval = signal(1000);
  const crumbs = signal<{ id: number; label: string }[]>([]);
  const zoom = () => crumbs().at(-1)?.id ?? 0;
  const window = signal<TimeWindow>([0, 1]);
  const heapWindow = signal<TimeWindow | undefined>(undefined);
  const heapBounds = signal<TimeWindow>([0, 0]);
  const heapFullBounds = signal<TimeWindow | undefined>(undefined);
  const heapTip = signal("");
  const heapHover = signal<number | undefined>(undefined);
  const memoryA = signal<number[]>([]);
  const memoryB = signal<number[]>([]);
  const isSnapA = selector(memoryA);
  const isSnapB = selector(memoryB);
  const snapshots = signal<{ id: number; values: number[] }[]>([]);
  let sequence = 0;
  function resetZoom() { crumbs.set([]); window.set([0, 1]); }
  function setView(range: TimeWindow): boolean {
    const prev = window();
    const span = Math.min(1, range[1] - range[0]);
    const start = Math.max(0, Math.min(1 - span, range[0]));
    const next: TimeWindow = [start, start + span];
    if (sameWindow(prev, next, 1e-6)) return false;
    window.set(next);
    return true;
  }
  const size = signal<PlotSize>({ width: 0, height: 0 });
  const plot = computed<core.ProjectedCanvas | undefined>(() => {
    if (tab() !== "flamegraph" || mode() !== "flame" || !size().width) return undefined;
    queries.profileRevision();
    const request = { ...size(), frame: frame() ?? null, zoom: zoom(), query: query(), window: window() };
    return new Promise<core.ProjectedCanvas | undefined>(resolve => {
      let cancelled = false;
      const timer = setTimeout(() => {
        if (cancelled) return;
        void core.projectFlamegraph(request.width, request.height, request.frame, request.zoom, request.query, ...request.window)
          .then(resolve, error => {
            if (!cancelled) ws.setNotice(String(error));
            resolve(undefined);
          });
      }, 20);
      cleanup(() => {
        cancelled = true;
        clearTimeout(timer);
      });
    });
  }, { initialValue: undefined });
  const hit = signal<core.Hit | undefined>(undefined);
  const hoveredBlock = signal<core.Hit | undefined>(undefined);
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
    if (ws.live()) untracked(() => {
      void ws.run(async () => {
        await core.refreshJsRuntime();
        if (ws.selfSnapshotFrozen()) ws.requestSnapshotSync();
      });
    });
  });
  const capture = ws.latestCapture;
  effect(() => {
    const id = frame();
    const trace = capture();
    if (id && trace && ws.live() && core.captureContains(id)) {
      void ws.run(async () => {
        await core.loadFrameSpans(trace, id);
        if (ws.selfSnapshotFrozen()) ws.requestSnapshotSync();
      });
    }
  });

  async function sampling(next: boolean, period = interval()) {
    const prevSampling = ws.sampling();
    const prevInterval = interval();
    ws.setSampling(next);
    interval.set(period);
    try {
      await core.setJsSampler(next, period, 32, 160);
    } catch (error) {
      ws.setSampling(prevSampling);
      interval.set(prevInterval);
      ws.setNotice(String(error), { tone: "danger" });
    }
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
      if (!select) { hoveredBlock.set(value ?? undefined); return; }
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
  const heapDetail = queries.heapDetail;
  const currentMemory = (name: string) => Number(heapDetail().find(field => field.name === name)?.value) || 0;
  const heapMatrixBuckets = computed(() => {
    ws.runtime();
    const pal = canvasPalette(colorScheme());
    const latest = core.heapSample(heapHover() ?? null);
    return heap.map(([label, colorIdx], idx) => {
      const value = latest[idx] ?? 0;
      return {
        label,
        value,
        formatted: bytes(value),
        color: pal.buckets[colorIdx] ?? pal.accent,
      };
    });
  });
  const heapTotalUsed = computed(() => {
    const sum = heapMatrixBuckets().reduce((acc, item) => acc + item.value, 0);
    return sum || currentMemory("memory used size");
  });
  const heapCapacity = computed(() => Math.max(heapTotalUsed(), currentMemory("malloc size"), 1024));
  return <PageLayout title="JS Runtime" inspectorTitle="Runtime inspector"
    actions={<>
      <Tool
        label={ws.sampling() ? "Stop sampling" : "Start sampling"}
        variant={ws.sampling() ? "danger" : "primary"}
        icon={ws.sampling() ? "stop" : "play"}
        active={ws.sampling()}
        disabled={!ws.live()}
        onClick={() => void sampling(!ws.sampling())}
      />
      <Tool
        label={`${interval()} µs`}
        icon="clock"
        variant="outline"
        disabled={!ws.live()}
        onClick={() => {
          const next = interval() === 500 ? 1000 : interval() === 1000 ? 2000 : 500;
          if (ws.sampling()) void sampling(true, next); else interval.set(next);
        }}
      />
      <Tool label="Run GC" icon="bolt" variant="outline" disabled={!ws.live()} onClick={() => void ws.run(async () => { gc.set(await core.runJsGc()); ws.showInspector(true); })} />
      <Tool label={ws.symbolsLoaded() ? "Symbols loaded" : "Load symbols"} tone={ws.symbolsLoaded() ? "ok" : undefined} variant="outline" icon={ws.symbolsLoaded() ? "check" : "open"} onClick={() => void ws.openArtifact()} />
    </>}
    inspector={() => <Pane>
      <If when={hit()}>{selected => <><Section title="Selected function">
        <SourceLink text={selected().name} />
        <Label subtle mono>{selected().detail}</Label>
        <KeyValues fields={selected().fields} />
      </Section><Divider /></>}</If>
      <If when={gc()}>{selected => <><Section title="GC comparison">
        <KeyValues fields={selected()} /><Tool size="sm" label="Close comparison" onClick={() => gc.set(undefined)} />
      </Section><Divider /></>}</If>
      <Section title="Heap detail"><KeyValues fields={heapDetail()} empty="Waiting for runtime samples" /></Section>
    </Pane>}>
    <View class="p-3 pb-2 shrink-0">
      <Card class="p-3.5 gap-2.5 flex-col">
        <View class="flex-row items-center justify-between">
          <Label size={13} weight={600}>Heap usage</Label>
          <Label size={11} mono subtle>{`${bytes(currentMemory("memory used size"))} used · ${bytes(currentMemory("malloc size"))} allocated`}</Label>
        </View>
        <InteractiveCanvas
          label="Heap allocation categories"
          height={124}
          interactive
          framed
          inertia
          tip={heapTip()}
          onViewport={(start, end) => {
            heapBounds.set([start, end]);
            if (!heapWindow() && end > start) heapFullBounds.set([start, end]);
          }}
          project={(width, height) => { ws.runtime(); return core.projectJsMemoryChart(width, height, ...(heapWindow() ?? [0, 0] as TimeWindow)); }}
          onZoom={(scale, point) => {
            const current = heapBounds();
            if (current[1] <= current[0]) return;
            const next = zoomWindow(current, scale, point.x / Math.max(1, point.width), 10, 600_000, heapFullBounds());
            if (!sameWindow(current, next)) heapWindow.set(next);
          }}
          onPan={(dx, _dy, size) => {
            const current = heapBounds();
            if (current[1] <= current[0] || size.width <= 0) return false;
            const next = panWindow(current, -dx / size.width, heapFullBounds());
            if (sameWindow(current, next)) return false;
            heapWindow.set(next);
            return true;
          }}
          onHover={point => {
            const [start, end] = heapBounds();
            if (end <= start) return;
            const time = start + (end - start) * point.x / point.width;
            heapHover.set(time);
            const amounts = core.heapSample(time);
            const total = amounts.reduce((sum, value) => sum + value, 0);
            heapTip.set(amounts.map((value, index) => heap[index] ? `${heap[index][0]} ${bytes(value)} (${(100 * value / Math.max(1, total)).toFixed(1)}%)` : "").filter(Boolean).join("\n"));
          }}
          onLeave={() => { heapHover.set(undefined); heapTip.set(""); }}
          onReset={() => heapWindow.set(undefined)}
        />
        <Legend entries={heap} />
      </Card>
    </View>
    <View class="px-4 bg-card/35 shrink-0">
      <Tabs variant="underline" items={tabs} selected={tab()} select={tab.set} />
    </View>
    <Divider />
    <If when={tab() === "flamegraph"} else={
      <If when={tab() === "console"} else={
        <If when={tab() === "resources"} else={<Pane>
          <View class="flex-col gap-3.5 p-3.5">
            <If when={heapTotalUsed() > 0}>
              <TileMatrix
                title="Heap allocation"
                summary={`${bytes(heapTotalUsed())} used · ${bytes(heapCapacity())} allocator footprint`}
                buckets={heapMatrixBuckets()}
                capacity={heapCapacity()}
                footerHint="QuickJS live heap categories · malloc size reflects current allocator footprint"
                action={
                  <Tool
                    size="sm"
                    label="Run GC now"
                    variant="outline"
                    icon="bolt"
                    disabled={!ws.live()}
                    onClick={() => void ws.run(async () => { gc.set(await core.runJsGc()); ws.showInspector(true); })}
                  />
                }
              />
            </If>
            <Card class="p-4 gap-3 flex-col">
              <View class="flex-row items-center justify-between gap-2 flex-wrap">
                <Label size={13} weight={600}>Heap snapshot comparison</Label>
                <View class="flex-row gap-1.5 flex-wrap">
                  <Tool size="sm" label="Capture A" variant="outline" onClick={() => void ws.run(() => captureMemory(memoryA.set))} />
                  <Tool size="sm" label="Capture B" variant="outline" onClick={() => void ws.run(() => captureMemory(memoryB.set))} />
                </View>
              </View>
              <If when={memoryA().length || memoryB().length} else={<Label subtle>Capture two samples to compare the seven heap categories.</Label>}>
                <View class="flex-col gap-1">
                  <View class="flex-row items-center gap-2 pb-1 border-b border-border">
                    <View class="flex-1 min-w-0"><Label size={10} weight={600} subtle uppercase>Category</Label></View>
                    <View class="w-20 items-end"><Label size={10} weight={600} subtle uppercase>Snapshot A</Label></View>
                    <View class="w-20 items-end"><Label size={10} weight={600} subtle uppercase>Snapshot B</Label></View>
                    <View class="w-20 items-end"><Label size={10} weight={600} subtle uppercase>Delta</Label></View>
                  </View>
                  <Each of={heap}>{(item, index) => {
                    const delta = () => memoryB()[index()] - memoryA()[index()];
                    const hasBoth = () => memoryA().length > 0 && memoryB().length > 0;
                    return (
                      <View class="flex-row items-center gap-2 py-1 border-b border-border/35">
                        <View class="flex-1 min-w-0"><Label size={12}>{item()[0]}</Label></View>
                        <View class="w-20 items-end"><Label mono size={11}>{memoryA().length ? bytes(memoryA()[index()]) : "—"}</Label></View>
                        <View class="w-20 items-end"><Label mono size={11}>{memoryB().length ? bytes(memoryB()[index()]) : "—"}</Label></View>
                        <View class="w-20 items-end">
                          <Label mono size={11} tone={hasBoth() ? (delta() > 0 ? "danger" : delta() < 0 ? "ok" : "muted") : "muted"}>
                            {hasBoth() ? `${delta() >= 0 ? "+" : "−"}${bytes(Math.abs(delta()))}` : "—"}
                          </Label>
                        </View>
                      </View>
                    );
                  }}</Each>
                </View>
              </If>
              <Each of={snapshots()} key={snapshot => snapshot.id}>{snapshot => <View class="flex-row gap-1.5 items-center">
                <Label mono size={11}>{`Snapshot #${snapshot().id}`}</Label><Spacer />
                <Tool size="sm" label="Use as A" variant="outline" active={isSnapA(snapshot().values)} onClick={() => memoryA.set(snapshot().values)} />
                <Tool size="sm" label="Use as B" variant="outline" active={isSnapB(snapshot().values)} onClick={() => memoryB.set(snapshot().values)} />
              </View>}</Each>
            </Card>
            <Card class="p-4 gap-2.5 flex-col">
              <Label size={13} weight={600}>GC history</Label>
              <If when={gcHistory().length > 0} else={<Label subtle>No GC measurements retained</Label>}>
                <View class="flex-row flex-wrap gap-1.5">
                  <Each of={gcHistory()} key={row => row.id}>{row => <Tool size="sm" variant="outline" label={`${row().name} · ${row().detail}`} onClick={() => {
                    gc.set(core.gcDetail(Number(row().id))); ws.showInspector(true);
                  }} />}</Each>
                </View>
              </If>
            </Card>
          </View>
        </Pane>}>
          <View class="flex-col flex-1 min-h-0">
            <View class="h-[145px]"><Pane>
              <Section title="Async counters"><KeyValues fields={queries.resourceDetail()} /></Section>
            </Pane></View>
            <Divider />
            <Bar><Label size={12} weight={600}>Active timers</Label></Bar>
            <SliceTable query={(offset, limit) => { ws.resource(); return core.queryTimers(offset, limit); }}
              render={row => <TableRow row={row()} />} />
          </View>
        </If>
      }><ConsoleDrawer full /></If>
    }>
      <View class="px-4 py-2 bg-muted/35 flex-row items-center gap-2 flex-wrap shrink-0">
        <Tabs items={modes} selected={mode()} select={mode.set} />
        <Search value={query()} change={setQuery} placeholder="Find a function" controller={ws.bindSearch} width={175} />
        <If when={query()}>
          <Tool size="sm" variant="outline" label="Previous match" icon="left" iconOnly onClick={() => void ws.run(() => findFunction(-1))} />
          <Tool size="sm" variant="outline" label="Next match" icon="chevron" iconOnly onClick={() => void ws.run(() => findFunction(1))} />
        </If>
        <If when={frame()}><Tool size="sm" variant="outline" label={`Frame #${frame()} ×`} onClick={() => { frame.set(undefined); resetZoom(); }} active /></If>
        <Spacer />
        <If when={zoom() !== 0}><Tool size="sm" variant="outline" label="Reset zoom" onClick={() => resetZoom()} /></If>
      </View>
      <Divider />
      <If when={mode() === "flame"} else={<ProfileTable mode={mode()} search={query()} frame={frame() ?? null} selected={hit()?.name} pick={row => {
        hit.set({ id: row.id, name: row.name, detail: row.detail, fields: [], path: [] });
        ws.showInspector(true);
      }} />}>
        <Pane>
          <View class="px-3.5 py-2 flex-row items-center gap-1 flex-wrap">
            <Tool size="sm" variant="outline" label="All stacks" onClick={resetZoom} />
            <Each of={crumbs()}>{(crumb, index) => <Tool size="sm" label={crumb().label.slice(0, 40)} icon="chevron" onClick={() => {
              crumbs.set(crumbs().slice(0, index() + 1)); window.set([0, 1]);
            }} />}</Each>
            <If when={isPending(() => plot())}><Badge label="Projecting…" tone="accent" /></If>
          </View>
          <View class="px-3.5 pb-3">
            <InteractiveCanvas
              label="JavaScript CPU flamegraph"
              height={Math.max(260, plot()?.maxY ?? 0)}
              project={plot}
              framed
              previewPan
              interactive
              onSize={size.set}
              tip={hoveredBlock() ? `${hoveredBlock()!.name} · ${hoveredBlock()!.detail}` : ""}
              highlight={hoveredBlock()?.highlight ?? undefined}
              onHover={point => { if (plot()?.rectBuckets.length) inspect(point, false); }}
              onLeave={() => { picked++; hoveredBlock.set(undefined); }}
              onZoom={(scale, point) => { setView(zoomWindow(window(), scale, point.x / Math.max(1, point.width), 0.002, 1, [0, 1])); }}
              onPan={(dx, _dy, s) => setView(panWindow(window(), -dx / Math.max(1, s.width), [0, 1]))}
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
              onClick={point => inspect(point, true)}
              onReset={resetZoom}
            />
          </View>
          <If when={!plot()?.rectBuckets.length}>
            <View class="p-3">
              <Empty
                framed
                icon="js"
                tone="accent"
                title="No samples in this window"
                hint="Start CPU sampling and interact with the target, or select a frame captured with detailed JS sampling."
                action={ws.live() && !ws.sampling() ? (
                  <Tool label="Start sampling" variant="primary" icon="play" onClick={() => void sampling(true)} />
                ) : undefined}
              />
            </View>
          </If>
        </Pane>
      </If>
      <Divider />
    </If>
  </PageLayout>;
}

import { colorScheme, computed, isPending, reconcile, signal, store, effect, untracked, View } from "impasto";
import * as core from "@app/devtools-core";
import { panWindow, sameWindow, zoomWindow, type TimeWindow } from "../charts/viewport";
import { InteractiveCanvas } from "../charts/InteractiveCanvas";
import { Legend } from "../charts/Tracks";
import { Badge, Bar, Card, Divider, Empty, KeyValues, Label, MetricCard, Pane, ProportionBar, Readable, Search, Section, Spacer, StatusPill, Tabs, Tool, ms } from "../components/ui";
import { Icon } from "../components/Icons";
import { SliceTable, TableRow } from "../components/SliceTable";
import { PageLayout } from "../shell/PageLayout";
import { formatCadence, useWorkspace } from "../state/workspace";
import { canvasPalette } from "../theme/tokens";
import { FrameBlock } from "./FrameBlock";
import { createFrameQueries } from "../features/frames/queries";

const inspectorTabs = [
  { id: "breakdown", label: "Breakdown" },
  { id: "repaints", label: "Repainted views" },
  { id: "js", label: "JS & reactive" },
];
const pageTabs = [
  { id: "timeline", label: "Timeline" },
  { id: "capture", label: "Capture summary" },
];
const FRAME_GROUPS = [
  "Budget & Cadence",
  "UI & Script",
  "Layout & Text",
  "Record & Canvas",
  "Raster & GPU",
  "Resources & Cache",
] as const;
const frameLegend: readonly [string, number][] = [
  ["Script", 0], ["Layout", 1], ["Record", 2], ["Other CPU", 3],
  ["Raster", 4], ["GPU", 5], ["Compositor", 6], ["Over budget / missed present", 7],
];
const paintPaths = ["", "fast_layer_patch", "picture_patch", "full_picture_rebuild", "canvas_redraw"];

function sameHitRect(a: core.HitRect | undefined, b: core.HitRect | undefined): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.x === b.x && a.y === b.y && a.w === b.w && a.h === b.h;
}

function sameHit(a: core.Hit | undefined, b: core.Hit | undefined): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.id === b.id &&
    a.name === b.name &&
    a.detail === b.detail &&
    sameHitRect(a.highlight ?? undefined, b.highlight ?? undefined)
  );
}

function sameRange(
  a: [number, number] | undefined,
  b: [number, number] | undefined,
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return a[0] === b[0] && a[1] === b[1];
}

export function resolveStepAnchor(
  focus: string | undefined,
  latestFrame: string | undefined,
): string | null {
  return focus ?? latestFrame ?? null;
}

export function FramesPage() {
  const ws = useWorkspace();
  const focus = signal<string | undefined>(undefined);
  const range = signal<[string, string] | undefined>(undefined);
  const pitch = signal(6);
  const stripWidth = signal(0);
  const skip = signal(0);
  const timeline = signal<[number, number]>([0, 0]);
  const hoveredStrip = signal<core.Hit | undefined>(undefined, { equals: sameHit });
  const hoveredSpan = signal<core.Hit | undefined>(undefined, { equals: sameHit });
  const timelineCursor = signal<{ frac: number; ms: number } | undefined>(undefined);
  const timelineView = signal<TimeWindow>([0, 0]);
  const timelineFit = signal(0);
  const [jank, setJank] = ws.preference("frames.problemType", "any");
  const baseline = signal<string | undefined>(undefined);
  const fieldSearch = signal("");
  const hideZero = signal(false);
  const [openGroups, setOpenGroups] = store<Record<number, boolean>>({ 0: true });
  const selectedSpan = signal<{ frameId: string; hit: core.Hit } | undefined>(undefined);
  ws.onClearScope("frames", () => {
    const prevFocus = focus();
    const prevBaseline = baseline();
    followLatest();
    baseline.set(undefined);
    return () => {
      if (prevFocus) choose(prevFocus);
      if (prevBaseline) baseline.set(prevBaseline);
    };
  });
  const mode = signal("timeline");
  const repaintPath = signal("");
  const repaintSort = signal("");
  let stripDelta = 0;
  const capture = ws.latestCapture;
  const count = ws.frameCount;
  const hasFrames = computed(() => count() > 0);
  const frame = computed(() => focus() ?? ws.latestFrame());
  const isFollowing = computed(() => !focus() && skip() === 0 && !range());
  const span = computed(() => {
    const current = selectedSpan();
    return current && current.frameId === frame() ? current.hit : undefined;
  });
  const queries = createFrameQueries(ws, frame, hideZero, range, baseline);
  const frameRevision = queries.revision;

  function choose(id: string | null | undefined) {
    if (!id) return;
    focus.set(id);
    const index = core.locateFrame(id);
    const columns = Math.max(1, Math.floor(stripWidth() / pitch()));
    const start = Math.max(0, count() - columns - skip());
    if (index != null && stripWidth() > 0 && (index < start || index >= start + columns)) {
      skip.set(Math.max(0, Math.min(count() - columns, count() - index - Math.ceil(columns / 2))));
    }
    ws.setCopyScope("frame");
    range.set(undefined);
    selectedSpan.set(undefined);
    timeline.set([0, 0]);
    timelineView.set([0, 0]);
    timelineFit.set(0);
    hoveredSpan.set(undefined);
    timelineCursor.set(undefined);
    ws.showInspector(true);
    ws.flushHud();
  }
  const stepAnchor = () => resolveStepAnchor(focus(), ws.latestFrame());
  function followLatest() {
    focus.set(undefined);
    skip.set(0);
    range.set(undefined);
    selectedSpan.set(undefined);
    timeline.set([0, 0]);
    if (ws.selfSnapshotFrozen()) ws.refreshSnapshot();
    else ws.flushHud();
  }
  effect(() => {
    const intent = ws.intent();
    if (intent.kind === "frame" && intent.frameId) {
      untracked(() => {
        choose(intent.frameId);
        if (intent.range) range.set(intent.range);
      });
    }
  });
  let previousStep = ws.frameStep();
  effect(() => {
    const delta = ws.frameStep() - previousStep;
    previousStep = ws.frameStep();
    if (delta) untracked(() => choose(core.stepFrame(stepAnchor(), delta)));
  });
  let generation = ws.generation();
  effect(() => {
    if (generation === ws.generation()) return;
    generation = ws.generation();
    focus.set(undefined);
    range.set(undefined);
    selectedSpan.set(undefined);
    baseline.set(undefined);
    skip.set(0);
    timeline.set([0, 0]);
    timelineCursor.set(undefined);
  });
  effect(() => {
    const id = frame();
    const latest = capture();
    if (id && latest && ws.live() && core.captureContains(id)) {
      void ws.run(async () => {
        await core.loadFrameSpans(latest, id);
        if (ws.selfSnapshotFrozen()) ws.requestSnapshotSync();
      });
    }
  });
  const repaintLoadStatus = computed<"ready" | "unavailable">(async () => {
    const frameId = frame();
    if (ws.frameTab() !== "repaints" || !frameId || !ws.live()) return "ready";
    try {
      await core.loadFrameRepaints(frameId);
      if (ws.selfSnapshotFrozen()) ws.requestSnapshotSync();
      return "ready";
    } catch {
      return "unavailable";
    }
  }, { initialValue: "ready" });
  let lastCaptureId = capture();
  effect(() => {
    const nextCapture = capture();
    if (nextCapture && nextCapture !== lastCaptureId) {
      lastCaptureId = nextCapture;
      mode.set("capture");
    } else if (!nextCapture) {
      lastCaptureId = undefined;
    }
  });

  const summary = queries.summary;
  const context = queries.context;
  const blocker = queries.blocker;
  const compare = queries.comparison;
  const capturedSpans = queries.capturedSpans;
  const omittedSpans = queries.omittedSpans;
  const viewport = (width: number) => {
    const columns = Math.max(1, Math.floor(width / pitch()));
    return { columns, start: Math.max(0, count() - columns - skip()) };
  };
  const stripView = computed(() => viewport(stripWidth()), {
    equals: (a, b) => a.start === b.start && a.columns === b.columns,
  });
  const stripSelection = computed<core.HitRect | undefined>(() => {
    ws.frame();
    const id = frame();
    const w = stripWidth();
    if (!id || w <= 0) return undefined;
    const index = core.locateFrame(id);
    if (index == null) return undefined;
    const view = stripView();
    const visible = Math.min(2400, Math.max(1, view.columns));
    if (index < view.start || index >= view.start + visible) return undefined;
    const columnPitch = w / visible;
    const barW = Math.max(columnPitch - 1, columnPitch * 0.6);
    return { x: (index - view.start) * columnPitch, y: 0, w: barW, h: 96 };
  }, { equals: sameHitRect });
  const stripRange = computed<[number, number] | undefined>(() => {
    ws.frame();
    const ids = range();
    const w = stripWidth();
    if (!ids || w <= 0) return undefined;
    const a = core.locateFrame(ids[0]);
    const b = core.locateFrame(ids[1]);
    if (a == null || b == null) return undefined;
    const view = stripView();
    const visible = Math.min(2400, Math.max(1, view.columns));
    const lo = Math.max(0, Math.min(a, b) - view.start);
    const hi = Math.min(visible, Math.max(a, b) - view.start + 1);
    if (hi <= lo) return undefined;
    return [lo / visible, hi / visible];
  }, { equals: sameRange });
  const stripCacheKey = computed(() => {
    const view = stripView();
    return `${ws.generation()}:${ws.frame()}:${view.start}:${view.columns}:${jank()}`;
  });
  function panFrames(delta: number, width: number) {
    stripDelta += delta / pitch();
    const steps = Math.trunc(stripDelta);
    if (!steps) return;
    stripDelta -= steps;
    skip.update(value => Math.max(0, Math.min(count() - viewport(width).columns, value + steps)));
  }
  function zoomFrames(scale: number, x: number, width: number) {
    const before = viewport(width);
    const fraction = Math.max(0, Math.min(1, x / Math.max(1, width)));
    const anchor = before.start + before.columns * fraction;
    pitch.update(value => Math.max(0.5, Math.min(32, value * scale)));
    const after = viewport(width);
    const start = Math.max(0, Math.min(count() - after.columns, Math.round(anchor - after.columns * fraction)));
    skip.set(Math.max(0, count() - after.columns - start));
    stripDelta = 0;
  }
  const timelineFull = signal<TimeWindow | undefined>(undefined);
  function timelineWindow(): TimeWindow {
    const requested = timeline();
    if (requested[1] > requested[0]) return requested;
    const projected = timelineView();
    return projected[1] > projected[0] ? projected : [0, 16.67];
  }
  function moveTimeline(fraction: number): boolean {
    const current = timelineWindow();
    const next = panWindow(current, fraction, timelineFull());
    if (sameWindow(current, next)) return false;
    timeline.set(next);
    return true;
  }
  function zoomTimeline(scale: number, fraction = 0.5) {
    const current = timelineWindow();
    const next = zoomWindow(current, scale, fraction, 0.1, 10_000, timelineFull());
    if (!sameWindow(current, next)) timeline.set(next);
  }
  function jumpJank(direction: number) { choose(core.stepProblemFrame(stepAnchor(), direction, jank())); }
  function toggleGroup(index: number) {
    setOpenGroups(index, !openGroups[index]);
  }
  const diff = queries.diff;
  function hit(x: number, w: number) {
    const view = viewport(w);
    return core.hitTestFrameStrip(x, w, view.start, view.columns);
  }
  ws.bindCopy("frame", () => (frame() ? core.frameJson(frame()!) : undefined));
  function frameActions(id: string, phase?: core.Hit) {
    const breakdown = () => core.framePhaseTable(id).map(field => [field.name, field.value]);
    return [
      { label: "Copy frame JSON", run: () => void ws.copy(core.frameJson(id), `Frame #${id} JSON`) },
      { label: "Copy phase breakdown (TSV)", run: () => void ws.copy(breakdown().map(row => row.join("\t")).join("\n")) },
      ...(phase ? [{ label: "Copy span JSON", run: () => void ws.copy(core.frameSpanJson(id, phase.id) ?? JSON.stringify(phase, null, 2)) }] : []),
    ];
  }

  const renderInspector = () => {
    const [reconciledSummary, setReconciledSummary] = store<{ value: core.FrameSummary | undefined }>({
      value: untracked(summary),
    });
    effect(() => {
      setReconciledSummary("value", reconcile(summary()));
    });
    const summaryInfo = () => reconciledSummary.value;
    const hasSummary = computed(() => summaryInfo() !== undefined);
    const groupCounts = () => summaryInfo()?.groupCounts;
    const breakdownSegments = computed(() => {
      const s = summaryInfo();
      if (!s) return [];
      const pal = canvasPalette(colorScheme());
      return [
        { label: "Script", value: s.scriptMs, formatted: ms(s.scriptMs), color: pal.buckets[0] },
        { label: "Layout", value: s.layoutMs, formatted: ms(s.layoutMs), color: pal.buckets[1] },
        { label: "Record", value: s.recordMs, formatted: ms(s.recordMs), color: pal.buckets[2] },
        { label: "Raster", value: s.rasterMs, formatted: ms(s.rasterMs), color: pal.buckets[4] },
        { label: "GPU", value: s.gpuMs, formatted: ms(s.gpuMs), color: pal.buckets[5] },
      ];
    });

    return (
      <View repaintBoundary class="flex-col flex-1 min-h-0">
        <View class="px-2 bg-sidebar/30 shrink-0">
          <Tabs variant="underline" items={inspectorTabs} selected={ws.frameTab()} select={ws.setFrameTab} />
        </View>
        <Divider />
        <If when={compare()} else={
          <If when={frame()} else={<Empty title="No frames retained" hint="Connect to a target and interact with its window to generate frames." />}>
            {id => (
              <If when={ws.frameTab() === "repaints"} else={
                <Pane>
                  <If when={ws.frameTab() === "js"} else={
                    <View class="flex-col">
                      <If when={span()}>
                        {bar => (
                          <View class="flex-col">
                            <Section
                              title={bar().name}
                              detail={bar().detail}
                              actions={<Tool label="Clear span" icon="close" iconOnly onClick={() => selectedSpan.set(undefined)} />}
                            >
                              <KeyValues fields={bar().fields} />
                            </Section>
                            <Divider />
                          </View>
                        )}
                      </If>
                      <Section title={`Frame #${id()}`}>
                        <If when={hasSummary()}>
                          <View class="flex-col gap-2">
                            <View class="flex-col gap-1.5">
                              <View class="flex-row items-center gap-1.5">
                                <Badge
                                  class="min-w-[88px] justify-center"
                                  label={summaryInfo()!.compositorOnly ? "Compositor" : summaryInfo()!.overBudget ? "Over budget" : "On budget"}
                                  tone={summaryInfo()!.compositorOnly ? "accent" : summaryInfo()!.overBudget ? "danger" : "ok"}
                                />
                                <Badge
                                  class="min-w-[78px] justify-center"
                                  label={summaryInfo()!.missedVsync ? "Missed vsync" : "Vsync ok"}
                                  tone={summaryInfo()!.missedVsync ? "warn" : "muted"}
                                />
                                <Badge
                                  class="min-w-[78px] justify-center"
                                  label={summaryInfo()!.droppedVsyncs > 0 ? `+${summaryInfo()!.droppedVsyncs} dropped` : "0 dropped"}
                                  tone={summaryInfo()!.droppedVsyncs > 0 ? "danger" : "muted"}
                                  mono
                                />
                              </View>
                              <View class="flex-row items-center gap-1.5">
                                <Badge label={summaryInfo()!.trigger || "vsync"} mono />
                                <Badge label={summaryInfo()!.topology || "split"} mono />
                              </View>
                            </View>
                            <View class="flex-row gap-1.5">
                              <MetricCard
                                compact
                                title="UI"
                                value={ms(summaryInfo()!.uiMs)}
                                note={`S ${summaryInfo()!.scriptMs.toFixed(1)} · L ${summaryInfo()!.layoutMs.toFixed(1)} · R ${summaryInfo()!.recordMs.toFixed(1)}`}
                                tone={summaryInfo()!.uiOverBudget ? "danger" : undefined}
                              />
                              <MetricCard
                                compact
                                title="Raster"
                                value={ms(summaryInfo()!.rasterMs)}
                                tone={summaryInfo()!.rasterOverBudget ? "danger" : undefined}
                              />
                            </View>
                            <View class="flex-row gap-1.5">
                              <MetricCard
                                compact
                                title="GPU"
                                value={ms(summaryInfo()!.gpuMs)}
                                tone={summaryInfo()!.gpuOverBudget ? "danger" : undefined}
                              />
                              <MetricCard
                                compact
                                title="E2E / Budget"
                                value={ms(summaryInfo()!.e2eMs)}
                                note={summaryInfo()!.budgetMs > 0 ? `Budget ${ms(summaryInfo()!.budgetMs)}` : undefined}
                                tone={summaryInfo()!.overBudget ? "warn" : undefined}
                              />
                            </View>
                            <Card class="p-2.5">
                              <ProportionBar segments={breakdownSegments()} height={7} />
                            </Card>
                          </View>
                        </If>
                        <If when={blocker()}>
                          {row => <FrameBlock row={row()} frameId={id()} navigate={ws.nav.go} showScript={() => ws.setFrameTab("js")} />}
                        </If>
                        <View class="flex-row gap-1.5 flex-wrap">
                          <Tool
                            label={baseline() === id() ? "Clear A" : "Pin as A"}
                            variant="outline"
                            active={baseline() === id()}
                            onClick={() => baseline.set(baseline() === id() ? undefined : id())}
                          />
                          <Tool
                            label={hideZero() ? "Show zeros" : "Hide zeros"}
                            variant="outline"
                            active={hideZero()}
                            onClick={() => hideZero.set(!hideZero())}
                          />
                          <Tool label="Copy JSON" variant="outline" onClick={() => ws.copy(core.frameJson(id()), `Frame #${id()} JSON`)} />
                        </View>
                        <Search flex value={fieldSearch()} change={fieldSearch.set} placeholder="Filter frame fields" />
                        <If when={baseline() && diff().length}>
                          <Card class="p-2.5 flex-col gap-1.5">
                            <View class="flex-row items-center justify-between">
                              <Label size={12} weight={600}>{`Compare A #${baseline()} → B #${id()}`}</Label>
                              <Tool label="Clear A" icon="close" iconOnly onClick={() => baseline.set(undefined)} />
                            </View>
                            <KeyValues fields={diff()} />
                          </Card>
                        </If>
                        <Each of={FRAME_GROUPS}>
                          {(name, index) => {
                            const expanded = () => Boolean(openGroups[index()]) || fieldSearch().trim().length > 0;
                            const fields = computed(() => {
                              if (!expanded()) return [];
                              return queries.groupFields(index(), fieldSearch());
                            });
                            const badgeCount = () =>
                              fieldSearch().trim().length > 0
                                ? fields().length
                                : groupCounts()?.[index()] ?? 0;
                            return (
                              <View class="flex-col gap-1 rounded-lg border border-border bg-background/50 p-1.5">
                                <View
                                  role="button"
                                  focusable
                                  accessibilityLabel={name()}
                                  onClick={() => toggleGroup(index())}
                                  class="h-6 flex-row items-center justify-between px-1.5 rounded-md cursor-pointer hover:bg-accent/70 focus-visible:ring-1 focus-visible:ring-ring"
                                >
                                  <View class="flex-row items-center gap-1.5 min-w-0">
                                    <Icon name={expanded() ? "chevronDown" : "chevron"} size={11} tone={expanded() ? "accent" : "muted"} />
                                    <Label size={12} weight={600}>{name()}</Label>
                                  </View>
                                  <View class="rounded-full bg-secondary px-1.5 py-0.5">
                                    <Label mono subtle size={10}>{String(badgeCount())}</Label>
                                  </View>
                                </View>
                                <If when={expanded()}>
                                  <View repaintBoundary class="px-1 pt-0.5 flex-col gap-1">
                                    <KeyValues fields={fields()} empty={fieldSearch().trim() ? "No fields match filter" : "No retained fields"} />
                                    <If when={fieldSearch().trim() && fields().length === 0}>
                                      <Tool label="Clear filter" variant="outline" onClick={() => fieldSearch.set("")} />
                                    </If>
                                  </View>
                                </If>
                              </View>
                            );
                          }}
                        </Each>
                      </Section>
                    </View>
                  }>
                    <Section title={`Frame #${id()} · JS & reactive`}>
                      <Tool label="Open in flamegraph" icon="chevron" onClick={() => ws.nav.go({ kind: "js", subTab: "flamegraph", frameId: id() })} />
                      <KeyValues fields={queries.jsFields()} />
                      <Each of={context().filter(row => row.kind === "stack")} key={row => row.id}>
                        {row => <Readable mono size={11}>{row().detail}</Readable>}
                      </Each>
                    </Section>
                  </If>
                </Pane>
              }>
                <Section title={`Repaints in #${id()}`}>
                  <KeyValues
                    fields={queries.repaintSummary()}
                    empty={
                      isPending(() => repaintLoadStatus())
                        ? "Loading repaints…"
                        : repaintLoadStatus() === "unavailable"
                          ? "No retained repaints for this frame. Select a newer frame while tracking is active."
                          : "Waiting for repaint data"
                    }
                  />
                  <View class="flex-row gap-1 flex-wrap">
                    <Tool
                      label={repaintPath() || "All paths"}
                      onClick={() => repaintPath.set(paintPaths[(paintPaths.indexOf(repaintPath()) + 1) % paintPaths.length])}
                    />
                    <Tool
                      label={repaintSort() ? "By commands" : "Frame order"}
                      onClick={() => repaintSort.set(repaintSort() ? "" : "commands")}
                    />
                  </View>
                </Section>
                <SliceTable
                  query={(offset, limit) => {
                    ws.repaint();
                    return core.queryFrameRepaints(id(), repaintPath(), repaintSort(), offset, limit);
                  }}
                  render={row => (
                    <TableRow
                      row={row()}
                      onClick={() => ws.nav.go({ kind: "view", nodeId: row().id, highlight: true, fromFrameId: id() })}
                    />
                  )}
                />
              </If>
            )}
          </If>
        }>
          {comparison => (
            <Pane>
              <Section title="Range comparison" detail={`${comparison().selected.count} selected`}>
                <KeyValues
                  fields={[
                    { name: "Mean UI", value: `${ms(comparison().selectedUiMs)} / ${ms(comparison().allUiMs)}`, depth: 0 },
                    { name: "Mean Raster", value: `${ms(comparison().selectedRasterMs)} / ${ms(comparison().allRasterMs)}`, depth: 0 },
                    ...([
                      ["P95 bottleneck", stats => ms(stats.p95Ms)],
                      ["P95 E2E", stats => ms(stats.p95E2eMs)],
                      ["On-time", stats => `${stats.onTimePct.toFixed(1)}%`],
                      ["Hitch (ms/s)", stats => stats.hitchMsPerSec.toFixed(1)],
                      ["Dropped", stats => String(stats.droppedFrames)],
                      ["Cadence", formatCadence],
                      ["UI / Raster / GPU over", stats => `${stats.uiJankCount} / ${stats.rasterJankCount} / ${stats.gpuJankCount}`],
                    ] satisfies [string, (stats: core.FrameStats) => string][]).map(([name, format]) => ({
                      name,
                      value: `${format(comparison().selected)} / ${format(comparison().all)}`,
                      depth: 0,
                    })),
                  ]}
                />
                <Label subtle>Selected / retained frames</Label>
                <Tool label="Clear selection" onClick={() => range.set(undefined)} />
              </Section>
            </Pane>
          )}
        </If>
      </View>
    );
  };

  return (
    <PageLayout
      title="Frames"
      inspector={renderInspector}
      inspectorTitle="Frame inspector"
      actions={
        <View class="flex-row items-center gap-1.5 flex-wrap">
          <StatusPill
            label={
              isFollowing()
                ? ws.selfSnapshotFrozen()
                  ? "Self · Live"
                  : "Live · Following"
                : focus()
                  ? `Pinned · #${focus()}`
                  : "Scrolled"
            }
            tone={isFollowing() ? (ws.selfSnapshotFrozen() ? "accent" : "ok") : "warn"}
            dot
            mono
          />
          <Tool label="Worst frame" variant="outline" icon="warning" disabled={!hasFrames()} onClick={() => choose(core.worstFrame())} />
          <Tool label="Prev jank" variant="outline" shortcut="J" disabled={!hasFrames()} onClick={() => jumpJank(-1)} />
          <Tool label="Next jank" variant="outline" shortcut="K" disabled={!hasFrames()} onClick={() => jumpJank(1)} />
          <Tool
            label={`Jank · ${jank()}`}
            variant="outline"
            onClick={() => {
              const modes = ["any", "script", "layout", "raster", "gpu", "dropped"];
              setJank(modes[(modes.indexOf(jank()) + 1) % modes.length]!);
            }}
          />
          <Tool
            label={ws.recordDetail() === "stages" ? "Stages" : "Detailed + JS"}
            variant="outline"
            disabled={!!ws.capture()}
            onClick={() => ws.setRecordDetail(ws.recordDetail() === "stages" ? "detailed" : "stages")}
          />
          <Tool
            label="Clear"
            icon="trash"
            variant="outline"
            disabled={!ws.live() || !hasFrames()}
            onClick={() => ws.clearScope("frames", "Cleared retained frames")}
          />
        </View>
      }
    >
      <View class="p-3 pb-2 shrink-0">
        <Card class="p-3.5 gap-2.5 flex-col">
          <View class="flex-row items-center justify-between">
            <Label size={13} weight={600}>Frame strip</Label>
            <Label size={11} mono subtle>{count()} retained · Drag to pan · Shift+Drag to compare · ⌘+Scroll to zoom</Label>
          </View>
          <InteractiveCanvas
            label="Frame strip"
            height={110}
            interactive
            framed
            inertia
            tip={hoveredStrip()?.detail ?? ""}
            highlight={hoveredStrip()?.highlight ?? undefined}
            selection={stripSelection()}
            range={stripRange()}
            cacheKey={stripCacheKey()}
            onSize={size => stripWidth.set(size.width)}
            project={(width, height) => {
              const view = viewport(width);
              return core.projectFrameStrip(
                width, height, view.start, view.columns, jank() === "any" ? null : jank(),
              );
            }}
            onHover={point => hoveredStrip.set(hit(point.x, point.width) ?? undefined)}
            onLeave={() => hoveredStrip.set(undefined)}
            onContext={(point, scenePoint) => {
              const selected = hit(point.x, point.width);
              if (selected) ws.showMenu(frameActions(selected.id), scenePoint);
            }}
            onClick={point => choose(hit(point.x, point.width)?.id)}
            onPan={(dx, _dy, size) => panFrames(dx, size.width)}
            onBrush={(startFrac, endFrac) => {
              const w = stripWidth();
              if (w <= 0) return;
              const first = hit(Math.max(0, Math.min(w - 0.001, startFrac * w)), w)?.id;
              const last = hit(Math.max(0, Math.min(w - 0.001, endFrac * w)), w)?.id;
              if (first && last && first !== last) {
                range.set([first, last]);
                ws.showInspector(true);
              }
            }}
            onZoom={(scale, point) => zoomFrames(scale, point.x, point.width)}
            onReset={() => { pitch.set(6); followLatest(); }}
            onKey={key => {
              if (key === "Left" || key === "Right") {
                choose(core.stepFrame(stepAnchor(), key === "Left" ? -1 : 1));
                return true;
              }
              if (key === "Escape") { range.set(undefined); return true; }
              if (key.toLowerCase() === "j") { jumpJank(-1); return true; }
              if (key.toLowerCase() === "k") { jumpJank(1); return true; }
            }}
          />
          <Legend entries={frameLegend} />
        </Card>
      </View>
      <View class="px-4 bg-card/35 flex-row items-center justify-between gap-2 flex-wrap shrink-0">
        <Tabs variant="underline" items={pageTabs} selected={mode()} select={mode.set} />
        <View class="flex-row items-center gap-1.5 py-1.5">
          <Tool
            size="sm"
            label={ws.selfSnapshotFrozen() ? "Refresh latest" : "Follow latest"}
            variant="outline"
            active={!isFollowing() || ws.selfSnapshotFrozen()}
            disabled={isFollowing() && !ws.selfSnapshotFrozen()}
            onClick={followLatest}
          />
          <View class="flex-row items-center rounded-lg bg-muted border border-border/80 p-0.5 gap-0.5">
            <Tool size="sm" label="−" onClick={() => pitch.update(value => Math.max(0.5, value / 1.25))} />
            <Tool size="sm" label="+" onClick={() => pitch.update(value => Math.min(32, value * 1.25))} />
          </View>
        </View>
      </View>
      <Divider />
      <If when={mode() === "capture"} else={
        <If when={frame()} else={<View class="p-4"><Empty framed icon="frame" tone="accent" title="Frame timeline" hint="Frames appear here once a target presents to Screen." /></View>}>
          {id => (
            <View repaintBoundary class="flex-col flex-1 min-h-0 p-3">
              <Card class="flex-col flex-1 min-h-0 p-3.5 gap-2.5">
                <View repaintBoundary class="flex-row gap-1.5 items-center flex-wrap">
                  <Label size={13} weight={600}>Frame #{id()}</Label>
                  <Spacer />
                  <Badge
                    label={capturedSpans() ? `Exact spans · Capture #${capturedSpans()}` : "Estimated from counters"}
                    tone={capturedSpans() ? "accent" : "muted"}
                    mono
                  />
                  <If when={omittedSpans()}><Label subtle size={11}>{omittedSpans()} spans omitted</Label></If>
                  <If when={!capturedSpans() && ws.live() && !ws.capture()}>
                    <Tool size="sm" label="Record exact spans" variant="primary" onClick={() => { ws.setRecordDetail("detailed"); void ws.record(); }} />
                  </If>
                </View>
                <View repaintBoundary class="flex-row gap-1.5 items-center">
                  <Label mono subtle>
                    {`${timelineView()[0].toFixed(2)} – ${timelineView()[1].toFixed(2)} ms${timelineFit() && timelineView()[1] > timelineView()[0]
                      ? ` · ${(timelineFit() / (timelineView()[1] - timelineView()[0])).toFixed(1)}×`
                      : ""}`}
                  </Label>
                  <Spacer />
                  <View class="flex-row items-center rounded-lg bg-muted border border-border/80 p-0.5 gap-0.5">
                    <Tool size="sm" label="−" onClick={() => zoomTimeline(0.8)} />
                    <Tool size="sm" label="+" onClick={() => zoomTimeline(1.25)} />
                  </View>
                  <Tool size="sm" label="Fit" variant="outline" shortcut="0" onClick={() => timeline.set([0, 0])} />
                </View>
                <InteractiveCanvas
                  label="Five-lane frame timeline"
                  interactive
                  framed
                  inertia
                  tip={hoveredSpan() ? `${hoveredSpan()!.name} · ${hoveredSpan()!.detail}` : ""}
                  highlight={hoveredSpan()?.highlight ?? undefined}
                  cursor={timelineCursor()?.frac}
                  cursorLabel={timelineCursor() ? `${timelineCursor()!.ms.toFixed(2)} ms` : undefined}
                  onViewport={(start, end) => {
                    const [prevStart, prevEnd] = timelineView();
                    if (prevStart !== start || prevEnd !== end) timelineView.set([start, end]);
                    if (timeline()[0] === timeline()[1]) {
                      const span = end - start;
                      if (timelineFit() !== span) timelineFit.set(span);
                      if (end > start) timelineFull.set([start, end]);
                    }
                  }}
                  cacheKey={`${id()}:${frameRevision() ?? ""}:${timeline()[0]}:${timeline()[1]}`}
                  project={(w, h) => core.projectFrameGantt(id(), w, h, ...timeline())}
                  onHover={point => {
                    const hitSpan = core.hitTestFrameGantt(id(), point.x, point.y, point.width, point.height, ...timeline());
                    hoveredSpan.set(hitSpan ?? undefined);
                    if (point.x >= 92 && point.width > 96) {
                      const [start, end] = timelineView();
                      const ratio = Math.max(0, Math.min(1, (point.x - 92) / (point.width - 96)));
                      timelineCursor.set({ frac: point.x / point.width, ms: start + ratio * Math.max(0, end - start) });
                    } else {
                      timelineCursor.set(undefined);
                    }
                  }}
                  onLeave={() => { hoveredSpan.set(undefined); timelineCursor.set(undefined); }}
                  onContext={(point, scenePoint) => {
                    const selected = core.hitTestFrameGantt(id(), point.x, point.y, point.width, point.height, ...timeline());
                    if (selected) ws.showMenu(frameActions(id(), selected), scenePoint);
                  }}
                  onClick={point => {
                    const hitSpan = core.hitTestFrameGantt(id(), point.x, point.y, point.width, point.height, ...timeline()) ?? undefined;
                    selectedSpan.set(hitSpan ? { frameId: id(), hit: hitSpan } : undefined);
                    ws.setFrameTab("breakdown");
                    ws.showInspector(true);
                  }}
                  onPan={(dx, _dy, size) => moveTimeline(-dx / Math.max(1, size.width - 96))}
                  onZoom={(scale, point) => zoomTimeline(scale, (point.x - 92) / Math.max(1, point.width - 96))}
                  onKey={key => {
                    switch (key.toLowerCase()) {
                      case "w": zoomTimeline(1.25); return true;
                      case "s": zoomTimeline(0.8); return true;
                      case "a": moveTimeline(-0.15); return true;
                      case "d": moveTimeline(0.15); return true;
                      case "0": timeline.set([0, 0]); return true;
                    }
                  }}
                  onReset={() => timeline.set([0, 0])}
                />
              </Card>
            </View>
          )}
        </If>
      }>
        <If when={capture()} else={<Empty title="No completed capture" hint="Record a trace to inspect recorded spans and export a Perfetto file." />}>
          {id => (
            <View class="flex-col flex-1 min-h-0">
              <Section title={`Capture #${id()}`}>
                <If when={ws.hasPerfettoTrace()} else={
                  <Badge label="Perfetto trace not included in this archive" tone="muted" />
                }>
                  <View class="flex-row gap-1.5">
                    <Tool label="Export .pftrace" icon="export" onClick={() => void ws.saveTrace(id())} />
                    <Tool label="Open Perfetto" icon="open" onClick={() => void ws.run(() => core.openInPerfetto(id()))} />
                  </View>
                </If>
                <KeyValues fields={core.captureDetail()} />
              </Section>
              <SliceTable
                query={core.captureSummary}
                render={row => <TableRow row={row()} onClick={() => { choose(row().id); mode.set("timeline"); }} />}
              />
            </View>
          )}
        </If>
      </If>
    </PageLayout>
  );
}

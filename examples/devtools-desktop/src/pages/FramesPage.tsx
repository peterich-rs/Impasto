import { colorScheme, computed, signal, effect, untracked, View } from "impasto";
import * as core from "@app/devtools-core";
import { panWindow, zoomWindow, type TimeWindow } from "../charts/viewport";
import { InteractiveCanvas } from "../charts/InteractiveCanvas";
import { Legend } from "../charts/Tracks";
import { Badge, Bar, Card, Divider, Empty, KeyValues, Label, MetricCard, Pane, ProportionBar, Readable, Search, Section, Spacer, StatusPill, Tabs, Tool, ms } from "../components/ui";
import { Icon } from "../components/Icons";
import { SliceTable, TableRow } from "../components/SliceTable";
import { PageLayout } from "../shell/PageLayout";
import { formatCadence, useWorkspace } from "../state/workspace";
import { canvasPalette } from "../theme/tokens";
import { FrameBlock } from "./FrameBlock";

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
  const tip = signal("");
  const timelineTip = signal("");
  const timelineCursor = signal<{ frac: number; ms: number } | undefined>(undefined);
  const timelineView = signal<TimeWindow>([0, 0]);
  const timelineFit = signal(0);
  const panStrip = signal(false);
  const spaceHeld = signal(false);
  const [jank, setJank] = ws.preference("frames.problemType", "any");
  const baseline = signal<string | undefined>(undefined);
  const fieldSearch = signal("");
  const hideZero = signal(false);
  const openGroups = signal<number[]>([0]);
  const span = signal<core.Hit | undefined>(undefined);
  const mode = signal("timeline");
  const repaintPath = signal("");
  const repaintSort = signal("");
  const repaintMessage = signal("");
  let stripDelta = 0;
  let timelineDragged = false;
  const capture = ws.latestCapture;
  const count = ws.frameCount;
  const hasFrames = computed(() => count() > 0);
  const frame = computed(() => focus() ?? ws.latestFrame());
  const isFollowing = computed(() => !focus() && skip() === 0 && !range());
  const frameRevision = computed(() => {
    ws.frame(); ws.generation();
    const id = frame();
    return id ? core.frameRevision(id) : undefined;
  });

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
    span.set(undefined);
    timeline.set([0, 0]);
    timelineView.set([0, 0]);
    timelineFit.set(0);
    timelineTip.set("");
    timelineCursor.set(undefined);
    ws.showInspector(true);
    ws.flushHud();
  }
  const stepAnchor = () => resolveStepAnchor(focus(), ws.latestFrame());
  function followLatest() {
    focus.set(undefined);
    skip.set(0);
    range.set(undefined);
    span.set(undefined);
    timeline.set([0, 0]);
    ws.flushHud();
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
    span.set(undefined);
    baseline.set(undefined);
    skip.set(0);
    timeline.set([0, 0]);
    timelineCursor.set(undefined);
  });
  effect(() => {
    const id = frame();
    const latest = capture();
    if (id && latest && ws.live() && core.captureContains(id)) {
      void ws.run(() => core.loadFrameSpans(latest, id));
    }
  });
  effect(() => {
    const frameId = frame();
    if (ws.frameTab() !== "repaints" || !frameId || !ws.live()) return;
    let active = true;
    repaintMessage.set("");
    void core.loadFrameRepaints(frameId).catch(() => {
      if (active) repaintMessage.set("No retained repaints for this frame. Select a newer frame while tracking is active.");
    });
    return () => { active = false; };
  });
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

  const summary = computed(() => {
    frameRevision();
    const id = frame();
    return id ? core.getFrameSummary(id, hideZero()) ?? undefined : undefined;
  });
  const context = computed(() => {
    frameRevision(); ws.resource();
    const id = frame();
    return id ? core.frameContext(id) : [];
  });
  const blocker = computed(() => context().find(row => row.kind === "block"));
  const compare = computed(() => {
    const ids = range();
    if (!ids) return undefined;
    ws.frame();
    return core.compareFrameRange(...ids);
  });
  const capturedSpans = computed(() => {
    frameRevision();
    const id = frame();
    return id ? core.frameSpanCapture(id) : undefined;
  });
  const omittedSpans = computed(() => {
    frameRevision();
    const id = frame();
    return id ? core.omittedSpans(id) : 0;
  });
  const viewport = (width: number) => {
    const columns = Math.max(1, Math.floor(width / pitch()));
    return { columns, start: Math.max(0, count() - columns - skip()) };
  };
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
  function timelineWindow(): TimeWindow {
    const requested = timeline();
    if (requested[1] > requested[0]) return requested;
    const projected = timelineView();
    return projected[1] > projected[0] ? projected : [0, 16.67];
  }
  function moveTimeline(fraction: number) { timeline.set(panWindow(timelineWindow(), fraction)); }
  function zoomTimeline(scale: number, fraction = 0.5) { timeline.set(zoomWindow(timelineWindow(), scale, fraction)); }
  function jumpJank(direction: number) { choose(core.stepProblemFrame(stepAnchor(), direction, jank())); }
  function toggleGroup(index: number) {
    openGroups.update(open => (open.includes(index) ? open.filter(item => item !== index) : [...open, index]));
  }
  const diff = computed(() => {
    const a = baseline();
    const b = frame();
    frameRevision();
    return a && b ? core.diffFrames(a, b) : [];
  });
  function hit(x: number, w: number) {
    const view = viewport(w);
    return core.hitTestFrameStrip(x, w, view.start, view.columns);
  }
  let origin: string | undefined;
  let ranged = false;
  let suppressClick = false;
  ws.bindCopy("frame", () => (frame() ? core.frameJson(frame()!) : undefined));
  function frameActions(id: string, phase?: core.Hit) {
    const breakdown = () => core.framePhaseTable(id).map(field => [field.name, field.value]);
    return [
      { label: "Copy frame JSON", run: () => void ws.copy(core.frameJson(id), `Frame #${id} JSON`) },
      { label: "Copy phase breakdown (TSV)", run: () => void ws.copy(breakdown().map(row => row.join("\t")).join("\n")) },
      ...(phase ? [{ label: "Copy span JSON", run: () => void ws.copy(core.frameSpanJson(id, phase.id) ?? JSON.stringify(phase, null, 2)) }] : []),
    ];
  }

  const renderInspector = () => (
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
                            actions={<Tool label="Clear span" icon="close" iconOnly onClick={() => span.set(undefined)} />}
                          >
                            <KeyValues fields={bar().fields} />
                          </Section>
                          <Divider />
                        </View>
                      )}
                    </If>
                    <Section title={`Frame #${id()}`}>
                      <If when={summary()}>
                        {info => (
                          <View class="flex-col gap-2">
                            <View class="flex-row gap-1.5 flex-wrap">
                              <Badge
                                label={info().compositorOnly ? "Compositor only" : info().overBudget ? "Over budget" : "On budget"}
                                tone={info().compositorOnly ? "accent" : info().overBudget ? "danger" : "ok"}
                              />
                              <If when={info().missedVsync}><Badge label="Missed vsync" tone="warn" /></If>
                              <If when={info().droppedVsyncs > 0}>
                                <Badge label={`+${info().droppedVsyncs} dropped`} tone="danger" mono />
                              </If>
                              <Badge label={info().trigger || "vsync"} mono />
                              <Badge label={info().topology || "split"} mono />
                            </View>
                            <View class="flex-row gap-1.5">
                              <MetricCard
                                compact
                                title="UI"
                                value={ms(info().uiMs)}
                                note={`S ${info().scriptMs.toFixed(1)} · L ${info().layoutMs.toFixed(1)} · R ${info().recordMs.toFixed(1)}`}
                                tone={info().uiOverBudget ? "danger" : undefined}
                              />
                              <MetricCard
                                compact
                                title="Raster"
                                value={ms(info().rasterMs)}
                                tone={info().rasterOverBudget ? "danger" : undefined}
                              />
                            </View>
                            <View class="flex-row gap-1.5">
                              <MetricCard
                                compact
                                title="GPU"
                                value={ms(info().gpuMs)}
                                tone={info().gpuOverBudget ? "danger" : undefined}
                              />
                              <MetricCard
                                compact
                                title="E2E / Budget"
                                value={ms(info().e2eMs)}
                                note={info().budgetMs > 0 ? `Budget ${ms(info().budgetMs)}` : undefined}
                                tone={info().overBudget ? "warn" : undefined}
                              />
                            </View>
                            {() => {
                              const pal = canvasPalette(colorScheme());
                              const s = info();
                              const segments = [
                                { label: "Script", value: s.scriptMs, formatted: ms(s.scriptMs), color: pal.buckets[0] },
                                { label: "Layout", value: s.layoutMs, formatted: ms(s.layoutMs), color: pal.buckets[1] },
                                { label: "Record", value: s.recordMs, formatted: ms(s.recordMs), color: pal.buckets[2] },
                                { label: "Raster", value: s.rasterMs, formatted: ms(s.rasterMs), color: pal.buckets[4] },
                                { label: "GPU", value: s.gpuMs, formatted: ms(s.gpuMs), color: pal.buckets[5] },
                              ].filter(seg => seg.value > 0);
                              return segments.length > 0 ? (
                                <Card class="p-2.5">
                                  <ProportionBar segments={segments} height={7} />
                                </Card>
                              ) : null;
                            }}
                          </View>
                        )}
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
                          const expanded = () => openGroups().includes(index()) || fieldSearch().trim().length > 0;
                          const fields = computed(() => {
                            if (!expanded()) return [];
                            frameRevision();
                            return core.getFrameGroupFields(id(), index(), fieldSearch(), hideZero());
                          });
                          const badgeCount = () =>
                            fieldSearch().trim().length > 0
                              ? fields().length
                              : summary()?.groupCounts[index()] ?? 0;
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
                    <KeyValues fields={(frameRevision(), core.getFrameJsFields(id()))} />
                    <Each of={context().filter(row => row.kind === "stack")} key={row => row.id}>
                      {row => <Readable mono size={11}>{row().detail}</Readable>}
                    </Each>
                  </Section>
                </If>
              </Pane>
            }>
              <Section title={`Repaints in #${id()}`}>
                <KeyValues fields={(ws.repaint(), core.frameRepaintSummary(id()))} empty={repaintMessage() || "Waiting for repaint data"} />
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

  return (
    <PageLayout
      title="Frames"
      inspector={renderInspector}
      inspectorTitle="Frame inspector"
      actions={
        <View class="flex-row items-center gap-1.5 flex-wrap">
          <StatusPill
            label={isFollowing() ? "Live · Following" : focus() ? `Pinned · #${focus()}` : "Scrolled"}
            tone={isFollowing() ? "ok" : "warn"}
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
            onClick={() => {
              const prevFocus = focus();
              const prevBaseline = baseline();
              followLatest();
              baseline.set(undefined);
              ws.clearScope("frames", "Cleared retained frames", undefined, () => {
                if (prevFocus) choose(prevFocus);
                if (prevBaseline) baseline.set(prevBaseline);
              });
            }}
          />
        </View>
      }
    >
      <View class="p-3 pb-2 shrink-0">
        <Card class="p-3.5 gap-2.5 flex-col">
          <View class="flex-row items-center justify-between">
            <Label size={13} weight={600}>Frame strip</Label>
            <Label size={11} mono subtle>{count()} retained · Drag to compare range</Label>
          </View>
          <InteractiveCanvas
            label="Frame strip"
            height={110}
            interactive
            framed
            tip={tip()}
            onSize={size => stripWidth.set(size.width)}
            project={(width, height) => {
              ws.frame();
              const view = viewport(width);
              return core.projectFrameStrip(
                width, height, view.start, view.columns, frame(),
                range()?.[0], range()?.[1], jank() === "any" ? null : jank(),
              );
            }}
            onHover={point => tip.set(hit(point.x, point.width)?.detail ?? "")}
            onContext={(point, scenePoint) => {
              const selected = hit(point.x, point.width);
              if (selected) ws.showMenu(frameActions(selected.id), scenePoint);
            }}
            onPress={point => { origin = hit(point.x, point.width)?.id; ranged = false; suppressClick = false; }}
            onClick={point => { if (!suppressClick) choose(hit(point.x, point.width)?.id); }}
            onDrag={(point, dx) => {
              if (panStrip() || spaceHeld()) { ranged = true; panFrames(dx, point.width); return; }
              const target = hit(Math.max(0, Math.min(point.width - 0.001, point.x)), point.width)?.id;
              if (origin && target && (ranged || origin !== target)) {
                ranged = true;
                range.set([origin, target]);
                ws.showInspector(true);
              }
            }}
            onDragEnd={() => { suppressClick = ranged; }}
            onWheel={(dx, dy, size) => {
              const delta = Math.abs(dx) >= Math.abs(dy) ? dx : dy;
              if (delta) panFrames(delta, size.width);
            }}
            onZoom={(scale, point) => zoomFrames(scale, point.x, point.width)}
            onKey={key => {
              if (key === "Left" || key === "Right") {
                choose(core.stepFrame(stepAnchor(), key === "Left" ? -1 : 1));
                return true;
              }
              if (key === "Escape") { range.set(undefined); return true; }
              if (key === " " || key === "Space") { spaceHeld.set(true); return true; }
              if (key.toLowerCase() === "j") { jumpJank(-1); return true; }
              if (key.toLowerCase() === "k") { jumpJank(1); return true; }
            }}
            onKeyUp={key => { if (key === " " || key === "Space") spaceHeld.set(false); }}
            onBlur={() => spaceHeld.set(false)}
          />
          <Legend entries={frameLegend} />
        </Card>
      </View>
      <View class="px-4 bg-card/35 flex-row items-center justify-between gap-2 flex-wrap shrink-0">
        <Tabs variant="underline" items={pageTabs} selected={mode()} select={mode.set} />
        <View class="flex-row items-center gap-1.5 py-1.5">
          <Tool size="sm" label="Follow latest" variant="outline" active={!isFollowing()} disabled={isFollowing()} onClick={followLatest} />
          <Tool size="sm" label="Pan frames" variant="outline" active={panStrip()} onClick={() => panStrip.set(!panStrip())} />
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
                  tip={timelineTip()}
                  cursor={timelineCursor()?.frac}
                  cursorLabel={timelineCursor() ? `${timelineCursor()!.ms.toFixed(2)} ms` : undefined}
                  onViewport={(start, end) => {
                    const [prevStart, prevEnd] = timelineView();
                    if (prevStart !== start || prevEnd !== end) timelineView.set([start, end]);
                    if (timeline()[0] === timeline()[1]) {
                      const span = end - start;
                      if (timelineFit() !== span) timelineFit.set(span);
                    }
                  }}
                  project={(w, h) => { frameRevision(); return core.projectFrameGantt(id(), w, h, ...timeline()); }}
                  onHover={point => {
                    const hitSpan = core.hitTestFrameGantt(id(), point.x, point.y, point.width, point.height, ...timeline());
                    timelineTip.set(hitSpan ? `${hitSpan.name} · ${hitSpan.detail}` : "");
                    if (point.x >= 92 && point.width > 96) {
                      const [start, end] = timelineView();
                      const ratio = Math.max(0, Math.min(1, (point.x - 92) / (point.width - 96)));
                      timelineCursor.set({ frac: point.x / point.width, ms: start + ratio * Math.max(0, end - start) });
                    } else {
                      timelineCursor.set(undefined);
                    }
                  }}
                  onLeave={() => { timelineTip.set(""); timelineCursor.set(undefined); }}
                  onContext={(point, scenePoint) => {
                    const selected = core.hitTestFrameGantt(id(), point.x, point.y, point.width, point.height, ...timeline());
                    if (selected) ws.showMenu(frameActions(id(), selected), scenePoint);
                  }}
                  onPress={() => { timelineDragged = false; }}
                  onClick={point => {
                    if (timelineDragged) return;
                    span.set(core.hitTestFrameGantt(id(), point.x, point.y, point.width, point.height, ...timeline()) ?? undefined);
                    ws.setFrameTab("breakdown");
                    ws.showInspector(true);
                  }}
                  onDrag={(point, dx) => { timelineDragged = true; moveTimeline(-dx / Math.max(1, point.width - 96)); }}
                  onWheel={(dx, dy, size) => moveTimeline((dx || dy) / Math.max(1, size.width - 96))}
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
                <View class="flex-row gap-1.5">
                  <Tool label="Export .pftrace" icon="export" onClick={() => void ws.saveTrace(id())} />
                  <Tool label="Open Perfetto" icon="open" onClick={() => void ws.run(() => core.openInPerfetto(id()))} />
                </View>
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

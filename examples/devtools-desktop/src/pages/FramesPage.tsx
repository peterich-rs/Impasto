import { For, Show, createMemo, createSignal, createTrackedEffect, untrack } from "solid-js";
import { Column, Row, View } from "@impasto/solid-ui";
import * as core from "@app/devtools-core";
import { panWindow, zoomWindow, type TimeWindow } from "../charts/viewport";
import { InteractiveCanvas } from "../charts/InteractiveCanvas";
import { Legend } from "../charts/Tracks";
import { Bar, Divider, Empty, KeyValues, Label, Pane, Readable, Search, Section, Spacer, Tabs, Tool, ms } from "../components/ui";
import { SliceTable, TableRow } from "../components/SliceTable";
import { PageLayout } from "../shell/PageLayout";
import { formatCadence, useWorkspace } from "../state/workspace";

const inspectorTabs = [{ id: "breakdown", label: "Breakdown" }, { id: "repaints", label: "Repainted views" }, { id: "js", label: "JS & reactive" }];
const pageTabs = [{ id: "timeline", label: "Timeline" }, { id: "capture", label: "Capture summary" }];
const frameLegend: readonly [string, number][] = [
  ["Script", 0], ["Layout", 1], ["Record", 2], ["Other CPU", 3], ["Raster", 4], ["GPU", 5], ["Compositor", 6], ["Over budget / missed present", 7],
];
const paintPaths = ["", "fast_layer_patch", "picture_patch", "full_picture_rebuild", "canvas_redraw"];

export function FramesPage() {
  const ws = useWorkspace();
  const [focus, select] = createSignal<string>();
  const [range, setRange] = createSignal<[string, string]>();
  const [pitch, setPitch] = createSignal(6);
  const [stripWidth, setStripWidth] = createSignal(0);
  const [skip, setSkip] = createSignal(0);
  const [timeline, setTimeline] = createSignal<[number, number]>([0, 0]);
  const [tip, setTip] = createSignal("");
  const [timelineTip, setTimelineTip] = createSignal("");
  const [timelineView, setTimelineView] = createSignal<TimeWindow>([0, 0]);
  const [timelineFit, setTimelineFit] = createSignal(0);
  const [panStrip, setPanStrip] = createSignal(false);
  const [spaceHeld, setSpaceHeld] = createSignal(false);
  const [jank, setJank] = ws.preference("frames.problemType", "any");
  const [baseline, setBaseline] = createSignal<string>();
  const [fieldSearch, setFieldSearch] = createSignal("");
  const [hideZero, setHideZero] = createSignal(false);
  const [groups, setGroups] = createSignal<string[]>(["Budget & Cadence", "UI & Script"]);
  const [span, setSpan] = createSignal<core.Hit>();
  const [mode, setMode] = createSignal("timeline");
  const [repaintPath, setRepaintPath] = createSignal("");
  const [repaintSort, setRepaintSort] = createSignal("");
  const [repaintMessage, setRepaintMessage] = createSignal("");
  let stripDelta = 0;
  let timelineDragged = false;
  const capture = createMemo(() => ws.tick()?.latestCapture ?? undefined);
  const count = createMemo(() => ws.tick()?.frameCount ?? 0);
  const frame = createMemo(() => focus() ?? ws.tick()?.latestFrame ?? undefined);
  const frameRevision = createMemo(() => {
    ws.frame(); ws.generation();
    const id = frame();
    return id ? core.frameRevision(id) : undefined;
  });

  function choose(id: string | null | undefined) {
    if (!id) return;
    select(id);
    const index = core.locateFrame(id);
    const columns = Math.max(1, Math.floor(stripWidth() / pitch()));
    const start = Math.max(0, count() - columns - skip());
    if (index != null && stripWidth() > 0 && (index < start || index >= start + columns)) {
      setSkip(Math.max(0, Math.min(count() - columns, count() - index - Math.ceil(columns / 2))));
    }
    ws.setCopyScope("frame");
    setRange(undefined);
    setSpan(undefined);
    setTimeline([0, 0]);
    setTimelineView([0, 0]);
    setTimelineFit(0);
    setTimelineTip("");
    ws.showInspector(true);
  }
  createTrackedEffect(() => {
    const intent = ws.intent();
    if (intent.kind === "frame" && intent.frameId) untrack(() => { choose(intent.frameId); if (intent.range) setRange(intent.range); });
  });
  let previousStep = ws.frameStep();
  createTrackedEffect(() => {
    const delta = ws.frameStep() - previousStep;
    previousStep = ws.frameStep();
    if (delta) untrack(() => choose(core.stepFrame(frame() ?? null, delta)));
  });
  let generation = ws.generation();
  createTrackedEffect(() => {
    if (generation === ws.generation()) return;
    generation = ws.generation();
    select(undefined);
    setRange(undefined);
    setSpan(undefined);
    setSkip(0);
    setTimeline([0, 0]);
  });
  createTrackedEffect(() => {
    const id = frame();
    const latest = capture();
    if (id && latest && ws.live() && core.captureContains(id)) void ws.run(() => core.loadFrameSpans(latest, id));
  });
  createTrackedEffect(() => {
    const frameId = frame();
    if (ws.frameTab() !== "repaints" || !frameId || !ws.live()) return;
    let active = true;
    setRepaintMessage("");
    void core.loadFrameRepaints(frameId).catch(() => {
      if (active) setRepaintMessage("No retained repaints for this frame. Select a newer frame while tracking is active.");
    });
    return () => { active = false; };
  });
  createTrackedEffect(() => { if (capture()) setMode("capture"); });
  const detail = createMemo(() => {
    frameRevision();
    const id = frame();
    return id ? core.getFrameDetail(id) : [];
  });
  const context = createMemo(() => {
    frameRevision(); ws.resource();
    const id = frame();
    return id ? core.frameContext(id) : [];
  });
  const compare = createMemo(() => {
    ws.frame();
    const ids = range();
    return ids ? core.compareFrameRange(...ids) : undefined;
  });
  const capturedSpans = createMemo(() => {
    frameRevision();
    const id = frame();
    return id ? core.frameSpanCapture(id) : undefined;
  });
  const omittedSpans = createMemo(() => {
    frameRevision();
    const id = frame();
    return id ? core.omittedSpans(id) : 0;
  });
  const viewport = (width: number) => {
    const columns = Math.max(1, Math.min(Math.floor(width / pitch()), count() || 1));
    return { columns, start: Math.max(0, count() - columns - skip()) };
  };
  function panFrames(delta: number, width: number) {
    stripDelta += delta / pitch();
    const steps = Math.trunc(stripDelta);
    if (!steps) return;
    stripDelta -= steps;
    setSkip(value => Math.max(0, Math.min(count() - viewport(width).columns, value + steps)));
  }
  function zoomFrames(scale: number, x: number, width: number) {
    const before = viewport(width);
    const fraction = Math.max(0, Math.min(1, x / Math.max(1, width)));
    const anchor = before.start + before.columns * fraction;
    setPitch(value => Math.max(0.5, Math.min(32, value * scale)));
    const after = viewport(width);
    const start = Math.max(0, Math.min(count() - after.columns, Math.round(anchor - after.columns * fraction)));
    setSkip(Math.max(0, count() - after.columns - start));
    stripDelta = 0;
  }
  function timelineWindow(): TimeWindow {
    const requested = timeline();
    if (requested[1] > requested[0]) return requested;
    const projected = timelineView();
    return projected[1] > projected[0] ? projected : [0, 16.67];
  }
  function moveTimeline(fraction: number) { setTimeline(panWindow(timelineWindow(), fraction)); }
  function zoomTimeline(scale: number, fraction = 0.5) { setTimeline(zoomWindow(timelineWindow(), scale, fraction)); }
  function jumpJank(direction: number) { choose(core.stepProblemFrame(frame() ?? null, direction, jank())); }
  const frameFields = createMemo(() => balanceFields(detail(), fieldSearch(), hideZero()));
  const diff = createMemo(() => {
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
  const inspector = <Column style={{ flex: 1, minHeight: 0 }}>
    <Bar><Tabs items={inspectorTabs} selected={ws.frameTab()} select={ws.setFrameTab} /></Bar>
    <Divider />
    <Show when={compare()} fallback={
      <Show when={frame()} fallback={<Empty title="No frames retained" hint="Connect to a target and interact with its window to generate frames." />}>
        {id => <>
          <Show when={ws.frameTab() === "repaints"} fallback={<Pane>
            <Show when={ws.frameTab() === "js"} fallback={<>
              <Show when={span()}>{bar => <><Section title={bar().name} detail={bar().detail}>
                <KeyValues fields={bar().fields} />
              </Section><Divider /></>}</Show>
              <Section title={`Frame #${id()}`}>
                <Row style={{ gap: 8, flexWrap: "wrap" }}>
                  <For each={[["UI", "ui ms"], ["Raster", "raster ms"], ["End-to-end", "e2e ms"], ["Budget", "budget ms"]]}>{([label, field]) => {
                    const value = () => detail().find(item => item.name === field)?.value;
                    return <Show when={value()}><Column style={{ gap: 2, minWidth: 53 }}>
                      <Label subtle size={10}>{label}</Label><Label mono weight={600}>{`${Number(value()).toFixed(2)} ms`}</Label>
                    </Column></Show>;
                  }}</For>
                </Row>
                <For each={context().filter(row => row.kind === "block")} keyed={row => row.id}>{row =>
                  <Tool label={`Blocked · ${row().name}`} icon="chevron" onClick={() =>
                    ws.nav.go({ kind: "view", nodeId: row().id, highlight: true, fromFrameId: id() })} />
                }</For>
                <Row style={{ gap: 4, flexWrap: "wrap" }}>
                  <Tool label={baseline() === id() ? "Clear A" : "Pin as A"} onClick={() => setBaseline(baseline() === id() ? undefined : id())} />
                  <Tool label={hideZero() ? "Show zeros" : "Hide zeros"} onClick={() => setHideZero(!hideZero())} />
                  <Tool label="Copy frame JSON" onClick={() => ws.copy(core.frameJson(id()))} />
                </Row>
                <Search value={fieldSearch()} change={setFieldSearch} placeholder="Filter frame fields" />
                <Show when={baseline() && diff().length}>
                  <Section title={`A #${baseline()} → B #${id()}`}><KeyValues fields={diff()} /></Section>
                </Show>
                <For each={Object.keys(frameFields())}>{name => <>
                  <Tool label={`${groups().includes(name) ? "−" : "+"} ${name}`} onClick={() => setGroups(open => open.includes(name) ? open.filter(group => group !== name) : [...open, name])} />
                  <Show when={groups().includes(name) || fieldSearch().length > 0}>
                    <KeyValues fields={frameFields()[name] ?? []} />
                  </Show>
                </>}</For>
              </Section>
            </>}>
              <Section title={`Frame #${id()} · JS & reactive`}>
                <Tool label="Open in flamegraph" icon="chevron" onClick={() => ws.nav.go({ kind: "js", subTab: "flamegraph", frameId: id() })} />
                <KeyValues fields={detail().filter(field => /updates|sets|nodes created|ffi |style resolves|callback ms|canvas |script ms/.test(field.name))} />
                <For each={context().filter(row => row.kind === "stack")} keyed={row => row.id}>{row => <Readable mono size={11}>{row().detail}</Readable>}</For>
              </Section>
            </Show>
          </Pane>}>
            <Section title={`Repaints in #${id()}`}>
              <KeyValues fields={(ws.repaint(), core.frameRepaintSummary(id()))} empty={repaintMessage() || "Waiting for repaint data"} />
              <Row style={{ gap: 4, flexWrap: "wrap" }}>
                <Tool label={repaintPath() || "All paths"} onClick={() => setRepaintPath(paintPaths[(paintPaths.indexOf(repaintPath()) + 1) % paintPaths.length])} />
                <Tool label={repaintSort() ? "By commands" : "Frame order"} onClick={() => setRepaintSort(repaintSort() ? "" : "commands")} />
              </Row>
            </Section>
            <SliceTable query={(offset, limit) => {
              ws.repaint(); return core.queryFrameRepaints(id(), repaintPath(), repaintSort(), offset, limit);
            }} render={row => <TableRow row={row()} onClick={() => ws.nav.go({ kind: "view", nodeId: row().id,
              highlight: true, fromFrameId: id() })} />} />
          </Show>
        </>}
      </Show>
    }>{range => <Pane>
      <Section title="Range comparison" detail={`${range().selected.count} selected`}>
        <KeyValues fields={([
          ["Hitch (ms/s)", (stats) => stats.hitchMsPerSec.toFixed(1)],
          ["Dropped", (stats) => String(stats.droppedFrames)],
          ["On-time", (stats) => `${stats.onTimePct.toFixed(1)}%`],
          ["Cadence", formatCadence],
          ["P95 bottleneck", (stats) => ms(stats.p95Ms)],
          ["P95 E2E", (stats) => ms(stats.p95E2eMs)],
          ["UI / Raster / GPU over", (stats) => `${stats.uiJankCount} / ${stats.rasterJankCount} / ${stats.gpuJankCount}`],
        ] satisfies [string, (stats: core.FrameStats) => string][]).map(([name, format]) => ({
          name, value: `${format(range().selected)} / ${format(range().all)}`, depth: 0,
        }))} />
        <Label subtle>Selected / retained frames</Label>
        <Tool label="Clear selection" onClick={() => setRange(undefined)} />
      </Section>
    </Pane>}</Show>
  </Column>;
  ws.bindCopy("frame", () => frame() ? core.frameJson(frame()!) : undefined);
  function frameActions(id: string, phase?: core.Hit) {
    const breakdown = () => core.framePhaseTable(id).map(field => [field.name, field.value]);
    return [
      { label: "Copy frame JSON", run: () => void ws.copy(core.frameJson(id), `Frame #${id} JSON`) },
      { label: "Copy phase breakdown (TSV)", run: () => void ws.copy(breakdown().map(row => row.join("\t")).join("\n")) },
      ...(phase ? [{ label: "Copy span JSON", run: () => void ws.copy(core.frameSpanJson(id, phase.id) ?? JSON.stringify(phase, null, 2)) }] : []),
    ];
  }
  return <PageLayout title="Frames" inspector={inspector} inspectorTitle="Frame inspector"
    actions={<>
      <Tool label="Worst frame" icon="warning" disabled={!count()} onClick={() => choose(core.worstFrame())} />
      <Tool label="Prev jank" onClick={() => jumpJank(-1)} />
      <Tool label="Next jank" onClick={() => jumpJank(1)} />
      <Tool label={`Jank · ${jank()}`} onClick={() => {
        const modes = ["any", "script", "layout", "raster", "gpu", "dropped"];
        setJank(modes[(modes.indexOf(jank()) + 1) % modes.length]!);
      }} />
      <Tool label={ws.recordDetail() === "stages" ? "Stages" : "Detailed + JS"} disabled={!!ws.capture()}
        onClick={() => ws.setRecordDetail(ws.recordDetail() === "stages" ? "detailed" : "stages")} />
    </>}>
    <Section title="Frame strip" detail={`${count()} retained`}>
      <InteractiveCanvas label="Frame strip" height={110} interactive tip={tip()} onSize={size => setStripWidth(size.width)}
        project={(width, height) => {
          ws.frame();
          const view = viewport(width);
          return core.projectFrameStrip(width, height, view.start, view.columns, frame(), range()?.[0], range()?.[1], jank() === "any" ? null : jank());
        }}
        onHover={point => setTip(hit(point.x, point.width)?.detail ?? "")}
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
            setRange([origin, target]);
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
          if (key === "Left" || key === "Right") choose(core.stepFrame(frame() ?? null, key === "Left" ? -1 : 1));
          if (key === "Escape") setRange(undefined);
          if (key === " " || key === "Space") setSpaceHeld(true);
          if (key.toLowerCase() === "j") jumpJank(-1);
          if (key.toLowerCase() === "k") jumpJank(1);
        }} onKeyUp={key => { if (key === " " || key === "Space") setSpaceHeld(false); }}
        onBlur={() => setSpaceHeld(false)} />
      <Legend entries={frameLegend} />
    </Section>
    <Divider />
    <Bar>
      <Tabs items={pageTabs} selected={mode()} select={setMode} />
      <Spacer />
      <Tool label="Follow latest" disabled={!focus() && skip() === 0} onClick={() => { select(undefined); setSkip(0); setRange(undefined); }} />
      <Tool label="Pan frames" active={panStrip()} onClick={() => setPanStrip(!panStrip())} />
      <Tool label="−" onClick={() => setPitch(value => Math.max(0.5, value / 1.25))} />
      <Tool label="+" onClick={() => setPitch(value => Math.min(32, value * 1.25))} />
    </Bar>
    <Divider />
    <Show when={mode() === "capture"} fallback={
      <Show when={frame()} fallback={<Empty title="Frame timeline" />}>
        {id => <Column style={{ flex: 1, minHeight: 0, padding: 12, gap: 8 }}>
          <Row style={{ gap: 6, alignItems: "center", flexWrap: "wrap" }}>
            <Label size={13}>Frame #{id()}</Label>
            <Spacer />
            <Label mono subtle>{capturedSpans() ? `Exact trace spans · Capture #${capturedSpans()}` : "Estimated from counters"}</Label>
            <Show when={omittedSpans()}><Label subtle>{omittedSpans()} spans omitted</Label></Show>
            <Show when={!capturedSpans() && ws.live() && !ws.capture()}>
              <Tool label="Record exact spans" onClick={() => { ws.setRecordDetail("detailed"); void ws.run(ws.record); }} />
            </Show>
          </Row>
          <Row style={{ gap: 4, alignItems: "center" }}>
            <Label mono subtle>{`${timelineView()[0].toFixed(2)} – ${timelineView()[1].toFixed(2)} ms${timelineFit() && timelineView()[1] > timelineView()[0]
              ? ` · ${(timelineFit() / (timelineView()[1] - timelineView()[0])).toFixed(1)}×` : ""}`}</Label>
            <Spacer />
            <Tool label="−" onClick={() => zoomTimeline(0.8)} />
            <Tool label="+" onClick={() => zoomTimeline(1.25)} />
            <Tool label="Fit" onClick={() => setTimeline([0, 0])} />
          </Row>
          <InteractiveCanvas label="Five-lane frame timeline" interactive tip={timelineTip()}
            onViewport={(start, end) => { setTimelineView([start, end]); if (timeline()[0] === timeline()[1]) setTimelineFit(end - start); }}
            project={(w, h) => { frameRevision(); return core.projectFrameGantt(id(), w, h, ...timeline()); }}
            onHover={point => {
              const hit = core.hitTestFrameGantt(id(), point.x, point.y, point.width, point.height, ...timeline());
              setTimelineTip(hit ? `${hit.name} · ${hit.detail}` : "");
            }}
            onLeave={() => setTimelineTip("")}
            onContext={(point, scenePoint) => {
              const selected = core.hitTestFrameGantt(id(), point.x, point.y, point.width, point.height, ...timeline());
              if (selected) ws.showMenu(frameActions(id(), selected), scenePoint);
            }}
            onPress={() => { timelineDragged = false; }}
            onClick={point => {
              if (timelineDragged) return;
              setSpan(core.hitTestFrameGantt(id(), point.x, point.y, point.width, point.height, ...timeline()) ?? undefined);
              ws.setFrameTab("breakdown");
              ws.showInspector(true);
            }}
            onDrag={(point, dx) => { timelineDragged = true; moveTimeline(-dx / Math.max(1, point.width - 96)); }}
            onWheel={(dx, dy, size) => moveTimeline((dx || dy) / Math.max(1, size.width - 96))}
            onZoom={(scale, point) => zoomTimeline(scale, (point.x - 92) / Math.max(1, point.width - 96))}
            onKey={key => {
              switch (key.toLowerCase()) {
                case "w": zoomTimeline(1.25); break;
                case "s": zoomTimeline(0.8); break;
                case "a": moveTimeline(-0.15); break;
                case "d": moveTimeline(0.15); break;
                case "0": setTimeline([0, 0]); break;
              }
            }}
            onReset={() => setTimeline([0, 0])} />
        </Column>}
      </Show>}>
      <Show when={capture()} fallback={<Empty title="No completed capture" hint="Record a trace to inspect recorded spans and export a Perfetto file." />}>
        {id => <Column style={{ flex: 1, minHeight: 0 }}>
          <Section title={`Capture #${id()}`}>
            <Row style={{ gap: 6 }}>
              <Tool label="Export .pftrace" icon="export" onClick={() => void ws.saveTrace(id())} />
              <Tool label="Open Perfetto" icon="open" onClick={() => void ws.run(() => core.openInPerfetto(id()))} />
            </Row>
            <KeyValues fields={core.captureDetail()} />
          </Section>
          <SliceTable query={core.captureSummary} render={row => <TableRow row={row()} onClick={() => { choose(row().id); setMode("timeline"); }} />} />
        </Column>}
      </Show>
    </Show>
  </PageLayout>;
}

function balanceFields(fields: core.DetailField[], query: string, hideZero: boolean): Record<string, core.DetailField[]> {
  const groups: Record<string, core.DetailField[]> = {};
  const needle = query.trim().toLowerCase();
  for (const field of fields) {
    if (hideZero && /^0(?:\.0+)?$/.test(field.value)) continue;
    if (needle && !`${field.name} ${field.value}`.toLowerCase().includes(needle)) continue;
    const name = field.name;
    const group = /budget|e2e|at ms|trigger|presented|topology|missed|skip|cadence|deadline|^id$/.test(name) ? "Budget & Cadence"
      : /raster|gpu|submit|surface|encode|compose|acquire|^passes$|^draws$/.test(name) ? "Raster & GPU"
      : /layout|shaped|text reused|style/.test(name) ? "Layout & Text"
      : /record|canvas|semantics|repaint|accessibility|platform views/.test(name) ? "Record & Canvas"
      : /bytes|atlas|cache|texture|heap|picture|layer/.test(name) ? "Resources & Cache" : "UI & Script";
    (groups[group] ??= []).push(field);
  }
  return groups;
}

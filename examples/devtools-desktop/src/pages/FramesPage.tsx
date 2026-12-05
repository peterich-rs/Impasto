import { computed, signal, effect, untracked, View } from "impasto";
import { Column, Row } from "../components/ui.tsx";
import * as core from "@app/devtools-core";
import { panWindow, zoomWindow, type TimeWindow } from "../charts/viewport";
import { InteractiveCanvas } from "../charts/InteractiveCanvas";
import { Legend } from "../charts/Tracks";
import { Bar, Divider, Empty, KeyValues, Label, Pane, Readable, Search, Section, Spacer, Tabs, Tool, ms } from "../components/ui";
import { SliceTable, TableRow } from "../components/SliceTable";
import { PageLayout } from "../shell/PageLayout";
import { formatCadence, useWorkspace } from "../state/workspace";
import { FrameBlock } from "./FrameBlock";

const inspectorTabs = [{ id: "breakdown", label: "Breakdown" }, { id: "repaints", label: "Repainted views" }, { id: "js", label: "JS & reactive" }];
const pageTabs = [{ id: "timeline", label: "Timeline" }, { id: "capture", label: "Capture summary" }];
const frameLegend: readonly [string, number][] = [
  ["Script", 0], ["Layout", 1], ["Record", 2], ["Other CPU", 3], ["Raster", 4], ["GPU", 5], ["Compositor", 6], ["Over budget / missed present", 7],
];
const paintPaths = ["", "fast_layer_patch", "picture_patch", "full_picture_rebuild", "canvas_redraw"];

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
  const timelineView = signal<TimeWindow>([0, 0]);
  const timelineFit = signal(0);
  const panStrip = signal(false);
  const spaceHeld = signal(false);
  const [jank, setJank] = ws.preference("frames.problemType", "any");
  const baseline = signal<string | undefined>(undefined);
  const fieldSearch = signal("");
  const hideZero = signal(false);
  const groups = signal<string[]>(["Budget & Cadence"]);
  const span = signal<core.Hit | undefined>(undefined);
  const mode = signal("timeline");
  const repaintPath = signal("");
  const repaintSort = signal("");
  const repaintMessage = signal("");
  let stripDelta = 0;
  let timelineDragged = false;
  const capture = computed(() => ws.tick()?.latestCapture ?? undefined);
  const count = computed(() => ws.tick()?.frameCount ?? 0);
  const frame = computed(() => focus() ?? ws.tick()?.latestFrame ?? undefined);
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
    ws.showInspector(true);
  }
  effect(() => {
    const intent = ws.intent();
    if (intent.kind === "frame" && intent.frameId) untracked(() => { choose(intent.frameId); if (intent.range) range.set(intent.range); });
  });
  let previousStep = ws.frameStep();
  effect(() => {
    const delta = ws.frameStep() - previousStep;
    previousStep = ws.frameStep();
    if (delta) untracked(() => choose(core.stepFrame(frame() ?? null, delta)));
  });
  let generation = ws.generation();
  effect(() => {
    if (generation === ws.generation()) return;
    generation = ws.generation();
    focus.set(undefined);
    range.set(undefined);
    span.set(undefined);
    skip.set(0);
    timeline.set([0, 0]);
  });
  effect(() => {
    const id = frame();
    const latest = capture();
    if (id && latest && ws.live() && core.captureContains(id)) void ws.run(() => core.loadFrameSpans(latest, id));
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
  effect(() => { if (capture()) mode.set("capture"); });
  const detail = computed(() => {
    frameRevision();
    const id = frame();
    return id ? core.getFrameDetail(id) : [];
  });
  const context = computed(() => {
    frameRevision(); ws.resource();
    const id = frame();
    return id ? core.frameContext(id) : [];
  });
  const compare = computed(() => {
    ws.frame();
    const ids = range();
    return ids ? core.compareFrameRange(...ids) : undefined;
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
    const columns = Math.max(1, Math.min(Math.floor(width / pitch()), count() || 1));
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
  function jumpJank(direction: number) { choose(core.stepProblemFrame(frame() ?? null, direction, jank())); }
  const frameFields = computed(() => balanceFields(detail(), fieldSearch(), hideZero()));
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
  const inspector = <Column style={{ flex: 1, minHeight: 0 }}>
    <Bar><Tabs items={inspectorTabs} selected={ws.frameTab()} select={ws.setFrameTab} /></Bar>
    <Divider />
    <If when={compare()} else={
      <If when={frame()} else={<Empty title="No frames retained" hint="Connect to a target and interact with its window to generate frames." />}>
        {id => <>
          <If when={ws.frameTab() === "repaints"} else={<Pane>
            <If when={ws.frameTab() === "js"} else={<>
              <If when={span()}>{bar => <><Section title={bar().name} detail={bar().detail}>
                <KeyValues fields={bar().fields} />
              </Section><Divider /></>}</If>
              <Section title={`Frame #${id()}`}>
                <Row style={{ gap: 8, flexWrap: "wrap" }}>
                  <Each of={[["UI", "ui ms"], ["Raster", "raster ms"], ["End-to-end", "e2e ms"], ["Budget", "budget ms"]]}>{(item) => {
                    const value = () => detail().find(field => field.name === item()[1])?.value;
                    return <If when={value()}><Column style={{ gap: 2, minWidth: 53 }}>
                      <Label subtle size={10}>{item()[0]}</Label><Label mono weight={600}>{`${Number(value()).toFixed(2)} ms`}</Label>
                    </Column></If>;
                  }}</Each>
                </Row>
                <Each of={context().filter(row => row.kind === "block")} key={row => row.id}>{row =>
                  <FrameBlock row={row()} frameId={id()} navigate={ws.nav.go} showScript={() => ws.setFrameTab("js")} />
                }</Each>
                <Row style={{ gap: 4, flexWrap: "wrap" }}>
                  <Tool label={baseline() === id() ? "Clear A" : "Pin as A"} onClick={() => baseline.set(baseline() === id() ? undefined : id())} />
                  <Tool label={hideZero() ? "Show zeros" : "Hide zeros"} onClick={() => hideZero.set(!hideZero())} />
                  <Tool label="Copy frame JSON" onClick={() => ws.copy(core.frameJson(id()))} />
                </Row>
                <Search value={fieldSearch()} change={fieldSearch.set} placeholder="Filter frame fields" />
                <If when={baseline() && diff().length}>
                  <Section title={`A #${baseline()} → B #${id()}`}><KeyValues fields={diff()} /></Section>
                </If>
                <Each of={Object.keys(frameFields())}>{name => <>
                  <Tool label={`${groups().includes(name()) ? "−" : "+"} ${name()}`} onClick={() => groups.update(open => open.includes(name()) ? open.filter(group => group !== name()) : [...open, name()])} />
                  <If when={groups().includes(name()) || fieldSearch().length > 0}>
                    <KeyValues fields={frameFields()[name()] ?? []} />
                  </If>
                </>}</Each>
              </Section>
            </>}>
              <Section title={`Frame #${id()} · JS & reactive`}>
                <Tool label="Open in flamegraph" icon="chevron" onClick={() => ws.nav.go({ kind: "js", subTab: "flamegraph", frameId: id() })} />
                <KeyValues fields={detail().filter(field => /updates|sets|nodes created|ffi |style resolves|callback ms|canvas |script ms/.test(field.name))} />
                <Each of={context().filter(row => row.kind === "stack")} key={row => row.id}>{row => <Readable mono size={11}>{row().detail}</Readable>}</Each>
              </Section>
            </If>
          </Pane>}>
            <Section title={`Repaints in #${id()}`}>
              <KeyValues fields={(ws.repaint(), core.frameRepaintSummary(id()))} empty={repaintMessage() || "Waiting for repaint data"} />
              <Row style={{ gap: 4, flexWrap: "wrap" }}>
                <Tool label={repaintPath() || "All paths"} onClick={() => repaintPath.set(paintPaths[(paintPaths.indexOf(repaintPath()) + 1) % paintPaths.length])} />
                <Tool label={repaintSort() ? "By commands" : "Frame order"} onClick={() => repaintSort.set(repaintSort() ? "" : "commands")} />
              </Row>
            </Section>
            <SliceTable query={(offset, limit) => {
              ws.repaint(); return core.queryFrameRepaints(id(), repaintPath(), repaintSort(), offset, limit);
            }} render={row => <TableRow row={row()} onClick={() => ws.nav.go({ kind: "view", nodeId: row().id,
              highlight: true, fromFrameId: id() })} />} />
          </If>
        </>}
      </If>
    }>{comparison => <Pane>
      <Section title="Range comparison" detail={`${comparison().selected.count} selected`}>
        <KeyValues fields={([
          ["Hitch (ms/s)", (stats) => stats.hitchMsPerSec.toFixed(1)],
          ["Dropped", (stats) => String(stats.droppedFrames)],
          ["On-time", (stats) => `${stats.onTimePct.toFixed(1)}%`],
          ["Cadence", formatCadence],
          ["P95 bottleneck", (stats) => ms(stats.p95Ms)],
          ["P95 E2E", (stats) => ms(stats.p95E2eMs)],
          ["UI / Raster / GPU over", (stats) => `${stats.uiJankCount} / ${stats.rasterJankCount} / ${stats.gpuJankCount}`],
        ] satisfies [string, (stats: core.FrameStats) => string][]).map(([name, format]) => ({
          name, value: `${format(comparison().selected)} / ${format(comparison().all)}`, depth: 0,
        }))} />
        <Label subtle>Selected / retained frames</Label>
        <Tool label="Clear selection" onClick={() => range.set(undefined)} />
      </Section>
    </Pane>}</If>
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
      <InteractiveCanvas label="Frame strip" height={110} interactive tip={tip()} onSize={size => stripWidth.set(size.width)}
        project={(width, height) => {
          ws.frame();
          const view = viewport(width);
          return core.projectFrameStrip(width, height, view.start, view.columns, frame(), range()?.[0], range()?.[1], jank() === "any" ? null : jank());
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
          if (key === "Left" || key === "Right") choose(core.stepFrame(frame() ?? null, key === "Left" ? -1 : 1));
          if (key === "Escape") range.set(undefined);
          if (key === " " || key === "Space") spaceHeld.set(true);
          if (key.toLowerCase() === "j") jumpJank(-1);
          if (key.toLowerCase() === "k") jumpJank(1);
        }} onKeyUp={key => { if (key === " " || key === "Space") spaceHeld.set(false); }}
        onBlur={() => spaceHeld.set(false)} />
      <Legend entries={frameLegend} />
    </Section>
    <Divider />
    <Bar>
      <Tabs items={pageTabs} selected={mode()} select={mode.set} />
      <Spacer />
      <Tool label="Follow latest" disabled={!focus() && skip() === 0} onClick={() => { focus.set(undefined); skip.set(0); range.set(undefined); }} />
      <Tool label="Pan frames" active={panStrip()} onClick={() => panStrip.set(!panStrip())} />
      <Tool label="−" onClick={() => pitch.update(value => Math.max(0.5, value / 1.25))} />
      <Tool label="+" onClick={() => pitch.update(value => Math.min(32, value * 1.25))} />
    </Bar>
    <Divider />
    <If when={mode() === "capture"} else={
      <If when={frame()} else={<Empty title="Frame timeline" />}>
        {id => <Column style={{ flex: 1, minHeight: 0, padding: 12, gap: 8 }}>
          <Row style={{ gap: 6, alignItems: "center", flexWrap: "wrap" }}>
            <Label size={13}>Frame #{id()}</Label>
            <Spacer />
            <Label mono subtle>{capturedSpans() ? `Exact trace spans · Capture #${capturedSpans()}` : "Estimated from counters"}</Label>
            <If when={omittedSpans()}><Label subtle>{omittedSpans()} spans omitted</Label></If>
            <If when={!capturedSpans() && ws.live() && !ws.capture()}>
              <Tool label="Record exact spans" onClick={() => { ws.setRecordDetail("detailed"); void ws.run(ws.record); }} />
            </If>
          </Row>
          <Row style={{ gap: 4, alignItems: "center" }}>
            <Label mono subtle>{`${timelineView()[0].toFixed(2)} – ${timelineView()[1].toFixed(2)} ms${timelineFit() && timelineView()[1] > timelineView()[0]
              ? ` · ${(timelineFit() / (timelineView()[1] - timelineView()[0])).toFixed(1)}×` : ""}`}</Label>
            <Spacer />
            <Tool label="−" onClick={() => zoomTimeline(0.8)} />
            <Tool label="+" onClick={() => zoomTimeline(1.25)} />
            <Tool label="Fit" onClick={() => timeline.set([0, 0])} />
          </Row>
          <InteractiveCanvas label="Five-lane frame timeline" interactive tip={timelineTip()}
            onViewport={(start, end) => { timelineView.set([start, end]); if (timeline()[0] === timeline()[1]) timelineFit.set(end - start); }}
            project={(w, h) => { frameRevision(); return core.projectFrameGantt(id(), w, h, ...timeline()); }}
            onHover={point => {
              const hit = core.hitTestFrameGantt(id(), point.x, point.y, point.width, point.height, ...timeline());
              timelineTip.set(hit ? `${hit.name} · ${hit.detail}` : "");
            }}
            onLeave={() => timelineTip.set("")}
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
                case "w": zoomTimeline(1.25); break;
                case "s": zoomTimeline(0.8); break;
                case "a": moveTimeline(-0.15); break;
                case "d": moveTimeline(0.15); break;
                case "0": timeline.set([0, 0]); break;
              }
            }}
            onReset={() => timeline.set([0, 0])} />
        </Column>}
      </If>}>
      <If when={capture()} else={<Empty title="No completed capture" hint="Record a trace to inspect recorded spans and export a Perfetto file." />}>
        {id => <Column style={{ flex: 1, minHeight: 0 }}>
          <Section title={`Capture #${id()}`}>
            <Row style={{ gap: 6 }}>
              <Tool label="Export .pftrace" icon="export" onClick={() => void ws.saveTrace(id())} />
              <Tool label="Open Perfetto" icon="open" onClick={() => void ws.run(() => core.openInPerfetto(id()))} />
            </Row>
            <KeyValues fields={core.captureDetail()} />
          </Section>
          <SliceTable query={core.captureSummary} render={row => <TableRow row={row()} onClick={() => { choose(row().id); mode.set("timeline"); }} />} />
        </Column>}
      </If>
    </If>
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

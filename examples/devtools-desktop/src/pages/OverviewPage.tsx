import { colorScheme, computed, effect, selector, signal, View } from "impasto";
import * as core from "@app/devtools-core";
import { PageLayout } from "../shell/PageLayout";
import { Badge, Bar, Card, Divider, Empty, KeyValues, Label, MetricCard, Pane, ProportionBar, Section, Spacer, StatusPill, Tabs, TileMatrix, Tool, bytes, ms } from "../components/ui";
import { Tracks, type Track } from "../charts/Tracks";
import type { TimeWindow } from "../charts/viewport";
import { useWorkspace } from "../state/workspace";
import { Icon } from "../components/Icons";
import { canvasPalette, type Tone } from "../theme/tokens";

const tracks: readonly Track[] = [
  { label: "Frame bottleneck", legend: [["Bottleneck", 84], ["Budget", 81]], unit: "ms" },
  { label: "Pipeline", legend: [["UI", 0], ["Raster", 4], ["GPU", 5]], unit: "ms" },
  { label: "JavaScript heap", legend: [["Used", 48]], unit: "MiB" },
  { label: "Network", legend: [["Active requests", 22], ["Latency (s)", 23]], unit: "" },
];
const windows = ["10", "30", "60"].map(id => ({ id, label: `${id}s` }));
const auditFilters = [
  { id: "all", label: "All" },
  { id: "critical", label: "Critical" },
  { id: "warning", label: "Warnings" },
] as const;

export function OverviewPage() {
  const ws = useWorkspace();
  const [window, setWindow] = ws.preference("overview.window", "30");
  const auditFilter = signal<"all" | "critical" | "warning">("all");
  const selected = signal("");
  const isSelectedAudit = selector(selected);
  let generation = ws.generation();
  effect(() => {
    const nextGen = ws.generation();
    if (nextGen === generation) return;
    generation = nextGen;
    selected.set("");
  });
  const audits = computed(() => { ws.audit(); return core.getLiveAudits(); });
  const visibleAudits = computed(() => {
    const f = auditFilter();
    const all = audits();
    if (f === "all") return all;
    return all.filter(item => item.severity === f);
  });
  const finding = computed(() => audits().find(item => item.id === selected()));
  const evidence = computed(() => {
    const issue = finding();
    if (!issue) return [];
    if (issue.page === "frame") ws.frame();
    else if (issue.page === "view") ws.repaint();
    else if (issue.page === "network") ws.networkRecords();
    else if (issue.page === "js") ws.runtime();
    return core.auditEvidence(issue.id);
  });
  const session = ws.session;
  const stats = ws.hudStats;
  const hitchNote = computed(() => {
    const sample = stats();
    if (!sample?.count) return ws.cadenceLabel();
    if (sample.droppedFrames) {
      const stages = [
        [sample.uiJankCount, "UI"], [sample.rasterJankCount, "Raster"], [sample.gpuJankCount, "GPU"],
      ] as const;
      const attribution = stages.filter(([count]) => count > 0).map(([count, stage]) => `${count} ${stage}`).join(", ");
      return `${sample.droppedFrames} dropped${attribution ? ` (${attribution})` : ""} · ${ws.cadenceLabel()}`;
    }
    const hz = session()?.refreshRate ?? (sample.budgetMs > 0 ? 1000 / sample.budgetMs : 0);
    return `${sample.onTimePct.toFixed(1).replace(/\.0$/, "")}% on-time · ${ws.cadenceLabel()}${hz ? ` · ${Math.round(hz)} Hz` : ""}`;
  });
  const frameNote = computed(() => {
    const sample = stats();
    if (!sample?.count) return "—";
    const budget = sample.budgetMs > 0 ? `${ms(sample.budgetMs)} budget · ` : "";
    const over = sample.jankCount ? ` · ${sample.jankCount} over` : "";
    return `${budget}E2E ${ms(sample.p95E2eMs)}${over}`;
  });
  const metrics = [
    {
      title: "Hitch",
      value: ws.hitchLabel,
      note: hitchNote,
      tone: (): Tone => ws.hitchTone() ?? "default",
      act: () => ws.nav.go({ kind: "frame", frameId: stats()?.worstFrameId ?? core.worstFrame() ?? ws.latestFrame(), tab: "breakdown" }),
    },
    {
      title: "Frame P95",
      value: computed(() => stats()?.count ? ms(stats()?.p95Ms) : "—"),
      note: frameNote,
      tone: (): Tone => (stats()?.jankCount ?? 0) > 0 ? "warn" : "default",
      act: () => ws.nav.go({ kind: "frame", frameId: stats()?.worstFrameId ?? core.worstFrame() ?? ws.latestFrame(), tab: "breakdown" }),
    },
    {
      title: "Compositor only",
      value: computed(() => stats()?.count ? `${stats()!.compositorPct.toFixed(0)}%` : "—"),
      note: () => "Fast-path frames",
      act: () => ws.nav.go({ kind: "frame" }),
    },
    {
      title: "JS heap",
      value: computed(() => ws.jsHeapBytes() ? bytes(ws.jsHeapBytes()) : "—"),
      note: () => "Memory used",
      act: () => ws.nav.go({ kind: "js", subTab: "memory" }),
    },
    {
      title: "Network",
      value: computed(() => String(ws.networkCount())),
      note: computed(() => `${ws.activeNetCount()} active`),
      act: () => ws.nav.go({ kind: "network" }),
    },
    {
      title: "Issues",
      value: computed(() => String(ws.errorCount() + audits().length)),
      note: computed(() => `${audits().length} active audits`),
      tone: (): Tone => ws.errorCount() + audits().length > 0 ? "warn" : "ok",
      act: () => {
        const firstAudit = audits()[0];
        if (firstAudit) inspect(firstAudit);
        else if (ws.errorCount() > 0) ws.nav.go({ kind: "console", errorSeq: ws.latestErrorSeq() });
        else ws.nav.go({ kind: "console" });
      },
    },
  ];
  const frameEnd = computed(() => { ws.frame(); ws.generation(); return core.overviewWindowEnd(0); });
  const heapEnd = computed(() => { ws.runtime(); ws.generation(); return core.overviewWindowEnd(2); });
  const networkEnd = computed(() => { ws.networkRecords(); ws.generation(); return core.overviewWindowEnd(3); });
  const end = computed(() => Math.ceil(Math.max(frameEnd(), heapEnd(), networkEnd()) / 1000) * 1000);
  const frameStart = computed(() => { ws.frame(); ws.generation(); return core.overviewWindowStart(0); });
  const heapStart = computed(() => { ws.runtime(); ws.generation(); return core.overviewWindowStart(2); });
  const networkStart = computed(() => { ws.networkRecords(); ws.generation(); return core.overviewWindowStart(3); });
  const spanMs = computed(() => Number(window()) * 1000);
  const defaultStart = computed(() => Math.max(0, end() - spanMs()));
  const activityDomain = computed<TimeWindow | undefined>(() => {
    const hi = end();
    if (hi <= 0) return undefined;
    const starts = [frameStart(), heapStart(), networkStart()].filter(
      (value): value is number => value != null && Number.isFinite(value),
    );
    const earliest = starts.length > 0 ? Math.max(0, Math.floor(Math.min(...starts) / 1000) * 1000) : defaultStart();
    const lo = Math.min(defaultStart(), earliest);
    return hi > lo ? [lo, hi] : undefined;
  });
  function inspect(issue: core.Finding) {
    if (issue.page === "frame") ws.nav.go({ kind: "frame", frameId: issue.selection, tab: "breakdown" });
    if (issue.page === "view") ws.nav.go({ kind: "view", nodeId: issue.selection || undefined,
      mode: issue.tab === "layout" ? "layout" : "tree", highlight: !!issue.selection });
    if (issue.page === "network") ws.nav.go({ kind: "network", token: issue.selection || undefined,
      tab: "timing", status: issue.tab === "error" ? "error" : undefined });
    if (issue.page === "js") ws.nav.go({ kind: "js", subTab: "resources" });
  }
  ws.bindCopy("overview", () => { const issue = finding(); return issue ? JSON.stringify({ ...issue, evidence: evidence() }, null, 2) : undefined; });
  const environment = computed(() => {
    const target = session();
    if (!target) return [];
    return [
      ["Application", target.appName], ["Platform", target.platform], ["Process", String(target.pid)],
      ["OS", target.os], ["Framework", target.frameworkVersion],
      ["Viewport", target.width && target.height ? `${target.width} × ${target.height} @ ${target.dpr}x` : "—"],
      ["Refresh", target.refreshRate ? `${Math.round(target.refreshRate)} Hz` : "—"],
      ["Thread topology", target.topology ?? "—"],
    ].map(([name, value]) => ({ name, value, depth: 0 }));
  });

  const pipelineSegments = computed(() => {
    const sample = stats();
    const pal = canvasPalette(colorScheme());
    if (!sample?.count) return [];
    const budget = Math.max(0.1, sample.budgetMs || 16.67);
    const mean = Math.max(0, sample.meanMs);
    const tail = Math.max(0, sample.p95Ms - mean);
    const headroom = Math.max(0, budget - Math.max(mean, sample.p95Ms));
    return [
      { label: "Mean", value: mean, formatted: ms(mean), color: pal.accent },
      { label: "P95 tail", value: tail, formatted: ms(tail), color: sample.jankCount > 0 ? pal.warn : pal.buckets[1] },
      { label: "Headroom", value: headroom, formatted: ms(headroom), color: pal.ok },
    ];
  });

  const budgetMatrixBuckets = computed(() => {
    const sample = stats();
    const pal = canvasPalette(colorScheme());
    if (!sample?.count) return [];
    const onTime = sample.onTimeCount;
    const failed = sample.failedPresentCount;
    return [
      { label: "On budget", value: onTime, formatted: String(onTime), color: pal.ok },
      { label: "UI jank", value: sample.uiJankCount, formatted: String(sample.uiJankCount), color: pal.buckets[0] },
      { label: "Raster jank", value: sample.rasterJankCount, formatted: String(sample.rasterJankCount), color: pal.buckets[4] },
      { label: "GPU jank", value: sample.gpuJankCount, formatted: String(sample.gpuJankCount), color: pal.buckets[1] },
      ...(failed > 0 ? [{ label: "Failed present", value: failed, formatted: String(failed), color: pal.danger }] : []),
    ];
  });

  return (
    <PageLayout
      title="Overview"
      subtitle={session() ? `${session()!.appName} · ${session()!.platform}` : "Session telemetry"}
      status={
        <If when={session()}>
          <StatusPill
            label={ws.live() ? (ws.paused() ? "Paused" : "Streaming") : "Session loaded"}
            tone={ws.live() ? (ws.paused() ? "warn" : "ok") : "accent"}
            dot
          />
        </If>
      }
      actions={<Tabs items={windows} selected={window()} select={setWindow} />}
      inspectorTitle={finding() ? "Audit evidence" : "Session"}
      inspector={() => (
        <Pane>
          <If when={finding()} else={<>
            <Section title="Target environment"><KeyValues fields={environment()} empty="Select a target to inspect its environment" /></Section>
            <If when={ws.capabilities().length > 0}>
              <Divider />
              <Section title="Agent capabilities">
                <View class="flex-row flex-wrap gap-1.5">
                  <Each of={ws.capabilities()}>{value => <Badge label={value().replace(/_/g, " ")} mono />}</Each>
                </View>
              </Section>
            </If>
          </>}>
            {issue => (
              <Section title={issue().title}>
                <Label mono tone="warn">{issue().metric}</Label>
                <Label lines={5} subtle>{issue().summary}</Label>
                <Each of={evidence()} key={row => row.id}>{row => (
                  <View class="flex-col gap-0.5 py-1.5">
                    <Label lines={2}>{row().name}</Label>
                    <Label mono subtle>{row().detail}</Label>
                  </View>
                )}</Each>
                <Tool label="Inspect evidence" variant="primary" icon="chevron" onClick={() => inspect(issue())} />
              </Section>
            )}
          </If>
        </Pane>
      )}
    >
      <Pane>
        <If when={session()} else={
          <View class="max-w-[700px] w-full self-center flex-col gap-4 px-5 py-7">
            <Card class="p-6 gap-4 flex-col">
              <View class="flex-row items-center justify-between gap-2">
                <StatusPill label={ws.sessions().length > 0 ? `${ws.sessions().length} target(s) discovered` : "Scanning local & USB targets"} tone={ws.sessions().length > 0 ? "ok" : "accent"} dot />
                <Badge label="DevTools v2" mono />
              </View>
              <View class="flex-col gap-1.5">
                <Label size={18} weight={600}>Connect to an Impasto app</Label>
                <Label size={12} subtle lines={3}>Launch an Impasto app with DevTools enabled, or open a saved session archive (.impasto-session, .zip, .pftrace) to inspect offline.</Label>
              </View>
              <If when={ws.sessions().length > 0}>
                <View class="flex-col gap-2 pt-1">
                  <Each of={ws.sessions()} key={target => target.id}>{target => (
                    <View class="flex-row items-center gap-3 p-3 rounded-xl border border-border bg-secondary/45 hover:bg-accent/40">
                      <View class="w-8 h-8 rounded-lg bg-primary/12 border border-primary/25 items-center justify-center shrink-0">
                        <Icon name="target" size={16} tone="accent" />
                      </View>
                      <View class="flex-col flex-1 min-w-0 gap-0.5">
                        <Label size={13} weight={600}>{target().name}</Label>
                        <Label mono size={10} subtle>{target().platform} · {target().pid == null ? target().id : `PID ${target().pid}`}</Label>
                      </View>
                      <If when={target().hasSourceMap}><Badge label="Symbols" mono /></If>
                      <Tool label="Attach" variant="primary" icon="arrowRight" onClick={() => void ws.attach(target().id)} />
                    </View>
                  )}</Each>
                </View>
              </If>
              <Divider />
              <View class="flex-row items-center gap-2 flex-wrap">
                <Tool label="Open recording" variant={ws.sessions().length > 0 ? "outline" : "primary"} icon="open" onClick={() => void ws.openArtifact()} />
                <Tool label="Command palette" variant="outline" icon="search" shortcut="⌘K" onClick={() => ws.setCommand(true)} />
              </View>
            </Card>
            <View class="flex-row gap-3 flex-wrap">
              <Card class="flex-1 min-w-[240px] p-4 gap-2 flex-col">
                <View class="flex-row items-center gap-2">
                  <Icon name="terminal" size={14} tone="accent" />
                  <Label size={12} weight={600}>Launch with telemetry</Label>
                </View>
                <Label size={11} subtle lines={3}>Run `impasto run` or set `IMPASTO_DEVTOOLS=1` when launching a local host to appear automatically.</Label>
              </Card>
              <Card class="flex-1 min-w-[240px] p-4 gap-2 flex-col">
                <View class="flex-row items-center gap-2">
                  <Icon name="keyboard" size={14} tone="accent" />
                  <Label size={12} weight={600}>Fast navigation</Label>
                </View>
                <Label size={11} subtle lines={3}>Drag across any timeline track to compare a range of frames, or press ⌘K to jump anywhere.</Label>
              </Card>
            </View>
          </View>
        }>
          <View class="flex-col gap-3.5 p-4">
            <View repaintBoundary class="flex-row flex-wrap gap-2.5">
              <Each of={metrics}>{metric => (
                <View class="flex-1 min-w-[140px]">
                  <MetricCard
                    title={metric().title}
                    value={metric().value()}
                    note={metric().note()}
                    tone={metric().tone?.() ?? "default"}
                    onClick={metric().act}
                  />
                </View>
              )}</Each>
            </View>
            <Card class="p-4 gap-3 flex-col">
              <View class="flex-row items-center justify-between gap-2">
                <View class="flex-row items-center gap-2">
                  <Icon name="overview" size={15} tone="accent" />
                  <Label size={13} weight={600}>Activity</Label>
                  <Badge label={`Last ${window()}s`} mono />
                </View>
                <Label size={11} subtle>Drag to pan · Shift+Drag to select range · ⌘+Scroll to zoom</Label>
              </View>
              <Tracks
                tracks={tracks}
                columns={2}
                overview
                reset={`${ws.generation()}|${window()}`}
                domain={activityDomain()}
                live={ws.live() && !ws.paused()}
                defaultSpan={Math.min(spanMs(), end())}
                onRange={ws.framesInTime}
                projectTrack={(index, w, h, range) => {
                  ws.generation();
                  if (index < 2) ws.frame();
                  else if (index === 2) ws.runtime();
                  else ws.networkRecords();
                  return core.projectOverviewTrack(index, w, h, range?.[0] ?? defaultStart(), range?.[1] ?? end()) ?? undefined;
                }}
                onClick={(time, index) => {
                  if (index <= 1) {
                    const frameId = core.frameNearTime(time);
                    if (frameId) ws.nav.go({ kind: "frame", frameId });
                  } else if (index === 2) ws.nav.go({ kind: "js", subTab: "memory" });
                  else ws.nav.go({ kind: "network" });
                }}
              />
            </Card>
            <View class="flex-row gap-3.5 items-start flex-wrap">
              <Card class="flex-1 min-w-[340px] p-4 gap-3 flex-col">
                <View class="flex-row items-center justify-between gap-2 flex-wrap">
                  <View class="flex-row items-center gap-2">
                    <Label size={13} weight={600}>Live audits</Label>
                    <Badge label={String(audits().length)} tone={audits().length > 0 ? "warn" : "ok"} mono />
                  </View>
                  <Tabs items={auditFilters} selected={auditFilter()} select={auditFilter.set} />
                </View>
                <Divider />
                <If when={visibleAudits().length > 0} else={
                  <View class="flex-col gap-2 py-2 items-start">
                    <StatusPill
                      label={audits().length === 0 ? "All checks passing" : "No audits match this severity"}
                      tone={audits().length === 0 ? "ok" : "muted"}
                      icon={audits().length === 0 ? "check" : "filter"}
                    />
                    <Label subtle size={11}>
                      {audits().length === 0
                        ? "No frame hitches, layout overflows, or failing requests detected in the active window."
                        : "Switch back to All to view other retained findings."}
                    </Label>
                  </View>
                }>
                  <View class="flex-col gap-2">
                    <Each of={visibleAudits()} key={issue => issue.id}>{issue => (
                      <View
                        class="rounded-xl border border-border bg-secondary/40 p-3 flex-col gap-2"
                        classList={{
                          "bg-accent/70 border-input": isSelectedAudit(issue().id),
                        }}
                      >
                        <View class="flex-row items-center gap-2 min-w-0">
                          <Icon name="warning" size={14} tone={issue().severity === "critical" ? "danger" : issue().severity === "warning" ? "warn" : "accent"} />
                          <View class="flex-1 min-w-0">
                            <Label size={12} weight={600}>{issue().title}</Label>
                          </View>
                          <Badge label={issue().metric} tone={issue().severity === "critical" ? "danger" : "warn"} mono />
                        </View>
                        <Label size={11} subtle lines={2}>{issue().summary}</Label>
                        <View class="flex-row items-center justify-end gap-1.5">
                          <Tool size="sm" label="Evidence" variant="outline" onClick={() => { selected.set(issue().id); ws.showInspector(true); }} />
                          <Tool size="sm" label="Inspect" variant="outline" icon="arrowRight" onClick={() => inspect(issue())} />
                        </View>
                      </View>
                    )}</Each>
                  </View>
                </If>
              </Card>
              <View class="flex-col gap-3.5 flex-1 min-w-[300px]">
                <If when={stats()?.count ? stats() : undefined}>
                  {sample => (
                    <View class="flex-col gap-3.5">
                      <Card class="p-4 gap-3 flex-col">
                        <View class="flex-row items-center justify-between">
                          <Label size={13} weight={600}>Frame pipeline</Label>
                          <Label size={11} mono subtle>Budget {ms(sample().budgetMs)}</Label>
                        </View>
                        <View class="flex-row gap-3">
                          <View class="flex-col flex-1 gap-0.5">
                            <Label size={10} subtle>Mean</Label>
                            <Label size={15} weight={600} mono>{ms(sample().meanMs)}</Label>
                          </View>
                          <View class="flex-col flex-1 gap-0.5">
                            <Label size={10} subtle>P95</Label>
                            <Label size={15} weight={600} mono tone={sample().jankCount > 0 ? "warn" : "default"}>{ms(sample().p95Ms)}</Label>
                          </View>
                          <View class="flex-col flex-1 gap-0.5">
                            <Label size={10} subtle>On-time</Label>
                            <Label size={15} weight={600} mono tone="ok">{`${sample().onTimePct.toFixed(1).replace(/\.0$/, "")}%`}</Label>
                          </View>
                          <View class="flex-col flex-1 gap-0.5">
                            <Label size={10} subtle>Dropped</Label>
                            <Label size={15} weight={600} mono tone={sample().droppedFrames > 0 ? "danger" : "default"}>{String(sample().droppedFrames)}</Label>
                          </View>
                        </View>
                        <ProportionBar segments={pipelineSegments()} />
                      </Card>
                      <TileMatrix
                        title="Frame budget health"
                        summary={`${sample().count} frames · ${sample().onTimeCount} on budget`}
                        buckets={budgetMatrixBuckets()}
                        capacity={sample().count}
                        footerHint={sample().jankCount > 0
                          ? `${sample().jankCount} frame(s) exceeded ${ms(sample().budgetMs)} budget · est. ${sample().droppedFrames} missed refresh interval(s)`
                          : "All sampled frames met target cadence"}
                        action={
                          <Tool
                            size="sm"
                            label={sample().jankCount > 0 ? "Inspect worst frame" : "Open Frames"}
                            variant="outline"
                            icon="arrowRight"
                            onClick={() => ws.nav.go({ kind: "frame", frameId: sample().worstFrameId ?? core.worstFrame() ?? ws.latestFrame(), tab: "breakdown" })}
                          />
                        }
                      />
                    </View>
                  )}
                </If>
              </View>
            </View>
          </View>
        </If>
      </Pane>
    </PageLayout>
  );
}

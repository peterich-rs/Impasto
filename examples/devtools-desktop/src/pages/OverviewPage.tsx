import { computed, signal, View } from "impasto";
import * as core from "@app/devtools-core";
import { PageLayout } from "../shell/PageLayout";
import { Badge, Bar, Divider, Empty, KeyValues, Label, MetricCard, Pane, Section, Tabs, Tool, bytes, ms } from "../components/ui";
import { Tracks, type Track } from "../charts/Tracks";
import { useWorkspace } from "../state/workspace";
import { Icon } from "../components/Icons";
import type { Tone } from "../theme/tokens";

const tracks: readonly Track[] = [
  { label: "Frame bottleneck", legend: [["Bottleneck", 84], ["Budget", 81]], unit: "ms" },
  { label: "Pipeline", legend: [["UI", 0], ["Raster", 4], ["GPU", 5]], unit: "ms" },
  { label: "JavaScript heap", legend: [["Used", 48]], unit: "MiB" },
  { label: "Network", legend: [["Active requests", 22], ["Latency (s)", 23]], unit: "" },
];
const windows = ["10", "30", "60"].map(id => ({ id, label: `${id}s` }));

export function OverviewPage() {
  const ws = useWorkspace();
  const [window, setWindow] = ws.preference("overview.window", "30");
  const selected = signal("");
  const audits = computed(() => { ws.audit(); return core.getLiveAudits(); });
  const finding = () => audits().find(item => item.id === selected());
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
    { title: "Hitch", value: ws.hitchLabel, note: hitchNote,
      tone: (): Tone => ws.hitchTone() ?? "default" },
    { title: "Frame P95", value: computed(() => stats()?.count ? ms(stats()?.p95Ms) : "—"),
      note: frameNote,
      tone: (): Tone => (stats()?.jankCount ?? 0) > 0 ? "warn" : "default" },
    { title: "Compositor only", value: computed(() => stats()?.count ? `${stats()!.compositorPct.toFixed(0)}%` : "—"),
      note: () => "Fast-path frames" },
    { title: "JS heap", value: computed(() => ws.jsHeapBytes() ? bytes(ws.jsHeapBytes()) : "—"),
      note: () => "Memory used" },
    { title: "Network", value: computed(() => String(ws.networkCount())),
      note: computed(() => `${ws.activeNetCount()} active`) },
    { title: "Issues", value: computed(() => String(ws.errorCount() + audits().length)),
      note: computed(() => `${audits().length} active audits`),
      tone: (): Tone => ws.errorCount() + audits().length > 0 ? "warn" : "default" },
  ];
  const frameEnd = computed(() => { ws.frame(); ws.generation(); return core.overviewWindowEnd(0); });
  const heapEnd = computed(() => { ws.runtime(); ws.generation(); return core.overviewWindowEnd(2); });
  const networkEnd = computed(() => { ws.networkRecords(); ws.generation(); return core.overviewWindowEnd(3); });
  const end = computed(() => Math.ceil(Math.max(frameEnd(), heapEnd(), networkEnd()) / 1000) * 1000);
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
  return <PageLayout title="Overview" actions={<Tabs items={windows} selected={window()} select={setWindow} />}
    inspectorTitle={finding() ? "Audit evidence" : "Session"}
    inspector={() => <Pane>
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
      </>}>{issue => <Section title={issue().title}>
        <Label mono tone="warn">{issue().metric}</Label>
        <Label lines={5} subtle>{issue().summary}</Label>
        <Each of={evidence()} key={row => row.id}>{row =>
          <View class="flex-col gap-0.5 py-1.5">
            <Label lines={2}>{row().name}</Label>
            <Label mono subtle>{row().detail}</Label>
          </View>
        }</Each>
        <Tool label="Inspect evidence" icon="chevron" onClick={() => inspect(issue())} />
      </Section>}</If>
    </Pane>}>
    <Pane>
      <If when={session()} else={<Empty title="Waiting for a target"
        hint="Launch an Impasto app with DevTools enabled, or open a recording to inspect a previous session."
        action={<View class="flex-row flex-wrap gap-2 justify-center">
          <Each of={ws.sessions()} key={target => target.id}>{target =>
            <Tool label={`Attach: ${target().name}`} icon="target" onClick={() => void ws.attach(target().id)} />
          }</Each>
          <Tool label="Open recording" icon="open" onClick={() => { void ws.openArtifact(); }} />
        </View>} />}>
        <View repaintBoundary class="flex-row flex-wrap gap-2 p-2.5 bg-background">
          <Each of={metrics}>{metric =>
            <View class="flex-1 min-w-[130px]">
              <MetricCard
                title={metric().title}
                value={metric().value()}
                note={metric().note()}
                tone={metric().tone?.() ?? "default"}
              />
            </View>
          }</Each>
        </View>
        <Divider />
      </If>
      <Section title="Activity" detail={`Last ${window()} seconds`}>
        <Tracks tracks={tracks} overview reset={`${ws.generation()}|${window()}`} onRange={ws.framesInTime} projectTrack={(index, w, h, range) => {
          ws.generation();
          if (index < 2) ws.frame();
          else if (index === 2) ws.runtime();
          else ws.networkRecords();
          return core.projectOverviewTrack(index, w, h, range?.[0] ?? end() - Number(window()) * 1000, range?.[1] ?? end()) ?? undefined;
        }} onClick={(time, index) => {
          if (index <= 1) {
            const frameId = core.frameNearTime(time);
            if (frameId) ws.nav.go({ kind: "frame", frameId });
          } else if (index === 2) ws.nav.go({ kind: "js", subTab: "memory" });
          else ws.nav.go({ kind: "network" });
        }} />
      </Section>
      <Divider />
      <Section title="Live audits" detail={String(audits().length)}>
        <If when={audits().length} else={<Label subtle>{session() ? "No issues in the retained telemetry" : "Audits appear as telemetry arrives"}</Label>}>
          <Each of={audits()} key={issue => issue.id}>{issue =>
            <View class="rounded bg-secondary" classList={{ "bg-primary/15": selected() === issue().id }}>
              <Bar>
                <Icon name="warning" tone={issue().severity === "critical" ? "danger" : issue().severity === "warning" ? "warn" : "accent"} />
                <View class="flex-col flex-1 min-w-0">
                  <Label weight={600}>{issue().title}</Label>
                  <Label subtle>{issue().summary}</Label>
                </View>
                <Label mono size={11} subtle>{issue().metric}</Label>
                <Tool label="Evidence" onClick={() => { selected.set(issue().id); ws.showInspector(true); }} />
                <Tool label="Inspect" icon="chevron" onClick={() => inspect(issue())} />
              </Bar>
            </View>
          }</Each>
        </If>
      </Section>
    </Pane>
  </PageLayout>;
}

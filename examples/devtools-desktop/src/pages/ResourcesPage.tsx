import { computed, signal, effect } from "impasto";
import { Column, Row } from "../components/ui.tsx";
import { pickFiles } from "@impasto/file-system";
import * as core from "@app/devtools-core";
import { Bar, Divider, Empty, KeyValues, Label, Pane, Section, Tabs, Tool, bytes } from "../components/ui";
import { TableRow, SliceTable } from "../components/SliceTable";
import { InteractiveCanvas } from "../charts/InteractiveCanvas";
import { Tracks, type Track } from "../charts/Tracks";
import { PageLayout } from "../shell/PageLayout";
import { useWorkspace } from "../state/workspace";

const tabs = [{ id: "trends", label: "Runtime resources" }, { id: "bundle", label: "Bundle analyzer" }, { id: "archive", label: "Session & artifacts" }];
const tracks: readonly Track[] = [
  { label: "Resident memory", legend: [["Atlas", 48], ["Offscreen peak", 51], ["Images", 49], ["JS heap", 52]], unit: "MiB" },
  { label: "Scene objects", legend: [["Atlas entries", 48], ["Textures", 51], ["Pictures", 49], ["Layers", 52]], unit: "" },
  { label: "Atlas pressure", legend: [["Hit rate (%)", 49], ["Evictions", 52]], unit: "" },
];

export function ResourcesPage() {
  const ws = useWorkspace();
  const tab = signal("trends");
  const path = signal<string[]>([]);
  const metric = signal("bytecode");
  const hit = signal<core.Hit | undefined>(undefined);
  const tooltip = signal("");
  const assets = signal(false);
  const bundle = computed(() => ws.tick()?.bundleLoaded ?? false);
  const artifact = ws.artifact;
  const comparison = signal<{ a: string; b: string; rows: core.Row[] } | undefined>(undefined);
  const comparing = signal(false);
  async function compare() {
    comparing.set(true);
    try {
      const [baseline, candidate] = await pickFiles({ multiple: true, accept: [".impasto-session", ".zip"] });
      if (!baseline) return;
      if (!candidate) { ws.setNotice("Select a baseline and candidate recording"); return; }
      const rows = await core.compareRecordings(baseline.relativePath, candidate.relativePath);
      comparison.set({ a: baseline.name, b: candidate.name, rows });
    } finally { comparing.set(false); }
  }
  effect(() => {
    const intent = ws.intent();
    if (intent.kind === "resources") tab.set(intent.subTab ?? "trends");
  });
  effect(() => {
    artifact()?.name;
    path.set([]);
    hit.set(undefined);
  });
  return <PageLayout title="Resources & Bundle" actions={<Tool label="Open artifact" icon="open" onClick={() => void ws.openArtifact()} />}
    inspectorTitle={tab() === "bundle" ? "Bundle inspector" : "Resources inspector"}
    inspector={<If when={tab() === "bundle" && bundle()} else={<Pane>
      <Section title="Latest frame"><KeyValues fields={(ws.frame(), core.resourceDetail())} empty="Connect to capture resource metrics" /></Section>
      <If when={artifact()}>{file => <><Divider /><Section title="Loaded artifact" detail={bytes(file().bytes)}>
        <Label lines={3}>{file().name}</Label><Label subtle>{file().kind}</Label>
        <If when={file().packets != null}><Label mono subtle>{file().packets} packets</Label></If>
      </Section></>}</If>
    </Pane>}>
      <Column style={{ flex: 1, minHeight: 0 }}>
        <If when={hit()}>{item => <><Section title={item().name} detail={item().detail}>
          <KeyValues fields={item().fields} />
        </Section><Divider /></>}</If>
        <Bar><Tabs items={[{ id: "modules", label: "Top modules" }, { id: "assets", label: "External assets" }]}
          selected={assets() ? "assets" : "modules"} select={id => assets.set(id === "assets")} /></Bar>
        <Divider />
        <SliceTable reset={String(assets())} query={(offset, limit) => {
          ws.resource(); return core.queryBundleRows(assets(), offset, limit);
        }} render={row => <TableRow row={row()} />}
          empty={assets() ? "No external assets in the report" : "No modules in the report"} />
      </Column>
    </If>}>
    <Bar><Tabs items={tabs} selected={tab()} select={tab.set} /></Bar>
    <Divider />
    <If when={tab() === "trends"} else={
      <If when={tab() === "bundle"} else={<Pane>
        <Section title="Session recording">
          <Label subtle lines={3}>Export the retained telemetry for offline inspection. ZIP can include a staged Perfetto capture.</Label>
          <Row style={{ gap: 4, flexWrap: "wrap" }}>
            <Tool label="Export session ZIP" icon="export" disabled={!ws.tick()?.session} onClick={() => void ws.saveSession("zip")} />
            <Tool label="Export .impasto-session" disabled={!ws.tick()?.session} onClick={() => void ws.saveSession("gzip")} />
            <Tool label="Open recording" icon="open" onClick={() => void ws.openArtifact()} />
          </Row>
        </Section>
        <Divider />
        <Section title="Compare offline sessions">
          <Tool label="Choose two recordings" disabled={comparing()} onClick={() => void ws.run(compare)} />
          <If when={comparison()}>{result => <>
            <Label mono lines={3}>{`A · ${result().a}   B · ${result().b}`}</Label>
            <KeyValues fields={result().rows.map(row => ({ name: row.name, value: row.detail, depth: 0 }))} />
          </>}</If>
        </Section>
        <Divider />
        <Section title="Artifacts">
          <If when={artifact()} else={<Label subtle>Open a bundle report, symbols, or a Perfetto trace from disk</Label>}>
            {file => <>
              <Label>{file().name}</Label>
              <Label subtle>{file().kind} · {bytes(file().bytes)}</Label>
              <If when={file().kind === "Perfetto trace"}>
                <Tool label="Open in Perfetto" icon="open" onClick={() => void ws.run(() => core.openInPerfetto("0"))} />
              </If>
            </>}
          </If>
          <Tool label="Open artifact" icon="open" onClick={() => void ws.openArtifact()} />
        </Section>
      </Pane>}>
        <If when={bundle()} else={<Empty title="Open a bundle size report"
          hint="Generate bundle-size.json with impasto build bundle --analyze-size."
          action={<Tool label="Open bundle report" icon="open" onClick={() => void ws.openArtifact()} />} />}>
          <Pane>
            <Section title="Bundle size" detail={metric() === "bytecode" ? "Apportioned bytecode" : "Rendered JavaScript"}>
              <KeyValues fields={(ws.resource(), core.bundleSummary())} />
              <Tabs items={[{ id: "bytecode", label: "Apportioned bytecode" }, { id: "rendered", label: "Rendered JS" }]}
                selected={metric()} select={value => { metric.set(value); hit.set(undefined); }} />
              <Row style={{ gap: 4, flexWrap: "wrap" }}>
                <Tool label="All chunks" active={path().length === 0} onClick={() => { path.set([]); hit.set(undefined); }} />
                <Each of={path()}>{(name, index) => <Tool label={name()} icon="chevron" active={index() === path().length - 1}
                  onClick={() => { path.set(path().slice(0, index() + 1)); hit.set(undefined); }} />}</Each>
              </Row>
              <InteractiveCanvas label="Squarified bundle treemap" height={380} interactive tip={tooltip()}
                project={(width, height) => { ws.resource(); return core.projectBundleTreemap(width, height, path(), metric()); }}
                onHover={point => {
                  const found = core.hitTestBundleTreemap(point.x, point.y, point.width, point.height, path(), metric());
                  tooltip.set(found ? `${found.id} · ${found.detail}` : "");
                }}
                onClick={point => {
                  const found = core.hitTestBundleTreemap(point.x, point.y, point.width, point.height, path(), metric());
                  if (!found) return;
                  hit.set(found);
                  ws.showInspector(true);
                  if (found.path.length) path.set(found.path);
                }} onReset={() => { path.set([]); hit.set(undefined); }} />
            </Section>
          </Pane>
        </If>
      </If>
    }>
      <Pane><Section title="Resource trends">
        <Tracks tracks={tracks} height={100} reset={ws.generation()} onRange={ws.framesInTime}
          projectTrack={(track, width, height, window) => {
            ws.frame();
            ws.runtime();
            return core.projectResourceTrack(track, width, height, window?.[0] ?? 0, window?.[1] ?? 0) ?? undefined;
          }} />
      </Section></Pane>
    </If>
  </PageLayout>;
}

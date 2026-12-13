import { computed, signal, effect, View } from "impasto";
import { pickFiles } from "@impasto/file-system";
import * as core from "@app/devtools-core";
import { Bar, Card, Divider, Empty, KeyValues, Label, Pane, Section, Tabs, Tool, bytes } from "../components/ui";
import { Icon } from "../components/Icons";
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
  const hoveredTile = signal<core.Hit | undefined>(undefined);
  const assets = signal(false);
  const bundle = ws.bundleLoaded;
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
    ws.generation();
    path.set([]);
    hit.set(undefined);
    hoveredTile.set(undefined);
  });
  const resourceFields = computed(() => {
    ws.frame();
    return core.resourceDetail();
  });
  return <PageLayout title="Resources & Bundle"
    tabs={<Tabs variant="underline" items={tabs} selected={tab()} select={tab.set} />}
    actions={<Tool variant="outline" label="Open artifact" icon="open" onClick={() => void ws.openArtifact()} />}
    inspectorTitle={tab() === "bundle" ? "Bundle inspector" : "Resources inspector"}
    inspector={() => <If when={tab() === "bundle" && bundle()} else={<Pane>
      <Section title="Latest frame"><KeyValues fields={resourceFields()} empty="Connect to capture resource metrics" /></Section>
      <If when={artifact()}>{file => <><Divider /><Section title="Loaded artifact" detail={bytes(file().bytes)}>
        <Label lines={3}>{file().name}</Label><Label subtle>{file().kind}</Label>
        <If when={file().packets != null}><Label mono subtle>{file().packets} packets</Label></If>
      </Section></>}</If>
    </Pane>}>
      <View class="flex-col flex-1 min-h-0">
        <If when={hit()}>{item => <><Section title={item().name} detail={item().detail}>
          <KeyValues fields={item().fields} />
        </Section><Divider /></>}</If>
        <View class="px-2 bg-sidebar/30 shrink-0">
          <Tabs variant="underline" items={[{ id: "modules", label: "Top modules" }, { id: "assets", label: "External assets" }]}
            selected={assets() ? "assets" : "modules"} select={id => assets.set(id === "assets")} />
        </View>
        <Divider />
        <SliceTable reset={String(assets())} query={(offset, limit) => {
          ws.resource(); return core.queryBundleRows(assets(), offset, limit);
        }} render={row => <TableRow row={row()} />}
          empty={assets() ? "No external assets in the report" : "No modules in the report"} />
      </View>
    </If>}>
    <If when={tab() === "trends"} else={
      <If when={tab() === "bundle"} else={<Pane>
        <View class="flex-col gap-3.5 p-4">
          <Card class="p-4 gap-3 flex-col">
            <View class="flex-row items-center gap-2">
              <Icon name="export" size={14} tone="accent" />
              <Label size={13} weight={600}>Session recording</Label>
            </View>
            <Label subtle lines={3}>Export retained telemetry for offline inspection. ZIP archives can include a staged Perfetto capture.</Label>
            <View class="flex-row gap-2 flex-wrap">
              <Tool label="Export session ZIP" variant="primary" icon="export" disabled={!ws.session()} onClick={() => void ws.saveSession("zip")} />
              <Tool label="Export .impasto-session" variant="outline" disabled={!ws.session()} onClick={() => void ws.saveSession("gzip")} />
              <Tool label="Open recording" variant="outline" icon="open" onClick={() => void ws.openArtifact()} />
            </View>
          </Card>
          <Card class="p-4 gap-3 flex-col">
            <View class="flex-row items-center gap-2">
              <Icon name="layers" size={14} tone="accent" />
              <Label size={13} weight={600}>Compare offline sessions</Label>
            </View>
            <Label size={11} subtle>Pick a baseline and candidate recording to diff frame cadence, hitch, and heap budgets.</Label>
            <View class="flex-row">
              <Tool label="Choose two recordings" variant="outline" disabled={comparing()} onClick={() => void ws.run(compare)} />
            </View>
            <If when={comparison()}>{result => <>
              <Label mono lines={3}>{`A · ${result().a}   B · ${result().b}`}</Label>
              <KeyValues fields={result().rows.map(row => ({ name: row.name, value: row.detail, depth: 0 }))} />
            </>}</If>
          </Card>
          <Card class="p-4 gap-3 flex-col">
            <View class="flex-row items-center gap-2">
              <Icon name="open" size={14} tone="accent" />
              <Label size={13} weight={600}>Artifacts</Label>
            </View>
            <If when={artifact()} else={<Label subtle>Open a bundle report, symbols, or a Perfetto trace from disk</Label>}>
              {file => <>
                <Label weight={500}>{file().name}</Label>
                <Label subtle>{file().kind} · {bytes(file().bytes)}</Label>
                <If when={file().kind === "Perfetto trace"}>
                  <Tool label="Open in Perfetto" variant="outline" icon="open" onClick={() => void ws.run(() => core.openInPerfetto("0"))} />
                </If>
              </>}
            </If>
            <View class="flex-row">
              <Tool label="Open artifact" variant="outline" icon="open" onClick={() => void ws.openArtifact()} />
            </View>
          </Card>
        </View>
      </Pane>}>
        <If when={bundle()} else={
          <View class="p-4">
            <Empty
              framed
              icon="resources"
              tone="accent"
              title="Open a bundle size report"
              hint="Generate bundle-size.json with impasto build bundle --analyze-size."
              action={<Tool label="Open bundle report" variant="primary" icon="open" onClick={() => void ws.openArtifact()} />}
            />
          </View>
        }>
          <Pane>
            <View class="p-4">
              <Card class="p-4 gap-3 flex-col">
                <View class="flex-row items-center justify-between">
                  <Label size={13} weight={600}>Bundle size</Label>
                  <Label size={11} mono subtle>{metric() === "bytecode" ? "Apportioned bytecode" : "Rendered JavaScript"}</Label>
                </View>
                <KeyValues fields={(ws.resource(), core.bundleSummary())} />
                <Tabs items={[{ id: "bytecode", label: "Apportioned bytecode" }, { id: "rendered", label: "Rendered JS" }]}
                  selected={metric()} select={value => { metric.set(value); hit.set(undefined); }} />
                <View class="flex-row gap-1.5 flex-wrap">
                  <Tool size="sm" label="All chunks" variant="outline" active={path().length === 0} onClick={() => { path.set([]); hit.set(undefined); }} />
                  <Each of={path()}>{(name, index) => <Tool size="sm" label={name()} variant="outline" icon="chevron" active={index() === path().length - 1}
                    onClick={() => { path.set(path().slice(0, index() + 1)); hit.set(undefined); }} />}</Each>
                </View>
                <InteractiveCanvas
                  label="Squarified bundle treemap"
                  height={380}
                  interactive
                  framed
                  tip={hoveredTile() ? `${hoveredTile()!.id} · ${hoveredTile()!.detail}` : ""}
                  highlight={hoveredTile()?.highlight ?? undefined}
                  project={(width, height) => { ws.resource(); return core.projectBundleTreemap(width, height, path(), metric()); }}
                  onHover={point => {
                    const found = core.hitTestBundleTreemap(point.x, point.y, point.width, point.height, path(), metric());
                    hoveredTile.set(found ?? undefined);
                  }}
                  onLeave={() => hoveredTile.set(undefined)}
                  onClick={point => {
                    const found = core.hitTestBundleTreemap(point.x, point.y, point.width, point.height, path(), metric());
                    if (!found) return;
                    hit.set(found);
                    ws.showInspector(true);
                    if (found.path.length) path.set(found.path);
                  }}
                  onReset={() => { path.set([]); hit.set(undefined); hoveredTile.set(undefined); }}
                />
              </Card>
            </View>
          </Pane>
        </If>
      </If>
    }>
      <Pane>
        <View class="p-4">
          <Card class="p-4 gap-3 flex-col">
            <Label size={13} weight={600}>Resource trends</Label>
            <Tracks tracks={tracks} height={100} reset={ws.generation()} onRange={ws.framesInTime}
              projectTrack={(track, width, height, window) => {
                ws.frame();
                ws.runtime();
                return core.projectResourceTrack(track, width, height, window?.[0] ?? 0, window?.[1] ?? 0) ?? undefined;
              }} />
          </Card>
        </View>
      </Pane>
    </If>
  </PageLayout>;
}

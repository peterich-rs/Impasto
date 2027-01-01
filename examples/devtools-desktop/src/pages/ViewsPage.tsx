import { colorScheme, computed, produce, reconcile, selector, signal, store, effect, cleanup, untracked, View, type Node } from "impasto";
import * as core from "@app/devtools-core";
import { Bar, Divider, Empty, KeyValues, Label, Pane, Search, Section, Spacer, Tabs, Tool } from "../components/ui";
import { SourceLink } from "../components/SourceLink";
import { SliceTable, TableRow } from "../components/SliceTable";
import { PageLayout } from "../shell/PageLayout";
import { useWorkspace } from "../state/workspace";

const modes = [{ id: "tree", label: "Tree" }, { id: "leaderboard", label: "Repaint leaderboard" },
  { id: "layout", label: "Layout issues" }, { id: "layers", label: "Layer tree" }];
const paths = ["", "full_picture_rebuild", "picture_patch", "canvas_redraw", "fast_layer_patch"];

function parseJson<T>(raw: string | undefined | null): T | undefined {
  if (!raw) return undefined;
  try { return JSON.parse(raw) as T; }
  catch { return undefined; }
}

export function ViewsPage() {
  const ws = useWorkspace();
  const mode = signal("tree");
  const layerMode = signal("layers");
  const query = signal("");
  const [filter, setFilter] = ws.preference("views.repaintPath", "");
  const match = signal(0);
  const [expandedMap, setExpandedMap] = store<Record<string, boolean>>({});
  const expandedIds = computed(() => Object.keys(expandedMap).filter(id => expandedMap[id]));
  const selected = signal("");
  const isSelectedNode = selector(selected);
  const layer = signal("");
  const activeInspectionId = computed(() => mode() === "layers" ? layer() : selected());
  const isSelectedInspection = selector(activeInspectionId);
  const locate = signal<number | undefined>(undefined);
  const layerFrame = signal<string | undefined>(undefined);
  const overlay = ws.overlay;
  const deepInspect = computed(() => ws.profile() === "deep_inspect");
  let hover: ReturnType<typeof setTimeout> | undefined;
  let treePanel: Node | null = null;
  let generation = ws.generation();
  effect(() => {
    const nextGen = ws.generation();
    if (nextGen === generation) return;
    generation = nextGen;
    selected.set("");
    layer.set("");
    setExpandedMap(reconcile({}));
    locate.set(undefined);
    layerFrame.set(undefined);
    match.set(-1);
  });

  function find(node: string) {
    if (!node) return;
    const ancestors = core.viewAncestors(node);
    if (ancestors.length > 0) {
      setExpandedMap(produce(draft => {
        for (const id of ancestors) draft[id] = true;
      }));
    }
    locate.set(core.locateView(node, expandedIds()) ?? undefined);
  }
  function selectedNode(node: string, highlight = true) {
    selected.set(node);
    ws.setCopyScope("view");
    ws.showInspector(true);
    if (highlight && ws.live()) void ws.updateOverlay({ highlightNode: node });
  }
  async function refresh(kind: string, inspect = true) {
    if (!ws.live()) return;
    if (kind === "tree") {
      await core.refreshViewSnapshot(2000);
      if (ws.selfSnapshotFrozen()) ws.requestSnapshotSync();
      if (selected()) find(selected());
    }
    if (kind === "leaderboard") {
      await core.refreshRepaintLeaderboard(100);
      if (ws.selfSnapshotFrozen()) ws.requestSnapshotSync();
    }
    if (kind === "layout") {
      await core.refreshLayoutIssues(inspect);
      if (ws.selfSnapshotFrozen()) ws.requestSnapshotSync();
    }
    if (kind === "layers") {
      await core.loadLayerTree(layerFrame() ?? null);
      if (ws.selfSnapshotFrozen()) ws.requestSnapshotSync();
    }
  }
  effect(() => {
    const intent = ws.intent();
    if (intent.kind !== "view") return;
    mode.set(intent.mode ?? "tree");
    layerFrame.set(intent.fromFrameId);
    if (intent.nodeId) {
      query.set("");
      setFilter("");
      selected.set(intent.nodeId);
      untracked(() => find(intent.nodeId!));
    }
  });
  effect(() => {
    const kind = mode();
    const live = ws.live();
    const enabled = deepInspect();
    if (live && (kind !== "layers" || enabled)) untracked(() => { void ws.run(() => refresh(kind)); });
  });
  cleanup(() => {
    if (hover !== undefined) clearTimeout(hover);
    if (ws.live() && ws.overlay().highlightNode) void ws.updateOverlay({ highlightNode: undefined });
  });
  const source = computed(() => {
    ws.repaint();
    return selected() ? core.nodeSource(selected()) : [];
  });
  const sourceLocation = computed(() => {
    const fields = source();
    const part = (name: string) => fields.find(field => field.name === name)?.value;
    const path = part("path");
    if (!path) return undefined;
    return {
      path,
      component: part("component") || "Source",
      line: Number(part("line")),
      column: Number(part("column")),
    };
  });
  const detail = computed(() => {
    ws.repaint();
    return mode() === "layers"
      ? core.viewInspectionDetail(layerMode(), layer())
      : mode() !== "tree" ? core.viewInspectionDetail(mode(), selected())
      : selected() ? core.getViewNodeDetail(selected()) : [];
  });
  const model = computed<Record<string, number[]>>(() => {
    ws.repaint();
    if (!selected()) return {};
    return parseJson<Record<string, number[]>>(core.viewNodeJson(selected(), "box_model")) ?? {};
  });
  const origins = computed<Record<string, Record<string, string>>>(() => {
    ws.repaint();
    if (!selected()) return {};
    return parseJson<Record<string, Record<string, string>>>(core.viewNodeJson(selected(), "style_origins")) ?? {};
  });
  const box = (name: string) => {
    const values = model()[name] as number[] | undefined;
    if (!values) return "—";
    return values.map(value => value.toFixed(1)).join(name === "content" ? " × " : " / ");
  };
  const tree = (offset: number, limit: number) => { ws.repaint(); return core.queryViewTree(expandedIds(), query(), filter(), offset, limit); };
  const hits = computed(() => query() ? tree(0, 0).total : 0);
  function jumpMatch(direction: number) {
    const total = hits();
    if (!total) return;
    const next = (match() + direction + total) % total;
    const row = tree(next, 1).rows[0];
    if (row) { match.set(next); selectedNode(row.id); locate.set(next); }
  }
  effect(() => { query(); match.set(-1); });
  function treeKey(key: string) {
    if (key === "Left" || key === "Right") {
      const current = selected();
      if (!current) return;
      if (key === "Left" && !expandedMap[current]) {
        const parent = core.viewAncestors(current)[0];
        if (parent) { selectedNode(parent); find(parent); }
      } else {
        setExpandedMap(current, key === "Right");
      }
      return;
    }
    if (key !== "Up" && key !== "Down") return;
    if (query()) { jumpMatch(key === "Up" ? -1 : 1); return; }
    const position = core.locateView(selected(), expandedIds());
    const next = position == null ? 0 : Math.max(0, position + (key === "Up" ? -1 : 1));
    const row = tree(next, 1).rows[0];
    if (row) { selectedNode(row.id); locate.set(next); }
  }
  ws.bindCopy("view", () => selected() ? core.viewNodeJson(selected(), null) ?? undefined : undefined);
  const repaintFrames = computed(() => { ws.repaint(); return selected() ? core.nodeFrames(selected()) : []; });
  return <PageLayout title="Views" inspectorTitle={mode() === "layers" ? "Layer inspector" : "View inspector"}
    tabs={<Tabs variant="underline" items={modes} selected={mode()} select={next => { mode.set(next); locate.set(undefined); }} />}
    actions={<>
      <Tool label="Pick" icon="pick" variant="outline" active={overlay().pickMode} disabled={!ws.live()} onClick={() => void ws.updateOverlay({ pickMode: !overlay().pickMode })} />
      <Tool label="Rainbow" icon="layers" variant="outline" active={overlay().repaintRainbow} disabled={!ws.live()} onClick={() => void ws.updateOverlay({ repaintRainbow: !overlay().repaintRainbow })} />
      <Tool label="Layout scan" icon="scan" variant="outline" active={overlay().layoutScan} disabled={!ws.live()} onClick={() => void ws.updateOverlay({ layoutScan: !overlay().layoutScan })} />
      <Tool label="Refresh inspection" icon="refresh" variant="outline" iconOnly disabled={!ws.live()} onClick={() => void ws.run(() => refresh(mode()))} />
    </>}
    inspector={() => <Pane>
      <If when={mode() === "layers" ? layer() : selected()} else={<Empty title="Select a view" hint="Inspect its layout, repaint history and original source." />}>
        <If when={mode() === "tree" && selected()}>
          <Section title="Scene box">
            <BoxModel model={model()} copy={name => void ws.copy(box(name), name)} />
            <KeyValues fields={detail().filter(field => ["x", "y", "w", "h", "focusable", "kind"].includes(field.name))} />
          </Section>
          <Divider />
          <If when={Object.keys(origins()).length > 0}>
            <Section title="Winning style declarations">
              <Each of={Object.keys(origins())}>{origin => {
                const values = () => origins()[origin()] as Record<string, string>;
                return <View class="flex-col gap-1">
                  <Label weight={600}>{origin()}</Label>
                  <KeyValues fields={Object.entries(values()).map(([name, value]) => ({ name, value, depth: 0 }))} />
                </View>;
              }}</Each>
            </Section><Divider />
          </If>
        </If>
        <If when={sourceLocation()}>
          {loc => (
            <>
              <Section title={loc().component}>
                <SourceLink text={`${loc().path}:${loc().line}:${loc().column}`}
                  path={loc().path} line={loc().line} column={loc().column} />
                <Tool label={`Editor · ${ws.editor()}`} onClick={() => ws.setEditor(ws.editor() === "vscode" ? "cursor" : ws.editor() === "cursor" ? "zed" : "vscode")} />
              </Section>
              <Divider />
            </>
          )}
        </If>
        <Section title="Details">
          <KeyValues fields={detail()} />
          <If when={mode() === "layout" || mode() === "leaderboard"}>
            <Tool label="Locate in tree" icon="chevron" onClick={() => ws.nav.go({ kind: "view", nodeId: selected(), highlight: true })} />
          </If>
        </Section>
        <If when={repaintFrames().length > 0}>
          <Divider /><Section title="Repainted in frames"><View class="flex-row gap-1 flex-wrap">
            <Each of={repaintFrames()}>{id => <Tool label={`#${id()}`} onClick={() => ws.nav.go({ kind: "frame", frameId: id(), tab: "repaints" })} />}</Each>
          </View></Section>
        </If>
      </If>
    </Pane>}>
    <If when={mode() === "tree"} else={
      <If when={mode() === "layers" && ws.live() && !deepInspect()} else={<>
        <If when={mode() === "layers"}>
          <Bar><Tabs items={[{ id: "layers", label: "Layers" }, { id: "pictures", label: "Pictures" }]} selected={layerMode()} select={layerMode.set} />
            <Spacer /><Label mono subtle>{layerFrame() ? `Frame #${layerFrame()}` : "Latest retained tree"}</Label></Bar>
        </If>
        <SliceTable reset={`${mode()}|${layerMode()}`} query={(offset, limit) => {
          ws.repaint(); return core.queryViewInspection(mode() === "layers" ? layerMode() : mode(), offset, limit);
        }} render={row => <TableRow row={row()} selected={isSelectedInspection(row().id)} onClick={() => {
          if (mode() === "layers") { layer.set(row().id); ws.showInspector(true); }
          else if (mode() === "layout") {
            ws.nav.go({ kind: "view", mode: "tree", nodeId: row().id, highlight: true });
          } else selectedNode(row().id);
        }}><If when={row().count}><Label mono size={11} tone="warn">{mode() === "layout" ? `+${row().count.toFixed(1)} px` : row().count}</Label></If></TableRow>} />
      </>}>
        <View class="p-4">
          <Empty
            framed
            icon="resources"
            tone="accent"
            title="Layer tree capture is off"
            hint="Enable Deep Inspect to retain layer trees, offscreen surfaces, and picture command counts."
            action={<Tool label="Enable Deep Inspect" variant="primary" icon="bolt" onClick={() => void ws.setProfile("deep_inspect")} />}
          />
        </View>
      </If>
    }>
      <View class="px-4 py-2 bg-muted/35 flex-row items-center gap-2 flex-wrap shrink-0">
        <Search value={query()} change={query.set} placeholder="Search views or source" controller={ws.bindSearch} />
        <If when={query()}>
          <View class="rounded-md bg-secondary border border-border/80 px-2 py-0.5">
            <Label mono subtle size={11}>{`${hits()} matches`}</Label>
          </View>
          <Tool size="sm" variant="outline" label="Previous match" icon="left" iconOnly onClick={() => jumpMatch(-1)} />
          <Tool size="sm" variant="outline" label="Next match" icon="chevron" iconOnly onClick={() => jumpMatch(1)} />
        </If>
        <Spacer />
        <Tool
          size="sm"
          variant="outline"
          icon="filter"
          active={!!filter()}
          label={filter() ? filter().replace(/_/g, " ") : "All repaint paths"}
          onClick={() => setFilter(paths[(paths.indexOf(filter()) + 1) % paths.length])}
        />
      </View>
      <Divider />
      <View focusable ref={node => { treePanel = node; }} onKey={treeKey} class="flex-1 min-h-0">
        <SliceTable
          reset={`${query()}|${filter()}`}
          locate={locate()}
          empty={query() || filter() ? "No views match the active filter" : ws.live() ? "No views match the current snapshot" : "No view tree in this session"}
          emptyHint={query() || filter() ? "Try clearing the search query or repaint path filter." : undefined}
          emptyAction={query() || filter() ? (
            <Tool
              label="Reset filters"
              variant="outline"
              onClick={() => {
                const prevQuery = query();
                const prevFilter = filter();
                query.set("");
                setFilter("");
                ws.pushUndo("Reset view filters", () => {
                  query.set(prevQuery);
                  setFilter(prevFilter);
                });
              }}
            />
          ) : undefined}
          query={tree}
          itemType={row => (row?.expandable ? "branch" : "leaf")}
          render={row => <TableRow showGuides row={row()} selected={isSelectedNode(row().id)}
            onClick={() => { selectedNode(row().id); if (treePanel !== null) treePanel.focus(); }}
            actions={() => [
              { label: "Copy node ID", run: () => void ws.copy(row().id) },
              ...[["source", "Component and source path"], ["box_model", "Layout JSON"], ["style_origins", "Styles JSON"]].map(([section, label]) => ({
                label: `Copy ${label}`, run: () => void ws.copy(core.viewNodeJson(row().id, section) ?? ""),
              })),
            ]}
            onPointerEnter={() => {
              if (!ws.live() || overlay().pickMode) return;
              if (hover !== undefined) clearTimeout(hover);
              hover = setTimeout(() => void ws.updateOverlay({ highlightNode: row().id }), 50);
            }}
            onPointerLeave={() => {
              if (hover !== undefined) { clearTimeout(hover); hover = undefined; }
              if (ws.live() && !overlay().pickMode && overlay().highlightNode !== (selected() || null)) {
                void ws.updateOverlay({ highlightNode: selected() || undefined });
              }
            }}
            expanded={Boolean(expandedMap[row().id])}
            onExpand={() => setExpandedMap(row().id, !expandedMap[row().id])}>
            <If when={row().meta}><View class="w-[68px] bg-secondary border border-border/70 px-1.5 py-0.5 rounded-md"><Label subtle mono size={9}>{row().meta}</Label></View></If>
            <If when={row().count}><Label mono subtle size={10}>{row().count}</Label></If>
          </TableRow>}
        />
      </View>
    </If>
  </PageLayout>;
}

const boxLayers = ["margin", "border", "padding", "content"] as const;
const boxLayerClasses = [
  "bg-amber-500/8 border-amber-500/40",
  "bg-violet-500/8 border-violet-500/40",
  "bg-emerald-500/8 border-emerald-500/40",
  "bg-primary/10 border-primary/45",
] as const;

function BoxModel(props: { model: Record<string, number[]>; copy: (layer: string) => void }) {
  function layer(index: number): JSX.Element {
    const name = boxLayers[index];
    const data = () => props.model[name] ?? [];
    const side = (sideIndex: number) => data()[sideIndex]?.toFixed(1) ?? "—";
    const title = name.charAt(0).toUpperCase() + name.slice(1);
    return <View class={`flex-col min-w-0 p-1.5 border rounded-lg ${boxLayerClasses[index]}`}>
      <View role="button" focusable accessibilityLabel={`Copy ${name} geometry`} onClick={() => props.copy(name)}
        class="items-center py-0.5 px-1 cursor-pointer hover:bg-accent/50 rounded focus-visible:ring-1 focus-visible:ring-ring">
        <Label mono size={10} weight={500}>{index === 3 ? `${title} ${side(0)} × ${side(1)}` : `${title} · ${side(0)}`}</Label>
      </View>
      <If when={index < 3}>
        <View class="flex-row items-center justify-center gap-1.5">
          <Label mono size={9} subtle>{side(3)}</Label>
          <View class="flex-1 min-w-0">{layer(index + 1)}</View>
          <Label mono size={9} subtle>{side(1)}</Label>
        </View>
        <View class="flex-row justify-center pt-0.5"><Label mono size={9} subtle>{side(2)}</Label></View>
      </If>
    </View>;
  }
  return layer(0);
}

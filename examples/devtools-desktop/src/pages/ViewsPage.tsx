import { computed, signal, effect, cleanup, untracked, View, type Node } from "impasto";
import { Column, Pressable, Row } from "../components/ui.tsx";
import * as core from "@app/devtools-core";
import { Bar, Divider, Empty, KeyValues, Label, Pane, Search, Section, Spacer, Tabs, Tool } from "../components/ui";
import { SourceLink } from "../components/SourceLink";
import { SliceTable, TableRow } from "../components/SliceTable";
import { PageLayout } from "../shell/PageLayout";

import { useWorkspace } from "../state/workspace";
import { useTokens } from "../theme/tokens";

const modes = [{ id: "tree", label: "Tree" }, { id: "leaderboard", label: "Repaint leaderboard" },
  { id: "layout", label: "Layout issues" }, { id: "layers", label: "Layer tree" }];
const paths = ["", "full_picture_rebuild", "picture_patch", "canvas_redraw", "fast_layer_patch"];

export function ViewsPage() {
  const ws = useWorkspace();
  const c = useTokens();
  const mode = signal("tree");
  const layerMode = signal("layers");
  const query = signal("");
  const [filter, setFilter] = ws.preference("views.repaintPath", "");
  const match = signal(0);
  const expanded = signal<string[]>([]);
  const selected = signal("");
  const layer = signal("");
  const locate = signal<number | undefined>(undefined);
  const layerFrame = signal<string | undefined>(undefined);
  const overlay = ws.overlay;
  const deepInspect = computed(() => ws.tick()?.profile === "deep_inspect");
  let hover: ReturnType<typeof setTimeout> | undefined;
  let treePanel: Node | null = null;

  function find(node: string) {
    if (!node) return;
    const ancestors = core.viewAncestors(node);
    const expandedIds = [...new Set([...expanded(), ...ancestors])];
    expanded.set(expandedIds);
    locate.set(core.locateView(node, expandedIds) ?? undefined);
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
      if (selected()) find(selected());
    }
    if (kind === "leaderboard") await core.refreshRepaintLeaderboard(100);
    if (kind === "layout") await core.refreshLayoutIssues(inspect);
    if (kind === "layers") await core.loadLayerTree(layerFrame() ?? null);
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
  const part = (name: string) => source().find(field => field.name === name)?.value;
  const detail = computed(() => {
    ws.repaint();
    return mode() === "layers"
      ? core.viewInspectionDetail(layerMode(), layer())
      : mode() !== "tree" ? core.viewInspectionDetail(mode(), selected())
      : selected() ? core.getViewNodeDetail(selected()) : [];
  });
  const dimension = (name: string) => Number(detail().find(field => field.name === name)?.value) || 0;
  const model = computed<Record<string, number[]>>(() => {
    ws.repaint();
    if (!selected()) return {};
    return JSON.parse(core.viewNodeJson(selected(), "box_model") ?? "null") ?? {};
  });
  const origins = computed<Record<string, Record<string, string>>>(() => {
    ws.repaint();
    if (!selected()) return {};
    return JSON.parse(core.viewNodeJson(selected(), "style_origins") ?? "null") ?? {};
  });
  const box = (name: string) => {
    const values = model()[name] as number[] | undefined;
    if (!values) return "—";
    return values.map(value => value.toFixed(1)).join(name === "content" ? " × " : " / ");
  };
  const tree = (offset: number, limit: number) => { ws.repaint(); return core.queryViewTree(expanded(), query(), filter(), offset, limit); };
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
      if (!selected()) return;
      if (key === "Left" && !expanded().includes(selected())) {
        const parent = core.viewAncestors(selected())[0];
        if (parent) { selectedNode(parent); find(parent); }
      } else expanded.update(ids => key === "Left" ? ids.filter(id => id !== selected()) : [...new Set([...ids, selected()])]);
      return;
    }
    if (key !== "Up" && key !== "Down") return;
    if (query()) { jumpMatch(key === "Up" ? -1 : 1); return; }
    const position = core.locateView(selected(), expanded());
    const next = position == null ? 0 : Math.max(0, position + (key === "Up" ? -1 : 1));
    const row = tree(next, 1).rows[0];
    if (row) { selectedNode(row.id); locate.set(next); }
  }
  ws.bindCopy("view", () => selected() ? core.viewNodeJson(selected(), null) ?? undefined : undefined);
  const repaintFrames = computed(() => { ws.repaint(); return selected() ? core.nodeFrames(selected()) : []; });
  return <PageLayout title="Views" inspectorTitle={mode() === "layers" ? "Layer inspector" : "View inspector"}
    actions={<>
      <Tool label="Pick" icon="pick" active={overlay().pickMode} disabled={!ws.live()} onClick={() => void ws.updateOverlay({ pickMode: !overlay().pickMode })} />
      <Tool label="Rainbow" active={overlay().repaintRainbow} disabled={!ws.live()} onClick={() => void ws.updateOverlay({ repaintRainbow: !overlay().repaintRainbow })} />
      <Tool label="Layout scan" active={overlay().layoutScan} disabled={!ws.live()} onClick={() => void ws.updateOverlay({ layoutScan: !overlay().layoutScan })} />
      <Tool label="Refresh inspection" icon="refresh" iconOnly disabled={!ws.live()} onClick={() => void ws.run(() => refresh(mode()))} />
    </>}
    inspector={<Pane>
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
                return <Column style={{ gap: 3 }}>
                  <Label weight={600}>{origin()}</Label>
                  <KeyValues fields={Object.entries(values()).map(([name, value]) => ({ name, value, depth: 0 }))} />
                </Column>;
              }}</Each>
            </Section><Divider />
          </If>
        </If>
        <If when={part("path")}>
          <Section title={part("component") || "Source"}>
            <SourceLink text={`${part("path")}:${part("line")}:${part("column")}`}
              path={part("path")} line={Number(part("line"))} column={Number(part("column"))} />
            <Tool label={`Editor · ${ws.editor()}`} onClick={() => ws.setEditor(ws.editor() === "vscode" ? "cursor" : ws.editor() === "cursor" ? "zed" : "vscode")} />
          </Section>
          <Divider />
        </If>
        <Section title="Details">
          <KeyValues fields={detail()} />
          <If when={mode() === "layout" || mode() === "leaderboard"}>
            <Tool label="Locate in tree" icon="chevron" onClick={() => ws.nav.go({ kind: "view", nodeId: selected(), highlight: true })} />
          </If>
        </Section>
        <If when={repaintFrames().length > 0}>
          <Divider /><Section title="Repainted in frames"><Row style={{ gap: 4, flexWrap: "wrap" }}>
            <Each of={repaintFrames()}>{id => <Tool label={`#${id()}`} onClick={() => ws.nav.go({ kind: "frame", frameId: id(), tab: "repaints" })} />}</Each>
          </Row></Section>
        </If>
      </If>
    </Pane>}>
    <Bar><Tabs items={modes} selected={mode()} select={next => { mode.set(next); locate.set(undefined); }} /></Bar>
    <Divider />
    <If when={mode() === "tree"} else={
      <If when={mode() === "layers" && ws.live() && ws.tick()?.profile !== "deep_inspect"} else={<>
        <If when={mode() === "layers"}>
          <Bar><Tabs items={[{ id: "layers", label: "Layers" }, { id: "pictures", label: "Pictures" }]} selected={layerMode()} select={layerMode.set} />
            <Spacer /><Label mono subtle>{layerFrame() ? `Frame #${layerFrame()}` : "Latest retained tree"}</Label></Bar>
        </If>
        <SliceTable reset={`${mode()}|${layerMode()}`} query={(offset, limit) => {
          ws.repaint(); return core.queryViewInspection(mode() === "layers" ? layerMode() : mode(), offset, limit);
        }} render={row => <TableRow row={row()} selected={(mode() === "layers" ? layer() : selected()) === row().id} onClick={() => {
          if (mode() === "layers") { layer.set(row().id); ws.showInspector(true); }
          else if (mode() === "layout") {
            ws.nav.go({ kind: "view", mode: "tree", nodeId: row().id, highlight: true });
          } else selectedNode(row().id);
        }}><If when={row().count}><Label mono size={11} tone={c().warn}>{mode() === "layout" ? `+${row().count.toFixed(1)} px` : row().count}</Label></If></TableRow>} />
      </>}>
        <Empty title="Layer tree capture is off" hint="Enable Deep Inspect to retain layer and picture metadata."
          action={<Tool label="Enable Deep Inspect" onClick={() => void ws.run(() => core.setProfile("deep_inspect"))} />} />
      </If>
    }>
      <Bar>
        <If when={query()}><Label mono subtle>{`${hits()} matches`}</Label>
          <Tool label="Previous match" onClick={() => jumpMatch(-1)} />
          <Tool label="Next match" onClick={() => jumpMatch(1)} />
        </If>
        <Search value={query()} change={query.set} placeholder="Search views or source" controller={ws.bindSearch} />
        <Tool label={filter() ? filter().replace(/_/g, " ") : "All repaint paths"} onClick={() => setFilter(paths[(paths.indexOf(filter()) + 1) % paths.length])} />
      </Bar>
      <Divider />
      <View focusable ref={node => { treePanel = node; }} onKey={treeKey} style={{ flex: 1, minHeight: 0 }}>
      <SliceTable reset={`${query()}|${filter()}`} locate={locate()}
        empty={ws.live() ? "No views match the current snapshot" : "No view tree in this session"}
        query={tree}
        render={row => <TableRow row={row()} selected={selected() === row().id}
          onClick={() => { selectedNode(row().id); if (treePanel !== null) treePanel.focus(); }}
          actions={() => [
            { label: "Copy node ID", run: () => void ws.copy(row().id) },
            ...[["source", "Component and source path"], ["box_model", "Layout JSON"], ["style_origins", "Styles JSON"]].map(([section, label]) => ({
              label: `Copy ${label}`, run: () => void ws.copy(core.viewNodeJson(row().id, section) ?? ""),
            })),
          ]}
          onHover={() => {
            if (!ws.live() || overlay().pickMode) return;
            if (hover !== undefined) clearTimeout(hover);
            hover = setTimeout(() => void ws.updateOverlay({ highlightNode: row().id }), 50);
          }}
          onLeave={() => { if (hover !== undefined) clearTimeout(hover); }}
          expanded={expanded().includes(row().id)}
          onExpand={() => expanded.update(current => current.includes(row().id) ? current.filter(id => id !== row().id) : [...current, row().id])}>
          <If when={row().meta}><View style={{ width: 65, backgroundColor: c().elevated, padding: 2, borderRadius: 3 }}><Label subtle mono size={9}>{row().meta}</Label></View></If>
          <If when={row().count}><Label mono subtle size={10}>{row().count}</Label></If>
        </TableRow>}
      />
      </View>
    </If>
  </PageLayout>;
}

const boxLayers = ["margin", "border", "padding", "content"] as const;

function BoxModel(props: { model: Record<string, number[]>; copy: (layer: string) => void }) {
  const c = useTokens();
  const hover = signal("");
  function layer(index: number): JSX.Element {
    const name = boxLayers[index];
    const data = () => props.model[name] ?? [];
    const side = (index: number) => data()[index]?.toFixed(1) ?? "—";
    const color = () => c().buckets[index + 1];
    const title = name.charAt(0).toUpperCase() + name.slice(1);
    return <Column style={{ minWidth: 0, padding: 3, borderWidth: 1, borderColor: color(), borderRadius: 2,
      backgroundColor: hover() === name ? c().selected : c().elevated }}>
      <Pressable accessibilityLabel={`Copy ${name} geometry`} onClick={() => props.copy(name)}
        onHover={() => hover.set(name)} onLeave={() => hover.set("")}
        style={{ alignItems: "center", padding: 2, cursor: "pointer" }}>
        <Label mono size={10}>{index === 3 ? `${title} ${side(0)} × ${side(1)}` : `${title} · ${side(0)}`}</Label>
      </Pressable>
      <If when={index < 3}>
        <Row style={{ alignItems: "center", justifyContent: "center", gap: 3 }}>
          <Label mono size={9}>{side(3)}</Label>
          <View style={{ flex: 1, minWidth: 0 }}>{layer(index + 1)}</View>
          <Label mono size={9}>{side(1)}</Label>
        </Row>
        <Row style={{ justifyContent: "center", padding: 2 }}><Label mono size={9}>{side(2)}</Label></Row>
      </If>
    </Column>;
  }
  return layer(0);
}

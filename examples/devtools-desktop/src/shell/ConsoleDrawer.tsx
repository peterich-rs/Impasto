import { computed, signal, effect, selector, createListStore, List, View } from "impasto";
import * as core from "@app/devtools-core";
import { SliceTable, TableRow } from "../components/SliceTable";
import { SourceLink } from "../components/SourceLink";
import { Bar, Divider, KeyValues, Label, Pane, Readable, Search, Spacer, Tabs, Tool } from "../components/ui";
import { useWorkspace } from "../state/workspace";

const modes = [{ id: "logs", label: "Logs" }, { id: "errors", label: "Errors" }];
const levels = ["ERROR", "WARN", "INFO", "DEBUG", "TRACE"];
const sources = ["", "script", "layout", "host", "net"];

function levelTone(value: string) {
  if (value === "ERROR") return "danger" as const;
  if (value === "WARN") return "warn" as const;
  if (value === "INFO") return "accent" as const;
  return "muted" as const;
}

export function ConsoleDrawer(props: { full?: boolean; height?: number }) {
  const ws = useWorkspace();
  const tab = signal("logs");
  const [level, setLevel] = ws.preference("console.levels", "");
  const [source, setSource] = ws.preference("console.source", "");
  const chosen = computed(() => level() ? level().split(",") : levels);
  const chosenSet = computed(() => new Set(chosen()));
  const canEval = () => ws.live() && ws.capabilities().includes("js_eval");
  const input = signal("");
  const replStore = createListStore<{ id: number; source: string; value: string; error: boolean }>([]);
  let replSeq = 0;
  const evaluating = signal(false);
  const historyOffset = signal(0);
  effect(() => { if (!canEval() && tab() === "eval") tab.set("logs"); });
  async function evaluate(source: string) {
    const expression = source.trim();
    if (!canEval() || !expression || evaluating()) return;
    const generation = ws.generation();
    evaluating.set(true);
    input.set("");
    historyOffset.set(0);
    let result: { id: number; source: string; value: string; error: boolean };
    try { result = { id: ++replSeq, source: expression, value: await core.evalConsole(expression), error: false }; }
    catch (error) { result = { id: ++replSeq, source: expression, value: String(error), error: true }; }
    finally { evaluating.set(false); }
    if (ws.generation() === generation) {
      replStore.batch(() => {
        if (replStore.length >= 100) replStore.remove(0, replStore.length - 99);
        replStore.push(result);
      });
    }
  }
  const search = signal("");
  const frame = signal("");
  const selected = signal<core.Row | undefined>(undefined);
  const selectedId = computed(() => selected()?.id);
  const isSelectedRow = selector(selectedId);
  const raw = signal(false);
  let generation = ws.generation();
  effect(() => {
    const nextGen = ws.generation();
    if (nextGen === generation) return;
    generation = nextGen;
    replStore.reset([]);
    input.set("");
    historyOffset.set(0);
    selected.set(undefined);
    raw.set(false);
    frame.set("");
  });
  ws.onClearScope("logs", () => {
    const prev = selected();
    selected.set(undefined);
    return () => {
      if (prev) selected.set(prev);
    };
  });
  effect(() => {
    const intent = ws.consoleIntent();
    if (!intent) return;
    frame.set(intent.frameId ?? "");
    if (intent.errorSeq) {
      tab.set("errors");
      ws.setCopyScope("console");
      selected.set({ id: intent.errorSeq, name: "Error", kind: "", detail: "", meta: intent.frameId ?? "",
        depth: 0, expandable: false, atMs: 0, count: 0 });
    }
  });
  const errors = () => tab() === "errors";
  const detail = computed(() => {
    const row = selected();
    if (!row) return [];
    return core.consoleDetail(row.id, errors(), raw()).filter(field => field.name !== "stack");
  });
  const stack = computed(() => {
    const row = selected();
    if (!row || !errors()) return "";
    ws.error();
    return core.consoleStack(row.id, raw()) ?? "";
  });
  ws.bindCopy("console", () => selected() ? core.consoleEntryJson(selected()!.id, errors()) ?? undefined : undefined);
  return <View class="flex-col bg-card overflow-hidden min-h-0" classList={{ "flex-1": !!props.full }}
    style={props.height != null && !props.full ? { height: props.height } : undefined}>
    <View class="flex-row items-center min-h-[38px] px-3 bg-sidebar/45 gap-2 shrink-0">
      <Tabs variant="underline" items={canEval() ? [...modes, { id: "eval", label: "Evaluate" }] : modes} selected={tab()} select={value => { tab.set(value); selected.set(undefined); raw.set(false); }} />
      <View class="flex-row flex-1 min-w-0 items-center gap-1 flex-wrap py-1">
        <If when={tab() !== "eval"}>
          <Search value={search()} change={search.set} placeholder="Search console" width={150} controller={ws.bindSearch} />
          <If when={!errors()}>
            <Tool size="sm" label="All" active={!level()} onClick={() => setLevel("")} />
            <Each of={levels}>{value => {
              const active = () => chosenSet().has(value());
              return <Tool size="sm" label={value()} tone={active() ? levelTone(value()) : undefined}
                active={active()} onClick={() => {
                  const current = chosen().filter(item => levels.includes(item));
                  const next = current.includes(value()) ? current.filter(item => item !== value()) : [...current, value()];
                  setLevel(next.length === levels.length ? "" : next.join(",") || "none");
                }} />;
            }}</Each>
          </If>
          <Tool size="sm" variant="outline" icon="filter" label={source() || "Sources"} onClick={() => setSource(sources[(sources.indexOf(source()) + 1) % sources.length])} />
          <If when={frame()}>
            <Tool size="sm" label={`Frame #${frame()}`} variant="outline" onClick={() => ws.nav.go({ kind: "frame", frameId: frame() })} />
            <Tool size="sm" label={`Clear #${frame()} filter`} icon="close" iconOnly onClick={() => frame.set("")} />
          </If>
          <Tool size="sm" label="Export .log" onClick={() => void ws.saveFile(core.stageConsoleExport("log", errors()), "console.log", "log")} />
          <Tool size="sm" label="Export JSON" onClick={() => void ws.saveFile(core.stageConsoleExport("json", errors()), "console.json", "json")} />
        </If>
      </View>
      <View class="flex-row items-center gap-1 shrink-0">
        <Tool size="sm" label="Clear" icon="trash" disabled={!ws.live()} onClick={() => {
          if (tab() === "eval") {
            const snapshot = replStore.snapshot();
            if (!snapshot.length) return;
            replStore.reset([]);
            ws.pushUndo("Cleared console REPL history", () => replStore.reset(snapshot));
            return;
          }
          ws.clearScope("logs", "Cleared console logs & errors");
        }} />
        <If when={!props.full}><Tool size="sm" label="Close console" icon="close" iconOnly onClick={() => ws.showDrawer(false)} /></If>
      </View>
    </View>
    <Divider />
    <If when={tab() !== "eval"} else={<>
      <List
        class="flex-1 min-h-0 min-w-0 px-3 py-2"
        store={replStore}
        followEnd
        physics="clamping"
        estimatedItemHeight={64}
        gap={8}
        empty={<View class="p-4"><Label subtle>Evaluate JavaScript expressions in the attached target runtime.</Label></View>}
        renderItem={entry => (
          <View class="rounded-lg border border-border/80 bg-background/70 p-2.5 flex-col gap-1">
            <Label mono subtle>{`› ${entry().source}`}</Label>
            <If when={entry().error}><Label tone="danger">Evaluation failed</Label></If>
            <Readable mono>{entry().value}</Readable>
          </View>
        )}
      />
      <Divider />
      <Bar><Search flex value={input()} change={input.set} placeholder="JavaScript expression"
        submit={text => void evaluate(text)} onKeyDown={key => {
          if (key !== "Up" && key !== "Down") return false;
          const total = replStore.length;
          const next = Math.max(0, Math.min(total, historyOffset() + (key === "Up" ? 1 : -1)));
          historyOffset.set(next);
          input.set(next ? replStore.at(total - next)?.source ?? "" : "");
          return true;
        }} />
        <Tool variant="primary" size="sm" label="Evaluate" disabled={!input().trim() || evaluating()} onClick={() => void evaluate(input())} />
      </Bar>
    </>}>
      <View class="flex-row flex-1 min-h-0 min-w-0">
        <SliceTable
          reset={`${tab()}|${level()}|${source()}|${search()}|${frame()}`}
          follow={!errors()}
          empty={search() || level() || source() || frame() ? "No matching console entries" : errors() ? "No errors recorded" : "No console logs yet"}
          emptyHint={search() || level() || source() || frame() ? "Active filters hide matching entries." : undefined}
          emptyAction={search() || level() || source() || frame() ? (
            <Tool
              label="Reset filters"
              variant="outline"
              onClick={() => {
                const prev = { search: search(), level: level(), source: source(), frame: frame() };
                search.set(""); setLevel(""); setSource(""); frame.set("");
                ws.pushUndo("Reset console filters", () => {
                  search.set(prev.search); setLevel(prev.level); setSource(prev.source); frame.set(prev.frame);
                });
              }}
            />
          ) : undefined}
          query={(offset, limit) => {
            if (errors()) { ws.error(); return core.queryErrorsSlice(search(), source(), frame(), offset, limit); }
            ws.log(); return core.queryLogsSlice(level(), source(), search(), frame(), offset, limit);
          }}
          itemType={row => (row?.meta ? "with-frame" : "plain")} render={row => <TableRow multiline row={row()} kindTone={!errors() ? levelTone(row().kind) : undefined} selected={isSelectedRow(row().id)} onClick={() => { selected.set(row()); ws.setCopyScope("console"); }}
          actions={() => [
            { label: "Copy message", run: () => void ws.copy(core.consoleDetail(row().id, errors(), false).find(field => field.name === "message")?.value ?? row().name) },
            { label: "Copy full entry JSON", run: () => void ws.copy(core.consoleEntryJson(row().id, errors()) ?? "") },
            ...(errors() ? [false, true].map(raw => ({ label: raw ? "Copy raw stack" : "Copy symbolicated stack", run: () => void ws.copy(core.consoleStack(row().id, raw) ?? "") })) : []),
          ]}>
          <If when={row().meta}><Tool size="sm" label={`#${row().meta}`} onClick={() => ws.nav.go({ kind: "frame", frameId: row().meta })} /></If>
          <Label mono subtle size={10}>{(row().atMs / 1000).toFixed(3)}</Label>
        </TableRow>} />
        <If when={selected()}>{row => <>
          <Divider vertical />
          <View class="flex-col w-[320px] min-h-0 bg-card">
            <Bar>
              <Label weight={600}>{errors() ? "Exception" : "Log entry"}</Label>
              <Spacer />
              <Tool label="Close details" icon="close" iconOnly onClick={() => selected.set(undefined)} />
            </Bar>
            <If when={errors() && stack()}>
              <Bar>
                <Tool label={raw() ? "Show symbolicated" : "Show raw"} onClick={() => raw.set(!raw())} />
                <Tool label="Copy stack" onClick={() => void ws.copy(stack())} />
              </Bar>
            </If>
            <Pane><View class="flex-col p-2.5 gap-2">
              <KeyValues fields={detail()} />
              <Each of={stack().split("\n").filter(Boolean)}>{line => <SourceLink text={line()} />}</Each>
              <If when={row().meta}>
                <Tool label={`Inspect frame #${row().meta}`} onClick={() => ws.nav.go({ kind: "frame", frameId: row().meta })} />
              </If>
            </View></Pane>
          </View>
        </>}</If>
      </View>
    </If>
  </View>;
}

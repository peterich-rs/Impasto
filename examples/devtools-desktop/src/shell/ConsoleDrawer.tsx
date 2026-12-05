import { computed, signal, effect, View } from "impasto";
import { Column, Row } from "../components/ui.tsx";
import * as core from "@app/devtools-core";
import { SliceTable, TableRow } from "../components/SliceTable";
import { SourceLink } from "../components/SourceLink";
import { Bar, Divider, KeyValues, Label, Pane, Readable, Search, Spacer, Tabs, Tool } from "../components/ui";
import { useWorkspace } from "../state/workspace";
import { useTokens } from "../theme/tokens";

const modes = [{ id: "logs", label: "Logs" }, { id: "errors", label: "Errors" }];
const levels = [ "ERROR", "WARN", "INFO", "DEBUG", "TRACE"];
const sources = ["", "script", "layout", "host", "net"];

export function ConsoleDrawer(props: { full?: boolean; height?: number }) {
  const ws = useWorkspace();
  const c = useTokens();
  const tab = signal("logs");
  const [level, setLevel] = ws.preference("console.levels", "");
  const [source, setSource] = ws.preference("console.source", "");
  const chosen = () => level() ? level().split(",") : levels;
  const canEval = () => ws.live() && ws.capabilities().includes("js_eval");
  const input = signal("");
  const replies = signal<{ source: string; value: string; error: boolean }[]>([]);
  const evaluating = signal(false);
  const historyOffset = signal(0);
  effect(() => { ws.generation(); replies.set([]); input.set(""); });
  effect(() => { if (!canEval() && tab() === "eval") tab.set("logs"); });
  async function evaluate(source: string) {
    const expression = source.trim();
    if (!canEval() || !expression || evaluating()) return;
    const generation = ws.generation();
    evaluating.set(true);
    input.set("");
    historyOffset.set(0);
    let result;
    try { result = { source: expression, value: await core.evalConsole(expression), error: false }; }
    catch (error) { result = { source: expression, value: String(error), error: true }; }
    finally { evaluating.set(false); }
    if (ws.generation() === generation) replies.update(old => [...old.slice(-99), result]);
  }
  const search = signal("");
  const frame = signal("");
  const selected = signal<core.Row | undefined>(undefined);
  const raw = signal(false);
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
  return <Column style={{ height: props.height, flex: props.full ? 1 : undefined, minHeight: 0,
    backgroundColor: c().panel, overflow: "hidden" }}>
    <Row style={{ alignItems: "center", minHeight: 36, paddingLeft: 10, paddingRight: 10, gap: 6, flexShrink: 0 }}>
      <Row style={{ flex: 1, minWidth: 0, alignItems: "center", gap: 4, flexWrap: "wrap" }}>
        <Tabs items={canEval() ? [...modes, { id: "eval", label: "Evaluate" }] : modes} selected={tab()} select={value => { tab.set(value); selected.set(undefined); raw.set(false); }} />
        <If when={tab() !== "eval"}>
          <Search value={search()} change={search.set} placeholder="Search console" width={145} controller={ws.bindSearch} />
          <If when={!errors()}>
            <Tool label="All" active={!level()} onClick={() => setLevel("")} />
            <Each of={levels}>{value => <Tool label={value()} active={chosen().includes(value())} onClick={() => {
              const current = chosen().filter(item => levels.includes(item));
              const next = current.includes(value()) ? current.filter(item => item !== value()) : [...current, value()];
              setLevel(next.length === levels.length ? "" : next.join(",") || "none");
            }} />}</Each>
          </If>
          <Tool label={source() || "Sources"} onClick={() => setSource(sources[(sources.indexOf(source()) + 1) % sources.length])} />
          <If when={frame()}><Tool label={`Frame #${frame()} ×`} active onClick={() => frame.set("")} /></If>
          <Tool label="Export .log" onClick={() => void ws.saveFile(core.stageConsoleExport("log", errors()), "console.log", "log")} />
          <Tool label="Export JSON" onClick={() => void ws.saveFile(core.stageConsoleExport("json", errors()), "console.json", "json")} />
        </If>
      </Row>
      <Row style={{ alignItems: "center", alignSelf: "flex-start", marginTop: 4, gap: 4, flexShrink: 0 }}>
        <Tool label="Clear" disabled={!ws.live()} onClick={() => { if (tab() === "eval") replies.set([]); else void ws.run(() => core.clearSession("logs")); selected.set(undefined); }} />
        <If when={!props.full}><Tool label="Close console" icon="close" iconOnly onClick={() => ws.showDrawer(false)} /></If>
      </Row>
    </Row>
    <Divider />
    <If when={tab() !== "eval"} else={<>
      <Pane><View style={{ padding: 10, gap: 6 }}>
        <Each of={replies()}>{entry => <Column style={{ gap: 4 }}>
          <Label mono subtle>{`› ${entry().source}`}</Label>
          <If when={entry().error}><Label tone={c().danger}>Evaluation failed</Label></If>
          <Readable mono>{entry().value}</Readable>
        </Column>}</Each>
      </View></Pane>
      <Bar><Search value={input()} change={input.set} placeholder="JavaScript expression" width={360}
        submit={text => void evaluate(text)} onKeyDown={key => {
          if (key !== "Up" && key !== "Down") return false;
          const next = Math.max(0, Math.min(replies().length, historyOffset() + (key === "Up" ? 1 : -1)));
          historyOffset.set(next); input.set(next ? replies().at(-next)?.source ?? "" : ""); return true;
        }} />
        <Tool label="Evaluate" disabled={!input().trim() || evaluating()} onClick={() => void evaluate(input())} />
      </Bar>
    </>}>
    <Row style={{ flex: 1, minHeight: 0, minWidth: 0 }}>
      <SliceTable reset={`${tab()}|${level()}|${source()}|${search()}|${frame()}`} follow={!errors()} query={(offset, limit) => {
        if (errors()) { ws.error(); return core.queryErrorsSlice(search(), source(), frame(), offset, limit); }
        ws.log(); return core.queryLogsSlice(level(), source(), search(), frame(), offset, limit);
      }} render={row => <TableRow row={row()} selected={selected()?.id === row().id} onClick={() => { selected.set(row()); ws.setCopyScope("console"); }}
        actions={() => [
          { label: "Copy message", run: () => void ws.copy(core.consoleDetail(row().id, errors(), false).find(field => field.name === "message")?.value ?? row().name) },
          { label: "Copy full entry JSON", run: () => void ws.copy(core.consoleEntryJson(row().id, errors()) ?? "") },
          ...(errors() ? [false, true].map(raw => ({ label: raw ? "Copy raw stack" : "Copy symbolicated stack", run: () => void ws.copy(core.consoleStack(row().id, raw) ?? "") })) : []),
        ]}>
        <If when={row().meta}><Tool label={`#${row().meta}`} onClick={() => ws.nav.go({ kind: "frame", frameId: row().meta })} /></If>
        <Label mono subtle size={10}>{(row().atMs / 1000).toFixed(3)}</Label>
      </TableRow>} />
      <If when={selected()}>{row => <>
        <Divider vertical />
        <Column style={{ width: 320, minHeight: 0 }}>
          <Bar><Label weight={600}>{errors() ? "Exception" : "Log entry"}</Label><Spacer />
            <Tool label="Close details" icon="close" iconOnly onClick={() => selected.set(undefined)} />
          </Bar>
          <If when={errors() && stack()}>
            <Bar>
              <Tool label={raw() ? "Show symbolicated" : "Show raw"} onClick={() => raw.set(!raw())} />
              <Tool label="Copy stack" onClick={() => void ws.copy(stack())} />
            </Bar>
          </If>
          <Pane><View style={{ padding: 10 }}>
            <KeyValues fields={detail()} />
            <Each of={stack().split("\n").filter(Boolean)}>{line => <SourceLink text={line()} />}</Each>
            <If when={row().meta}>
              <Tool label={`Inspect frame #${row().meta}`} onClick={() => ws.nav.go({ kind: "frame", frameId: row().meta })} />
            </If>
          </View></Pane>
        </Column>
      </>}</If>
    </Row>
    </If>
  </Column>;
}

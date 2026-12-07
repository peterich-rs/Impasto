import { computed, signal, Scroll, View } from "impasto";
import * as core from "@app/devtools-core";
import { useWorkspace } from "../state/workspace";
import { Bar, Divider, Empty, Label, Search, Spacer, Tool } from "../components/ui";
import { pages } from "../state/navigation";

function matches(label: string, query: string) {
  const text = label.toLowerCase();
  let start = 0;
  for (const char of query.trim().toLowerCase()) {
    const next = text.indexOf(char, start);
    if (next < 0) return false;
    start = next + 1;
  }
  return true;
}

export function CommandPalette() {
  const ws = useWorkspace();
  const query = signal("");
  const selected = signal(0);
  const commands = computed(() => [
    ...pages.map((page, index) => ({ label: `Go to ${page.label}`, hint: `Cmd ${index + 1}`, act: () => ws.nav.go({ kind: page.id }) })),
    ...ws.sessions().map(target => ({ label: `Attach to ${target.name}`, hint: `${target.platform} · ${target.pid == null ? target.id : `PID ${target.pid}`}`, act: () => void ws.attach(target.id) })),
    { label: "Open artifact", hint: "Cmd O", act: () => void ws.openArtifact() },
    { label: "Export session", hint: "Cmd E", act: () => void ws.saveSession() },
    { label: ws.drawer() ? "Hide console" : "Show console", hint: "Cmd J", act: () => ws.showDrawer(!ws.drawer()) },
    { label: ws.inspector() ? "Hide inspector" : "Show inspector", hint: "Cmd I", act: () => ws.showInspector(!ws.inspector()) },
    ...(["system", "dark", "light"] as const).map(theme => ({
      label: `Appearance: ${theme}`, hint: "", act: () => ws.setTheme(theme),
    })),
    ...(ws.live() ? [
      { label: "Disconnect target", hint: "", act: () => void ws.run(core.disconnect) },
      { label: ws.capture() ? "Stop trace recording" : "Record trace", hint: "", act: () => void ws.run(ws.record) },
      { label: "Collect JavaScript garbage", hint: "", act: () => void ws.run(async () => {
        await core.runJsGc(); ws.nav.go({ kind: "js", subTab: "memory" });
      }) },
      { label: "Pick a view on target", hint: "", act: () => void ws.updateOverlay({ pickMode: !ws.overlay().pickMode }) },
      { label: "Toggle repaint rainbow", hint: "", act: () => void ws.updateOverlay({ repaintRainbow: !ws.overlay().repaintRainbow }) },
      ...[
        ["off", "Off"], ["counters", "Counters"], ["gpu_timeline", "GPU timeline"], ["deep_inspect", "Deep Inspect"],
      ].map(([id, label]) => ({ label: `Telemetry: ${label}`, hint: "", act: () => void ws.run(() => core.setProfile(id)) })),
    ] : []),
  ].filter(command => matches(command.label, query())).slice(0, 40));
  function execute(index = selected()) {
    const target = commands()[index];
    if (!target) return;
    ws.setCommand(false);
    target.act();
  }
  function move(key: string): boolean {
    if (key !== "Up" && key !== "Down") return false;
    const delta = key === "Up" ? -1 : 1;
    selected.update(previous => Math.max(0, Math.min(commands().length - 1, previous + delta)));
    return true;
  }
  return <View class="w-[480px] max-h-[400px] self-center bg-popover border border-input rounded-lg overflow-hidden flex-col">
    <Bar>
      <Search flex value={query()} change={text => { query.set(text); selected.set(0); }}
        placeholder="Type a command or target" controller={field => queueMicrotask(() => field.focus())}
        submit={() => execute()} onKeyDown={move} />
      <Tool label="Close commands" icon="close" iconOnly onClick={() => ws.setCommand(false)} />
    </Bar>
    <Divider />
    <If when={commands().length > 0} else={<Empty title="No matching commands" />}>
      <Scroll style={{ height: Math.min(312, commands().length * 30), minHeight: 0 }}>
        <Each of={commands()}>{(item, index) =>
          <View role="button" focusable accessibilityLabel={item().label}
            state={{ selected: selected() === index() }}
            onClick={() => execute(index())}
            onHover={() => selected.set(index())}
            class="h-[30px] px-3 cursor-pointer flex-row items-center gap-2 bg-popover hover:bg-accent/60 selected:bg-primary/15">
            <Label>{item().label}</Label><Spacer /><Label mono subtle>{item().hint}</Label>
          </View>
        }</Each>
      </Scroll>
    </If>
  </View>;
}

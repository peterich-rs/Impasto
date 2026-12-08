import { cleanup, computed, signal, effect, Scroll, View, type Node, bindKeymap, focused, windowMetrics } from "impasto";
import * as core from "@app/devtools-core";
import { Badge, Bar, Dialog, Divider, Empty, Label, Menu, Popover, Spacer, Tool, ms } from "../components/ui";
import { Icon } from "../components/Icons";
import { SplitHandle } from "../components/SplitPane";
import { pages } from "../state/navigation";
import { useWorkspace } from "../state/workspace";
import type { Tone } from "../theme/tokens";
import { CommandPalette } from "./CommandPalette";
import { ConsoleDrawer } from "./ConsoleDrawer";
import { OverviewPage } from "../pages/OverviewPage";
import { FramesPage } from "../pages/FramesPage";
import { ViewsPage } from "../pages/ViewsPage";
import { JsRuntimePage } from "../pages/JsRuntimePage";
import { NetworkPage } from "../pages/NetworkPage";
import { ResourcesPage } from "../pages/ResourcesPage";

const profiles = [{ id: "off", label: "Off" }, { id: "counters", label: "Counters" },
  { id: "gpu_timeline", label: "GPU timeline" }, { id: "deep_inspect", label: "Deep Inspect" }];

export function Workbench() {
  const ws = useWorkspace();
  const targets = signal(false);
  const shortcuts = signal(false);
  const targetAnchor = signal<Node | null>(null);
  const state = ws.state;
  const hasSession = computed(() => !!ws.session());
  const name = computed(() => ws.session()?.appName || "");
  const frameStatus = computed(() => {
    const sample = ws.hudStats();
    const p95 = sample?.count ? ms(sample.p95Ms) : "—";
    const hitch = `${ws.hitchLabel()} hitch`;
    const cadence = ws.cadenceLabel();
    return sample?.idle ? `${cadence} · ${hitch} · P95 ${p95}` : `${hitch} · ${cadence} · P95 ${p95}`;
  });
  const activeProfile = computed(() => profiles.find(item => item.id === ws.profile()) ?? profiles[1]);
  const connection = () => state() === "connected" ? ws.paused() ? "Paused" : "Live"
    : state() === "connecting" ? "Connecting" : state() === "reconnecting" ? "Reconnecting"
    : state() === "offline_snapshot" ? "Offline playback" : "No session";
  const connectionTone = (): Tone => state() === "connected" ? ws.paused() ? "warn" : "ok"
    : state() === "reconnecting" || state() === "offline_snapshot" ? "warn" : "muted";
  const toggleCommands = () => { ws.dismissMenu(); targets.set(false); ws.setCommand(!ws.command()); };
  const actions = new Map<string, () => void>();
  const shortcut = (key: string, action: () => void) => actions.set(key, action);
  shortcut("mod+c", ws.copySelected);
  shortcut("mod+/", () => shortcuts.set(!shortcuts()));
  shortcut("mod+k", toggleCommands);
  shortcut("mod+f", () => ws.focusSearch());
  shortcut("mod+o", () => void ws.openArtifact());
  shortcut("mod+e", () => { if (hasSession()) void ws.saveSession(); });
  shortcut("mod+j", () => ws.showDrawer(!ws.drawer()));
  shortcut("mod+i", () => ws.showInspector(!ws.inspector()));
  shortcut("mod+[", () => ws.nav.step(-1));
  shortcut("mod+]", () => ws.nav.step(1));
  for (const [index, page] of pages.entries()) shortcut(`mod+${index + 1}`, () => ws.nav.go({ kind: page.id }));
  shortcut("escape", () => {
    if (ws.menu()) ws.dismissMenu();
    else if (shortcuts()) shortcuts.set(false);
    else if (ws.command()) ws.setCommand(false);
    else if (targets()) targets.set(false);
    else if (ws.overlay().pickMode && ws.live()) void ws.updateOverlay({ pickMode: false });
    else ws.setNotice("");
  });
  effect(() => { if (ws.busy()) targets.set(false); });

  return <View class="relative flex-col min-h-0 bg-background text-foreground"
    style={{ width: windowMetrics().width, height: windowMetrics().height }}
    focusable ref={node => {
      if (!node) return;
      cleanup(bindKeymap(node, [...actions.keys()].map(key => ({ key, action: key })), key => actions.get(key)?.()));
      if (!focused()) node.focus();
    }}
    onKey={key => {
      if (ws.command()) return;
      if ((key === " " || key === "Space") && ws.live()) void ws.togglePause();
      if (ws.page() === "frame" && key === "Left") ws.stepFrame(-1);
      if (ws.page() === "frame" && key === "Right") ws.stepFrame(1);
    }}>
    <View class="flex-row h-[46px] pl-3 pr-2.5 shrink-0 bg-card items-center gap-2">
      <View class="flex-row items-center gap-2 shrink-0">
        <Icon name="overview" tone="accent" size={19} />
        <Label size={14} weight={600}>Impasto DevTools</Label>
      </View>
      <View class="h-5 w-px bg-border" />
      <Tool ref={targetAnchor.set} label={name() || "Select target"} icon="target" active={targets()} disabled={ws.busy()}
        onClick={() => { ws.setCommand(false); targets.set(!targets()); }} />
      <If when={ws.live()}>
        <Tool label={ws.paused() ? "Resume" : "Pause"} icon={ws.paused() ? "play" : "pause"} onClick={() => void ws.togglePause()} />
        <Tool label={ws.capture() ? "Stop" : "Record"} icon={ws.capture() ? "stop" : "record"}
          tone={ws.capture() ? "danger" : undefined} active={!!ws.capture()} onClick={() => void ws.run(ws.record)} />
        <Tool label={activeProfile().label} onClick={() => {
          const next = profiles[(profiles.indexOf(activeProfile()) + 1) % profiles.length];
          void ws.run(() => core.setProfile(next.id));
        }} />
      </If>
      <Spacer />
      <Tool label="Open artifact" icon="open" iconOnly onClick={() => void ws.openArtifact()} />
      <Tool label="Export session" icon="export" iconOnly disabled={!hasSession()} onClick={() => void ws.saveSession()} />
      <Tool label="Inspector" icon="panel" iconOnly active={ws.inspector()} onClick={() => ws.showInspector(!ws.inspector())} />
      <Tool label={ws.theme() === "system" ? "System" : ws.theme() === "dark" ? "Dark" : "Light"}
        onClick={() => ws.setTheme(ws.theme() === "system" ? "dark" : ws.theme() === "dark" ? "light" : "system")} />
      <Tool label="Shortcuts" onClick={() => shortcuts.set(true)} />
      <Tool label="Cmd K" icon="search" active={ws.command()} onClick={toggleCommands} />
    </View>
    <Divider />
    <If when={ws.inspectingSelf()}>
      <Bar><Icon name="warning" tone="warn" /><Label tone="warn">Inspecting this DevTools window · telemetry updates can trigger new frames</Label></Bar>
      <Divider />
    </If>
    <If when={state() === "reconnecting" || state() === "offline_snapshot" || ws.reconnectedNewPid()}>
      <View class="bg-secondary shrink-0">
        <Bar>
          <Icon name="warning" tone="warn" />
          <Label tone="warn">{state() === "reconnecting" ? `Reconnecting · attempt ${ws.reconnectAttempt()} · viewing last snapshot`
            : state() === "offline_snapshot" ? "Read-only snapshot" : "Attached to a new target process"}</Label>
          <Spacer />
          <If when={!ws.live() && ws.current()}>
            <Tool label="Reconnect now" onClick={() => void ws.run(core.reconnectNow)} />
          </If>
        </Bar>
        <Divider />
      </View>
    </If>

    <View class="flex-row flex-1 min-h-0 min-w-0">
      <View class="w-[76px] shrink-0 overflow-hidden bg-sidebar pt-1.5 flex-col items-center gap-1">
        <Each of={pages}>{page => {
          const active = () => ws.page() === page().id;
          return <View role="button" focusable accessibilityLabel={page().label} onClick={() => ws.nav.go({ kind: page().id })}
            state={{ selected: active() }}
            class="w-full h-12 items-center justify-center gap-1 relative bg-transparent cursor-pointer hover:bg-accent selected:bg-primary/15 focus-visible:ring-1 focus-visible:ring-ring">
            <View class="absolute left-0 top-1.5 bottom-1.5 w-0.5" classList={{ "bg-primary": active(), "bg-transparent": !active() }} />
            <Icon name={page().id} size={18} tone={active() ? "accent" : "muted"} />
            <Label size={9} tone={active() ? "accent" : "muted"}>{page().label}</Label>
          </View>;
        }}</Each>
        <Spacer />
        <Tool label="Console" icon="terminal" active={ws.drawer()} iconOnly onClick={() => ws.showDrawer(!ws.drawer())} />
        <If when={ws.errorCount() > 0}>
          <Tool label={`${ws.errorCount()} errors`} tone="danger" onClick={() => ws.nav.go({ kind: "console", errorSeq: ws.latestErrorSeq() })} />
        </If>
        <View class="h-1" />
      </View>
      <Divider vertical />
      <View class="flex-col flex-1 min-w-0 min-h-0">
        <If when={ws.page() === "overview"}><OverviewPage /></If>
        <If when={ws.page() === "frame"}><FramesPage /></If>
        <If when={ws.page() === "view"}><ViewsPage /></If>
        <If when={ws.page() === "js"}><JsRuntimePage /></If>
        <If when={ws.page() === "network"}><NetworkPage /></If>
        <If when={ws.page() === "resources"}><ResourcesPage /></If>
        <If when={ws.drawer()}>
          <SplitHandle resize={delta => ws.setConsoleHeight(height => Math.max(110, Math.min(360, height + delta)))} />
          <ConsoleDrawer height={ws.consoleHeight()} />
        </If>
      </View>
    </View>
    <Divider />
    <View class="h-7 shrink-0 px-2.5 bg-card flex-row items-center gap-2.5">
      <Tool label="Back" icon="left" iconOnly disabled={ws.nav.position().index === 0} onClick={() => ws.nav.step(-1)} />
      <Tool label="Forward" icon="chevron" iconOnly disabled={ws.nav.position().index + 1 === ws.nav.position().total} onClick={() => ws.nav.step(1)} />
      <View class="w-1.5 h-1.5 rounded-full shrink-0"
        classList={{ "bg-emerald-500": connectionTone() === "ok", "bg-amber-500": connectionTone() === "warn", "bg-muted-foreground": connectionTone() === "muted" }} />
      <Label size={11} tone={connectionTone()}>{connection()}</Label>
      <If when={ws.hudRttMs() != null}><Label mono subtle size={11}>{ms(ws.hudRttMs())} RTT</Label></If>
      <View class="flex-1 min-w-0"><Label subtle size={11}>{ws.notice() || ws.tickMessage()}</Label></View>
      <If when={hasSession()}>
        <View repaintBoundary class="flex-row items-center gap-2.5 shrink-0">
          <Label mono subtle size={11}>{frameStatus()}</Label>
          <Label mono subtle size={11}>{ws.hudFrameCount()} frames · {ws.hudLogCount()} logs</Label>
        </View>
      </If>
    </View>

    <If when={ws.menu()}>{menu =>
      <Menu open anchor={menu().point} onClose={ws.dismissMenu}>
        <Each of={menu().actions}>{action => <Tool label={action().label} onClick={() => { ws.dismissMenu(); action().run(); }} />}</Each>
      </Menu>}</If>
    <Dialog open={shortcuts()} onClose={() => shortcuts.set(false)} width={420}>
      <View class="flex-col gap-1.5">
        <View class="flex-row items-center pb-1">
          <Label weight={600}>Keyboard shortcuts</Label>
          <Spacer />
          <Tool label="Close" onClick={() => shortcuts.set(false)} />
        </View>
        <Each of={[
          ["⌘K", "Command palette"], ["⌘F", "Focus search"], ["⌘O", "Open artifact"], ["⌘E", "Export session"],
          ["⌘J", "Toggle console"], ["⌘I", "Toggle inspector"], ["⌘1–6", "Switch panels"], ["⌘[ / ⌘]", "Navigate history"],
          ["⌘C", "Copy selection or inspected item"], ["← / →", "Step frames"], ["J / K", "Jump between problem frames"],
          ["W / S", "Zoom focused timeline"], ["A / D", "Pan focused timeline"], ["0", "Fit focused timeline"],
        ]}>{(item) => <View class="flex-row justify-between px-1 py-1"><Label mono>{item()[0]}</Label><Label>{item()[1]}</Label></View>}</Each>
      </View>
    </Dialog>
    <Popover open={targets()} anchor={targetAnchor() ?? null} onClose={() => targets.set(false)} width={400}>
      <View class="flex-col max-h-[340px] overflow-hidden">
        <Bar>
          <Label weight={600}>Available targets</Label>
          <Spacer />
          <If when={hasSession()}><Tool label="Disconnect" onClick={() => { targets.set(false); void ws.run(core.disconnect); }} /></If>
        </Bar>
        <Divider />
        <If when={ws.sessions().length > 0} else={<Empty title="No running targets" hint="Start a local app with DevTools enabled, or attach an Android or iOS device using the CLI." />}>
          <Scroll style={{ height: Math.min(ws.sessions().length * 36, 288), minHeight: 0 }}>
            <Each of={ws.sessions()} key={target => target.id}>{target =>
              <View role="button" focusable accessibilityLabel={target().name}
                state={{ selected: target().id === ws.current() }}
                onClick={() => { targets.set(false); void ws.attach(target().id); }}
                class="h-9 flex-row items-center gap-2 px-3 bg-popover hover:bg-accent/60 selected:bg-primary/15 cursor-pointer">
                <Icon name="target" />
                <Label>{target().name}</Label>
                <Spacer />
                <If when={target().id === ws.current()}><Badge label="Connected" tone="ok" /></If>
                <If when={target().isSelf}><Label subtle size={10}>This DevTools</Label></If>
                <Label mono subtle size={10}>{target().platform} · {target().pid == null ? target().id : `PID ${target().pid}`}</Label>
                <If when={target().hasSourceMap}><Label subtle size={10}>Symbols</Label></If>
              </View>}</Each>
          </Scroll>
        </If>
      </View>
    </Popover>
    <Dialog open={ws.command()} onClose={() => ws.setCommand(false)} borderless width={480}>
      <CommandPalette />
    </Dialog>
  </View>;
}

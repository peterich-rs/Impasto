import { cleanup, computed, signal, effect, Scroll, View, type Node, bindKeymap, focused, windowMetrics } from "impasto";
import * as core from "@app/devtools-core";
import { ActionToast, Badge, Bar, Dialog, Divider, Empty, Kbd, Label, Menu, Popover, Spacer, StatusPill, Tool, ms } from "../components/ui";
import { Icon } from "../components/Icons";
import { SplitHandle } from "../components/SplitPane";
import { navLabel, pages } from "../state/navigation";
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

const profiles = [
  { id: "off", label: "Off", detail: "Minimal overhead · frame cadence & errors only" },
  { id: "counters", label: "Counters", detail: "Stage timings, network, logs & heap counters" },
  { id: "gpu_timeline", label: "GPU timeline", detail: "Adds GPU queue timing & span attribution" },
  { id: "deep_inspect", label: "Deep Inspect", detail: "Retains layer trees, picture commands & repaints" },
] as const;

function formatElapsed(seconds: number): string {
  const mins = Math.floor(seconds / 60);
  const secs = seconds % 60;
  return `${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}

export function Workbench() {
  const ws = useWorkspace();
  const targets = signal(false);
  const profileMenu = signal(false);
  const shortcuts = signal(false);
  const targetAnchor = signal<Node | null>(null);
  const profileAnchor = signal<Node | null>(null);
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
  const connection = () => ws.attachingTarget() ? "Connecting"
    : state() === "connected" ? ws.paused() ? "Paused" : "Live"
    : state() === "connecting" ? "Connecting" : state() === "reconnecting" ? "Reconnecting"
    : state() === "offline_snapshot" ? "Offline playback" : "Idle";
  const connectionTone = (): Tone => ws.attachingTarget() || state() === "connecting" ? "accent"
    : state() === "connected" ? ws.paused() ? "warn" : "ok"
    : state() === "reconnecting" || state() === "offline_snapshot" ? "warn" : "muted";
  const toggleCommands = () => { ws.dismissMenu(); targets.set(false); profileMenu.set(false); ws.setCommand(!ws.command()); };
  const actions = new Map<string, () => void>();
  const shortcut = (key: string, action: () => void) => actions.set(key, action);
  shortcut("mod+c", ws.copySelected);
  shortcut("mod+z", () => void ws.undoLast());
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
    else if (profileMenu()) profileMenu.set(false);
    else if (targets()) targets.set(false);
    else if (ws.overlay().pickMode && ws.live()) void ws.updateOverlay({ pickMode: false });
    else ws.dismissToast();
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
      if (ws.command() || shortcuts() || targets() || profileMenu()) return;
      if ((key === " " || key === "Space") && ws.live()) void ws.togglePause();
      if (ws.page() === "frame" && key === "Left") ws.stepFrame(-1);
      if (ws.page() === "frame" && key === "Right") ws.stepFrame(1);
    }}>
    <View class="flex-row h-[48px] pl-3 pr-2.5 shrink-0 bg-sidebar items-center gap-2">
      <View class="flex-row items-center gap-2 shrink-0">
        <Icon name="overview" tone="accent" size={18} />
        <Label size={14} weight={600}>Impasto DevTools</Label>
        <StatusPill label={connection()} tone={connectionTone()} dot />
      </View>
      <View class="h-5 w-px bg-border" />
      <Tool
        ref={targetAnchor.set}
        variant="outline"
        label={ws.attachingTarget()
          ? `Connecting to ${ws.attachingTarget()}…`
          : name() || (ws.sessions().length > 0 ? `Select target (${ws.sessions().length})` : "Select target")}
        icon="target"
        active={targets()}
        disabled={ws.busy()}
        onClick={() => { ws.setCommand(false); profileMenu.set(false); targets.set(!targets()); }}
      />
      <If when={ws.live()}>
        <Tool
          variant="outline"
          label={ws.paused() ? "Resume" : "Pause"}
          icon={ws.paused() ? "play" : "pause"}
          shortcut="Space"
          onClick={() => void ws.togglePause()}
        />
        <Tool
          variant={ws.capture() ? "outline" : "primary"}
          label={ws.capturePending() === "starting"
            ? "Starting…"
            : ws.capturePending() === "stopping"
              ? "Stopping…"
              : ws.capture()
                ? `Stop · ${formatElapsed(ws.recordingSeconds())}`
                : "Record"}
          icon={ws.capture() ? "stop" : "record"}
          tone={ws.capture() ? "danger" : undefined}
          active={!!ws.capture()}
          disabled={!!ws.capturePending()}
          onClick={() => void ws.record()}
        />
        <Tool
          ref={profileAnchor.set}
          variant="outline"
          label={activeProfile().label}
          icon="bolt"
          active={profileMenu()}
          onClick={() => { ws.setCommand(false); targets.set(false); profileMenu.set(!profileMenu()); }}
        />
      </If>
      <Spacer />
      <Tool label="Open artifact" icon="open" iconOnly onClick={() => void ws.openArtifact()} />
      <Tool label="Export session" icon="export" iconOnly disabled={!hasSession()} onClick={() => void ws.saveSession()} />
      <Tool label="Inspector" icon="panel" iconOnly active={ws.inspector()} onClick={() => ws.showInspector(!ws.inspector())} />
      <Tool
        variant="outline"
        label={ws.theme() === "system" ? "System" : ws.theme() === "dark" ? "Dark" : "Light"}
        onClick={() => ws.setTheme(ws.theme() === "system" ? "dark" : ws.theme() === "dark" ? "light" : "system")}
      />
      <Tool label="Shortcuts" icon="keyboard" iconOnly onClick={() => shortcuts.set(true)} />
      <Tool variant="outline" label="Commands" icon="search" shortcut="⌘K" active={ws.command()} onClick={toggleCommands} />
    </View>
    <Divider />
    <If when={ws.inspectingSelf()}>
      <View class="bg-amber-500/10 shrink-0">
        <Bar>
          <Icon name="warning" tone="warn" />
          <Label tone="warn">Inspecting this DevTools window · telemetry updates can trigger new frames</Label>
          <Spacer />
          <Tool label="Switch target" variant="outline" onClick={() => targets.set(true)} />
        </Bar>
        <Divider />
      </View>
    </If>
    <If when={state() === "reconnecting" || state() === "offline_snapshot" || ws.reconnectedNewPid()}>
      <View class="bg-secondary shrink-0">
        <Bar>
          <Icon name="warning" tone="warn" />
          <Label tone="warn">{state() === "reconnecting" ? `Reconnecting · attempt ${ws.reconnectAttempt()} · viewing last snapshot`
            : state() === "offline_snapshot" ? "Read-only snapshot · export or compare recordings offline" : "Attached to a new target process"}</Label>
          <Spacer />
          <If when={!ws.live() && ws.current()}>
            <Tool label="Reconnect now" variant="primary" onClick={() => void ws.run(core.reconnectNow)} />
          </If>
          <If when={hasSession()}>
            <Tool label="Disconnect" variant="outline" onClick={() => void ws.disconnectTarget()} />
          </If>
        </Bar>
        <Divider />
      </View>
    </If>

    <View class="flex-row flex-1 min-h-0 min-w-0">
      <View class="w-[76px] shrink-0 overflow-hidden bg-sidebar pt-2 pb-1.5 flex-col items-center gap-1">
        <Each of={pages}>{page => {
          const active = () => ws.page() === page().id;
          return <View role="button" focusable accessibilityLabel={page().label} onClick={() => ws.nav.go({ kind: page().id })}
            state={{ selected: active() }}
            class="w-[64px] h-12 rounded-lg items-center justify-center gap-1 relative bg-transparent cursor-pointer hover:bg-accent selected:bg-primary/15 focus-visible:ring-1 focus-visible:ring-ring transition-colors duration-150">
            <View class="absolute left-0 top-2 bottom-2 w-0.5 rounded-full" classList={{ "bg-primary": active(), "bg-transparent": !active() }} />
            <Icon name={page().id} size={17} tone={active() ? "accent" : "muted"} />
            <Label size={9} weight={active() ? 600 : 400} tone={active() ? "accent" : "muted"}>{page().label}</Label>
            <If when={page().id === "network" && ws.activeNetCount() > 0}>
              <View class="absolute top-1.5 right-2 w-1.5 h-1.5 rounded-full bg-primary" />
            </If>
          </View>;
        }}</Each>
        <Spacer />
        <Tool label="Console" icon="terminal" active={ws.drawer()} iconOnly onClick={() => ws.showDrawer(!ws.drawer())} />
        <If when={ws.errorCount() > 0}>
          <Tool label={`${ws.errorCount()}`} icon="warning" tone="danger" onClick={() => ws.nav.go({ kind: "console", errorSeq: ws.latestErrorSeq() })} />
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
    <View class="h-[30px] shrink-0 px-2.5 bg-sidebar flex-row items-center gap-2">
      <Tool label="Back" icon="left" iconOnly disabled={ws.nav.position().index === 0} onClick={() => ws.nav.step(-1)} />
      <Tool label="Forward" icon="chevron" iconOnly disabled={ws.nav.position().index + 1 === ws.nav.position().total} onClick={() => ws.nav.step(1)} />
      <Badge label={navLabel(ws.intent())} mono />
      <View class="w-1.5 h-1.5 rounded-full shrink-0"
        classList={{
          "bg-emerald-500": connectionTone() === "ok",
          "bg-amber-500": connectionTone() === "warn",
          "bg-primary": connectionTone() === "accent",
          "bg-muted-foreground": connectionTone() === "muted",
        }} />
      <Label size={11} tone={connectionTone()}>{connection()}</Label>
      <If when={ws.hudRttMs() != null}><Label mono subtle size={11}>{ms(ws.hudRttMs())} RTT</Label></If>
      <If when={ws.canUndo()}>
        <Tool label="Undo" icon="undo" variant="outline" shortcut="⌘Z" onClick={() => void ws.undoLast()} />
      </If>
      <View class="flex-1 min-w-0"><Label subtle size={11}>{ws.tickMessage()}</Label></View>
      <If when={hasSession()}>
        <View repaintBoundary class="flex-row items-center gap-2.5 shrink-0">
          <Label mono subtle size={11}>{frameStatus()}</Label>
          <Label mono subtle size={11}>{ws.hudFrameCount()} frames · {ws.hudLogCount()} logs</Label>
        </View>
      </If>
    </View>

    <ActionToast toast={ws.toast()} onDismiss={ws.dismissToast} />

    <If when={ws.menu()}>{menu =>
      <Menu open anchor={menu().point} onClose={ws.dismissMenu}>
        <Each of={menu().actions}>{action => <Tool label={action().label} onClick={() => { ws.dismissMenu(); action().run(); }} />}</Each>
      </Menu>}</If>
    <Dialog open={shortcuts()} onClose={() => shortcuts.set(false)} width={460}>
      <View class="flex-col gap-2">
        <View class="flex-row items-center pb-1">
          <Label size={14} weight={600}>Keyboard shortcuts</Label>
          <Spacer />
          <Tool label="Close" icon="close" iconOnly onClick={() => shortcuts.set(false)} />
        </View>
        <Divider />
        <Each of={[
          { group: "Navigation & Layout", items: [["⌘K", "Command palette"], ["⌘1–6", "Switch panels"], ["⌘[ / ⌘]", "History back / forward"], ["⌘J", "Toggle console"], ["⌘I", "Toggle inspector"], ["⌘F", "Focus search"]] },
          { group: "Timeline & Frames", items: [["Space", "Pause / resume stream"], ["← / →", "Step frames"], ["J / K", "Jump between jank frames"], ["W / S", "Zoom focused timeline"], ["A / D", "Pan focused timeline"], ["0", "Fit timeline"]] },
          { group: "Actions & Undo", items: [["⌘Z", "Undo last clear or disconnect"], ["⌘C", "Copy selection"], ["⌘O", "Open artifact"], ["⌘E", "Export session"]] },
        ]}>{section => (
          <View class="flex-col gap-1 pt-1">
            <Label size={10} weight={600} subtle>{section().group}</Label>
            <Each of={section().items}>{item => (
              <View class="flex-row items-center justify-between px-1 py-0.5">
                <Label size={12}>{item()[1]}</Label>
                <Kbd>{item()[0]}</Kbd>
              </View>
            )}</Each>
          </View>
        )}</Each>
      </View>
    </Dialog>
    <Popover open={profileMenu()} anchor={profileAnchor() ?? null} onClose={() => profileMenu.set(false)} width={340}>
      <View class="flex-col">
        <Bar>
          <Label weight={600}>Telemetry profile</Label>
          <Spacer />
          <Label size={10} subtle>Takes effect live</Label>
        </Bar>
        <Divider />
        <View class="flex-col p-1.5 gap-1">
          <Each of={profiles}>{item => {
            const active = () => ws.profile() === item().id;
            return (
              <View
                role="button"
                focusable
                accessibilityLabel={item().label}
                state={{ selected: active() }}
                onClick={() => { profileMenu.set(false); void ws.setProfile(item().id); }}
                class="flex-row items-start gap-2.5 p-2 rounded-lg cursor-pointer bg-popover hover:bg-accent/70 selected:bg-primary/15"
              >
                <View class="w-4 pt-0.5 items-center">
                  <If when={active()}><Icon name="check" size={14} tone="accent" /></If>
                </View>
                <View class="flex-col flex-1 min-w-0 gap-0.5">
                  <Label weight={active() ? 600 : 500} tone={active() ? "accent" : "default"}>{item().label}</Label>
                  <Label size={11} subtle lines={2}>{item().detail}</Label>
                </View>
              </View>
            );
          }}</Each>
        </View>
      </View>
    </Popover>
    <Popover open={targets()} anchor={targetAnchor() ?? null} onClose={() => targets.set(false)} width={420}>
      <View class="flex-col max-h-[340px] overflow-hidden">
        <Bar>
          <Label weight={600}>Available targets</Label>
          <Spacer />
          <If when={hasSession()}><Tool label="Disconnect" variant="outline" onClick={() => { targets.set(false); void ws.disconnectTarget(); }} /></If>
        </Bar>
        <Divider />
        <If when={ws.sessions().length > 0} else={<Empty title="No running targets" hint="Start a local app with DevTools enabled, or attach an Android or iOS device using the CLI." />}>
          <Scroll style={{ height: Math.min(ws.sessions().length * 40, 288), minHeight: 0 }}>
            <View class="flex-col w-full">
              <Each of={ws.sessions()} key={target => target.id}>{target =>
                <View role="button" focusable accessibilityLabel={target().name}
                  state={{ selected: target().id === ws.current() }}
                  onClick={() => { targets.set(false); void ws.attach(target().id); }}
                  class="h-10 flex-row items-center gap-2 px-3 bg-popover hover:bg-accent/60 selected:bg-primary/15 cursor-pointer">
                  <Icon name="target" tone={target().id === ws.current() ? "accent" : "muted"} />
                  <Label weight={target().id === ws.current() ? 600 : 400}>{target().name}</Label>
                  <Spacer />
                  <If when={target().id === ws.current()}><StatusPill label="Connected" tone="ok" icon="check" /></If>
                  <If when={target().isSelf}><Badge label="This DevTools" tone="warn" /></If>
                  <Label mono subtle size={10}>{target().platform} · {target().pid == null ? target().id : `PID ${target().pid}`}</Label>
                  <If when={target().hasSourceMap}><Badge label="Symbols" mono /></If>
                </View>}</Each>
            </View>
          </Scroll>
        </If>
      </View>
    </Popover>
    <Dialog open={ws.command()} onClose={() => ws.setCommand(false)} borderless width={520}>
      <CommandPalette />
    </Dialog>
  </View>;
}

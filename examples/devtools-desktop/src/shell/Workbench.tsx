import { cleanup, computed, signal, effect, selector, ErrorBoundary, Image, List, View, type Node, bindKeymap, focused, windowMetrics } from "impasto";
import * as core from "@app/devtools-core";
import logo from "../../assets/logo.png";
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

function formatBoundaryError(error: unknown): string {
  if (error instanceof Error) return error.message || String(error);
  if (error && typeof error === "object") {
    const record = error as { name?: unknown; code?: unknown; message?: unknown };
    if (typeof record.message === "string" && record.message) {
      const prefix = typeof record.code === "string" && record.code
        ? record.code
        : typeof record.name === "string" && record.name
          ? record.name
          : "";
      return prefix ? `${prefix}: ${record.message}` : record.message;
    }
  }
  return String(error);
}

export function Workbench() {
  const ws = useWorkspace();
  const targets = signal(false);
  const profileMenu = signal(false);
  const shortcuts = signal(false);
  const targetAnchor = signal<Node | null>(null);
  const profileAnchor = signal<Node | null>(null);
  const state = ws.state;
  const isActivePage = selector(ws.page);
  const isActiveProfile = selector(ws.profile);
  const isCurrentTarget = selector(ws.current);
  const wideNav = computed(() => windowMetrics().width >= 1040);
  const hasSession = computed(() => !!ws.session());
  const name = computed(() => ws.session()?.appName || "");
  const frameStatus = computed(() => {
    const sample = ws.hudStats();
    const p95 = sample?.count ? ms(sample.p95Ms) : "—";
    const hitch = `${ws.hitchLabel()} hitch`;
    const cadence = ws.cadenceLabel();
    return sample?.idle ? `${cadence} · ${hitch} · P95 ${p95}` : `${hitch} · ${cadence} · P95 ${p95}`;
  });
  const activeProfile = computed(() =>
    profiles.find(item => item.id === ws.profile()) ?? {
      id: "",
      label: "Profile (unverified)",
      detail: "Target did not report an active telemetry profile",
    },
  );
  const connection = () => ws.attachingTarget() ? "Connecting"
    : state() === "connected" ? ws.paused() ? "Paused" : "Live"
    : state() === "connecting" ? "Connecting" : state() === "reconnecting" ? "Reconnecting"
    : state() === "offline_snapshot" ? "Offline playback" : "Idle";
  const connectionTone = (): Tone => ws.attachingTarget() || state() === "connecting" ? "accent"
    : state() === "connected" ? ws.paused() ? "warn" : "ok"
    : state() === "reconnecting" || state() === "offline_snapshot" ? "warn" : "muted";
  const themeIcon = () => ws.theme() === "dark" ? "moon" as const : ws.theme() === "light" ? "sun" as const : "monitor" as const;
  const themeLabel = () => ws.theme() === "system" ? "Theme: System" : ws.theme() === "dark" ? "Theme: Dark" : "Theme: Light";
  const cycleTheme = () => ws.setTheme(ws.theme() === "system" ? "dark" : ws.theme() === "dark" ? "light" : "system");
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

  const targetButtonLabel = () => ws.attachingTarget()
    ? `Connecting to ${ws.attachingTarget()}…`
    : name() || (ws.sessions().length > 0 ? `Select target (${ws.sessions().length})` : "Select target");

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
    <View
      class="flex-row pr-3 shrink-0 bg-sidebar items-center gap-2 app-drag"
      style={{
        minHeight: 44,
        height: "env(titlebar-area-height)",
        paddingLeft: "calc(env(titlebar-area-x) + 12px)",
      }}
    >
      <View class="flex-row items-center gap-2 shrink-0">
        <Image source={logo} class="w-6 h-6 shrink-0" />
        <View class="flex-row items-baseline gap-1.5">
          <Label size={13} weight={600}>Impasto</Label>
          <Label size={12} weight={500} subtle>DevTools</Label>
        </View>
      </View>
      <View class="h-4 w-px bg-border/80 mx-1 shrink-0" />
      <View
        ref={targetAnchor.set}
        role="button"
        focusable={!ws.busy()}
        accessibilityLabel={targetButtonLabel()}
        state={{ selected: targets(), disabled: ws.busy() }}
        onClick={() => {
          if (ws.busy()) return;
          ws.setCommand(false);
          profileMenu.set(false);
          targets.set(!targets());
        }}
        class="h-7 max-w-[240px] shrink rounded-lg border border-border bg-card hover:bg-accent hover:border-input selected:border-primary/45 selected:bg-primary/10 px-2.5 flex-row items-center gap-2 cursor-pointer shadow-2xs disabled:opacity-45 focus-visible:ring-1 focus-visible:ring-ring"
      >
        <View
          class="w-1.5 h-1.5 rounded-full shrink-0"
          classList={{
            "bg-emerald-500": connectionTone() === "ok",
            "bg-amber-500": connectionTone() === "warn",
            "bg-primary": connectionTone() === "accent",
            "bg-muted-foreground": connectionTone() === "muted",
          }}
        />
        <View class="min-w-0 shrink">
          <Label size={12} weight={hasSession() ? 600 : 500}>{targetButtonLabel()}</Label>
        </View>
        <Icon name="chevronDown" size={11} tone="muted" />
      </View>
      <If when={ws.live()}>
        <View class="flex-row items-center rounded-lg bg-muted border border-border/80 p-0.5 gap-0.5 shrink-0">
          <Tool
            size="sm"
            label={ws.paused() ? "Resume" : "Pause"}
            icon={ws.paused() ? "play" : "pause"}
            shortcut="Space"
            onClick={() => void ws.togglePause()}
          />
          <Tool
            size="sm"
            variant={ws.capture() ? "danger" : "ghost"}
            label={ws.capturePending() === "starting"
              ? "Starting…"
              : ws.capturePending() === "stopping"
                ? "Stopping…"
                : ws.capture()
                  ? `Stop · ${formatElapsed(ws.recordingSeconds())}`
                  : "Record"}
            icon={ws.capture() ? "stop" : "record"}
            iconTone={ws.capture() ? undefined : "danger"}
            active={!!ws.capture()}
            disabled={!!ws.capturePending()}
            onClick={() => void ws.record()}
          />
        </View>
        <Tool
          ref={profileAnchor.set}
          variant="outline"
          label={activeProfile().label}
          icon="bolt"
          trailingIcon="chevronDown"
          active={profileMenu()}
          onClick={() => { ws.setCommand(false); targets.set(false); profileMenu.set(!profileMenu()); }}
        />
      </If>
      <Spacer />
      <View
        role="button"
        focusable
        accessibilityLabel="Commands"
        state={{ selected: ws.command() }}
        onClick={toggleCommands}
        class="h-7 rounded-lg border border-border bg-muted/80 hover:bg-accent/70 hover:border-input selected:border-primary/45 px-2.5 flex-row items-center gap-2 cursor-pointer focus-visible:ring-1 focus-visible:ring-ring shrink-0"
        classList={{ "w-[184px]": wideNav() }}
      >
        <Icon name="search" size={13} tone="muted" />
        <If when={wideNav()}>
          <Label size={12} subtle>Commands…</Label>
          <Spacer />
        </If>
        <Kbd>⌘K</Kbd>
      </View>
      <View class="flex-row items-center gap-1 shrink-0">
        <Tool label="Open artifact" icon="open" iconOnly onClick={() => void ws.openArtifact()} />
        <Tool label="Export session" icon="export" iconOnly disabled={!hasSession()} onClick={() => void ws.saveSession()} />
        <Tool label={themeLabel()} icon={themeIcon()} iconOnly onClick={cycleTheme} />
        <Tool label="Inspector" icon="panel" iconOnly active={ws.inspector()} onClick={() => ws.showInspector(!ws.inspector())} />
        <Tool label="Shortcuts" icon="keyboard" iconOnly onClick={() => shortcuts.set(true)} />
      </View>
    </View>
    <Divider />
    <If when={ws.inspectingSelf()}>
      <View class="bg-amber-500/10 shrink-0">
        <Bar>
          <Icon name="warning" size={14} tone="warn" />
          <Label tone="warn">
            {ws.selfSnapshotFrozen()
              ? "Inspecting this DevTools window · self-echo frames suppressed (live updates active)"
              : "Inspecting this DevTools window · unfiltered live stream (updates trigger new frames)"}
          </Label>
          <Spacer />
          <If when={ws.selfSnapshotFrozen()} else={
            <Tool label="Suppress echoes" variant="outline" size="sm" onClick={() => ws.setSelfLive(false)} />
          }>
            <Tool label="Refresh" icon="refresh" variant="outline" size="sm" onClick={ws.refreshSnapshot} />
            <Tool label="Stream all" variant="outline" size="sm" onClick={() => ws.setSelfLive(true)} />
          </If>
          <Tool label="Switch target" variant="outline" size="sm" onClick={() => targets.set(true)} />
        </Bar>
        <Divider />
      </View>
    </If>
    <If when={state() === "reconnecting" || state() === "offline_snapshot" || ws.reconnectedNewPid()}>
      <View class="bg-secondary shrink-0">
        <Bar>
          <Icon name="warning" size={14} tone="warn" />
          <Label tone="warn">{state() === "reconnecting" ? `Reconnecting · attempt ${ws.reconnectAttempt()} · viewing last snapshot`
            : state() === "offline_snapshot" ? "Read-only snapshot · export or compare recordings offline" : "Attached to a new target process"}</Label>
          <Spacer />
          <If when={!ws.live() && ws.current()}>
            <Tool label="Reconnect now" variant="primary" size="sm" onClick={() => void ws.run(core.reconnectNow)} />
          </If>
          <If when={hasSession()}>
            <Tool label="Disconnect" variant="outline" size="sm" onClick={() => void ws.disconnectTarget()} />
          </If>
        </Bar>
        <Divider />
      </View>
    </If>

    <View class="flex-row flex-1 min-h-0 min-w-0">
      <If when={wideNav()} else={
        <View class="w-[52px] shrink-0 overflow-hidden bg-sidebar py-2.5 flex-col items-center gap-1.5">
          <Each of={pages}>{page => {
            const active = () => isActivePage(page().id);
            return <View role="button" focusable accessibilityLabel={page().label} onClick={() => ws.nav.go({ kind: page().id })}
              state={{ selected: active() }}
              class="w-9 h-9 rounded-lg items-center justify-center relative bg-transparent cursor-pointer hover:bg-sidebar-accent selected:bg-accent focus-visible:ring-1 focus-visible:ring-ring">
              <Icon name={page().id} size={17} tone={active() ? "default" : "muted"} />
              <If when={page().id === "network" && ws.activeNetCount() > 0}>
                <View class="absolute top-1.5 right-1.5 w-1.5 h-1.5 rounded-full bg-primary" />
              </If>
            </View>;
          }}</Each>
          <Spacer />
          <Tool label="Console" icon="terminal" active={ws.drawer()} iconOnly onClick={() => ws.showDrawer(!ws.drawer())} />
          <If when={ws.errorCount() > 0}>
            <Tool label={`${ws.errorCount()}`} icon="warning" variant="danger" size="sm" onClick={() => ws.nav.go({ kind: "console", errorSeq: ws.latestErrorSeq() })} />
          </If>
        </View>
      }>
        <View class="w-[168px] shrink-0 overflow-hidden bg-sidebar px-2.5 py-2.5 flex-col gap-0.5">
          <View class="px-2.5 pb-1">
            <Label size={10} weight={600} subtle uppercase>Workspace</Label>
          </View>
          <Each of={pages}>{page => {
            const active = () => isActivePage(page().id);
            return <View role="button" focusable accessibilityLabel={page().label} onClick={() => ws.nav.go({ kind: page().id })}
              state={{ selected: active() }}
              class="h-[32px] px-2.5 rounded-lg flex-row items-center gap-2.5 bg-transparent cursor-pointer hover:bg-sidebar-accent selected:bg-accent focus-visible:ring-1 focus-visible:ring-ring">
              <Icon name={page().id} size={15} tone={active() ? "default" : "muted"} />
              <View class="flex-1 min-w-0">
                <Label size={12} weight={active() ? 600 : 500} tone={active() ? "default" : "muted"}>{page().label}</Label>
              </View>
              <If when={page().id === "network" && ws.activeNetCount() > 0}>
                <View class="rounded-full bg-primary/15 border border-primary/30 px-1.5 py-0.5 shrink-0">
                  <Label size={9} mono weight={600} tone="accent">{String(ws.activeNetCount())}</Label>
                </View>
              </If>
            </View>;
          }}</Each>
          <Spacer />
          <Divider />
          <View class="flex-col pt-2">
            <View role="button" focusable accessibilityLabel="Console" onClick={() => ws.showDrawer(!ws.drawer())}
              state={{ selected: ws.drawer() }}
              class="h-[32px] px-2.5 rounded-lg flex-row items-center gap-2.5 bg-transparent cursor-pointer hover:bg-sidebar-accent selected:bg-accent focus-visible:ring-1 focus-visible:ring-ring">
              <Icon name="terminal" size={15} tone={ws.drawer() ? "default" : "muted"} />
              <View class="flex-1 min-w-0">
                <Label size={12} weight={ws.drawer() ? 600 : 500} tone={ws.drawer() ? "default" : "muted"}>Console</Label>
              </View>
              <If when={ws.errorCount() > 0}>
                <View
                  role="button"
                  focusable
                  accessibilityLabel={`${ws.errorCount()} errors`}
                  onClick={event => {
                    event.stopPropagation();
                    ws.nav.go({ kind: "console", errorSeq: ws.latestErrorSeq() });
                  }}
                  class="rounded-full bg-destructive/15 border border-destructive/35 px-1.5 py-0.5 cursor-pointer hover:bg-destructive/25 shrink-0"
                >
                  <Label size={9} mono weight={600} tone="danger">{String(ws.errorCount())}</Label>
                </View>
              </If>
            </View>
          </View>
        </View>
      </If>
      <Divider vertical />
      <View class="flex-col flex-1 min-w-0 min-h-0">
        <ErrorBoundary
          fallback={(error, reset) => (
            <View class="flex-1 min-h-0 p-6 items-center justify-center">
              <Empty
                framed
                icon="warning"
                tone="danger"
                title="Panel encountered an error"
                hint={formatBoundaryError(error)}
                action={<Tool label="Retry panel" variant="primary" icon="refresh" onClick={reset} />}
              />
            </View>
          )}
        >
          <If when={ws.page() === "overview"}><OverviewPage /></If>
          <If when={ws.page() === "frame"}><FramesPage /></If>
          <If when={ws.page() === "view"}><ViewsPage /></If>
          <If when={ws.page() === "js"}><JsRuntimePage /></If>
          <If when={ws.page() === "network"}><NetworkPage /></If>
          <If when={ws.page() === "resources"}><ResourcesPage /></If>
        </ErrorBoundary>
        <If when={ws.drawer()}>
          <SplitHandle resize={delta => ws.setConsoleHeight(height => Math.max(110, Math.min(360, height + delta)))} />
          <ConsoleDrawer height={ws.consoleHeight()} />
        </If>
      </View>
    </View>
    <Divider />
    <View class="h-[28px] shrink-0 px-2.5 bg-sidebar flex-row items-center gap-2">
      <View class="flex-row items-center gap-0.5 shrink-0">
        <Tool label="Back" icon="left" iconOnly size="sm" disabled={ws.nav.position().index === 0} onClick={() => ws.nav.step(-1)} />
        <Tool label="Forward" icon="chevron" iconOnly size="sm" disabled={ws.nav.position().index + 1 === ws.nav.position().total} onClick={() => ws.nav.step(1)} />
      </View>
      <Label mono size={11} weight={500}>{navLabel(ws.intent())}</Label>
      <View class="h-3 w-px bg-border shrink-0" />
      <View class="w-1.5 h-1.5 rounded-full shrink-0"
        classList={{
          "bg-emerald-500": connectionTone() === "ok",
          "bg-amber-500": connectionTone() === "warn",
          "bg-primary": connectionTone() === "accent",
          "bg-muted-foreground": connectionTone() === "muted",
        }} />
      <Label size={11} weight={500} tone={connectionTone()}>{connection()}</Label>
      <If when={ws.hudRttMs() != null}><Label mono subtle size={11}>{ms(ws.hudRttMs())} RTT</Label></If>
      <If when={ws.canUndo()}>
        <Tool label="Undo" icon="undo" variant="outline" size="sm" shortcut="⌘Z" onClick={() => void ws.undoLast()} />
      </If>
      <View class="flex-1 min-w-0"><Label subtle size={11}>{ws.tickMessage()}</Label></View>
      <If when={hasSession()}>
        <View repaintBoundary class="flex-row items-center gap-2.5 shrink-0">
          <Label mono subtle size={11}>{frameStatus()}</Label>
          <View class="h-3 w-px bg-border shrink-0" />
          <Label mono subtle size={11}>{ws.hudFrameCount()} frames · {ws.hudLogCount()} logs</Label>
        </View>
      </If>
    </View>

    <ActionToast toast={ws.toast()} onDismiss={ws.dismissToast} />

    <If when={ws.menu()}>{menu =>
      <Menu open anchor={menu().point} onClose={ws.dismissMenu}>
        <Each of={menu().actions}>{action =>
          <Tool truncate style={{ width: "100%", justifyContent: "flex-start" }} label={action().label} onClick={() => { ws.dismissMenu(); action().run(); }} />
        }</Each>
      </Menu>}</If>
    <Dialog open={shortcuts()} onClose={() => shortcuts.set(false)} width={460}>
      <View class="flex-col gap-2.5">
        <View class="flex-row items-center pb-0.5 gap-2">
          <Icon name="keyboard" size={16} tone="accent" />
          <Label size={14} weight={600}>Keyboard shortcuts</Label>
          <Spacer />
          <Tool label="Close" icon="close" iconOnly size="sm" onClick={() => shortcuts.set(false)} />
        </View>
        <Divider />
        <Each of={[
          { group: "Navigation & Layout", items: [["⌘K", "Command palette"], ["⌘1–6", "Switch panels"], ["⌘[ / ⌘]", "History back / forward"], ["⌘J", "Toggle console"], ["⌘I", "Toggle inspector"], ["⌘F", "Focus search"]] },
          { group: "Timeline & Frames", items: [["Drag", "Pan timeline / frame strip"], ["⇧ + Drag", "Select range to compare"], ["⌘ + Scroll", "Zoom anchored at cursor"], ["Space", "Pause / resume stream"], ["← / →", "Step frames"], ["J / K", "Jump between jank frames"], ["W / S / A / D", "Zoom & pan focused timeline"], ["0 / Double-click", "Reset / fit view"]] },
          { group: "Actions & Undo", items: [["⌘Z", "Undo last clear or disconnect"], ["⌘C", "Copy selection"], ["⌘O", "Open artifact"], ["⌘E", "Export session"]] },
        ]}>{section => (
          <View class="flex-col gap-1 pt-1">
            <Label size={10} weight={600} subtle uppercase>{section().group}</Label>
            <Each of={section().items}>{item => (
              <View class="flex-row items-center justify-between px-1.5 py-1 rounded-md hover:bg-accent/40">
                <Label size={12}>{item()[1]}</Label>
                <Kbd>{item()[0]}</Kbd>
              </View>
            )}</Each>
          </View>
        )}</Each>
      </View>
    </Dialog>
    <Popover open={profileMenu()} anchor={profileAnchor() ?? null} onClose={() => profileMenu.set(false)} width={348}>
      <View class="flex-col">
        <Bar>
          <Icon name="bolt" size={14} tone="accent" />
          <Label size={12} weight={600}>Telemetry profile</Label>
          <Spacer />
          <Label size={10} subtle>Takes effect live</Label>
        </Bar>
        <Divider />
        <View class="flex-col p-1.5 gap-1">
          <Each of={profiles}>{item => {
            const active = () => isActiveProfile(item().id);
            return (
              <View
                role="button"
                focusable
                accessibilityLabel={item().label}
                state={{ selected: active() }}
                onClick={() => { profileMenu.set(false); void ws.setProfile(item().id); }}
                class="flex-row items-start gap-2.5 p-2 rounded-lg border border-transparent cursor-pointer bg-popover hover:bg-accent/70 selected:bg-primary/14 selected:border-primary/30"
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
    <Popover open={targets()} anchor={targetAnchor() ?? null} onClose={() => targets.set(false)} width={432}>
      <View class="flex-col max-h-[340px] overflow-hidden">
        <Bar>
          <Icon name="target" size={14} tone="accent" />
          <Label size={12} weight={600}>Available targets</Label>
          <Spacer />
          <If when={hasSession()}><Tool label="Disconnect" variant="outline" size="sm" onClick={() => { targets.set(false); void ws.disconnectTarget(); }} /></If>
        </Bar>
        <Divider />
        <If when={ws.sessions().length > 0} else={<Empty icon="target" title="No running targets" hint="Start a local app with DevTools enabled, or attach an Android or iOS device using the CLI." />}>
          <List
            physics="clamping"
            style={{ height: Math.min(ws.sessions().length * 44 + 12, 288), minHeight: 0 }}
            class="w-full p-1.5"
            items={ws.sessions()}
            key={target => target.id}
            estimatedItemHeight={42}
            gap={4}
            itemAnimation={{ stiffness: 420, damping: 34, insert: true, remove: true, move: true }}
            renderItem={target => {
              const currentTarget = () => isCurrentTarget(target().id);
              return (
                <View
                  role="button"
                  focusable
                  accessibilityLabel={target().name}
                  state={{ selected: currentTarget() }}
                  onClick={() => { targets.set(false); void ws.attach(target().id); }}
                  class="h-10 flex-row items-center gap-2.5 px-2.5 rounded-lg border border-transparent bg-popover hover:bg-accent/60 selected:bg-primary/14 selected:border-primary/30 cursor-pointer"
                >
                  <Icon name="target" size={15} tone={currentTarget() ? "accent" : "muted"} />
                  <View class="flex-1 min-w-0 flex-col gap-0.5">
                    <Label weight={currentTarget() ? 600 : 500}>{target().name}</Label>
                    <Label mono subtle size={10}>{target().platform} · {target().pid == null ? target().id : `PID ${target().pid}`}</Label>
                  </View>
                  <If when={currentTarget()}><StatusPill label="Connected" tone="ok" icon="check" /></If>
                  <If when={target().isSelf}><Badge label="This DevTools" tone="warn" /></If>
                  <If when={target().hasSourceMap}><Badge label="Symbols" mono /></If>
                </View>
              );
            }}
          />
        </If>
      </View>
    </Popover>
    <Dialog open={ws.command()} onClose={() => ws.setCommand(false)} borderless width={540}>
      <CommandPalette />
    </Dialog>
  </View>;
}

import { computed, signal, Scroll, View } from "impasto";
import * as core from "@app/devtools-core";
import { useWorkspace } from "../state/workspace";
import { Badge, Bar, Divider, Empty, Kbd, Label, Search, Spacer, Tool } from "../components/ui";
import { pages } from "../state/navigation";

type PaletteCommand = {
  group: string;
  label: string;
  hint?: string;
  detail?: string;
  act: () => void;
};

function matches(item: PaletteCommand, query: string) {
  const haystack = `${item.group} ${item.label} ${item.detail ?? ""}`.toLowerCase();
  let start = 0;
  for (const char of query.trim().toLowerCase()) {
    const next = haystack.indexOf(char, start);
    if (next < 0) return false;
    start = next + 1;
  }
  return true;
}

export function CommandPalette() {
  const ws = useWorkspace();
  const query = signal("");
  const selected = signal(0);
  const commands = computed<PaletteCommand[]>(() => {
    const list: PaletteCommand[] = [];
    if (ws.canUndo()) {
      list.push({
        group: "Undo",
        label: `Undo: ${ws.lastUndoLabel()}`,
        hint: "⌘Z",
        act: () => void ws.undoLast(),
      });
    }
    if (!ws.live()) {
      for (const target of ws.sessions()) {
        list.push({
          group: "Suggested",
          label: `Attach to ${target.name}`,
          detail: `${target.platform} · ${target.pid == null ? target.id : `PID ${target.pid}`}`,
          act: () => void ws.attach(target.id),
        });
      }
    }
    if (ws.errorCount() > 0) {
      list.push({
        group: "Suggested",
        label: `Inspect latest error (${ws.errorCount()} total)`,
        act: () => ws.nav.go({ kind: "console", errorSeq: ws.latestErrorSeq() }),
      });
    }
    if (ws.page() === "frame") {
      if (ws.frameCount() > 0) {
        list.push({
          group: "Suggested",
          label: "Jump to worst frame",
          act: () => {
            const worst = core.worstFrame();
            if (worst) ws.nav.go({ kind: "frame", frameId: worst, tab: "breakdown" });
          },
        });
      }
      if (ws.live() && ws.frameCount() > 0) {
        list.push({
          group: "Suggested",
          label: "Clear retained frames",
          detail: "Undoable with ⌘Z",
          act: () => ws.clearScope("frames", "Cleared retained frames"),
        });
      }
    }
    if (ws.page() === "view" && ws.live()) {
      list.push(
        {
          group: "Suggested",
          label: ws.overlay().pickMode ? "Exit view picker" : "Pick a view on target",
          act: () => void ws.updateOverlay({ pickMode: !ws.overlay().pickMode }),
        },
        {
          group: "Suggested",
          label: ws.overlay().repaintRainbow ? "Hide repaint rainbow" : "Show repaint rainbow",
          act: () => void ws.updateOverlay({ repaintRainbow: !ws.overlay().repaintRainbow }),
        },
        {
          group: "Suggested",
          label: ws.overlay().layoutScan ? "Hide layout scan" : "Show layout scan",
          act: () => void ws.updateOverlay({ layoutScan: !ws.overlay().layoutScan }),
        },
      );
    }
    if (ws.page() === "network") {
      list.push({
        group: "Suggested",
        label: "Filter failed & 4xx/5xx requests",
        act: () => ws.nav.go({ kind: "network", status: "error" }),
      });
      if (ws.live()) {
        list.push({
          group: "Suggested",
          label: "Clear network log",
          detail: "Undoable with ⌘Z",
          act: () => ws.clearScope("network", "Cleared network log"),
        });
      }
    }
    if (ws.page() === "js" && ws.live()) {
      list.push({
        group: "Suggested",
        label: "Collect JavaScript garbage",
        act: () => void ws.run(async () => {
          await core.runJsGc();
          ws.nav.go({ kind: "js", subTab: "memory" });
        }),
      });
    }

    for (const [index, page] of pages.entries()) {
      list.push({
        group: "Navigate",
        label: `Go to ${page.label}`,
        hint: `⌘${index + 1}`,
        act: () => ws.nav.go({ kind: page.id }),
      });
    }

    if (ws.live()) {
      list.push(
        {
          group: "Session",
          label: ws.paused() ? "Resume live stream" : "Pause live stream",
          hint: "Space",
          act: () => void ws.togglePause(),
        },
        {
          group: "Session",
          label: ws.capture() ? "Stop trace recording" : "Record trace",
          act: () => void ws.record(),
        },
        {
          group: "Session",
          label: "Disconnect target",
          detail: "Undoable with ⌘Z",
          act: () => void ws.disconnectTarget(),
        },
        ...[
          ["off", "Off"],
          ["counters", "Counters"],
          ["gpu_timeline", "GPU timeline"],
          ["deep_inspect", "Deep Inspect"],
        ].map(([id, label]) => ({
          group: "Telemetry",
          label: `Profile: ${label}`,
          act: () => void ws.setProfile(id),
        })),
      );
    }

    for (const target of ws.sessions()) {
      if (ws.live() || !list.some(c => c.label === `Attach to ${target.name}`)) {
        list.push({
          group: "Targets",
          label: `Attach to ${target.name}`,
          detail: `${target.platform} · ${target.pid == null ? target.id : `PID ${target.pid}`}`,
          act: () => void ws.attach(target.id),
        });
      }
    }

    list.push(
      { group: "Workspace", label: "Open artifact or recording", hint: "⌘O", act: () => void ws.openArtifact() },
      { group: "Workspace", label: "Export session", hint: "⌘E", act: () => void ws.saveSession() },
      { group: "Workspace", label: ws.drawer() ? "Hide console" : "Show console", hint: "⌘J", act: () => ws.showDrawer(!ws.drawer()) },
      { group: "Workspace", label: ws.inspector() ? "Hide inspector" : "Show inspector", hint: "⌘I", act: () => ws.showInspector(!ws.inspector()) },
      ...(["system", "dark", "light"] as const).map(theme => ({
        group: "Appearance",
        label: `Theme: ${theme}`,
        act: () => ws.setTheme(theme),
      })),
    );

    return list.filter(item => matches(item, query())).slice(0, 40);
  });

  function execute(index = selected()) {
    const target = commands()[index];
    if (!target) return;
    ws.setCommand(false);
    target.act();
  }

  function move(key: string): boolean {
    const total = commands().length;
    if (key === "Escape") {
      ws.setCommand(false);
      return true;
    }
    if ((key !== "Up" && key !== "Down") || total === 0) return false;
    const delta = key === "Up" ? -1 : 1;
    selected.update(previous => (previous + delta + total) % total);
    return true;
  }

  return (
    <View class="w-[540px] max-h-[440px] self-center bg-popover border border-input/90 rounded-2xl shadow-2xl overflow-hidden flex-col">
      <View class="px-3 py-2 flex-row items-center gap-2 shrink-0">
        <Search
          flex
          value={query()}
          change={text => { query.set(text); selected.set(0); }}
          placeholder="Search commands, panels, or targets…"
          controller={field => queueMicrotask(() => field.focus())}
          submit={() => execute()}
          onKeyDown={move}
        />
        <Kbd>Esc</Kbd>
        <Tool size="sm" label="Close commands" icon="close" iconOnly onClick={() => ws.setCommand(false)} />
      </View>
      <Divider />
      <If when={commands().length > 0} else={<Empty icon="search" title="No matching commands" hint="Try searching for a panel, target name, or action like 'undo', 'record', or 'dark'." />}>
        <Scroll style={{ height: Math.min(340, commands().length * 36), minHeight: 0 }}>
          <View class="flex-col w-full py-1">
            <Each of={commands()}>{(item, index) => (
              <View
                role="button"
                focusable
                accessibilityLabel={item().label}
                state={{ selected: selected() === index() }}
                onClick={() => execute(index())}
                onHover={() => selected.set(index())}
                class="h-[36px] px-3 cursor-pointer flex-row items-center gap-2.5 bg-popover hover:bg-accent/60 selected:bg-accent"
              >
                <Badge label={item().group} tone={item().group === "Undo" ? "warn" : item().group === "Suggested" ? "accent" : "muted"} />
                <Label weight={selected() === index() ? 600 : 400}>{item().label}</Label>
                <If when={item().detail}>{detail => <Label size={11} subtle>{detail()}</Label>}</If>
                <Spacer />
                <If when={item().hint}>{hint => <Kbd>{hint()}</Kbd>}</If>
              </View>
            )}</Each>
          </View>
        </Scroll>
      </If>
      <Divider />
      <View class="px-3 py-1.5 bg-sidebar/60 flex-row items-center justify-between shrink-0">
        <Label size={10} subtle>↑↓ Navigate · ↵ Run · Esc Close</Label>
        <Label size={10} mono subtle>{`${commands().length} commands`}</Label>
      </View>
    </View>
  );
}

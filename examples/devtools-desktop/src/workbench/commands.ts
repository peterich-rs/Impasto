import * as core from "@app/devtools-core";
import { pages } from "../state/navigation";
import type { WorkspaceState } from "../state/workspace";

export type CommandItem = {
  id: string;
  group: string;
  label: string;
  hint?: string;
  detail?: string;
  act: () => void;
};

export function matchesCommand(item: CommandItem, query: string): boolean {
  const haystack = `${item.group} ${item.label} ${item.detail ?? ""}`.toLowerCase();
  let start = 0;
  for (const char of query.trim().toLowerCase()) {
    const next = haystack.indexOf(char, start);
    if (next < 0) return false;
    start = next + 1;
  }
  return true;
}

export function buildWorkspaceCommands(ws: WorkspaceState): CommandItem[] {
  const list: CommandItem[] = [];
  if (ws.canUndo()) {
    list.push({
      id: "undo.last",
      group: "Undo",
      label: `Undo: ${ws.lastUndoLabel()}`,
      hint: "⌘Z",
      act: () => void ws.undoLast(),
    });
  }
  if (!ws.live()) {
    for (const target of ws.sessions()) {
      list.push({
        id: `suggested.attach.${target.id}`,
        group: "Suggested",
        label: `Attach to ${target.name}`,
        detail: `${target.platform} · ${target.pid == null ? target.id : `PID ${target.pid}`}`,
        act: () => void ws.attach(target.id),
      });
    }
  }
  if (ws.errorCount() > 0) {
    list.push({
      id: "suggested.latest_error",
      group: "Suggested",
      label: `Inspect latest error (${ws.errorCount()} total)`,
      act: () => ws.nav.go({ kind: "console", errorSeq: ws.latestErrorSeq() }),
    });
  }
  if (ws.page() === "frame") {
    if (ws.frameCount() > 0) {
      list.push({
        id: "suggested.worst_frame",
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
        id: "suggested.clear_frames",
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
        id: "suggested.view_picker",
        group: "Suggested",
        label: ws.overlay().pickMode ? "Exit view picker" : "Pick a view on target",
        act: () => void ws.updateOverlay({ pickMode: !ws.overlay().pickMode }),
      },
      {
        id: "suggested.repaint_rainbow",
        group: "Suggested",
        label: ws.overlay().repaintRainbow ? "Hide repaint rainbow" : "Show repaint rainbow",
        act: () => void ws.updateOverlay({ repaintRainbow: !ws.overlay().repaintRainbow }),
      },
      {
        id: "suggested.layout_scan",
        group: "Suggested",
        label: ws.overlay().layoutScan ? "Hide layout scan" : "Show layout scan",
        act: () => void ws.updateOverlay({ layoutScan: !ws.overlay().layoutScan }),
      },
    );
  }
  if (ws.page() === "network") {
    list.push({
      id: "suggested.network_errors",
      group: "Suggested",
      label: "Filter failed & 4xx/5xx requests",
      act: () => ws.nav.go({ kind: "network", status: "error" }),
    });
    if (ws.live()) {
      list.push({
        id: "suggested.clear_network",
        group: "Suggested",
        label: "Clear network log",
        detail: "Undoable with ⌘Z",
        act: () => ws.clearScope("network", "Cleared network log"),
      });
    }
  }
  if (ws.page() === "js" && ws.live()) {
    list.push({
      id: "suggested.js_gc",
      group: "Suggested",
      label: "Collect JavaScript garbage",
      act: () =>
        void ws.run(async () => {
          await core.runJsGc();
          ws.nav.go({ kind: "js", subTab: "memory" });
        }),
    });
  }

  for (const [index, page] of pages.entries()) {
    list.push({
      id: `nav.${page.id}`,
      group: "Navigate",
      label: `Go to ${page.label}`,
      hint: `⌘${index + 1}`,
      act: () => ws.nav.go({ kind: page.id }),
    });
  }

  if (ws.live()) {
    list.push(
      {
        id: "session.pause",
        group: "Session",
        label: ws.paused() ? "Resume live stream" : "Pause live stream",
        hint: "Space",
        act: () => void ws.togglePause(),
      },
      {
        id: "session.record",
        group: "Session",
        label: ws.capture() ? "Stop trace recording" : "Record trace",
        act: () => void ws.record(),
      },
      {
        id: "session.disconnect",
        group: "Session",
        label: "Disconnect target",
        detail: "Undoable with ⌘Z",
        act: () => void ws.disconnectTarget(),
      },
      ...(
        [
          ["off", "Off"],
          ["counters", "Counters"],
          ["gpu_timeline", "GPU timeline"],
          ["deep_inspect", "Deep Inspect"],
        ] as const
      ).map(([id, label]) => ({
        id: `telemetry.${id}`,
        group: "Telemetry",
        label: `Profile: ${label}`,
        act: () => void ws.setProfile(id),
      })),
    );
  }

  for (const target of ws.sessions()) {
    if (ws.live() || !list.some(c => c.label === `Attach to ${target.name}`)) {
      list.push({
        id: `target.${target.id}`,
        group: "Targets",
        label: `Attach to ${target.name}`,
        detail: `${target.platform} · ${target.pid == null ? target.id : `PID ${target.pid}`}`,
        act: () => void ws.attach(target.id),
      });
    }
  }

  list.push(
    { id: "ws.open", group: "Workspace", label: "Open artifact or recording", hint: "⌘O", act: () => void ws.openArtifact() },
    { id: "ws.export", group: "Workspace", label: "Export session", hint: "⌘E", act: () => void ws.saveSession() },
    { id: "ws.console", group: "Workspace", label: ws.drawer() ? "Hide console" : "Show console", hint: "⌘J", act: () => ws.showDrawer(!ws.drawer()) },
    { id: "ws.inspector", group: "Workspace", label: ws.inspector() ? "Hide inspector" : "Show inspector", hint: "⌘I", act: () => ws.showInspector(!ws.inspector()) },
    ...(["system", "dark", "light"] as const).map(theme => ({
      id: `appearance.${theme}`,
      group: "Appearance",
      label: `Theme: ${theme}`,
      act: () => ws.setTheme(theme),
    })),
  );

  return list;
}

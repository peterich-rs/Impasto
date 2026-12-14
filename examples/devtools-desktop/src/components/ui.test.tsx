import { View, signal } from "impasto";
import { assert, fire, screen, test } from "impasto:test";

import { createMockWorkspace } from "../state/testWorkspace";
import { createUndoController } from "../session/undo";
import { navigation, type NavigationIntent, type Page } from "../state/navigation";
import { Workbench } from "../shell/Workbench";
import { Workspace, type ToastMessage } from "../state/workspace";
import { GLYPH_NAMES, Icon } from "./Icons";
import { InteractiveCanvas } from "../charts/InteractiveCanvas";
import { Tracks } from "../charts/Tracks";
import { clampWindow, panWindow, sameWindow, zoomWindow } from "../charts/viewport";
import { SliceTable, TableRow, useAsyncSlice } from "./SliceTable";
import { ActionToast, KeyValues, Label, ProportionBar, StatusPill, Tabs, TileMatrix, Tool } from "./ui";

function fakeWorkspace(copied: string[]) {
  return createMockWorkspace({
    copy: async (text: string) => {
      copied.push(text);
    },
  });
}

test("Tabs switches selection on press", async () => {
  const selected = signal("breakdown");
  await screen.viewport(640, 200);
  await screen.mount(() => (
    <Tabs
      items={[
        { id: "breakdown", label: "Breakdown" },
        { id: "repaints", label: "Repainted views" },
        { id: "js", label: "JS & reactive" },
      ]}
      selected={selected()}
      select={next => selected.set(next)}
    />
  ));
  await screen.advanceFrames(2);

  const b0 = await screen.byRole("button", { name: "Breakdown" });
  const b1 = await screen.byRole("button", { name: "Repainted views" });
  const b2 = await screen.byRole("button", { name: "JS & reactive" });
  const r0 = await screen.rect(b0);
  const r1 = await screen.rect(b1);
  assert.ok(r0 && r1);
  assert.equal(Math.round(r0.y), Math.round(r1.y));
  assert.ok(r1.x > r0.x);

  await fire.click(b1);
  await screen.advanceFrames(2);
  assert.equal(selected(), "repaints");

  await fire.click(b2);
  await screen.advanceFrames(2);
  assert.equal(selected(), "js");
});

test("KeyValues renders rows and shows empty message when empty", async () => {
  const empty = signal(false);
  await screen.viewport(600, 200);
  await screen.mount(() => (
    <Workspace.Provider value={fakeWorkspace([])}>
      <View style={{ width: 600 }}>
        <KeyValues
          fields={empty() ? [] : [{ name: "ui ms", value: "1.250", depth: 0 }]}
          empty="Nothing retained"
        />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(2);
  assert.ok((await screen.nodes("text", "ui ms")).length > 0);
  empty.set(true);
  await screen.advanceFrames(2);
  assert.ok((await screen.nodes("text", "Nothing retained")).length > 0);
});

test("SliceTable virtualizes rows and invokes click handler", async () => {
  const clicked: string[] = [];
  const all = Array.from({ length: 120 }, (_, i) => ({
    id: String(i + 1),
    name: `Row ${i + 1}`,
    kind: "frame",
    detail: `Detail ${i + 1}`,
    meta: "",
    depth: 0,
    expandable: false,
    atMs: i * 16.6,
    count: 1,
  }));
  await screen.viewport(600, 260);
  await screen.mount(() => (
    <Workspace.Provider value={fakeWorkspace([])}>
      <View style={{ width: 600, height: 260 }}>
        <SliceTable
          query={(offset, limit) => ({
            total: all.length,
            rows: all.slice(offset, offset + limit),
          })}
          render={row => <TableRow row={row()} onClick={() => clicked.push(row().id)} />}
        />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(3);

  await fire.click(await screen.byRole("button", { name: "Row 2" }));
  assert.deepEqual(clicked, ["2"]);
  const row100 = await screen.nodes("button", "Row 100");
  assert.equal(row100.length, 0);
});

test("StatusPill, ProportionBar, TileMatrix, and ActionToast render and trigger Undo", async () => {
  let undone = false;
  const toast = signal<ToastMessage | undefined>({
    id: 1,
    text: "Cleared retained frames",
    detail: "Restorable with Cmd+Z",
    actionLabel: "Undo",
    onAction: () => {
      undone = true;
    },
  });
  await screen.viewport(720, 480);
  await screen.mount(() => (
    <Workspace.Provider value={fakeWorkspace([])}>
      <View class="relative flex-col gap-3 p-3" style={{ width: 720, height: 480 }}>
        <StatusPill label="Completed" tone="ok" icon="check" />
        <ProportionBar
          segments={[
            { label: "Input", value: 26900, formatted: "26.9k", color: "#4E8EFF" },
            { label: "Cached", value: 22100, formatted: "22.1k", color: "#A855F7" },
          ]}
        />
        <TileMatrix
          title="Context window"
          summary="124.8k of 200k"
          capacity={200}
          thresholdFraction={0.8}
          footerHint="Compaction starts at 160k"
          buckets={[
            { label: "System", value: 6, formatted: "6.0k", color: "#A855F7" },
            { label: "Tools", value: 14, formatted: "14.0k", color: "#2DD4BF" },
          ]}
        />
        <ActionToast toast={toast()} onDismiss={() => toast.set(undefined)} />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(2);

  assert.ok((await screen.nodes("text", "Completed")).length > 0);
  assert.ok((await screen.nodes("text", "26.9k")).length > 0);
  assert.ok((await screen.nodes("text", "Context window")).length > 0);
  assert.ok((await screen.nodes("text", "Compaction starts at 160k")).length > 0);

  await fire.click(await screen.byRole("button", { name: "Undo" }));
  assert.equal(undone, true);

  await fire.click(await screen.byRole("button", { name: "Dismiss notification" }));
  await screen.advanceFrames(2);
  assert.equal((await screen.nodes("text", "Cleared retained frames")).length, 0);
});

test("Tool renders shortcut keycap label instead of boolean", async () => {
  await screen.viewport(480, 120);
  await screen.mount(() => (
    <Workspace.Provider value={fakeWorkspace([])}>
      <View class="flex-row p-3 gap-2" style={{ width: 480, height: 120 }}>
        <Tool label="Pause" shortcut="Space" variant="outline" onClick={() => {}} />
        <Tool label="Record" icon="record" iconOnly shortcut="R" onClick={() => {}} />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(2);

  assert.ok((await screen.nodes("text", "Pause")).length > 0);
  assert.ok((await screen.nodes("text", "Space")).length > 0);
  assert.equal((await screen.nodes("text", "R")).length, 0);
});

test("SliceTable recycles fixed row slots as sliding logs advance", async () => {
  let renderCalls = 0;
  const rows = signal(
    Array.from({ length: 40 }, (_, i) => ({
      id: String(i + 1),
      name: `Log ${i + 1}`,
      kind: "INFO",
      detail: `Message ${i + 1}`,
      meta: "",
      depth: 0,
      expandable: false,
      atMs: i * 10,
      count: 1,
    })),
  );
  await screen.viewport(600, 130);
  await screen.mount(() => (
    <Workspace.Provider value={fakeWorkspace([])}>
      <View style={{ width: 600, height: 130 }}>
        <SliceTable
          follow
          query={(offset, limit) => {
            const list = rows();
            return {
              total: list.length,
              rows: list.slice(offset, offset + limit),
            };
          }}
          render={row => {
            renderCalls++;
            return <TableRow row={row()} />;
          }}
        />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(3);
  const initialRenders = renderCalls;
  assert.ok(initialRenders > 0 && initialRenders <= 26, `unexpected initial renders: ${initialRenders}`);
  assert.ok((await screen.nodes("text", "Log 40")).length > 0);

  for (let batch = 1; batch <= 8; batch++) {
    rows.update(prev => [
      ...prev.slice(1),
      {
        id: String(40 + batch),
        name: `Log ${40 + batch}`,
        kind: "INFO",
        detail: `Message ${40 + batch}`,
        meta: "",
        depth: 0,
        expandable: false,
        atMs: (40 + batch) * 10,
        count: 1,
      },
    ]);
    await screen.advanceFrames(2);
  }

  assert.equal(renderCalls, initialRenders, "SliceTable should recycle row slots without recreating subtrees");
  assert.ok((await screen.nodes("text", "Log 48")).length > 0);
});

test("Tabs with underline variant renders horizontally and switches selection", async () => {
  const selected = signal("tree");
  await screen.viewport(640, 160);
  await screen.mount(() => (
    <Tabs
      variant="underline"
      items={[
        { id: "tree", label: "Tree" },
        { id: "leaderboard", label: "Repaint leaderboard" },
        { id: "layers", label: "Layer tree" },
      ]}
      selected={selected()}
      select={next => selected.set(next)}
    />
  ));
  await screen.advanceFrames(2);

  const t0 = await screen.byRole("button", { name: "Tree" });
  const t1 = await screen.byRole("button", { name: "Repaint leaderboard" });
  const r0 = await screen.rect(t0);
  const r1 = await screen.rect(t1);
  assert.ok(r0 && r1);
  assert.equal(Math.round(r0.y), Math.round(r1.y));
  assert.ok(r1.x > r0.x);

  await fire.click(t1);
  await screen.advanceFrames(2);
  assert.equal(selected(), "leaderboard");
});

test("All GLYPH_NAMES mount and paint without canvas errors", async () => {
  await screen.viewport(480, 320);
  await screen.mount(() => (
    <View class="flex-row flex-wrap gap-2 p-3" style={{ width: 480, height: 320 }}>
      {GLYPH_NAMES.map(name => (
        <Icon name={name} size={16} />
      ))}
    </View>
  ));
  await screen.advanceFrames(2);
  assert.ok(GLYPH_NAMES.length >= 35);
});

test("Workbench renders redesigned shell and switches panels via sidebar", async () => {
  const page = signal<Page>("overview");
  const intent = signal<NavigationIntent>({ kind: "overview" });
  const nav = navigation(next => {
    intent.set(next);
    if (next.kind !== "console") page.set(next.kind);
  }, { kind: "overview" });
  const ws = createMockWorkspace({ page, intent, nav });

  await screen.viewport(1280, 800);
  await screen.mount(() => (
    <Workspace.Provider value={ws}>
      <Workbench />
    </Workspace.Provider>
  ));
  await screen.advanceFrames(3);

  assert.ok((await screen.nodes("text", "Impasto")).length > 0);
  assert.ok((await screen.nodes("text", "DevTools")).length > 0);
  assert.ok((await screen.nodes("text", "Workspace")).length > 0);
  assert.ok((await screen.nodes("button", "Select target")).length > 0);

  await fire.click(await screen.byRole("button", { name: "Frames" }));
  await screen.advanceFrames(3);
  assert.equal(page(), "frame");
  assert.ok((await screen.nodes("text", "Frame timeline")).length > 0);
});

test("Workbench target picker uses the panel width and keeps target details inside", async () => {
  const target = { id: "1", name: "devtools-desktop", platform: "macos", pid: 4321, hasSourceMap: true, isSelf: true };
  const ws = createMockWorkspace({
    sessions: () => [target],
    current: signal<string | undefined>(target.id),
    live: () => true,
    state: signal("connected"),
    session: () => ({
      appName: target.name, platform: target.platform, pid: target.pid,
      os: "macOS", frameworkVersion: "0.1.0", width: 960, height: 600,
      dpr: 2, refreshRate: 120, topology: "split",
    }),
  });
  await screen.viewport(960, 600);
  await screen.mount(() => (
    <Workspace.Provider value={ws}><Workbench /></Workspace.Provider>
  ));
  await screen.advanceFrames(2);
  const shortcuts = screen.rect(await screen.byRole("button", { name: "Shortcuts" }));
  assert.ok(shortcuts && shortcuts.x + shortcuts.width <= 960, JSON.stringify(shortcuts));
  const trigger = await screen.byRole("button", { name: target.name });
  await fire.click(trigger);
  await screen.advanceFrames(2);
  const item = (await screen.nodes("button", target.name)).find(node => node.id !== trigger);
  assert.ok(item);
  const row = screen.rect(item.id);
  assert.ok(row && row.width > 400, JSON.stringify(row));
  const disconnect = screen.rect(await screen.byRole("button", { name: "Disconnect" }));
  const title = screen.rect(await screen.byText("Available targets"));
  assert.ok(title && disconnect && title.y >= disconnect.y && title.y < disconnect.y + disconnect.height);
  for (const label of ["Connected", "This DevTools", "Symbols"]) {
    const badge = screen.rect(await screen.byText(label));
    assert.ok(badge && badge.x >= row.x && badge.x + badge.width <= row.x + row.width, JSON.stringify(badge));
  }
});

test("Workbench centers commands in the window with space for both edges", async () => {
  const ws = createMockWorkspace();
  await screen.viewport(1280, 800);
  await screen.mount(() => (
    <Workspace.Provider value={ws}><Workbench /></Workspace.Provider>
  ));
  await screen.advanceFrames(2);
  await fire.click(await screen.byRole("button", { name: "Commands" }));
  await screen.advanceFrames(2);
  const row = screen.rect(await screen.byRole("button", { name: "Go to Overview" }));
  assert.ok(row && Math.abs(row.x + row.width / 2 - 640) < 1, JSON.stringify(row));
  const close = screen.rect(await screen.byRole("button", { name: "Close commands" }));
  assert.ok(close && close.x + close.width < row.x + row.width, JSON.stringify(close));
  const footer = screen.rect(await screen.byText("↑↓ Navigate · ↵ Run · Esc Close"));
  assert.ok(footer && Math.abs(close.y + footer.y + footer.height - 800) < 10, JSON.stringify(footer));
});

test("InteractiveCanvas tracks continuous mouse movement across distinct X coordinates", async () => {
  const seenX: number[] = [];
  await screen.viewport(400, 120);
  await screen.mount(() => (
    <View style={{ width: 400, height: 120 }}>
      <InteractiveCanvas
        label="Hover chart"
        height={100}
        interactive
        framed
        tip="Hover tip"
        project={() => ({
          rectBuckets: [],
          polylines: [],
          segments: [],
          labels: [],
          minX: 0,
          maxX: 100,
          maxY: 10,
        })}
        onHover={point => {
          seenX.push(Math.round(point.x));
        }}
      />
    </View>
  ));
  await screen.advanceFrames(2);

  await fire.pointer("move", { kind: "mouse", x: 40, y: 30 });
  await screen.advanceFrames(1);
  await fire.pointer("move", { kind: "mouse", x: 180, y: 30 });
  await screen.advanceFrames(1);

  assert.ok(seenX.some(x => Math.abs(x - 40) <= 2), `expected x near 40, got ${JSON.stringify(seenX)}`);
  assert.ok(seenX.some(x => Math.abs(x - 180) <= 2), `expected x near 180, got ${JSON.stringify(seenX)}`);
});

test("SliceTable follows measured log rows, pauses for reading and jumps to the newest log", async () => {
  const count = signal(10000);
  const long = "A long message that wraps onto several lines so the next log must start below it. ".repeat(3);
  let largest = 0;
  await screen.viewport(520, 192);
  await screen.mount(() => (
    <Workspace.Provider value={fakeWorkspace([])}>
      <SliceTable follow query={(offset, limit) => {
        largest = Math.max(largest, limit);
        return {
          total: count(),
          rows: Array.from({ length: Math.min(limit, count() - offset) }, (_, i) => ({
            id: String(offset + i), name: offset + i === 9998 ? long : "Log " + (offset + i),
            kind: "INFO", detail: "script", meta: "", depth: 0, expandable: false, atMs: 0, count: 1,
          })),
        };
      }} render={row => <TableRow row={row()} multiline onClick={() => {}} />} />
    </Workspace.Provider>
  ));
  await screen.advanceFrames(4);
  const message = screen.rect(await screen.byRole("button", { name: long }));
  const last = screen.rect(await screen.byRole("button", { name: "Log 9999" }));
  assert.ok(message && last && message.height > last.height, JSON.stringify({ message, last }));
  assert.ok(message.y + message.height <= last.y + 1 && Math.abs(last.y + last.height - 192) <= 1);
  await fire.wheel(await screen.byRole("scroll"), 0, -1200);
  await screen.advanceFrames(6);
  count.set(10010);
  await screen.advanceFrames(3);
  assert.equal((await screen.nodes("button", "Log 10009")).length, 0);
  await fire.click(await screen.byRole("button", { name: "Jump to latest" }));
  await screen.advanceFrames(4);
  const newest = screen.rect(await screen.byRole("button", { name: "Log 10009" }));
  assert.ok(newest && Math.abs(newest.y + newest.height - 192) <= 1, JSON.stringify(newest));
  assert.ok(largest < 64, "expected windowed reads");
});

test("SliceTable refreshes capped pages after a filter resets a scrolled window", async () => {
  const filter = signal("All");
  await screen.viewport(480, 180);
  await screen.mount(() => (
    <Workspace.Provider value={fakeWorkspace([])}>
      <SliceTable reset={filter()} empty="No matches" query={(offset, limit) => {
        const total = filter() === "All" ? 1000 : filter() === "Errors" ? 9 : 0;
        const rows = Array.from({ length: Math.min(limit, 3, total - offset) }, (_, i) =>
          ({ id: String(offset + i), name: filter() + (offset + i) }));
        return { total, rows };
      }} render={row => <View style={{ height: 28 }}><Tool label={row().name} onClick={() => {}} /></View>} />
    </Workspace.Provider>
  ));
  await screen.advanceFrames(3);
  await screen.byRole("button", { name: "All5" });
  await fire.wheel(await screen.byRole("scroll"), 0, 1400);
  await screen.advanceFrames(6);
  assert.equal((await screen.nodes("button", "All0")).length, 0);
  filter.set("Errors");
  await screen.advanceFrames(4);
  const first = screen.rect(await screen.byRole("button", { name: "Errors0" }));
  assert.ok(first && Math.abs(first.y) < 1);
  filter.set("Empty");
  await screen.advanceFrames(3);
  await screen.byText("No matches");
  assert.equal((await screen.nodes("button", "Errors0")).length, 0);
});

test("SliceTable async pages never show the old rows at a new offset", async () => {
  let finish: (() => void) | undefined;
  await screen.viewport(480, 180);
  await screen.mount(() => {
    const { request } = useAsyncSlice(async (offset, limit) => {
      if (offset > 0) await new Promise<void>(resolve => { finish = resolve; });
      return { total: 1000, rows: Array.from({ length: limit }, (_, i) => ({ id: String(offset + i) })) };
    }, error => assert.fail(String(error)));
    return <Workspace.Provider value={fakeWorkspace([])}>
      <SliceTable query={request} render={row =>
        <View style={{ height: 28 }}><Tool label={"Sample " + row().id} onClick={() => {}} /></View>
      } />
    </Workspace.Provider>;
  });
  await screen.advanceFrames(5);
  await screen.byRole("button", { name: "Sample 0" });
  await fire.wheel(await screen.byRole("scroll"), 0, 1400);
  await screen.advanceFrames(6);
  assert.equal((await screen.nodes("button", "Sample 0")).length, 0);
  assert.ok(finish);
  finish();
  await screen.advanceFrames(5);
  await screen.byRole("button", { name: "Sample 50" });
});

test("KeyValues renders duplicate header names without key collisions", async () => {
  await screen.viewport(600, 200);
  await screen.mount(() => (
    <Workspace.Provider value={fakeWorkspace([])}>
      <View style={{ width: 600 }}>
        <KeyValues
          fields={[
            { name: "set-cookie", value: "session=abc", depth: 0 },
            { name: "set-cookie", value: "theme=dark", depth: 0 },
          ]}
        />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(2);
  assert.ok((await screen.nodes("text", "session=abc")).length > 0);
  assert.ok((await screen.nodes("text", "theme=dark")).length > 0);
});

test("createUndoController enforces single-step undo and generation isolation", async () => {
  const gen = signal("1");
  const notices: string[] = [];
  const restored: string[] = [];
  const ctrl = createUndoController(gen, text => notices.push(text));

  ctrl.pushUndo("Cleared frames", () => { restored.push("frames"); }, undefined, "clear");
  ctrl.pushUndo("Cleared network", () => { restored.push("network"); }, undefined, "clear");
  assert.equal(ctrl.canUndo(), true);
  assert.equal(ctrl.lastUndoLabel(), "Cleared network");

  await ctrl.undoLast();
  assert.deepEqual(restored, ["network"]);
  assert.equal(ctrl.canUndo(), false);

  // Generation switch invalidates session undo but preserves disconnect undo.
  ctrl.pushUndo("Reset filters", () => { restored.push("filters"); }, undefined, "ui");
  gen.set("2");
  ctrl.invalidateForGeneration();
  assert.equal(ctrl.canUndo(), false);

  ctrl.pushUndo("Disconnected", () => { restored.push("reconnect"); }, undefined, "disconnect");
  gen.set("3");
  ctrl.invalidateForGeneration();
  assert.equal(ctrl.canUndo(), true);
  await ctrl.undoLast();
  assert.deepEqual(restored, ["network", "reconnect"]);
});

test("InteractiveCanvas renders OffscreenCanvas layers, highlight, and compositor crosshair", async () => {
  const cursor = signal<number | undefined>(0.5);
  await screen.viewport(480, 180);
  await screen.mount(() => (
    <Workspace.Provider value={fakeWorkspace([])}>
      <View style={{ width: 480, height: 140 }}>
        <InteractiveCanvas
          label="Test chart"
          height={120}
          framed
          interactive
          cursor={cursor()}
          cursorLabel="4.20 ms"
          highlight={{ x: 20, y: 10, w: 60, h: 20 }}
          project={(width, height) => ({
            rectBuckets: [{
              color: 0,
              style: 2,
              rects: new Uint8Array(new Float64Array([20, 10, 60, 20]).buffer),
            }],
            polylines: [{
              color: 4,
              width: 1.5,
              dashed: false,
              fillArea: true,
              points: new Uint8Array(new Float64Array([0, height - 10, width / 2, 20, width, 40]).buffer),
            }],
            segments: [],
            labels: [{ x: 25, y: 20, maxWidth: 50, color: 85, align: 0, kind: 1, text: "RenderFrame" }],
            minX: 0,
            maxX: 16.67,
            maxY: 16.67,
          })}
        />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(3);
  assert.ok((await screen.nodes("text", "4.20 ms")).length > 0);
});

test("InteractiveCanvas skips re-projection when cacheKey is unchanged across selection updates", async () => {
  let projections = 0;
  const cacheKey = signal("v1");
  const selection = signal<{ x: number; y: number; w: number; h: number } | undefined>({
    x: 10,
    y: 0,
    w: 8,
    h: 96,
  });
  await screen.viewport(480, 140);
  await screen.mount(() => (
    <Workspace.Provider value={fakeWorkspace([])}>
      <View style={{ width: 480, height: 140 }}>
        <InteractiveCanvas
          label="Cached strip"
          height={110}
          framed
          selection={selection()}
          cacheKey={cacheKey()}
          project={() => {
            projections++;
            return {
              rectBuckets: [],
              polylines: [],
              segments: [],
              labels: [],
              minX: 0,
              maxX: 10,
              maxY: 16.67,
            };
          }}
        />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(2);
  assert.equal(projections, 1);

  selection.set({ x: 40, y: 0, w: 8, h: 96 });
  await screen.advanceFrames(2);
  assert.equal(projections, 1, "changing Layer 1 selection must not re-project");

  cacheKey.set("v2");
  await screen.advanceFrames(2);
  assert.equal(projections, 2, "changing cacheKey must re-project");
});

test("viewport panWindow and zoomWindow clamp to data domain bounds", () => {
  const domain: [number, number] = [200_000, 307_000];
  assert.deepEqual(panWindow([277_000, 307_000], 0.5, domain), [277_000, 307_000]);
  assert.deepEqual(panWindow([277_000, 307_000], -10, domain), [200_000, 230_000]);
  assert.deepEqual(panWindow([250_000, 280_000], 0.5, domain), [265_000, 295_000]);
  assert.deepEqual(zoomWindow([277_000, 307_000], 0.1, 0.5, 50, 600_000, domain), [200_000, 307_000]);
  assert.deepEqual(clampWindow([307_790, 337_790], domain), [277_000, 307_000]);
  assert.ok(sameWindow([277_000, 307_000], [277_000, 307_000]));
});

test("Tracks clamps horizontal swipe to domain and keeps empty tracks mounted for gestures", async () => {
  const seenRanges: Array<[number, number] | undefined> = [];
  await screen.viewport(640, 260);
  await screen.mount(() => (
    <Workspace.Provider value={fakeWorkspace([])}>
      <View style={{ width: 640, height: 260 }}>
        <Tracks
          tracks={[
            { label: "Frame bottleneck", legend: [["Bottleneck", 84]], unit: "ms" },
            { label: "Network", legend: [["Active", 22]], unit: "" },
          ]}
          columns={2}
          domain={[200_000, 307_000]}
          live
          defaultSpan={30_000}
          projectTrack={(index, _w, _h, range) => {
            if (index === 0) seenRanges.push(range);
            if (index === 1) return undefined;
            const [minX, maxX] = range ?? [277_000, 307_000];
            return {
              rectBuckets: [],
              polylines: [],
              segments: [],
              labels: [],
              minX,
              maxX,
              maxY: 16.67,
            };
          }}
        />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(3);

  // Empty second track still shows empty message inside a mounted canvas.
  assert.ok((await screen.nodes("text", "No activity in this window")).length === 1);
  const frameChart = await screen.byRole("generic", { name: "Frame bottleneck" });
  const emptyChart = await screen.byRole("generic", { name: "Network" });

  // Swiping forward past the live upper bound must NOT pan into the empty future or enter Zoomed.
  await fire.wheel(frameChart, 400, 0);
  await screen.advanceFrames(2);
  assert.equal((await screen.nodes("text", "Fit window")).length, 0);
  assert.equal(seenRanges.at(-1), undefined);

  // Swiping backward into retained history pans within [200_000, 307_000] and never drops below 200_000.
  await fire.wheel(frameChart, -2000, 0);
  await screen.advanceFrames(2);
  assert.ok((await screen.nodes("text", "Fit window")).length > 0);
  const clamped = seenRanges.at(-1);
  assert.ok(clamped && clamped[0] >= 200_000 && clamped[1] <= 307_000, `unexpected range: ${JSON.stringify(clamped)}`);

  // Swiping forward from the empty track itself still works (canvas stayed mounted) and resumes live follow.
  await fire.wheel(emptyChart, 4000, 0);
  await screen.advanceFrames(2);
  assert.equal((await screen.nodes("text", "Fit window")).length, 0);
});

test("useAsyncSlice tracks isPending and drops superseded async pages", async () => {
  const resolvers: Array<(value: { total: number; rows: readonly string[] }) => void> = [];
  const errors: unknown[] = [];
  const offset = signal(0);
  const slice = useAsyncSlice<string>(
    (_offset, _limit) =>
      new Promise(resolve => {
        resolvers.push(resolve);
      }),
    err => errors.push(err),
  );

  await screen.viewport(400, 200);
  await screen.mount(() => (
    <View>
      <Label>{`${slice.pending() ? "loading" : "idle"}:${slice.request(offset(), 30).rows.join(",")}`}</Label>
    </View>
  ));
  await screen.advanceFrames(1);
  assert.ok((await screen.nodes("text", "loading:")).length > 0);
  assert.equal(resolvers.length, 1);

  resolvers[0]!({ total: 2, rows: ["first", "second"] });
  await Promise.resolve();
  await screen.advanceFrames(2);
  assert.ok((await screen.nodes("text", "idle:first,second")).length > 0);

  // Move to page 2 -> pending flips true while request 2 is in flight.
  offset.set(2);
  await Promise.resolve();
  await screen.advanceFrames(2);
  assert.equal(resolvers.length, 2);
  assert.equal(slice.pending(), true);

  // Supersede with offset 0 before request 2 resolves -> stale response must be ignored.
  offset.set(0);
  await Promise.resolve();
  await screen.advanceFrames(2);
  assert.equal(resolvers.length, 3);
  resolvers[1]!({ total: 2, rows: ["stale-a", "stale-b"] });
  await Promise.resolve();
  await screen.advanceFrames(1);
  assert.equal(slice.pending(), true, "stale resolution must not clear pending for latest request");

  resolvers[2]!({ total: 2, rows: ["fresh-a", "fresh-b"] });
  await Promise.resolve();
  await screen.advanceFrames(2);
  assert.ok((await screen.nodes("text", "idle:fresh-a,fresh-b")).length > 0);
  assert.equal(errors.length, 0);
});

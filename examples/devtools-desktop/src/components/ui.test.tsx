import { View, signal } from "impasto";
import { assert, fire, screen, test } from "impasto:test";

import { createMockWorkspace } from "../state/testWorkspace";
import { navigation, type NavigationIntent, type Page } from "../state/navigation";
import { Workbench } from "../shell/Workbench";
import { Workspace, type ToastMessage } from "../state/workspace";
import { GLYPH_NAMES, Icon } from "./Icons";
import { InteractiveCanvas } from "../charts/InteractiveCanvas";
import { SliceTable, TableRow } from "./SliceTable";
import { ActionToast, KeyValues, ProportionBar, StatusPill, Tabs, TileMatrix, Tool } from "./ui";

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

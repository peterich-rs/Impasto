import { View, signal } from "impasto";
import { assert, fire, screen, test } from "impasto:test";

import { Workspace } from "../state/workspace";
import { SliceTable, TableRow } from "./SliceTable";
import { KeyValues, Tabs } from "./ui";

function fakeWorkspace(copied: string[]) {
  return {
    copy(text: string) {
      copied.push(text);
    },
    showMenu() {},
    dismissMenu() {},
  } as unknown as ReturnType<typeof import("../state/workspace").createWorkspace>;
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

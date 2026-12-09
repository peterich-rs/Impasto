import { signal, View } from "impasto";
import { assert, fire, screen, test } from "impasto:test";

import { createMockWorkspace } from "../state/testWorkspace";
import { Workspace } from "../state/workspace";
import { CommandPalette } from "./CommandPalette";

test("CommandPalette surfaces contextual commands, filters fuzzily, and executes selection", async () => {
  const navigated: string[] = [];
  let undone = false;
  let openState = true;
  const ws = createMockWorkspace({
    page: signal("network"),
    canUndo: () => true,
    lastUndoLabel: () => "Cleared network log",
    undoLast: async () => {
      undone = true;
    },
    setCommand: next => {
      openState = next;
    },
    nav: {
      position: signal({ index: 0, total: 1 }),
      current: signal({ kind: "network" }),
      previous: signal(undefined),
      go: intent => navigated.push(intent.kind),
      step: () => {},
    },
  });

  await screen.viewport(800, 540);
  await screen.mount(() => (
    <Workspace.Provider value={ws}>
      <View style={{ width: 800, height: 540 }}>
        <CommandPalette />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(2);

  assert.ok((await screen.nodes("text", "Undo: Cleared network log")).length > 0);
  assert.ok((await screen.nodes("text", "Filter failed & 4xx/5xx requests")).length > 0);

  await fire.click(await screen.byRole("button", { name: "Undo: Cleared network log" }));
  assert.equal(undone, true);
  assert.equal(openState, false);

  const searchBox = await screen.byRole("searchbox");
  await fire.replaceText(searchBox, "gtofrm");
  await screen.advanceFrames(2);
  assert.ok((await screen.nodes("text", "Go to Frames")).length > 0);

  await fire.click(await screen.byRole("button", { name: "Go to Frames" }));
  assert.deepEqual(navigated, ["frame"]);
});

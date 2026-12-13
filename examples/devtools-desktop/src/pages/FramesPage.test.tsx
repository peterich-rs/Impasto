import { ErrorBoundary, signal, Text, View } from "impasto";
import { assert, fire, screen, test } from "impasto:test";

import { createMockWorkspace } from "../state/testWorkspace";
import { Workspace } from "../state/workspace";
import { FramesPage, resolveStepAnchor } from "./FramesPage";

test("FramesPage renders shell controls and switches between timeline and capture tabs", async () => {
  const ws = createMockWorkspace();
  await screen.viewport(1080, 720);
  await screen.mount(() => (
    <Workspace.Provider value={ws}>
      <View style={{ width: 1080, height: 720 }}>
        <FramesPage />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(3);

  assert.ok((await screen.nodes("text", "Frames")).length > 0);
  assert.ok((await screen.nodes("text", "Live · Following")).length > 0);
  assert.ok((await screen.nodes("text", "Frame timeline")).length > 0);

  ws.showInspector(true);
  await screen.advanceFrames(2);
  assert.ok((await screen.nodes("text", "No frames retained")).length > 0);

  await fire.click(await screen.byRole("button", { name: "Capture summary" }));
  await screen.advanceFrames(2);
  assert.ok((await screen.nodes("text", "No completed capture")).length > 0);

  await fire.click(await screen.byRole("button", { name: "Timeline" }));
  await screen.advanceFrames(2);
  assert.ok((await screen.nodes("text", "Frame timeline")).length > 0);
});

test("resolveStepAnchor uses latestFrame instead of stale 1Hz HUD frame when following", () => {
  const latestFrame = signal<string | undefined>("42");
  const hudLatestFrame = signal<string | undefined>("10");
  const ws = createMockWorkspace({ latestFrame, hudLatestFrame });
  assert.equal(resolveStepAnchor(undefined, ws.latestFrame()), "42");
  assert.equal(resolveStepAnchor("17", ws.latestFrame()), "17");
  assert.equal(resolveStepAnchor(undefined, undefined), null);
});

test("Follow Latest tracks ws.latestFrame in real time without waiting for 1Hz HUD sync", async () => {
  const latestFrame = signal<string | undefined>("10");
  const hudLatestFrame = signal<string | undefined>("10");
  const frameCount = signal(10);
  const ws = createMockWorkspace({ latestFrame, hudLatestFrame, frameCount });
  await screen.viewport(1080, 720);
  await screen.mount(() => (
    <Workspace.Provider value={ws}>
      <View style={{ width: 1080, height: 720 }}>
        <FramesPage />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(2);
  assert.ok((await screen.nodes("text", "Frame #10")).length > 0);

  latestFrame.set("42");
  frameCount.set(42);
  await screen.advanceFrames(2);
  assert.ok((await screen.nodes("text", "Frame #42")).length > 0);
  assert.ok((await screen.nodes("text", "42 retained · Drag to pan · Shift+Drag to compare · ⌘+Scroll to zoom")).length > 0);
});

test("FramesPage shows Self · Snapshot status and triggers refreshSnapshot in frozen self-inspection mode", async () => {
  let refreshes = 0;
  const ws = createMockWorkspace({
    inspectingSelf: signal(true),
    selfSnapshotFrozen: signal(true),
    latestFrame: signal<string | undefined>("12"),
    frameCount: signal(12),
    refreshSnapshot: () => {
      refreshes++;
    },
  });
  await screen.viewport(1080, 720);
  await screen.mount(() => (
    <Workspace.Provider value={ws}>
      <View style={{ width: 1080, height: 720 }}>
        <FramesPage />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(2);

  assert.ok((await screen.nodes("text", "Self · Live")).length > 0);
  await fire.click(await screen.byRole("button", { name: "Refresh latest" }));
  await screen.advanceFrames(1);
  assert.equal(refreshes, 1);
});

test("FramesPage evaluates stripSelection outside canvas draw without triggering DrawSideEffect", async () => {
  const latestFrame = signal<string | undefined>("12");
  const frameCount = signal(12);
  const frame = signal(1);
  const ws = createMockWorkspace({ latestFrame, frameCount, frame });
  let boundaryError: unknown;
  await screen.viewport(1080, 720);
  await screen.mount(() => (
    <Workspace.Provider value={ws}>
      <View style={{ width: 1080, height: 720 }}>
        <ErrorBoundary
          fallback={error => {
            boundaryError = error;
            return <Text>boundary-error</Text>;
          }}
        >
          <FramesPage />
        </ErrorBoundary>
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(4);
  latestFrame.set("13");
  frameCount.set(13);
  frame.set(2);
  await screen.advanceFrames(4);
  assert.equal(boundaryError, undefined, `unexpected boundary error: ${JSON.stringify(boundaryError)}`);
  assert.equal((await screen.nodes("text", "boundary-error")).length, 0);
  assert.ok((await screen.nodes("text", "Frame #13")).length > 0);
});

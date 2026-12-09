import { signal, View } from "impasto";
import { assert, fire, screen, test } from "impasto:test";

import { createMockWorkspace } from "../state/testWorkspace";
import { Workspace } from "../state/workspace";
import { OverviewPage } from "./OverviewPage";

test("OverviewPage renders onboarding targets and attaches on click", async () => {
  const attached: string[] = [];
  const ws = createMockWorkspace({
    sessions: () => [
      { id: "target-1", name: "GalleryApp", platform: "macos", pid: 4321, hasSourceMap: true, isSelf: false },
    ],
    attach: async (id: string) => {
      attached.push(id);
    },
  });

  await screen.viewport(1080, 720);
  await screen.mount(() => (
    <Workspace.Provider value={ws}>
      <View style={{ width: 1080, height: 720 }}>
        <OverviewPage />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(2);

  assert.ok((await screen.nodes("text", "Connect to an Impasto app")).length > 0);
  assert.ok((await screen.nodes("text", "GalleryApp")).length > 0);

  await fire.click(await screen.byRole("button", { name: "Attach" }));
  assert.deepEqual(attached, ["target-1"]);
});

test("OverviewPage renders pipeline card and TileMatrix for an active session", async () => {
  const ws = createMockWorkspace({
    live: () => true,
    state: signal("connected"),
    session: () => ({
      appName: "GalleryApp",
      platform: "macos",
      pid: 4321,
      os: "macOS 15",
      frameworkVersion: "0.1.0",
      width: 1280,
      height: 800,
      dpr: 2,
      refreshRate: 120,
      topology: "split",
    }),
    hudStats: signal({
      count: 100,
      presentedCount: 98,
      failedPresentCount: 0,
      idle: false,
      budgetMs: 8.33,
      meanMs: 3.2,
      p50Ms: 2.9,
      p95Ms: 6.4,
      maxMs: 11.1,
      p95E2eMs: 7.0,
      jankCount: 2,
      uiJankCount: 1,
      rasterJankCount: 1,
      gpuJankCount: 0,
      droppedFrames: 0,
      hitchMs: 4.5,
      hitchMsPerSec: 1.5,
      onTimePct: 98.0,
      compositorPct: 35,
      presentRateHz: 119.5,
      burstFps: undefined,
      wakeCount: 0,
    }),
  });

  await screen.viewport(1160, 1400);
  await screen.mount(() => (
    <Workspace.Provider value={ws}>
      <View style={{ width: 1160, height: 1400 }}>
        <OverviewPage />
      </View>
    </Workspace.Provider>
  ));
  await screen.advanceFrames(3);

  assert.ok((await screen.nodes("text", "Frame pipeline")).length > 0, "Frame pipeline missing");
  assert.ok((await screen.nodes("text", "Frame budget health")).length > 0, "Frame budget health missing");
  assert.ok((await screen.nodes("text", "All checks passing")).length > 0, "All checks passing missing");
});

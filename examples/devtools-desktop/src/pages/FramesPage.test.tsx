import { signal, View } from "impasto";
import { assert, fire, screen, test } from "impasto:test";

import { Workspace } from "../state/workspace";
import { FramesPage } from "./FramesPage";

function mockWorkspace() {
  const frameTab = signal<"breakdown" | "repaints" | "js">("breakdown");
  const inspector = signal(false);
  const inspectorWidth = signal(340);
  const recordDetail = signal("stages");
  return {
    frame: () => 0,
    resource: () => 0,
    generation: () => 0,
    frameCount: () => 0,
    hudFrameCount: () => 0,
    latestFrame: () => undefined,
    hudLatestFrame: () => undefined,
    flushHud: () => {},
    latestCapture: () => undefined,
    frameTab,
    setFrameTab: (tab: "breakdown" | "repaints" | "js") => frameTab.set(tab),
    frameStep: () => 0,
    intent: () => ({ kind: "frame" } as const),
    preference: (_key: string, initial: string) => {
      const value = signal(initial);
      return [value, (next: string) => value.set(next)] as const;
    },
    repaint: () => 0,
    live: () => false,
    inspector,
    showInspector: (open: boolean) => inspector.set(open),
    inspectorWidth,
    setInspectorWidth: (next: number | ((prev: number) => number)) => inspectorWidth.update(prev => typeof next === "function" ? next(prev) : next),
    recordDetail,
    setRecordDetail: (next: string) => recordDetail.set(next),
    capture: () => false,
    record: async () => {},
    setCopyScope: () => {},
    bindCopy: () => {},
    bindSearch: () => {},
    copy: async () => {},
    run: async <T,>(work: () => Promise<T>) => work(),
    setNotice: () => {},
    nav: { go: () => {} },
    showMenu: () => {},
    dismissMenu: () => {},
  } as unknown as ReturnType<typeof import("../state/workspace").createWorkspace>;
}

test("FramesPage renders shell controls and switches between timeline and capture tabs", async () => {
  const ws = mockWorkspace();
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

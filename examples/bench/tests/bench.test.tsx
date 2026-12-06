import { View } from "impasto";
import { assert, fire, screen, test, trace } from "impasto:test";
import { Grid, Rows } from "../src/buttons";
import { JankBench } from "../src/jank-view";
import { PositionalClasses } from "../src/positional-view";
import { TsButton } from "../src/ts-button";

test("Grid mounts 200 buttons and updates all titles on bump", async () => {
  await screen.viewport(800, 600);
  const initial = await trace(async () => {
    await screen.mount(() => <Grid Button={TsButton} />);
  });
  assert.ok(initial.createdNodes >= 400, `Expected >=400 createdNodes, got ${initial.createdNodes}`);

  await screen.byRole("button", { name: "Row 0 · 0" });
  await screen.byRole("button", { name: "Row 199 · 0" });

  const bump = await screen.byRole("button", { name: "Bump" });
  await fire.click(bump);
  await screen.advanceFrames(2);

  await screen.byRole("button", { name: "Row 0 · 1" });
  await screen.byRole("button", { name: "Row 199 · 1" });
});

test("Rows virtualizes 1,000 items and rebinds on scroll", async () => {
  await screen.viewport(800, 600);
  await screen.mount(() => <Rows Button={TsButton} />);
  await screen.advanceFrames(4);

  await screen.byRole("button", { name: "Open 0" });
  assert.equal((await screen.nodes("button", "Open 900")).length, 0);

  const list = await screen.byRole("scroll");
  await fire.wheel(list, 0, 2400);
  await screen.advanceFrames(8);

  assert.equal((await screen.nodes("button", "Open 0")).length, 0);
});

test("PositionalClasses mounts 1,000 siblings in both map and Each paths", async () => {
  await screen.viewport(800, 600);
  const mapCounters = await trace(async () => {
    await screen.mount(() => <PositionalClasses count={1000} useEach={false} />);
  });
  assert.ok(mapCounters.createdNodes >= 1000);

  const eachCounters = await trace(async () => {
    await screen.mount(() => <PositionalClasses count={1000} useEach />);
  });
  assert.ok(eachCounters.createdNodes >= 1000);
});

test("JankBench renders 10k rows and steps continuous animation cleanly", async () => {
  await screen.viewport(800, 600);
  await screen.mount(() => (
    <View style={{ flex: 1 }}>
      <JankBench />
    </View>
  ));
  await screen.advanceFrames(10, 16);
  await screen.byText("Jank bench");
  await screen.byText("Row 0");

  const list = await screen.byRole("scroll");
  await fire.wheel(list, 0, 1800);
  await screen.advanceFrames(6, 16);
  assert.equal((await screen.nodes("", "Row 0")).length, 0);
});

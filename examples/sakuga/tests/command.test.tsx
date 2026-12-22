import { assert, fire, screen, test } from "impasto:test";
import {
  SakugaCommand,
  SakugaProvider,
  advanceClock,
  pauseClock,
  resumeClock,
} from "@impasto/sakuga";

test("closing the command palette immediately leaves no delayed focus request", async () => {
  await screen.viewport(760, 540);
  await screen.mount(() => <SakugaProvider><SakugaCommand /></SakugaProvider>);
  pauseClock();
  try {
    await fire.click(await screen.byLabel("Open Command Palette"));
    await screen.byText("Deploy to production");
    assert.ok(await fire.back());
    await screen.advanceFrames(2);
    assert.equal((await screen.nodes("textbox")).length, 0);
    advanceClock(0.05);
  } finally {
    resumeClock();
  }
});

test("a reopened command palette focuses on layout and ignores the previous auto-close", async () => {
  await screen.viewport(760, 540);
  const commands: string[] = [];
  await screen.mount(() => (
    <SakugaProvider>
      <SakugaCommand onExecute={(item) => commands.push(item.id)} />
    </SakugaProvider>
  ));
  pauseClock();
  try {
    const open = await screen.byLabel("Open Command Palette");
    await fire.click(open);
    await screen.advanceFrames(2);
    await fire.imeAction("done");
    assert.deepEqual(commands, ["deploy"]);
    assert.ok(await fire.back());
    await fire.click(open);
    await screen.advanceFrames(2);
    advanceClock(0.8);
    await screen.advanceFrames(2);
    await screen.byText("Deploy to production");
    await fire.imeAction("done");
    assert.deepEqual(commands, ["deploy", "deploy"]);
    advanceClock(0.8);
    await screen.advanceFrames(2);
    assert.equal((await screen.nodes("textbox")).length, 0);
  } finally {
    resumeClock();
  }
});

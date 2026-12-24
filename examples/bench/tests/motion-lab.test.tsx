import { assert, clock, fire, screen, test } from "impasto:test";
import { MotionLab } from "../src/motion-lab";

test("Motion Lab arms before blocking and allows another run after recovery", async () => {
  await clock.install();
  await screen.viewport(760, 560);
  let calls = 0;
  await screen.mount(() => <MotionLab block={() => { calls++; }} />);
  await screen.byText("JavaScript timer");
  await screen.byText("Rust compositor");
  const run = () => screen.byRole("button", { name: "Block JS for 100 ms" });
  await fire.click(await run());
  await screen.advanceFrames(1);
  await screen.byText("Watch the two hands  ·  1 × 100 ms");
  assert.equal(calls, 0);
  await clock.advance(300);
  await screen.advanceFrames(2);
  assert.equal(calls, 1);
  await fire.click(await screen.byRole("button", { name: "Burst  ·  5 × 100 ms" }));
  await clock.advance(300);
  for (let i = 0; i < 4; i++) await clock.advance(110);
  await screen.advanceFrames(2);
  assert.equal(calls, 6);
  await clock.advance(4100);
  assert.equal(calls, 6);
});

import { assert, fire, screen, test, trace } from "impasto:test";
import {
  advanceClock,
  clearAllFx,
  hasActiveSakugaWork,
  isClockRunning,
  later,
  laterSynced,
  pauseClock,
  resetSakugaTune,
  resumeClock,
} from "@impasto/sakuga";
import { SakugaGalleryApp } from "../src/app.tsx";

test("gallery controls stay interactive while scrolling through live effects and back", async () => {
  resetSakugaTune();
  await screen.viewport(1280, 860);
  await screen.mount(() => <SakugaGalleryApp />);
  await screen.advanceFrames(3);
  const scroll = await screen.byRole("scroll");

  const reveal = async (node: number) => {
    const rect = screen.rect(node);
    assert.ok(rect);
    if (rect.y < 40 || rect.y + rect.height > 810) {
      await fire.wheel(scroll, 0, rect.y - 360);
      await screen.advanceFrames(2);
    }
    const visible = screen.rect(node);
    assert.ok(visible && visible.y >= 0 && visible.y + visible.height <= 860, String(node));
    return node;
  };
  const click = async (name: string, role: Parameters<typeof screen.byRole>[0] = "button") => {
    await fire.click(await reveal(await screen.byRole(role, { name })));
    await screen.advanceFrames(3);
  };

  await click("Drop keyframe file here");
  await screen.byText("Dropped: sakuga_cut_04.png");
  await click("Open Command Palette");
  await fire.imeAction("done");
  await screen.advanceFrames(50);
  assert.ok((await screen.nodes("text")).some((node) => node.label.startsWith("Executed: ")));
  await click("Run full agent turn ▶");
  await click("Flash", "combobox");
  await screen.advanceFrames(14);
  await click("Ultra", "option");
  await screen.advanceFrames(16);
  await screen.byText("Model: ultra");
  await click("Simulate pull & snap ↓");
  await click("Keep →");
  await click("Increase");
  await screen.byText("Value: 5");
  await click("Copy impasto add @impasto/sakuga");
  await click("Tool trace · 3 steps");
  await click("FX", "tab");
  await screen.byText("Selected: FX");
  await click("Send prompt");
  await click("Auto-fill combo ▶");
  await click("Open Modal Dialog");
  await screen.advanceFrames(20);
  await click("Dismiss ↑");
  await screen.advanceFrames(20);

  const hold = await reveal(await screen.byRole("button", { name: "Hold to deploy" }));
  const box = screen.rect(hold);
  assert.ok(box);
  const center = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  await fire.pointer("down", center);
  await screen.advanceFrames(70, 20);
  await fire.pointer("up", center);
  await screen.byText("Confirmed at full charge!");
  await fire.click(await reveal((await screen.nodes("radio", "5 stars"))[0].id));
  await screen.byText("Rated 5 / 5");
  await fire.click(await reveal(await screen.byText("+ Incoming")));
  await screen.advanceFrames(25);
  await screen.byText("New PR approved");
  await fire.click(await reveal(await screen.byText("Clear All 💥")));
  await screen.byText("Cleared all alerts");
  await click("Actions");
  await screen.advanceFrames(26);
  await click("Duplicate cut", "menuitem");
  await screen.advanceFrames(30);
  await fire.drag(await reveal(await screen.byText("Key Animation")), 0, 56);
  await click("Overdrive ▶");

  await click("Confirm");
  await click("Cancel");
  await click("Notifications", "switch");
  await screen.byText("On");
  await fire.drag(await reveal(await screen.byRole("slider", { name: "Volume" })), 54, 0);
  await click("Remember me", "checkbox");
  await click("Option B", "radio");
  await screen.byText("Selected: Option B");
  const field = await reveal(await screen.byRole("textbox", { name: "Text" }));
  await fire.replaceText(field, "Sakuga");
  await screen.byText("Typed: Sakuga");
  await click("Profile", "tab");
  await screen.byText("Tab: Profile");
  await fire.click(await reveal(await screen.byLabel("Loading")));
  const stars = await screen.nodes("radio", "5 stars");
  await fire.click(await reveal(stars[stars.length - 1].id));
  await screen.byText("Classic rating: 5 / 5");
  await click("Save");
  await click("Help");
  await click("SFX don");
  await screen.byText("Fired katakana SFX: don");
  assert.ok(hasActiveSakugaWork());

  const counters = await trace(async () => {
    for (let i = 0; i < 60; i++) {
      await fire.wheel(scroll, 0, -100);
      await screen.advanceFrames(1);
    }
  });
  assert.equal(counters.pointers, 60);
  await reveal(await screen.byText("Kinetic Stepper"));
  await click("Increase");
  await screen.byText("Value: 6");
  await screen.advanceFrames(200);
  assert.ok(!hasActiveSakugaWork(), "offscreen effects should let the frame clock sleep");
  await reveal(await screen.byText("Overdrive Tachometer Dial"));
  await screen.advanceFrames(3);
  await screen.byText("2.0 · MAX");
  assert.ok(hasActiveSakugaWork(), "the dial should resume when it scrolls back into view");
});

test("the progress demo wakes on entry and advances without a layout per frame", async () => {
  resetSakugaTune();
  await screen.viewport(1280, 860);
  await screen.mount(() => <SakugaGalleryApp />);
  await screen.advanceFrames(3);
  const scroll = await screen.byRole("scroll");
  const progress = screen.rect(await screen.byText("Progress"));
  assert.ok(progress && progress.y > 860);
  assert.ok(!hasActiveSakugaWork());
  pauseClock();
  try {
    await fire.wheel(scroll, 0, progress.y - 280);
    await screen.advanceFrames(3);
    assert.ok(hasActiveSakugaWork());
    const counters = await trace(async () => {
      for (let i = 0; i < 60; i++) {
        advanceClock(1 / 120);
        await screen.advanceFrames(1, 8);
      }
    });
    assert.ok(counters.sets > 0, "the percentage should advance");
    assert.ok(counters.layoutPasses <= counters.sets, "the fill should not trigger layout");
  } finally {
    resumeClock();
  }
});

test("idle later() timers do not wake the rAF clock while laterSynced() stays locked to advanceClock", async () => {
  resetSakugaTune();
  clearAllFx();
  resumeClock();

  let wallFired = false;
  const cancelWall = later(120, () => {
    wallFired = true;
  });
  assert.equal(isClockRunning(), false, "idle delay timer must not spin rAF");
  assert.equal(hasActiveSakugaWork(), false, "idle delay timer must not mark frame work active");
  cancelWall();

  // Pause freezes native timers and lets advanceClock step both delay and synced timers deterministically.
  pauseClock();
  try {
    let pausedDelayFired = false;
    let syncedFired = false;
    later(200, () => {
      pausedDelayFired = true;
    });
    laterSynced(150, () => {
      syncedFired = true;
    });
    advanceClock(0.1);
    assert.equal(pausedDelayFired, false);
    assert.equal(syncedFired, false);
    advanceClock(0.06);
    assert.equal(syncedFired, true);
    assert.equal(pausedDelayFired, false);
    advanceClock(0.06);
    assert.equal(pausedDelayFired, true);
  } finally {
    clearAllFx();
    resumeClock();
  }
  assert.equal(wallFired, false);
});

test("SFX wall defers mounting offscreen previews on initial load and mounts near viewport", async () => {
  resetSakugaTune();
  await screen.viewport(1280, 860);
  await screen.mount(() => <SakugaGalleryApp />);
  await screen.advanceFrames(3);

  assert.equal(
    (await screen.nodes("button", "SFX don")).length,
    0,
    "offscreen SFX chips should not mount on frame 1",
  );

  // Scrolling near the SFX section mounts the chips before reaching the bottom.
  const scroll = await screen.byRole("scroll");
  const tooltip = screen.rect(await screen.byText("Tooltip"));
  assert.ok(tooltip);
  await fire.wheel(scroll, 0, tooltip.y - 360);
  await screen.advanceFrames(3);
  assert.equal(
    (await screen.nodes("button", "SFX don")).length,
    1,
    "SFX wall should mount once scrolled near the viewport",
  );
});

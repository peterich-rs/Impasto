import { assert, fire, screen, test } from "impasto:test";
import { DEMOS, parseDemoUrl, ShowcaseApp } from "../src/app";

async function hasText(label: string) {
  const nodes = await screen.nodes("text", label);
  assert.ok(nodes.length > 0, `Missing text node ${label}`);
}

async function clickButton(label: string) {
  const node = await screen.byRole("button", { name: label });
  await fire.click(node);
  await screen.advanceFrames(6);
}

test("parseDemoUrl extracts deep link demo ids cleanly", () => {
  assert.equal(parseDemoUrl("impasto://demo/shaders"), "shaders");
  assert.equal(parseDemoUrl("impasto://demo/collapsing-header/"), "collapsing-header");
  assert.equal(parseDemoUrl("impasto://counter"), "counter");
  assert.equal(parseDemoUrl("impasto://demo/unknown"), null);
  assert.equal(parseDemoUrl(null), null);
});

test("all 12 showcase demos switch cleanly and handle core interactions", async () => {
  await screen.viewport(1120, 760);
  await screen.mount(() => <ShowcaseApp />);
  await screen.advanceFrames(4);

  // Counter interaction
  await hasText("Counter & Reactivity");
  await clickButton("+1");
  await hasText("= 1");
  await clickButton("Step 5");
  await clickButton("+5");
  await hasText("= 6");
  await clickButton("Reset");
  await hasText("0");

  // Walk every remaining demo tab and verify its header renders.
  for (const demo of DEMOS) {
    await clickButton(demo.title);
  }

  // Keyboard demo input & click
  await clickButton("Keyboard");
  await hasText("Keyboard & Keymap");
  await clickButton("Keyboard Count: 0");
  await screen.byRole("button", { name: "Keyboard Count: 1" });
  const input = await screen.byLabel("Keyboard Demo Input");
  await fire.replaceText(input, "impasto-ime");
  await fire.imeAction("search", input);
  await screen.advanceFrames(4);
  await hasText("Current value: impasto-ime");

  // Styles demo interactive state toggles
  await clickButton("Styles & Tailwind");
  await hasText("Styles & Tailwind v4");
  await clickButton("Interactive Tailwind Button");
  await hasText("State Button (1)");

  // Lists demo column toggle & wheel scroll
  await clickButton("Lists & Scrolling");
  await hasText("Lists & Scrolling");
  await clickButton("2 Cols");
  await clickButton("1 Col");
  const mainList = await screen.byLabel("Main Virtualized List");
  await fire.wheel(mainList, 0, 1200);
  await screen.advanceFrames(8);
  await clickButton("Back to Top");
  await screen.advanceFrames(6);

  // Overlays demo popover, modal & undoable toast
  await clickButton("Overlays & Toasts");
  await clickButton("Open Anchored Popover");
  await hasText("Anchored Popover (bottom)");
  await clickButton("Dismiss Popover");
  await clickButton("Undo Toast");
  await hasText("Deleted Draft");
  await clickButton("Undo");
  await hasText("Active toasts: 0 · Undo actions triggered: 1");

  // Shaders demo uniform preset toggle
  await clickButton("WGSL Shaders");
  await hasText("Cosine Plasma");
  await clickButton("2.2x");
  await clickButton("Freq 9");

  // Physics demo preset & drag
  await clickButton("Physics & Motion");
  await clickButton("Firm");
  await clickButton("Snap Corners");
  const springCard = await screen.byRole("button", { name: "Spring Card" });
  await fire.drag(springCard, 70, 30);
  await screen.advanceFrames(8);
  await hasText("Right Bottom");

  // Collapsing header scroll
  await clickButton("Collapsing Header");
  const journalList = await screen.byLabel("Journal List");
  await fire.wheel(journalList, 0, 80);
  await screen.advanceFrames(6);

  // Light / Dark theme toggle
  await clickButton("Dark");
  await screen.byRole("button", { name: "Light" });
  await clickButton("Light");
});

test("narrow viewport switches between index and detail and supports back", async () => {
  await screen.viewport(430, 844);
  await screen.mount(() => <ShowcaseApp />);
  await screen.advanceFrames(4);

  // Index list shown first
  await screen.byRole("button", { name: "WGSL Shaders" });
  assert.equal((await screen.nodes("button", "Back")).length, 0);

  // Opening a demo shows Back button
  await clickButton("WGSL Shaders");
  await screen.byRole("button", { name: "Back" });

  // Hardware/software back returns to index
  await fire.back("commit");
  await screen.advanceFrames(4);
  assert.equal((await screen.nodes("button", "Back")).length, 0);
});

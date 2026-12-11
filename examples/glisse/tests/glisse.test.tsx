import { assert, fire, screen, test } from "impasto:test";
import { GlisseShowcaseApp } from "../src/app";

test("Glisse showcase switches wallpapers, themes, island morphology, material tiers, and overlays", async () => {
  await screen.viewport(1240, 820);
  await screen.mount(() => <GlisseShowcaseApp />);
  await screen.advanceFrames(6);

  await screen.byText("Glisse Liquid Glass");
  await screen.byText("Clear Optical Glass");
  await screen.byText("Separated Dark Glass");

  // Switch wallpaper and toggle Dark -> Light -> Dark
  await fire.click(await screen.byRole("radio", { name: "Sonoma" }));
  await fire.click(await screen.byRole("button", { name: "Light" }));
  await screen.advanceFrames(4);
  await screen.byRole("button", { name: "Dark" });
  await fire.click(await screen.byRole("button", { name: "Dark" }));
  await screen.advanceFrames(4);

  // Switch Dynamic Island morphology tiles and 4-state material tier
  await fire.click(await screen.byRole("radio", { name: "Pill" }));
  await fire.click(await screen.byRole("radio", { name: "Material 14–15" }));
  await fire.click(await screen.byRole("radio", { name: "Liquid 26+" }));
  await screen.advanceFrames(6);

  // Switch sidebar filter sections
  await fire.click(await screen.byRole("button", { name: "Controls & Feedback" }));
  await screen.advanceFrames(4);
  await screen.byRole("switch", { name: "Wi-Fi" });

  await fire.click(await screen.byRole("button", { name: "Aurora & Overlays" }));
  await screen.advanceFrames(4);

  // Open and close Dialog
  await fire.click(await screen.byRole("button", { name: "Open Dialog" }));
  await screen.advanceFrames(8);
  await screen.byText("Liquid Glass Alert");
  await fire.click(await screen.byRole("button", { name: "Confirm" }));
  await screen.advanceFrames(10);
  await screen.byText("Status: Dialog Confirmed");

  // Open and close Modal
  await fire.click(await screen.byRole("button", { name: "Open Modal" }));
  await screen.advanceFrames(8);
  await screen.byText("Glass Settings");
  await fire.click(await screen.byRole("button", { name: "Done" }));
  await screen.advanceFrames(10);

  // Open and close Sheet
  await fire.click(await screen.byRole("button", { name: "Open Sheet" }));
  await screen.advanceFrames(10);
  await screen.byText("Liquid Glass Sheet");
  await fire.click(await screen.byRole("button", { name: "Close" }));
  await screen.advanceFrames(24);
  assert.equal((await screen.nodes("text", "Liquid Glass Sheet")).length, 0);
});

import { assert, fire, screen, test } from "impasto:test";
import { Studio } from "../src/studio/app";

test("Studio selects a material, resumes playback and pauses when dragged", async () => {
  await screen.viewport(960, 540);
  await screen.mount(Studio);
  await screen.advanceFrames(2);
  await screen.byText("Vermilion");

  const press = async (name: string) => {
    await fire.click(await screen.byRole("button", { name }));
    await screen.advanceFrames(2);
  };
  await press("Ultramarine");
  await screen.byText("Ultramarine");
  await screen.byText("MATERIAL    02   /   03");
  await press("Play");
  await screen.byText("Pause");
  await fire.drag(await screen.byLabel("Rotate sculpture"), 80, 30);
  await screen.advanceFrames(4);
  await screen.byText("Play");
  await press("Orchid");
  await screen.byText("Orchid");
  assert.equal((await screen.nodes("text", "Ultramarine")).length, 0);
});

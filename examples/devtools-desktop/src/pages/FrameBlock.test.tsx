import { View } from "impasto";
import { assert, fire, screen, test } from "impasto:test";

import type { NavigationIntent } from "../state/navigation";
import { FrameBlock } from "./FrameBlock";

test("frame blocks link each node and let global hooks open the script tab", async () => {
  const intents: NavigationIntent[] = [];
  let tab = "breakdown";
  await screen.mount(() => (
    <View class="flex-col" style={{ width: 350 }}>
      <FrameBlock
        row={{ name: "platform_view_present", detail: "A removed view", nodeId: "10", secondaryNodeId: "12" }}
        frameId="42"
        navigate={intent => intents.push(intent)}
        showScript={() => {
          tab = "js";
        }}
      />
      <FrameBlock
        row={{ name: "global_frame_hook", detail: "" }}
        frameId="42"
        navigate={intent => intents.push(intent)}
        showScript={() => {
          tab = "js";
        }}
      />
    </View>
  ));
  await fire.click(await screen.byRole("button", { name: "Blocking view" }));
  await fire.click(await screen.byRole("button", { name: "Related motion" }));
  assert.deepEqual(intents, [
    { kind: "view", nodeId: "10", highlight: true, fromFrameId: "42" },
    { kind: "view", nodeId: "12", highlight: true, fromFrameId: "42" },
  ]);
  await fire.click(await screen.byRole("button", { name: "JS & reactive" }));
  assert.equal(tab, "js");
});

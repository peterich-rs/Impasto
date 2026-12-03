import * as scene from "scene";

const root = scene.createElement("view");
scene.patchStyle(root, { backgroundColor: "#ffffff" });
const browser = scene.createElement("view");
scene.patchStyle(browser, { width: 160, height: 120 });
scene.setPlatformView(browser, "web");
scene.append(root, browser);
const overlay = scene.createElement("view");
scene.patchStyle(overlay, {
  position: "absolute", left: 0, top: 0, width: 64, height: 120,
  backgroundColor: "#ff000080",
});
scene.onClick(overlay, () => {});
scene.append(root, overlay);

import * as scene from "scene";

const root = scene.createElement("view");
scene.patchStyle(root, { width: "100%", height: "100%", backgroundColor: "#ffffff" });

// 1. Partial top-left clipped 4-quadrant WebView (200x200 shifted to -100,-100 inside 100x100 clip).
const quadClip = scene.createElement("view");
scene.patchStyle(quadClip, {
  position: "absolute", left: 0, top: 0, width: 100, height: 100, overflow: "clip",
});
const quadWeb = scene.createElement("view");
scene.patchStyle(quadWeb, {
  position: "absolute", left: -100, top: -100, width: 200, height: 200,
});
scene.setPlatformView(quadWeb, "webQuad");
scene.append(quadClip, quadWeb);
scene.append(root, quadClip);

// 2. Rounded corner clipped WebView over clickable magenta background.
const roundWrap = scene.createElement("view");
scene.patchStyle(roundWrap, {
  position: "absolute", left: 0, top: 110, width: 140, height: 140,
});
const roundBg = scene.createElement("view");
scene.patchStyle(roundBg, {
  position: "absolute", left: 0, top: 0, width: 140, height: 140, backgroundColor: "#ff00ff",
});
scene.onClick(roundBg, () => {
  scene.patchStyle(roundBg, { backgroundColor: "#00ffff" });
});
scene.append(roundWrap, roundBg);

const roundClip = scene.createElement("view");
scene.patchStyle(roundClip, {
  width: 140, height: 140, borderRadius: 48, overflow: "clip",
});
const roundWeb = scene.createElement("view");
scene.patchStyle(roundWeb, { width: 140, height: 140 });
scene.setPlatformView(roundWeb, "webRound");
scene.append(roundClip, roundWeb);
scene.append(roundWrap, roundClip);
scene.append(root, roundWrap);

// 3. Transformed + translucent WebView (scale 0.75, opacity 0.5 at 200,10).
const xformWeb = scene.createElement("view");
scene.patchStyle(xformWeb, {
  position: "absolute", left: 200, top: 10, width: 120, height: 120, opacity: 0.5, scale: 0.75,
});
scene.setPlatformView(xformWeb, "webXform");
scene.append(root, xformWeb);

// 4. Interactive WebView inside scrollable Impasto container + focusable Impasto field + cover toggle.
const scrollHost = scene.createElement("scroll");
scene.patchStyle(scrollHost, {
  position: "absolute", left: 0, top: 270, width: 180, height: 160,
});
const mainWeb = scene.createElement("view");
scene.patchStyle(mainWeb, { width: 180, height: 260 });
scene.setPlatformView(mainWeb, "webMain");
scene.append(scrollHost, mainWeb);
scene.append(root, scrollHost);

const impastoField = scene.createElement("view");
scene.patchStyle(impastoField, {
  position: "absolute", left: 190, top: 270, width: 150, height: 48, backgroundColor: "#333333",
});
scene.setFocusable(impastoField, true);
scene.setProp(impastoField, "onFocus", () => {
  scene.patchStyle(impastoField, { backgroundColor: "#00ff00" });
  scene.setImeConfig(0, 1);
  scene.setImeState("hello", 5, 5, -1, -1, 190, 270, 150, 48);
});
scene.setProp(impastoField, "onBlur", () => {
  scene.patchStyle(impastoField, { backgroundColor: "#333333" });
  scene.setImeState(null);
});
scene.onClick(impastoField, () => {
  scene.focus(impastoField);
});
scene.append(root, impastoField);

const coverScrim = scene.createElement("view");
scene.patchStyle(coverScrim, {
  position: "absolute", left: 0, top: 270, width: 180, height: 160, backgroundColor: "#00000099",
});
scene.onClick(coverScrim, () => {});
let covered = false;

const coverBtn = scene.createElement("view");
scene.patchStyle(coverBtn, {
  position: "absolute", left: 190, top: 330, width: 150, height: 48, backgroundColor: "#444444",
});
scene.onClick(coverBtn, () => {
  covered = !covered;
  if (covered) scene.append(root, coverScrim);
  else scene.remove(coverScrim);
});
scene.append(root, coverBtn);

const delayedCoverBtn = scene.createElement("view");
scene.patchStyle(delayedCoverBtn, {
  position: "absolute", left: 190, top: 386, width: 150, height: 44, backgroundColor: "#666666",
});
scene.onClick(delayedCoverBtn, () => {
  setTimeout(() => {
    if (!covered) {
      covered = true;
      scene.append(root, coverScrim);
    }
  }, 250);
});
scene.append(root, delayedCoverBtn);

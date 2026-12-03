import * as scene from "scene";

const root = scene.createElement("view");
scene.patchStyle(root, { width: "100%", height: "100%", padding: 24, justifyContent: "space-between", backgroundColor: "#10141c" });

const status = scene.createElement("text", {
  value: "metrics:0:0:0",
  style: { fontSize: 16, color: "#ffffff" },
});
const field = scene.createElement("text", {
  value: "note",
  style: { fontSize: 18, color: "#ffffff", height: 48 },
});
scene.append(root, status);
scene.append(root, field);
scene.setFocusable(field, true);

function publishMetrics(m) {
  const label = `metrics:${Math.round(m.height)}:${Math.round(m.viewInsets.bottom)}:0`;
  scene.setText(status, label);
  scene.setSemantics(status, 2, label);
}

publishMetrics(scene.windowMetrics());
scene.onWindowMetrics(publishMetrics);

function syncField(text, start, end) {
  scene.setSemantics(field, 6, "Resize field", text, -1, start, end, 0, 1, 0, "");
  scene.setImeConfig(0, 1);
  scene.setImeState(text, start, end, -1, -1, 0, 0, 120, 32);
}

scene.onTextReplaced(field, syncField);
function focusField() {
  scene.focus(field);
  syncField("note", 4, 4);
}
scene.onClick(root, focusField);
scene.onClick(field, focusField);

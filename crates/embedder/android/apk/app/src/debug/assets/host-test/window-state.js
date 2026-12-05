import { Text, effect, mount, onBackGesture, setBackEnabled, windowMetrics } from "impasto";
import {
  addEventListener,
  getWindowState,
  setRestorationState,
  setWindowState,
} from "@impasto/app-state/native";

const refresh = () => setRestorationState("shared", getWindowState("selection"));
refresh();
addEventListener("windowState", refresh);
setBackEnabled(true);
onBackGesture(phase => {
  if (phase === "commit") {
    setWindowState("selection", String(Number(getWindowState("selection")) + 1));
  }
});
mount(() => {
  effect(() => {
    const { width } = windowMetrics();
    if (width > 0) setRestorationState("width", String(width));
  });
  return Text({ value: "Window state", style: { fontSize: 16, color: "#ffffff" } });
});

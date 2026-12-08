import { Text, effect, mount, onBackGesture, setBackEnabled, windowMetrics } from "impasto";
import { getRestorationState, setRestorationState } from "@impasto/app-state/native";
import { Linking } from "@impasto/linking/native";

setRestorationState("starts", String(Number(getRestorationState("starts")) + 1));
setRestorationState("initialUrl", Linking.getInitialURL());
onBackGesture((phase, value) => {
  setRestorationState("gesture", phase === "progress" ? `${phase}:${value}` : phase);
  if (phase === "commit") setBackEnabled(false);
});
setBackEnabled(true);

mount(() => {
  const label = Text({ value: "Android task", style: { fontSize: 18, color: "#ffffff" } });
  effect(() => {
    const metrics = windowMetrics();
    if (metrics.width > 0 && metrics.refreshRate > 0) {
      setRestorationState("refreshRate", String(metrics.refreshRate));
      const features = metrics.displayFeatures?.map(feature => feature.posture ?? feature.type);
      label.setText(`Android task ${Math.round(metrics.refreshRate)} Hz ${features?.join(",") || "no features"}`);
    }
  });
  return label;
});

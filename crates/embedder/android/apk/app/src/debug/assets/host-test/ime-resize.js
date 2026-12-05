import { Input, Text, View, computed, mount, windowMetrics } from "impasto";

mount(() => {
  let field;
  const label = computed(() => {
    const metrics = windowMetrics();
    return `metrics:${Math.round(metrics.height)}:${Math.round(metrics.viewInsets.bottom)}:0`;
  });
  return View({
    style: {
      width: "100%", height: "100%", padding: 24,
      justifyContent: "space-between", backgroundColor: "#10141c",
    },
    onClick: () => field.focus(),
    children: [
      Text({
        get value() { return label(); },
        style: { fontSize: 16, color: "#ffffff" },
      }),
      Input({
        ref: node => { field = node; },
        value: "note",
        style: { fontSize: 18, color: "#ffffff", height: 48 },
        accessibilityLabel: "Resize field",
      }),
    ],
  });
});

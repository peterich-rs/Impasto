import { PlatformView, View, mount } from "impasto";

mount(() => View({
  style: { backgroundColor: "#ffffff" },
  children: [
    PlatformView({ kind: "web", style: { width: 160, height: 120 } }),
    View({
      style: {
        position: "absolute", left: 0, top: 0, width: 64, height: 120,
        backgroundColor: "#ff000080",
      },
      onClick() {},
    }),
  ],
}));

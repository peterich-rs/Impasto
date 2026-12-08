import { Image, PlatformView, View, mount } from "impasto";

mount(() => View({
  children: [
    PlatformView({ kind: "edit", style: { width: 128, height: 48 } }),
    Image({ source: { uri: "external:camera", width: 64, height: 64 } }),
  ],
}));

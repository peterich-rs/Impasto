import { Input, PlatformView, Scroll, View, mount, signal } from "impasto";

mount(() => {
  const roundColor = signal("#ff00ff");
  const covered = signal(false);

  return View({
    style: { width: "100%", height: "100%", backgroundColor: "#ffffff" },
    children: [
      // The top-left clip exposes one quadrant of a WebView shifted by (-100, -100).
      View({
        style: { position: "absolute", left: 0, top: 0, width: 100, height: 100, overflow: "hidden" },
        children: PlatformView({
          kind: "webQuad",
          style: { position: "absolute", left: -100, top: -100, width: 200, height: 200 },
        }),
      }),
      // The rounded clip leaves the clickable background exposed at the corners.
      View({
        style: { position: "absolute", left: 0, top: 110, width: 140, height: 140 },
        children: [
          View({
            get style() {
              return { position: "absolute", left: 0, top: 0, width: 140, height: 140, backgroundColor: roundColor() };
            },
            onClick: () => roundColor.set("#00ffff"),
          }),
          View({
            style: { width: 140, height: 140, borderRadius: 48, overflow: "hidden" },
            children: PlatformView({ kind: "webRound", style: { width: 140, height: 140 } }),
          }),
        ],
      }),
      PlatformView({
        kind: "webXform",
        style: { position: "absolute", left: 200, top: 10, width: 120, height: 120, opacity: 0.5, scale: 0.75 },
      }),
      Scroll({
        style: { position: "absolute", left: 0, top: 270, width: 180, height: 160 },
        children: PlatformView({ kind: "webMain", style: { width: 180, height: 260 } }),
      }),
      Input({
        value: "hello",
        style: {
          position: "absolute", left: 190, top: 270, width: 150, height: 48,
          backgroundColor: "#333333", color: "transparent",
        },
        focusStyle: { backgroundColor: "#00ff00" },
      }),
      View({
        style: { position: "absolute", left: 190, top: 330, width: 150, height: 48, backgroundColor: "#444444" },
        onClick: () => covered.update(value => !value),
      }),
      View({
        style: { position: "absolute", left: 190, top: 386, width: 150, height: 44, backgroundColor: "#666666" },
        onClick: () => setTimeout(() => covered.set(true), 250),
      }),
      () => covered() ? View({
        style: { position: "absolute", left: 0, top: 270, width: 180, height: 160, backgroundColor: "#00000099" },
        onClick() {},
      }) : null,
    ],
  });
});

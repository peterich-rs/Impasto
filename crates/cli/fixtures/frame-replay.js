import { Canvas, Input, Scroll, Text, View, cleanup, focused, mount, signal } from "impasto";

const text = (value, fontSize = 16) => Text({ value, style: { fontSize, color: "#FFFFFF" } });
const button = (label, onClick) => View({
  style: { height: 48, flexShrink: 0 },
  role: "button",
  accessibilityLabel: label,
  onClick,
  children: text(label),
});
const labels = ["你好", "こんにちは", "안녕하세요", "Grüße", "مرحبا", "नमस्ते", "👩‍🚀"];

mount(() => {
  const detail = signal(false);
  const dialog = signal(false);
  const detailTitle = signal("Detail");
  const versionLabel = signal("Version 0");
  let visits = 0;
  let data = 137;
  let version = 0;
  const timer = setInterval(() => {
    data = (Math.imul(data, 1664525) + 1013904223) >>> 0;
    versionLabel.set(`Version ${++version} · ${data % 10000}`);
  }, 200);
  cleanup(() => clearInterval(timer));

  return View({
    style: { width: "100%", height: "100%", backgroundColor: "#101722" },
    children: [
      View({
        get style() { return { flex: 1, minHeight: 0, display: detail() ? "none" : "flex" }; },
        children: [
          text("Frame replay", 34),
          button("Open detail", () => {
            detail.set(true);
            Promise.resolve().then(() => detailTitle.set(`Detail ${++visits}`));
          }),
          Scroll({
            axis: "vertical",
            style: { flex: 1, minHeight: 0 },
            children: View({
              style: { flexShrink: 0 },
              children: Array.from({ length: 120 }, (_, index) => Text({
                value: `Row ${index} · ${labels[index % labels.length]}`,
                style: { height: 36, flexShrink: 0, fontSize: 16, color: "#FFFFFF" },
              })),
            }),
          }),
          Text({ get value() { return versionLabel(); }, style: { fontSize: 16, color: "#FFFFFF" } }),
        ],
      }),
      View({
        get style() { return { flex: 1, display: detail() ? "flex" : "none" }; },
        children: [
          Text({ get value() { return detailTitle(); }, style: { fontSize: 42, color: "#FFFFFF" } }),
          button("Back", () => {
            focused()?.blur();
            detail.set(false);
          }),
          button("Show dialog", () => dialog.set(true)),
          Input({
            placeholder: "Edit text",
            accessibilityLabel: "Replay editor",
            style: { height: 48, flexShrink: 0, fontSize: 16, color: "#FFFFFF" },
          }),
          Canvas({
            style: { height: 80 },
            deferWhenOffscreen: true,
            draw(ctx) {
              ctx.fillStyle = "#24A884";
              ctx.fillRect(4, 4, 76, 48);
              ctx.fillStyle = "#FFFFFF";
              ctx.fillText("Canvas", 16, 28);
            },
          }),
          View({
            get style() { return { display: dialog() ? "flex" : "none" }; },
            children: button("Close dialog", () => dialog.set(false)),
          }),
        ],
      }),
    ],
  });
});

import { Text, mount, onBackGesture, setBackEnabled } from "impasto";

mount(() => Text({ value: "Back fallback", style: { fontSize: 18, color: "#ffffff" } }));
onBackGesture(phase => phase !== "commit");
setBackEnabled(true);

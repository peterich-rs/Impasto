import { Input, View, mount } from "impasto";

let field;
mount(() => View({
  style: { padding: 24 },
  children: Input({
    ref: node => { field = node; },
    value: "draft",
    style: { fontSize: 18, color: "#ffffff" },
    accessibilityLabel: "Inspection note",
  }),
}));
field.focus();

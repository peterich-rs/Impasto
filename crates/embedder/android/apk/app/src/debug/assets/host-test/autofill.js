import { Input, View, mount } from "impasto";
import { setRestorationState } from "@impasto/app-state/native";

let field;
mount(() => View({
  children: Input({
    ref: node => { field = node; },
    style: { width: 128, height: 48 },
    accessibilityLabel: "Test password",
    secure: true,
    autofill: "password",
    onChange: value => {
      setRestorationState("filled", value === "Android fill 😀" ? "yes" : "unexpected");
    },
  }),
}));
field.focus();

import { mount } from "impasto";
import * as Clipboard from "@impasto/clipboard";
import * as Haptics from "@impasto/haptics";
import {
  setSakugaClipboardWriter,
  setSakugaHapticHandler,
} from "@impasto/sakuga";
import { SakugaGalleryApp } from "./app.tsx";

setSakugaClipboardWriter((text) => {
  try {
    Clipboard.setString(text);
  } catch {
    // Headless or unsupported platform
  }
});

setSakugaHapticHandler((kind) => {
  try {
    void Haptics.impact(kind);
  } catch {
    // Headless or unsupported platform
  }
});

mount(() => <SakugaGalleryApp />);

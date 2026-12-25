import { mount } from "impasto";
import { getInitialURL } from "@impasto/linking";
import { BenchApp } from "./ios/app";

declare const __IMPASTO_STARTUP_STALL_MS__: number | undefined;

const startupStallMs =
  typeof __IMPASTO_STARTUP_STALL_MS__ === "number" ? __IMPASTO_STARTUP_STALL_MS__ : 0;

if (startupStallMs > 0) {
  const end = Date.now() + startupStallMs;
  while (Date.now() < end) {
    // Intentional startup stall for negative regression gate checks (`jank.py --stall`).
  }
}

let launchUrl: string | null = null;
try {
  launchUrl = getInitialURL() ?? null;
} catch {
  launchUrl = null;
}

mount(() => <BenchApp launchUrl={launchUrl} />);

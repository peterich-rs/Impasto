import { registerTopLayer } from "impasto";
import { DevtoolsLayer } from "./layer.tsx";
import { store } from "./store.ts";

export type DevtoolsHandle = {
  readonly available: boolean;
  uninstall(): void;
};

export function installDevtools(options: { launcher?: boolean } = {}): DevtoolsHandle {
  if (!store.available()) return { available: false, uninstall() {} };
  return { available: true, uninstall: registerTopLayer(() => DevtoolsLayer(options)) };
}

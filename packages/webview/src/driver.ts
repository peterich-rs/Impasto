import { create, isWebviewHostAvailable } from "@impasto/webview/native";
let createResource = create;
export function installDriver(driver: typeof create): () => void {
  if (isWebviewHostAvailable() || createResource !== create)
    throw new Error("A WebView mock requires an unbound test host");
  const prior = createResource;
  createResource = driver;
  return () => {
    if (createResource === driver) createResource = prior;
  };
}
export function openResource(...args: Parameters<typeof create>) {
  return createResource(...args);
}

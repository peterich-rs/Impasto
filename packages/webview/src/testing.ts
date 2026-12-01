import { installDriver } from "./driver";
import type { WebViewEvent } from "./types";

export function mockWebView() {
  const urls: string[] = [];
  const decisions: { id: number; allow: boolean }[] = [];
  const listeners = new Set<ReadableStreamDefaultController<WebViewEvent>>();
  let closed = 0;
  const restore = installDriver(async () => ({
    viewKind: () => "impasto.webview.mock",
    bridgeAvailable: () => false,
    close: () => {
      closed++;
    },
    async loadUrl(url) {
      urls.push(url);
    },
    async loadHtml() {},
    async evaluateJs() {
      return "null";
    },
    async postMessage() {},
    async goBack() {},
    async goForward() {},
    async reload() {},
    async stopLoading() {},
    async setNavigationDecisions() {},
    async decideNavigation(id, allow) {
      decisions.push({ id, allow });
    },
    watchEvents(signal?: AbortSignal) {
      return new ReadableStream({
        start(controller) {
          listeners.add(controller);
          signal?.addEventListener(
            "abort",
            () => {
              listeners.delete(controller);
              controller.close();
            },
            { once: true },
          );
        },
      });
    },
  }));
  return {
    urls,
    decisions,
    get closed() {
      return closed;
    },
    emit(event: WebViewEvent) {
      for (const listener of listeners) listener.enqueue(event);
    },
    restore,
  };
}

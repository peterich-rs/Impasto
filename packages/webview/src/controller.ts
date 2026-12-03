import { openResource } from "./driver";
import type { WebViewController, WebViewEvent, WebViewOptions } from "./types";

export function createWebViewController(
  options: WebViewOptions = {},
): WebViewController {
  const cancel = new AbortController();
  const listeners = new Set<(event: WebViewEvent) => void>();
  const emit = (event: WebViewEvent) => {
    for (const listener of listeners) listener(event);
  };
  const resource = openResource({
    allowedOrigins: options.allowedOrigins ?? [],
    mainFrameOnlyBridge: options.mainFrameOnlyBridge,
    navigationRules: options.navigationRules ?? [],
    navigationTimeoutMs: options.navigationTimeoutMs,
    navigationTimeoutPolicy: options.navigationTimeoutPolicy,
    javascriptEnabled: options.javaScriptEnabled,
    userAgent: options.userAgent,
    incognito: options.incognito,
    androidComposition: options.androidComposition,
    asyncNavigationDecisions: !!options.onShouldStartLoad,
  });
  let version = 0;
  let navigationHandler = options.onShouldStartLoad;
  const ready = resource.then((handle) => {
    if (cancel.signal.aborted) throw new Error("WebView closed");
    const reader = handle.watchEvents(cancel.signal).getReader();
    void (async () => {
      try {
        while (!cancel.signal.aborted) {
          const { done, value } = await reader.read();
          if (done) break;
          if (
            value.kind === "navigationDecisionRequested" &&
            value.decisionId != null &&
            value.url
          ) {
            const id = value.decisionId;
            const req = {
              url: value.url,
              isRedirect: value.isRedirect ?? false,
            };
            void Promise.resolve()
              .then(() => navigationHandler?.(req) ?? true)
              .catch(() => false)
              .then((allow) => {
                if (!cancel.signal.aborted)
                  return handle.decideNavigation(id, allow);
              })
              .catch((error) =>
                emit({ kind: "error", message: String(error) }),
              );
          }
          emit(value);
        }
      } catch (error) {
        if (!cancel.signal.aborted)
          emit({ kind: "error", message: String(error) });
      } finally {
        reader.releaseLock();
      }
    })();
    return {
      kind: handle.viewKind(),
      bridgeAvailable: handle.bridgeAvailable(),
    };
  });
  return {
    ready,
    async loadUrl(url, headers = {}) {
      const request = ++version;
      const handle = await resource;
      if (navigationHandler && !(await navigationHandler({ url }))) return;
      if (request === version && !cancel.signal.aborted) {
        await handle.loadUrl(
          url,
          Object.entries(headers).map(([name, value]) => ({ name, value })),
        );
      }
    },
    async loadHtml(html, baseUrl) {
      version++;
      await (await resource).loadHtml(html, baseUrl);
    },
    async evaluateJs(script) {
      return (await resource).evaluateJs(script);
    },
    async postMessage(payload, targetOrigin) {
      await (await resource).postMessage(payload, targetOrigin);
    },
    async goBack() {
      version++;
      await (await resource).goBack();
    },
    async goForward() {
      version++;
      await (await resource).goForward();
    },
    async reload() {
      version++;
      await (await resource).reload();
    },
    async stopLoading() {
      version++;
      await (await resource).stopLoading();
    },
    async setNavigationHandler(next) {
      const enabled = !!navigationHandler;
      navigationHandler = next ?? options.onShouldStartLoad;
      if (enabled !== !!navigationHandler)
        await (await resource).setNavigationDecisions(!!navigationHandler);
    },
    listen(fn) {
      listeners.add(fn);
      return () => listeners.delete(fn);
    },
    close() {
      if (cancel.signal.aborted) return;
      version++;
      cancel.abort();
      listeners.clear();
      void resource.then(
        (handle) => handle.close(),
        () => {},
      );
    },
  };
}

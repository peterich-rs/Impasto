import { effect, PlatformView, signal, split, untracked } from "impasto";
import { createWebViewController } from "./controller";
import type { WebViewController, WebViewProps } from "./types";
export { createWebViewController } from "./controller";
export { clearData, getCookies, setCookie } from "@impasto/webview/native";
export type * from "./types";

const WEBVIEW_KEYS = [
  "allowedOrigins",
  "mainFrameOnlyBridge",
  "navigationRules",
  "navigationTimeoutMs",
  "navigationTimeoutPolicy",
  "javaScriptEnabled",
  "userAgent",
  "incognito",
  "androidComposition",
  "onShouldStartLoad",
  "controller",
  "source",
  "onLoadStart",
  "onLoadEnd",
  "onError",
  "onProgress",
  "onMessage",
  "onNavigationStateChange",
  "onIntercept",
] as const;

export function WebView(props: WebViewProps) {
  const [own, viewProps] = split(props, WEBVIEW_KEYS);
  const kind = signal("");
  const active = signal<WebViewController | undefined>(undefined);
  effect(() => {
    const supplied = own.controller;
    const controller = supplied ?? untracked(() => createWebViewController(own));
    let alive = true;
    const error = (value: unknown) => {
      if (alive) own.onError?.({ message: String(value) });
    };
    const stop = controller.listen((e) => {
      switch (e.kind) {
        case "loadStart":
          own.onLoadStart?.({ url: e.url ?? "" });
          break;
        case "loadEnd":
          own.onLoadEnd?.({ url: e.url ?? "" });
          break;
        case "intercept":
          own.onIntercept?.({ url: e.url ?? "" });
          break;
        case "error":
          error(e.message);
          break;
        case "progress":
          own.onProgress?.(e.progress ?? 0);
          break;
        case "message":
          own.onMessage?.({ data: e.data ?? "", origin: e.origin ?? "" });
          break;
        case "navigationStateChange":
          own.onNavigationStateChange?.({
            url: e.url ?? "",
            canGoBack: !!e.canGoBack,
            canGoForward: !!e.canGoForward,
          });
          break;
      }
    });
    void controller.ready.then((value) => {
      if (alive) kind.set(value.kind);
    }, error);
    active.set(controller);
    return () => {
      alive = false;
      stop();
      if (!supplied) controller.close();
      kind.set("");
    };
  });
  effect(() => {
    const controller = active();
    const handler = own.onShouldStartLoad;
    if (!controller || !handler) return;
    void controller
      .setNavigationHandler(handler)
      .catch((error) => own.onError?.({ message: String(error) }));
    return () => {
      void controller.setNavigationHandler(undefined).catch(() => {});
    };
  });
  effect(() => {
    const controller = active();
    const source = own.source;
    if (controller && source)
      void (
        "url" in source
          ? controller.loadUrl(source.url, source.headers)
          : controller.loadHtml(source.html, source.baseUrl)
      ).catch((error) => own.onError?.({ message: String(error) }));
  });
  return <PlatformView {...viewProps} kind={kind()} />;
}

import {
  createRenderEffect,
  createSignal,
  createTrackedEffect,
} from "solid-js";
import { PlatformView } from "@impasto/solid-ui";
import { createWebViewController } from "./controller";
import type { WebViewController, WebViewProps } from "./types";
export { createWebViewController } from "./controller";
export { clearData, getCookies, setCookie } from "@impasto/webview/native";
export type * from "./types";

export function WebView(props: WebViewProps) {
  const [kind, setKind] = createSignal("");
  const [active, setActive] = createSignal<WebViewController>();
  createRenderEffect(
    () => props.controller,
    (supplied) => {
      const controller = supplied ?? createWebViewController(props);
      let alive = true;
      const error = (value: unknown) => {
        if (alive) props.onError?.({ message: String(value) });
      };
      const stop = controller.listen((e) => {
        switch (e.kind) {
          case "loadStart":
            props.onLoadStart?.({ url: e.url ?? "" });
            break;
          case "loadEnd":
            props.onLoadEnd?.({ url: e.url ?? "" });
            break;
          case "intercept":
            props.onIntercept?.({ url: e.url ?? "" });
            break;
          case "error":
            error(e.message);
            break;
          case "progress":
            props.onProgress?.(e.progress ?? 0);
            break;
          case "message":
            props.onMessage?.({ data: e.data ?? "", origin: e.origin ?? "" });
            break;
          case "navigationStateChange":
            props.onNavigationStateChange?.({
              url: e.url ?? "",
              canGoBack: !!e.canGoBack,
              canGoForward: !!e.canGoForward,
            });
            break;
        }
      });
      void controller.ready.then((value) => {
        if (alive) setKind(value.kind);
      }, error);
      setActive(controller);
      return () => {
        alive = false;
        stop();
        if (!supplied) controller.close();
        setKind("");
      };
    },
  );
  createRenderEffect(
    () => [props.controller, props.onShouldStartLoad] as const,
    ([controller, handler]) => {
      if (!controller || !handler) return;
      void controller
        .setNavigationHandler(handler)
        .catch((error) => props.onError?.({ message: String(error) }));
      return () => {
        void controller.setNavigationHandler(undefined).catch(() => {});
      };
    },
  );
  createTrackedEffect(() => {
    const controller = active();
    const source = props.source;
    if (controller && source)
      void (
        "url" in source
          ? controller.loadUrl(source.url, source.headers)
          : controller.loadHtml(source.html, source.baseUrl)
      ).catch((error) => props.onError?.({ message: String(error) }));
  });
  return <PlatformView {...props} kind={kind()} />;
}

import type { WebCookie, WebViewEvent, NavigationRule } from "./types";
export interface WebViewHandle {
  viewKind(): string;
  bridgeAvailable(): boolean;
  close(): void;
  loadUrl(
    url: string,
    headers?: { name: string; value: string }[],
  ): Promise<void>;
  loadHtml(html: string, baseUrl?: string): Promise<void>;
  evaluateJs(script: string): Promise<string>;
  postMessage(payload: string, targetOrigin: string): Promise<void>;
  goBack(): Promise<void>;
  goForward(): Promise<void>;
  reload(): Promise<void>;
  stopLoading(): Promise<void>;
  setNavigationDecisions(enabled: boolean): Promise<void>;
  decideNavigation(id: number, allow: boolean): Promise<void>;
  watchEvents(signal?: AbortSignal): ReadableStream<WebViewEvent>;
}
export interface Options {
  allowedOrigins: string[];
  mainFrameOnlyBridge?: boolean;
  navigationRules: NavigationRule[];
  navigationTimeoutMs?: number;
  navigationTimeoutPolicy?: string;
  javascriptEnabled?: boolean;
  userAgent?: string;
  incognito?: boolean;
  asyncNavigationDecisions?: boolean;
}
export function create(_options: Options): Promise<WebViewHandle> {
  return Promise.reject(new Error("Native WebView unavailable"));
}
export function getCookies(_url: string): Promise<WebCookie[]> {
  return Promise.reject(new Error("Native cookie store unavailable"));
}
export function setCookie(_cookie: WebCookie): Promise<void> {
  return Promise.reject(new Error("Native cookie store unavailable"));
}
export function clearData(_scope: "cookies" | "cache" | "all"): Promise<void> {
  return Promise.reject(new Error("Native website data store unavailable"));
}

export function isWebviewHostAvailable() {
  return false;
}

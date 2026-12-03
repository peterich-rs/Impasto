import type { StyleProps } from "@impasto/solid-renderer";

export type NavigationRequest = { url: string; isRedirect?: boolean };
export type NavigationRule = {
  scheme?: string;
  hostPattern?: string;
  action: "allow" | "cancel" | "intercept";
};
export type WebViewSource =
  | { url: string; headers?: Record<string, string> }
  | { html: string; baseUrl?: string };
export type WebCookie = {
  url: string;
  name: string;
  value: string;
  domain?: string;
  path?: string;
  secure?: boolean;
  httpOnly?: boolean;
};
export interface WebViewOptions {
  allowedOrigins?: string[];
  mainFrameOnlyBridge?: boolean;
  navigationRules?: NavigationRule[];
  navigationTimeoutMs?: number;
  navigationTimeoutPolicy?: "allow" | "cancel";
  javaScriptEnabled?: boolean;
  userAgent?: string;
  incognito?: boolean;
  /** Opt into Android scene compositing on hosts with hardware texture support. */
  androidComposition?: "overlay" | "scene";
  onShouldStartLoad?: (
    request: NavigationRequest,
  ) => boolean | Promise<boolean>;
}
export interface WebViewEvent {
  kind: string;
  url?: string | null;
  progress?: number | null;
  data?: string | null;
  origin?: string | null;
  message?: string | null;
  decisionId?: number | null;
  isRedirect?: boolean | null;
  canGoBack?: boolean | null;
  canGoForward?: boolean | null;
}
export interface WebViewController {
  readonly ready: Promise<{ kind: string; bridgeAvailable: boolean }>;
  loadUrl(url: string, headers?: Record<string, string>): Promise<void>;
  loadHtml(html: string, baseUrl?: string): Promise<void>;
  evaluateJs(script: string): Promise<string>;
  postMessage(payload: string, targetOrigin: string): Promise<void>;
  goBack(): Promise<void>;
  goForward(): Promise<void>;
  reload(): Promise<void>;
  stopLoading(): Promise<void>;
  setNavigationHandler(
    handler: WebViewOptions["onShouldStartLoad"],
  ): Promise<void>;
  listen(fn: (event: WebViewEvent) => void): () => void;
  close(): void;
}
export interface WebViewProps extends WebViewOptions, StyleProps {
  controller?: WebViewController;
  source?: WebViewSource;
  onLoadStart?: (event: { url: string }) => void;
  onLoadEnd?: (event: { url: string }) => void;
  onError?: (event: { message: string }) => void;
  onProgress?: (value: number) => void;
  onMessage?: (event: { data: string; origin: string }) => void;
  onNavigationStateChange?: (state: {
    url: string;
    canGoBack: boolean;
    canGoForward: boolean;
  }) => void;
  onIntercept?: (request: NavigationRequest) => void;
}

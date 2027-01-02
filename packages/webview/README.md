# @impasto/webview

Add `"@impasto/webview" = { path = "<path-to>/packages/webview" }` (or `{ git = "<repo-url>", tag = "<tag>" }`) under `[dependencies]` in the application's `app.toml`. The component mounts a WKWebView on iOS and macOS, or a system WebView on Android. Give it a layout size.

```tsx
import { WebView } from "@impasto/webview";

<WebView
  style={{ flex: 1 }}
  source={{ url: "https://accounts.example.com/login" }}
  allowedOrigins={["https://accounts.example.com"]}
  navigationRules={[{ scheme: "myapp", action: "intercept" }]}
  onIntercept={({ url }) => finishLogin(url)}
  onMessage={({ data, origin }) => receive(data, origin)}
/>
```

`createWebViewController(options)` creates a resource with navigation, script evaluation and messaging methods. Pass it as the component's `controller` to drive that view. Configure creation options on the supplied controller, and call `controller.close()` when its owner finishes. A component that creates its own controller closes it on disposal.

## Messages and navigation

- Configure exact HTTP(S) origins, including non-default ports. An empty `allowedOrigins` disables the page bridge. `window.impastoBridge.postMessage(string)` sends a message, and the native receiver verifies the frame's origin. Only main-frame messages are accepted by default. Android requires the installed WebView provider to support `WEB_MESSAGE_LISTENER`. Check `(await controller.ready).bridgeAvailable` before relying on messaging.
- `controller.postMessage(payload, targetOrigin)` delivers a browser message event to the main page at the specified allowed origin. Android and Apple both check the target origin.
- Navigation rules run in declaration order. Each rule may restrict the scheme and host. A host pattern may be an exact host or a subdomain pattern such as `*.example.com`. The first matching action allows, cancels, or cancels and emits an intercept event.
- `onShouldStartLoad` checks controller-initiated URL loads in JavaScript. Page-initiated asynchronous decisions cover main-frame GET requests. The default timeout is two seconds and cancels the navigation. Android cancels a pending GET and starts a new GET when allowed. Superseded, closed, and timed-out requests ignore late replies.
- Android WebView does not report form POST navigations to `shouldOverrideUrlLoading`. A native navigation rule can only act on requests reported by the platform or URL loads issued by the controller. Use a GET or custom-scheme callback for redirect interception.

## Site data

`getCookies(url)`, `setCookie(cookie)`, and `clearData("cookies" | "cache" | "all")` use the ordinary shared website data store. Android exposes matching cookie names and values through its cookie API. Apple also returns domain, path, secure, and HTTP-only attributes. An incognito session uses an isolated WebKit data store or a dedicated Android WebView profile that is removed on close. Android providers without multiple-profile support reject incognito creation.

## Verification

Run `impasto sync --platform macos` and `impasto test --platform macos` in the plugin directory. On macOS run `swift test --package-path apple/macos` for WebKit tests, and run `tools/macos-composition-test.sh` from the repository root to verify AppKit geometry, layer order, hit testing and focus.

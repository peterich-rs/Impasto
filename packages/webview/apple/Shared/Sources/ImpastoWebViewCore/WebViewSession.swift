import Foundation
import WebKit

package enum InputError: LocalizedError {
  case invalid(String)
  package var errorDescription: String? {
    switch self {
    case .invalid(let message): return message
    }
  }
}

package typealias Object = [String: Any]

package func json(_ value: Any) throws -> String {
  let data = try JSONSerialization.data(withJSONObject: value, options: [.fragmentsAllowed])
  return String(decoding: data, as: UTF8.self)
}

private func origin(_ url: URL?) -> String? {
  guard let url, let scheme = url.scheme?.lowercased(), ["https", "http"].contains(scheme),
    let host = url.host?.lowercased(), !host.contains("*"), url.user == nil, url.password == nil
  else { return nil }
  let defaultPort = scheme == "https" ? 443 : 80
  let port = url.port.flatMap { $0 == defaultPort ? nil : ":\($0)" } ?? ""
  return "\(scheme)://\(host)\(port)"
}

package struct Rule {
  let scheme: String?
  let host: String?
  let action: String

  init(_ object: Object) throws {
    scheme = (object["scheme"] as? String)?.lowercased()
    host = (object["hostPattern"] as? String)?.lowercased()
    guard let action = object["action"] as? String,
      ["allow", "cancel", "intercept"].contains(action)
    else {
      throw InputError.invalid("Invalid navigation rule")
    }
    self.action = action
  }

  func matches(_ url: URL) -> Bool {
    if let scheme, scheme != url.scheme?.lowercased() { return false }
    return WebViewPolicy.matchesHostPattern(host, actualHost: url.host?.lowercased())
  }
}

package enum WebViewPolicy {
  package static let defaultAllowedSchemes: Set<String> = ["http", "https"]
  package static let forbiddenLoadSchemes: Set<String> = ["javascript", "file", "content"]

  package static func matchesHostPattern(_ hostPattern: String?, actualHost: String?) -> Bool {
    guard let pattern = hostPattern?.lowercased() else { return true }
    guard let actual = actualHost?.lowercased() else { return false }
    return pattern.hasPrefix("*.") ? actual.hasSuffix(String(pattern.dropFirst())) : actual == pattern
  }

  package static func validateLoadURL(_ url: URL, rules: [Rule]) throws {
    guard let scheme = url.scheme?.lowercased(), !scheme.isEmpty else {
      throw InputError.invalid("URL must include a scheme")
    }
    if forbiddenLoadSchemes.contains(scheme) {
      throw InputError.invalid("URL scheme '\(scheme)' is not allowed")
    }
    if defaultAllowedSchemes.contains(scheme) {
      return
    }
    let host = url.host?.lowercased()
    let explicitlyAllowed = rules.contains { rule in
      rule.action == "allow"
        && rule.scheme == scheme
        && matchesHostPattern(rule.host, actualHost: host)
    }
    guard explicitlyAllowed else {
      throw InputError.invalid("URL scheme '\(scheme)' is not permitted by navigationRules")
    }
  }

  package static func validateBaseURL(_ baseURL: URL?) throws {
    guard let baseURL else { return }
    guard let scheme = baseURL.scheme?.lowercased(),
      defaultAllowedSchemes.contains(scheme)
    else {
      throw InputError.invalid("baseUrl scheme '\(baseURL.scheme ?? "")' is not allowed")
    }
  }
}

@MainActor
package final class WebViewSession: NSObject, WKNavigationDelegate, WKScriptMessageHandler {
  let id: UInt64
  package let view: WKWebView
  package let origins: Set<String>
  package var bridgeAvailable: Bool {
    !origins.isEmpty && view.configuration.defaultWebpagePreferences.allowsContentJavaScript
  }
  package var kind: String { "impasto.webview.\(id)" }
  private var deliver: ((Object) -> Void)?
  package let rules: [Rule]
  private let mainOnly: Bool
  private var decisions: Bool
  private let timeout: TimeInterval
  private let timeoutAllows: Bool
  private var nextDecision: UInt64 = 0
  private var pending: (UInt64, (WKNavigationActionPolicy) -> Void)?
  private var timer: Task<Void, Never>?
  private var progress: NSKeyValueObservation?
  private var appLoads: [URL] = []
  private var allowBlankAppLoad = false
  private var listening = false
  private var queued: [Object] = []

  package init(_ id: UInt64, options: Object, deliver: @escaping (Object) -> Void) throws {
    self.id = id
    self.deliver = deliver
    mainOnly = options["mainFrameOnlyBridge"] as? Bool ?? true
    decisions = options["asyncNavigationDecisions"] as? Bool ?? false
    timeout = Double((options["navigationTimeoutMs"] as? UInt32) ?? 2000) / 1000
    timeoutAllows = (options["navigationTimeoutPolicy"] as? String) == "allow"
    rules = try (options["navigationRules"] as? [Object] ?? []).map(Rule.init)
    origins = Set(
      try (options["allowedOrigins"] as? [String] ?? []).map { entry in
        guard let url = URL(string: entry), let normalized = origin(url),
          ["", "/"].contains(url.path), url.query == nil, url.fragment == nil
        else { throw InputError.invalid("Invalid bridge origin") }
        return normalized
      })
    let config = WKWebViewConfiguration()
    config.defaultWebpagePreferences.allowsContentJavaScript =
      options["javascriptEnabled"] as? Bool ?? true
    if options["incognito"] as? Bool == true { config.websiteDataStore = .nonPersistent() }
    view = WKWebView(frame: .zero, configuration: config)
    super.init()
    view.customUserAgent = options["userAgent"] as? String
    view.navigationDelegate = self
    if bridgeAvailable {
      let allowed = try json(Array(origins))
      let script =
        "if (\(allowed).includes(location.origin)) {window.impastoBridge={postMessage(data){window.webkit.messageHandlers.impastoMessage.postMessage(String(data))}};}"
      config.userContentController.add(self, name: "impastoMessage")
      config.userContentController.addUserScript(
        WKUserScript(source: script, injectionTime: .atDocumentStart, forMainFrameOnly: mainOnly))
    }
    progress = view.observe(\.estimatedProgress) { [weak self] _, change in
      Task { @MainActor in
        guard let self else { return }
        self.emit(["kind": "progress", "progress": self.view.estimatedProgress])
      }
    }
  }

  package func listen(_ enabled: Bool) {
    listening = enabled
    if enabled {
      let events = queued
      queued.removeAll()
      events.forEach(emit)
    }
  }

  package func close() {
    decide(nil, false)
    progress?.invalidate()
    view.navigationDelegate = nil
    view.configuration.userContentController.removeScriptMessageHandler(forName: "impastoMessage")
    view.stopLoading()
    deliver = nil
  }

  func emit(_ event: Object) {
    if !listening {
      if queued.count < 64 { queued.append(event) }
      return
    }
    deliver?(event)
  }

  package func setNavigationDecisions(_ enabled: Bool) {
    decisions = enabled
    if !enabled { decide(nil, false) }
  }

  package func decide(_ decision: UInt64?, _ allow: Bool) {
    guard let (pendingID, reply) = pending, decision == nil || decision == pendingID else { return }
    pending = nil
    timer?.cancel()
    timer = nil
    reply(allow ? .allow : .cancel)
  }

  private func accept(_ url: URL) -> Bool {
    guard let rule = rules.first(where: { $0.matches(url) }) else { return true }
    if rule.action == "intercept" { emit(["kind": "intercept", "url": url.absoluteString]) }
    return rule.action == "allow"
  }

  package func load(_ url: URL, headers: [Object]) throws {
    try WebViewPolicy.validateLoadURL(url, rules: rules)
    decide(nil, false)
    guard accept(url) else { return }
    allowBlankAppLoad = false
    appLoads = [url]
    var request = URLRequest(url: url)
    for header in headers {
      if let key = header["name"] as? String, let value = header["value"] as? String {
        request.setValue(value, forHTTPHeaderField: key)
      }
    }
    view.load(request)
  }

  package func loadHTML(_ html: String, baseURL: URL?) throws {
    try WebViewPolicy.validateBaseURL(baseURL)
    decide(nil, false)
    allowBlankAppLoad = (baseURL == nil)
    appLoads = [baseURL].compactMap { $0 }
    view.loadHTMLString(html, baseURL: baseURL)
  }

  package func webView(
    _ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
    decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
  ) {
    guard let url = action.request.url, let scheme = url.scheme?.lowercased(), !scheme.isEmpty else {
      decisionHandler(.cancel)
      return
    }
    let isMainFrame = action.targetFrame?.isMainFrame == true
    if isMainFrame { decide(nil, false) }
    if WebViewPolicy.forbiddenLoadSchemes.contains(scheme) {
      decisionHandler(.cancel)
      return
    }
    if allowBlankAppLoad && isMainFrame && url.absoluteString == "about:blank" {
      allowBlankAppLoad = false
      decisionHandler(.allow)
      return
    }
    let appLoad = appLoads.contains(url) && isMainFrame
    if appLoad { appLoads.removeAll() }
    if let rule = rules.first(where: { $0.matches(url) }) {
      if rule.action == "intercept" { emit(["kind": "intercept", "url": url.absoluteString]) }
      decisionHandler(rule.action == "allow" ? .allow : .cancel)
      return
    }
    if !WebViewPolicy.defaultAllowedSchemes.contains(scheme) {
      decisionHandler(.cancel)
      return
    }
    guard decisions, !appLoad, isMainFrame,
      action.request.httpMethod == "GET"
    else {
      decisionHandler(.allow)
      return
    }
    nextDecision += 1
    let number = nextDecision
    pending = (number, decisionHandler)
    emit(["kind": "navigationDecisionRequested", "decisionId": number, "url": url.absoluteString])
    timer = Task { @MainActor [weak self, timeout] in
      try? await Task.sleep(nanoseconds: UInt64(timeout * 1_000_000_000))
      if !Task.isCancelled, let self { self.decide(number, self.timeoutAllows) }
    }
  }

  package func userContentController(
    _ userContentController: WKUserContentController, didReceive message: WKScriptMessage
  ) {
    let frame = message.frameInfo
    let security = frame.securityOrigin
    var components = URLComponents()
    components.scheme = security.protocol
    components.host = security.host
    if security.port > 0 { components.port = security.port }
    guard !mainOnly || frame.isMainFrame, let source = origin(components.url),
      origins.contains(source),
      let text = message.body as? String
    else { return }
    emit(["kind": "message", "origin": source, "data": text])
  }

  package func webView(
    _ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!
  ) {
    emit(["kind": "loadStart", "url": webView.url?.absoluteString ?? ""])
  }
  package func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
    let url = webView.url?.absoluteString ?? ""
    emit(["kind": "loadEnd", "url": url])
    emit([
      "kind": "navigationStateChange", "url": url, "canGoBack": webView.canGoBack,
      "canGoForward": webView.canGoForward,
    ])
  }
  package func webView(
    _ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error
  ) {
    emit(["kind": "error", "message": error.localizedDescription])
  }
  package func webView(
    _ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!,
    withError error: Error
  ) { emit(["kind": "error", "message": error.localizedDescription]) }
}

import Foundation
import WebKit
import XCTest

@testable import ImpastoWebViewCore

final class WebViewTests: XCTestCase {
  @MainActor
  func testOriginPolicyAndNavigationTimeout() async throws {
    do { try await exerciseSession() } catch {
      XCTFail(String(reflecting: error) + " " + (error as NSError).description)
    }
  }

  @MainActor private func exerciseSession() async throws {
    var received: [[String: Any]] = []
    let session = try WebViewSession(
      1,
      options: [
        "allowedOrigins": ["https://trusted.example"],
        "asyncNavigationDecisions": true,
        "navigationTimeoutMs": UInt32(50),
        "navigationTimeoutPolicy": "cancel",
        "navigationRules": [["scheme": "impasto", "action": "intercept"]],
      ]
    ) { event in received.append(event) }
    session.listen(true)
    defer { session.close() }
    let view = session.view
    let trusted = URL(string: "https://trusted.example/")!
    session.loadHTML("<body>Document</body>", baseURL: trusted)
    try await wait { received.contains { $0["kind"] as? String == "loadEnd" } }
    _ = try await view.evaluateJavaScript("window.impastoBridge.postMessage('trusted');1")
    try await wait {
      received.contains {
        $0["data"] as? String == "trusted" && $0["origin"] as? String == "https://trusted.example"
      }
    }
    _ = try await view.evaluateJavaScript("location.href='impasto://oauth/success';1")
    try await wait { received.contains { $0["kind"] as? String == "intercept" } }
    _ = try await view.evaluateJavaScript("location.href='https://example.invalid/blocked';1")
    try await wait { received.contains { $0["kind"] as? String == "navigationDecisionRequested" } }
    try await Task.sleep(nanoseconds: 180_000_000)
    let decision = try XCTUnwrap(
      received.last(where: { $0["kind"] as? String == "navigationDecisionRequested" })?[
        "decisionId"] as? UInt64)
    session.decide(decision, true)
    XCTAssertNotEqual(view.url?.host, "example.invalid")
    received.removeAll()
    session.loadHTML("<body>Other origin</body>", baseURL: URL(string: "https://other.example/")!)
    try await wait { received.contains { $0["kind"] as? String == "loadEnd" } }
    _ = try await view.evaluateJavaScript(
      "window.webkit.messageHandlers.impastoMessage.postMessage('untrusted');1")
    try await Task.sleep(nanoseconds: 100_000_000)
    XCTAssertFalse(received.contains { $0["data"] as? String == "untrusted" })
  }

  @MainActor
  func testCookiePathSecureTransportAndClear() async throws {
    let store = WebCookies(.nonPersistent())
    let valid = "https://accounts.example/login/result"
    _ = try await store.perform(
      "setCookie",
      ["url": valid, "name": "session", "value": "test", "path": "/login", "secure": true])
    for (url, count) in [
      (valid, 1), ("https://accounts.example/loginfoo", 0),
      ("http://accounts.example/login/result", 0),
    ] {
      let values = try await store.perform("getCookies", ["url": url]) as? [[String: Any]]
      XCTAssertEqual(values?.count, count)
    }
    _ = try await store.perform("clearData", ["scope": "cookies"])
    let after = try await store.perform("getCookies", ["url": valid]) as? [[String: Any]]
    XCTAssertEqual(after?.count, 0)
  }

  @MainActor
  private func wait(line: UInt = #line, _ predicate: () -> Bool) async throws {
    let end = Date().addingTimeInterval(8)
    while !predicate() {
      guard Date() < end else {
        throw NSError(domain: "WebView event timeout on line \(line)", code: 1)
      }
      try await Task.sleep(nanoseconds: 5_000_000)
    }
  }
}

import Foundation
import ImpastoHost
import ImpastoWebViewCore
import WebKit

private let namespace = "@impasto/webview"

private func sanitizeJSONValue(_ value: Any?) -> Any {
  guard let value else { return NSNull() }
  if value is NSNull { return value }
  if let number = value as? NSNumber {
    if CFGetTypeID(number) == CFBooleanGetTypeID() { return number }
    return number.doubleValue.isFinite ? number : NSNull()
  }
  if let string = value as? String { return string }
  if let date = value as? Date { return ISO8601DateFormatter().string(from: date) }
  if let array = value as? [Any] { return array.map(sanitizeJSONValue) }
  if let dict = value as? [String: Any] {
    var out: [String: Any] = [:]
    out.reserveCapacity(dict.count)
    for (k, v) in dict { out[k] = sanitizeJSONValue(v) }
    return out
  }
  if let dict = value as? [AnyHashable: Any] {
    var out: [String: Any] = [:]
    out.reserveCapacity(dict.count)
    for (k, v) in dict { out[String(describing: k)] = sanitizeJSONValue(v) }
    return out
  }
  return NSNull()
}

private func safeEvaluateJSON(_ value: Any?) -> String {
  let sanitized = sanitizeJSONValue(value)
  if let container = sanitized as? [Any], JSONSerialization.isValidJSONObject(container) {
    return (try? json(container)) ?? "null"
  }
  if let container = sanitized as? [String: Any], JSONSerialization.isValidJSONObject(container) {
    return (try? json(container)) ?? "null"
  }
  if sanitized is NSNull || sanitized is NSNumber || sanitized is String {
    return (try? json(sanitized)) ?? "null"
  }
  return "null"
}

@MainActor
public final class ImpastoWebViewPlugin: ImpastoPlugin {
  public let identifier = namespace
  private weak var host: ImpastoRuntime?
  private var sessions: [UInt64: WebViewSession] = [:]
  private var next: UInt64 = 0
  public static func register(with runtime: ImpastoRuntime) { runtime.registerPlugin(Self()) }
  public func installed(in runtime: ImpastoRuntime) { self.host = runtime }

  public func handle(_ request: ImpastoNativeRequest) -> Bool {
    guard let host else { return false }
    guard
      let input = (try? JSONSerialization.jsonObject(with: Data(request.payload.utf8))) as? Object
    else { return false }
    if request.operation.hasPrefix("@impasto/events/") {
      guard let topic = input["topic"] as? String, topic.hasPrefix("\(namespace)/events-"),
        let id = UInt64(topic.dropFirst("\(namespace)/events-".count))
      else { return false }
      sessions[id]?.listen(request.operation == "@impasto/events/start")
      request.resolve()
      return true
    }
    guard request.operation.hasPrefix(namespace + "/") else { return false }
    let action = String(request.operation.dropFirst(namespace.count + 1))
    do {
      switch action {
      case "create":
        next += 1
        let id = next
        let session = try WebViewSession(id, options: input) { [weak host] event in
          if let payload = try? json(event) {
            _ = host?.emitPluginEvent(topic: "\(namespace)/events-\(id)", payload: payload)
          }
        }
        var initialURL: URL?
        if let rawInitial = input["initialUrl"] {
          guard let text = rawInitial as? String,
            let trimmed = Optional(text.trimmingCharacters(in: .whitespacesAndNewlines)),
            !trimmed.isEmpty,
            let url = URL(string: trimmed)
          else {
            session.close()
            throw InputError.invalid("Invalid initialUrl")
          }
          do {
            try WebViewPolicy.validateLoadURL(url, rules: session.rules)
          } catch {
            session.close()
            throw error
          }
          initialURL = url
        }
        guard host.registerPlatformView(session.kind, factory: { _ in session.view }) else {
          session.close()
          throw InputError.invalid("Could not register WebView")
        }
        sessions[id] = session
        if let url = initialURL {
          do {
            try session.load(url, headers: [])
          } catch {
            sessions.removeValue(forKey: id)
            host.unregisterPlatformView(session.kind)
            session.close()
            throw error
          }
        }
        if !request.resolve(try json(["id": id, "bridgeAvailable": session.bridgeAvailable])) {
          sessions.removeValue(forKey: id)
          host.unregisterPlatformView(session.kind)
          session.close()
        }
      case "getCookies", "setCookie", "clearData":
        Task { @MainActor in
          do { request.resolve(try json(await WebCookies().perform(action, input))) } catch {
            request.fail(error.localizedDescription)
          }
        }
      default:
        guard let id = input["id"] as? UInt64, let session = sessions[id] else {
          request.fail(code: "closed", message: "WebView closed")
          return true
        }
        let args = input["args"] as? Object ?? [:]
        switch action {
        case "dispose":
          sessions.removeValue(forKey: id)
          host.unregisterPlatformView(session.kind)
          session.close()
        case "lifecycle":
          session.view.setAllMediaPlaybackSuspended(
            args["paused"] as? Bool == true, completionHandler: nil)
        case "loadUrl":
          guard let value = args["url"] as? String,
            let url = URL(string: value.trimmingCharacters(in: .whitespacesAndNewlines))
          else {
            throw InputError.invalid("Invalid URL")
          }
          try session.load(url, headers: args["headers"] as? [Object] ?? [])
        case "loadHtml":
          let baseURL: URL?
          if let rawBase = args["baseUrl"], !(rawBase is NSNull) {
            guard let baseText = rawBase as? String else {
              throw InputError.invalid("Invalid baseUrl")
            }
            let trimmed = baseText.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.isEmpty {
              baseURL = nil
            } else {
              guard let parsed = URL(string: trimmed) else {
                throw InputError.invalid("Invalid baseUrl")
              }
              baseURL = parsed
            }
          } else {
            baseURL = nil
          }
          try session.loadHTML(args["html"] as? String ?? "", baseURL: baseURL)
        case "goBack":
          session.decide(nil, false)
          session.view.goBack()
        case "goForward":
          session.decide(nil, false)
          session.view.goForward()
        case "reload":
          session.decide(nil, false)
          session.view.reload()
        case "stopLoading":
          session.decide(nil, false)
          session.view.stopLoading()
        case "setNavigationDecisions":
          session.setNavigationDecisions(args["enabled"] as? Bool == true)
        case "decideNavigation":
          if let id = (args["decisionId"] as? NSNumber)?.uint64Value {
            session.decide(id, args["allow"] as? Bool == true)
          }
        case "evaluateJs":
          session.view.evaluateJavaScript(args["script"] as? String ?? "") { value, error in
            if let error {
              request.fail(error.localizedDescription)
            } else {
              request.resolveJSON(safeEvaluateJSON(value))
            }
          }
          return true
        case "postMessage":
          guard let target = args["targetOrigin"] as? String,
            let payload = args["payload"] as? String,
            session.bridgeAvailable, session.origins.contains(target)
          else { throw InputError.invalid("Target origin is not allowed") }
          session.view.callAsyncJavaScript(
            "window.postMessage(payload,target)",
            arguments: ["payload": payload, "target": target], in: nil, in: .page
          ) { result in
            switch result {
            case .success: request.resolve()
            case .failure(let error): request.fail(error.localizedDescription)
            }
          }
          return true
        default: throw InputError.invalid("Unknown WebView operation")
        }
        request.resolve()
      }
    } catch { request.fail(error.localizedDescription) }
    return true
  }

  public func detached() {
    sessions.values.forEach {
      host?.unregisterPlatformView($0.kind)
      $0.close()
    }
    sessions.removeAll()
  }
}

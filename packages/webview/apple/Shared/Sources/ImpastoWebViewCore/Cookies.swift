import Foundation
import WebKit

/// Module-level cookie operations target the persistent store used by ordinary sessions.
@MainActor
package struct WebCookies {
  let store: WKWebsiteDataStore
  package init(_ store: WKWebsiteDataStore? = nil) { self.store = store ?? .default() }

  package func perform(_ action: String, _ args: Object) async throws -> Any {
    if action == "clearData" {
      let types: Set<String>
      switch args["scope"] as? String {
      case "cookies": types = [WKWebsiteDataTypeCookies]
      case "cache": types = [WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeMemoryCache]
      case "all": types = WKWebsiteDataStore.allWebsiteDataTypes()
      default: throw InputError.invalid("Invalid website data scope")
      }
      await store.removeData(ofTypes: types, modifiedSince: .distantPast)
      return NSNull()
    }
    guard let text = args["url"] as? String, let url = URL(string: text),
      let host = url.host?.lowercased(), let scheme = url.scheme?.lowercased(),
      ["http", "https"].contains(scheme)
    else {
      throw InputError.invalid("Invalid cookie URL")
    }
    if action == "getCookies" {
      let all = await store.httpCookieStore.allCookies()
      let path = url.path.isEmpty ? "/" : url.path
      return all.compactMap { cookie -> Object? in
        let domain = cookie.domain.lowercased()
        let matches =
          domain.hasPrefix(".")
          ? host == String(domain.dropFirst()) || host.hasSuffix(domain) : host == domain
        guard matches,
          path == cookie.path
            || path.hasPrefix(cookie.path.hasSuffix("/") ? cookie.path : cookie.path + "/"),
          !cookie.isSecure || url.scheme == "https"
        else { return nil }
        return [
          "url": text, "name": cookie.name, "value": cookie.value, "domain": domain,
          "path": cookie.path, "secure": cookie.isSecure, "httpOnly": cookie.isHTTPOnly,
        ]
      }
    }
    guard action == "setCookie", let name = args["name"] as? String, !name.isEmpty,
      let value = args["value"] as? String
    else { throw InputError.invalid("Invalid cookie") }
    let domain = (args["domain"] as? String)?.lowercased() ?? host
    let bare = domain.hasPrefix(".") ? String(domain.dropFirst()) : domain
    guard !bare.isEmpty, host == bare || host.hasSuffix("." + bare) else {
      throw InputError.invalid("Cookie domain does not match the URL")
    }
    var properties: [HTTPCookiePropertyKey: Any] = [
      .name: name, .value: value, .domain: domain, .path: args["path"] as? String ?? "/",
    ]
    if args["secure"] as? Bool == true { properties[.secure] = "TRUE" }
    if args["httpOnly"] as? Bool == true { properties[HTTPCookiePropertyKey("HttpOnly")] = "TRUE" }
    guard let cookie = HTTPCookie(properties: properties) else {
      throw InputError.invalid("Invalid cookie attributes")
    }
    await store.httpCookieStore.setCookie(cookie)
    return NSNull()
  }
}

import UIKit

public enum ImpastoSceneActivity: Sendable {
    case detached
    case foreground
    case inactive
    case hidden
    case background
}

/// Native plugins are registered once per `ImpastoRuntime`. UIKit lifecycle
/// callbacks run on the main actor.
@MainActor
public protocol ImpastoPlugin: AnyObject {
    var identifier: String { get }
    func installed(in runtime: ImpastoRuntime)
    func attached(to controller: ImpastoViewController)
    func sceneConnected(_ options: UIScene.ConnectionOptions)
    func detached()
    func sceneActivityChanged(_ activity: ImpastoSceneActivity)
    func handle(_ request: ImpastoNativeRequest) -> Bool
    func open(_ url: URL) -> Bool
    func handleMemoryWarning()
    func uninstalled()
}

public extension ImpastoPlugin {
    var identifier: String { String(reflecting: type(of: self)) }
    func installed(in runtime: ImpastoRuntime) {}
    func attached(to controller: ImpastoViewController) {}
    func sceneConnected(_ options: UIScene.ConnectionOptions) {}
    func detached() {}
    func sceneActivityChanged(_ activity: ImpastoSceneActivity) {}
    func handle(_ request: ImpastoNativeRequest) -> Bool { false }
    func open(_ url: URL) -> Bool { false }
    func handleMemoryWarning() {}
    func uninstalled() {}
}

/// A one-shot call from a Rust module to an installed platform plugin.
@MainActor
public struct ImpastoNativeRequest {
    public let id: UInt64
    public let operation: String
    public let payload: String
    public weak var window: ImpastoWindow?
    private let pending: () -> Bool
    private let finish: (UInt32, String?) -> Bool

    init(
        id: UInt64,
        operation: String,
        payload: String,
        window: ImpastoWindow?,
        pending: @escaping () -> Bool,
        finish: @escaping (UInt32, String?) -> Bool
    ) {
        self.id = id
        self.operation = operation
        self.payload = payload
        self.window = window
        self.pending = pending
        self.finish = finish
    }

    public var isPending: Bool { pending() }

    @discardableResult
    public func resolve(_ payload: String? = nil) -> Bool { finish(0, payload) }

    @discardableResult
    public func fail(_ message: String) -> Bool { finish(2, message) }

    public func decodeJSON<T: Decodable>(_ type: T.Type) throws -> T {
        try JSONDecoder().decode(type, from: Data(payload.utf8))
    }

    @discardableResult
    public func resolveJSON(_ value: some Encodable) -> Bool {
        do {
            return resolve(String(decoding: try JSONEncoder().encode(value), as: UTF8.self))
        } catch {
            return fail(code: "platform", message: error.localizedDescription)
        }
    }

    @discardableResult
    public func fail(code: String, message: String) -> Bool {
        let payload = try? JSONEncoder().encode(["code": code, "message": message])
        return fail(payload.map { String(decoding: $0, as: UTF8.self) } ?? message)
    }
}

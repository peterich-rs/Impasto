import CImpastoMacOS
import AppKit
import QuartzCore

/// Installs AppKit plugins before starting the Rust application host.
@MainActor
public final class ImpastoHost {
    private static weak var current: ImpastoHost?
    private var plugins: [any ImpastoPlugin] = []
    private var identifiers: Set<String> = []
    private var running = false
    private var hostId: UInt64 = 0

    private let platformViews = ImpastoPlatformViews()

    @discardableResult
    public func registerPlatformView(_ kind: String, factory: @escaping (UInt64) -> NSView) -> Bool {
        guard platformViews.register(kind, factory: factory) else { return false }
        if running && hostId != 0 { impasto_macos_invalidate(hostId) }
        return true
    }

    public func unregisterPlatformView(_ kind: String) {
        platformViews.unregister(kind)
        if running && hostId != 0 { impasto_macos_invalidate(hostId) }
    }

    private weak var drawableLayer: CAMetalLayer?
    private lazy var externalTextures = ExternalTextureRegistry { [weak self] in self?.hostId ?? 0 }

    public init() {}

    public func makeExternalTexture(named name: String) -> ImpastoExternalTexture? {
        externalTextures.register(name, device: drawableLayer?.device)
    }

    public func unregisterExternalTexture(named name: String) { externalTextures.unregister(name) }

    public var window: NSWindow? {
        guard Self.current === self else { return nil }
        let app = NSApplication.shared
        return app.mainWindow ?? app.keyWindow ?? app.windows.first(where: { $0.isVisible })
    }

    public func registerPlugin(_ plugin: any ImpastoPlugin) {
        guard identifiers.insert(plugin.identifier).inserted else { return }
        plugins.append(plugin)
        plugin.installed(in: self)
    }

    @discardableResult
    public func emitPluginEvent(topic: String, payload: String) -> Bool {
        guard running, hostId != 0 else { return false }
        let id = hostId
        return topic.withCString { topic in
            payload.withCString { impasto_macos_service_event(id, topic, $0) }
        }
    }

    public func run() -> Int32 {
        precondition(Self.current == nil)
        Self.current = self
        running = true
        externalTextures.setActive(true)
        defer {
            detach()
            Self.current = nil
        }
        var callbacks = ImpastoMacOSCallbacks(
            context: Unmanaged.passUnretained(self).toOpaque(),
            open_url: { context, text in
                guard let context, let text, let url = URL(string: String(cString: text)) else {
                    return false
                }
                return MainActor.assumeIsolated {
                    let host = Unmanaged<ImpastoHost>.fromOpaque(context).takeUnretainedValue()
                    return host.plugins.contains { $0.open(url) }
                }
            },
            service_request: { context, id, operation, payload in
                guard let context, let operation, let payload else { return }
                MainActor.assumeIsolated {
                    let host = Unmanaged<ImpastoHost>.fromOpaque(context).takeUnretainedValue()
                    host.handle(id: id, operation: String(cString: operation), payload: String(cString: payload))
                }
            },
            closed: { context in
                guard let context else { return }
                MainActor.assumeIsolated {
                    Unmanaged<ImpastoHost>.fromOpaque(context).takeUnretainedValue().detach()
                }
            }, window_ready: { context, hostId, view in
                guard let context, let view else { return }
                MainActor.assumeIsolated {
                    let host = Unmanaged<ImpastoHost>.fromOpaque(context).takeUnretainedValue()
                    host.hostId = hostId
                    let contentView = Unmanaged<NSView>.fromOpaque(view).takeUnretainedValue()
                    host.drawableLayer = contentView.layer as? CAMetalLayer
                    host.platformViews.attach(to: contentView)
                }
            }, compositor_layers: { context, count in
                guard let context else { return false }
                return MainActor.assumeIsolated {
                    let host = Unmanaged<ImpastoHost>.fromOpaque(context).takeUnretainedValue()
                    guard host.hostId != 0, let layers = host.platformViews.layers(count: count) else { return false }
                    let pointers: [UnsafeMutableRawPointer?] = layers.map { Unmanaged.passUnretained($0).toOpaque() }
                    return pointers.withUnsafeBufferPointer { impasto_macos_compositor_layers(host.hostId, $0.baseAddress, $0.count) }
                }
            }, composed_frame: { context, text in
                guard let context, let text else { return false }
                return MainActor.assumeIsolated {
                    let host = Unmanaged<ImpastoHost>.fromOpaque(context).takeUnretainedValue()
                    guard host.hostId != 0,
                          let frame = try? JSONDecoder().decode(ImpastoComposedFrame.self, from: Data(String(cString: text).utf8)) else { return false }
                    let ok = host.platformViews.commit(frame)
                    impasto_macos_compositor_ack(host.hostId, frame.serial, ok)
                    return true
                }
            }, drawable_resized: { context in
                guard let context else { return }
                MainActor.assumeIsolated {
                    Unmanaged<ImpastoHost>.fromOpaque(context).takeUnretainedValue().platformViews.resize()
                }
            }, accessibility_view: { context, id in
                guard let context else { return nil }
                let address = MainActor.assumeIsolated {
                    Unmanaged<ImpastoHost>.fromOpaque(context).takeUnretainedValue().platformViews.accessibilityView(for: id).map { UInt(bitPattern: Unmanaged.passUnretained($0).toOpaque()) } ?? 0
                }
                return UnsafeMutableRawPointer(bitPattern: address)
            })
        return Int32(impasto_macos_run_host(&callbacks))
    }

    private func handle(id: UInt64, operation: String, payload: String) {
        guard running, impasto_macos_service_pending(id) else { return }
        let request = ImpastoNativeRequest(
            id: id, operation: operation, payload: payload,
            pending: { impasto_macos_service_pending(id) },
            finish: { status, value in
                if let value {
                    return value.withCString { impasto_macos_service_result(id, status, $0) }
                }
                return impasto_macos_service_result(id, status, nil)
            })
        if !plugins.contains(where: { $0.handle(request) }) {
            request.fail("No platform plugin handles \(operation)")
        }
    }

    private func detach() {
        guard running else { return }
        running = false
        hostId = 0
        externalTextures.close()
        platformViews.detach()
        for plugin in plugins.reversed() { plugin.detached() }
    }
}

@MainActor
public protocol ImpastoPlugin: AnyObject {
    var identifier: String { get }
    func installed(in host: ImpastoHost)
    func handle(_ request: ImpastoNativeRequest) -> Bool
    func open(_ url: URL) -> Bool
    func detached()
}

public extension ImpastoPlugin {
    var identifier: String { String(reflecting: type(of: self)) }
    func installed(in host: ImpastoHost) {}
    func handle(_ request: ImpastoNativeRequest) -> Bool { false }
    func open(_ url: URL) -> Bool { false }
    func detached() {}
}

/// A one-shot call from a Rust module to an installed platform plugin.
@MainActor
public struct ImpastoNativeRequest {
    public let id: UInt64
    public let operation: String
    public let payload: String
    private let pending: () -> Bool
    private let finish: (UInt32, String?) -> Bool

    init(id: UInt64, operation: String, payload: String,
         pending: @escaping () -> Bool, finish: @escaping (UInt32, String?) -> Bool) {
        self.id = id
        self.operation = operation
        self.payload = payload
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

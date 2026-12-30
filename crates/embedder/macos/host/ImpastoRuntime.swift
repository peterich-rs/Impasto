import AppKit
import CImpastoMacOS
import Foundation

public enum ImpastoScriptExecutionPolicy: Equatable, Sendable {
    case mainInteractive
    case backgroundPool(maxLanes: Int)
}

public enum ImpastoScriptEvictionPolicy: Equatable, Sendable {
    case never
    case lru(maxBackgroundContexts: Int)
}

public enum ImpastoMemoryPressureLevel: UInt32, Sendable {
    case moderate = 0
    case background = 1
    case critical = 2
}

public enum ImpastoSnapshotTier: UInt32, Sendable {
    case none = 0
    case gpuImage = 1
    case bitmap05x = 2
    case backdropOnly = 3
}

public enum ImpastoScriptState: UInt32, Sendable {
    case created = 0
    case preparing = 1
    case ready = 2
    case attached = 3
    case detached = 4
    case failed = 5
    case disposed = 6
}

public struct ImpastoRuntimeConfig: Sendable {
    public var executionPolicy: ImpastoScriptExecutionPolicy
    public var evictionPolicy: ImpastoScriptEvictionPolicy
    public var cacheDirectory: URL?

    public init(
        executionPolicy: ImpastoScriptExecutionPolicy = .mainInteractive,
        evictionPolicy: ImpastoScriptEvictionPolicy = .never,
        cacheDirectory: URL? = nil
    ) {
        self.executionPolicy = executionPolicy
        self.evictionPolicy = evictionPolicy
        self.cacheDirectory = cacheDirectory
    }
}

/// Echo-free shared key-value synchronization group scoped to one `ImpastoRuntime`.
@MainActor
public final class SharedStateGroup {
    private(set) var handle: OpaquePointer?

    init(handle: OpaquePointer) {
        self.handle = handle
    }

    public func close() {
        guard let h = handle else { return }
        handle = nil
        impasto_macos_state_group_close(h)
    }

    deinit {
        if let h = handle {
            impasto_macos_state_group_close(h)
        }
    }
}

/// Independent QuickJS + ReactiveGraph + SceneRoot execution context.
@MainActor
public final class ImpastoScriptContext {
    private(set) var handle: OpaquePointer?

    init(handle: OpaquePointer) {
        self.handle = handle
    }

    public var state: ImpastoScriptState {
        guard let h = handle else { return .disposed }
        return ImpastoScriptState(rawValue: impasto_macos_script_state(h)) ?? .disposed
    }

    public func prepare(completion: ((Result<Void, Error>) -> Void)? = nil) {
        guard let h = handle else {
            completion?(.failure(NSError(domain: "Impasto", code: -1, userInfo: [NSLocalizedDescriptionKey: "ScriptContext closed"])))
            return
        }
        final class ReadyBox {
            let completion: ((Result<Void, Error>) -> Void)?
            init(_ completion: ((Result<Void, Error>) -> Void)?) { self.completion = completion }
        }
        let box = Unmanaged.passRetained(ReadyBox(completion)).toOpaque()
        impasto_macos_script_prepare(h, box) { ctx, code, errPtr in
            guard let ctx else { return }
            let box = Unmanaged<ReadyBox>.fromOpaque(ctx).takeRetainedValue()
            if code == 0 {
                box.completion?(.success(()))
            } else {
                let message = errPtr.map { String(cString: $0) } ?? "Script prepare failed (\(code))"
                box.completion?(.failure(NSError(domain: "Impasto", code: Int(code), userInfo: [NSLocalizedDescriptionKey: message])))
            }
        }
    }

    public func runGC() {
        guard let h = handle else { return }
        impasto_macos_script_run_gc(h)
    }

    public func close() {
        guard let h = handle else { return }
        handle = nil
        impasto_macos_script_close(h)
    }

    deinit {
        if let h = handle {
            impasto_macos_script_close(h)
        }
    }
}

private final class WeakWindowBox {
    weak var value: ImpastoWindow?
    init(_ value: ImpastoWindow) { self.value = value }
}

/// Root framework instance (`ImpastoRuntime`). Owns shared GPU/font/image/worker resources
/// and creates `ImpastoWindow` and `ImpastoScriptContext` objects.
@MainActor
public final class ImpastoRuntime {
    private(set) var handle: OpaquePointer?
    private var plugins: [any ImpastoPlugin] = []
    private var pluginIdentifiers: Set<String> = []
    private var platformViewFactories: [String: (UInt64) -> NSView] = [:]
    private var windows: [WeakWindowBox] = []

    public init?(config: ImpastoRuntimeConfig = ImpastoRuntimeConfig()) {
        let (execCode, maxLanes): (UInt32, UInt32) = switch config.executionPolicy {
        case .mainInteractive: (0, 1)
        case .backgroundPool(let lanes): (1, UInt32(max(1, lanes)))
        }
        let (evictCode, maxBg): (UInt32, UInt32) = switch config.evictionPolicy {
        case .never: (0, 0)
        case .lru(let maxCount): (1, UInt32(max(0, maxCount)))
        }
        let created: OpaquePointer?
        if let path = config.cacheDirectory?.path {
            created = path.withCString {
                impasto_macos_runtime_create(execCode, maxLanes, evictCode, maxBg, $0)
            }
        } else {
            created = impasto_macos_runtime_create(execCode, maxLanes, evictCode, maxBg, nil)
        }
        guard let created else { return nil }
        self.handle = created
    }

    public var window: NSWindow? {
        let app = NSApplication.shared
        return app.mainWindow ?? app.keyWindow ?? app.windows.first(where: { $0.isVisible })
    }

    public func registerPlugin(_ plugin: any ImpastoPlugin) {
        guard pluginIdentifiers.insert(plugin.identifier).inserted else { return }
        plugins.append(plugin)
        plugin.installed(in: self)
    }

    @discardableResult
    public func registerPlatformView(_ kind: String, factory: @escaping (UInt64) -> NSView) -> Bool {
        guard !kind.isEmpty, kind.utf8.count <= 128, platformViewFactories[kind] == nil else {
            return false
        }
        platformViewFactories[kind] = factory
        for box in liveWindows() {
            box.registerPlatformView(kind, factory: factory)
        }
        return true
    }

    public func unregisterPlatformView(_ kind: String) {
        platformViewFactories.removeValue(forKey: kind)
        for box in liveWindows() {
            box.unregisterPlatformView(kind)
        }
    }

    public func makeExternalTexture(named name: String) -> ImpastoExternalTexture? {
        activeSurface()?.makeExternalTexture(named: name)
    }

    public func unregisterExternalTexture(named name: String) {
        for win in liveWindows() {
            win.unregisterExternalTexture(named: name)
        }
    }

    @discardableResult
    public func emitPluginEvent(topic: String, payload: String) -> Bool {
        var delivered = false
        for win in liveWindows() {
            if win.emitPluginEvent(topic: topic, payload: payload) {
                delivered = true
            }
        }
        return delivered
    }

    public func createSharedStateGroup() -> SharedStateGroup? {
        guard let h = handle, let group = impasto_macos_state_group_create(h) else { return nil }
        return SharedStateGroup(handle: group)
    }

    public func createWindow(for nsWindow: NSWindow) -> ImpastoWindow? {
        guard let win = ImpastoWindow(runtime: self, nsWindow: nsWindow) else { return nil }
        for (kind, factory) in platformViewFactories {
            win.registerPlatformView(kind, factory: factory)
        }
        windows.append(WeakWindowBox(win))
        return win
    }

    public func createScriptContext(
        scriptPath: String,
        assetsDirectory: String? = nil,
        initialURL: String? = nil,
        stateGroup: SharedStateGroup? = nil
    ) -> ImpastoScriptContext? {
        guard let h = handle else { return nil }
        let created: OpaquePointer? = scriptPath.withCString { scriptC in
            withOptionalCString(assetsDirectory) { assetsC in
                withOptionalCString(initialURL) { urlC in
                    impasto_macos_script_create(h, scriptC, assetsC, urlC, stateGroup?.handle)
                }
            }
        }
        guard let created else { return nil }
        return ImpastoScriptContext(handle: created)
    }

    public func trimMemory(_ level: ImpastoMemoryPressureLevel) {
        guard let h = handle else { return }
        impasto_macos_runtime_trim_memory(h, level.rawValue)
    }

    @discardableResult
    public func openURL(_ url: URL) -> Bool {
        if plugins.contains(where: { $0.open(url) }) {
            return true
        }
        guard let h = handle else { return false }
        return url.absoluteString.withCString { impasto_macos_runtime_open_url(h, $0) }
    }

    public func close() {
        for win in liveWindows() {
            win.close()
        }
        windows.removeAll()
        for plugin in plugins.reversed() {
            plugin.detached()
        }
        plugins.removeAll()
        pluginIdentifiers.removeAll()
        platformViewFactories.removeAll()
        if let h = handle {
            handle = nil
            impasto_macos_runtime_close(h)
        }
    }

    deinit {
        if let h = handle {
            impasto_macos_runtime_close(h)
        }
    }

    func dispatchNativeRequest(_ request: ImpastoNativeRequest) {
        if !plugins.contains(where: { $0.handle(request) }) {
            request.fail("No platform plugin handles \(request.operation)")
        }
    }

    func dispatchOpenURL(_ url: URL) -> Bool {
        plugins.contains(where: { $0.open(url) })
    }

    func currentPlatformViewFactories() -> [String: (UInt64) -> NSView] {
        platformViewFactories
    }

    private func liveWindows() -> [ImpastoWindow] {
        windows.removeAll { $0.value == nil }
        return windows.compactMap(\.value)
    }

    private func activeSurface() -> ImpastoSurface? {
        let active = liveWindows()
        if let key = active.first(where: { $0.nsWindow?.isKeyWindow == true }),
           let surf = key.primarySurface {
            return surf
        }
        return active.first?.primarySurface
    }
}

func withOptionalCString<R>(_ string: String?, _ body: (UnsafePointer<CChar>?) -> R) -> R {
    if let string {
        return string.withCString(body)
    }
    return body(nil)
}

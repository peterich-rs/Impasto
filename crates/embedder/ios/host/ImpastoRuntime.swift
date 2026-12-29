#if SWIFT_PACKAGE
import CImpastoIOS
#endif
import Foundation
import UIKit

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

    public init(
        executionPolicy: ImpastoScriptExecutionPolicy = .mainInteractive,
        evictionPolicy: ImpastoScriptEvictionPolicy = .never
    ) {
        self.executionPolicy = executionPolicy
        self.evictionPolicy = evictionPolicy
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
        impasto_ios_state_group_close(h)
    }

    deinit {
        guard let h = handle else { return }
        let address = UInt(bitPattern: h)
        DispatchQueue.main.async {
            impasto_ios_state_group_close(OpaquePointer(bitPattern: address))
        }
    }
}

/// Independent QuickJS + ReactiveGraph + SceneRoot execution context.
@MainActor
public final class ImpastoScriptContext {
    public enum PreparationError: Error {
        case failed(String)
        case closed
    }

    public enum Status: Equatable {
        case idle
        case preparing
        case ready
        case failed(String)
        case closed
    }

    private(set) var handle: OpaquePointer?
    public private(set) var status: Status = .idle
    public var onStatusChanged: ((Status) -> Void)?
    private var waiters: [UUID: CheckedContinuation<Void, any Error>] = [:]

    init(handle: OpaquePointer) {
        self.handle = handle
    }

    init?(
        runtime: ImpastoRuntime,
        entryPath: String?,
        initialURL: URL?,
        stateGroup: SharedStateGroup?
    ) {
        guard let rtHandle = runtime.handle else { return nil }
        let box = ScriptCallbackBox()
        let ctx = Unmanaged.passRetained(box).toOpaque()
        let created: OpaquePointer? = withOptionalCString(entryPath) { entryC in
            withOptionalCString(initialURL?.absoluteString) { urlC in
                impasto_ios_script_create(
                    rtHandle,
                    entryC,
                    urlC,
                    stateGroup?.handle,
                    ctx,
                    receiveScriptEvent,
                    releaseScriptCallbackBox
                )
            }
        }
        guard let created else { return nil }
        self.handle = created
        box.script = self
    }

    public var state: ImpastoScriptState {
        guard let h = handle else { return .disposed }
        return ImpastoScriptState(rawValue: impasto_ios_script_state(h)) ?? .disposed
    }

    public func prepare() {
        guard let h = handle, status == .idle else { return }
        transition(.preparing)
        impasto_ios_script_prepare(h)
    }

    public func prepare() async throws {
        let id = UUID()
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, any Error>) in
                if Task.isCancelled {
                    continuation.resume(throwing: CancellationError())
                } else if let result = preparationResult(status) {
                    continuation.resume(with: result)
                } else {
                    waiters[id] = continuation
                    prepare()
                }
            }
        } onCancel: {
            Task { @MainActor [weak self] in
                self?.waiters.removeValue(forKey: id)?.resume(throwing: CancellationError())
            }
        }
    }

    public func runGC() {
        guard let h = handle else { return }
        impasto_ios_script_run_gc(h)
    }

    public func close() {
        guard let h = handle else { return }
        handle = nil
        transition(.closed)
        impasto_ios_script_close(h)
    }

    deinit {
        guard let h = handle else { return }
        let address = UInt(bitPattern: h)
        DispatchQueue.main.async {
            impasto_ios_script_close(OpaquePointer(bitPattern: address))
        }
    }

    fileprivate func receive(_ kind: UInt32, message: String) {
        switch kind {
        case UInt32(IMPASTO_IOS_EVENT_READY):
            transition(.ready)
        case UInt32(IMPASTO_IOS_EVENT_FAILED):
            transition(.failed(message.isEmpty ? "Script preparation failed" : message))
        case UInt32(IMPASTO_IOS_EVENT_CLOSED):
            transition(.closed)
        default:
            break
        }
    }

    private func transition(_ next: Status) {
        status = next
        if let result = preparationResult(next) {
            let pending = waiters.values
            waiters.removeAll()
            for waiter in pending { waiter.resume(with: result) }
        }
        onStatusChanged?(next)
    }

    private func preparationResult(_ status: Status) -> Result<Void, any Error>? {
        switch status {
        case .idle, .preparing: nil
        case .ready: .success(())
        case .failed(let message): .failure(PreparationError.failed(message))
        case .closed: .failure(PreparationError.closed)
        }
    }
}

private final class ScriptCallbackBox: @unchecked Sendable {
    @MainActor weak var script: ImpastoScriptContext?
}

private func receiveScriptEvent(
    _ rawContext: UnsafeMutableRawPointer?,
    _ kind: UInt32,
    _ value: UInt64,
    _ bytes: UnsafePointer<UInt8>?,
    _ length: Int
) {
    guard let rawContext else { return }
    let box = Unmanaged<ScriptCallbackBox>.fromOpaque(rawContext).takeUnretainedValue()
    let message = bytes.map {
        String(decoding: UnsafeBufferPointer(start: $0, count: length), as: UTF8.self)
    } ?? ""
    DispatchQueue.main.async {
        box.script?.receive(kind, message: message)
    }
}

private func releaseScriptCallbackBox(_ rawContext: UnsafeMutableRawPointer?) {
    guard let rawContext else { return }
    Unmanaged<ScriptCallbackBox>.fromOpaque(rawContext).release()
}

private final class RuntimeCallbackBox: @unchecked Sendable {
    @MainActor weak var runtime: ImpastoRuntime?
}

private func receiveRuntimeEvent(
    _ rawContext: UnsafeMutableRawPointer?,
    _ kind: UInt32,
    _ value: UInt64,
    _ bytes: UnsafePointer<UInt8>?,
    _ length: Int
) {
    guard let rawContext else { return }
    let box = Unmanaged<RuntimeCallbackBox>.fromOpaque(rawContext).takeUnretainedValue()
    let message = bytes.map {
        String(decoding: UnsafeBufferPointer(start: $0, count: length), as: UTF8.self)
    } ?? ""
    DispatchQueue.main.async {
        box.runtime?.receive(kind, value: value, message: message)
    }
}

private func releaseRuntimeCallbackBox(_ rawContext: UnsafeMutableRawPointer?) {
    guard let rawContext else { return }
    Unmanaged<RuntimeCallbackBox>.fromOpaque(rawContext).release()
}

private final class WeakWindowBox {
    weak var value: ImpastoWindow?
    init(_ value: ImpastoWindow) { self.value = value }
}

/// Root framework instance (`ImpastoRuntime`). Owns shared Metal/Skia/font/image/worker
/// resources and creates `ImpastoWindow`, `ImpastoScriptContext`, and `SharedStateGroup`.
@MainActor
public final class ImpastoRuntime {
    private(set) var handle: OpaquePointer?
    public let resources: URL
    private var plugins: [any ImpastoPlugin] = []
    private var platformViewFactories: [String: (UInt64) -> UIView] = [:]
    private var windows: [WeakWindowBox] = []

    public init?(resources: URL, config: ImpastoRuntimeConfig = ImpastoRuntimeConfig()) {
        guard resources.isFileURL else { return nil }
        self.resources = resources
        let (execCode, maxLanes): (UInt32, UInt32) = switch config.executionPolicy {
        case .mainInteractive: (0, 1)
        case .backgroundPool(let lanes): (1, UInt32(max(1, lanes)))
        }
        let (evictCode, maxBg): (UInt32, UInt32) = switch config.evictionPolicy {
        case .never: (0, 0)
        case .lru(let maxCount): (1, UInt32(max(0, maxCount)))
        }
        let box = RuntimeCallbackBox()
        let ctx = Unmanaged.passRetained(box).toOpaque()
        let created = resources.path.withCString { root in
            impasto_ios_runtime_create(
                root,
                execCode,
                maxLanes,
                evictCode,
                maxBg,
                ctx,
                receiveRuntimeEvent,
                releaseRuntimeCallbackBox
            )
        }
        guard let created else { return nil }
        self.handle = created
        box.runtime = self
        UIDevice.current.isBatteryMonitoringEnabled = true
    }

    /// Active view controller for plugins presenting system UIKit sheets/pickers.
    public var viewController: ImpastoViewController? {
        liveWindows().first(where: { $0.primaryViewController?.hasWindowFocus == true })?.primaryViewController
            ?? liveWindows().compactMap(\.primaryViewController).first
    }

    @discardableResult
    public func registerPlugin(_ plugin: any ImpastoPlugin) -> Bool {
        guard !plugin.identifier.isEmpty,
              !plugins.contains(where: { $0.identifier == plugin.identifier })
        else { return false }
        plugins.append(plugin)
        plugin.installed(in: self)
        if let vc = viewController {
            plugin.attached(to: vc)
        }
        return true
    }

    @discardableResult
    public func registerPlatformView(_ kind: String, factory: @escaping (UInt64) -> UIView) -> Bool {
        guard handle != nil, !kind.isEmpty, kind.utf8.count <= 128, platformViewFactories[kind] == nil
        else { return false }
        platformViewFactories[kind] = factory
        for win in liveWindows() {
            win.registerPlatformView(kind, factory: factory)
        }
        return true
    }

    public func unregisterPlatformView(_ kind: String) {
        platformViewFactories.removeValue(forKey: kind)
        for win in liveWindows() {
            win.unregisterPlatformView(kind)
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
        if !delivered, let h = handle {
            delivered = topic.withCString { t in
                payload.withCString { p in impasto_ios_runtime_service_event(h, t, p) }
            }
        }
        return delivered
    }

    public func createSharedStateGroup() -> SharedStateGroup? {
        guard let h = handle, let g = impasto_ios_state_group_create(h) else { return nil }
        return SharedStateGroup(handle: g)
    }

    public func createWindow() -> ImpastoWindow? {
        guard let win = ImpastoWindow(runtime: self) else { return nil }
        for (kind, factory) in platformViewFactories {
            win.registerPlatformView(kind, factory: factory)
        }
        windows.append(WeakWindowBox(win))
        return win
    }

    public func createScriptContext(
        entryPath: String? = nil,
        initialURL: URL? = nil,
        stateGroup: SharedStateGroup? = nil
    ) -> ImpastoScriptContext? {
        let accepted = initialURL.flatMap { routeToPlugin($0) ? nil : $0 }
        return ImpastoScriptContext(
            runtime: self,
            entryPath: entryPath,
            initialURL: accepted,
            stateGroup: stateGroup
        )
    }

    public func trimMemory(_ level: ImpastoMemoryPressureLevel) {
        for plugin in plugins { plugin.handleMemoryWarning() }
        guard let h = handle else { return }
        impasto_ios_runtime_trim_memory(h, level.rawValue)
    }

    @discardableResult
    public func openURL(_ url: URL) -> Bool {
        if routeToPlugin(url) { return true }
        guard let h = handle else { return false }
        return url.absoluteString.withCString { impasto_ios_runtime_open_url(h, $0) }
    }

    public func close() {
        for win in liveWindows() {
            win.close()
        }
        windows.removeAll()
        let installed = plugins
        plugins.removeAll()
        for plugin in installed.reversed() {
            plugin.detached()
            plugin.uninstalled()
        }
        platformViewFactories.removeAll()
        if let h = handle {
            handle = nil
            impasto_ios_runtime_close(h)
        }
    }

    deinit {
        guard let h = handle else { return }
        let address = UInt(bitPattern: h)
        DispatchQueue.main.async {
            impasto_ios_runtime_close(OpaquePointer(bitPattern: address))
        }
    }

    func notifySceneConnected(_ options: UIScene.ConnectionOptions) {
        for plugin in plugins { plugin.sceneConnected(options) }
    }

    func notifyAttached(_ controller: ImpastoViewController) {
        for plugin in plugins { plugin.attached(to: controller) }
    }

    func notifySceneActivityChanged(_ activity: ImpastoSceneActivity) {
        for plugin in plugins { plugin.sceneActivityChanged(activity) }
    }

    func routeToPlugin(_ url: URL) -> Bool {
        for plugin in plugins {
            if plugin.open(url) { return true }
        }
        return false
    }

    func dispatchNativeRequest(_ request: ImpastoNativeRequest) {
        guard request.isPending else { return }
        if !plugins.contains(where: { $0.handle(request) }) {
            request.fail("No platform plugin handles \(request.operation)")
        }
    }

    func currentPlatformViewFactories() -> [String: (UInt64) -> UIView] {
        platformViewFactories
    }

    fileprivate func receive(_ kind: UInt32, value: UInt64, message: String) {
        if kind == UInt32(IMPASTO_IOS_EVENT_SERVICE_REQUEST) {
            struct Payload: Decodable {
                let operation: String
                let payload: String
            }
            guard let h = handle,
                  let decoded = try? JSONDecoder().decode(Payload.self, from: Data(message.utf8))
            else { return }
            let request = ImpastoNativeRequest(
                id: value,
                operation: decoded.operation,
                payload: decoded.payload,
                window: nil,
                pending: { [weak self] in
                    self?.handle == h && impasto_ios_runtime_service_pending(h, value)
                },
                finish: { [weak self] status, payload in
                    guard self?.handle == h else { return false }
                    return withOptionalCString(payload) {
                        impasto_ios_runtime_service_result(h, value, status, $0)
                    }
                }
            )
            dispatchNativeRequest(request)
        }
    }

    private func liveWindows() -> [ImpastoWindow] {
        windows.removeAll { $0.value == nil }
        return windows.compactMap(\.value)
    }

    private func activeSurface() -> ImpastoSurface? {
        let active = liveWindows()
        if let focused = active.first(where: { $0.primaryViewController?.hasWindowFocus == true }),
           let surf = focused.primarySurface {
            return surf
        }
        return active.first?.primarySurface
    }
}

func withOptionalCString<T>(_ value: String?, _ body: (UnsafePointer<CChar>?) -> T) -> T {
    guard let value else { return body(nil) }
    return value.withCString(body)
}

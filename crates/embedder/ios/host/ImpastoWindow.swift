#if SWIFT_PACKAGE
import CImpastoIOS
#endif
import QuartzCore
import UIKit
import os.signpost

private let renderLog = OSLog(subsystem: "dev.impasto", category: .pointsOfInterest)

enum Lifecycle: UInt32 {
    case detached, resumed, inactive, hidden, paused
}

private final class WindowCallbackBox: @unchecked Sendable {
    @MainActor weak var window: ImpastoWindow?
}

private func receiveWindowEvent(
    _ rawContext: UnsafeMutableRawPointer?,
    _ kind: UInt32,
    _ value: UInt64,
    _ bytes: UnsafePointer<UInt8>?,
    _ length: Int
) {
    guard let rawContext else { return }
    let box = Unmanaged<WindowCallbackBox>.fromOpaque(rawContext).takeUnretainedValue()
    let message = bytes.map {
        String(decoding: UnsafeBufferPointer(start: $0, count: length), as: UTF8.self)
    } ?? ""
    if Thread.isMainThread
        && (kind == UInt32(IMPASTO_IOS_EVENT_FRAME_REQUESTED)
            || kind == UInt32(IMPASTO_IOS_EVENT_FRAME_CANCELLED)) {
        MainActor.assumeIsolated {
            box.window?.receive(kind, value: value, message: message)
        }
        return
    }
    DispatchQueue.main.async {
        box.window?.receive(kind, value: value, message: message)
    }
}

private func releaseWindowCallbackBox(_ rawContext: UnsafeMutableRawPointer?) {
    guard let rawContext else { return }
    Unmanaged<WindowCallbackBox>.fromOpaque(rawContext).release()
}

private final class WeakSurfaceBox {
    weak var value: ImpastoSurface?
    init(_ value: ImpastoSurface) { self.value = value }
}

/// One OS window (`UIWindowScene` / `UIWindow`) owning 1..N `ImpastoSurface`s,
/// `CADisplayLink` vsync scheduling, and window-scoped native channels.
@MainActor
public final class ImpastoWindow {
    public private(set) weak var runtime: ImpastoRuntime?
    private(set) var handle: OpaquePointer?
    private var surfaces: [WeakSurfaceBox] = []
    private var platformViewFactories: [String: (UInt64) -> UIView] = [:]
    private weak var display: UIScreen?
    private var displayID: Int32 = 0
    private var refreshRate: Int?
    private var onExternalPower: Bool?
    private let proMotionEnabledOnPhone: Bool
    private var lifecycle: Lifecycle?
    private var focused: Bool?
    private(set) var backEnabled = false
    weak var primaryViewController: ImpastoViewController?

    private lazy var frameClock = FrameClock { [weak self] token, timestamp, target in
        guard let self, let h = handle else { return }
        impasto_ios_window_frame(h, token, timestamp, target)
    }

    init?(runtime: ImpastoRuntime) {
        guard let rtHandle = runtime.handle else { return nil }
        self.runtime = runtime
        self.platformViewFactories = runtime.currentPlatformViewFactories()
        self.proMotionEnabledOnPhone =
            (Bundle.main.object(forInfoDictionaryKey: "CADisableMinimumFrameDurationOnPhone") as? Bool) ?? false

        let box = WindowCallbackBox()
        let ctx = Unmanaged.passRetained(box).toOpaque()
        guard let created = impasto_ios_window_create(
            rtHandle,
            ctx,
            receiveWindowEvent,
            releaseWindowCallbackBox
        ) else {
            return nil
        }
        self.handle = created
        box.window = self
    }

    public func createSurface(
        bounds: CGRect = .zero,
        scale: CGFloat = UIScreen.main.scale,
        backdropArgb: UInt32 = 0xFF000000,
        stateGroup: SharedStateGroup? = nil,
        restoredState: String? = nil
    ) -> ImpastoSurface? {
        guard let surf = ImpastoSurface(
            window: self,
            bounds: bounds,
            scale: scale,
            backdropArgb: backdropArgb,
            stateGroup: stateGroup,
            restoredState: restoredState
        ) else {
            return nil
        }
        for (kind, factory) in platformViewFactories {
            surf.registerPlatformView(kind, factory: factory)
        }
        surfaces.append(WeakSurfaceBox(surf))
        return surf
    }

    public func openURL(_ url: URL) {
        if runtime?.routeToPlugin(url) == true { return }
        guard let h = handle else { return }
        url.absoluteString.withCString { impasto_ios_window_open_url(h, $0) }
    }

    @discardableResult
    public func emitPluginEvent(topic: String, payload: String) -> Bool {
        guard let h = handle else { return false }
        return topic.withCString { t in
            payload.withCString { p in impasto_ios_window_service_event(h, t, p) }
        }
    }

    public func close() {
        frameClock.disconnect()
        for surf in liveSurfaces() {
            surf.close()
        }
        surfaces.removeAll()
        if let h = handle {
            handle = nil
            impasto_ios_window_close(h)
        }
    }

    deinit {
        guard let h = handle else { return }
        let address = UInt(bitPattern: h)
        DispatchQueue.main.async {
            impasto_ios_window_close(OpaquePointer(bitPattern: address))
        }
    }

    var primarySurface: ImpastoSurface? {
        liveSurfaces().first
    }

    func registerPlatformView(_ kind: String, factory: @escaping (UInt64) -> UIView) {
        platformViewFactories[kind] = factory
        for surf in liveSurfaces() {
            surf.registerPlatformView(kind, factory: factory)
        }
    }

    func unregisterPlatformView(_ kind: String) {
        platformViewFactories.removeValue(forKey: kind)
        for surf in liveSurfaces() {
            surf.unregisterPlatformView(kind)
        }
    }

    func unregisterExternalTexture(named name: String) {
        for surf in liveSurfaces() {
            surf.unregisterExternalTexture(named: name)
        }
    }

    func withEventDispatch<R>(_ body: () -> R) -> R {
        frameClock.withEventDispatch(body)
    }

    func setLifecycle(_ state: Lifecycle, focused: Bool) {
        guard let h = handle else { return }
        let changed = lifecycle != state
        if changed {
            lifecycle = state
            impasto_ios_window_lifecycle(h, state.rawValue)
        }
        if self.focused != focused {
            self.focused = focused
            impasto_ios_window_focus(h, focused)
        }
        if changed {
            let activity: ImpastoSceneActivity = switch state {
            case .detached: .detached
            case .resumed: .foreground
            case .inactive: .inactive
            case .hidden: .hidden
            case .paused: .background
            }
            runtime?.notifySceneActivityChanged(activity)
        }
    }

    func bindScene(_ scene: UIWindowScene) {
        guard let h = handle else { return }
        if display !== scene.screen {
            display = scene.screen
            displayID = DisplayIdentifiers.identifier(for: scene.screen)
            frameClock.bind(to: scene)
            refreshRate = nil
        }
        let rawRate = scene.screen.maximumFramesPerSecond
        let phoneUnlocked = UIDevice.current.userInterfaceIdiom != .phone || proMotionEnabledOnPhone
        var rate = phoneUnlocked ? rawRate : min(rawRate, 60)
        if ProcessInfo.processInfo.isLowPowerModeEnabled {
            rate = min(rate, 60)
        }
        rate = max(rate, 1)
        if refreshRate != rate {
            refreshRate = rate
            frameClock.updateMaximumRate(rate)
            impasto_ios_window_display(h, displayID, Float(rate))
        }
        updatePowerSource()
    }

    func updatePowerSource() {
        guard let h = handle else { return }
        let batteryState = UIDevice.current.batteryState
        let external = batteryState == .charging || batteryState == .full
        if onExternalPower != external {
            onExternalPower = external
            impasto_ios_window_power_source(h, external)
        }
    }

    func updateSettings(for traits: UITraitCollection) {
        guard let h = handle else { return }
        let locale = Locale.current.identifier
        let body = UIFontMetrics.default.scaledValue(for: 17, compatibleWith: traits)
        let textScale = Float(max(0.5, min(body / 17.0, 4.0)))
        let dark = traits.userInterfaceStyle == .dark
        let reduceMotion = UIAccessibility.isReduceMotionEnabled
        let boldText = UIAccessibility.isBoldTextEnabled
        let highContrast = traits.accessibilityContrast == .high
        locale.withCString {
            impasto_ios_window_settings(h, $0, textScale, dark, reduceMotion, boldText, highContrast)
        }
    }

    var currentLifecycle: Lifecycle {
        lifecycle ?? .detached
    }

    fileprivate func receive(_ kind: UInt32, value: UInt64, message: String) {
        switch kind {
        case UInt32(IMPASTO_IOS_EVENT_FRAME_REQUESTED):
            let parts = message.split(separator: "|", maxSplits: 1)
            let order = parts.first.flatMap { UInt64($0) } ?? 0
            let cadence = parts.count > 1 ? String(parts[1]) : ""
            frameClock.request(value, order: order, cadence: cadence)
        case UInt32(IMPASTO_IOS_EVENT_FRAME_CANCELLED):
            let order = UInt64(message) ?? 0
            frameClock.cancel(value, order: order)
        case UInt32(IMPASTO_IOS_EVENT_BACK_ENABLED):
            backEnabled = value != 0
        case UInt32(IMPASTO_IOS_EVENT_BACK_UNHANDLED):
            primaryViewController?.returnToNativeContainer()
        case UInt32(IMPASTO_IOS_EVENT_SERVICE_REQUEST):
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
                window: self,
                pending: { [weak self] in
                    self?.handle == h && impasto_ios_window_service_pending(h, value)
                },
                finish: { [weak self] status, payload in
                    guard self?.handle == h else { return false }
                    return withOptionalCString(payload) {
                        impasto_ios_window_service_result(h, value, status, $0)
                    }
                }
            )
            runtime?.dispatchNativeRequest(request)
        default:
            break
        }
    }

    private func liveSurfaces() -> [ImpastoSurface] {
        surfaces.removeAll { $0.value == nil }
        return surfaces.compactMap(\.value)
    }
}

@MainActor
private enum DisplayIdentifiers {
    static let identifiers = NSMapTable<UIScreen, NSNumber>.weakToStrongObjects()
    static var next: Int32 = 0

    static func identifier(for display: UIScreen) -> Int32 {
        if let existing = identifiers.object(forKey: display) { return existing.int32Value }
        next &+= 1
        identifiers.setObject(NSNumber(value: next), forKey: display)
        return next
    }
}

@MainActor
private final class FrameClock: NSObject {
    private var lifetime: DisplayLinkLifetime?
    private var latestOrder: UInt64 = 0
    private var token: UInt64?
    private var dispatchingEventDepth = 0
    private var unpausedInCurrentEvent = false
    private var stagedShortCircuit: (token: UInt64, start: CFTimeInterval, target: CFTimeInterval)?
    private var shortCircuitFloor: CFTimeInterval = 0
    private var maximumRate: Float = 60
    private var actualRate: Double = 60
    private var cadence = ""
    private var idleTicks = 0
    private static let idleTickLimit = 4
    private let pulse: (UInt64, CFTimeInterval, CFTimeInterval) -> Void

    init(pulse: @escaping (UInt64, CFTimeInterval, CFTimeInterval) -> Void) {
        self.pulse = pulse
    }

    func bind(to scene: UIWindowScene) {
        invalidateLink()
        let target = FrameClockTarget(self)
        let selector = #selector(FrameClockTarget.tick(_:))
        let link: CADisplayLink
        #if compiler(>=6.4)
        if #available(iOS 27.0, *) {
            link = scene.displayLink(target: target, selector: selector)
                ?? CADisplayLink(target: target, selector: selector)
        } else {
            link = scene.screen.displayLink(withTarget: target, selector: selector)
                ?? CADisplayLink(target: target, selector: selector)
        }
        #else
        link = scene.screen.displayLink(withTarget: target, selector: selector)
            ?? CADisplayLink(target: target, selector: selector)
        #endif
        link.isPaused = (token == nil && stagedShortCircuit == nil)
        link.add(to: .main, forMode: .common)
        lifetime = DisplayLinkLifetime(link)
        configureRate()
    }

    func updateMaximumRate(_ rate: Int) {
        maximumRate = max(Float(rate), 1)
        actualRate = Double(maximumRate)
        configureRate()
    }

    func withEventDispatch<R>(_ body: () -> R) -> R {
        if dispatchingEventDepth == 0 {
            unpausedInCurrentEvent = false
        }
        dispatchingEventDepth += 1
        let result = body()
        dispatchingEventDepth -= 1
        if dispatchingEventDepth == 0 {
            unpausedInCurrentEvent = false
            if let staged = stagedShortCircuit {
                stagedShortCircuit = nil
                shortCircuitFloor = staged.start
                let duration = staged.target - staged.start
                os_signpost(
                    .event, log: renderLog, name: "Display Link (Short-Circuit)",
                    "token=%llu period_ms=%.2f hz=%.0f",
                    staged.token, duration * 1000, max(Double(maximumRate), 1.0)
                )
                pulse(staged.token, staged.start, staged.target)
            }
        }
        return result
    }

    private func parsedRange() -> CAFrameRateRange {
        let cap = max(maximumRate, 1)
        let parts = cadence.split(separator: ",").compactMap { Float($0) }
        if parts.count == 3, parts.allSatisfy({ $0.isFinite && $0 > 0 }) {
            let maxRate = min(parts[1], cap)
            let minRate = min(parts[0], maxRate)
            let prefRate = min(max(parts[2], minRate), maxRate)
            return CAFrameRateRange(minimum: minRate, maximum: maxRate, preferred: prefRate)
        }
        let minRate = min(max(cap * 0.5, 60), cap)
        return CAFrameRateRange(minimum: minRate, maximum: cap, preferred: cap)
    }

    private func configureRate() {
        guard let link = lifetime?.link else { return }
        let range = parsedRange()
        if link.preferredFrameRateRange != range {
            link.preferredFrameRateRange = range
        }
    }

    func request(_ token: UInt64, order: UInt64, cadence: String) {
        guard Int64(bitPattern: order &- latestOrder) > 0 else { return }
        latestOrder = order
        stagedShortCircuit = nil
        idleTicks = Self.idleTickLimit
        if self.cadence != cadence {
            self.cadence = cadence
            configureRate()
        }
        if let link = lifetime?.link {
            if link.isPaused {
                link.isPaused = false
                if dispatchingEventDepth > 0 {
                    unpausedInCurrentEvent = true
                }
            }
            if dispatchingEventDepth > 0 && unpausedInCurrentEvent {
                self.token = nil
                let start = CACurrentMediaTime()
                let hz = max(Double(maximumRate), 1.0)
                let target = start + 1.0 / hz
                stagedShortCircuit = (token, start, target)
                return
            }
        }
        self.token = token
    }

    func cancel(_ request: UInt64, order: UInt64) {
        guard Int64(bitPattern: order &- latestOrder) > 0 else { return }
        latestOrder = order
        if token == request { token = nil }
        if stagedShortCircuit?.token == request { stagedShortCircuit = nil }
    }

    private func invalidateLink() {
        lifetime?.invalidate()
        lifetime = nil
    }

    func disconnect() {
        latestOrder = 0
        token = nil
        unpausedInCurrentEvent = false
        stagedShortCircuit = nil
        shortCircuitFloor = 0
        invalidateLink()
    }

    fileprivate func tick(_ link: CADisplayLink) {
        guard lifetime?.link === link else { return }
        let rawTimestamp = link.timestamp
        if shortCircuitFloor > 0 {
            if rawTimestamp.isFinite && rawTimestamp > 0 && rawTimestamp < shortCircuitFloor {
                return
            }
            shortCircuitFloor = 0
        }
        guard let token else {
            idleTicks = max(0, idleTicks - 1)
            if idleTicks == 0 { link.isPaused = true }
            return
        }
        idleTicks = Self.idleTickLimit
        self.token = nil
        let start = (rawTimestamp.isFinite && rawTimestamp > 0) ? rawTimestamp : CACurrentMediaTime()
        let fallbackHz = max(actualRate, 1.0)
        let rawTarget = link.targetTimestamp
        let rawDuration: Double
        if rawTarget.isFinite && rawTarget > start {
            let delta = rawTarget - start
            rawDuration = (delta >= 1.0 / 1000.0 && delta <= 1.0) ? delta : 1.0 / fallbackHz
        } else {
            rawDuration = 1.0 / fallbackHz
        }
        let snappedHz = min(max((1.0 / rawDuration).rounded(), 1.0), 1000.0)
        actualRate = snappedHz
        let duration = 1.0 / snappedHz
        let target = start + duration
        os_signpost(.event, log: renderLog, name: "Display Link", "token=%llu period_ms=%.2f hz=%.0f", token, duration * 1000, snappedHz)
        pulse(token, start, target)
    }
}

@MainActor
private final class FrameClockTarget: NSObject {
    weak var clock: FrameClock?
    init(_ clock: FrameClock) { self.clock = clock }
    @objc func tick(_ link: CADisplayLink) { clock?.tick(link) }
}

private final class DisplayLinkLifetime {
    private(set) var link: CADisplayLink?
    init(_ link: CADisplayLink) { self.link = link }
    @MainActor func invalidate() { link?.invalidate(); link = nil }
    deinit { link?.invalidate() }
}

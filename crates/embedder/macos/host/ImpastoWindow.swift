import AppKit
import CImpastoMacOS
import CoreGraphics
import Foundation

private final class WindowCallbackBox {
    weak var window: ImpastoWindow?
    init(_ window: ImpastoWindow) { self.window = window }
}

private final class WeakSurfaceBox {
    weak var value: ImpastoSurface?
    init(_ value: ImpastoSurface) { self.value = value }
}

/// Control-inverted macOS window adapter (`ImpastoWindow`).
///
/// Observes `NSWindow` solely via `NotificationCenter` — NEVER overwrites
/// `NSWindow.delegate` or `NSApplication.shared.delegate`.
@MainActor
public final class ImpastoWindow {
    public private(set) weak var runtime: ImpastoRuntime?
    public private(set) weak var nsWindow: NSWindow?
    private(set) var handle: OpaquePointer?
    private var observers: [NSObjectProtocol] = []
    private var surfaces: [WeakSurfaceBox] = []
    private var platformViewFactories: [String: (UInt64) -> NSView] = [:]

    public var onBackEnabledChanged: ((Bool) -> Void)?
    public var onUnhandledBack: (() -> Void)?

    init?(runtime: ImpastoRuntime, nsWindow: NSWindow) {
        guard let rtHandle = runtime.handle else { return nil }
        self.runtime = runtime
        self.nsWindow = nsWindow
        self.platformViewFactories = runtime.currentPlatformViewFactories()

        let box = WindowCallbackBox(self)
        let ctx = Unmanaged.passRetained(box).toOpaque()
        var callbacks = ImpastoMacOSWindowCallbacks(
            context: ctx,
            back_enabled_changed: { context, enabled in
                guard let context else { return }
                let box = Unmanaged<WindowCallbackBox>.fromOpaque(context).takeUnretainedValue()
                MainActor.assumeIsolated { box.window?.onBackEnabledChanged?(enabled) }
            },
            unhandled_back: { context in
                guard let context else { return }
                let box = Unmanaged<WindowCallbackBox>.fromOpaque(context).takeUnretainedValue()
                MainActor.assumeIsolated { box.window?.onUnhandledBack?() }
            },
            window_drag_regions: { context, jsonPtr in
                guard let context, let jsonPtr else { return }
                let box = Unmanaged<WindowCallbackBox>.fromOpaque(context).takeUnretainedValue()
                let json = String(cString: jsonPtr)
                let regions = ImpastoDragRegion.decodeArray(json: json)
                MainActor.assumeIsolated { box.window?.applyDragRegions(regions) }
            },
            open_url: { context, urlPtr in
                guard let context, let urlPtr, let url = URL(string: String(cString: urlPtr)) else { return }
                let box = Unmanaged<WindowCallbackBox>.fromOpaque(context).takeUnretainedValue()
                MainActor.assumeIsolated { _ = box.window?.runtime?.dispatchOpenURL(url) }
            },
            service_request: { context, id, opPtr, payloadPtr in
                guard let context, let opPtr, let payloadPtr else { return }
                let box = Unmanaged<WindowCallbackBox>.fromOpaque(context).takeUnretainedValue()
                let op = String(cString: opPtr)
                let payload = String(cString: payloadPtr)
                MainActor.assumeIsolated { box.window?.handleServiceRequest(id: id, operation: op, payload: payload) }
            },
            release: { context in
                guard let context else { return }
                Unmanaged<WindowCallbackBox>.fromOpaque(context).release()
            }
        )
        guard let created = impasto_macos_window_create(rtHandle, &callbacks) else {
            return nil
        }
        self.handle = created
        installObservers(for: nsWindow)
        syncWindowState()
    }

    public func createSurface(
        bounds: CGRect = .zero,
        scale: CGFloat? = nil,
        backdropArgb: UInt32 = 0xFF000000,
        stateGroup: SharedStateGroup? = nil,
        restoredState: String? = nil
    ) -> ImpastoSurface? {
        let effectiveScale = scale ?? nsWindow?.backingScaleFactor ?? NSScreen.main?.backingScaleFactor ?? 2.0
        guard let surf = ImpastoSurface(
            window: self,
            bounds: bounds,
            scale: effectiveScale,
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
        guard let h = handle else { return }
        url.absoluteString.withCString { impasto_macos_window_open_url(h, $0) }
    }

    @discardableResult
    public func emitPluginEvent(topic: String, payload: String) -> Bool {
        guard let h = handle else { return false }
        return topic.withCString { t in
            payload.withCString { p in impasto_macos_window_service_event(h, t, p) }
        }
    }

    public func close() {
        for observer in observers {
            NotificationCenter.default.removeObserver(observer)
        }
        observers.removeAll()
        for surf in liveSurfaces() {
            surf.close()
        }
        surfaces.removeAll()
        if let h = handle {
            handle = nil
            impasto_macos_window_close(h)
        }
    }

    deinit {
        if let h = handle {
            impasto_macos_window_close(h)
        }
    }

    var primarySurface: ImpastoSurface? {
        liveSurfaces().first
    }

    func registerPlatformView(_ kind: String, factory: @escaping (UInt64) -> NSView) {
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

    private func liveSurfaces() -> [ImpastoSurface] {
        surfaces.removeAll { $0.value == nil }
        return surfaces.compactMap(\.value)
    }

    private func handleServiceRequest(id: UInt64, operation: String, payload: String) {
        guard let h = handle, impasto_macos_window_service_pending(h, id) else { return }
        let request = ImpastoNativeRequest(
            id: id,
            operation: operation,
            payload: payload,
            window: self,
            pending: { [weak self] in
                guard let h = self?.handle else { return false }
                return impasto_macos_window_service_pending(h, id)
            },
            finish: { [weak self] status, value in
                guard let h = self?.handle else { return false }
                return withOptionalCString(value) {
                    impasto_macos_window_service_result(h, id, status, $0)
                }
            }
        )
        runtime?.dispatchNativeRequest(request)
    }

    private func applyDragRegions(_ regions: [ImpastoDragRegion]) {
        for surf in liveSurfaces() {
            surf.applyDragRegions(regions)
        }
    }

    private func installObservers(for window: NSWindow) {
        let center = NotificationCenter.default
        let names: [Notification.Name] = [
            NSWindow.didBecomeKeyNotification,
            NSWindow.didResignKeyNotification,
            NSWindow.didMiniaturizeNotification,
            NSWindow.didDeminiaturizeNotification,
            NSWindow.didChangeOcclusionStateNotification,
            NSWindow.didChangeScreenNotification,
            NSWindow.didChangeBackingPropertiesNotification,
            NSWindow.didResizeNotification,
            NSWindow.didEnterFullScreenNotification,
            NSWindow.didExitFullScreenNotification,
            NSWindow.willCloseNotification,
        ]
        for name in names {
            let token = center.addObserver(forName: name, object: window, queue: .main) { [weak self] note in
                MainActor.assumeIsolated {
                    if note.name == NSWindow.willCloseNotification {
                        self?.close()
                    } else {
                        self?.syncWindowState()
                    }
                }
            }
            observers.append(token)
        }
        let powerToken = center.addObserver(
            forName: Notification.Name.NSProcessInfoPowerStateDidChange,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.syncWindowState()
            }
        }
        observers.append(powerToken)
    }

    func syncWindowState() {
        guard let h = handle, let win = nsWindow else { return }
        let visible = win.isVisible && !win.isMiniaturized && win.occlusionState.contains(.visible)
        let lifecycle: UInt32 = if !visible {
            0
        } else if win.isKeyWindow {
            2
        } else {
            1
        }
        impasto_macos_window_set_lifecycle(h, lifecycle)
        impasto_macos_window_set_focus(h, win.isKeyWindow)

        let screen = win.screen ?? NSScreen.main
        let displayId = (screen?.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.int32Value ?? 0
        let rawRate = max(1, screen?.maximumFramesPerSecond ?? 60)
        let effectiveRate = ProcessInfo.processInfo.isLowPowerModeEnabled ? min(rawRate, 60) : rawRate
        impasto_macos_window_attach_display_link(
            h,
            Unmanaged.passUnretained(win).toOpaque(),
            UInt32(effectiveRate)
        )
        impasto_macos_window_update_display(h, displayId, Float(effectiveRate))

        let contentBounds = win.contentView?.bounds ?? .zero
        let scale = Float(win.backingScaleFactor > 0 ? win.backingScaleFactor : 2.0)
        let fullscreen = win.styleMask.contains(.fullScreen)
        let titlebarRect = measureDefaultTitlebarRect(for: win, contentBounds: contentBounds, fullscreen: fullscreen)
        for surf in liveSurfaces() {
            surf.setDefaultTitlebarRect(titlebarRect)
        }
        impasto_macos_window_update_insets(
            h,
            Float(contentBounds.width),
            Float(contentBounds.height),
            scale,
            0, Float(fullscreen ? 0 : titlebarRect.height), 0, 0,
            Float(titlebarRect.origin.x),
            Float(titlebarRect.origin.y),
            Float(titlebarRect.size.width),
            Float(titlebarRect.size.height),
            fullscreen
        )

        let appearance = win.effectiveAppearance.bestMatch(from: [.darkAqua, .aqua])
        let dark = appearance == .darkAqua
        let locale = Locale.current.identifier
        locale.withCString { loc in
            impasto_macos_window_update_settings(
                h,
                loc,
                1.0,
                dark,
                NSWorkspace.shared.accessibilityDisplayShouldReduceMotion,
                false,
                NSWorkspace.shared.accessibilityDisplayShouldIncreaseContrast
            )
        }
    }

    private func measureDefaultTitlebarRect(
        for window: NSWindow,
        contentBounds: CGRect,
        fullscreen: Bool
    ) -> CGRect {
        guard !fullscreen, window.styleMask.contains(.fullSizeContentView),
              let contentView = window.contentView
        else { return .zero }
        let barHeight = max(0, contentBounds.height - window.contentLayoutRect.height)
        guard barHeight > 0, contentBounds.width > 0 else { return .zero }
        var minX = CGFloat.infinity
        var maxX = -CGFloat.infinity
        let kinds: [NSWindow.ButtonType] = [.closeButton, .miniaturizeButton, .zoomButton]
        for kind in kinds {
            guard let button = window.standardWindowButton(kind), !button.isHidden else { continue }
            let rect = contentView.convert(button.frame, from: button.superview)
            if rect.width > 0, rect.height > 0 {
                minX = min(minX, rect.minX)
                maxX = max(maxX, rect.maxX)
            }
        }
        let width = contentBounds.width
        let x: CGFloat
        let w: CGFloat
        if minX.isFinite, maxX.isFinite, maxX > minX {
            if minX < width * 0.5 {
                let start = min(max(maxX, 0), width)
                x = start
                w = max(0, width - start)
            } else {
                x = 0
                w = min(max(minX, 0), width)
            }
        } else {
            x = 0
            w = width
        }
        return w > 0 ? CGRect(x: x, y: 0, width: w, height: barHeight) : .zero
    }
}

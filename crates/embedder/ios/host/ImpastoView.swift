#if SWIFT_PACKAGE
import CImpastoIOS
#endif
import UIKit

/// Embeddable UIKit view rendering one `ImpastoSurface` directly inside any native
/// `UIViewController` hierarchy (cards, tabs, split panes, modal sheets).
@MainActor
public final class ImpastoView: UIView, MetalViewOwner {
    public let surface: ImpastoSurface
    private let metalView = MetalView()
    private weak var observedScene: UIWindowScene?
    private var sceneLifecycle: Lifecycle?
    private var observersInstalled = false

    public init(surface: ImpastoSurface, frame: CGRect = .zero) {
        self.surface = surface
        super.init(frame: frame)
        metalView.owner = self
        metalView.embeddedSurface = surface
        metalView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(metalView)
        NSLayoutConstraint.activate([
            metalView.leadingAnchor.constraint(equalTo: leadingAnchor),
            metalView.trailingAnchor.constraint(equalTo: trailingAnchor),
            metalView.topAnchor.constraint(equalTo: topAnchor),
            metalView.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
        installObservers()
        if #available(iOS 17.0, *) {
            registerForTraitChanges([
                UITraitUserInterfaceStyle.self,
                UITraitAccessibilityContrast.self,
                UITraitDisplayScale.self,
                UITraitPreferredContentSizeCategory.self,
            ]) { (self: ImpastoView, _) in
                self.surface.window?.updateSettings(for: self.traitCollection)
                self.refreshEmbeddedSurface()
            }
        }
    }

    @available(*, unavailable)
    public required init?(coder: NSCoder) {
        fatalError("Use init(surface:frame:)")
    }

    deinit {
        NotificationCenter.default.removeObserver(self)
    }

    public override var isHidden: Bool {
        didSet {
            guard isHidden != oldValue else { return }
            refreshEmbeddedSurface()
        }
    }

    public override func traitCollectionDidChange(_ previousTraitCollection: UITraitCollection?) {
        super.traitCollectionDidChange(previousTraitCollection)
        if #unavailable(iOS 17.0) {
            surface.window?.updateSettings(for: traitCollection)
            refreshEmbeddedSurface()
        }
    }

    var hasActiveTextInput: Bool { false }

    private var presentation: Lifecycle {
        guard let scene = metalView.window?.windowScene else { return .detached }
        if isHidden || metalView.window?.isHidden == true {
            return .hidden
        }
        if observedScene === scene, let sceneLifecycle {
            return sceneLifecycle
        }
        switch scene.activationState {
        case .foregroundActive: return .resumed
        case .foregroundInactive: return .inactive
        case .background: return .paused
        case .unattached: return .detached
        @unknown default: return .hidden
        }
    }

    var hasWindowFocus: Bool {
        presentation == .resumed && metalView.window?.isKeyWindow == true
    }

    func surfaceWindowChanged() {
        let scene = metalView.window?.windowScene
        if observedScene !== scene {
            observedScene = scene
            sceneLifecycle = nil
        }
        refreshEmbeddedSurface()
    }

    func surfaceGeometryChanged() {
        refreshEmbeddedSurface()
    }

    func refreshKeyboardGeometry() {}

    func focusDefaultInput() {
        guard hasWindowFocus, !metalView.isFirstResponder else { return }
        metalView.becomeFirstResponder()
    }

    func pointer(_ sample: PointerSample, history: [ImpastoIOSPointerPoint]) -> Bool {
        surface.pointer(nil, sample, history: history)
    }

    func key(name: String, modifiers: UInt32, released: Bool) -> Bool {
        surface.key(nil, name: name, modifiers: modifiers, released: released, embeddedFocused: hasWindowFocus)
    }

    func performAccessibilityScroll(_ direction: UIAccessibilityScrollDirection) -> Bool {
        false
    }

    func refreshEmbeddedSurface() {
        let state = presentation
        if state == .detached || state == .hidden || state == .paused {
            metalView.cancelPointers()
        }
        surface.inspectEmbeddedView(
            metalView,
            lifecycle: state,
            focused: hasWindowFocus,
            traits: traitCollection
        )
    }

    private func installObservers() {
        guard !observersInstalled else { return }
        observersInstalled = true
        let notifications = NotificationCenter.default
        for name in [
            UIScene.didActivateNotification,
            UIScene.willDeactivateNotification,
            UIScene.willEnterForegroundNotification,
            UIScene.didEnterBackgroundNotification,
            UIScene.didDisconnectNotification,
        ] {
            notifications.addObserver(self, selector: #selector(sceneChanged(_:)), name: name, object: nil)
        }
        for name in [
            UIWindow.didBecomeKeyNotification,
            UIWindow.didResignKeyNotification,
            UIWindow.didBecomeVisibleNotification,
            UIWindow.didBecomeHiddenNotification,
        ] {
            notifications.addObserver(self, selector: #selector(windowFocusChanged(_:)), name: name, object: nil)
        }
        notifications.addObserver(
            self, selector: #selector(screenModeChanged(_:)), name: UIScreen.modeDidChangeNotification, object: nil
        )
        for name in [
            Notification.Name.NSProcessInfoPowerStateDidChange,
            ProcessInfo.thermalStateDidChangeNotification,
            UIDevice.batteryStateDidChangeNotification,
        ] {
            notifications.addObserver(self, selector: #selector(powerStateChanged), name: name, object: nil)
        }
        for name in [
            UIAccessibility.reduceMotionStatusDidChangeNotification,
            UIAccessibility.boldTextStatusDidChangeNotification,
            UIContentSizeCategory.didChangeNotification,
            NSLocale.currentLocaleDidChangeNotification,
        ] {
            notifications.addObserver(self, selector: #selector(settingsChanged), name: name, object: nil)
        }
    }

    @objc private func sceneChanged(_ notification: Notification) {
        guard let scene = metalView.window?.windowScene, notification.object as? UIScene === scene else { return }
        observedScene = scene
        switch notification.name {
        case UIScene.didActivateNotification:
            sceneLifecycle = .resumed
        case UIScene.willDeactivateNotification, UIScene.willEnterForegroundNotification:
            sceneLifecycle = .inactive
        case UIScene.didEnterBackgroundNotification:
            sceneLifecycle = .paused
        case UIScene.didDisconnectNotification:
            sceneLifecycle = .detached
        default:
            return
        }
        refreshEmbeddedSurface()
    }

    @objc private func windowFocusChanged(_ notification: Notification) {
        guard let window = metalView.window, notification.object as? UIWindow === window else { return }
        refreshEmbeddedSurface()
    }

    @objc private func screenModeChanged(_ notification: Notification) {
        guard let screen = metalView.window?.windowScene?.screen,
              notification.object as? UIScreen === screen
        else { return }
        refreshEmbeddedSurface()
    }

    @objc nonisolated private func powerStateChanged() {
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.surface.window?.updatePowerSource()
                self.refreshEmbeddedSurface()
            }
        }
    }

    @objc private func settingsChanged() {
        surface.window?.updateSettings(for: traitCollection)
    }
}

import AppKit
import CImpastoMacOS
import Foundation

/// Thin single-window AppKit shell built strictly on top of `ImpastoRuntime` /
/// `ImpastoWindow` / `ImpastoSurface` / `ImpastoScriptContext`.
@MainActor
public final class ImpastoWindowController: NSWindowController {
    public let runtime: ImpastoRuntime
    public let impastoWindow: ImpastoWindow
    public let surface: ImpastoSurface
    public let scriptContext: ImpastoScriptContext
    public let impastoView: ImpastoView

    public init?(
        runtime: ImpastoRuntime,
        scriptPath: String? = nil,
        assetsDirectory: String? = nil,
        initialURL: String? = nil,
        title: String = Bundle.main.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String
            ?? Bundle.main.object(forInfoDictionaryKey: "CFBundleName") as? String
            ?? "Impasto",
        contentSize: NSSize = NSSize(width: 960, height: 680)
    ) {
        let resolvedScript = scriptPath ?? Self.defaultBundledScript()
        guard let resolvedScript else { return nil }
        let resolvedAssets = assetsDirectory ?? Self.defaultBundledAssets()

        let nsWindow = NSWindow(
            contentRect: NSRect(origin: .zero, size: contentSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        nsWindow.title = title
        nsWindow.acceptsMouseMovedEvents = true
        nsWindow.center()

        guard let impastoWindow = runtime.createWindow(for: nsWindow),
              let surface = impastoWindow.createSurface(
                  bounds: CGRect(origin: .zero, size: contentSize),
                  scale: nsWindow.backingScaleFactor
              ),
              let scriptContext = runtime.createScriptContext(
                  scriptPath: resolvedScript,
                  assetsDirectory: resolvedAssets,
                  initialURL: initialURL
              )
        else {
            return nil
        }

        self.runtime = runtime
        self.impastoWindow = impastoWindow
        self.surface = surface
        self.scriptContext = scriptContext
        self.impastoView = ImpastoView(surface: surface, frame: NSRect(origin: .zero, size: contentSize))
        super.init(window: nsWindow)

        nsWindow.contentView = impastoView
        impastoWindow.syncWindowState()
        surface.onRequestExit = { [weak nsWindow] in nsWindow?.close() }
        scriptContext.prepare { [weak self, weak surface, weak scriptContext] result in
            guard let self, let surface, let scriptContext,
                  self.surface === surface,
                  self.scriptContext === scriptContext,
                  surface.handle != nil,
                  scriptContext.handle != nil
            else { return }
            switch result {
            case .success:
                let generation = surface.attachScript(scriptContext, restoreFromSurfaceState: true)
                if generation == 0 {
                    NSLog("ImpastoWindowController failed to attach prepared script context")
                    self.window?.close()
                }
            case .failure(let error):
                NSLog("ImpastoWindowController failed to prepare script context: %@", error.localizedDescription)
                self.window?.close()
            }
        }
    }

    @available(*, unavailable)
    public required init?(coder: NSCoder) {
        nil
    }

    /// Runs a standard single-window macOS Impasto application where AppKit owns `NSApplication.shared.run()`.
    public static func runApplication(
        config: ImpastoRuntimeConfig = ImpastoRuntimeConfig(),
        registerPlugins: (ImpastoRuntime) -> Void = { _ in }
    ) -> Int32 {
        _ = impasto_macos_install_app_plugins()
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        guard let runtime = ImpastoRuntime(config: config) else {
            return 1
        }
        registerPlugins(runtime)
        guard let controller = ImpastoWindowController(runtime: runtime) else {
            runtime.close()
            return 1
        }
        controller.showWindow(nil)
        app.activate(ignoringOtherApps: true)
        let closeObserver = NotificationCenter.default.addObserver(
            forName: NSWindow.willCloseNotification,
            object: controller.window,
            queue: .main
        ) { _ in
            MainActor.assumeIsolated {
                app.terminate(nil)
            }
        }
        app.run()
        NotificationCenter.default.removeObserver(closeObserver)
        runtime.close()
        return 0
    }

    private static func defaultBundledScript() -> String? {
        guard let res = Bundle.main.resourceURL else { return nil }
        let bin = res.appendingPathComponent("app.bin")
        if FileManager.default.fileExists(atPath: bin.path) { return bin.path }
        let js = res.appendingPathComponent("app.js")
        if FileManager.default.fileExists(atPath: js.path) { return js.path }
        return nil
    }

    private static func defaultBundledAssets() -> String? {
        Bundle.main.resourceURL?.appendingPathComponent("assets").path
    }
}

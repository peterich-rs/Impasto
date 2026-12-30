import Darwin
import ImpastoGeneratedPlugins

@main
struct App {
    @MainActor
    static func main() {
        _ = GeneratedPluginRegistrant.prepare()
        let code = ImpastoWindowController.runApplication { runtime in
            GeneratedPluginRegistrant.register(with: runtime)
        }
        exit(code)
    }
}

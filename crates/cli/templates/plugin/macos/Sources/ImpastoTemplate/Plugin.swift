import ImpastoHost

@MainActor
public final class Plugin: ImpastoPlugin {
    public let identifier = "@plugins/template"

    public static func register(with runtime: ImpastoRuntime) {
        runtime.registerPlugin(Plugin())
    }
}

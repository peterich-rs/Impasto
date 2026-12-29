import ImpastoHost
import ImpastoMediaSession

@MainActor
public enum AudioPlugin {
    public static func register(with runtime: ImpastoRuntime) {
        runtime.registerPlugin(MediaPlugin(identifier: "@impasto/audio"))
    }
}

import ImpastoHost
import ImpastoMediaSession

@MainActor
public enum AudioPlugin {
    public static func register(with host: ImpastoHost) {
        host.registerPlugin(MediaPlugin(identifier: "@impasto/audio"))
    }
}

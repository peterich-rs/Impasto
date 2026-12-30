import AVFoundation
import Foundation
import ImpastoHost

@MainActor
public final class MediaSessionPlugin: ImpastoPlugin {
  public let identifier = "@impasto/media-session"
  public static func register(with runtime: ImpastoRuntime) { runtime.registerPlugin(Self()) }
}

@MainActor
public protocol MediaOutput: AnyObject {
  func attach(_ item: AVPlayerItem)
  func update(playing: Bool)
  func close()
}

private struct Options: Decodable { var focusPolicy: String? }
private struct Creation: Decodable {
  let id: UInt64
  let suspended: Bool
  let options: Options
  let texture: String?
}
private struct Address: Decodable { let id: UInt64 }
private struct Input<T: Decodable>: Decodable { let value: T }
private struct Source: Decodable { let uri: String }
private struct Metadata: Encodable {
  let durationMs: UInt64?
  let width: UInt32?
  let height: UInt32?
}
private struct Event: Encodable {
  let state: String
  let positionMs: UInt64
  let durationMs: UInt64?
  let error: String?
}
private struct EventControl: Decodable { let topic: String }
private struct Configuration: Decodable {
  let category: String
  let mixWithOthers: Bool?
  let duckOthers: Bool?
}

#if os(iOS)
  /// AVAudioSession is process-wide even when audio and video belong to different windows.
  @MainActor
  private final class AudioSessionOwner {
    static let shared = AudioSessionOwner()
    private var category = AVAudioSession.Category.playback
    private var configuration: AVAudioSession.CategoryOptions = []
    private var leases: [ObjectIdentifier: String] = [:]

    func configure(_ value: Configuration) throws {
      switch value.category {
      case "playback": category = .playback
      case "ambient": category = .ambient
      case "playAndRecord": category = .playAndRecord
      default: throw MediaFailure("Unsupported audio category")
      }
      configuration = []
      if value.mixWithOthers == true { configuration.insert(.mixWithOthers) }
      if value.duckOthers == true { configuration.insert(.duckOthers) }
      try apply()
    }
    func acquire(_ owner: AnyObject, policy: String) throws {
      guard policy != "none" else { return }
      let key = ObjectIdentifier(owner)
      if leases[key] == policy { return }
      leases[key] = policy
      do {
        try apply()
        try AVAudioSession.sharedInstance().setActive(true)
      } catch {
        leases.removeValue(forKey: key)
        throw error
      }
    }
    func release(_ owner: AnyObject) {
      guard leases.removeValue(forKey: ObjectIdentifier(owner)) != nil else { return }
      if leases.isEmpty {
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
      } else {
        try? apply()
      }
    }
    private func apply() throws {
      var options = configuration
      if !leases.values.contains("exclusive") {
        if leases.values.contains("duck") {
          options.insert(.duckOthers)
        } else if leases.values.contains("mix") {
          options.insert(.mixWithOthers)
        }
      }
      try AVAudioSession.sharedInstance().setCategory(category, options: options)
    }
  }
#endif

@MainActor
public class MediaPlugin: ImpastoPlugin {
  public let identifier: String
  private weak var host: ImpastoRuntime?
  private var players: [UInt64: Playback] = [:]
  public typealias OutputFactory = @MainActor (ImpastoRuntime, String, AVPlayer) throws -> MediaOutput
  private let output: OutputFactory?

  public init(identifier: String, output: OutputFactory? = nil) {
    self.identifier = identifier
    self.output = output
  }

  public func installed(in runtime: ImpastoRuntime) { self.host = runtime }
  public func detached() {
    for player in players.values { player.close() }
    players.removeAll()
  }
  public func uninstalled() { detached() }

  public func handle(_ request: ImpastoNativeRequest) -> Bool {
    do {
      if request.operation == "@impasto/events/start" || request.operation == "@impasto/events/stop"
      {
        let control = try request.decodeJSON(EventControl.self)
        let prefix = "\(identifier)/events-"
        guard control.topic.hasPrefix(prefix),
          let id = UInt64(control.topic.dropFirst(prefix.count))
        else { return false }
        players[id]?.watching = request.operation.hasSuffix("/start")
        request.resolve()
        if players[id]?.watching == true { players[id]?.emit() }
        return true
      }
      guard request.operation.hasPrefix(identifier + "/") else { return false }
      let action = String(request.operation.dropFirst(identifier.count + 1))
      if action == "configure" {
        let value = try request.decodeJSON(Configuration.self)
        #if os(iOS)
          try AudioSessionOwner.shared.configure(value)
        #endif
        request.resolve()
        return true
      }
      let id = try request.decodeJSON(Address.self).id
      if action == "create", let host {
        let value = try request.decodeJSON(Creation.self)
        guard players[id] == nil else { throw MediaFailure("Duplicate player") }
        let player = AVPlayer()
        let sink = try value.texture.flatMap { try output?(host, $0, player) }
        players[id] = Playback(
          player, sink, policy: value.options.focusPolicy ?? "exclusive", suspended: value.suspended
        ) { [weak host, identifier] event in
          if let data = try? JSONEncoder().encode(event) {
            _ = host?.emitPluginEvent(
              topic: "\(identifier)/events-\(id)", payload: String(decoding: data, as: UTF8.self))
          }
        }
        request.resolve()
      } else if action == "close" {
        players.removeValue(forKey: id)?.close()
        request.resolve()
      } else if let player = players[id] {
        try player.handle(action, request)
      } else {
        request.fail(code: "closed", message: "Player closed")
      }
    } catch { request.fail(code: "platform", message: error.localizedDescription) }
    return true
  }
}

public struct MediaFailure: LocalizedError {
  public let errorDescription: String?
  public init(_ description: String) { errorDescription = description }
}

@MainActor
private final class Playback {
  let player: AVPlayer
  let output: MediaOutput?
  let policy: String
  private let publish: (Event) -> Void
  private var desired = false
  private var interrupted = false
  private var suspended: Bool
  private var looping = false
  private var rate: Float = 1
  private var pending: ImpastoNativeRequest?
  private var status: NSKeyValueObservation?
  private var playbackStatus: NSKeyValueObservation?
  private var observer: Any?
  private var notifications: [NSObjectProtocol] = []
  private var ended: NSObjectProtocol?
  private var state = "idle"
  private var failure: String?
  var watching = false

  init(
    _ player: AVPlayer, _ output: MediaOutput?, policy: String, suspended: Bool,
    publish: @escaping (Event) -> Void
  ) {
    self.player = player
    self.output = output
    self.policy = policy
    self.suspended = suspended
    self.publish = publish
    observer = player.addPeriodicTimeObserver(
      forInterval: CMTime(value: 1, timescale: 4), queue: .main
    ) { [weak self] _ in
      Task { @MainActor in self?.emit() }
    }
    playbackStatus = player.observe(\.timeControlStatus) { [weak self] player, _ in
      Task { @MainActor in
        guard let self else { return }
        switch player.timeControlStatus {
        case .playing: self.state = "playing"
        case .waitingToPlayAtSpecifiedRate: self.state = "buffering"
        case .paused:
          if self.state == "playing" || self.state == "buffering" { self.state = "paused" }
        @unknown default: break
        }
        self.output?.update(playing: player.timeControlStatus == .playing)
        self.emit()
      }
    }
    #if os(iOS)
      notifications.append(
        NotificationCenter.default.addObserver(
          forName: AVAudioSession.interruptionNotification, object: nil, queue: .main
        ) { [weak self] event in
          let type = event.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
          let flags = event.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt ?? 0
          Task { @MainActor in
            guard let self, self.policy != "none" else { return }
            self.interrupted = type == AVAudioSession.InterruptionType.began.rawValue
            if !self.interrupted
              && !AVAudioSession.InterruptionOptions(rawValue: flags).contains(.shouldResume)
            {
              self.desired = false
            }
            self.apply()
          }
        })
      notifications.append(
        NotificationCenter.default.addObserver(
          forName: AVAudioSession.routeChangeNotification, object: nil, queue: .main
        ) { [weak self] event in
          guard
            event.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt
              == AVAudioSession.RouteChangeReason.oldDeviceUnavailable.rawValue
          else { return }
          Task { @MainActor in
            self?.desired = false
            self?.apply()
          }
        })
    #endif
  }

  func handle(_ action: String, _ request: ImpastoNativeRequest) throws {
    switch action {
    case "source":
      let source = try request.decodeJSON(Input<Source>.self).value.uri
      let resolved: URL?
      if source.hasPrefix("asset:"), let bundle = Bundle.main.resourceURL {
        let path = String(source.dropFirst(6))
        let components = path.split(separator: "/", omittingEmptySubsequences: false)
        guard !components.contains(where: { $0.isEmpty || $0 == ".." || $0 == "." }) else {
          throw MediaFailure("Invalid asset path")
        }
        resolved = bundle.appendingPathComponent("assets", isDirectory: true)
          .appendingPathComponent(path)
      } else {
        resolved = URL(string: source)
      }
      guard let url = resolved, ["https", "file"].contains(url.scheme?.lowercased()) else {
        request.fail(code: "invalid-source", message: "Expected an asset, file, or HTTPS URL")
        return
      }
      pending?.fail(code: "cancelled", message: "Source replaced")
      pending = request
      state = "loading"
      failure = nil
      emit()
      status = nil
      if let ended { NotificationCenter.default.removeObserver(ended) }
      let item = AVPlayerItem(url: url)
      output?.attach(item)
      player.replaceCurrentItem(with: item)
      status = item.observe(\.status, options: [.initial, .new]) { [weak self] item, _ in
        Task { @MainActor in self?.itemChanged(item) }
      }
      ended = NotificationCenter.default.addObserver(
        forName: .AVPlayerItemDidPlayToEndTime, object: item, queue: .main
      ) { [weak self] _ in
        Task { @MainActor in
          guard let self, self.player.currentItem === item else { return }
          if self.looping {
            self.player.seek(to: .zero)
            self.apply()
          } else {
            self.desired = false
            self.apply()
            self.state = "ended"
            self.output?.update(playing: false)
            self.emit()
          }
        }
      }
      return
    case "play":
      #if os(iOS)
        if !suspended && !interrupted { try AudioSessionOwner.shared.acquire(self, policy: policy) }
      #endif
      desired = true
      if state == "ended" { player.seek(to: .zero) }
      apply()
    case "pause":
      desired = false
      apply()
    case "suspend":
      suspended = try request.decodeJSON(Input<Bool>.self).value
      apply()
    case "volume":
      let value = try request.decodeJSON(Input<Float>.self).value
      guard (0...1).contains(value) else { throw MediaFailure("Volume must be between 0 and 1") }
      player.volume = value
    case "rate":
      let value = try request.decodeJSON(Input<Float>.self).value
      guard value.isFinite && value > 0 else {
        throw MediaFailure("Playback rate must be positive")
      }
      rate = value
      apply()
    case "loop": looping = try request.decodeJSON(Input<Bool>.self).value
    case "seek":
      let time = try request.decodeJSON(Input<UInt64>.self).value
      player.seek(to: CMTime(seconds: Double(time) / 1000, preferredTimescale: 1000)) {
        [weak self] finished in
        Task { @MainActor in
          if finished {
            self?.output?.update(playing: self?.player.timeControlStatus == .playing)
            request.resolve()
          } else {
            request.fail(code: "cancelled", message: "Seek superseded")
          }
        }
      }
      return
    default: throw MediaFailure("Unknown playback command")
    }
    request.resolve()
  }

  func emit() {
    guard watching else { return }
    publish(
      Event(
        state: state, positionMs: millis(player.currentTime()) ?? 0,
        durationMs: player.currentItem.flatMap { millis($0.duration) }, error: failure))
  }
  private func millis(_ time: CMTime) -> UInt64? {
    let value = time.seconds * 1000
    return value.isFinite && value >= 0 && value < Double(UInt64.max) ? UInt64(value) : nil
  }
  private func itemChanged(_ item: AVPlayerItem) {
    guard player.currentItem === item else { return }
    switch item.status {
    case .readyToPlay:
      state = "ready"
      let size = item.presentationSize
      pending?.resolveJSON(
        Metadata(
          durationMs: millis(item.duration),
          width: size.width > 0 ? UInt32(exactly: size.width) : nil,
          height: size.height > 0 ? UInt32(exactly: size.height) : nil))
      pending = nil
      emit()
      output?.update(playing: false)
      apply()
    case .failed:
      failure = item.error?.localizedDescription ?? "Media failed"
      pending?.fail(code: "invalid-source", message: failure ?? "Media failed")
      pending = nil
      desired = false
      state = "error"
      apply()
      emit()
    default: break
    }
  }
  private func apply() {
    if desired && !interrupted && !suspended && player.currentItem?.status == .readyToPlay {
      #if os(iOS)
        do { try AudioSessionOwner.shared.acquire(self, policy: policy) } catch {
          desired = false
          failure = error.localizedDescription
          state = "error"
          player.pause()
          emit()
          return
        }
      #endif
      player.playImmediately(atRate: rate)
    } else {
      player.pause()
      if !desired || suspended {
        #if os(iOS)
          AudioSessionOwner.shared.release(self)
        #endif
      }
    }
  }
  func close() {
    pending?.fail(code: "closed", message: "Player closed")
    pending = nil
    status = nil
    playbackStatus = nil
    if let observer {
      player.removeTimeObserver(observer)
      self.observer = nil
    }
    if let ended {
      NotificationCenter.default.removeObserver(ended)
      self.ended = nil
    }
    notifications.forEach(NotificationCenter.default.removeObserver)
    notifications.removeAll()
    player.pause()
    #if os(iOS)
      AudioSessionOwner.shared.release(self)
    #endif
    output?.close()
    player.replaceCurrentItem(with: nil)
  }
}

import AVFoundation
import CoreVideo
import ImageIO
import ImpastoHost
import ImpastoMediaSession
import QuartzCore

#if os(iOS)
  import UIKit
#else
  import AppKit
#endif

@MainActor
public enum VideoPlugin {
  public static func register(with runtime: ImpastoRuntime) {
    runtime.registerPlugin(
      MediaPlugin(identifier: "@impasto/video") { runtime, name, _ in
        guard let texture = runtime.makeExternalTexture(named: name) else {
          throw MediaFailure("Video texture unavailable")
        }
        return VideoFrames(texture: texture) { [weak runtime] in
          runtime?.unregisterExternalTexture(named: name)
        }
      })
  }
}

@MainActor
private final class VideoFrames: NSObject, MediaOutput, AVPlayerItemOutputPullDelegate {
  private let texture: ImpastoExternalTexture
  private let release: () -> Void
  private weak var item: AVPlayerItem?
  private var output: AVPlayerItemVideoOutput?
  private var orientation: CGImagePropertyOrientation = .up
  private var pixelAspectRatio: Float = 1
  private var trackTask: Task<Void, Never>?
  #if os(iOS)
    private var link: CADisplayLink?
  #else
    private var link: CVDisplayLink?
  #endif

  init(texture: ImpastoExternalTexture, release: @escaping () -> Void) {
    self.texture = texture
    self.release = release
  }

  func attach(_ item: AVPlayerItem) {
    trackTask?.cancel()
    if let output { self.item?.remove(output) }
    self.item = item
    orientation = .up
    pixelAspectRatio = 1
    let output = AVPlayerItemVideoOutput(pixelBufferAttributes: [
      kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
      kCVPixelBufferMetalCompatibilityKey as String: true,
    ])
    self.output = output
    output.setDelegate(self, queue: .main)
    item.add(output)
    output.requestNotificationOfMediaDataChange(withAdvanceInterval: 0.03)
    trackTask = Task { [weak self, weak item] in
      guard let item, let track = try? await item.asset.loadTracks(withMediaType: .video).first
      else { return }
      let transform = try? await track.load(.preferredTransform)
      let descriptions = try? await track.load(.formatDescriptions)
      guard !Task.isCancelled, let self, self.item === item else { return }
      if let t = transform {
        // Orthogonal basis vectors of all eight Core Graphics image orientations.
        let bases: [(CGFloat, CGFloat, CGFloat, CGFloat, CGImagePropertyOrientation)] = [
          (1, 0, 0, 1, .up), (-1, 0, 0, 1, .upMirrored), (-1, 0, 0, -1, .down),
          (1, 0, 0, -1, .downMirrored),
          (0, 1, 1, 0, .leftMirrored), (0, 1, -1, 0, .right), (0, -1, -1, 0, .rightMirrored),
          (0, -1, 1, 0, .left),
        ]
        self.orientation =
          bases.max { lhs, rhs in
            func score(_ x: (CGFloat, CGFloat, CGFloat, CGFloat, CGImagePropertyOrientation))
              -> CGFloat
            {
              x.0 * t.a + x.1 * t.b + x.2 * t.c + x.3 * t.d
            }
            return score(lhs) < score(rhs)
          }?.4 ?? .up
      }
      if let format = descriptions?.first {
        let samples = CMVideoFormatDescriptionGetPresentationDimensions(
          format, usePixelAspectRatio: false, useCleanAperture: false)
        let display = CMVideoFormatDescriptionGetPresentationDimensions(
          format, usePixelAspectRatio: true, useCleanAperture: false)
        if samples.width > 0 && display.height > 0 {
          self.pixelAspectRatio = Float(
            display.width * samples.height / (samples.width * display.height))
        }
      }
      self.texture.setGeometry(
        orientation: self.orientation, pixelAspectRatio: self.pixelAspectRatio)
      self.draw(CACurrentMediaTime())
    }
  }

  func update(playing: Bool) {
    draw(CACurrentMediaTime())
    if playing && link == nil {
      #if os(iOS)
        let timer = CADisplayLink(target: self, selector: #selector(tick(_:)))
        timer.add(to: .main, forMode: .common)
        link = timer
      #else
        var timer: CVDisplayLink?
        guard CVDisplayLinkCreateWithActiveCGDisplays(&timer) == kCVReturnSuccess, let timer else {
          return
        }
        CVDisplayLinkSetOutputHandler(timer) { [weak self] _, _, target, _, _ in
          let time = Double(target.pointee.hostTime) / CVGetHostClockFrequency()
          Task { @MainActor [weak self] in self?.draw(time) }
          return kCVReturnSuccess
        }
        link = timer
        CVDisplayLinkStart(timer)
      #endif
    } else if !playing {
      stop()
      output?.requestNotificationOfMediaDataChange(withAdvanceInterval: 0.03)
    }
  }

  #if os(iOS)
    @objc private func tick(_ link: CADisplayLink) { draw(link.targetTimestamp) }
  #endif
  private func draw(_ time: CFTimeInterval) {
    guard let output else { return }
    texture.update(
      from: output, at: time, orientation: orientation, pixelAspectRatio: pixelAspectRatio)
  }
  private func stop() {
    #if os(iOS)
      link?.invalidate()
    #else
      if let link { CVDisplayLinkStop(link) }
    #endif
    link = nil
  }
  nonisolated func outputMediaDataWillChange(_ sender: AVPlayerItemOutput) {
    Task { @MainActor [weak self] in
      guard let self, self.output === sender else { return }
      self.draw(CACurrentMediaTime())
    }
  }

  func close() {
    stop()
    trackTask?.cancel()
    if let output { item?.remove(output) }
    output = nil
    item = nil
    release()
  }
}

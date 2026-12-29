import AVFoundation
import Foundation
import ImageIO
import ImpastoHost

#if os(iOS)
  import UIKit
#endif

@_silgen_name("impasto_camera_metrics")
private func metrics(
  _ id: UInt64, _ width: UInt32, _ height: UInt32, _ minimum: Float, _ maximum: Float, _ zoom: Float
)
@_silgen_name("impasto_camera_scan")
private func scan(
  _ width: Int, _ height: Int, _ stride: Int, _ pixels: UnsafeRawPointer, _ count: Int,
  _ out: UnsafeMutablePointer<UInt8>, _ capacity: Int
) -> Int

private struct Options: Decodable {
  let facing: String
  let resolution: String?
}
private struct Open: Decodable {
  let id: UInt64
  let texture: String
  let options: Options
}
private struct Address: Decodable { let id: UInt64 }
private struct Control: Decodable { let topic: String }
private struct Value<T: Decodable>: Decodable { let value: T }
private struct Focus: Decodable {
  let u: Double
  let v: Double
}
private struct Photo: Decodable {
  let path: String
  let flash: String?
}
private struct CaptureError: LocalizedError {
  let errorDescription: String?
  init(_ message: String) { errorDescription = message }
}

@MainActor
public final class CameraPlugin: ImpastoPlugin {
  public let identifier = "@impasto/camera"
  private weak var host: ImpastoRuntime?
  private var cameras: [UInt64: (Capture, String)] = [:]
  #if os(iOS)
    private var rotation: NSObjectProtocol?
  #endif

  public static func register(with runtime: ImpastoRuntime) { runtime.registerPlugin(Self()) }
  public func installed(in runtime: ImpastoRuntime) {
    self.host = runtime
    #if os(iOS)
      UIDevice.current.beginGeneratingDeviceOrientationNotifications()
      rotation = NotificationCenter.default.addObserver(
        forName: UIDevice.orientationDidChangeNotification, object: nil, queue: .main
      ) { [weak self] _ in
        Task { @MainActor in self?.updateOrientation() }
      }
    #endif
  }
  #if os(iOS)
    private func updateOrientation() {
      let orientation =
        host?.viewController?.viewIfLoaded?.window?.windowScene?.interfaceOrientation ?? .portrait
      let turns =
        switch orientation {
        case .landscapeLeft: 2
        case .landscapeRight: 0
        case .portraitUpsideDown: 3
        default: 1
        }
      for (camera, _) in cameras.values { camera.setRotation(turns) }
    }
  #endif
  private func remove(_ id: UInt64) {
    guard let (camera, key) = cameras.removeValue(forKey: id) else { return }
    camera.close()
    host?.unregisterExternalTexture(named: key)
  }
  public func detached() { for id in Array(cameras.keys) { remove(id) } }
  public func uninstalled() {
    detached()
    #if os(iOS)
      if let rotation {
        NotificationCenter.default.removeObserver(rotation)
        self.rotation = nil
      }
      UIDevice.current.endGeneratingDeviceOrientationNotifications()
    #endif
  }
  public func handle(_ request: ImpastoNativeRequest) -> Bool {
    do {
      if ["@impasto/events/start", "@impasto/events/stop"].contains(request.operation) {
        let control = try request.decodeJSON(Control.self)
        let prefix = identifier + "/qr-"
        guard control.topic.hasPrefix(prefix),
          let id = UInt64(control.topic.dropFirst(prefix.count))
        else { return false }
        cameras[id]?.0.analyze(request.operation.hasSuffix("/start"))
        request.resolve()
        return true
      }
      guard request.operation.hasPrefix(identifier + "/") else { return false }
      let id = try request.decodeJSON(Address.self).id
      let action = request.operation.dropFirst(identifier.count + 1)
      if action == "open" {
        let open = try request.decodeJSON(Open.self)
        guard cameras[id] == nil, let host,
          let texture = host.makeExternalTexture(named: open.texture)
        else { throw CaptureError("Camera texture unavailable") }
        let camera = Capture(id, texture: texture, options: open.options) { [weak host] code in
          if let payload = try? JSONEncoder().encode(["text": code]) {
            _ = host?.emitPluginEvent(
              topic: "@impasto/camera/qr-\(id)", payload: String(decoding: payload, as: UTF8.self))
          }
        }
        cameras[id] = (camera, open.texture)
        #if os(iOS)
          updateOrientation()
        #endif
        camera.perform(request) {
          try camera.configure(facing: open.options.facing)
          return nil
        }
      } else if action == "close" {
        remove(id)
        request.resolve()
      } else if let (camera, _) = cameras[id] {
        switch action {
        case "facing":
          let value = try request.decodeJSON(Value<String>.self).value
          camera.perform(request) {
            try camera.configure(facing: value)
            return nil
          }
        case "zoom":
          let value = try request.decodeJSON(Value<Double>.self).value
          camera.perform(request) { String(try camera.zoom(value)) }
        case "focus":
          let value = try request.decodeJSON(Focus.self)
          camera.perform(request) {
            try camera.focus(value)
            return nil
          }
        case "flash":
          let value = try request.decodeJSON(Value<String>.self).value
          camera.perform(request) {
            try camera.flash(value)
            return nil
          }
        case "suspend":
          let value = try request.decodeJSON(Value<Bool>.self).value
          camera.perform(request) {
            camera.suspend(value)
            return nil
          }
        case "photo": camera.photo(try request.decodeJSON(Photo.self), request)
        default: throw CaptureError("Unknown camera command")
        }
      } else {
        request.fail(code: "closed", message: "Camera is closed")
      }
    } catch { request.fail(code: "platform", message: error.localizedDescription) }
    return true
  }
}

private final class Capture: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate,
  @unchecked Sendable
{
  let queue = DispatchQueue(label: "dev.impasto.camera", qos: .userInitiated)
  private let id: UInt64
  private let texture: ImpastoExternalTexture
  private let options: Options
  private let code: @MainActor (String) -> Void
  private let session = AVCaptureSession()
  private let video = AVCaptureVideoDataOutput()
  private let photos = AVCapturePhotoOutput()
  private var input: AVCaptureDeviceInput?
  private var turn = 0
  private var front = false
  private var scanning = false
  private var suspended = false
  private var closed = false
  private var lastScan: TimeInterval = 0
  private var flashMode = "off"
  private var lastSize = (0, 0)
  private var lastMetric: [Double] = []
  private var delegates: [Int64: Still] = [:]

  init(
    _ id: UInt64, texture: ImpastoExternalTexture, options: Options,
    code: @escaping @MainActor (String) -> Void
  ) {
    self.id = id
    self.texture = texture
    self.options = options
    self.code = code
  }

  func perform(_ request: ImpastoNativeRequest, _ action: @escaping () throws -> String?) {
    queue.async {
      do {
        guard !self.closed else { throw CaptureError("Camera is closed") }
        let reply = try action()
        Task { @MainActor in request.resolve(reply) }
      } catch {
        Task { @MainActor in request.fail(code: "platform", message: error.localizedDescription) }
      }
    }
  }
  func configure(facing: String) throws {
    let position: AVCaptureDevice.Position = facing == "front" ? .front : .back
    #if os(iOS)
      let selected = AVCaptureDevice.default(
        .builtInWideAngleCamera, for: .video, position: position)
    #else
      let selected =
        AVCaptureDevice.DiscoverySession(
          deviceTypes: [.builtInWideAngleCamera, .externalUnknown], mediaType: .video,
          position: .unspecified
        ).devices.first(where: { $0.position == position })
        ?? AVCaptureDevice.default(for: .video)
    #endif
    guard let device = selected else { throw CaptureError("Camera unavailable") }
    let next = try AVCaptureDeviceInput(device: device)
    session.beginConfiguration()
    if let input { session.removeInput(input) }
    guard session.canAddInput(next) else {
      if let input, session.canAddInput(input) { session.addInput(input) }
      session.commitConfiguration()
      throw CaptureError("Camera input unsupported")
    }
    session.addInput(next)
    input = next
    front = device.position == .front
    let preset: AVCaptureSession.Preset =
      switch options.resolution {
      case "low": .low
      case "medium": .medium
      case "high": .high
      default: .photo
      }
    if session.canSetSessionPreset(preset) { session.sessionPreset = preset }
    if !session.outputs.contains(video) {
      guard session.canAddOutput(video) else {
        session.commitConfiguration()
        throw CaptureError("Camera preview unavailable")
      }
      session.addOutput(video)
      guard
        video.availableVideoPixelFormatTypes.contains(
          kCVPixelFormatType_420YpCbCr8BiPlanarFullRange)
          || video.availableVideoPixelFormatTypes.contains(
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)
      else {
        session.commitConfiguration()
        throw CaptureError("NV12 capture unavailable")
      }
      let format =
        video.availableVideoPixelFormatTypes.contains(
          kCVPixelFormatType_420YpCbCr8BiPlanarFullRange)
        ? kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        : kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
      video.videoSettings = [
        kCVPixelBufferPixelFormatTypeKey as String: format,
        kCVPixelBufferMetalCompatibilityKey as String: true,
      ]
      video.alwaysDiscardsLateVideoFrames = true
      video.setSampleBufferDelegate(self, queue: queue)
    }
    if !session.outputs.contains(photos) {
      guard session.canAddOutput(photos) else {
        session.commitConfiguration()
        throw CaptureError("Still output unavailable")
      }
      session.addOutput(photos)
      #if os(iOS)
        photos.isHighResolutionCaptureEnabled = true
      #endif
    }
    if let connection = video.connection(with: .video) {
      if connection.isVideoOrientationSupported { connection.videoOrientation = .landscapeRight }
      if connection.isVideoMirroringSupported {
        connection.automaticallyAdjustsVideoMirroring = false
        connection.isVideoMirrored = false
      }
    }
    session.commitConfiguration()
    if !suspended && !session.isRunning { session.startRunning() }
    lastSize = (0, 0)
  }

  func suspend(_ value: Bool) {
    suspended = value
    if value { session.stopRunning() } else if !session.isRunning { session.startRunning() }
  }
  func close() {
    queue.async {
      self.closed = true
      self.session.stopRunning()
      self.video.setSampleBufferDelegate(nil, queue: nil)
      self.delegates.values.forEach { $0.cancel() }
      self.delegates.removeAll()
    }
  }
  func analyze(_ enabled: Bool) { queue.async { self.scanning = enabled } }
  func setRotation(_ turns: Int) {
    queue.async {
      self.turn = turns
      self.reportMetrics()
    }
  }
  private var orientation: CGImagePropertyOrientation {
    (front
      ? [CGImagePropertyOrientation.upMirrored, .leftMirrored, .downMirrored, .rightMirrored]
      : [.up, .right, .down, .left])[turn]
  }
  private func reportMetrics() {
    guard let device = input?.device, lastSize.0 > 0, lastSize.1 > 0 else { return }
    let (w, h) = turn % 2 == 0 ? lastSize : (lastSize.1, lastSize.0)
    #if os(iOS)
      let values = [
        Double(w), Double(h), Double(device.minAvailableVideoZoomFactor),
        Double(device.maxAvailableVideoZoomFactor), Double(device.videoZoomFactor),
      ]
    #else
      let values = [Double(w), Double(h), 1.0, 1.0, 1.0]
    #endif
    if values != lastMetric {
      metrics(id, UInt32(w), UInt32(h), Float(values[2]), Float(values[3]), Float(values[4]))
      lastMetric = values
    }
  }
  func captureOutput(
    _ output: AVCaptureOutput, didOutput sample: CMSampleBuffer,
    from connection: AVCaptureConnection
  ) {
    guard !closed, !suspended, let buffer = CMSampleBufferGetImageBuffer(sample) else { return }
    texture.update(buffer, orientation: orientation)
    let size = (CVPixelBufferGetWidth(buffer), CVPixelBufferGetHeight(buffer))
    if lastSize != size {
      lastSize = size
      reportMetrics()
    }
    let now = ProcessInfo.processInfo.systemUptime
    guard scanning, now - lastScan >= 0.15,
      CVPixelBufferLockBaseAddress(buffer, .readOnly) == kCVReturnSuccess
    else { return }
    defer { CVPixelBufferUnlockBaseAddress(buffer, .readOnly) }
    lastScan = now
    guard let bytes = CVPixelBufferGetBaseAddressOfPlane(buffer, 0) else { return }
    let h = CVPixelBufferGetHeightOfPlane(buffer, 0)
    let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 0)
    var result = [UInt8](repeating: 0, count: 4096)
    let length = scan(
      CVPixelBufferGetWidthOfPlane(buffer, 0), h, stride, bytes, h * stride, &result, result.count)
    if length > 0, let text = String(bytes: result.prefix(length), encoding: .utf8) {
      Task { @MainActor in self.code(text) }
    }
  }
  func zoom(_ factor: Double) throws -> Double {
    #if os(iOS)
      guard let device = input?.device else { throw CaptureError("Camera closed") }
      try device.lockForConfiguration()
      defer { device.unlockForConfiguration() }
      device.videoZoomFactor = min(
        max(CGFloat(factor), device.minAvailableVideoZoomFactor), device.maxAvailableVideoZoomFactor
      )
      reportMetrics()
      return Double(device.videoZoomFactor)
    #else
      guard factor == 1 else { throw CaptureError("Device zoom unavailable") }
      return 1
    #endif
  }
  func focus(_ point: Focus) throws {
    guard let device = input?.device else { throw CaptureError("Camera closed") }
    var u = front ? 1 - point.u : point.u
    var v = point.v
    switch turn {
    case 1: (u, v) = (v, 1 - u)
    case 2: (u, v) = (1 - u, 1 - v)
    case 3: (u, v) = (1 - v, u)
    default: break
    }
    #if os(iOS)
      let factor = Double(device.videoZoomFactor)
      u = (u - 0.5) / factor + 0.5
      v = (v - 0.5) / factor + 0.5
    #endif
    guard device.isFocusPointOfInterestSupported || device.isExposurePointOfInterestSupported else {
      throw CaptureError("Point of interest unavailable")
    }
    try device.lockForConfiguration()
    defer { device.unlockForConfiguration() }
    if device.isFocusPointOfInterestSupported && device.isFocusModeSupported(.autoFocus) {
      device.focusPointOfInterest = CGPoint(x: u, y: v)
      device.focusMode = .autoFocus
    }
    if device.isExposurePointOfInterestSupported
      && device.isExposureModeSupported(.continuousAutoExposure)
    {
      device.exposurePointOfInterest = CGPoint(x: u, y: v)
      device.exposureMode = .continuousAutoExposure
    }
  }
  func flash(_ mode: String) throws {
    guard let device = input?.device else { throw CaptureError("Camera closed") }
    if mode == "torch" && !device.hasTorch { throw CaptureError("Torch unavailable") }
    if device.hasTorch {
      try device.lockForConfiguration()
      defer { device.unlockForConfiguration() }
      let requested: AVCaptureDevice.TorchMode = mode == "torch" ? .on : .off
      if device.isTorchModeSupported(requested) { device.torchMode = requested }
    }
    flashMode = mode
  }
  func photo(_ options: Photo, _ request: ImpastoNativeRequest) {
    queue.async {
      guard !self.closed, !self.suspended, self.session.isRunning else {
        Task { @MainActor in request.fail(code: "closed", message: "Camera inactive") }
        return
      }
      let settings = AVCapturePhotoSettings(format: [AVVideoCodecKey: AVVideoCodecType.jpeg])
      #if os(iOS)
        settings.isHighResolutionPhotoEnabled = self.photos.isHighResolutionCaptureEnabled
      #endif
      let mode: AVCaptureDevice.FlashMode =
        switch options.flash ?? self.flashMode {
        case "on": .on
        case "auto": .auto
        default: .off
        }
      #if os(iOS)
        if self.photos.supportedFlashModes.contains(mode) { settings.flashMode = mode }
      #endif
      if let c = self.photos.connection(with: .video), c.isVideoOrientationSupported {
        c.videoOrientation =
          [.landscapeRight, .portrait, .landscapeLeft, .portraitUpsideDown][self.turn]
      }
      let id = settings.uniqueID
      let delegate = Still(path: options.path, request: request) { [weak self] in
        self?.queue.async { [weak self] in self?.delegates.removeValue(forKey: id) }
      }
      self.delegates[id] = delegate
      self.photos.capturePhoto(with: settings, delegate: delegate)
    }
  }
}

private final class Still: NSObject, AVCapturePhotoCaptureDelegate {
  let path: String
  let request: ImpastoNativeRequest
  let finish: () -> Void
  init(path: String, request: ImpastoNativeRequest, finish: @escaping () -> Void) {
    self.path = path
    self.request = request
    self.finish = finish
  }
  func cancel() {
    Task { @MainActor in request.fail(code: "cancelled", message: "Capture cancelled") }
  }
  func photoOutput(
    _ output: AVCapturePhotoOutput, didFinishProcessingPhoto photo: AVCapturePhoto, error: Error?
  ) {
    do {
      if let error { throw error }
      guard let bytes = photo.fileDataRepresentation() else {
        throw CaptureError("Photo encoding failed")
      }
      let url = URL(fileURLWithPath: path)
      let file = try FileHandle(forWritingTo: url)
      defer { try? file.close() }
      try file.write(contentsOf: bytes)
      let size = photo.resolvedSettings.photoDimensions
      Task { @MainActor in request.resolveJSON(["width": size.width, "height": size.height]) }
    } catch {
      Task { @MainActor in request.fail(code: "capture", message: error.localizedDescription) }
    }
  }
  func photoOutput(
    _ output: AVCapturePhotoOutput, didFinishCaptureFor settings: AVCaptureResolvedPhotoSettings,
    error: Error?
  ) {
    if let error {
      Task { @MainActor in request.fail(code: "capture", message: error.localizedDescription) }
    }
    finish()
  }
}

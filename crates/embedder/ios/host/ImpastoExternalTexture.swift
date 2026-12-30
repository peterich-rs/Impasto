#if os(macOS)
import CImpastoMacOS
#elseif SWIFT_PACKAGE
import CImpastoIOS
#endif
import AVFoundation
import CoreGraphics
import CoreImage
import CoreMedia
import CoreVideo
import Foundation
import ImageIO
import Metal

/// Publishes the latest immutable pixel buffer for an Impasto ExternalTexture.
/// The producer may release its buffer after update returns.
public final class ImpastoExternalTexture: @unchecked Sendable {
    private struct State {
        var latest: PixelBuffer?
        var generation: UInt64 = 0
        var geometryVersion: UInt64 = 0
        var overrideOrientation: CGImagePropertyOrientation = .up
        var overrideAspect: Float = 1
        var inFlight = 0
        var scheduled = false
        var suspended = true
        var frozen = false
        var closed = false

        var canPublish: Bool { !closed && !suspended && !frozen }
    }

    private final class PixelBuffer: @unchecked Sendable {
        let value: CVPixelBuffer
        let orientation: CGImagePropertyOrientation
        let aspect: Float
        let geometryVersion: UInt64

        init(_ value: CVPixelBuffer, orientation: CGImagePropertyOrientation, aspect: Float, geometryVersion: UInt64) {
            self.geometryVersion = geometryVersion
            self.aspect = aspect
            self.value = value
            self.orientation = orientation
        }
    }

    private let lock = NSLock()
    private var state = State()
    private let queue = DispatchQueue(label: "dev.impasto.media-conversion", qos: .userInitiated)
    private let converter: MediaFrameConverter
    private let reject: @MainActor () -> Void
    private let changeGeometry: @MainActor (CGImagePropertyOrientation, Float) -> Void
    private let publish: @MainActor (MediaFrame, @escaping @Sendable () -> Void) -> Void

    fileprivate init(
        device: any MTLDevice, reject: @escaping @MainActor () -> Void,
        changeGeometry: @escaping @MainActor (CGImagePropertyOrientation, Float) -> Void,
        publish: @escaping @MainActor (MediaFrame, @escaping @Sendable () -> Void) -> Void
    ) {
        converter = MediaFrameConverter(device: device)
        self.reject = reject
        self.changeGeometry = changeGeometry
        self.publish = publish
    }

    @MainActor public func setGeometry(orientation: CGImagePropertyOrientation, pixelAspectRatio: Float = 1) {
        guard pixelAspectRatio.isFinite, pixelAspectRatio > 0 else { return }
        let active = lock.withLock {
            guard !state.closed else { return false }
            state.geometryVersion &+= 1
            state.overrideOrientation = orientation
            state.overrideAspect = pixelAspectRatio
            return true
        }
        if active { changeGeometry(orientation, pixelAspectRatio) }
    }

    public func update(_ pixelBuffer: CVPixelBuffer, orientation: CGImagePropertyOrientation = .up, pixelAspectRatio: Float = 1) {
        guard pixelAspectRatio.isFinite, pixelAspectRatio > 0 else { return }
        mutate { state in
            guard state.canPublish else { return }
            state.latest = PixelBuffer(pixelBuffer, orientation: orientation, aspect: pixelAspectRatio, geometryVersion: state.geometryVersion)
        }
    }

    /// Leaves the published image on screen. Resume by publishing another frame.
    public func setFrozen(_ frozen: Bool) {
        mutate { state in
            guard state.frozen != frozen else { return }
            state.frozen = frozen
            if frozen { clearPending(&state) }
        }
    }

    /// Reads the next available decoded video frame. Supply a display-link targetTimestamp.
    @discardableResult
    public func update(
        from output: AVPlayerItemVideoOutput, at hostTime: CFTimeInterval,
        orientation: CGImagePropertyOrientation = .up, pixelAspectRatio: Float = 1
    ) -> Bool {
        let itemTime = output.itemTime(forHostTime: hostTime)
        guard output.hasNewPixelBuffer(forItemTime: itemTime),
              let buffer = output.copyPixelBuffer(forItemTime: itemTime, itemTimeForDisplay: nil)
        else { return false }
        update(buffer, orientation: orientation, pixelAspectRatio: pixelAspectRatio)
        return true
    }

    fileprivate func setSuspended(_ suspended: Bool) {
        mutate { state in
            guard state.suspended != suspended else { return }
            state.suspended = suspended
            if suspended { clearPending(&state) }
        }
    }

    fileprivate func close() {
        mutate { state in
            state.closed = true
            clearPending(&state)
        }
    }

    private func clearPending(_ state: inout State) {
        state.generation &+= 1
        state.latest = nil
    }

    private func mutate(_ body: (inout State) -> Void) {
        // The mailbox holds one pending buffer. GPU owners hold at most three
        // prepared buffers until the Raster release callback.
        let schedule = lock.withLock {
            body(&state)
            guard state.canPublish, state.latest != nil, state.inFlight < 3, !state.scheduled else { return false }
            state.scheduled = true
            return true
        }
        if schedule { queue.async { [weak self] in self?.prepareNext() } }
    }

    private func prepareNext() {
        let next: (PixelBuffer, UInt64)? = lock.withLock {
            guard state.canPublish, state.inFlight < 3, let latest = state.latest else {
                state.scheduled = false
                return nil
            }
            state.latest = nil
            state.inFlight += 1
            return (latest, state.generation)
        }
        guard let (buffer, generation) = next else { return }
        let frame = autoreleasepool { converter.frame(from: buffer.value) }
        mutate { $0.scheduled = false }
        guard let frame else {
            DispatchQueue.main.async { [weak self] in self?.reject() }
            frameReleased()
            return
        }
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            let geometry: (CGImagePropertyOrientation, Float)? = lock.withLock {
                guard self.state.canPublish, self.state.generation == generation else { return nil }
                if self.state.geometryVersion != buffer.geometryVersion {
                    return (self.state.overrideOrientation, self.state.overrideAspect)
                }
                return (buffer.orientation, buffer.aspect)
            }
            guard let geometry else {
                frameReleased()
                return
            }
            frame.transform = transformBits(geometry.0)
            frame.aspect = geometry.1
            publish(frame, { [weak self] in self?.frameReleased() })
        }
    }

    private func frameReleased() {
        mutate { $0.inFlight -= 1 }
    }
}

/// A camera producer using the app's configured capture session and permissions.
public final class ImpastoCameraTexture: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate, @unchecked Sendable {
    public let output = AVCaptureVideoDataOutput()
    private weak var texture: ImpastoExternalTexture?

    public init(texture: ImpastoExternalTexture) {
        self.texture = texture
        super.init()
        output.alwaysDiscardsLateVideoFrames = true
        output.videoSettings = [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        output.setSampleBufferDelegate(self, queue: DispatchQueue(label: "dev.impasto.camera-texture", qos: .userInitiated))
    }

    public func captureOutput(
        _ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer, from connection: AVCaptureConnection
    ) {
        if let buffer = CMSampleBufferGetImageBuffer(sampleBuffer) { texture?.update(buffer) }
    }
}

@MainActor
final class ExternalTextureRegistry {
    private struct Slot {
        let identifier: UUID
        let texture: ImpastoExternalTexture
    }

    private let publish: (String, ImpastoNativeMetalFrame) -> Bool
    private let remove: (String) -> Void
    private let geometry: (String, UInt32, Float) -> Void
    private let reject: () -> Void
    private var slots: [String: Slot] = [:]
    private var active = false

    #if os(macOS)
    init(surface: @escaping @MainActor () -> OpaquePointer?) {
        publish = { name, frame in name.withCString { impasto_macos_surface_texture_publish(surface(), $0, frame) } }
        remove = { name in name.withCString { impasto_macos_surface_texture_unregister(surface(), $0) } }
        geometry = { name, bits, aspect in name.withCString { impasto_macos_surface_texture_geometry(surface(), $0, bits, aspect) } }
        reject = { impasto_macos_surface_texture_rejected(surface()) }
    }
    #else
    init(surface: @escaping @MainActor () -> OpaquePointer?) {
        publish = { name, frame in name.withCString { impasto_ios_surface_texture_publish(surface(), $0, frame) } }
        remove = { name in name.withCString { impasto_ios_surface_texture_unregister(surface(), $0) } }
        geometry = { name, bits, aspect in name.withCString { impasto_ios_surface_texture_geometry(surface(), $0, bits, aspect) } }
        reject = { impasto_ios_surface_texture_rejected(surface()) }
    }
    #endif

    func register(_ name: String, device: (any MTLDevice)?) -> ImpastoExternalTexture? {
        guard !name.isEmpty, name.utf8.count <= 128, !name.utf8.contains(0), slots[name] == nil,
              let device = device ?? MTLCreateSystemDefaultDevice()
        else { return nil }
        let identifier = UUID()
        let texture = ImpastoExternalTexture(device: device, reject: { [weak self] in self?.reject() },
            changeGeometry: { [weak self] orientation, aspect in
                guard let self, slots[name]?.identifier == identifier else { return }
                geometry(name, transformBits(orientation), aspect)
            }) { [weak self] frame, release in
            guard let self, slots[name]?.identifier == identifier, active else {
                release()
                return
            }
            let context = Unmanaged.passRetained(MediaFrameLease(frame: frame, release: release)).toOpaque()
            let native = Unmanaged.passUnretained(frame.nativeTexture).toOpaque()
            let chroma = frame.chromaTexture.map { Unmanaged.passUnretained($0 as AnyObject).toOpaque() }
            _ = publish(name, ImpastoNativeMetalFrame(luma: native, chroma: chroma,
                width: UInt32(frame.texture.width), height: UInt32(frame.texture.height),
                transform: frame.transform, aspect: frame.aspect, matrix: frame.matrix,
                full_range: frame.fullRange, converted: frame.converted,
                context: context, release: releaseMediaFrame))
        }
        slots[name] = Slot(identifier: identifier, texture: texture)
        texture.setSuspended(!active)
        return texture
    }

    func unregister(_ name: String) {
        guard let slot = slots.removeValue(forKey: name) else { return }
        slot.texture.close()
        remove(name)
    }

    func setActive(_ active: Bool) {
        guard self.active != active else { return }
        self.active = active
        for slot in slots.values { slot.texture.setSuspended(!active) }
    }

    func close() {
        setActive(false)
        for name in Array(slots.keys) { unregister(name) }
    }
}

private func transformBits(_ orientation: CGImagePropertyOrientation) -> UInt32 {
    switch orientation {
    case .up: return 0
    case .upMirrored: return 4
    case .down: return 2
    case .downMirrored: return 6
    case .leftMirrored: return 5
    case .right: return 1
    case .rightMirrored: return 7
    case .left: return 3
    @unknown default: return 0
    }
}

private final class MediaFrame: @unchecked Sendable {
    let texture: any MTLTexture
    let nativeTexture: AnyObject
    // Both Core Video objects must survive until the GPU finishes sampling.
    private let backing: (CVPixelBuffer, CVMetalTexture)
    // Core Video retains the plane mapping independently of MTLTexture.
    private let chromaBacking: CVMetalTexture?
    let chromaTexture: (any MTLTexture)?
    var transform: UInt32 = 0
    var aspect: Float = 1
    var matrix: UInt32 = 1
    var fullRange = false
    var converted = false

    init(_ texture: any MTLTexture, backing: (CVPixelBuffer, CVMetalTexture), chroma: CVMetalTexture? = nil) {
        chromaBacking = chroma
        chromaTexture = chroma.flatMap { CVMetalTextureGetTexture($0) }
        self.texture = texture
        nativeTexture = texture as AnyObject
        self.backing = backing
    }
}

private final class MediaFrameLease {
    private var frame: MediaFrame?
    private let release: @Sendable () -> Void

    init(frame: MediaFrame, release: @escaping @Sendable () -> Void) {
        self.frame = frame
        self.release = release
    }

    deinit {
        frame = nil
        release()
    }
}

private func releaseMediaFrame(_ context: UnsafeMutableRawPointer?) {
    guard let context else { return }
    Unmanaged<MediaFrameLease>.fromOpaque(context).release()
}

// Created once per producer and used only on its serial conversion queue.
private final class MediaFrameConverter {
    private let device: any MTLDevice
    private lazy var cache: CVMetalTextureCache? = {
        var result: CVMetalTextureCache?
        guard CVMetalTextureCacheCreate(nil, nil, device, nil, &result) == kCVReturnSuccess else { return nil }
        return result
    }()
    private lazy var context = CIContext(mtlDevice: device, options: [.cacheIntermediates: false])
    private lazy var commands = device.makeCommandQueue()
    private var conversionPool: (width: Int, height: Int, pool: CVPixelBufferPool)?

    init(device: any MTLDevice) { self.device = device }

    func frame(from buffer: CVPixelBuffer) -> MediaFrame? {
        let width = CVPixelBufferGetWidth(buffer)
        let height = CVPixelBufferGetHeight(buffer)
        guard width > 0, height > 0, width <= 16384, height <= 16384, let cache else { return nil }
        let format = CVPixelBufferGetPixelFormatType(buffer)
        switch format {
        case kCVPixelFormatType_32BGRA:
            return importBGRA(buffer, width: width, height: height, cache: cache)
        case kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange:
            guard CVPixelBufferGetPlaneCount(buffer) == 2 else { return nil }
            func plane(_ index: Int, _ format: MTLPixelFormat) -> CVMetalTexture? {
                var result: CVMetalTexture?
                let attributes = [kCVMetalTextureUsage: NSNumber(value: MTLTextureUsage.shaderRead.rawValue)] as CFDictionary
                guard CVMetalTextureCacheCreateTextureFromImage(nil, cache, buffer, attributes, format,
                    CVPixelBufferGetWidthOfPlane(buffer, index), CVPixelBufferGetHeightOfPlane(buffer, index),
                    index, &result) == kCVReturnSuccess else { return nil }
                return result
            }
            guard let luma = plane(0, .r8Unorm), let texture = CVMetalTextureGetTexture(luma),
                  let chroma = plane(1, .rg8Unorm), CVMetalTextureGetTexture(chroma) != nil else { return nil }
            let frame = MediaFrame(texture, backing: (buffer, luma), chroma: chroma)
            frame.fullRange = format == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
            let matrix = CVBufferCopyAttachment(buffer, kCVImageBufferYCbCrMatrixKey, nil)
            if let matrix {
                if CFEqual(matrix, kCVImageBufferYCbCrMatrix_ITU_R_601_4) { frame.matrix = 0 }
                else if CFEqual(matrix, kCVImageBufferYCbCrMatrix_ITU_R_2020) { frame.matrix = 2 }
            }
            return frame
        default:
            let result = convert(buffer)
            result?.converted = true
            return result
        }
    }

    private func importBGRA(
        _ buffer: CVPixelBuffer, width: Int, height: Int, cache: CVMetalTextureCache,
        attributes: CFDictionary? = nil
    ) -> MediaFrame? {
        var imported: CVMetalTexture?
        let attributes = attributes ?? [kCVMetalTextureUsage: NSNumber(value: MTLTextureUsage.shaderRead.rawValue)] as CFDictionary
        guard CVMetalTextureCacheCreateTextureFromImage(
            nil, cache, buffer, attributes, .bgra8Unorm, width, height, 0, &imported
        ) == kCVReturnSuccess, let imported, let texture = CVMetalTextureGetTexture(imported)
        else { return nil }
        return MediaFrame(texture, backing: (buffer, imported))
    }

    private func conversionBuffer(width: Int, height: Int) -> CVPixelBuffer? {
        if conversionPool?.width != width || conversionPool?.height != height {
            let attributes: [String: Any] = [
                kCVPixelBufferWidthKey as String: width,
                kCVPixelBufferHeightKey as String: height,
                kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
                kCVPixelBufferMetalCompatibilityKey as String: true,
                kCVPixelBufferIOSurfacePropertiesKey as String: [:] as [String: Any],
            ]
            var pool: CVPixelBufferPool?
            guard CVPixelBufferPoolCreate(nil, nil, attributes as CFDictionary, &pool) == kCVReturnSuccess,
                  let pool
            else { return nil }
            conversionPool = (width, height, pool)
        }
        guard let pool = conversionPool?.pool else { return nil }
        var buffer: CVPixelBuffer?
        guard CVPixelBufferPoolCreatePixelBuffer(nil, pool, &buffer) == kCVReturnSuccess else { return nil }
        return buffer
    }

    private func convert(_ buffer: CVPixelBuffer) -> MediaFrame? {
        // Core Image uses the source primaries, range and YCbCr matrix attached
        // to the CVPixelBuffer, and transforms the converted image into sRGB.
        let source = CIImage(cvPixelBuffer: buffer)
        let extent = source.extent
        let width = Int(extent.width)
        let height = Int(extent.height)
        // Core Image textures are bottom-up. Match the top-down Core Video
        // rows used by the direct BGRA import before Raster samples them.
        let image = source.transformed(by: CGAffineTransform(
            a: 1, b: 0, c: 0, d: -1, tx: -extent.minX, ty: extent.maxY
        ))
        // Use a shareable IOSurface target for Core Image and Raster's separate
        // Metal command queues. The producer's in-flight limit bounds pool usage.
        let usage: MTLTextureUsage = [.shaderRead, .shaderWrite, .renderTarget]
        let attributes = [kCVMetalTextureUsage: NSNumber(value: usage.rawValue)] as CFDictionary
        guard let cache, let destination = conversionBuffer(width: width, height: height),
              let frame = importBGRA(destination, width: width, height: height, cache: cache, attributes: attributes),
              let command = commands?.makeCommandBuffer(),
              let srgb = CGColorSpace(name: CGColorSpace.sRGB)
        else { return nil }
        context.render(image, to: frame.texture, commandBuffer: command, bounds: image.extent, colorSpace: srgb)
        command.commit()
        // Only the private producer queue waits. Raster samples after this
        // fence, with a different command queue on the same device.
        command.waitUntilCompleted()
        return command.status == .completed ? frame : nil
    }
}

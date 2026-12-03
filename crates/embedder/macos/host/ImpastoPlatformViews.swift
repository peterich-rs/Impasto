import AppKit
import Metal
import QuartzCore

struct ImpastoPlatformRect: Decodable, Equatable {
  let x: CGFloat
  let y: CGFloat
  let w: CGFloat
  let h: CGFloat

  var rect: CGRect { CGRect(x: x, y: y, width: max(0, w), height: max(0, h)) }
}

struct ImpastoPlatformViewPlacement: Decodable, Equatable {
  let id: UInt64
  let kind: String
  let rect: ImpastoPlatformRect
  let clip: ImpastoPlatformRect
  let geometry: ImpastoPlatformGeometry?
  let occluders: [ImpastoPlatformRect]?
  let inputOccluders: [ImpastoPlatformRect]?
  let interactive: Bool?
}

struct ImpastoPlatformGeometry: Decodable, Equatable {
  let width: CGFloat
  let height: CGFloat
  let transform: [CGFloat]
  let opacity: CGFloat
  let clips: [ImpastoPlatformClip]

  func localTransform(in frame: CGRect) -> CGAffineTransform? {
    impastoLocalTransform(transform, in: frame)
  }
}

struct ImpastoPlatformClip: Decodable, Equatable {
  let width: CGFloat
  let height: CGFloat
  let radius: CGFloat
  let transform: [CGFloat]
  let path: [[CGFloat]]?

  func clipPath(in frame: CGRect) -> CGPath? {
    guard width > 0, height > 0, var matrix = impastoLocalTransform(transform, in: frame) else {
      return nil
    }
    if let path {
      let result = CGMutablePath()
      for command in path {
        guard command.allSatisfy(\.isFinite) else { return nil }
        switch (command.first, command.count) {
        case (0, 3): result.move(to: CGPoint(x: command[1], y: command[2]))
        case (1, 3): result.addLine(to: CGPoint(x: command[1], y: command[2]))
        case (2, 5):
          result.addQuadCurve(
            to: CGPoint(x: command[3], y: command[4]),
            control: CGPoint(x: command[1], y: command[2]))
        case (3, 7):
          result.addCurve(
            to: CGPoint(x: command[5], y: command[6]),
            control1: CGPoint(x: command[1], y: command[2]),
            control2: CGPoint(x: command[3], y: command[4]))
        case (4, 1): result.closeSubpath()
        default: return nil
        }
      }
      return result.copy(using: &matrix)
    }
    let radius = min(max(radius, 0), min(width, height) / 2)
    let bounds = CGRect(x: 0, y: 0, width: width, height: height)
    return CGPath(
      roundedRect: bounds, cornerWidth: radius, cornerHeight: radius, transform: &matrix)
  }
}

/// The graphics protocol describes a local-to-scene affine. The clip frame
/// starts at a scene-relative origin, so only translation changes in the wrapper.
private func impastoLocalTransform(_ values: [CGFloat], in frame: CGRect) -> CGAffineTransform? {
  guard values.count == 6, values.allSatisfy(\.isFinite) else { return nil }
  return CGAffineTransform(
    a: values[0], b: values[1], c: values[2], d: values[3],
    tx: values[4] - frame.minX, ty: values[5] - frame.minY
  )
}

struct ImpastoCompositorLayers: Decodable {
  let count: Int
}

struct ImpastoComposedFrame: Decodable {
  let serial: UInt64
  let drawables: [UInt64]
  let views: [ImpastoPlatformViewPlacement]
  let resets: Bool
}

@MainActor
final class ImpastoPlatformViews {
  private var factories: [String: (UInt64) -> NSView] = [:]
  private var installed: [UInt64: ClipContainer] = [:]
  private let container = TransparentContainer()
  private var overlays: [CAMetalLayer] = []
  private weak var drawable: NSView?
  private var lastSerial: UInt64 = 0

  func register(_ kind: String, factory: @escaping (UInt64) -> NSView) -> Bool {
    guard !kind.isEmpty, kind.utf8.count <= 128, factories[kind] == nil else { return false }
    factories[kind] = factory
    return true
  }

  func unregister(_ kind: String) {
    factories.removeValue(forKey: kind)
    for (id, wrapper) in installed.filter({ $0.value.kind == kind }) {
      installed.removeValue(forKey: id)
      wrapper.removeFromSuperview()
    }
  }

  func attach(to drawable: NSView) {
    self.drawable = drawable
    container.frame = drawable.bounds
    container.autoresizingMask = [.width, .height]
    container.wantsLayer = true
    drawable.addSubview(container)
  }

  func detach() {
    container.removeFromSuperview()
    installed.values.forEach { $0.removeFromSuperview() }
    installed.removeAll()
    overlays.forEach { $0.removeFromSuperlayer() }
    overlays.removeAll()
    (drawable?.layer as? CAMetalLayer)?.presentsWithTransaction = false
    drawable = nil
  }

  func layers(count: Int) -> [CAMetalLayer]? {
    guard let root = drawable?.layer as? CAMetalLayer, (1...12).contains(count) else { return nil }
    root.presentsWithTransaction = true
    while overlays.count < count {
      let layer = CAMetalLayer()
      layer.presentsWithTransaction = true
      layer.allowsNextDrawableTimeout = true
      layer.isOpaque = false
      overlays.append(layer)
    }
    resize()
    return Array(overlays.prefix(count))
  }

  func resize() {
    guard let root = drawable?.layer as? CAMetalLayer else { return }
    CATransaction.begin()
    CATransaction.setDisableActions(true)
    for layer in overlays {
      layer.device = root.device
      layer.pixelFormat = root.pixelFormat
      layer.framebufferOnly = root.framebufferOnly
      layer.colorspace = root.colorspace
      layer.contentsScale = root.contentsScale
      layer.frame = container.bounds
      layer.drawableSize = root.drawableSize
    }
    CATransaction.commit()
  }

  func accessibilityView(for id: UInt64) -> NSView? {
    guard let entry = installed[id], !entry.isHidden else { return nil }
    return entry.native
  }

  func commit(_ frame: ImpastoComposedFrame) -> Bool {
    guard let root = drawable?.layer as? CAMetalLayer, frame.serial > lastSerial,
      frame.drawables.count == frame.views.count + 1, frame.views.count <= overlays.count,
      !frame.resets || frame.views.isEmpty
    else { return false }
    var drawables: [any CAMetalDrawable] = []
    for (address, layer) in zip(frame.drawables, [root] + overlays.prefix(frame.views.count)) {
      guard let raw = UnsafeRawPointer(bitPattern: UInt(address)),
        let object = Unmanaged<AnyObject>.fromOpaque(raw).takeUnretainedValue()
          as? any CAMetalDrawable,
        object.layer === layer, CGFloat(object.texture.width) == root.drawableSize.width,
        CGFloat(object.texture.height) == root.drawableSize.height
      else { return false }
      drawables.append(object)
    }
    CATransaction.begin()
    CATransaction.setDisableActions(true)
    defer { CATransaction.commit() }
    let ids = Set(frame.views.map(\.id))
    for id in installed.keys.filter({ !ids.contains($0) }) {
      installed.removeValue(forKey: id)?.removeFromSuperview()
    }
    for (index, placement) in frame.views.enumerated() {
      if installed[placement.id]?.kind != placement.kind {
        installed.removeValue(forKey: placement.id)?.removeFromSuperview()
        if let native = factories[placement.kind]?(placement.id), native.superview == nil {
          let entry = ClipContainer(kind: placement.kind, native: native)
          container.addSubview(entry)
          installed[placement.id] = entry
        }
      }
      guard let entry = installed[placement.id] else { continue }
      entry.update(placement)
      entry.layer?.zPosition = CGFloat(2 * index + 1)
    }
    // AppKit traverses the subview array for hit testing independently of CA zPosition.
    let ordered = frame.views.compactMap { installed[$0.id] }
    if container.subviews != ordered { container.subviews = ordered }
    for (index, layer) in overlays.enumerated() {
      if index < frame.views.count {
        layer.zPosition = CGFloat(2 * index + 2)
        if layer.superlayer !== container.layer { container.layer?.addSublayer(layer) }
      } else {
        layer.removeFromSuperlayer()
      }
    }
    for drawable in drawables { drawable.present() }
    lastSerial = frame.serial
    if frame.resets {
      overlays.removeAll()
      root.presentsWithTransaction = false
    }
    return true
  }
}

@MainActor
private class TransparentContainer: NSView {
  override var isFlipped: Bool { true }
  override func hitTest(_ point: NSPoint) -> NSView? {
    guard let hit = super.hitTest(point), hit !== self else { return nil }
    return hit
  }
}

@MainActor
private final class ClipContainer: TransparentContainer {
  let kind: String
  let native: NSView
  private let content = TransparentContainer()
  private var paths: [CGPath] = []
  private var occluders: [CGRect] = []
  private var interactive = true

  init(kind: String, native: NSView) {
    self.kind = kind
    self.native = native
    super.init(frame: .zero)
    wantsLayer = true
    layer?.masksToBounds = true
    content.wantsLayer = true
    addSubview(content)
    content.addSubview(native)
  }
  required init?(coder: NSCoder) { nil }

  func update(_ placement: ImpastoPlatformViewPlacement) {
    let clip = placement.rect.rect.intersection(placement.clip.rect)
    guard !clip.isEmpty, let geometry = placement.geometry,
      geometry.width > 0, geometry.height > 0,
      let affine = geometry.localTransform(in: clip)
    else {
      isHidden = true
      return
    }
    paths = geometry.clips.compactMap { $0.clipPath(in: clip) }
    isHidden = paths.count != geometry.clips.count
    frame = clip
    occluders = (placement.inputOccluders ?? placement.occluders)?.map(\.rect) ?? []
    interactive = placement.interactive ?? true
    content.frame = CGRect(x: 0, y: 0, width: geometry.width, height: geometry.height)
    content.layer?.anchorPoint = .zero
    content.layer?.position = .zero
    content.layer?.setAffineTransform(affine)
    native.frame = content.bounds
    var nested: CALayer?
    for path in paths.reversed() {
      let mask = CAShapeLayer()
      mask.frame = bounds
      mask.path = path
      mask.mask = nested
      nested = mask
    }
    layer?.mask = nested
    alphaValue = min(1, max(0, geometry.opacity))
  }

  override func hitTest(_ point: NSPoint) -> NSView? {
    guard interactive, !isHidden, !occluders.contains(where: { $0.contains(point) }),
      frame.contains(point)
    else { return nil }
    let local = convert(point, from: superview)
    guard paths.allSatisfy({ $0.contains(local) }),
      let layer = content.layer?.presentation() ?? content.layer
    else { return nil }
    let matrix = layer.affineTransform()
    guard matrix.a * matrix.d != matrix.b * matrix.c else { return nil }
    let within = local.applying(matrix.inverted())
    guard content.bounds.contains(within) else { return nil }
    return native.hitTest(within)
  }
}
